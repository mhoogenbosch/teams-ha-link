//! Settings model, (de)serialisation and validation.
//!
//! The MQTT password is never stored here in plain text: the field holds the DPAPI-protected
//! blob as hex, produced and consumed by the Windows layer.

use serde::{Deserialize, Serialize};

use super::hapage;
use super::netgate::normalize_mac;
use super::screenshare::SharingToasts;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    #[default]
    Tcp,
    Tls,
    Ws,
    Wss,
}

impl Transport {
    pub const ALL: [Transport; 4] = [
        Transport::Tcp,
        Transport::Tls,
        Transport::Ws,
        Transport::Wss,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Transport::Tcp => "TCP",
            Transport::Tls => "TLS",
            Transport::Ws => "WebSocket",
            Transport::Wss => "WebSocket + TLS",
        }
    }

    pub fn uses_tls(self) -> bool {
        matches!(self, Transport::Tls | Transport::Wss)
    }

    pub fn is_websocket(self) -> bool {
        matches!(self, Transport::Ws | Transport::Wss)
    }

    pub fn default_port(self) -> u16 {
        match self {
            Transport::Tcp => 1883,
            Transport::Tls => 8883,
            Transport::Ws => 80,
            Transport::Wss => 443,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    #[serde(rename = "3.1.1")]
    V311,
    /// MQTT 5 is the default: it is supported by Mosquitto (the Home Assistant add-on)
    /// and every current broker. Files that explicitly store "3.1.1" keep it.
    #[default]
    #[serde(rename = "5")]
    V5,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LanguagePref {
    #[default]
    System,
    English,
    Dutch,
}

/// What the auto-updater does (#2, decision 2026-12-23).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateMode {
    /// Check, download, verify and install by itself at a quiet moment (no meeting or call,
    /// camera and microphone free), then say so in one toast.
    #[default]
    Auto,
    /// Check, download and verify, then ask with a toast (Install / Later).
    Ask,
    /// No automatic check; "Check for updates" still works and then asks.
    Off,
}

/// Persistent settings (`settings.toml`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Whether the app should connect at all (tray "Connect/Disconnect").
    pub mqtt_enabled: bool,
    pub broker_host: String,
    pub broker_port: u16,
    pub transport: Transport,
    pub protocol: Protocol,
    pub ws_path: String,
    pub username: String,
    /// DPAPI-protected password, hex encoded. Empty = no password.
    pub password_protected: String,
    pub allow_self_signed: bool,
    /// SHA-256 of the trusted broker certificate when self-signed certificates are allowed
    /// (64 lowercase hex digits). Empty = trust the first certificate seen (#15). One that
    /// cannot be read stays as it is and matches nothing, see [`Self::cert_pin_damaged`].
    pub cert_pin: String,
    pub ca_file: String,
    pub discovery_prefix: String,
    /// Empty = derived from the machine name.
    pub device_id: String,
    pub home_gateway_macs: Vec<String>,
    pub theme: Theme,
    pub language: LanguagePref,
    /// Random per-installation suffix for the MQTT client id (6 hex digits), so two PCs
    /// that end up with the same device id do not kick each other off the broker.
    pub client_id_suffix: String,
    /// Random id of this installation (16 hex digits), published in the retained info topic
    /// so two PCs with the same device id notice each other (#19). Separate from the
    /// client-id suffix, which the broker and its logs see.
    pub installation_id: String,
    /// Offer "Install for this user" when the app runs from another folder (#38).
    pub install_prompt: bool,
    /// Publish Home Assistant MQTT discovery configs (#70). Off: the companion integration
    /// creates the entities itself, and the app clears its own configs.
    pub ha_discovery: bool,
    /// Home Assistant may change the managed settings over `settings/set` (#59 part 3):
    /// only `ha_discovery`, and only after the user allows it on the PC; never home
    /// networks, broker or TLS settings.
    pub remote_settings: bool,
    /// Revision of the managed settings, raised on every change from either side (#59).
    pub settings_revision: u64,
    /// The auto-updater (#2): looks for a new release on GitHub at start and once a day.
    /// Sends nothing about the user or the PC.
    pub update_mode: UpdateMode,
    /// Publish the name of the default communications playback device as the attribute
    /// `device_name` of `audio_output` (#4). Off by default (hardware information leaves the
    /// PC only when the user turns it on); off: only its kind (headset, speakers, other).
    pub audio_device_name: bool,
    /// Publish the `idle_minutes` sensor (#5): whole minutes since the last keyboard, mouse,
    /// touch or pen input (`GetLastInputInfo`, no hooks, never which key). On by default: it
    /// is one number, sent only to the user's own broker; a series of those minutes in Home
    /// Assistant's recorder does show an activity profile, so the user can turn it off. Off:
    /// nothing is read, the key leaves `features`, the discovery config is emptied and the
    /// retained state cleared.
    pub idle_minutes: bool,
    /// Detect screen sharing in Teams (#3): publish the `screen_sharing` sensor and hold
    /// toasts from Home Assistant back while you share. On by default: the app reads only
    /// whether Teams shows its stop-sharing button, never the screen. Off: nothing is
    /// looked for, toasts are always shown, the key leaves `features`, the discovery config
    /// is emptied and the retained state cleared.
    pub screen_sharing: bool,
    /// What happens to toasts from Home Assistant while you share (#3): queued until the
    /// end (while still current) or dropped. Rich toasts that are not shown are answered
    /// `suppressed`.
    pub sharing_toasts: SharingToasts,
    /// Show camera popups from Home Assistant during a call (#101). On by default; off: a
    /// popup that arrives while `in_meeting` is on is answered `suppressed`, and one on the
    /// screen closes when a call begins.
    pub popup_in_meeting: bool,
    /// The address of the user's Home Assistant, for pages a click in a camera popup opens
    /// ([`super::hapage`]). Typed on this PC only: Home Assistant cannot read or change it,
    /// and it never goes to the broker. Empty (the default): nothing is opened.
    pub ha_url: String,
    /// Open those pages in Home Assistant installed as an app in Edge instead of the browser
    /// ([`super::edgeapp`]). Set on this PC only, like the address. Off by default; without
    /// such an app the browser opens.
    pub ha_open_in_app: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mqtt_enabled: true,
            broker_host: String::new(),
            broker_port: 1883,
            transport: Transport::Tcp,
            protocol: Protocol::V5,
            ws_path: "/mqtt".to_owned(),
            username: String::new(),
            password_protected: String::new(),
            allow_self_signed: false,
            cert_pin: String::new(),
            ca_file: String::new(),
            discovery_prefix: "homeassistant".to_owned(),
            device_id: String::new(),
            home_gateway_macs: Vec::new(),
            theme: Theme::System,
            language: LanguagePref::System,
            client_id_suffix: String::new(),
            installation_id: String::new(),
            install_prompt: true,
            ha_discovery: true,
            remote_settings: true,
            settings_revision: 0,
            update_mode: UpdateMode::Auto,
            audio_device_name: false,
            idle_minutes: true,
            screen_sharing: true,
            sharing_toasts: SharingToasts::Queue,
            popup_in_meeting: true,
            ha_url: String::new(),
            ha_open_in_app: false,
        }
    }
}

