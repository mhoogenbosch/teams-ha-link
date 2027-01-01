//! MQTT topics and Home Assistant discovery payloads.
//!
//! Statistics sensors and their `state_class`:
//! * `meeting_minutes_today`, `meetings_today`, `meeting_minutes_week`, `meetings_week`:
//!   `total_increasing`. They only grow during a day/week and drop to 0 at midnight/Monday;
//!   HA's long-term statistics treat such a drop as the start of a new meter cycle, which is
//!   exactly right.
//! * `meeting_minutes_total`, `meetings_total`: `total_increasing`, lifetime counters that only
//!   reset when the user resets the statistics. These are the best source for `utility_meter`
//!   and statistics graphs, because they catch up correctly after an offline period.
//! * `meeting_minutes_yesterday`, `meeting_minutes_last_week`, `meetings_last_week`: no
//!   `state_class` (they are reports, not meters, so they should not get long-term statistics).
//! * `current_meeting_minutes`, `minutes_since_last_meeting` (#8): `measurement`. They go up
//!   and back to 0 all day, so they are no meters; `minutes_since_last_meeting` is unknown
//!   (`None`) until the first meeting this app has seen.
//! * `teams_log_health` (#7): diagnostic `enum`; `teams_log_last_valid`: diagnostic
//!   `timestamp` of the last log line with a recognised header (never the line itself).
//! * `audio_output` (#4): `enum` (`headset`, `speakers`, `other`, `unknown`), with the
//!   attribute `device_name` on `audio_output/attributes` (see [`super::audiooutput`]).
//! * `idle_minutes` (#5): `measurement`, minutes since the last keyboard, mouse, touch or pen input (see
//!   [`super::idle`]). The user can turn it off (setting `idle_minutes`, on by default): then
//!   it leaves `features` and its config is cleared like with discovery off.
//! * `screen_sharing` (#3): binary sensor, you share your screen in Teams (see
//!   [`super::screenshare`]). The user can turn it off like `idle_minutes` (setting
//!   `screen_sharing`, on by default).

use serde_json::{Map, Value, json};

use super::audiooutput::AudioOutput;
use super::loghealth::LogHealth;
use super::presence::Presence;
use super::{APP_VERSION, REPO_URL, arch_name};

/// Base of our own topic namespace.
pub const BASE: &str = "teamshalink";

/// All topics for one device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topics {
    pub device_id: String,
    pub discovery_prefix: String,
}

impl Topics {
    pub fn new(device_id: &str, discovery_prefix: &str) -> Self {
        Self {
            device_id: device_id.to_owned(),
            discovery_prefix: discovery_prefix.to_owned(),
        }
    }

    pub fn base(&self) -> String {
        format!("{BASE}/{}", self.device_id)
    }

    pub fn availability(&self) -> String {
        format!("{}/availability", self.base())
    }

    pub fn state(&self, key: &str) -> String {
        format!("{}/{key}/state", self.base())
    }

    pub fn attributes(&self, key: &str) -> String {
        format!("{}/{key}/attributes", self.base())
    }

    /// Retained app description for tools that want to find Teams HA Link instances.
    pub fn info(&self) -> String {
        format!("{}/info", self.base())
    }

    pub fn mic_mute_command(&self) -> String {
        format!("{}/system_mic_muted/set", self.base())
    }

    pub fn toast_command(&self) -> String {
        format!("{}/toast/send", self.base())
    }

    /// Retained hourly statistics for the companion's backfill (#59).
    pub fn stats_hourly(&self) -> String {
        format!("{}/stats/hourly", self.base())
    }

    /// The companion asks for (part of) the hourly statistics again (#59).
    pub fn stats_request(&self) -> String {
        format!("{}/stats/request", self.base())
    }

    /// Retained topics outside the entities that the app publishes (protocol 2, #59). They
    /// are cleared together with the entities' topics.
    pub fn extra_retained(&self) -> Vec<String> {
        vec![self.stats_hourly(), self.settings_state(), self.meeting()]
    }

    /// A camera popup (#101): a window with a large picture.
    pub fn popup_show(&self) -> String {
        format!("{}/popup/show", self.base())
    }

    /// A newer picture for the open popup (`popup_refresh`), live only.
    pub fn popup_update(&self) -> String {
        format!("{}/popup/update", self.base())
    }

    /// What came of a button that left the popup open (`popup_keep_open`), live only.
    pub fn popup_feedback(&self) -> String {
        format!("{}/popup/feedback", self.base())
    }

    /// The answer to a `popup/show` (#101), not retained.
    pub fn popup_result(&self) -> String {
        format!("{}/popup/result", self.base())
    }

    /// Rich toast with image and buttons (#59).
    pub fn toast_rich(&self) -> String {
        format!("{}/toast/rich", self.base())
    }

    /// The meeting you are in (#59 part 4), retained; empty outside a meeting.
    pub fn meeting(&self) -> String {
        format!("{}/meeting", self.base())
    }

