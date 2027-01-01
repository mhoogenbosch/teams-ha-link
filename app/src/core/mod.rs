//! Platform-independent logic.

pub mod audiooutput;
pub mod backfill;
pub mod backoff;
pub mod brand;
pub mod camerabutton;
pub mod capture;
pub mod commands;
pub mod debounce;
pub mod discovery;
pub mod edgeapp;
pub mod engine;
pub mod files;
pub mod graphics;
pub mod hapage;
pub mod hardware;
pub mod i18n;
pub mod ico;
pub mod idle;
pub mod install;
pub mod instance;
pub mod logging;
pub mod loghealth;
pub mod logparse;
pub mod logtail;
pub mod managed;
pub mod meeting;
pub mod micbutton;
pub mod mqtt;
pub mod netgate;
pub mod panicguard;
pub mod place;
pub mod popup;
pub mod presence;
pub mod probe;
pub mod proctree;
pub mod ratelimit;
pub mod richtoast;
pub mod runtime;
pub mod screenshare;
pub mod settings;
pub mod signals;
pub mod stats;
pub mod tls;
pub mod toast;
pub mod toastimage;
pub mod update;
pub mod updaterequest;

/// Application version, from Cargo.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Fixed repository URL. Together with the manuals the only fixed web addresses the app opens;
/// a page of the user's own Home Assistant comes from [`hapage`].
pub const REPO_URL: &str = "https://github.com/mhoogenbosch/teams-ha-link";
/// Fixed manual URLs.
pub const MANUAL_URL_EN: &str =
    "https://github.com/mhoogenbosch/teams-ha-link/blob/main/docs/manual.en.md";
/// Fixed Dutch manual URL.
pub const MANUAL_URL_NL: &str =
    "https://github.com/mhoogenbosch/teams-ha-link/blob/main/docs/handleiding.nl.md";

/// Target architecture name, used as `hw_version` in Home Assistant.
pub fn arch_name() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "ARM64",
        other => other,
    }
}