/// The managed settings the user changed in the window, relative to what the window had
/// stored (#72 review). The engine applies only these on top of its own managed settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ManagedEdits {
    pub ha_discovery: Option<bool>,
    pub remote_settings: Option<bool>,
}

impl ManagedEdits {
    /// The managed fields that differ between `base` (stored) and `edited` (the draft).
    pub fn between(base: &Settings, edited: &Settings) -> Self {
        Self {
            ha_discovery: (edited.ha_discovery != base.ha_discovery).then_some(edited.ha_discovery),
            remote_settings: (edited.remote_settings != base.remote_settings)
                .then_some(edited.remote_settings),
        }
    }

    /// Applies the edits; returns whether anything changed.
    pub fn apply(&self, s: &mut Settings) -> bool {
        let before = (s.ha_discovery, s.remote_settings);
        if let Some(v) = self.ha_discovery {
            s.ha_discovery = v;
        }
        if let Some(v) = self.remote_settings {
            s.remote_settings = v;
        }
        before != (s.ha_discovery, s.remote_settings)
    }
}

/// Settings fields, for inline error display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Host,
    Port,
    WsPath,
    Username,
    CaFile,
    DiscoveryPrefix,
    DeviceId,
    GatewayMacs,
    HaUrl,
}

/// Validation problems. Rendered into the UI language by the GUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    HostEmpty,
    HostInvalid,
    PortZero,
    WsPathInvalid,
    UsernameInvalid,
    CaFileInvalid,
    PrefixInvalid,
    DeviceIdInvalid,
    MacInvalid(String),
    HaUrlInvalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: Field,
    pub problem: Problem,
}