    /// The managed settings (#59 part 3), retained.
    pub fn settings_state(&self) -> String {
        format!("{}/settings/state", self.base())
    }

    /// Home Assistant changes managed settings (#59 part 3).
    pub fn settings_set(&self) -> String {
        format!("{}/settings/set", self.base())
    }

    /// The answer to a `settings/set` (#59 part 3), not retained.
    pub fn settings_result(&self) -> String {
        format!("{}/settings/result", self.base())
    }

    /// The outcome of a rich toast (#59), not retained.
    pub fn toast_result(&self) -> String {
        format!("{}/toast/result", self.base())
    }

    /// Home Assistant asks to look for an update now (#94, `update_install`).
    pub fn update_install(&self) -> String {
        format!("{}/update/install", self.base())
    }

    /// The answers to `update/install` (#94), not retained.
    pub fn update_result(&self) -> String {
        format!("{}/update/result", self.base())
    }

    /// HA's birth/LWT topic.
    pub fn ha_status(&self) -> String {
        format!("{}/status", self.discovery_prefix)
    }

    pub fn unique_id(&self, key: &str) -> String {
        format!("teamshalink_{}_{key}", self.device_id)
    }

    pub fn config(&self, component: &str, key: &str) -> String {
        format!(
            "{}/{component}/teamshalink_{}/{key}/config",
            self.discovery_prefix, self.device_id
        )
    }

    /// Topics the app subscribes to.
    pub fn subscriptions(&self) -> Vec<String> {
        vec![
            self.mic_mute_command(),
            self.toast_command(),
            self.ha_status(),
            // Our own retained info: another PC with the same device id shows up here (#19).
            self.info(),
            self.stats_request(),
            self.toast_rich(),
            self.settings_set(),
            self.update_install(),
            self.popup_show(),
            self.popup_update(),
            self.popup_feedback(),
        ]
    }
}

/// Entity kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Component {
    BinarySensor,
    Sensor,
    Switch,
    Notify,
}

impl Component {
    pub fn as_str(self) -> &'static str {
        match self {
            Component::BinarySensor => "binary_sensor",
            Component::Sensor => "sensor",
            Component::Switch => "switch",
            Component::Notify => "notify",
        }
    }
}

/// Static description of one entity.
#[derive(Clone, Copy, Debug)]
pub struct EntityDef {
    pub key: &'static str,
    pub component: Component,
    pub name: &'static str,
    pub icon: &'static str,
    pub device_class: Option<&'static str>,
    pub state_class: Option<&'static str>,
    pub unit: Option<&'static str>,
    pub diagnostic: bool,
}

const fn bs(key: &'static str, name: &'static str, icon: &'static str) -> EntityDef {
    EntityDef {
        key,
        component: Component::BinarySensor,
        name,
        icon,
        device_class: None,
        state_class: None,
        unit: None,
        diagnostic: false,
    }
}

const fn minutes(
    key: &'static str,
    name: &'static str,
    state_class: Option<&'static str>,
) -> EntityDef {
    EntityDef {
        key,
        component: Component::Sensor,
        name,
        icon: "mdi:timer-outline",
        device_class: Some("duration"),
        state_class,
        unit: Some("min"),
        diagnostic: false,
    }
}

const fn count(
    key: &'static str,
    name: &'static str,
    state_class: Option<&'static str>,
) -> EntityDef {
    EntityDef {
        key,
        component: Component::Sensor,
        name,
        icon: "mdi:counter",
        device_class: None,
        state_class,
        unit: None,
        diagnostic: false,
    }
}

const TI: Option<&str> = Some("total_increasing");
const MEASUREMENT: Option<&str> = Some("measurement");

