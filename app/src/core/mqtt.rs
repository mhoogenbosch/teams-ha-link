//! MQTT connection handling on top of `rumqttc` (MQTT 3.1.1 and 5).
//!
//! The connection task reconnects with exponential back-off (1 s → 60 s, jitter) and reports
//! [`MqttEvent`]s to the engine. The back-off only starts over after a connection stayed up
//! for [`STABLE_AFTER`](super::backoff::STABLE_AFTER); repeated drops right after connecting
//! are reported (possible client-id clash or oversized retained message) and slow
//! reconnects down hard.
//!
//! rumqttc drops the whole connection when a packet exceeds its maximum size, and the broker
//! would send the same retained message again after every reconnect. So the packet limit is
//! generous and our own (much smaller) payload limit is applied here: an oversized message is
//! ignored, never a reason to disconnect.
//!
//! Over WebSocket, the WebSocket layer (tungstenite, default limits: 64 MiB per message,
//! 16 MiB per frame) reassembles a message before rumqttc sees the MQTT packet. rumqttc
//! 0.25 offers no way to lower those limits, so a broker can make the app buffer up to
//! 64 MiB once per message before our limits apply. Accepted (#20): it is bounded, needs
//! control of the broker or, without TLS, of the network, and rumqttc then rejects the
//! oversized packet.
//!
//! The command topics `toast/rich`, `toast/send` and `settings/set` also have a token bucket
//! here (#81): a flood is dropped before the payload is copied or parsed, so it never reaches
//! the engine thread. The engine's own, stricter limits still decide in normal use.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rumqttc::{TlsConfiguration, Transport as RTransport};
use tokio::sync::mpsc::{Receiver, Sender, error::TrySendError};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::backoff::{ReconnectPolicy, random_u64};
use super::commands::payload_limit;
use super::ratelimit::{Admit, LogThrottle, PreLimiter, TokenBucket};
use super::settings::{Protocol, Transport};

/// Packet size limit for incoming packets. Larger packets make rumqttc drop the connection,
/// so this is far above anything we accept; payloads over their topic's limit
/// ([`MqttParams::payload_limits`], otherwise
/// [`MAX_PAYLOAD`](super::commands::MAX_PAYLOAD)) and topics over [`MAX_TOPIC`] are ignored
/// here instead. 2 MiB: room for a camera popup of 1.5 MiB (#101; a rich toast is at most
/// 512 KiB, #59).
const MAX_INCOMING_PACKET: usize = 2 * 1024 * 1024;
/// Longest topic we look at.
pub const MAX_TOPIC: usize = 512;
const MAX_OUTGOING_PACKET: usize = 64 * 1024;
const KEEP_ALIVE: Duration = Duration::from_secs(30);

/// Everything needed to connect.
pub struct MqttParams {
    pub host: String,
    pub port: u16,
    pub transport: Transport,
    pub ws_path: String,
    pub username: String,
    pub password: Zeroizing<String>,
    pub tls: Option<Arc<rustls::ClientConfig>>,
    pub client_id: String,
    pub protocol: Protocol,
    pub availability_topic: String,
    /// Topics that accept more than the default payload limit (#59).
    pub payload_limits: Vec<(String, usize)>,
    /// Command topics with a pre-limit before parsing (#81).
    pub pre_limits: Vec<(String, TokenBucket)>,
}

impl std::fmt::Debug for MqttParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the password.
        f.debug_struct("MqttParams")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("transport", &self.transport)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

/// Capacity of the connection-task → engine channel. Inbound messages that do not fit are
/// dropped (with a log line); connection state events always wait for room.
pub const CHANNEL_CAPACITY: usize = 64;

pub type MqttTx = Sender<(u64, MqttEvent)>;
pub type MqttRx = Receiver<(u64, MqttEvent)>;

/// The bounded channel between connection tasks and the engine.
pub fn channel() -> (MqttTx, MqttRx) {
    tokio::sync::mpsc::channel(CHANNEL_CAPACITY)
}

/// Sends a connection state event, waiting for room. `false` when the engine is gone.
async fn emit(tx: &MqttTx, generation: u64, ev: MqttEvent) -> bool {
    tx.send((generation, ev)).await.is_ok()
}

/// Offers an inbound message without waiting; drops it when the engine is behind.
fn offer(tx: &MqttTx, generation: u64, ev: MqttEvent, dropped: &mut u64) {
    if let Err(TrySendError::Full(_)) = tx.try_send((generation, ev)) {
        *dropped += 1;
        // Log the 1st, 2nd, 4th, 8th, ... drop so a flood cannot flood the log too.
        if dropped.is_power_of_two() {
            tracing::warn!(
                dropped = *dropped,
                "inbound MQTT messages arrive faster than they can be handled; dropping"
            );
        }
    }
}

/// The checks the connection task makes on an inbound message before it goes to the engine:
/// its topic's payload limit, retained commands and the pre-limit (#81). All cheap: no copy,
/// no parsing.
struct Gate {
    limits: Vec<(String, usize)>,
    pre: PreLimiter,
    /// Messages dropped because the channel to the engine was full.
    full: u64,
    /// Oversized messages and retained commands: logged throttled, so a stream of them
    /// cannot rotate the log away (v0.2.0 review).
    ignored: LogThrottle,
}

impl Gate {
    fn new(p: &MqttParams) -> Self {
        Self {
            limits: p.payload_limits.clone(),
            pre: PreLimiter::new(p.pre_limits.clone()),
            full: 0,
            ignored: LogThrottle::inbound(),
        }
    }

    /// Logs an ignored inbound message, throttled. Never anything from the payload.
    fn log_ignored(&mut self, now: Instant, reason: &str) {
        if self.ignored.note(now) {
            tracing::warn!(reason, "ignored inbound MQTT message");
        }
    }

    /// A message whose topic we do not look at (see [`BadTopic`]): ignored, logged throttled
    /// with a fixed reason, never the topic itself. Closes a passed log window first, so a
    /// stream of only such messages still gets its summary.
    fn ignore_topic(&mut self, now: Instant, bad: BadTopic) {
        self.summarise(now);
        self.log_ignored(now, bad.reason());
    }