/// Maximum sizes, to keep a corrupt or hostile settings file harmless. The text limits are
/// in bytes; the window also caps its input fields at these numbers (in characters).
pub const MAX_HOST: usize = 253;
pub const MAX_PATH: usize = 128;
pub const MAX_USER: usize = 256;
pub const MAX_PREFIX: usize = 64;
pub const MAX_DEVICE_ID: usize = 64;
pub const MAX_MACS: usize = 16;
pub const MAX_CA_PATH: usize = 1024;

/// Checks a broker host name or IP literal (no scheme, no port, no path).
pub fn valid_host(h: &str) -> bool {
    if h.is_empty() || h.len() > MAX_HOST {
        return false;
    }
    if h.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    // Bracketed IPv6 literals are accepted too.
    if let Some(inner) = h.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inner.parse::<std::net::Ipv6Addr>().is_ok();
    }
    // A name whose last label is all digits (or a 0x hex number) is not a host name
    // (RFC 3696 §2): Windows would read "192.168" or "1.2.3" as a shortened IPv4 address,
    // so a half-typed address would quietly point somewhere else (#28).
    let last = h.rsplit('.').next().unwrap_or_default();
    let hex = last
        .strip_prefix("0x")
        .or_else(|| last.strip_prefix("0X"))
        .is_some_and(|d| d.chars().all(|c| c.is_ascii_hexdigit()));
    if hex || (!last.is_empty() && last.chars().all(|c| c.is_ascii_digit())) {
        return false;
    }
    h.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// Checks an MQTT topic prefix: no wildcards, no empty levels, conservative characters.
pub fn valid_prefix(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= MAX_PREFIX
        && !p.starts_with('/')
        && !p.ends_with('/')
        && !p.contains("//")
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/'))
}

