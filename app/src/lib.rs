//! Teams HA Link: publishes Microsoft Teams state and a few Windows signals to Home Assistant
//! over MQTT.
//!
//! Everything under [`core`] is platform-independent: it compiles and is unit-tested on Linux
//! as well. The Windows-specific parts (GUI, tray, Win32/WinRT access) live in the binary crate
//! under `src/win/`.
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod core;
pub mod ui;