    /// Writes the summary lines of both log throttles once their window has passed.
    fn summarise(&mut self, now: Instant) {
        if let Some(n) = self.ignored.take_summary(now) {
            tracing::warn!(
                not_logged = n,
                "more inbound MQTT messages were ignored before parsing in the last minute"
            );
        }
        if let Some(n) = self.pre.take_summary(now) {
            tracing::warn!(
                not_logged = n,
                "more inbound commands were dropped before parsing in the last minute"
            );
        }
    }

    /// Offers one inbound message to the engine, or drops it.
    fn forward(
        &mut self,
        tx: &MqttTx,
        generation: u64,
        topic: String,
        payload: &[u8],
        retain: bool,
        now: Instant,
    ) {
        self.summarise(now);
        if payload.len() > payload_limit(&self.limits, &topic) {
            self.log_ignored(now, "oversized");
            return;
        }
        // The engine refuses retained commands anyway (`Reject::Retained`): they must not
        // use a token of the pre-limit.
        if retain && self.pre.covers(&topic) {
            self.log_ignored(now, "retained command");
            return;
        }
        if let Admit::Dropped { dropped, log } = self.pre.admit(&topic, now) {
            // Topic and count only: never anything from the payload.
            if log {
                tracing::warn!(
                    topic = %topic,
                    dropped,
                    "too many inbound commands on this topic; dropping before parsing"
                );
            }
            return;
        }
        let ev = MqttEvent::Message {
            topic,
            payload: payload.to_vec(),
            retain,
        };
        offer(tx, generation, ev, &mut self.full);
    }
}

/// Why an inbound topic is not looked at. The app subscribes to exact topics only, so these
/// can only come from a misbehaving broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BadTopic {
    /// Longer than [`MAX_TOPIC`].
    TooLong,
    /// Not valid UTF-8 (MQTT 5 only: rumqttc hands over the raw bytes there).
    NotUtf8,
}

impl BadTopic {
    /// The fixed reason for the log line.
    const fn reason(self) -> &'static str {
        match self {
            Self::TooLong => "topic too long",
            Self::NotUtf8 => "topic not UTF-8",
        }
    }
}

/// Checks a raw MQTT 5 topic: the length first, so an over-long topic is never copied.
fn v5_topic(raw: &[u8]) -> Result<String, BadTopic> {
    if raw.len() > MAX_TOPIC {
        return Err(BadTopic::TooLong);
    }
    String::from_utf8(raw.to_vec()).map_err(|_| BadTopic::NotUtf8)
}

/// Events from the connection task.
#[derive(Debug)]
pub enum MqttEvent {
    Connected,
    Disconnected(String),
    Message {
        topic: String,
        payload: Vec<u8>,
        /// The broker delivered a retained message (sent before we subscribed).
        retain: bool,
    },
    /// Several drops right after connecting: another client probably uses the same client id.
    RapidDisconnects,
    /// The task ended after a clean disconnect.
    Closed,
    /// Addresses of the broker name, for judging a plaintext connection (#32).
    Resolved(Vec<std::net::IpAddr>),
}

/// How long the broker-name lookup for the plaintext warning may take.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Looks up `host` in the background and reports its addresses as [`MqttEvent::Resolved`].
/// A failed or slow lookup reports no addresses, which drops an earlier "private" result so
/// the name heuristic is in force again.
pub fn spawn_resolve(host: &str, port: u16, generation: u64, tx: MqttTx) {
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    tokio::spawn(async move {
        let lookup = tokio::net::lookup_host((host.as_str(), port));
        let mut ips: Vec<std::net::IpAddr> =
            match tokio::time::timeout(RESOLVE_TIMEOUT, lookup).await {
                Ok(Ok(addrs)) => addrs.map(|a| a.ip()).collect(),
                _ => Vec::new(),
            };
        ips.sort_unstable();
        ips.dedup();
        let _ = emit(&tx, generation, MqttEvent::Resolved(ips)).await;
    });
}

/// Counts our QoS-1 publishes: queued by [`MqttClient::publish`] and acknowledged by the
/// broker (PUBACK). Remove app data waits on it so its retained clears go out (#56).
#[derive(Debug, Default)]
pub struct PublishCounter {
    queued: AtomicU64,
    acked: AtomicU64,
    /// Acknowledged with a failure reason (MQTT 5 only), so not stored by the broker.
    rejected: AtomicU64,
}

impl PublishCounter {
    /// Publishes queued so far that the broker has not acknowledged yet.
    pub fn pending(&self) -> u64 {
        self.queued
            .load(Ordering::Acquire)
            .saturating_sub(self.acked.load(Ordering::Acquire))
            .saturating_sub(self.rejected.load(Ordering::Acquire))
    }

    /// Publishes the broker answered with a failure reason (MQTT 5), so far.
    pub fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Acquire)
    }

    fn acked(&self) {
        self.acked.fetch_add(1, Ordering::AcqRel);
    }

    fn reject(&self) {
        self.rejected.fetch_add(1, Ordering::AcqRel);
    }
}

/// A cheap, clonable handle for publishing.
#[derive(Clone, Debug)]
pub struct MqttClient {
    inner: Inner,
    counter: Arc<PublishCounter>,
}

#[derive(Clone, Debug)]
enum Inner {
    V4(rumqttc::AsyncClient),
    V5(rumqttc::v5::AsyncClient),
}

impl MqttClient {
    /// A v3.1.1 client with a fresh publish counter.
    pub fn v4(client: rumqttc::AsyncClient) -> Self {
        Self {
            inner: Inner::V4(client),
            counter: Arc::default(),
        }
    }

    /// The counter of queued and acknowledged publishes.
    pub fn counter(&self) -> &PublishCounter {
        &self.counter
    }

