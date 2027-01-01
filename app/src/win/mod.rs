//! Windows-specific code. Every `unsafe` block is a small FFI call with a `// SAFETY:` note.
// Passing `&mut x` to `*mut T` parameters is the normal shape of Win32 FFI calls.
#![allow(clippy::borrow_as_ptr, clippy::ref_as_ptr, clippy::doc_markdown)]

pub mod app;
pub mod audio;
pub mod autostart;
pub mod camera;
pub mod consent;
pub mod dpapi;
pub mod edgeapp;
pub mod gui;
pub mod hardware;
pub mod icons;
pub mod idle;
pub mod install;
pub mod msgwin;
pub mod network;
pub mod paths;
pub mod platform;
pub mod popup;
pub mod process;
pub mod shell;
pub mod shortcut;
pub mod single;
pub mod toast;
pub mod tray;
pub mod uia;
pub mod update;
pub mod util;
pub mod window;

/// AppUserModelID, also used by the Start-menu shortcut (needed for toasts).
pub const AUMID: &str = "TeamsHaLink.App";