/// Every entity the app publishes.
pub const ENTITIES: &[EntityDef] = &[
    EntityDef {
        device_class: Some("running"),
        ..bs("teams_running", "Teams running", "mdi:microsoft-teams")
    },
    bs("in_meeting", "In meeting", "mdi:account-group"),
    bs(
        "teams_mic_muted",
        "Teams microphone muted",
        "mdi:microphone-off",
    ),
    bs("video_on", "Video on", "mdi:video"),
    bs("mic_in_use", "Microphone in use", "mdi:microphone"),
    bs("camera_in_use", "Camera in use", "mdi:webcam"),
    bs("session_locked", "Session locked", "mdi:monitor-lock"),
    bs("screen_sharing", "Screen sharing", "mdi:monitor-share"),
    EntityDef {
        device_class: Some("plug"),
        ..bs("on_ac_power", "On AC power", "mdi:power-plug")
    },
    bs("docked", "External display", "mdi:monitor"),
    EntityDef {
        key: "presence",
        component: Component::Sensor,
        name: "Presence",
        icon: "mdi:account-circle",
        device_class: Some("enum"),
        state_class: None,
        unit: None,
        diagnostic: false,
    },
    minutes("meeting_minutes_today", "Meeting minutes today", TI),
    minutes("meeting_minutes_week", "Meeting minutes this week", TI),
    minutes(
        "meeting_minutes_yesterday",
        "Meeting minutes yesterday",
        None,
    ),
    minutes(
        "meeting_minutes_last_week",
        "Meeting minutes last week",
        None,
    ),
    minutes("meeting_minutes_total", "Meeting minutes total", TI),
    count("meetings_today", "Meetings today", TI),
    count("meetings_week", "Meetings this week", TI),
    count("meetings_last_week", "Meetings last week", None),
    count("meetings_total", "Meetings total", TI),
    minutes(
        "current_meeting_minutes",
        "Current meeting minutes",
        MEASUREMENT,
    ),
    EntityDef {
        icon: "mdi:timer-sand",
        ..minutes(
            "minutes_since_last_meeting",
            "Minutes since last meeting",
            MEASUREMENT,
        )
    },
    EntityDef {
        key: "audio_output",
        component: Component::Sensor,
        name: "Audio output",
        icon: "mdi:headset",
        device_class: Some("enum"),
        state_class: None,
        unit: None,
        diagnostic: false,
    },
    EntityDef {
        icon: "mdi:account-clock-outline",
        ..minutes("idle_minutes", "Idle minutes", MEASUREMENT)
    },
    EntityDef {
        icon: "mdi:monitor-multiple",
        ..count("display_count", "Displays", MEASUREMENT)
    },
    EntityDef {
        key: "teams_log_health",
        component: Component::Sensor,
        name: "Teams log health",
        icon: "mdi:file-document-check-outline",
        device_class: Some("enum"),
        state_class: None,
        unit: None,
        diagnostic: true,
    },
    EntityDef {
        key: "teams_log_last_valid",
        component: Component::Sensor,
        name: "Teams log last valid line",
        icon: "mdi:file-clock-outline",
        device_class: Some("timestamp"),
        state_class: None,
        unit: None,
        diagnostic: true,
    },
    EntityDef {
        key: "system_mic_muted",
        component: Component::Switch,
        name: "System microphone muted",
        icon: "mdi:microphone-off",
        device_class: Some("switch"),
        state_class: None,
        unit: None,
        diagnostic: false,
    },
    EntityDef {
        key: "toast",
        component: Component::Notify,
        name: "Toast",
        icon: "mdi:message-badge",
        device_class: None,
        state_class: None,
        unit: None,
        diagnostic: false,
    },
];

/// Device block shared by all entities.
pub fn device_block(t: &Topics, pc_name: &str) -> Value {
    json!({
        "identifiers": [format!("teamshalink_{}", t.device_id)],
        "name": format!("Teams HA Link ({pc_name})"),
        "manufacturer": "Teams HA Link",
        "model": "Windows tray app",
        "sw_version": APP_VERSION,
        "hw_version": arch_name(),
    })
}

/// Version of the `info` payload layout. Bump only on incompatible changes; new fields
/// may be added without a bump.
///
/// Protocol 2 (#59) adds topics, not a new layout, so it is announced per capability in
/// `features` ([`CAPABILITIES`]) and this number stays 1: the companion v0.1.2 accepts
/// exactly protocol 1 and would show a repair and refuse new PCs on a 2.
pub const INFO_PROTOCOL: u32 = 1;

/// Protocol 2 capabilities (#59), listed in `features` after the entity keys. The companion
/// switches a feature on only when its capability is listed.
/// * `stats_hourly`: `stats/hourly` and `stats/request` (see [`super::backfill`]).
/// * `toast_rich`: `toast/rich` and `toast/result` (see [`super::richtoast`]).
/// * `managed_settings`: `settings/state`, `settings/set` and `settings/result` (see
///   [`super::managed`]).
/// * `ha_discovery_setting`: the managed setting `ha_discovery` exists (#70).
/// * `meeting`: retained `meeting` (see [`super::meeting`]).
/// * `popup_image` (#101): `popup/show` and `popup/result` (see [`super::popup`]). New
///   topics, not a new layout: like `update_install` it needs no new `protocol`.
/// * `popup_actions`: `popup/show` also takes `path` and `buttons`, and `popup/result` can
///   hold a `button`. An app without it refuses those fields.
/// * `popup_refresh`: `popup/update`, newer pictures for the open popup.
/// * `popup_keep_open`: `popup/show` also takes `keep_open` and `keep_open_time`,
///   `popup/result` can hold `open`, and `popup/feedback`. An app without it refuses the
///   fields.
pub const CAPABILITIES: &[&str] = &[
    "stats_hourly",
    "toast_rich",
    "managed_settings",
    "ha_discovery_setting",
    "meeting",
    CAP_POPUP_IMAGE,
    CAP_POPUP_ACTIONS,
    CAP_POPUP_REFRESH,
    CAP_POPUP_KEEP_OPEN,
];