    /// Queues a QoS-1 publish without waiting. Fails when the request queue is full.
    pub fn publish(&self, topic: &str, payload: &[u8], retain: bool) -> Result<(), String> {
        // Counted before queuing: the connection task may see the PUBACK before
        // `try_publish` returns, and `pending` must never count it as acked first.
        self.counter.queued.fetch_add(1, Ordering::AcqRel);
        let queued = match &self.inner {
            Inner::V4(c) => c
                .try_publish(topic, rumqttc::QoS::AtLeastOnce, retain, payload.to_vec())
                .map_err(|e| e.to_string()),
            Inner::V5(c) => c
                .try_publish(
                    topic,
                    rumqttc::v5::mqttbytes::QoS::AtLeastOnce,
                    retain,
                    payload.to_vec(),
                )
                .map_err(|e| e.to_string()),
        };
        if queued.is_err() {
            self.counter.queued.fetch_sub(1, Ordering::AcqRel);
        }
        queued
    }

    pub fn subscribe(&self, topic: &str) -> Result<(), String> {
        match &self.inner {
            Inner::V4(c) => c
                .try_subscribe(topic, rumqttc::QoS::AtLeastOnce)
                .map_err(|e| e.to_string()),
            Inner::V5(c) => c
                .try_subscribe(topic, rumqttc::v5::mqttbytes::QoS::AtLeastOnce)
                .map_err(|e| e.to_string()),
        }
    }

    pub fn disconnect(&self) -> Result<(), String> {
        match &self.inner {
            Inner::V4(c) => c.try_disconnect().map_err(|e| e.to_string()),
            Inner::V5(c) => c.try_disconnect().map_err(|e| e.to_string()),
        }
    }
}

fn broker_addr(p: &MqttParams) -> String {
    if p.transport.is_websocket() {
        let scheme = if p.transport.uses_tls() { "wss" } else { "ws" };
        let host = if p.host.contains(':') && !p.host.starts_with('[') {
            format!("[{}]", p.host)
        } else {
            p.host.clone()
        };
        format!("{scheme}://{host}:{}{}", p.port, p.ws_path)
    } else {
        p.host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned()
    }
}

fn transport(p: &MqttParams) -> Result<RTransport, String> {
    let tls = || {
        p.tls
            .clone()
            .map(TlsConfiguration::Rustls)
            .ok_or_else(|| "TLS selected but no TLS configuration".to_owned())
    };
    Ok(match p.transport {
        Transport::Tcp => RTransport::Tcp,
        Transport::Tls => RTransport::Tls(tls()?),
        Transport::Ws => RTransport::Ws,
        Transport::Wss => RTransport::Wss(tls()?),
    })
}

/// Start of the disconnect reason when the broker refused the connection; the window
/// translates it and shows the broker's code after it.
pub const REFUSED: &str = "refused: ";

/// Starts the connection task.
pub fn spawn(
    p: &MqttParams,
    generation: u64,
    tx: MqttTx,
) -> Result<(MqttClient, JoinHandle<()>), String> {
    let addr = broker_addr(p);
    let transport = transport(p)?;
    match p.protocol {
        Protocol::V311 => {
            let mut o = rumqttc::MqttOptions::new(&p.client_id, addr, p.port);
            o.set_keep_alive(KEEP_ALIVE)
                .set_clean_session(true)
                .set_max_packet_size(MAX_INCOMING_PACKET, MAX_OUTGOING_PACKET)
                .set_transport(transport)
                .set_last_will(rumqttc::LastWill::new(
                    &p.availability_topic,
                    "offline",
                    rumqttc::QoS::AtLeastOnce,
                    true,
                ));
            if !p.username.is_empty() || !p.password.is_empty() {
                o.set_credentials(p.username.clone(), p.password.as_str());
            }
            let (client, eventloop) = rumqttc::AsyncClient::new(o, 256);
            let client = MqttClient::v4(client);
            let counter = Arc::clone(&client.counter);
            let gate = Gate::new(p);
            let handle = tokio::spawn(run_v4(eventloop, generation, tx, counter, gate));
            Ok((client, handle))
        }
        Protocol::V5 => {
            use rumqttc::v5::mqttbytes::v5::LastWill;
            let mut o = rumqttc::v5::MqttOptions::new(&p.client_id, addr, p.port);
            o.set_keep_alive(KEEP_ALIVE)
                .set_clean_start(true)
                .set_max_packet_size(Some(MAX_INCOMING_PACKET as u32))
                .set_transport(transport)
                .set_last_will(LastWill::new(
                    &p.availability_topic,
                    "offline",
                    rumqttc::v5::mqttbytes::QoS::AtLeastOnce,
                    true,
                    None,
                ));
            if !p.username.is_empty() || !p.password.is_empty() {
                o.set_credentials(p.username.clone(), p.password.as_str());
            }
            let (client, eventloop) = rumqttc::v5::AsyncClient::new(o, 256);
            let client = MqttClient {
                inner: Inner::V5(client),
                counter: Arc::default(),
            };
            let counter = Arc::clone(&client.counter);
            let gate = Gate::new(p);
            let handle = tokio::spawn(run_v5(eventloop, generation, tx, counter, gate));
            Ok((client, handle))
        }
    }
}

async fn run_v4(
    mut el: rumqttc::EventLoop,
    generation: u64,
    tx: MqttTx,
    counter: Arc<PublishCounter>,
    mut gate: Gate,
) {
    use rumqttc::{ConnectReturnCode, Event, Outgoing, Packet};
    let mut policy = ReconnectPolicy::default();
    let mut closing = false;
    loop {
        match el.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                if ack.code == ConnectReturnCode::Success {
                    policy.on_connack(Instant::now());
                    let _ = emit(&tx, generation, MqttEvent::Connected).await;
                } else {
                    let _ = emit(
                        &tx,
                        generation,
                        MqttEvent::Disconnected(format!("{REFUSED}{:?}", ack.code)),
                    )
                    .await;
                }
            }
            Ok(Event::Incoming(Packet::Publish(p))) => {
                if p.topic.len() <= MAX_TOPIC {
                    gate.forward(
                        &tx,
                        generation,
                        p.topic,
                        &p.payload,
                        p.retain,
                        Instant::now(),
                    );
                } else {
                    gate.ignore_topic(Instant::now(), BadTopic::TooLong);
                }
            }
            Ok(Event::Incoming(Packet::PubAck(_))) => counter.acked(),
            Ok(Event::Outgoing(Outgoing::Disconnect)) => {
                closing = true;
            }
            Ok(_) => {}
            Err(e) => {
                if closing {
                    break;
                }
                let retry = policy.on_error(Instant::now(), random_u64());
                if retry.rapid_drops {
                    let _ = emit(&tx, generation, MqttEvent::RapidDisconnects).await;
                }
                let _ = emit(&tx, generation, MqttEvent::Disconnected(e.to_string())).await;
                tokio::time::sleep(retry.delay).await;
            }
        }
        if closing && tx.is_closed() {
            break;
        }
    }
    let _ = emit(&tx, generation, MqttEvent::Closed).await;
}

