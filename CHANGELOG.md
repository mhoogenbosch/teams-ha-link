# Changelog

All notable changes to Teams HA Link. Dutch version: [CHANGELOG.nl.md](CHANGELOG.nl.md).

<!-- next-release -->

## v0.1.0 — 2026-12-16

**In short:** First release: your Microsoft Teams status in Home Assistant, from a small tray app that needs no admin rights.

### ✨ New

- Home Assistant shows your Teams presence, whether you are in a meeting, whether you are muted in Teams and whether your camera is on. The app reads only Teams' own local log files and the meeting window, and keeps nothing but the derived state.
- Home Assistant also sees when any app uses your microphone or camera and when your screen is locked.
- You can mute the Windows microphone and show a notification on the PC from Home Assistant. Notification text is always shown as plain text, and nothing received over MQTT is ever opened or run.
- Meeting minutes and meeting counts for today, yesterday, this week, last week and in total, counted on the PC even when Home Assistant is out of reach. The last 400 days are kept locally, and clock changes or daylight saving time do not affect the numbers.
- Connects over MQTT 5 (or 3.1.1) with TCP, TLS or WebSockets, and can connect only on your home network, recognised by your router.
- A tray app in English and Dutch with a status window, settings that save themselves (connection details as soon as you confirm them), light and dark theme, and start with Windows. One portable file for x64 and one for ARM64, and it never needs administrator rights.

### 🔒 Security

- Your MQTT password is stored encrypted for your Windows account only, and TLS certificates are always checked unless you explicitly allow a self-signed one.
- The app warns you when your MQTT login would travel unencrypted, ignores stale (retained) commands and limits how often Home Assistant can mute the microphone or show a notification. It also refuses to load DLLs from the folder the exe sits in.