/// Protocol 2 capability (#101): camera popups, see [`super::popup`].
pub const CAP_POPUP_IMAGE: &str = "popup_image";
/// Buttons and pages in a camera popup, see [`super::popup`].
pub const CAP_POPUP_ACTIONS: &str = "popup_actions";
/// Newer pictures for the open camera popup, see [`super::popup`].
pub const CAP_POPUP_REFRESH: &str = "popup_refresh";
/// A popup button that leaves the popup open, see [`super::popup`].
pub const CAP_POPUP_KEEP_OPEN: &str = "popup_keep_open";

/// Protocol 2 capability (#94): `update/install` and `update/result` (see
/// [`super::updaterequest`]). Listed after [`CAPABILITIES`], and only by a copy whose
/// updater runs (the installed copy); a copy started from elsewhere never updates itself.
pub const CAP_UPDATE_INSTALL: &str = "update_install";

/// Retained `teamshalink/<device_id>/info` payload. Holds only static facts about this app
/// install: no broker details, no credentials and no Teams or meeting data. `features`
/// lists the entity keys this version publishes, then its protocol 2 [`CAPABILITIES`],
/// then [`CAP_UPDATE_INSTALL`] when `update_install` (the updater runs). The entities the
/// user can turn off ([`Optional`]) are listed only while they are on.
pub fn info_payload(
    t: &Topics,
    pc_name: &str,
    installation: Option<&str>,
    update_install: bool,
    optional: Optional,
) -> String {
    let features: Vec<&str> = ENTITIES
        .iter()
        .map(|e| e.key)
        .filter(|k| entity_on(k, optional))
        .chain(CAPABILITIES.iter().copied())
        .chain(update_install.then_some(CAP_UPDATE_INSTALL))
        .collect();
    let mut v = json!({
        "protocol": INFO_PROTOCOL,
        "version": APP_VERSION,
        "arch": arch_name(),
        "device_id": t.device_id,
        "name": format!("Teams HA Link ({pc_name})"),
        "features": features,
    });
    if let Some(id) = installation {
        v["installation"] = json!(id);
    }
    v.to_string()
}

/// The entity key of the idle-minutes sensor (#5), which the user can turn off.
pub const IDLE_MINUTES: &str = "idle_minutes";
/// The entity key of the screen-sharing sensor (#3), which the user can turn off.
pub const SCREEN_SHARING: &str = super::screenshare::SCREEN_SHARING;

/// The entities the user can turn off, as the settings have them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Optional {
    /// Setting `idle_minutes` (#5).
    pub idle_minutes: bool,
    /// Setting `screen_sharing` (#3).
    pub screen_sharing: bool,
}

impl Optional {
    /// Every optional entity on (the defaults).
    pub const ALL: Self = Self {
        idle_minutes: true,
        screen_sharing: true,
    };
}

/// Whether the entity `key` is published with the optional entities as given: every
/// entity except [`IDLE_MINUTES`] and [`SCREEN_SHARING`] always is.
pub fn entity_on(key: &str, optional: Optional) -> bool {
    match key {
        IDLE_MINUTES => optional.idle_minutes,
        SCREEN_SHARING => optional.screen_sharing,
        _ => true,
    }
}

/// The `options` of an `enum` sensor.
fn enum_options(key: &str) -> Option<Vec<&'static str>> {
    match key {
        "presence" => Some(Presence::ALL.iter().map(|p| p.as_str()).collect()),
        "teams_log_health" => Some(LogHealth::ALL.iter().map(|h| h.as_str()).collect()),
        "audio_output" => Some(AudioOutput::ALL.iter().map(|o| o.as_str()).collect()),
        _ => None,
    }
}

/// Builds one discovery config.
pub fn config_payload(t: &Topics, pc_name: &str, e: &EntityDef) -> Value {
    let mut m = Map::new();
    m.insert("name".into(), json!(e.name));
    m.insert("unique_id".into(), json!(t.unique_id(e.key)));
    m.insert(
        "default_entity_id".into(),
        json!(format!("{}.{}", e.component.as_str(), t.unique_id(e.key))),
    );
    m.insert("icon".into(), json!(e.icon));
    m.insert("availability_topic".into(), json!(t.availability()));
    m.insert("payload_available".into(), json!("online"));
    m.insert("payload_not_available".into(), json!("offline"));
    m.insert("device".into(), device_block(t, pc_name));
    m.insert(
        "origin".into(),
        json!({"name": "Teams HA Link", "sw_version": APP_VERSION, "support_url": REPO_URL}),
    );
    if let Some(dc) = e.device_class {
        m.insert("device_class".into(), json!(dc));
    }
    if let Some(sc) = e.state_class {
        m.insert("state_class".into(), json!(sc));
    }
    if let Some(u) = e.unit {
        m.insert("unit_of_measurement".into(), json!(u));
    }
    if e.diagnostic {
        m.insert("entity_category".into(), json!("diagnostic"));
    }
    match e.component {
        Component::BinarySensor => {
            m.insert("state_topic".into(), json!(t.state(e.key)));
            m.insert("payload_on".into(), json!("ON"));
            m.insert("payload_off".into(), json!("OFF"));
        }
        Component::Sensor => {
            m.insert("state_topic".into(), json!(t.state(e.key)));
            if let Some(opts) = enum_options(e.key) {
                m.insert("options".into(), json!(opts));
            }
            if matches!(e.key, "meeting_minutes_today" | "audio_output") {
                m.insert("json_attributes_topic".into(), json!(t.attributes(e.key)));
            }
        }
        Component::Switch => {
            m.insert("state_topic".into(), json!(t.state(e.key)));
            m.insert("command_topic".into(), json!(t.mic_mute_command()));
            m.insert("payload_on".into(), json!("ON"));
            m.insert("payload_off".into(), json!("OFF"));
            m.insert("state_on".into(), json!("ON"));
            m.insert("state_off".into(), json!("OFF"));
            m.insert("optimistic".into(), json!(false));
            m.insert("retain".into(), json!(false));
        }
        Component::Notify => {
            m.insert("command_topic".into(), json!(t.toast_command()));
            m.insert("retain".into(), json!(false));
        }
    }
    Value::Object(m)
}