/// Checks a device id: `[a-z0-9_]{1,64}`.
pub fn valid_device_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_DEVICE_ID
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Turns a machine name into a device id: lowercase, `[a-z0-9_]`, no leading/trailing or
/// doubled underscores.
pub fn sanitize_device_id(machine: &str) -> String {
    let mut out = String::new();
    let mut last_us = true;
    for c in machine.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
        if out.len() >= MAX_DEVICE_ID {
            break;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() { "pc".to_owned() } else { out }
}

fn valid_ws_path(p: &str) -> bool {
    p.starts_with('/')
        && p.len() <= MAX_PATH
        && p.chars()
            .all(|c| c.is_ascii_graphic() && c != '#' && c != '?')
}

fn valid_text(s: &str, max: usize) -> bool {
    s.len() <= max && !s.chars().any(char::is_control)
}

fn valid_ca_path(p: &str) -> bool {
    if p.is_empty() {
        return true;
    }
    if p.len() > MAX_CA_PATH || p.chars().any(char::is_control) {
        return false;
    }
    let lower = p.to_ascii_lowercase();
    [".pem", ".crt", ".cer"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

impl Settings {
    /// Parses `settings.toml`.
    pub fn from_toml(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string_pretty(self)
    }

    /// Makes sure a valid client-id suffix exists. Returns `true` when one was created (the
    /// caller then saves the settings so it stays the same for this installation).
    pub fn ensure_client_id_suffix(&mut self, rnd: u64) -> bool {
        if valid_client_suffix(&self.client_id_suffix) {
            return false;
        }
        self.client_id_suffix = format!("{:06x}", rnd & 0x00ff_ffff);
        true
    }

    /// Makes sure a valid installation id exists. Returns `true` when one was created (the
    /// caller then saves the settings).
    pub fn ensure_installation_id(&mut self, rnd: u64) -> bool {
        if valid_installation_id(&self.installation_id) {
            return false;
        }
        self.installation_id = format!("{rnd:016x}");
        true
    }

    /// Whether the managed settings (#59 part 3) differ from `other`'s.
    pub fn managed_differs(&self, other: &Settings) -> bool {
        self.ha_discovery != other.ha_discovery || self.remote_settings != other.remote_settings
    }

    /// The random per-installation id, if valid (#19).
    pub fn installation(&self) -> Option<&str> {
        valid_installation_id(&self.installation_id).then_some(self.installation_id.as_str())
    }

    /// MQTT client id: `teamshalink-<device_id>-<suffix>`.
    pub fn client_id(&self, device_id: &str) -> String {
        if valid_client_suffix(&self.client_id_suffix) {
            format!("teamshalink-{device_id}-{}", self.client_id_suffix)
        } else {
            format!("teamshalink-{device_id}")
        }
    }

    /// The device id actually used.
    pub fn effective_device_id(&self, machine_name: &str) -> String {
        if self.device_id.is_empty() {
            sanitize_device_id(machine_name)
        } else {
            self.device_id.clone()
        }
    }

    /// True when enough is configured to try a connection.
    pub fn is_configured(&self) -> bool {
        !self.broker_host.is_empty()
    }

    /// Validates every field that is in use; the window shows the same ones. The WebSocket
    /// path and the CA file keep their value while the transport does not use them, and count
    /// again as soon as it does. An empty host is allowed (not configured yet) but reported.
    pub fn validate(&self) -> Vec<FieldError> {
        let mut e = Vec::new();
        let mut push = |field, problem| e.push(FieldError { field, problem });
        if self.broker_host.is_empty() {
            push(Field::Host, Problem::HostEmpty);
        } else if !valid_host(&self.broker_host) {
            push(Field::Host, Problem::HostInvalid);
        }
        if self.broker_port == 0 {
            push(Field::Port, Problem::PortZero);
        }
        if self.transport.is_websocket() && !valid_ws_path(&self.ws_path) {
            push(Field::WsPath, Problem::WsPathInvalid);
        }
        if !valid_text(&self.username, MAX_USER) {
            push(Field::Username, Problem::UsernameInvalid);
        }
        if self.transport.uses_tls() && !valid_ca_path(&self.ca_file) {
            push(Field::CaFile, Problem::CaFileInvalid);
        }
        if !valid_prefix(&self.discovery_prefix) {
            push(Field::DiscoveryPrefix, Problem::PrefixInvalid);
        }
        if !self.device_id.is_empty() && !valid_device_id(&self.device_id) {
            push(Field::DeviceId, Problem::DeviceIdInvalid);
        }
        if !self.ha_url.is_empty() && !hapage::valid_base(&self.ha_url) {
            push(Field::HaUrl, Problem::HaUrlInvalid);
        }
        if self.home_gateway_macs.len() > MAX_MACS {
            push(Field::GatewayMacs, Problem::MacInvalid(String::new()));
        }
        for m in &self.home_gateway_macs {
            if normalize_mac(m).is_none() {
                push(
                    Field::GatewayMacs,
                    Problem::MacInvalid(m.chars().take(40).collect()),
                );
            }
        }
        e
    }

    /// Validation errors that block saving. An empty host does not block saving.
    pub fn blocking_errors(&self) -> Vec<FieldError> {
        self.validate()
            .into_iter()
            .filter(|e| e.problem != Problem::HostEmpty)
            .collect()
    }

    /// Whether a save accepts these settings: no blocking errors once normalised.
    pub fn can_be_saved(&self) -> bool {
        let mut s = self.clone();
        s.normalize();
        s.blocking_errors().is_empty()
    }

    /// Validation errors that keep the app from connecting. A wrong Home Assistant address
    /// (possible in a file edited by hand) only means that no page opens
    /// ([`hapage::page`]); it does not stop MQTT.
    pub fn connection_errors(&self) -> Vec<FieldError> {
        self.blocking_errors()
            .into_iter()
            .filter(|e| e.field != Field::HaUrl)
            .collect()
    }

    /// A certificate is pinned but its fingerprint cannot be read (a damaged or hand-edited
    /// file). It matches no certificate until the user trusts one; it is never taken for
    /// "no certificate pinned yet".
    pub fn cert_pin_damaged(&self) -> bool {
        !self.cert_pin.is_empty() && super::tls::parse_fingerprint(&self.cert_pin).is_none()
    }

    /// Whether an empty pin in `new` is only out of date: these settings hold a readable one
    /// for the same broker, and self-signed certificates are allowed in both. Every way to
    /// forget a certificate on purpose changes one of those, or clears a damaged pin.
    pub fn keeps_pin_over(&self, new: &Settings) -> bool {
        new.cert_pin.is_empty()
            && !self.cert_pin.is_empty()
            && !self.cert_pin_damaged()
            && self.allow_self_signed
            && new.allow_self_signed
            && self.transport.uses_tls()
            && self.transport == new.transport
            && self.broker_host == new.broker_host
            && self.broker_port == new.broker_port
    }

    /// Normalises the settings: spaces around texts, the form of the certificate
    /// fingerprint, and MAC addresses (lowercase, colon separated, no duplicates).
    pub fn normalize(&mut self) {
        let mut macs: Vec<String> = self
            .home_gateway_macs
            .iter()
            .map(|m| normalize_mac(m).unwrap_or_else(|| m.trim().to_owned()))
            .filter(|m| !m.is_empty())
            .collect();
        macs.dedup();
        let mut seen = std::collections::HashSet::new();
        macs.retain(|m| seen.insert(m.clone()));
        self.home_gateway_macs = macs;
        self.broker_host = self.broker_host.trim().to_owned();
        self.discovery_prefix = self.discovery_prefix.trim().to_owned();
        self.device_id = self.device_id.trim().to_owned();
        self.ca_file = self.ca_file.trim().to_owned();
        self.ha_url = self.ha_url.trim().to_owned();
        if !(self.allow_self_signed && self.transport.uses_tls()) {
            self.cert_pin.clear();
        } else if let Some(fp) = super::tls::parse_fingerprint(&self.cert_pin) {
            self.cert_pin = super::tls::fingerprint_hex(&fp);
        }
        // Otherwise empty (first use) or damaged: a damaged one is kept, because an empty
        // one would trust the first certificate seen.
    }

    /// Forgets the pinned certificate when it belonged to another broker address (#15).
    pub fn drop_pin_if_broker_changed(&mut self, old: &Settings) {
        if self.broker_host != old.broker_host
            || self.broker_port != old.broker_port
            || self.transport != old.transport
        {
            self.cert_pin.clear();
        }
    }
}

/// True for a well-formed installation id (16 lowercase hex digits).
pub fn valid_installation_id(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// True for a well-formed client-id suffix (6 lowercase hex digits).
pub fn valid_client_suffix(s: &str) -> bool {
    s.len() == 6
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Hex encoding for the protected password blob.
pub fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Hex decoding; `None` on invalid input.
pub fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || s.len() > 64 * 1024 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_roundtrip() {
        let s = Settings::default();
        let t = s.to_toml().unwrap();
        assert_eq!(Settings::from_toml(&t).unwrap(), s);
        assert_eq!(Settings::from_toml("").unwrap(), s);
    }

    /// #59 part 3 / #70: the managed settings survive a restart; an older file gets
    /// discovery and remote management on, at revision 0.
    #[test]
    fn managed_settings_persist() {
        let old = Settings::from_toml("broker_host = \"mqtt.local\"\n").unwrap();
        assert!(old.ha_discovery && old.remote_settings);
        assert_eq!(old.settings_revision, 0);
        let s = Settings {
            ha_discovery: false,
            remote_settings: false,
            settings_revision: 7,
            ..Settings::default()
        };
        let back = Settings::from_toml(&s.to_toml().unwrap()).unwrap();
        assert_eq!(back, s);
        assert!(!s.managed_differs(&back));
        let other = Settings {
            ha_discovery: true,
            ..back
        };
        assert!(s.managed_differs(&other));
    }

    #[test]
    fn mqtt5_is_default_and_explicit_311_is_kept() {
        assert_eq!(Settings::default().protocol, Protocol::V5);
        assert_eq!(Settings::from_toml("").unwrap().protocol, Protocol::V5);
        let old = Settings::from_toml("protocol = \"3.1.1\"\n").unwrap();
        assert_eq!(old.protocol, Protocol::V311);
        let back = Settings::from_toml(&old.to_toml().unwrap()).unwrap();
        assert_eq!(back.protocol, Protocol::V311);
        let v5 = Settings::from_toml("protocol = \"5\"\n").unwrap();
        assert_eq!(v5.protocol, Protocol::V5);
    }

    #[test]
    fn partial_file_uses_defaults() {
        let s = Settings::from_toml("broker_host = \"ha.local\"\ntransport = \"wss\"\n").unwrap();
        assert_eq!(s.broker_host, "ha.local");
        assert_eq!(s.transport, Transport::Wss);
        assert_eq!(s.discovery_prefix, "homeassistant");
        // A settings file from before the updater (#2) updates automatically.
        assert_eq!(s.update_mode, UpdateMode::Auto);
        for (text, mode) in [
            ("auto", UpdateMode::Auto),
            ("ask", UpdateMode::Ask),
            ("off", UpdateMode::Off),
        ] {
            let s = Settings::from_toml(&format!("update_mode = \"{text}\"\n")).unwrap();
            assert_eq!(s.update_mode, mode);
        }
    }

    #[test]
    fn garbage_is_error() {
        assert!(Settings::from_toml("broker_port = \"abc\"").is_err());
        assert!(Settings::from_toml("transport = \"carrier-pigeon\"").is_err());
        assert!(Settings::from_toml("=====").is_err());
    }

    #[test]
    fn host_validation() {
        assert!(valid_host("homeassistant.local"));
        assert!(valid_host("192.168.1.10"));
        assert!(valid_host("fd00::1"));
        assert!(valid_host("[fd00::1]"));
        assert!(valid_host("mqtt"));
        assert!(!valid_host(""));
        assert!(!valid_host("mqtt://host"));
        assert!(!valid_host("host:1883"));
        assert!(!valid_host("host name"));
        assert!(!valid_host("-bad.example"));
        assert!(!valid_host(&"a".repeat(300)));
        // #28: partial or shortened IPv4 addresses are not host names.
        for partial in [
            "1",
            "192",
            "192.",
            "192.168",
            "192.168.20",
            "1.2.3",
            "0x7f000001",
            "10.0x1",
        ] {
            assert!(!valid_host(partial), "{partial}");
        }
        assert!(valid_host("192.168.20.72"));
        assert!(valid_host("1.2.3.4"));
        assert!(valid_host("mqtt1"));
        assert!(valid_host("ha-01.example.com"));
        assert!(valid_host("123abc.example"));
    }

    #[test]
    fn prefix_and_device_id() {
        assert!(valid_prefix("homeassistant"));
        assert!(valid_prefix("ha/discovery"));
        assert!(!valid_prefix(""));
        assert!(!valid_prefix("ha/#"));
        assert!(!valid_prefix("ha/+/x"));
        assert!(!valid_prefix("/ha"));
        assert!(!valid_prefix("ha//x"));
        assert!(valid_device_id("my_pc_01"));
        assert!(!valid_device_id("My-PC"));
        assert!(!valid_device_id(""));
    }

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_device_id("DSC-LAPTOP 01"), "dsc_laptop_01");
        assert_eq!(sanitize_device_id("--Wéird__Name--"), "w_ird_name");
        assert_eq!(sanitize_device_id("###"), "pc");
        assert!(sanitize_device_id(&"X".repeat(200)).len() <= 64);
        assert!(valid_device_id(&sanitize_device_id("Any Thing!")));
    }

    #[test]
    fn validate_reports_fields() {
        let mut s = Settings {
            broker_host: "bad host".into(),
            broker_port: 0,
            transport: Transport::Wss,
            ws_path: "no-slash".into(),
            discovery_prefix: "a/#".into(),
            device_id: "UPPER".into(),
            home_gateway_macs: vec!["zz".into()],
            ca_file: "C:\\certs\\ca.exe".into(),
            ..Settings::default()
        };
        let fields: Vec<Field> = s.validate().iter().map(|e| e.field).collect();
        for f in [
            Field::Host,
            Field::Port,
            Field::WsPath,
            Field::DiscoveryPrefix,
            Field::DeviceId,
            Field::GatewayMacs,
            Field::CaFile,
        ] {
            assert!(fields.contains(&f), "{f:?} missing");
        }
        s = Settings::default();
        assert_eq!(s.validate().len(), 1); // only "host empty"
        assert_eq!(s.blocking_errors(), vec![]);
    }

    /// A wrong value in a field that the transport does not use, and that the window hides,
    /// never blocks saving. It is kept, also in the file, and counts again with a transport
    /// that uses it.
    #[test]
    fn a_hidden_field_does_not_block_saving() {
        for transport in Transport::ALL {
            let mut s = Settings {
                broker_host: "ha.local".into(),
                transport,
                ws_path: "no-slash".into(),
                ca_file: r"C:\certs\ca.exe".into(),
                ..Settings::default()
            };
            s.normalize();
            let s = Settings::from_toml(&s.to_toml().unwrap()).unwrap();
            assert_eq!(s.ca_file, r"C:\certs\ca.exe");
            assert_eq!(s.ws_path, "no-slash");
            let mut want = Vec::new();
            if transport.is_websocket() {
                want.push(Field::WsPath);
            }
            if transport.uses_tls() {
                want.push(Field::CaFile);
            }
            for errors in [s.blocking_errors(), s.connection_errors()] {
                let fields: Vec<Field> = errors.iter().map(|e| e.field).collect();
                assert_eq!(fields, want, "{transport:?}");
            }
        }
    }

    #[test]
    fn home_assistant_address() {
        assert_eq!(Settings::from_toml("").unwrap().ha_url, "");
        let mut s = Settings {
            ha_url: " https://ha.example.com:8123/ ".into(),
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.ha_url, "https://ha.example.com:8123/");
        assert_eq!(s.blocking_errors(), []);
        for bad in ["ha.example.com", "https://ha.example.com/lovelace", "x:y"] {
            s.ha_url = bad.into();
            let e = s.blocking_errors();
            assert_eq!(e.len(), 1, "{bad}");
            assert_eq!(
                (e[0].field, &e[0].problem),
                (Field::HaUrl, &Problem::HaUrlInvalid)
            );
            // Shown in the window, but the app still connects (review N2).
            assert_eq!(s.connection_errors(), []);
        }
    }

    #[test]
    fn open_in_app_is_off_until_chosen() {
        // A settings file from before this setting.
        let old = Settings::from_toml("ha_url = \"https://ha.example.com\"\n").unwrap();
        assert!(!old.ha_open_in_app);
        let on = Settings {
            ha_open_in_app: true,
            ..old
        };
        let back = Settings::from_toml(&on.to_toml().unwrap()).unwrap();
        assert!(back.ha_open_in_app);
    }

    #[test]
    fn normalize_macs() {
        let mut s = Settings {
            home_gateway_macs: vec![
                "AA-BB-CC-DD-EE-FF".into(),
                "aa:bb:cc:dd:ee:ff".into(),
                " ".into(),
            ],
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.home_gateway_macs, vec!["aa:bb:cc:dd:ee:ff".to_owned()]);
    }

    #[test]
    fn installation_id_is_its_own_random_id() {
        let mut s = Settings::default();
        assert_eq!(s.installation(), None);
        assert!(s.ensure_client_id_suffix(0x1234_5678_9abc));
        assert!(s.ensure_installation_id(0x0123_4567_89ab_cdef));
        assert_eq!(s.installation(), Some("0123456789abcdef"));
        assert_ne!(s.installation(), Some(s.client_id_suffix.as_str()));
        assert!(!s.ensure_installation_id(5));
        let back = Settings::from_toml(&s.to_toml().unwrap()).unwrap();
        assert_eq!(back.installation(), Some("0123456789abcdef"));
        s.installation_id = "0123456789ABCDEF".into();
        assert_eq!(s.installation(), None);
        assert!(s.ensure_installation_id(1));
        assert_eq!(s.installation(), Some("0000000000000001"));
    }

    #[test]
    fn client_id_suffix_is_created_once() {
        let mut s = Settings::default();
        assert!(s.ensure_client_id_suffix(0x1234_5678_9abc));
        assert_eq!(s.client_id_suffix, "789abc");
        assert!(!s.ensure_client_id_suffix(1));
        assert_eq!(s.client_id("my_pc"), "teamshalink-my_pc-789abc");
        // Survives a save/load round trip.
        let back = Settings::from_toml(&s.to_toml().unwrap()).unwrap();
        assert_eq!(back.client_id_suffix, "789abc");
        // A damaged value is replaced.
        s.client_id_suffix = "XYZ".into();
        assert_eq!(s.client_id("my_pc"), "teamshalink-my_pc");
        assert!(s.ensure_client_id_suffix(0x00ab_cdef));
        assert_eq!(s.client_id_suffix, "abcdef");
    }

    #[test]
    fn cert_pin_is_normalised_and_bound_to_the_broker() {
        let fp = "AB:".repeat(31) + "AB";
        let mut s = Settings {
            broker_host: "mqtt.local".into(),
            transport: Transport::Tls,
            allow_self_signed: true,
            cert_pin: fp,
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.cert_pin, "ab".repeat(32));
        // An empty pin is the first use and stays empty.
        let mut first = s.clone();
        first.cert_pin.clear();
        first.normalize();
        assert_eq!(first.cert_pin, "");
        assert!(!first.cert_pin_damaged() && !s.cert_pin_damaged());
        let mut off = s.clone();
        off.allow_self_signed = false;
        off.normalize();
        assert_eq!(off.cert_pin, "");
        let mut same = s.clone();
        same.discovery_prefix = "ha".into();
        same.drop_pin_if_broker_changed(&s);
        assert_eq!(same.cert_pin, s.cert_pin);
        let mut moved = s.clone();
        moved.broker_port = 8884;
        moved.drop_pin_if_broker_changed(&s);
        assert_eq!(moved.cert_pin, "");
    }

    /// A fingerprint that cannot be read is never made empty: empty means "trust the first
    /// certificate seen".
    #[test]
    fn a_damaged_pin_is_kept() {
        let good = "ab".repeat(32);
        for bad in [
            "not a fingerprint",
            " ",
            &good[..62],
            &format!("{good}ab"),
            &"+a".repeat(32),
            "\u{0}\u{202e}é",
        ] {
            let mut s = Settings {
                broker_host: "mqtt.local".into(),
                transport: Transport::Tls,
                allow_self_signed: true,
                cert_pin: bad.into(),
                ..Settings::default()
            };
            s.normalize();
            let s = Settings::from_toml(&s.to_toml().unwrap()).unwrap();
            assert_eq!(s.cert_pin, bad);
            assert!(s.cert_pin_damaged());
        }
    }

    #[test]
    fn hex() {
        let b = vec![0u8, 1, 0xab, 0xff];
        assert_eq!(from_hex(&to_hex(&b)).unwrap(), b);
        assert!(from_hex("abc").is_none());
        assert!(from_hex("zz").is_none());
    }
}
