//! Tray icon and menu. Created and updated on the GUI (main) thread.

use std::fmt::Write as _;

use teams_ha_link::core::engine::{MqttStatus, UiState};
use teams_ha_link::core::i18n::{Lang, T, presence_text};
use teams_ha_link::core::signals::Tri;
use tray_icon::menu::{CheckMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

use super::icons::{TrayState, tray_icon};

/// What the user did in the tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    ToggleConnect,
    ToggleAutostart,
    /// Install the ready update now (#93).
    InstallUpdate,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    open: MenuItem,
    connect: MenuItem,
    autostart: CheckMenuItem,
    quit: MenuItem,
    menu: Menu,
    /// "Install update X now", in the menu only while an update is ready.
    install_update: MenuItem,
    /// The version (and language) the item shows; `None` while it is not in the menu.
    ready: Option<(String, Lang)>,
    state: Option<TrayState>,
    tooltip: String,
    lang: Lang,
}

/// Chooses the icon. Meeting state wins over the connection state, because it is the
/// information the user acts on; the tooltip always tells the connection state.
pub fn tray_state(u: &UiState) -> TrayState {
    let d = &u.derived;
    if d.in_meeting == Tri::On {
        if d.teams_mic_muted == Tri::On || d.system_mic_muted == Tri::On {
            TrayState::Muted
        } else {
            TrayState::Meeting
        }
    } else if u.mqtt != MqttStatus::Connected {
        TrayState::Disconnected
    } else {
        TrayState::Idle
    }
}

pub fn tooltip(u: &UiState, lang: Lang) -> String {
    let d = &u.derived;
    let meeting = match d.in_meeting {
        Tri::On => T::InMeeting.get(lang),
        Tri::Off => T::NotInMeeting.get(lang),
        Tri::Unknown => T::Unknown.get(lang),
    };
    let mqtt = match &u.mqtt {
        MqttStatus::Connected => T::MqttConnected.get(lang),
        MqttStatus::Connecting => T::MqttConnecting.get(lang),
        MqttStatus::Disabled => T::MqttDisabled.get(lang),
        MqttStatus::NotConfigured | MqttStatus::InvalidSettings => T::MqttNotConfigured.get(lang),
        MqttStatus::Away => T::MqttAway.get(lang),
        MqttStatus::Disconnected(_) => T::MqttDisconnected.get(lang),
    };
    let mut s = format!(
        "Teams HA Link\n{}: {}\n{}\nMQTT: {}",
        T::Presence.get(lang),
        presence_text(d.presence, lang),
        meeting,
        mqtt
    );
    if d.in_meeting == Tri::On && d.teams_mic_muted == Tri::On {
        let _ = write!(s, "\n{}: {}", T::TeamsMic.get(lang), T::Muted.get(lang));
    }
    // Windows limits tray tooltips to 127 characters.
    s.chars().take(127).collect()
}

impl Tray {
    pub fn new(lang: Lang, autostart: bool, connected_wanted: bool) -> Option<Self> {
        let open = MenuItem::new(T::TrayOpen.get(lang), true, None);
        let connect = MenuItem::new(
            if connected_wanted {
                T::TrayDisconnect.get(lang)
            } else {
                T::TrayConnect.get(lang)
            },
            true,
            None,
        );
        let autostart_item =
            CheckMenuItem::new(T::StartWithWindows.get(lang), true, autostart, None);
        let quit = MenuItem::new(T::TrayQuit.get(lang), true, None);
        let menu = Menu::new();
        let sep = PredefinedMenuItem::separator();
        if let Err(e) = menu.append_items(&[&open, &connect, &autostart_item, &sep, &quit]) {
            tracing::error!(error = %e, "tray menu could not be built");
            return None;
        }
        let icon = match TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip("Teams HA Link")
            .with_icon(tray_icon(TrayState::Disconnected)?)
            .build()
        {
            Ok(i) => i,
            Err(e) => {
                tracing::error!(error = %e, "tray icon could not be created");
                return None;
            }
        };
        Some(Self {
            icon,
            open,
            connect,
            autostart: autostart_item,
            quit,
            menu,
            install_update: MenuItem::new("", true, None),
            ready: None,
            state: Some(TrayState::Disconnected),
            tooltip: String::new(),
            lang,
        })
    }

    pub fn action_for(&self, id: &MenuId) -> Option<TrayAction> {
        if *id == *self.open.id() {
            Some(TrayAction::Open)
        } else if *id == *self.connect.id() {
            Some(TrayAction::ToggleConnect)
        } else if *id == *self.autostart.id() {
            Some(TrayAction::ToggleAutostart)
        } else if *id == *self.install_update.id() {
            Some(TrayAction::InstallUpdate)
        } else if *id == *self.quit.id() {
            Some(TrayAction::Quit)
        } else {
            None
        }
    }

    /// Shows "Install update X now" above Quit while an update is ready, else removes it.
    pub fn set_ready_update(&mut self, version: Option<&str>, lang: Lang) {
        let want = version.map(|v| (v.to_owned(), lang));
        if want == self.ready {
            return;
        }
        if self.ready.is_some() {
            let _ = self.menu.remove(&self.install_update);
        }
        if let Some((v, l)) = &want {
            self.install_update
                .set_text(T::TrayInstallUpdate.get(*l).replace("{}", v));
            // After Open, Connect and Start with Windows; before the separator and Quit.
            if let Err(e) = self.menu.insert(&self.install_update, 3) {
                tracing::warn!(error = %e, "could not add the install item to the tray menu");
                self.ready = None;
                return;
            }
        }
        self.ready = want;
    }

    /// Updates icon, tooltip and menu texts when something changed.
    /// `autostart_enabled`: false while an install runs, which sets autostart itself.
    pub fn update(
        &mut self,
        u: &UiState,
        lang: Lang,
        connect_wanted: bool,
        autostart: bool,
        autostart_enabled: bool,
    ) {
        let st = tray_state(u);
        if self.state != Some(st) {
            if let Some(i) = tray_icon(st) {
                let _ = self.icon.set_icon(Some(i));
            }
            self.state = Some(st);
        }
        let tip = tooltip(u, lang);
        if tip != self.tooltip {
            let _ = self.icon.set_tooltip(Some(&tip));
            self.tooltip = tip;
        }
        if lang != self.lang {
            self.open.set_text(T::TrayOpen.get(lang));
            self.autostart.set_text(T::StartWithWindows.get(lang));
            self.quit.set_text(T::TrayQuit.get(lang));
            self.lang = lang;
        }
        self.connect.set_text(if connect_wanted {
            T::TrayDisconnect.get(lang)
        } else {
            T::TrayConnect.get(lang)
        });
        if self.autostart.is_checked() != autostart {
            self.autostart.set_checked(autostart);
        }
        if self.autostart.is_enabled() != autostart_enabled {
            self.autostart.set_enabled(autostart_enabled);
        }
    }
}