/// What the app publishes on its discovery topics (#70): with `ha_discovery` on the full
/// configs, off an empty retained payload on exactly the same topics, which removes them.
/// The config of an optional entity ([`Optional`]) is also emptied while the user has it
/// off (#5, #3).
/// Only this device's own config topics, never anything else under the prefix.
pub fn discovery_publishes(
    t: &Topics,
    pc_name: &str,
    on: bool,
    optional: Optional,
) -> Vec<(String, String)> {
    ENTITIES
        .iter()
        .zip(all_configs(t, pc_name))
        .map(|(e, (topic, payload))| {
            if on && entity_on(e.key, optional) {
                (topic, payload)
            } else {
                (topic, String::new())
            }
        })
        .collect()
}

/// All discovery messages as (topic, payload).
pub fn all_configs(t: &Topics, pc_name: &str) -> Vec<(String, String)> {
    ENTITIES
        .iter()
        .map(|e| {
            (
                t.config(e.component.as_str(), e.key),
                config_payload(t, pc_name, e).to_string(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Topics {
        Topics::new("my_pc", "homeassistant")
    }

    #[test]
    fn info_payload_layout() {
        assert_eq!(t().info(), "teamshalink/my_pc/info");
        let v: Value = serde_json::from_str(&info_payload(
            &t(),
            "MY-PC",
            Some("a1b2c3"),
            false,
            Optional::ALL,
        ))
        .unwrap();
        let obj = v.as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "arch",
                "device_id",
                "features",
                "installation",
                "name",
                "protocol",
                "version"
            ]
        );
        assert_eq!(v["protocol"], 1);
        assert_eq!(v["version"], APP_VERSION);
        assert_eq!(v["arch"], arch_name());
        assert_eq!(v["device_id"], "my_pc");
        assert_eq!(v["name"], "Teams HA Link (MY-PC)");
        let features: Vec<&str> = v["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap())
            .collect();
        assert_eq!(features.len(), ENTITIES.len() + CAPABILITIES.len());
        assert!(features.contains(&"in_meeting"));
        assert!(features.contains(&"stats_hourly"));
        assert!(features.contains(&"toast_rich"));
        assert!(features.contains(&"managed_settings"));
        assert!(features.contains(&"ha_discovery_setting"));
        assert!(features.contains(&"meeting"));
        assert!(features.contains(&"system_mic_muted"));
        assert!(features.contains(&"toast"));
        assert!(features.contains(&CAP_POPUP_IMAGE));
        assert!(features.contains(&CAP_POPUP_ACTIONS));
        assert!(features.contains(&"popup_keep_open"));
        assert!(!features.contains(&CAP_UPDATE_INSTALL));
    }

    /// #94: `update_install` is listed only by a copy whose updater runs, after the other
    /// capabilities.
    #[test]
    fn update_install_capability_follows_the_updater() {
        let v: Value =
            serde_json::from_str(&info_payload(&t(), "PC", None, true, Optional::ALL)).unwrap();
        let features = v["features"].as_array().unwrap();
        assert_eq!(features.len(), ENTITIES.len() + CAPABILITIES.len() + 1);
        assert_eq!(features.last().unwrap(), CAP_UPDATE_INSTALL);
        let v: Value =
            serde_json::from_str(&info_payload(&t(), "PC", None, false, Optional::ALL)).unwrap();
        assert!(
            !v["features"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == CAP_UPDATE_INSTALL)
        );
    }

    /// #59: the companion v0.1.2 (protocol 1) must keep working. It accepts only
    /// `protocol == 1`, reads at most 64 features of `[a-z0-9_]{1,64}` and at most 4096 bytes,
    /// and ignores unknown fields.
    #[test]
    fn info_stays_compatible_with_companion_v0_1_2() {
        let long = "x".repeat(64);
        let p = info_payload(
            &Topics::new(&long, "homeassistant"),
            &long,
            Some("0123456789abcdef"),
            true,
            Optional::ALL,
        );
        assert!(p.len() <= 4096, "{} bytes", p.len());
        let v: Value = serde_json::from_str(&p).unwrap();
        assert_eq!(v["protocol"], 1);
        let features = v["features"].as_array().unwrap();
        assert!(features.len() <= 64);
        for f in features {
            let f = f.as_str().unwrap();
            assert!(
                (1..=64).contains(&f.len())
                    && f.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "{f}"
            );
        }
        // The entity keys come first, unchanged.
        for (f, e) in features.iter().zip(ENTITIES) {
            assert_eq!(f, e.key);
        }
    }

    #[test]
    fn topics() {
        let t = t();
        assert_eq!(t.availability(), "teamshalink/my_pc/availability");
        assert_eq!(t.state("presence"), "teamshalink/my_pc/presence/state");
        assert_eq!(
            t.config("sensor", "presence"),
            "homeassistant/sensor/teamshalink_my_pc/presence/config"
        );
        assert_eq!(t.unique_id("presence"), "teamshalink_my_pc_presence");
        assert_eq!(t.ha_status(), "homeassistant/status");
        assert_eq!(t.stats_hourly(), "teamshalink/my_pc/stats/hourly");
        assert_eq!(t.stats_request(), "teamshalink/my_pc/stats/request");
        assert_eq!(t.toast_rich(), "teamshalink/my_pc/toast/rich");
        assert_eq!(t.toast_result(), "teamshalink/my_pc/toast/result");
        assert_eq!(t.settings_state(), "teamshalink/my_pc/settings/state");
        assert_eq!(t.meeting(), "teamshalink/my_pc/meeting");
        assert_eq!(t.settings_set(), "teamshalink/my_pc/settings/set");
        assert_eq!(t.settings_result(), "teamshalink/my_pc/settings/result");
        assert_eq!(t.update_install(), "teamshalink/my_pc/update/install");
        assert_eq!(t.update_result(), "teamshalink/my_pc/update/result");
        assert_eq!(t.popup_show(), "teamshalink/my_pc/popup/show");
        assert_eq!(t.popup_result(), "teamshalink/my_pc/popup/result");
        assert_eq!(t.popup_feedback(), "teamshalink/my_pc/popup/feedback");
        assert_eq!(t.subscriptions().len(), 11);
        // Everything the app subscribes to or publishes stays in its own namespace (the
        // broker ACL allows only `teamshalink/<device_id>/#`), except HA's status topic.
        let published = [
            t.toast_result(),
            t.settings_result(),
            t.update_result(),
            t.popup_result(),
        ];
        for topic in t
            .subscriptions()
            .iter()
            .chain(t.extra_retained().iter())
            .chain(published.iter())
        {
            assert!(
                topic.starts_with("teamshalink/my_pc/") || *topic == t.ha_status(),
                "{topic}"
            );
        }
    }

    #[test]
    fn every_entity_has_config() {
        let cfgs = all_configs(&t(), "MY-PC");
        assert_eq!(cfgs.len(), ENTITIES.len());
        let mut uids = std::collections::HashSet::new();
        for (topic, payload) in &cfgs {
            assert!(topic.ends_with("/config"));
            let v: Value = serde_json::from_str(payload).unwrap();
            assert_eq!(v["availability_topic"], "teamshalink/my_pc/availability");
            assert_eq!(v["device"]["name"], "Teams HA Link (MY-PC)");
            assert_eq!(v["device"]["manufacturer"], "Teams HA Link");
            assert_eq!(v["device"]["model"], "Windows tray app");
            assert_eq!(v["device"]["sw_version"], APP_VERSION);
            let uid = v["unique_id"].as_str().unwrap().to_owned();
            assert!(uid.starts_with("teamshalink_my_pc_"));
            assert!(v["default_entity_id"].as_str().unwrap().ends_with(&uid));
            assert!(uids.insert(uid));
        }
    }

    /// #4: `audio_output` is an `enum` sensor with its attributes topic, and an entity key
    /// in `features`, so the companion creates it only for an app that has it.
    #[test]
    fn audio_output_sensor() {
        let e = ENTITIES.iter().find(|e| e.key == "audio_output").unwrap();
        let v = config_payload(&t(), "PC", e);
        assert_eq!(v["device_class"], "enum");
        assert_eq!(
            v["options"],
            json!(["headset", "speakers", "other", "unknown"])
        );
        assert_eq!(
            v["json_attributes_topic"],
            "teamshalink/my_pc/audio_output/attributes"
        );
        assert_eq!(v["state_topic"], "teamshalink/my_pc/audio_output/state");
        assert!(v.get("entity_category").is_none());
        assert!(info_payload(&t(), "PC", None, false, Optional::ALL).contains("\"audio_output\""));
    }

    /// #6: displays and mains power.
    #[test]
    fn hardware_sensors() {
        let get = |k: &str| {
            let e = ENTITIES.iter().find(|e| e.key == k).unwrap();
            (e.component, config_payload(&t(), "PC", e))
        };
        let (c, v) = get("display_count");
        assert_eq!(c, Component::Sensor);
        assert_eq!(v["state_class"], "measurement");
        assert!(v.get("unit_of_measurement").is_none());
        assert!(v.get("device_class").is_none());
        let (c, v) = get("on_ac_power");
        assert_eq!(c, Component::BinarySensor);
        assert_eq!(v["device_class"], "plug");
        let (c, v) = get("docked");
        assert_eq!(c, Component::BinarySensor);
        assert!(v.get("device_class").is_none());
        let info = info_payload(&t(), "PC", None, false, Optional::ALL);
        for key in ["display_count", "on_ac_power", "docked"] {
            assert!(info.contains(&format!("\"{key}\"")), "{key}");
        }
    }

    #[test]
    fn presence_enum_options() {
        let e = ENTITIES.iter().find(|e| e.key == "presence").unwrap();
        let v = config_payload(&t(), "PC", e);
        assert_eq!(v["device_class"], "enum");
        assert_eq!(v["options"].as_array().unwrap().len(), 10);
        assert!(
            v["options"]
                .as_array()
                .unwrap()
                .contains(&json!("do_not_disturb"))
        );
    }

    #[test]
    fn meeting_timing_sensors() {
        for key in ["current_meeting_minutes", "minutes_since_last_meeting"] {
            let e = ENTITIES.iter().find(|e| e.key == key).unwrap();
            let v = config_payload(&t(), "PC", e);
            assert_eq!(v["unit_of_measurement"], "min", "{key}");
            assert_eq!(v["device_class"], "duration", "{key}");
            assert_eq!(v["state_class"], "measurement", "{key}");
            assert!(v.get("entity_category").is_none(), "{key}");
        }
        let features = info_payload(&t(), "PC", None, false, Optional::ALL);
        assert!(features.contains("\"current_meeting_minutes\""));
        assert!(features.contains("\"minutes_since_last_meeting\""));
    }

    #[test]
    fn teams_log_health_sensors() {
        let get = |k: &str| {
            let e = ENTITIES.iter().find(|e| e.key == k).unwrap();
            config_payload(&t(), "PC", e)
        };
        let h = get("teams_log_health");
        assert_eq!(h["device_class"], "enum");
        assert_eq!(h["entity_category"], "diagnostic");
        assert_eq!(
            h["options"],
            json!(["ok", "stale", "unknown_format", "not_found"])
        );
        assert!(h.get("unit_of_measurement").is_none());
        assert!(h.get("state_class").is_none());
        let l = get("teams_log_last_valid");
        assert_eq!(l["device_class"], "timestamp");
        assert_eq!(l["entity_category"], "diagnostic");
        assert!(l.get("options").is_none());
        let features = info_payload(&t(), "PC", None, false, Optional::ALL);
        assert!(features.contains("\"teams_log_health\""));
        assert!(features.contains("\"teams_log_last_valid\""));
    }

    #[test]
    fn switch_is_not_optimistic() {
        let e = ENTITIES
            .iter()
            .find(|e| e.key == "system_mic_muted")
            .unwrap();
        let v = config_payload(&t(), "PC", e);
        assert_eq!(v["optimistic"], false);
        assert_eq!(v["command_topic"], "teamshalink/my_pc/system_mic_muted/set");
    }

    #[test]
    fn stats_state_classes() {
        let get = |k: &str| {
            let e = ENTITIES.iter().find(|e| e.key == k).unwrap();
            config_payload(&t(), "PC", e)
        };
        assert_eq!(
            get("meeting_minutes_total")["state_class"],
            "total_increasing"
        );
        assert_eq!(get("meetings_total")["state_class"], "total_increasing");
        assert_eq!(get("meeting_minutes_today")["unit_of_measurement"], "min");
        assert!(
            get("meeting_minutes_yesterday")
                .get("state_class")
                .is_none()
        );
        assert_eq!(
            get("meeting_minutes_today")["json_attributes_topic"],
            "teamshalink/my_pc/meeting_minutes_today/attributes"
        );
    }

    /// #70: discovery off clears exactly our own configs; on publishes them in full.
    #[test]
    fn discovery_publishes_on_and_off() {
        for (prefix, id) in [("homeassistant", "my_pc"), ("ha_test", "other_pc")] {
            let t = Topics::new(id, prefix);
            let on = discovery_publishes(&t, "PC", true, Optional::ALL);
            let off = discovery_publishes(&t, "PC", false, Optional::ALL);
            assert_eq!(on, all_configs(&t, "PC"));
            assert_eq!(on.len(), off.len());
            assert_ne!(on.len(), 0);
            let own = format!("teamshalink_{id}/");
            for ((t_on, p_on), (t_off, p_off)) in on.iter().zip(&off) {
                assert_eq!(t_on, t_off);
                assert!(t_on.starts_with(&format!("{prefix}/")), "{t_on}");
                assert!(t_on.contains(&own) && t_on.ends_with("/config"), "{t_on}");
                assert!(p_on.starts_with('{'));
                assert_eq!(p_off, "");
            }
            // On, off, on: the same configs again.
            assert_eq!(discovery_publishes(&t, "PC", true, Optional::ALL), on);
        }
    }

    /// #5: `idle_minutes` is a `duration` sensor in minutes with `state_class: measurement`
    /// (it goes up and back to 0 all day); off, it leaves `features` and its config is
    /// emptied, and nothing else changes.
    #[test]
    fn idle_minutes_sensor() {
        let e = ENTITIES.iter().find(|e| e.key == IDLE_MINUTES).unwrap();
        let v = config_payload(&t(), "PC", e);
        assert_eq!(v["unit_of_measurement"], "min");
        assert_eq!(v["device_class"], "duration");
        assert_eq!(v["state_class"], "measurement");
        assert_eq!(v["icon"], "mdi:account-clock-outline");
        assert_eq!(v["state_topic"], "teamshalink/my_pc/idle_minutes/state");
        assert!(v.get("entity_category").is_none());
        assert!(v.get("json_attributes_topic").is_none());

        let features = |on: bool| -> Vec<String> {
            let opt = Optional {
                idle_minutes: on,
                ..Optional::ALL
            };
            let v: Value =
                serde_json::from_str(&info_payload(&t(), "PC", None, false, opt)).unwrap();
            v["features"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f.as_str().unwrap().to_owned())
                .collect()
        };
        let with = features(true);
        let without = features(false);
        assert!(with.iter().any(|f| f == IDLE_MINUTES));
        assert!(!without.iter().any(|f| f == IDLE_MINUTES));
        assert_eq!(with.len(), without.len() + 1);

        let on = discovery_publishes(&t(), "PC", true, Optional::ALL);
        let off = discovery_publishes(
            &t(),
            "PC",
            true,
            Optional {
                idle_minutes: false,
                ..Optional::ALL
            },
        );
        assert_eq!(on.len(), off.len());
        let idle_topic = t().config("sensor", IDLE_MINUTES);
        for ((t_on, p_on), (t_off, p_off)) in on.iter().zip(&off) {
            assert_eq!(t_on, t_off);
            if *t_on == idle_topic {
                assert!(p_on.starts_with('{'));
                assert_eq!(p_off, "", "the idle config is removed");
            } else {
                assert_eq!(p_on, p_off, "{t_on}");
            }
        }
        // Discovery off clears it whatever the setting.
        assert!(
            discovery_publishes(&t(), "PC", false, Optional::ALL)
                .iter()
                .all(|(_, p)| p.is_empty())
        );
        let none = Optional {
            idle_minutes: false,
            screen_sharing: false,
        };
        assert!(entity_on("presence", none));
        assert!(!entity_on(IDLE_MINUTES, none));
        assert!(!entity_on(SCREEN_SHARING, none));
        assert!(entity_on(SCREEN_SHARING, Optional::ALL));
    }

    /// #3: `screen_sharing` is a plain binary sensor (no device class fits); off, it leaves
    /// `features` and its config is emptied, and nothing else changes.
    #[test]
    fn screen_sharing_sensor() {
        let e = ENTITIES.iter().find(|e| e.key == SCREEN_SHARING).unwrap();
        let v = config_payload(&t(), "PC", e);
        assert_eq!(v["icon"], "mdi:monitor-share");
        assert_eq!(v["state_topic"], "teamshalink/my_pc/screen_sharing/state");
        assert_eq!(v["payload_on"], "ON");
        assert_eq!(v["payload_off"], "OFF");
        assert!(v.get("device_class").is_none());
        assert!(v.get("entity_category").is_none());
        let off = Optional {
            screen_sharing: false,
            ..Optional::ALL
        };
        let features = |o: Optional| -> Vec<String> {
            let v: Value = serde_json::from_str(&info_payload(&t(), "PC", None, false, o)).unwrap();
            v["features"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f.as_str().unwrap().to_owned())
                .collect()
        };
        assert!(features(Optional::ALL).iter().any(|f| f == SCREEN_SHARING));
        assert!(!features(off).iter().any(|f| f == SCREEN_SHARING));
        assert_eq!(features(Optional::ALL).len(), features(off).len() + 1);
        let with = discovery_publishes(&t(), "PC", true, Optional::ALL);
        let without = discovery_publishes(&t(), "PC", true, off);
        let topic = t().config("binary_sensor", SCREEN_SHARING);
        for ((t_on, p_on), (_, p_off)) in with.iter().zip(&without) {
            if *t_on == topic {
                assert!(p_on.starts_with('{'));
                assert_eq!(p_off, "", "the config is removed");
            } else {
                assert_eq!(p_on, p_off, "{t_on}");
            }
        }
    }
}
