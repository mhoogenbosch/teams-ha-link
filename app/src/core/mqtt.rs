//! MQTT connection handling on top of `rumqttc` (MQTT 3.1.1 and 5).
//!
//! The connection task reconnects with exponential back-off (1 s → 60 s, jitter) and reports
//! [`MqttEvent`]s to the engine. Inbound publishes larger than the limit are dropped here.

use std::sync::Arc;
use std::time::Duration;

use rumqttc::{TlsConfiguration, Transport as RTransport};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use super::backoff::Backoff;
use super::commands::MAX_PAYLOAD;
use super::settings::{Protocol, Transport};

/// Packet size limit for incoming packets. Larger packets make rumqttc drop the connection,
/// smaller-but-too-large payloads are dropped by the engine.
const MAX_INCOMING_PACKET: usize = 16 * 1024;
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

/// Events from the connection task.
#[derive(Debug)]
pub enum MqttEvent {
    Connected,
    Disconnected(String),
    Message {
        topic: String,
        payload: Vec<u8>,
    },
    /// The task ended after a clean disconnect.
    Closed,
}

/// A cheap, clonable handle for publishing.
#[derive(Clone, Debug)]
pub enum MqttClient {
    V4(rumqttc::AsyncClient),
    V5(rumqttc::v5::AsyncClient),
}

impl MqttClient {
    /// Queues a QoS-1 publish without waiting. Fails when the request queue is full.
    pub fn publish(&self, topic: &str, payload: &[u8], retain: bool) -> Result<(), String> {
        match self {
            MqttClient::V4(c) => c
                .try_publish(topic, rumqttc::QoS::AtLeastOnce, retain, payload.to_vec())
                .map_err(|e| e.to_string()),
            MqttClient::V5(c) => c
                .try_publish(
                    topic,
                    rumqttc::v5::mqttbytes::QoS::AtLeastOnce,
                    retain,
                    payload.to_vec(),
                )
                .map_err(|e| e.to_string()),
        }
    }

    pub fn subscribe(&self, topic: &str) -> Result<(), String> {
        match self {
            MqttClient::V4(c) => c
                .try_subscribe(topic, rumqttc::QoS::AtLeastOnce)
                .map_err(|e| e.to_string()),
            MqttClient::V5(c) => c
                .try_subscribe(topic, rumqttc::v5::mqttbytes::QoS::AtLeastOnce)
                .map_err(|e| e.to_string()),
        }
    }

    pub fn disconnect(&self) -> Result<(), String> {
        match self {
            MqttClient::V4(c) => c.try_disconnect().map_err(|e| e.to_string()),
            MqttClient::V5(c) => c.try_disconnect().map_err(|e| e.to_string()),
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

/// Starts the connection task.
pub fn spawn(
    p: &MqttParams,
    generation: u64,
    tx: UnboundedSender<(u64, MqttEvent)>,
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
            let handle = tokio::spawn(run_v4(eventloop, generation, tx));
            Ok((MqttClient::V4(client), handle))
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
            let handle = tokio::spawn(run_v5(eventloop, generation, tx));
            Ok((MqttClient::V5(client), handle))
        }
    }
}

async fn run_v4(
    mut el: rumqttc::EventLoop,
    generation: u64,
    tx: UnboundedSender<(u64, MqttEvent)>,
) {
    use rumqttc::{ConnectReturnCode, Event, Outgoing, Packet};
    let send = |ev| tx.send((generation, ev)).is_ok();
    let mut backoff = Backoff::default();
    let mut closing = false;
    loop {
        match el.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                if ack.code == ConnectReturnCode::Success {
                    backoff.reset();
                    let _ = send(MqttEvent::Connected);
                } else {
                    let _ = send(MqttEvent::Disconnected(format!("refused: {:?}", ack.code)));
                }
            }
            Ok(Event::Incoming(Packet::Publish(p))) => {
                if p.payload.len() <= MAX_PAYLOAD && p.topic.len() <= 512 {
                    let _ = send(MqttEvent::Message {
                        topic: p.topic,
                        payload: p.payload.to_vec(),
                    });
                } else {
                    tracing::warn!("ignored oversized inbound message");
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
                let _ = send(MqttEvent::Disconnected(e.to_string()));
                tokio::time::sleep(backoff.next_delay()).await;
            }
        }
        if closing && tx.is_closed() {
            break;
        }
    }
    let _ = send(MqttEvent::Closed);
}

async fn run_v5(
    mut el: rumqttc::v5::EventLoop,
    generation: u64,
    tx: UnboundedSender<(u64, MqttEvent)>,
) {
    use rumqttc::Outgoing;
    use rumqttc::v5::Event;
    use rumqttc::v5::mqttbytes::v5::{ConnectReturnCode, Packet};
    let send = |ev| tx.send((generation, ev)).is_ok();
    let mut backoff = Backoff::default();
    let mut closing = false;
    loop {
        match el.poll().await {
            Ok(Event::Incoming(Packet::ConnAck(ack))) => {
                if ack.code == ConnectReturnCode::Success {
                    backoff.reset();
                    let _ = send(MqttEvent::Connected);
                } else {
                    let _ = send(MqttEvent::Disconnected(format!("refused: {:?}", ack.code)));
                }
            }
            Ok(Event::Incoming(Packet::Publish(p))) => {
                if p.payload.len() <= MAX_PAYLOAD && p.topic.len() <= 512 {
                    if let Ok(topic) = String::from_utf8(p.topic.to_vec()) {
                        let _ = send(MqttEvent::Message {
                            topic,
                            payload: p.payload.to_vec(),
                        });
                    }
                } else {
                    tracing::warn!("ignored oversized inbound message");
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
                let _ = send(MqttEvent::Disconnected(e.to_string()));
                tokio::time::sleep(backoff.next_delay()).await;
            }
        }
        if closing && tx.is_closed() {
            break;
        }
    }
    let _ = send(MqttEvent::Closed);
}

#[cfg(test)]
mod tests {
    use super::*;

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
            protocol: Protocol::V311,
            availability_topic: "a".into(),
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
    fn debug_hides_password() {
        let s = format!("{:?}", params(Transport::Tcp, "h"));
        assert!(!s.contains("secret"));
    }
}