async fn run_v5(
    mut el: rumqttc::v5::EventLoop,
    generation: u64,
    tx: MqttTx,
    counter: Arc<PublishCounter>,
    mut gate: Gate,
) {
    use rumqttc::Outgoing;
    use rumqttc::v5::Event;
    use rumqttc::v5::mqttbytes::v5::{ConnectReturnCode, Packet};
    let mut policy = ReconnectPolicy::default();
    let mut closing = false;
    loop {
        match el.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                if ack.code == ConnectReturnCode::Success {
                    policy.on_connack(Instant::now());
                    let _ = emit(&tx, generation, MqttEvent::Connected).await;
                } else {
                    let _ = emit(
                        &tx,
                        generation,
                        MqttEvent::Disconnected(format!("{REFUSED}{:?}", ack.code)),
                    )
                    .await;
                }
            }
            Ok(Event::Incoming(Packet::Publish(p))) => {
                // #87: logged like the v3.1.1 loop does, never the topic bytes themselves.
                match v5_topic(&p.topic) {
                    Ok(topic) => {
                        gate.forward(&tx, generation, topic, &p.payload, p.retain, Instant::now());
                    }
                    Err(bad) => gate.ignore_topic(Instant::now(), bad),
                }
            }
            Ok(Event::Incoming(Packet::PubAck(ack))) => {
                use rumqttc::v5::mqttbytes::v5::PubAckReason;
                // Only these mean the broker accepted (and, retained, stored) the message.
                if matches!(
                    ack.reason,
                    PubAckReason::Success | PubAckReason::NoMatchingSubscribers
                ) {
                    counter.acked();
                } else {
                    tracing::warn!(reason = ?ack.reason, "the broker refused a publish");
                    counter.reject();
                }
            }
            Ok(Event::Outgoing(Outgoing::Disconnect)) => {
                closing = true;
            }
            Ok(_) => {}
            Err(e) => {
                if closing {
                    break;
                }
                let retry = policy.on_error(Instant::now(), random_u64());
                if retry.rapid_drops {
                    let _ = emit(&tx, generation, MqttEvent::RapidDisconnects).await;
                }
                let _ = emit(&tx, generation, MqttEvent::Disconnected(e.to_string())).await;
                tokio::time::sleep(retry.delay).await;
            }
        }
        if closing && tx.is_closed() {
            break;
        }
    }
    let _ = emit(&tx, generation, MqttEvent::Closed).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_publish_is_not_counted_as_pending() {
        let opts = rumqttc::MqttOptions::new("test", "broker.invalid", 1883);
        // The event loop is dropped: every publish fails to queue.
        let (client, eventloop) = rumqttc::AsyncClient::new(opts, 8);
        drop(eventloop);
        let client = MqttClient::v4(client);
        assert!(client.publish("t", b"", true).is_err());
        assert_eq!(client.counter().pending(), 0);
        // Refused by the broker: no longer pending, counted apart.
        client.counter().queued.fetch_add(2, Ordering::AcqRel);
        client.counter().acked();
        client.counter().reject();
        assert_eq!(client.counter().pending(), 0);
        assert_eq!(client.counter().rejected(), 1);
    }

    #[test]
    fn full_channel_drops_messages() {
        let (tx, mut rx) = channel();
        let mut dropped = 0;
        for i in 0..(CHANNEL_CAPACITY + 10) {
            let ev = MqttEvent::Message {
                topic: format!("t/{i}"),
                payload: Vec::new(),
                retain: false,
            };
            offer(&tx, 1, ev, &mut dropped);
        }
        assert_eq!(dropped, 10);
        let mut received = 0;
        while rx.try_recv().is_ok() {
            received += 1;
        }
        assert_eq!(received, CHANNEL_CAPACITY);
    }

    fn gate() -> Gate {
        let topics = crate::core::discovery::Topics::new("pc", "homeassistant");
        let mut p = params(Transport::Tcp, "h");
        p.payload_limits = crate::core::commands::payload_limits(&topics);
        p.pre_limits = crate::core::commands::pre_limits(&topics);
        Gate::new(&p)
    }

    fn received(rx: &mut MqttRx) -> Vec<String> {
        let mut topics = Vec::new();
        while let Ok((_, ev)) = rx.try_recv() {
            match ev {
                MqttEvent::Message { topic, .. } => topics.push(topic),
                other => panic!("{other:?}"),
            }
        }
        topics
    }

    /// #81: a flood on a command topic is cut off in the connection task; the dropped
    /// messages never reach the engine's channel, other topics are not affected.
    #[test]
    fn pre_limit_drops_a_flood_before_the_engine() {
        let (tx, mut rx) = channel();
        let mut g = gate();
        let t0 = Instant::now();
        let rich = "teamshalink/pc/toast/rich";
        let big = vec![b'{'; 400 * 1024];
        for _ in 0..50 {
            g.forward(&tx, 1, rich.into(), &big, false, t0);
        }
        g.forward(&tx, 1, "teamshalink/pc/toast/send".into(), b"hi", false, t0);
        g.forward(&tx, 1, "homeassistant/status".into(), b"online", false, t0);
        let got = received(&mut rx);
        assert_eq!(got.iter().filter(|t| *t == rich).count(), 10);
        assert_eq!(got.len(), 12);
        // Nothing was dropped for a full channel: the pre-limit did it.
        assert_eq!(g.full, 0);
        // One more a second later.
        g.forward(
            &tx,
            1,
            rich.into(),
            &big,
            false,
            t0 + Duration::from_secs(1),
        );
        assert_eq!(received(&mut rx), vec![rich.to_owned()]);
    }

    /// #81: an oversized message is dropped by its size and does not use a token.
    #[test]
    fn oversized_messages_do_not_use_tokens() {
        let (tx, mut rx) = channel();
        let mut g = gate();
        let t0 = Instant::now();
        let topic = "teamshalink/pc/settings/set";
        let too_big = vec![b'a'; crate::core::managed::MAX_SETTINGS_SET + 1];
        for _ in 0..20 {
            g.forward(&tx, 1, topic.into(), &too_big, false, t0);
        }
        assert_eq!(received(&mut rx), Vec::<String>::new());
        for _ in 0..10 {
            g.forward(&tx, 1, topic.into(), b"{}", false, t0);
        }
        assert_eq!(received(&mut rx).len(), 6);
    }

    /// v0.2.0 review: a retained message on a command topic uses no pre-limit token; on
    /// other topics (HA's retained birth message) it still goes to the engine.
    #[test]
    fn retained_commands_do_not_use_tokens() {
        let (tx, mut rx) = channel();
        let mut g = gate();
        let t0 = Instant::now();
        let rich = "teamshalink/pc/toast/rich";
        for _ in 0..20 {
            g.forward(&tx, 1, rich.into(), b"{}", true, t0);
        }
        g.forward(&tx, 1, "homeassistant/status".into(), b"online", true, t0);
        assert_eq!(received(&mut rx), vec!["homeassistant/status".to_owned()]);
        for _ in 0..20 {
            g.forward(&tx, 1, rich.into(), b"{}", false, t0);
        }
        assert_eq!(received(&mut rx).len(), 10);
    }

    /// v0.2.0 delta review: a stream of only over-long topics still closes the log window
    /// (and writes its summary) instead of counting on forever in the first one.
    #[test]
    fn long_topics_close_the_log_window() {
        let mut g = gate();
        let t0 = Instant::now();
        for _ in 0..10 {
            g.ignore_topic(t0, BadTopic::TooLong);
        }
        let t1 = t0 + Duration::from_secs(61);
        g.ignore_topic(t1, BadTopic::NotUtf8);
        // The first window was closed at t1 and a new one started there.
        assert_eq!(g.ignored.take_summary(t1), None);
        assert_eq!(g.ignored.take_summary(t1 + Duration::from_secs(60)), None);
    }

    /// #87: an MQTT 5 topic is checked on length before UTF-8, and both kinds go through
    /// the log throttle like the v3.1.1 loop's over-long topics.
    #[test]
    fn v5_topics_are_checked_and_logged_throttled() {
        assert_eq!(
            v5_topic(b"teamshalink/pc/toast/send").unwrap(),
            "teamshalink/pc/toast/send"
        );
        assert_eq!(v5_topic(&[b'a'; MAX_TOPIC]).unwrap().len(), MAX_TOPIC);
        assert_eq!(v5_topic(&[b'a'; MAX_TOPIC + 1]), Err(BadTopic::TooLong));
        assert_eq!(v5_topic(b"t/\xff\xfe"), Err(BadTopic::NotUtf8));
        // Over-long and not UTF-8: the length wins, nothing is copied.
        assert_eq!(v5_topic(&[0xff; MAX_TOPIC + 1]), Err(BadTopic::TooLong));
        assert_ne!(BadTopic::TooLong.reason(), BadTopic::NotUtf8.reason());

        let mut g = gate();
        let t0 = Instant::now();
        // Logged: 1st, 2nd and 4th; the 3rd and 5th only counted.
        for bad in [BadTopic::NotUtf8, BadTopic::TooLong, BadTopic::NotUtf8] {
            g.ignore_topic(t0, bad);
        }
        g.ignore_topic(t0, BadTopic::NotUtf8);
        g.ignore_topic(t0, BadTopic::NotUtf8);
        assert_eq!(
            g.ignored.take_summary(t0 + Duration::from_secs(61)),
            Some(2)
        );
    }

    /// #87: an MQTT 5 broker sends an over-long and a non-UTF-8 topic; both are ignored and
    /// the connection keeps going, so the next message still arrives.
    #[test]
    fn v5_bad_topics_are_ignored_end_to_end() {
        let rt = crate::core::runtime::engine_runtime().unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (level_tx, _level_rx) = tokio::sync::oneshot::channel();
            let broker = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                fake_broker_sending(tcp, level_tx, |level| {
                    assert_eq!(level, 5);
                    let mut out = publish_packet_raw(level, &[b'a'; MAX_TOPIC + 1], b"x", false);
                    out.extend(publish_packet_raw(level, b"t/\xff\xfe", b"x", false));
                    out.extend(publish_packet(level, "end", b"", false));
                    out
                })
                .await;
            });
            let mut p = params(Transport::Tcp, "127.0.0.1");
            p.port = port;
            p.protocol = Protocol::V5;
            let (tx, mut rx) = channel();
            let (client, task) = spawn(&p, 6, tx).unwrap();
            loop {
                let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                    .await
                    .expect("no MQTT event within 10 s")
                    .expect("channel closed");
                match ev {
                    (6, MqttEvent::Connected) => {}
                    (6, MqttEvent::Message { topic, .. }) if topic == "end" => break,
                    other => panic!("unexpected {other:?}"),
                }
            }
            client.disconnect().unwrap();
            task.abort();
            broker.abort();
        });
    }

    /// One QoS-0 PUBLISH packet for protocol `level` (4 or 5).
    fn publish_packet(level: u8, topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
        publish_packet_raw(level, topic.as_bytes(), payload, retain)
    }

    /// [`publish_packet`] with the topic as raw bytes, which need not be valid UTF-8.
    fn publish_packet_raw(level: u8, topic: &[u8], payload: &[u8], retain: bool) -> Vec<u8> {
        let mut body = u16::try_from(topic.len()).unwrap().to_be_bytes().to_vec();
        body.extend_from_slice(topic);
        if level == 5 {
            body.push(0); // no properties
        }
        body.extend_from_slice(payload);
        let mut packet = vec![0x30 | u8::from(retain)];
        let mut len = body.len();
        loop {
            let mut b = u8::try_from(len % 128).unwrap();
            len /= 128;
            if len > 0 {
                b |= 0x80;
            }
            packet.push(b);
            if len == 0 {
                break;
            }
        }
        packet.extend_from_slice(&body);
        packet
    }

    /// v0.2.0 review: the limits reach the connection task through `spawn`, built from the
    /// topics the way the engine builds them. A broker floods `toast/rich` (30 live, one
    /// retained) and sends an oversized `toast/send`; only the burst of 10, one valid
    /// `toast/send` and the end marker arrive.
    fn limits_are_wired_through_spawn(protocol: Protocol) {
        let rt = crate::core::runtime::engine_runtime().unwrap();
        rt.block_on(async move {
            let topics = crate::core::discovery::Topics::new("pc", "homeassistant");
            let rich = topics.toast_rich();
            let send = topics.toast_command();
            let (r, s) = (rich.clone(), send.clone());
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (level_tx, _level_rx) = tokio::sync::oneshot::channel();
            let broker = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                fake_broker_sending(tcp, level_tx, move |level| {
                    let mut out = publish_packet(level, &r, b"{}", true);
                    for _ in 0..30 {
                        out.extend(publish_packet(level, &r, b"{}", false));
                    }
                    let big = vec![b'a'; crate::core::commands::MAX_PAYLOAD + 1];
                    out.extend(publish_packet(level, &s, &big, false));
                    out.extend(publish_packet(level, &s, b"hi", false));
                    out.extend(publish_packet(level, "end", b"", false));
                    out
                })
                .await;
            });
            let mut p = params(Transport::Tcp, "127.0.0.1");
            p.port = port;
            p.protocol = protocol;
            p.payload_limits = crate::core::commands::payload_limits(&topics);
            p.pre_limits = crate::core::commands::pre_limits(&topics);
            let (tx, mut rx) = channel();
            let (client, task) = spawn(&p, 5, tx).unwrap();
            let mut got = Vec::new();
            loop {
                let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                    .await
                    .expect("no MQTT event within 10 s")
                    .expect("channel closed");
                match ev {
                    (5, MqttEvent::Connected) => {}
                    (5, MqttEvent::Message { topic, .. }) if topic == "end" => break,
                    (5, MqttEvent::Message { topic, retain, .. }) => {
                        assert!(!retain);
                        got.push(topic);
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            // 10 is the burst; an 11th is possible when the task stalls for over a second
            // while the flood comes in (a token is refilled per second). Without the
            // pre-limit all 30 would arrive.
            let rich_count = got.iter().filter(|t| **t == rich).count();
            assert!((10..=11).contains(&rich_count), "{rich_count}");
            assert_eq!(got.iter().filter(|t| **t == send).count(), 1);
            assert_eq!(got.len(), rich_count + 1);
            client.disconnect().unwrap();
            task.abort();
            broker.abort();
        });
    }

    #[test]
    fn limits_are_wired_through_spawn_v311() {
        limits_are_wired_through_spawn(Protocol::V311);
    }

    #[test]
    fn limits_are_wired_through_spawn_v5() {
        limits_are_wired_through_spawn(Protocol::V5);
    }

    fn params(t: Transport, host: &str) -> MqttParams {
        MqttParams {
            host: host.into(),
            port: 8083,
            transport: t,
            ws_path: "/mqtt".into(),
            username: String::new(),
            password: Zeroizing::new("secret".into()),
            tls: None,
            client_id: "x".into(),
            protocol: Protocol::V5,
            availability_topic: "a".into(),
            payload_limits: Vec::new(),
            pre_limits: Vec::new(),
        }
    }

    #[test]
    fn addresses() {
        assert_eq!(broker_addr(&params(Transport::Tcp, "ha.local")), "ha.local");
        assert_eq!(
            broker_addr(&params(Transport::Ws, "ha.local")),
            "ws://ha.local:8083/mqtt"
        );
        assert_eq!(
            broker_addr(&params(Transport::Wss, "fd00::1")),
            "wss://[fd00::1]:8083/mqtt"
        );
        assert_eq!(broker_addr(&params(Transport::Tcp, "[fd00::1]")), "fd00::1");
    }

    #[test]
    fn tls_without_config_is_error() {
        assert!(transport(&params(Transport::Tls, "h")).is_err());
        assert!(transport(&params(Transport::Tcp, "h")).is_ok());
    }

    #[test]
    fn resolve_reports_addresses() {
        let rt = crate::core::runtime::engine_runtime().unwrap();
        rt.block_on(async {
            let (tx, mut rx) = channel();
            spawn_resolve("127.0.0.1", 1883, 9, tx);
            let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                .await
                .unwrap();
            match ev {
                Some((9, MqttEvent::Resolved(ips))) => {
                    assert_eq!(ips, vec!["127.0.0.1".parse::<std::net::IpAddr>().unwrap()]);
                }
                other => panic!("{other:?}"),
            }
        });
    }

    #[test]
    fn debug_hides_password() {
        let s = format!("{:?}", params(Transport::Tcp, "h"));
        assert!(!s.contains("secret"));
    }

    // End-to-end connect tests (#28). They run on the production runtime
    // (`runtime::engine_runtime`) against a tiny local broker that only answers CONNECT
    // with a successful CONNACK. Before #28 no test opened a socket, so a runtime without
    // the I/O driver went unnoticed until the app crashed on its first connect.

    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Test-only certificates (`app/testdata/tls`): a throw-away CA (its key was discarded)
    /// and a server certificate for 127.0.0.1/localhost. Not secret.
    const TEST_CA: &[u8] = include_bytes!("../../testdata/tls/ca.pem");
    const TEST_SERVER_CERT: &[u8] = include_bytes!("../../testdata/tls/server.pem");
    const TEST_SERVER_KEY: &[u8] = include_bytes!("../../testdata/tls/server.key");

    /// Reads one CONNECT packet, answers with a successful CONNACK for the same protocol
    /// level, reports the level and then keeps the connection open until the client leaves.
    async fn fake_broker<S: AsyncRead + AsyncWrite + Unpin>(
        s: S,
        level_tx: tokio::sync::oneshot::Sender<u8>,
    ) {
        fake_broker_sending(s, level_tx, |_| Vec::new()).await;
    }

    /// [`fake_broker`] that also sends `extra(level)` right after the CONNACK.
    async fn fake_broker_sending<S: AsyncRead + AsyncWrite + Unpin>(
        mut s: S,
        level_tx: tokio::sync::oneshot::Sender<u8>,
        extra: impl FnOnce(u8) -> Vec<u8>,
    ) {
        let first = s.read_u8().await.unwrap();
        assert_eq!(first >> 4, 1, "first packet must be CONNECT");
        let mut len = 0usize;
        for shift in [0, 7, 14, 21] {
            let b = s.read_u8().await.unwrap();
            len |= usize::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                break;
            }
        }
        let mut body = vec![0u8; len];
        s.read_exact(&mut body).await.unwrap();
        assert_eq!(&body[..6], b"\x00\x04MQTT");
        let level = body[6];
        let connack: &[u8] = match level {
            4 => &[0x20, 0x02, 0x00, 0x00],
            5 => &[0x20, 0x03, 0x00, 0x00, 0x00],
            other => panic!("unexpected protocol level {other}"),
        };
        s.write_all(connack).await.unwrap();
        s.write_all(&extra(level)).await.unwrap();
        s.flush().await.unwrap();
        let _ = level_tx.send(level);
        let mut sink = [0u8; 1024];
        while let Ok(n) = s.read(&mut sink).await {
            if n == 0 {
                break;
            }
        }
    }

    fn tls_acceptor() -> tokio_rustls::TlsAcceptor {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(TEST_SERVER_CERT)
            .collect::<Result<_, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_slice(TEST_SERVER_KEY).unwrap();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        tokio_rustls::TlsAcceptor::from(Arc::new(cfg))
    }

    /// Connects through `spawn` (the production code path) and waits for `Connected`.
    fn connect_end_to_end(
        protocol: Protocol,
        transport: Transport,
        tls: Option<Arc<rustls::ClientConfig>>,
    ) {
        let rt = crate::core::runtime::engine_runtime().unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (level_tx, level_rx) = tokio::sync::oneshot::channel();
            let use_tls = transport.uses_tls();
            let broker = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                if use_tls {
                    let s = tls_acceptor().accept(tcp).await.unwrap();
                    fake_broker(s, level_tx).await;
                } else {
                    fake_broker(tcp, level_tx).await;
                }
            });
            let p = MqttParams {
                host: "127.0.0.1".into(),
                port,
                transport,
                ws_path: "/mqtt".into(),
                username: "user".into(),
                password: Zeroizing::new("pw".into()),
                tls,
                client_id: "teamshalink-test-abcdef".into(),
                protocol,
                availability_topic: "teamshalink/test/availability".into(),
                payload_limits: Vec::new(),
                pre_limits: Vec::new(),
            };
            let (tx, mut rx) = channel();
            let (client, task) = spawn(&p, 7, tx).unwrap();
            let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                .await
                .expect("no MQTT event within 10 s")
                .expect("channel closed");
            match ev {
                (7, MqttEvent::Connected) => {}
                other => panic!("expected Connected, got {other:?}"),
            }
            let want = match protocol {
                Protocol::V311 => 4,
                Protocol::V5 => 5,
            };
            assert_eq!(level_rx.await.unwrap(), want);
            client.disconnect().unwrap();
            task.abort();
            broker.abort();
        });
    }

    fn trusted_test_ca() -> Arc<rustls::ClientConfig> {
        let ca = crate::core::tls::parse_ca_pem(TEST_CA).unwrap();
        Arc::new(crate::core::tls::build_client_config(Vec::new(), ca, None).unwrap())
    }

    #[test]
    fn end_to_end_tcp_v311() {
        connect_end_to_end(Protocol::V311, Transport::Tcp, None);
    }

    #[test]
    fn end_to_end_tcp_v5() {
        connect_end_to_end(Protocol::V5, Transport::Tcp, None);
    }

    #[test]
    fn end_to_end_tls_v311_verified() {
        connect_end_to_end(Protocol::V311, Transport::Tls, Some(trusted_test_ca()));
    }

    #[test]
    fn end_to_end_tls_v5_verified() {
        connect_end_to_end(Protocol::V5, Transport::Tls, Some(trusted_test_ca()));
    }

    /// #28 (a): every host the settings accept must lead to a connection attempt that ends
    /// in an error event, never in a panic (the panic hook would end the app). The broker
    /// accepts TCP and hangs up at once, so TLS, WebSocket and MQTT handshakes all run into
    /// a closed socket. A panic in the connection task drops its sender: `recv` gives `None`.
    #[test]
    fn accepted_settings_never_panic_on_connect() {
        use crate::core::settings::Settings;
        let rt = crate::core::runtime::engine_runtime().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let hangup = tokio::spawn(async move {
                while let Ok((s, _)) = listener.accept().await {
                    drop(s);
                }
            });
            let self_signed = Arc::new(
                crate::core::tls::build_client_config(
                    Vec::new(),
                    Vec::new(),
                    Some(Arc::new(crate::core::tls::CertPin::default())),
                )
                .unwrap(),
            );
            let mut generation = 0;
            for host in ["127.0.0.1", "localhost", "LOCALHOST", "localhost."] {
                for transport in Transport::ALL {
                    for protocol in [Protocol::V311, Protocol::V5] {
                        let settings = Settings {
                            broker_host: host.into(),
                            broker_port: port,
                            transport,
                            protocol,
                            ..Settings::default()
                        };
                        if !settings.blocking_errors().is_empty() {
                            continue;
                        }
                        generation += 1;
                        let p = MqttParams {
                            host: settings.broker_host.clone(),
                            port,
                            transport,
                            ws_path: settings.ws_path.clone(),
                            username: "u".into(),
                            password: Zeroizing::new("p".into()),
                            tls: transport.uses_tls().then(|| self_signed.clone()),
                            client_id: "teamshalink-test".into(),
                            protocol,
                            availability_topic: "teamshalink/test/availability".into(),
                            payload_limits: Vec::new(),
                            pre_limits: Vec::new(),
                        };
                        let (tx, mut rx) = channel();
                        let (_client, task) = spawn(&p, generation, tx).unwrap();
                        let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                            .await
                            .unwrap_or_else(|_| panic!("{host} {transport:?}: no event"));
                        match ev {
                            Some((_, MqttEvent::Disconnected(_))) => {}
                            other => panic!("{host} {transport:?} {protocol:?}: {other:?}"),
                        }
                        task.abort();
                    }
                }
            }
            assert!(generation >= 16, "too few combinations were tried");
            hangup.abort();
        });
    }

    fn self_signed_config(pin: &Arc<crate::core::tls::CertPin>) -> Arc<rustls::ClientConfig> {
        Arc::new(
            crate::core::tls::build_client_config(Vec::new(), Vec::new(), Some(pin.clone()))
                .unwrap(),
        )
    }

    fn test_server_fingerprint() -> crate::core::tls::Fingerprint {
        let der = crate::core::tls::parse_ca_pem(TEST_SERVER_CERT).unwrap();
        crate::core::tls::fingerprint(der[0].as_ref())
    }

    /// #15: without a stored pin the first certificate is trusted and learned.
    #[test]
    fn end_to_end_tls_self_signed_learns_pin() {
        let pin = Arc::new(crate::core::tls::CertPin::new(None));
        connect_end_to_end(Protocol::V5, Transport::Tls, Some(self_signed_config(&pin)));
        assert_eq!(pin.learned(), Some(test_server_fingerprint()));
    }

    /// #15: the pinned certificate connects.
    #[test]
    fn end_to_end_tls_self_signed_pinned() {
        let pin = Arc::new(crate::core::tls::CertPin::new(Some(
            test_server_fingerprint(),
        )));
        connect_end_to_end(
            Protocol::V311,
            Transport::Tls,
            Some(self_signed_config(&pin)),
        );
        assert_eq!(pin.learned(), None);
    }

    /// #15: a different certificate than the pinned one is refused.
    #[test]
    fn end_to_end_tls_changed_certificate_is_refused() {
        let pin = Arc::new(crate::core::tls::CertPin::new(Some([7u8; 32])));
        let cfg = self_signed_config(&pin);
        let rt = crate::core::runtime::engine_runtime().unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let broker = tokio::spawn(async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    // The client aborts the handshake; that error is expected.
                    let _ = tls_acceptor().accept(tcp).await;
                }
            });
            let p = MqttParams {
                host: "127.0.0.1".into(),
                port,
                transport: Transport::Tls,
                ws_path: "/mqtt".into(),
                username: String::new(),
                password: Zeroizing::new(String::new()),
                tls: Some(cfg),
                client_id: "teamshalink-test-abcdef".into(),
                protocol: Protocol::V5,
                availability_topic: "teamshalink/test/availability".into(),
                payload_limits: Vec::new(),
                pre_limits: Vec::new(),
            };
            let (tx, mut rx) = channel();
            let (_client, task) = spawn(&p, 3, tx).unwrap();
            let ev = tokio::time::timeout(Duration::from_secs(10), rx.recv())
                .await
                .expect("no MQTT event within 10 s");
            assert!(
                matches!(ev, Some((3, MqttEvent::Disconnected(_)))),
                "expected a refused connection, got {ev:?}"
            );
            assert_eq!(pin.seen(), Some(test_server_fingerprint()));
            task.abort();
            broker.abort();
        });
    }

    /// Accepts one connection and answers its CONNECT: a new session, as for every clean one.
    async fn accept_session(listener: &TcpListener) -> tokio::net::TcpStream {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 1024];
        let n = s.read(&mut buf).await.unwrap();
        assert!(n > 8 && buf[0] >> 4 == 1, "first packet must be CONNECT");
        let connack: &[u8] = if buf[8] == 5 {
            &[0x20, 0x03, 0x00, 0x00, 0x00]
        } else {
            &[0x20, 0x02, 0x00, 0x00]
        };
        s.write_all(connack).await.unwrap();
        s
    }

    /// Reads for at most `time` or until `what` came by; whether it did.
    async fn receives(s: &mut tokio::net::TcpStream, what: &[u8], time: Duration) -> bool {
        let mut got = Vec::new();
        let end = tokio::time::Instant::now() + time;
        let mut buf = [0u8; 1024];
        while let Ok(Ok(n)) = tokio::time::timeout_at(end, s.read(&mut buf)).await {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
            if got.windows(what.len()).any(|w| w == what) {
                return true;
            }
        }
        false
    }

    /// What rumqttc does with a `QoS` 1 publish (the click on a popup button) when the
    /// connection drops. Every session is a new one, so a publish the broker never
    /// acknowledged is not sent again after the reconnect. But one that is queued when
    /// rumqttc already saw the drop is sent then, however long that took. The engine does not
    /// publish while it knows the connection is down, which leaves the moment before it
    /// knows. See also `popup::click_payload` for a click that arrives late.
    fn publishes_around_a_reconnect(protocol: Protocol) {
        crate::core::runtime::engine_runtime()
            .unwrap()
            .block_on(async {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let mut p = params(Transport::Tcp, "127.0.0.1");
                p.port = listener.local_addr().unwrap().port();
                p.protocol = protocol;
                let (tx, mut rx) = channel();
                let (client, task) = spawn(&p, 1, tx).unwrap();
                let long = Duration::from_secs(10);
                let mut first = accept_session(&listener).await;
                client.publish("t/one", b"unacknowledged", false).unwrap();
                assert!(receives(&mut first, b"unacknowledged", long).await);
                drop(first);
                loop {
                    match rx.recv().await.unwrap().1 {
                        MqttEvent::Disconnected(_) => break,
                        MqttEvent::Connected => {}
                        other => panic!("unexpected {other:?}"),
                    }
                }
                client.publish("t/two", b"after the drop", false).unwrap();
                let mut second = accept_session(&listener).await;
                assert!(receives(&mut second, b"after the drop", long).await);
                let again =
                    receives(&mut second, b"unacknowledged", Duration::from_millis(300)).await;
                assert!(!again, "sent again in a new session");
                task.abort();
            });
    }

    #[test]
    fn publishes_around_a_reconnect_v311() {
        publishes_around_a_reconnect(Protocol::V311);
    }

    #[test]
    fn publishes_around_a_reconnect_v5() {
        publishes_around_a_reconnect(Protocol::V5);
    }
}
