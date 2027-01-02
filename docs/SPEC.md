# Teams HA Link — functional specification

Status: v0.1.0 target. Owner: Martijn Hoogenbosch. Licence: MIT.

This document says **what** the app does. It deliberately says nothing about how any other
program does it. Teams HA Link is an independent, from-scratch implementation.

> Teams HA Link is not affiliated with, endorsed by or sponsored by Microsoft.
> "Microsoft Teams" is a trademark of Microsoft Corporation.

## 1. Purpose

A small Windows tray app that publishes the user's Microsoft Teams state and a few Windows
signals to Home Assistant (HA) over MQTT, using MQTT Discovery, so they appear as native HA
entities. It is used for automations such as a "do not disturb" lamp at the office door,
pausing music during meetings, or knowing whether someone is at their desk.

## 2. Platform and packaging

- Windows 10 22H2 and Windows 11, **x64 and ARM64** (native binaries for both:
  `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc`).
- 100% Rust. No web view, no Node/npm, no Tauri/Electron.
- Distributed as **one portable `.exe` per architecture** (plus a SHA-256 file). No installer,
  no admin rights ever. Everything the app writes lives under the current user:
  `%LOCALAPPDATA%\TeamsHaLink\` (settings, stats, logs) and `HKCU`.
- On first start the app creates a per-user Start-menu shortcut carrying its
  AppUserModelID (`TeamsHaLink.App`), needed for Windows toast notifications. Removing the
  app = quit, untick autostart, delete the exe and `%LOCALAPPDATA%\TeamsHaLink\` (the
  manual explains this, and General has a "Remove app data" button that does all but
  deleting the exe).
- Single instance: a second launch brings the existing window to the front and exits.
  The mutex and the Show/ShowAck events live in a private namespace (alias `TeamsHaLink`,
  boundary: the user's SID, the medium integrity label and the session id in its name;
  security descriptor: only that user, medium label with no-read-up, no-write-up and
  no-execute-up; the user SID may be any `S-1-…` account SID, including Entra ID
  `S-1-12-1-…`). The first instance answers on its events before it checks the session-wide
  names. If the namespace exists it is opened; if it cannot be created or opened, the
  session-wide names
  `Local\TeamsHaLink.Instance/Show/ShowAck` are used instead (with a warning in the log).
  Every instance also holds and answers the session-wide names, and a launch also asks
  there, so versions up to v0.2.x and newer ones find each other in both directions. Only an
  answer on `ShowAck` makes a launch give way, and only from an event at the launch's own
  integrity level or higher (capped at medium); the first instance does not use events that
  existed before it with a lower label. If the session-wide mutex is held but its owner
  does not answer (a hung older version, or a squatter), the instance starts anyway without
  the session-wide names; it is found through the namespace only. The instance (namespace,
  mutexes, answering threads) is held for the whole process. At start the log says which
  path decided ("single instance: this is the first instance", `decided_by`), and the
  running instance logs launches that asked for its window (at most one line per 10 s,
  with the number left out since the last line; after 10 s without a launch, the number
  left out so far is logged as "more launches asked for the window", and a launch while the
  app starts or stops quitting is always logged). Once it is quitting (Quit, or an update
  handing over) it still answers a launch, so the launch gives way, but does not show its
  window; when a quit for an update is called off (below), a launch that asked in the
  meantime gets the window then. The update watch's own start of the new version asks too:
  it makes the event `Local\TeamsHaLink-update-start-<pid of the installing copy>` just
  before each ask and closes it as soon as the ask is over. The answering thread looks for
  that event per request, before it answers (the asking launch still waits then), and
  passes what it saw to the listener: a request seen with the event (or when that cannot be
  told) does not open the window later; a launch by the user, which finds no event, does.
  So the watch's start is normally recognised per request; in a rare timing case (a
  repeated signal near the asker's 500 ms re-signal, or an ack left by a killed asker) it
  can be read as a launch by the user once, and the window then opens once. CI starts the built exe three times (one first instance, two later launches) to
  check this end to end, and that this copy, which is not installed, does not update.
- The installed copy updates itself from signed GitHub releases (§2a).
- Must stay Authenticode-signable (Certum Open Source): embed version info resource
  (ProductName "Teams HA Link", CompanyName "Martijn Hoogenbosch", FileVersion from Cargo),
  an application manifest (asInvoker, PerMonitorV2 DPI, common-controls v6, UTF-8 code page),
  and an icon.

### 2a. Auto-updater (#2)

- Only the installed copy (`%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.exe`) updates;
  a copy started from elsewhere never checks.
- Setting `update_mode`: `auto` (default), `ask` or `off`. Not changeable over MQTT.
  - `auto`: check, download and verify; then install at the first quiet moment, and show one
    informational toast after the restart ("updated to version X").
  - `ask`: check, download and verify; then a toast with **Install** / **Later**. Only the
    Install button installs; Later, dismissing or a click on the toast body does not, and the
    version is not offered again by itself until the app restarts.
  - `off`: no automatic check. A manual "Check for updates" (About) works in every mode.
- Quiet moment: not in a meeting or call (meeting flag, or presence in-a-meeting/in-a-call/
  presenting) and microphone and camera not in use, without a break for 2 minutes (checked
  every 30 s). Unknown counts as busy: the meeting flag, the microphone and the camera
  must all be known to be off.
- Deadline: if there was no quiet moment 24 hours after the first successful download and
  verification of that version (Unix time kept in `update\ready-since.txt` as
  `vX.Y.Z <seconds>`, so it survives a restart; deleted at the start of that version or a
  newer one, and after a rollback), `auto` installs at the first poll without
  a known meeting or call (meeting flag on, or presence in-a-meeting/in-a-call/presenting).
  A known meeting or call always blocks.
- Schedule: first check 1–10 minutes (random) after the start, then every 24 hours. A failed
  check retries after 15 minutes, doubling up to 24 hours, with jitter. GitHub's rate-limit
  answers (403/429 with `Retry-After` or `X-RateLimit-Remaining: 0`) set the next check.
- Network: only `GET https://api.github.com/repos/mhoogenbosch/teams-ha-link/releases/latest`
  and the release assets. User-Agent `TeamsHaLink/<version>`, no other identifying data, no
  telemetry. Only the tag (`vMAJOR.MINOR.PATCH`, nothing else) is taken from the answer; the
  asset URLs are built from it and fixed names. Redirects are followed by hand: at most 5,
  HTTPS on port 443 only, hosts exactly `api.github.com`, `github.com`,
  `objects.githubusercontent.com`, `release-assets.githubusercontent.com`. Exe at most
  64 MiB, `.sha256` at most 256 bytes, API answer at most 1 MiB.
- The download goes to `%LOCALAPPDATA%\TeamsHaLink\update\update-<16 random hex>.exe` (the
  folder may not be a link; stale downloads there are removed at start), held open with
  read-only sharing until it is installed or deleted.
- Verification, in this order, first failure deletes the download: (1) SHA-256 equals the
  `.sha256` asset; (2) `WinVerifyTrust` accepts it, with revocation checking (repeated without
  only when revocation information is unavailable); (3) the signer certificate's SHA-256 is
  in the built-in pin list (one per `docs/codesign/*.pem`), the signature has an RFC 3161
  timestamp from Certum, the PE Machine equals the running architecture and
  `DependentLoadFlags` is `0x800`; (4) the version resource equals the release version, which
  is newer than the running one, and the ProductName is `Teams HA Link`. The release must be
  published, not a prerelease and `immutable: true`. A version that fails verification is
  not retried automatically until the app restarts; a failed download or install is retried
  after `RETRY_BASE` (15 min) doubling per attempt (independent of the check schedule), at
  most 3 attempts per version, then likewise refused. A manual check ignores the refusal;
  while an update waits for a quiet moment it shows "Checked just now: … still waits".
- Install now: while a verified update waits (`auto`) or asks (`ask`, or `off` after a manual
  check), the About page shows **Install now** and the tray menu **Install update X now**.
  It installs at once, without the quiet-moment check (also during a meeting), through the
  same install, start watch and rollback as an automatic install. Not available over MQTT.
- Request from Home Assistant (#94, capability `update_install`, §4): starts a check now,
  like "Check for updates", but never installs. `off`: refused (`disabled`). `auto`: a
  verified update waits for a quiet moment as usual (`waiting`). `ask`: the Install/Later
  question is shown (`asked`), also for a version put off with Later and again while it
  asks. Unlike a manual check, a version refused in this session stays refused
  (`refused`/`version_refused`). While a check, download, verification or install runs the
  request is `refused`/`busy` at once, and so is a request while an earlier one has not had
  its answer yet: the driver sets a flag around those blocking steps, a passed request
  claims that flag itself (compare-and-swap) before it is handed over, and the engine answers
  without queuing the request (`win::update::hand_over`); the driver gives the claim back
  once it has answered (`Driver::request`, every answer path, #104). When the updater thread
  panics, the end of the thread clears the flag, so later requests are not answered `busy`
  for good but find the thread gone: the driver's `Drop` closes the channel first and frees
  the flag after, so no request can be passed to a thread that stops (`BusyClaim` leaves a
  panic to it, #112). A request that still
  reaches a non-idle state machine is answered `busy` there. While GitHub's rate
  limit asks to wait (the last check got a rate-limit answer), a request that would start a
  check is answered `failed` at once, without asking GitHub (`Driver::remote`). In `ask`,
  **Later** discards the download, so a later request downloads it again (~13 MB) and asks
  again. The request carries no URL, path, file or version. The decisions live in
  `core::update::Updater` (`Event::Remote`, `Action::Answer`).
- Install: the same path as "Install for this user" (temp file, read back and compare,
  rename). The running exe is renamed to `teams-ha-link.previous.exe` first (kept until the
  next update replaces it, for a manual rollback), then the new exe takes its place; on a
  failure the old name is restored. `teams-ha-link.updating` marks the time the installed
  exe is renamed aside.
- Start watch (versions from 0.2.2, `CONFIRMS_START_FROM`): the old copy starts
  `teams-ha-link.previous.exe --watch-update <pid> <version>` and quits after flushing its
  state, only when that previous exe is its own file (file identity taken at start). The
  watch (no window, no single-instance lock, no log) exits without acting unless it is the
  previous exe of the install folder and `<pid>`, if still running, runs from that folder.
  It creates `Local\TeamsHaLink-start-<16 hex, CSPRNG>` (already existing or failing: start
  the new exe without a token and record `unwatched`) and then starts the new exe with
  `--autostart --handover <old pid> --updated --confirm-start <token>`. The new exe sets the
  event once 5 s have passed, eframe has created the app (event loop running; no painted
  frame needed, so a locked session works) and the engine thread runs; only then does it
  show the "updated to version X" toast. Finding another copy running, it exits with code 3
  (`EXIT_ALREADY_RUNNING`). The watch holds a handle to the old copy: when the new exe
  exits with code 3, it waits for the old copy to quit (within the same 120 s) and starts
  the new exe once more, because the copy it found may have been the old one quitting
  slowly (one wait decides: gone → start again, not gone → `old-stayed` below). Before it
  starts again it checks, without asking for a window, whether a single-instance mutex
  (namespaced or session-wide) still exists: with the old copy gone, that is another copy
  (e.g. one run from a download), so the watch records `already-running` without a second
  start, which would only raise that copy's window again; when it cannot tell, it starts
  again. If the second start finds another copy again, the watch records
  `already-running` and leaves it alone. The watch waits for the old
  copy to quit (at most 120 s), then 30 s for the event; the new process exiting, a timeout
  or the old copy not quitting ends in a rollback: stop the new process, delete the new exe
  (or rename it to `teams-ha-link.failed.exe`, deleted at the next start), rename the
  previous exe back, start the installed exe (or, if missing, the previous exe) with
  `--autostart --handover <old pid>` unless a copy still runs (below), write
  `update\rolled-back.txt` (`vX.Y.Z <seconds>`) after a successful rollback of a version
  that ran (not when only the old copy did not quit: that is `old-stayed`, logged without a
  toast, and the version is tried again at a later check), and write
  `update\watch-result.txt` (`vX.Y.Z <seconds>` +
  `rolled-back|rollback-failed|already-running|unwatched|old-stayed|old-stayed-refused|started
  <reason>`; `started` after a confirmed start, with "after a second start" when it took
  two). `old-stayed` is counted per version in `update\old-stayed.txt` (`vX.Y.Z <count>`,
  written before the rollback); the third time (`MAX_OLD_STAYED`) the outcome is
  `old-stayed-refused`, the version goes into `rolled-back.txt` like a rolled-back one, and
  the toast and About status say that the running copy did not quit 3 times. The count is
  deleted after a confirmed start of that version, when it is refused, and at a start of
  that version or newer. After a rollback the watch deletes `ready-since.txt` and
  `old-stayed.txt` only when they are about the version it watched. The old process is
  opened once (SYNCHRONIZE + limited query): the handle whose image folder is checked is
  the one the watch waits on, and the one whose exit code it reads.
  A copy that quits for an update exits with code 4 (`EXIT_QUIT_FOR_UPDATE`), the user's
  Quit with 0. Before it quits for the update, the old copy checks whether the installed exe
  is its own file again (file identity): then the watch has undone the update while it was
  busy (a menu or dialog open for 2 minutes), and it stays instead: it shows its window
  again on a launch (and at once if a launch asked while it was quitting), its updater goes
  back to idle, reads the watch result (waiting up to 5 s for it) and refuses the version
  if the watch wrote it to `rolled-back.txt`. So after a successful rollback the watch does
  not start a copy next to an old copy that still runs: it waits at most 60 s
  (`OLD_QUIT_GRACE`, for an old copy that was already quitting when the rollback happened)
  and starts the previous exe only if the old copy ended with another code than 0 (4, a
  crash, or unknown); code 0 is the user's Quit, chosen in the menu that was open, and is
  respected. When the rollback failed, the old copy cannot stay; whatever the failure, the
  watch waits for it without a limit (it quits once its menu or dialog closes; the wait
  ends at once when it has already quit) and then starts whichever exe is left. The watch
  deletes `watch-result.txt` before the rollback, and a copy that stays only takes a report
  about the version it installed that is not `started`. Quit chosen in a menu that was open while the update was
  still in place (before the rollback) ends in the new version running in the tray, as
  after a successful update.
  Every later start refuses the rolled-back version for its session (until a newer
  release); the next start logs the watch result once, deletes it, and after a rollback
  shows a toast and status that the update did not start. If the watch is killed (sign-out,
  shutdown, Task Manager) within about 150 s there is no automatic rollback; recovery is
  manual with `teams-ha-link.previous.exe`. Killed after a rollback, during the wait of up
  to 60 s, nothing is started only if the old copy was quitting at that moment; an old copy
  that is still busy stays and needs nothing. Updates (automatic and Install now) start the
  new version in the tray (`--autostart`). An update to 0.2.1 or older is started by the
  old copy and must still run after 3 s, else the same rollback happens in the old copy,
  which keeps running.
- Test builds only: the Cargo feature `local-update-test` (never enabled by the release
  workflow) makes the updater offer the local exe in `THL_TEST_UPDATE_EXE` as version
  `THL_TEST_UPDATE_VERSION`, without GitHub and without verification, so install, start
  watch and rollback can be tested by hand.
- Startup recovery: when `teams-ha-link.updating` exists, the installed exe is missing and
  `teams-ha-link.previous.exe` is a plain file, the previous exe is renamed back; a stale
  marker is deleted. Only a start of some copy runs this: the shortcut and Autostart point
  at the missing exe. "Remove app data" deletes the previous exe, the failed exe and the
  marker.
- Certificate renewal: the release before the first one signed with a new certificate,
  still signed with the old one, adds the new pin (`docs/CODESIGNING.md`).

## 3. Signals the app detects

All detection is read-only and local. The app never talks to Microsoft services, never reads
Teams message content, and never needs Teams credentials.

| Key | Meaning | Source (facts, verify on a real machine) |
|---|---|---|
| `teams_running` | New Teams (`ms-teams.exe`) is running | Process list |
| `presence` | Teams presence: `available`, `busy`, `do_not_disturb`, `away`, `be_right_back`, `in_a_meeting`, `in_a_call`, `presenting`, `offline`, `unknown` | Teams' own local log files (new Teams: `%LOCALAPPDATA%\Packages\MSTeams_8wekyb3d8bbwe\LocalCache\Microsoft\MSTeams\Logs\`). Determine the relevant lines by inspecting real logs on the developer machine. On startup also scan older log files so the last known presence is found even if the newest file has no presence line yet. Tail the newest file; follow rotation to a new file. |
| `in_meeting` | User is in a Teams meeting or call | Combination of: Teams has an active capture/render audio session (WASAPI session enumeration per process) and/or log evidence of a call; must be robust: becomes `off` when the call ends even if a log line is missed (re-evaluate on a timer). |
| `teams_mic_muted` | Muted inside the Teams meeting | UI Automation: the label of the microphone button in the Teams meeting window (`core/micbutton.rs`), combined with the audio capture session state. Exact labels only, case-insensitive, optionally followed by a shortcut hint in parentheses: muted = `Unmute`, `Unmute mic`, `Dempen opheffen`, `Microfoon niet meer dempen`; live = `Mute`, `Mute mic`, `Dempen`, `Microfoon dempen`. `Mute mic` is the name Microsoft's screen reader guide gives the button in the Teams desktop app ("Quick Start Guide: Using Microsoft Teams with a screen reader"); `Unmute mic` is not documented and not measured, but assumed as its counterpart. Buttons such as `Mute all` or `Microfoon dempen voor iedereen` never count. When visible Teams windows were looked at three times in a row during a call without the button being recognised, one info line per call says so, with the number of windows and buttons only (never labels or window titles, which can hold names). `unknown` outside a meeting. |
| `video_on` | Camera on in Teams | In a meeting `ON` when the camera button in the Teams meeting window says the camera is on (#125, `core/camerabutton.rs`, read in the same UI Automation look as the microphone button) or when a process in the Teams process tree uses a camera (see `camera_in_use`). `OFF` when that camera signal is off and the button does not say on; `unknown` when the signal is unknown and the button does not say on. So the button only adds an `ON`: its "off" never overrules the camera signal, because it can come from another window, such as a second meeting on hold. The button is for a virtual camera: then another program holds the physical camera and Windows may not report camera use by Teams. Exact labels only, case-insensitive, optionally followed by a shortcut hint in parentheses: on = `Turn camera off`, `Camera uitschakelen`; off = `Turn camera on`, `Camera inschakelen`. The Dutch labels were measured in the new Teams desktop app on 1 January 2027: in the meeting window with the camera on and off, and with the camera on in the minimised meeting window and its small floating window, which are there at the same time and say the same. **The English labels are not measured there**: Microsoft's screen reader guide gives them for Teams on the web. The problem itself, a virtual camera that Windows does not report, has not been reproduced yet. The button's automation id (`video-button` in that measurement) is not used: it does not say on or off, all buttons are gone over anyway, and asking for it would only lose the button in a Teams that names it differently. Two windows that contradict each other say nothing, so the camera signal decides alone. A window that cannot be read is skipped; `screen_sharing` is then `unknown` instead of `off`, because the **Stop sharing** button may be in that window; also when the window closed or hid during the look, as the presenter toolbar can. When the camera signal changes, the last answer of the button is dropped and a new look is asked for, so the 15 seconds between looks do not delay it. When the microphone button is recognised three times in a row and no camera button is, one info line per call says so, without labels; two that contradict each other are recognised, so they do not give that line. Off outside a meeting. Not taken from the Teams logs |
| `mic_in_use` | Any app uses the microphone | Core Audio: any capture session in `AudioSessionStateActive` on any active capture endpoint (`IAudioSessionManager2`). Fallback: `HKCU\Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone` (packaged + `NonPackaged` subkeys; in use while `LastUsedTimeStop == 0` and `LastUsedTimeStart > 0`). When the subkeys exist but none has a usage time (build 26300, #75), the registry cannot tell: `unknown`, feature limited |
| `camera_in_use` | Any app uses the webcam | Media Foundation sensor activity monitor (`MFCreateSensorActivityMonitor`): any process with `GetStreamingState` true on any camera. Fallback: the same registry rules under `...\ConsentStore\webcam`. `mfplat.dll`/`mfsensorgroup.dll` are loaded at run time from System32 (never imported statically), so Windows N without Media Feature Pack falls back to the registry. `unknown` until the first report, at most 3 s after start. The private `CapabilityAccessManager.db` is never read |
| `system_mic_muted` | Windows-level mute of the default **communications** capture device | Core Audio `IAudioEndpointVolume`, with change notifications. **Controllable from HA** (switch). |
| `session_locked` | Windows session locked | `WTSRegisterSessionNotification` (WM_WTSSESSION_CHANGE) |
| `audio_output` | Where the sound of calls goes (#4): `headset`, `speakers`, `other`, `unknown` | Core Audio: the default **communications** render endpoint (`GetDefaultAudioEndpoint(eRender, eCommunications)`), its `PKEY_AudioEndpoint_FormFactor`: `Headset`, `Headphones` and `Handset` → `headset`; `Speakers` and `DigitalAudioDisplayDevice` (a monitor or TV over HDMI/DisplayPort, which plays in the room; its headphone jack cannot be told apart, so that counts as `speakers` too) → `speakers`; every other form factor (line level, S/PDIF, remote network device, unknown form factor, a value a newer Windows adds) → `other`. No such endpoint, or the form factor cannot be read: `unknown`. This is the Windows default communications device; a speaker chosen in Teams under Settings → Devices is not seen, so the sensor can differ from what Teams plays on. Re-read on `IMMNotificationClient` notifications (default communications render device changed, a device removed or its state changed, the form factor or friendly name changed; a burst is one event) and on every full evaluation (15 s). Debounced like the other signals. The endpoint's `PKEY_Device_FriendlyName` goes out as the attribute `device_name` on `audio_output/attributes` (`{"device_name": "<name>"|null}`), cleaned (control and Unicode format characters removed, white space collapsed, at most 64 characters, `core/audiooutput.rs`) and only while the setting `audio_device_name` (default **off**) is on, otherwise `null`. The attributes are re-published on every evaluation and tick until the publish is queued by the client, so a `null` after turning the setting off is not lost to a failed publish. Only endpoint properties are read, never audio |
| `idle_minutes` | Whole minutes since the last keyboard, mouse, touch or pen input in this Windows session (#5) | `GetLastInputInfo` (its `dwTime`, a `GetTickCount` value) and then `GetTickCount`: `now.wrapping_sub(last)` milliseconds ÷ 60 000, rounded down (`core/idle.rs`). The 32-bit tick count wraps after about 49.7 days; the wrapping subtraction stays right across the wrap, and a longer idle time cannot be told apart (it starts again from 0). A distance within one minute of the wrap (the last input read a little *after* now) counts as 0, so the maximum is 71 581. The tick count also runs while the PC sleeps or hibernates: after waking the value is the time since the last input before the sleep, until the first new input. Read on every tick (1 s) and published only when the number changes, so at most once a minute plus at once when new input makes it 0; retained, republished on every connect and HA birth. Not readable: `None` (unknown), never an old value. No hooks, no raw input: only the time of the last input, never which key or button. Keyboard, mouse, touch and pen input all count. Per session: it keeps counting while the session is locked or used over RDP, and input injected into the session (a jiggler, remote-control tools) counts. Setting `idle_minutes` (default **on**): off reads nothing, leaves the key out of `features`, empties its discovery config and clears its retained state. Only the state is retried on every tick until the broker took it; the empty discovery config and the new `info` go out once, and after a failed publish again only at the next connect (which republishes both) |
| `display_count` | Number of active displays (#6) | `QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)`: the distinct targets (adapter LUID + target id) of the active paths, so a duplicated picture on two displays is 2. Success with an empty list is a real 0. An error (documented: access denied in a remote session or without access to the current desktop) is `None`, except while the session is locked: then the last good reading stays (`DisplayHold`), because Windows may refuse the reading behind the lock screen; `None` when there was none, and as soon as `SM_CMONITORS` differs from that reading (undocked behind the lock screen, or displays that disconnect in sleep), until a reading works again. A reading that works counts, also while locked, and after unlocking only the reading counts. A reading that failed for 5 s in a session that is not locked ends the last good one, so a later lock does not bring it back. Read on every full evaluation (15 s), as soon as `GetSystemMetrics(SM_CMONITORS)` differs from the last reading, and with every sample (2 s) while it fails; published after 5 s without a change, together with `docked`, because a dock switches displays one by one. Rules in `core/hardware.rs`. Names, EDID and resolutions are never read out or sent |
| `docked` | An external, wired display is active (#6) | The `outputTechnology` of the same paths. Built-in: internal, LVDS, embedded DisplayPort and UDI. Wired: VGA, S-video, composite, component, DVI, HDMI, D_JPN, SDI, external DisplayPort and UDI, SDTV dongle, indirect wired (USB display adapters), DisplayPort over a USB tunnel. Neither: Miracast and indirect virtual. `ON` when one is wired; otherwise `None` when one has an unknown technology; otherwise `OFF` |
| `on_ac_power` | Mains power (#6) | `GetSystemPowerStatus`: `ACLineStatus` 1 = `ON`, 0 = `OFF`, anything else `None`. `BatteryFlag` 128 (no system battery) is always `ON`: a running PC without a battery has mains power. Read with every sample (2 s); published after 5 s without a change, like the displays, because the power can come and go while docking over USB-C |
| `screen_sharing` | You share your screen in Teams (#3) | **No public Windows API reports "some app captures the screen"**: Windows Graphics Capture and DXGI Desktop Duplication tell only the capturing app; the ConsentStore keys `graphicsCaptureProgrammatic`/`graphicsCaptureWithoutBorder` hold consent (new Teams is listed there) but no usage times (none at all since build 26300, #75); the presence `presenting` is a Teams *activity*, the log writes the availability (`DoNotDisturb`), which a manual Do not disturb also gives, so it is no source. The source is what Teams shows while you share: the **Stop sharing** button of the presenter toolbar (Microsoft support, "Present content in Microsoft Teams meetings"). The existing UI Automation probe (`win/uia.rs`, worker thread, 2 s timeout) also goes over the buttons (at most 400 per window, fetched with their names in one call per window through a UIA cache request; every look is timed: debug line per look, warning above 1 s and an info summary with count, average and slowest, each at most once a minute) of the visible windows of the Teams process tree and matches the exact labels `Stop sharing`, `Stop presenting`, `Delen stoppen`, `Stoppen met delen`, `Presenteren stoppen`, `Stoppen met presenteren` (optionally with a shortcut hint in parentheses; `core/screenshare.rs`). Found: `on`. Not found while the mute button's label was understood (meeting controls visible, a known language; labels under `teams_mic_muted`): `off`. Otherwise `unknown`. The look runs during a call: Teams has an open microphone, or `in_meeting` is on (also a call known only from the log, joined without audio). Outside a call (`in_meeting` off, or Teams not running) `off`; meeting state unknown: `unknown`. **Latch** (`screenshare::Latch`): once `on` in a call, the state stays `on` until the window said `off` for at least 5 s without a break and in at least two looks in a row (one look that misses the button, or the same answer read again, ends nothing), or the call has been over (raw `in_meeting` off, or Teams not running) for at least 5 s without a break (#107: the latch sees the undebounced `in_meeting` of every sample, so a short off-blip must not release held toasts; no look is needed, there are none outside a call); an `unknown` reading in between keeps it `on` and restarts the 5 s. A new call that starts within those 5 s after a call with sharing takes the latch over (the latch cannot tell it from an off-blip): `on` and held toasts until that call's window said `off` for 5 s in two looks (about 6 s), or, with the window unreadable, until that call has been over for 5 s (#112; on the safe side on purpose). Before `on` was seen in a call, `unknown` stays `unknown` (fail-open). While an end waits for its confirmation the window is looked at every sample (2 s). The look runs with the full evaluation (15 s) during a call, and at every sample (2 s) while a toast of this app may be on screen (25 s after a rich, 7 s after a plain toast) or toasts are held; a toast that arrives during a call first asks for a fresh look (see §4 `toast_rich`). Debounced like the other signals, retained, republished on connect and HA birth. **Not detected**: sharing from other apps (Zoom, Webex, a browser, OBS, Snipping Tool recording), Teams in a browser, a projected or duplicated display (Win+P, Miracast), and a Teams UI in another language than English or Dutch (then `unknown`). Read-only: only button labels, never the screen image. Setting `screen_sharing` (default **on**): off looks for nothing, never holds toasts, leaves the key out of `features`, empties its discovery config and clears its retained state (republished empty on every full evaluation, so a clear that failed goes out again) |
| meeting totals | Minutes in meetings and number of meetings, today and this ISO week (Mon–Sun, local time) | Counted by the app from `in_meeting` transitions, persisted in `stats.json` so totals survive restarts and time away from home. A meeting shorter than 60 s does not count as a meeting (but its minutes do). Midnight / week rollover handled even if the PC slept through it. See §3a. |

### 3a. Offline-proof meeting statistics

The app is the source of truth for meeting statistics, not HA. Totals must be correct even
when HA never saw the meeting (away from home, broker down, VPN, HA restart).

- Counting never depends on MQTT: the app counts locally while disconnected, outside the
  home network and while HA is offline.
- `stats.json` keeps a **per-day history** (date → minutes, meetings) for the last 400 days,
  plus a running meeting that is checkpointed every 60 s, so a crash or power loss loses at
  most one minute. A meeting spanning midnight is split over both days.
- Published on every (re)connect and on every change:
  - `meeting_minutes_today`, `meetings_today`, `meeting_minutes_week`, `meetings_week`;
  - `meeting_minutes_yesterday`, `meeting_minutes_last_week`, `meetings_last_week`, so a
    day or week spent entirely away still shows up in HA afterwards;
  - `meeting_minutes_total` and `meetings_total`: monotonic lifetime counters
    (`state_class: total_increasing`), so HA's long-term statistics, utility_meter and the
    statistics graph get correct day and week sums after an offline period;
  - an attribute `history` on `meeting_minutes_today` with the last 14 days
    (`[{date, minutes, meetings}]`), for dashboards.
- Clock changes (DST, manual time change, time-zone change) must not create or lose
  minutes: measure durations with a monotonic clock and assign them to local dates
  afterwards.
- General has "Reset statistics" (with confirmation). It is the only way the totals ever
  go down; the total counters then start over, and HA sees that as a meter reset.

Rules for all signals:
- Unknown is not "off": when a source cannot be read, publish `unknown`/leave the previous
  state rather than inventing `off`.
- Debounce flapping inputs (≥ 2 s) before publishing.
- Re-evaluate everything on a 15 s timer as a safety net for missed events.

## 4. Home Assistant integration (MQTT)

- MQTT 3.1.1 and 5 via a maintained pure-Rust client; TLS via rustls only (no OpenSSL).
- Transports: TCP, TLS, WebSocket, WebSocket-TLS.
- Discovery prefix configurable (default `homeassistant`).
- **New, own topic namespace**: base topic `teamshalink/<device_id>/…`.
  `device_id` = sanitised machine name (lowercase, `[a-z0-9_]`), overridable under Connection → Advanced.
- unique_id per entity: `teamshalink_<device_id>_<key>`; object ids follow the same pattern.
- Device block: name "Teams HA Link (<PC name>)", manufacturer "Teams HA Link",
  model "Windows tray app", `sw_version` = app version, `hw_version` = architecture.
- Entities:
  - binary_sensor: `teams_running`, `in_meeting`, `teams_mic_muted`, `video_on`,
    `mic_in_use`, `camera_in_use`, `session_locked` (with sensible `device_class`/icons),
    `on_ac_power` (#6: `device_class: plug`), `docked` (#6: no `device_class`),
    `screen_sharing` (#3: no `device_class`, icon `mdi:monitor-share`; the user can turn it
    off like `idle_minutes`)
  - sensor: `presence` (`device_class: enum` with the option list above),
    `audio_output` (#4: `device_class: enum`, options `headset`, `speakers`, `other`,
    `unknown`; `json_attributes_topic` `audio_output/attributes` with `device_name`). It is
    an entity key in `features` like every other entity, so a companion that does not know
    it skips it (and logs that once), and a companion that knows it creates it only for an
    app that lists it,
    `idle_minutes` (#5: unit `min`, `device_class: duration`, `state_class: measurement`;
    the user can turn it off: then it is left out of `features` and its config is empty, so
    a companion does not create it; one that already has it shows it unavailable),
    `display_count` (#6: `state_class: measurement`, no unit),
    `meeting_minutes_today`, `meeting_minutes_week` (unit `min`, `state_class: total`,
    resets reflected via `last_reset` or as `measurement` — pick what HA's statistics
    handle correctly and document it), `meetings_today`, `meetings_week`;
    `current_meeting_minutes` and `minutes_since_last_meeting` (#8: unit `min`,
    `state_class: measurement`, published once a minute and at a meeting's start and end;
    `minutes_since_last_meeting` is `None`/unknown until the first meeting, 0 during a
    counted meeting (>= 60 s), rounded down to 5 minutes beyond 60, and its last end is kept
    in `stats.json`);
    diagnostic `teams_log_health` (#7: `device_class: enum`, options `ok`, `stale`,
    `unknown_format`, `not_found`; stable names, thresholds in `core/loghealth.rs`) and
    `teams_log_last_valid` (`device_class: timestamp`, the time of the last log line with
    a recognised header, rounded to the minute; never line content)
  - switch: `system_mic_muted` (command topic; the app applies it and then publishes the
    real resulting state, never an optimistic one)
  - notify: `toast` — `notify.send_message` shows a Windows toast. Payload plain text, or
    JSON `{"title": "...", "message": "..."}`. Payload max 2 KiB; text is shown as plain
    text only (no toast XML injection: build the toast XML with proper escaping).
- Availability: every entity uses `teamshalink/<device_id>/availability` with
  `online`/`offline`, retained, with a Last Will of `offline`. Published `offline`
  explicitly on clean quit, sleep, session logoff and when leaving the home network.
- State topics retained; discovery configs retained; republish discovery + full state on
  every (re)connect and on HA's birth message (`homeassistant/status` = `online`).
- Reconnect with exponential back-off (1 s → 60 s cap, with jitter).
- Resume from sleep / Modern Standby: detect via power-broadcast messages **and** a
  wall-clock gap check (Modern Standby does not always deliver resume events); then
  reconnect and republish.
- Retained `teamshalink/<device_id>/info` JSON: `{"protocol": 1, "version", "arch",
  "device_id", "name", "features": [...]}`. No secrets, no user data. Lets a future
  companion integration (§10.14) discover apps and stay compatible across versions.
- Protocol 2 (#59) adds topics for the companion integration, each announced as a
  capability in `features` after the entity keys. `protocol` stays 1: the layout of `info`
  does not change, and the companion v0.1.2 rejects any other number. Every inbound topic
  stays under `teamshalink/<device_id>/`, has its own size limit, exact validation
  (`deny_unknown_fields`, types and ranges), a rate limit, and ignores retained messages.
  `toast/rich`, `toast/send` and `settings/set` also have a pre-limit in the connection task
  (#81), before the payload is copied or parsed: `toast/rich` and `toast/send` each 10, then
  one per second; `settings/set` 6, then one per 5 s. It is looser than the engine limits
  behind it, so in normal use those decide and answer. A message over the pre-limit is
  dropped without any answer (no `toast/result`, no `settings/result`: reading the `id` or
  `revision` would mean parsing it), counted per topic and logged throttled with topic and
  count only. A `settings/set` over the engine limit is also dropped without an answer.
  Retained messages on these three topics are dropped there too, before the pre-limit (they
  use no token; the engine would refuse them anyway). Oversized and retained drops in the
  connection task are logged through the same kind of throttle.
  - `stats_hourly`: retained `stats/hourly` with `{"from", "to", "hours": [{"start",
    "minutes", "meetings"}], "reset_at"?}` for the last 14 days of finished UTC hours
    (`core/backfill.rs`; one message, at most 32 KiB, no chunks), and inbound
    `stats/request` `{"since": "<whole UTC hour>"}` (at most 256 bytes).
  - `toast_rich` (wish list §10.1, done): inbound `toast/rich` `{"id", "title"?, "message", "image"?
    (base64 PNG/JPEG), "buttons"? (≤ 3 × {"id", "title"}), "timeout"? (5–300 s)}`, at most
    512 KiB (the only topic above 2 KiB; the client's packet limit is 1 MiB). The image is
    decoded in Rust (`png`, `zune-jpeg` without `unsafe` SIMD), capped at 4096 × 4096 and
    4 MP, scaled to ≤ 768 px and written as a fresh PNG under `%LOCALAPPDATA%\TeamsHaLink\toast`
    (removed when the toast ends, leftovers at start-up). Buttons carry only fixed
    `thl;button;<n>` arguments. Outbound `toast/result` (not retained) `{"id", "button",
    "reason"}` with `clicked`, `dismissed`, `timeout`, `suppressed`, `duplicate` (the `id`
    is still waiting) or `invalid` (`core/richtoast.rs`, `core/toastimage.rs`). `clicked`
    also has `elapsed_ms` (#145), with the meaning and the limit of a camera popup's (see
    "A click that arrives late" below): the time from `toast/rich` to the moment Windows
    reported the click. It starts when the request comes in and never again, so it includes
    the picture check, the time held back during screen sharing, the wait in the notification
    centre and a sleep of the PC; the companion waited just as long, so none of these is a
    delay. After a restart of the app its earlier toasts are not known any more: a click on
    one gets no answer. Answers
    without a shown toast are rate limited (5, then one per 2 s); a repeated waiting `id` is
    `duplicate` before the rate limit is checked. Images are checked one at a time, in order,
    on one image thread (a panic in the check is `invalid` and the thread lives on; a panic
    outside the check stops the app, see rule 8; a thread that ended is replaced once; a
    check that takes over 30 s is `suppressed` and the next picture
    gets a new thread); waiting toasts are answered `suppressed` at shutdown. Every rich
    toast uses `duration="long"`, never `scenario="reminder"` (that breaks through Do not
    disturb while presenting or sharing); without a COM activator a click from the
    notification centre may not reach the app, so the answer is then more often `timeout`.
  - Toasts during screen sharing (#3, `core/screenshare.rs`): while `screen_sharing` is
    on, plain (`toast/send`) and rich toasts are held back after the rate limit, per the
    setting `sharing_toasts`: `queue` (default) shows them in order once sharing ends, a
    rich toast with the time it has left of its own `timeout` (less than 5 s left:
    `suppressed`), a plain one only within 60 s; at most 10 wait, a new one pushes the
    oldest out. `drop` shows nothing. A rich toast that is dropped, pushed out, expires in
    the queue or is held at shutdown is answered `suppressed` (no new reason, so `protocol`
    stays 1 and older companions understand it; these answers skip the answer rate limit,
    the queue being bounded). When sharing begins, the toasts of this app on screen are
    hidden (rich ones answered `suppressed`). Toasts follow the latest reading after the
    latch (before the debounce): held as soon as it says sharing, released once it no
    longer does (so after the latch's confirmed end). Released in order; a rich toast is
    only released while fewer than 5 rich toasts wait for an answer (`MAX_PENDING`), the
    ones behind it stay queued (still expiring on their own time) and follow as answers
    come in; a released toast that is refused after all is answered directly, outside the
    answer rate limit. During a call a toast that would be shown first waits for a fresh
    look at the Teams window: as soon as that look is in, at most 3 s. A held rich toast
    keeps its picture (in memory, or as the checked file), bounded by the queue of 10.
    **Fail-open**: an unknown state shows the toast (otherwise every toast would wait
    whenever the Teams window cannot be read, also when nobody shares), except under the
    latch. The app's own confirmation question is not held.
  - `popup_image` (#101, `core/popup.rs`, window in `win/popup.rs`): a camera popup, a
    picture larger than a toast allows (Windows sets the toast's width; a hero image is
    even smaller). New topics, not a new `info` layout: like `update_install` it needs no
    new `protocol`, so older companions keep working and the companion turns its action on
    only when `popup_image` is in `features`. Inbound `popup/show` `{"id", "title"?,
    "image", "timeout"?, "width"?}` (`deny_unknown_fields`; `id` as for `toast/rich`;
    `title` cleaned like a toast title, one line; `image` required, base64 PNG/JPEG, never a
    URL; `timeout` 5–120 s, default 15; `width` 240–1600 logical px, default 640; anything
    out of range is `invalid`), at most 1.5 MiB (the client's packet limit is 2 MiB),
    pre-limit like `toast/rich` (10, then one per second), engine limit like rich toasts (5,
    then one per 2 s; over it `suppressed`), retained ignored. The picture is checked like a
    rich toast's (`core/toastimage.rs`) with its own caps: at most 1 MiB decoded (a 2560 ×
    1440 JPEG snapshot at high quality is 0.4–0.8 MiB), 4096 px per side and 8.3 MP (4K UHD,
    33 MB as RGBA), decoded on one popup image thread (a picture whose popup was replaced
    before its turn is skipped; a panic is `invalid`; a check over 10 s is `suppressed`, and
    no second thread starts while the given-up one runs). A picture above 1920 px on its
    longest side is box-scaled down once on that thread (`popup::MAX_KEPT_SIDE`), so the
    window keeps at most 14.7 MB and each repaint scales from that. Memory only: never written to disk
    (unlike a rich toast's PNG) or logged (`Debug` prints no pixels), dropped when the popup
    ends. Outbound `popup/result` (not retained) `{"id", "reason"}`, exactly one per request:
    `clicked`, `timeout`, `replaced`, `suppressed`, `duplicate` (this `id` is open; that one
    answers) or `invalid`. Answers without a popup are rate limited like rich toasts; the
    final answer of a popup (clicked, timeout, replaced, taken away) is not. **One popup at a
    time**: a new one replaces the current one, which is answered `replaced`: one still being
    checked at once, one on the screen only once the new picture passed its checks and is
    about to be shown (until then it keeps its own timeout, click and gate; a refused new
    picture leaves it on the screen). **Privacy gate** (`popup::blocked`), checked on arrival, after the
    picture check and on every tick while shown: the screen is shared (the toast gate of
    #3; any mode, never queued: an old doorbell picture is of no use; during a call it first
    waits for a fresh look at the Teams window, at most 3 s), the session is locked, Windows
    wants quiet (`SHQueryUserNotificationState`: not present, busy/full-screen, D3D full
    screen, presentation mode; not `QUNS_APP`, which windowed packaged apps such as Settings
    or the new Teams can give; or `FocusSessionManager.IsFocusActive` on Windows 11 24H2+;
    a quiet answer is logged with the raw state and the Focus result, and so is every popup
    that is shown (info, once per popup, #107; no title or picture), a source that never
    answers once; quiet time after a first sign-in is ignored; a manual Do not disturb
    without a Focus session has no public API), a confirmation question, or a call while the
    setting `popup_in_meeting` (default on) is off. Then `suppressed` at once, or the popup
    closes with `suppressed`; sharing that begins, a lock, sleep and shutdown close it at
    once. Unknown states show it (fail-open). While a popup is on the screen the Teams window
    is looked at every sample (2 s). **Window**: `WS_POPUP`, `WS_EX_TOPMOST |
    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`, shown with `SWP_NOACTIVATE`, `MA_NOACTIVATE` on
    clicks, so it never takes the focus (and so Esc cannot reach it: that would need a
    keyboard hook, which the app does not use; a click closes it). `WDA_EXCLUDEFROMCAPTURE`
    keeps it out of screen captures (Windows 10 2004+); failing that `WDA_MONITOR` makes it
    black there (logged). Bottom-right of the primary
    display's work area (above the taskbar), 12 px margin, title strip 32 px, DPI from
    `GetDpiForMonitor` (per-monitor v2); the picture gets `width` × DPI/96 px, at most 2× its
    own size, and the whole popup at most 90 % of the work area in each direction, aspect
    kept (`popup::layout`). The window is drawn in memory first, so a redraw does not flicker.
    The window thread closes it by itself 10 s after its timeout should the engine's close not
    arrive; the answer is always the engine's.
  - `popup_actions` (`core/popup.rs`, `core/hapage.rs`): buttons and pages in the camera
    popup. Two optional fields in `popup/show`, sent only when the capability is in `features`
    (an older app refuses unknown fields); without them nothing changes. `path`: the Home
    Assistant page a click on the picture opens; without it that click closes the popup, as
    before. `buttons`: at most 3 of `{"id", "title", "confirm"?, "path"?}` (`id` and `title` as
    in `toast/rich`; `confirm` a bool, default false). Anything invalid, also one bad path,
    refuses the whole popup (`invalid`). The answer to a button is `{"id", "button", "reason":
    "clicked"}`; every other answer keeps its two fields. **Clicks** (`popup::Clicks`, no
    window needed to test it): clicks that begin in the first 700 ms do not count, and each one
    starts those 700 ms again; the left button must go down and up on the same target, without
    leaving the popup in between (`WM_MOUSELEAVE`); the gaps between buttons do nothing; the
    other mouse buttons close the popup and open nothing. A button with `confirm` turns orange
    with "Click again: <title>", needs a second click that begins at least 700 ms later (not a
    double click; a click before that starts the 700 ms again, not the 5 s) and within 5 s, then
    falls back. Only the popup on the screen counts, by its
    serial, for the window and for the engine; there is one answer. **Pages**: the message has
    a path only; the address is the local setting `ha_url` (Connection page), never over MQTT.
    Rules for both, and the second check of the joined address, are in §7.3 and
    `core/hapage.rs`. With an empty address nothing opens; the answer still goes out and a toast
    says what to fill in. A wrong address (a settings file edited by hand) counts as empty: the
    window marks the field, and MQTT goes on. Before the browser starts, the app passes its right
    to set the foreground window on (`AllowSetForegroundWindow`), which it has from the click. **Layout**: the buttons are in a row below the picture, 40 logical px
    high, or below each other when they would be narrower than 120 px; still within 90 % of the
    work area. They are drawn by the popup itself, so nothing takes the focus.
  - `popup_refresh` (`core/popup.rs`): newer pictures for the popup on the screen, a slow
    slide show, no video. Inbound `popup/update` `{"id", "image"}` (`deny_unknown_fields`),
    at most 528 KiB, retained ignored, pre-limit 6 then one per 250 ms, engine limit 3 then
    one per 500 ms. Its own topic, so `popup/show` does not change and an older app never
    gets it (it does not subscribe). Only for the popup that is on the screen, by its `id`: a
    late one, another `id`, or a popup still being checked is dropped. The checks of
    `popup/show` with smaller caps (`popup::UPDATE_LIMITS`: 384 KiB decoded, 1920 px per side,
    2.8 MP), on the same thread; one at a time, and what arrives while the previous one is
    being checked is skipped, so they never pile up or hold up a new popup. A refused picture
    leaves the last good one. No answer. It changes the picture only: not the timeout, the
    size (another shape is fitted in the same area, `popup::fit`), the privacy gate or a
    waiting second click; only the picture's area is redrawn. Memory only, like the first one.
  - `popup_keep_open` (`core/popup.rs`): a button that leaves the popup open and shows what Home
    Assistant says about it, for a door: you want to see who comes in, and whether it opened.
    Two optional fields in `popup/show`, sent only when the capability is in `features`:
    `keep_open` in a button (a bool, default false) and `keep_open_time` next to `buttons`
    (10–60 s, default 20). Without `keep_open` nothing changes.
    **Click** (with `confirm`: the second one): the answer goes out at once as `{"id",
    "button", "open": true, "reason": "clicked"}`, and the popup stays. Every such button counts
    once per popup: the window switches it off and says "Busy…", and the engine refuses a second
    one as well. The other buttons, the picture and `popup/update` keep working. The popup now
    closes `keep_open_time` after this click, whatever was left of its `timeout` (more or
    less). The gate of `popup_image` stays in force: sharing or a lock still closes it at once.
    **Last message**: every popup that sent `"open": true` sends exactly one more
    `popup/result` without `open` when it closes, with the reasons above (`button` only when
    another button closed it), so the companion knows when to stop sending pictures.
    **Feedback**: inbound `popup/feedback` `{"id", "button", "ok", "text"?}`
    (`deny_unknown_fields`; `ok` a bool; `text` cleaned, one line, at most 40 characters, only
    drawn), at most 1 KiB, retained ignored, pre-limit 6 then one per second. Only for the popup
    on the screen with this `id`, only for a button that was clicked and stayed open, and only
    the first one: anything else is dropped without an answer. It never causes a click, a page
    or a `popup/result`. The button then says `text` or "Done" / "Failed", with a ✓ or ✕ and
    its own colour, and stays off; the popup stays at least 5 s more to read it.
    **No feedback** within 15 s (`popup::feedback_wait`; 5 s before the popup closes when
    `keep_open_time` is shorter than 20): "No answer from Home Assistant"; feedback that still
    comes while the popup is open replaces it. The app itself never says that something
    succeeded. The texts also go to screen readers (a UI Automation notification and the
    window's name), because the window never has the focus.
  - **A click that arrives late** (every popup and, since #145, every rich toast; no
    capability): each `popup/result` with the
    reason `clicked` also has `elapsed_ms`, whole milliseconds between the moment the app got
    the `popup/show` and the moment of the click in the window, on the clock of this PC
    (`Instant`, on Windows `QueryPerformanceCounter`, which also counts sleep). Other reasons
    do not have it, and a receiver ignores fields it does not know. The companion knows how
    long ago it sent the request; what is left after subtracting `elapsed_ms` is the time the
    request and the click spent on their way, without clocks that agree. Above 10 s (less for
    a `keep_open_time` below 20: two thirds of `popup::feedback_wait`, so always before the
    popup says that there was no answer) it does not count the click: no `clicked`, no button,
    but the reason `too_late`. A negative, larger or unreadable `elapsed_ms` is refused as
    well; a click without it (app 0.6.1 and older) counts as before. When a refused click left
    the popup open, the companion sends `popup/feedback` with `"ok": false`.
    *Why:* the app publishes with QoS 1. An unacknowledged publish is not sent again after a
    reconnect (every session is clean, tested), and nothing is published while the connection
    is known to be down. But while the network is silently away the click sits in the TCP
    connection, which the app gives up only after its keep-alive (30–60 s); when the
    network returns before that, TCP still delivers it. Measured with a local broker and all
    packets dropped for 5–45 s: the click arrived up to 52 s after it was made, for a popup
    and for a toast (the whole engine).
  - `managed_settings` + `ha_discovery_setting` (#70): retained `settings/state`
    `{"revision", "remote_allowed", "ha_discovery"}`, inbound `settings/set`
    `{"revision", "changes": {"ha_discovery": bool}}` (at most 4 KiB, at most 8 keys, no
    duplicates) and outbound `settings/result` (not retained)
    `{"revision", "ok", "errors": {"<field>": "<reason>"}}` (`core/managed.rs`). Whitelist:
    only `ha_discovery`. Broker, credential, TLS and home-network settings are never in the
    state (no MACs on the broker) and refused as `not_allowed`. Every valid change is
    confirmed on the PC first: a rich toast (`duration="long"`) with Allow / Decline /
    Don't ask again (25 s, the banner time: a late click from the notification centre may not
    arrive and must not count as a refusal); meanwhile `request: pending`, on
    Decline/X/timeout `request: declined`; a click on the toast body ends it as
    `request: declined` without counting; after Allow it is applied and a plain toast confirms it. "Don't ask
    again" declines and turns `remote_settings` off. One question at a time: another request
    meanwhile gets `request: busy` (only the asked request gets a final answer). After a
    declined (Decline or X) or unanswered question every valid change is
    `request: declined` without a toast for 10 minutes (invalid requests still get their
    field errors, no-ops `ok`), and after 3 of them until the app restarts or the user turns
    `remote_settings` off and on again; a body click and quitting the app do not count. A change of a managed setting in the window closes an open
    question at once (`request: remote_disabled` or `revision: stale`). All or nothing, only
    at the current `revision`, checked again at Allow. Only the engine hands out revisions:
    the window sends its edits of the managed fields, which the engine applies on top of its
    own state and reports back for storing in `settings.toml`. The user can refuse all
    changes (`remote_settings`, default on). With `ha_discovery` off the app clears its own
    discovery configs at every connect and publishes none.
  - `update_install` (#94): announced only by a copy whose updater runs (the installed
    copy; §2a). Inbound `update/install` `{"id"}` (id 1–64 of `A-Za-z0-9_-`, at most 256
    bytes, nothing else; retained ignored), engine rate limit 3, then one per 10 minutes
    (over it: `refused`/`rate_limited`, those answers limited to 5, then one per 2 s, beyond
    that no answer). Outbound `update/result` (not retained) `{"id", "result", "reason",
    "version"}`: `checking` (accepted, the check runs; one final answer follows), then
    `up_to_date`, `waiting` (+ `version`), `asked` (+ `version`), `failed` (also: GitHub's
    rate limit still asks to wait), `disabled`, or `refused` with `reason` `busy` (answered
    at once while the updater works), `rate_limited`, `not_available` (no updater in this
    copy) or `version_refused`. `reason` and `version` are `null` otherwise
    (`core/updaterequest.rs`). Behaviour per `update_mode` in §2a.
  - `meeting`: retained `meeting` `{"since", "camera", "muted"}` while `in_meeting` is on
    (`since` = the wall clock when `in_meeting` turns on, whole seconds, so a few seconds
    after the real start: the ~2 s debounce plus up to one sample interval, not subtracted;
    fixed per meeting, so `now - since` includes sleep; `camera`/`muted` from
    `video_on`/`teams_mic_muted`, `null` when unknown), an empty retained payload otherwise
    and on a normal quit; republished on every connect (`core/meeting.rs`). After a crash or
    power loss the last payload stays retained until the next connect: consumers must treat
    it as valid only while `availability` is `online`.
- Command topics accept only the exact expected payloads (`ON`/`OFF`); anything else is
  logged and ignored.

## 5. Home-network gating

- Optional. Connection ("Only connect at home") holds a list of "home" default-gateway MAC addresses.
- The app connects to MQTT only while **any** default-route gateway's MAC matches the list
  (so VPN/Tailscale exit nodes and docks don't break it). Empty list = always connect.
- "Use current network" button adds the current gateway MAC(s).
- Re-check on network change notifications and every 30 s.
- Meeting totals keep counting while away.

## 6. User interface

- Tray icon: neutral when idle, **red dot** in a meeting, **orange dot** when muted in a
  meeting, grey when MQTT is disconnected. Tooltip shows the state in words.
- Tray menu: Open, Connect/Disconnect, Start with Windows (check), Quit.
- Left click opens the window. Closing the window hides it to the tray; Quit exits.
- Window (native Rust GUI, e.g. egui/eframe, small and fast):
  - A menu on the left (on top below 640 points wide), with the MQTT state and broker
    host always in view, and the number of problems on Overview.
  - **Overview**: one sentence about the state (in a meeting or not, Teams not running,
    nothing known yet, first start without a broker), microphone/camera/screen under it during
    a meeting, a
    block per problem (connection and every warning) with a button to the place where it
    is solved, the install offers, and meeting time as 14 daily bars plus today, yesterday,
    this week, last week and total (a sentence instead before the first meeting).
  - **Sensors**: per sensor the value Home Assistant gets now (unknown is its own word,
    never "no"), with a switch for `screen_sharing`, `audio_device_name` and
    `idle_minutes` (off = "not sent"); the value is what the engine sends, with "not applied
    yet" while the switch differs from it (saving blocked); the limited functions.
  - **Notifications**: toasts while sharing (Show afterwards/Drop), camera popups while
    sharing (never, as far as sharing is seen), show camera popups during a call (#101).
  - **Connection** (validated, with clear inline errors; connection fields apply on Enter,
    focus loss, Save or leaving the page; a save bar shows only while there is something to
    tell, under the page so Tab reaches the fields first; an invalid field also shows it on
    the other pages; its only button is one that does something: Save while edits wait, "Go to
    Connection" for an invalid field seen from another page, "Try again" after a failed save
    ("Could not save:" and what Windows said), none for "Saved" or on Connection for an
    invalid field, where fixing the field saves; the bar keeps its height between states, an
    error over two lines is cut off and shows in full on hover or keyboard focus): host,
    transport (TCP/TLS/WS/WSS), port, WS path, username, password (masked),
    the Home Assistant address for pages from a camera popup (empty: open nothing) and whether
    those open in the Home Assistant app in Edge (off by default, §7.4), home
    gateway MACs; under **Advanced**: "Allow self-signed certificate" (explicit warning
    text: encrypted but not verified) with the trusted fingerprint, optional CA file (checked
    only with TLS/WSS, like the WS path only with WS/WSS: a hidden field keeps its value but
    never blocks saving; with TLS and a wrong CA file the app does not connect), MQTT
    version, device id, discovery prefix, MQTT discovery and remote settings. A changed
    certificate, or any self-signed one while the stored fingerprint is damaged, shows at the
    top with "Trust the new certificate" (only with TLS and
    self-signed on, as before; otherwise the block explains that).
  - **General** (auto-saves): start with Windows, updates (Install automatically/Ask before
    installing/Do not check, §2a), theme (Like Windows/Light/Dark, following Windows live),
    language (Like Windows/Nederlands/English), Reset statistics, Remove app data.
  - **About**: version, architecture, licence, link to the repository and manual, "Check
    for updates" with the updater's status, "Open log folder", "Copy diagnostics" (no
    secrets in it).
  - Red only for problems and removing; colours in `core/brand.rs` with WCAG AA tests for
    the light and the dark theme. Segoe UI (and its semibold for titles) is loaded from the
    Windows Fonts folder when present, at most 32 MiB and checked first (in epaint 0.38.1 a
    file its parsers refuse panics while building the fonts, and a damaged `head` that they
    accept gives a panic (a `debug_assert`; a release build is not measured) or a hang at
    full CPU while drawing; the app's own check keeps both out); never bundled, the bundled
    font otherwise. A page keeps a lane free on its right for the scroll bar, so the bar
    never covers content and content does not move when it appears; a button whose text
    does not fit wraps its text and grows in height.
- Lost graphics device (#131): when Windows restarts the graphics driver, wgpu reports the
  device as lost and egui-wgpu 0.38 panics at the next frame, also while the window is
  hidden (eframe paints it then too). Only the window is built again, in the same process
  (`win/window.rs`, `core/graphics.rs`); the engine, MQTT, the tray icon, the open page and
  edits that are not saved yet stay.
  - Only this panic: on the window thread, while wgpu has reported the device lost (a driver
    restart, or no graphics memory left), and from the source of egui-wgpu, wgpu or
    gpu-allocator. The log keeps the panic with its location and message. Every other panic
    ends the app (§7.8). The crate folder in the panic's location decides, so CI and the
    release workflow check that the exe still holds that path
    (`scripts/ci/Test-GraphicsLossExe.ps1`).
  - A call can fail on a removed device before wgpu has noticed the loss, such as giving the
    window another size; wgpu then returns an ordinary error and by default panics on it
    (#139). The app handles these errors itself, on every new device: it asks Windows
    (`ID3D12Device::GetDeviceRemovedReason`). Device removed: noted as a loss, and the next
    frame takes the normal path. Device fine: a bug, so the app ends with code 2. The log has
    the reason Windows gives.
  - To ask that, the app holds a reference to Windows' device of its own. wgpu unloads
    `d3d12.dll` with its last handle, and releasing a device after that crashes: v0.7.0 did
    so on a real graphics card (`D3D12Core.dll`, 0xC0000005), while cleaning up the lost
    window. So the reference lives together with a handle on wgpu's instance, which keeps the
    DLL loaded, and is released first (`WatchedDevice`).
  - The loss shows at the next frame, so a hidden window is built again when something
    changes or when the user opens it. A minimised window is not drawn and notices the loss
    only when it is restored. After 2 s a new window is built: hidden if it was hidden, else
    at the same place and size, or in the middle of the primary screen when its title bar
    would be off every screen. It takes the focus only when the user asked for the window
    (tray icon, starting the app again) less than 10 s ago and the device was lost before it
    could be drawn (#139). A window that was maximised is maximised again when the user goes to it, because
    maximising activates it. Scroll and
    cursor positions are lost. What the user picks in the tray menu meanwhile waits for the
    new window. If building fails: again after 2, 5, 10, 10 and 10 s.
  - During the restart the displays can fall back to another scale or resolution for a few
    seconds, and Windows then changes the window too. So the size is kept in points, never
    below the minimum, and the place from before a display change counts when the loss comes
    within 10 s of it, or when the displays are back by then (`core/place.rs`). A window
    that is built again while the displays are still different goes to its old place once
    they have been back for 1 s, for at most 60 s; a minimised or maximised one is left
    alone. A scale the user chose meanwhile stays: same size in points. When the user drags
    the window or its border (`GUI_INMOVESIZE`) while the displays are as they were, the new
    place counts at once. A drag on the fallback displays does not count, and within those 10 s
    neither does a move with the keyboard (Win+arrow), or a drag for which Windows shows only
    an outline (Windows' setting "Show window contents while dragging" off). The order in which Windows lists the
    displays is ignored.
    CI checks this with a real change of the scale, 150% to 100% and back, and with a drag
    (`scripts/ci/Test-WindowPlace.ps1`); without a scale of 150% the check fails.
  - Errors of eframe, egui-wgpu, wgpu-core and wgpu-hal go to the log, so it has the Windows
    error code of the loss: each text once a minute, at most 10 texts, 300 characters each.
    A new window that is drawn in software while the one before used a graphics adapter is
    logged as a warning; the app does not look for the adapter again until it is restarted.
  - Limit: 5 losses in 10 minutes. At the next one, or when no attempt is left, the app
    saves, shows a Windows notification that it stopped (waits at most 2 s for it),
    publishes `offline`, logs why and ends with exit code 2. The app never starts
    itself again, so no count has to survive a restart, and no second copy can appear.
    This does not undo an update: the start is confirmed to the update watch after 5 s
    (§2), and giving up takes at least 10 s, also when every window is lost at once.
  - What still ends the app: a crash inside the graphics driver itself, which runs in this
    process and cannot be caught (no exit code 2, nothing in the log); a panic of the
    graphics crates before anything has noticed the loss; and a loss while the very first
    window after a start is being made, because there is no device to watch yet. In the first
    5 s after an update these end in a rollback, like every failed start.
  - Test builds only: the Cargo feature `graphics-loss-test` (never enabled by the release
    workflow) removes the DX12 device of the first `THL_TEST_GRAPHICS_LOSS` windows. CI runs
    the app with it on Windows (`scripts/ci/Test-GraphicsLoss.ps1`): lost between two frames,
    just before the window gets another size, and in the frame in which the user opens the
    window; and that a camera popup meanwhile stays as it is, with a used button off and
    `elapsed_ms` still counted from the request. Not covered: a loss in the middle of drawing a frame (the software renderer of a
    CI runner crashes on that) and a real driver.
    On a CI runner `d3d12.dll` stays loaded whatever wgpu does, so releasing the device too
    late does not crash there; a unit test checks the order instead
    (`a_removed_device_ends_only_the_window`). Only the test by hand below shows
    the whole recovery on a real driver; look in the Windows event log too, because a crash
    there leaves nothing in the app's log.
  - By hand, with a real driver and a release build: `pnputil /restart-device "<instance id>"`
    as administrator, with the id of the display adapter from
    `pnputil /enum-devices /class Display`. The screen goes black for a moment. The window
    must come back after a few seconds in the same place, and the log must say "the graphics
    device is lost" with the reason. Win+Ctrl+Shift+B is not a reliable test: on an Intel Arc
    it did not lose the device.
- UI language: English and Dutch, chosen from the Windows UI language by default.
- Accessible: keyboard navigable with a visible focus, names for screen readers on the
  menu items and switches, meaning never by colour alone, readable at 100–200% scaling.

## 7. Security requirements (hard)

The app runs on managed company laptops. Treat every input as hostile.

1. **Secrets**: the MQTT password is stored encrypted with DPAPI (CurrentUser scope, with
   app-specific entropy). Never logged, never in diagnostics, zeroised in memory after use
   where practical.
2. **TLS**: certificate verification on by default against the Windows/webpki roots (plus
   optional user CA file). Never silently fall back to plaintext or to unverified TLS.
   "Allow self-signed" is an explicit opt-in shown with a warning in the UI and the log.
   With it, the broker certificate is pinned by SHA-256 on first use; a changed certificate
   is refused until the user trusts it (#15). A stored fingerprint that cannot be read is
   kept, matches nothing and is never taken for "none yet": the app says so and trusts a
   self-signed certificate only after the user does. While connected with a certificate that
   passes the normal check (so nothing to trust) and every field is valid (so the save goes
   through), the user can clear the damaged fingerprint under Advanced; the text there says
   that this is first use again. A fingerprint learned on first use is stored at once, also
   when the app ends right after; settings from the window that do not have it yet never undo
   it for the same broker (host, port, transport, self-signed on). When writing it fails, the
   next save (also a refused one) and the end of the app write it again, and a refused save
   does not hide the error.
   Connecting without TLS to a non-private address shows a warning.
3. **Inbound MQTT is untrusted**: strict payload size limits, exact matching on command
   payloads, no shell/process execution of any kind triggered by MQTT, no file paths or
   URLs from MQTT are opened. A camera popup may name a *path* on the user's own Home
   Assistant (`popup_actions`), which only a click by the user opens. `hapage::valid_path`:
   begins with exactly one `/`, at most 256 bytes, letters, digits and `-._~/` (plus `=&:,+`
   after one `?` and one `#`), no `//` anywhere, no `.`/`..` step, nothing below `/auth`,
   `/api`, `/config`, `/hassio`, `/developer-tools`, `/marketplace` or `/hacs`, no
   `_my_redirect` step, no `auth_callback` query (the companion has the same list). `hapage::page` joins it to the origin of the
   setting `ha_url` (`http(s)://host[:port]`, no user name, path or query), parses the result
   again and requires the same scheme, host and port. The address is never published, logged
   or changed over MQTT. Toast text is escaped. Pictures from MQTT (rich toasts,
   camera popups) are bytes, never URLs, checked and decoded in Rust; a camera popup's
   picture stays in memory only. Command floods are dropped in the
   connection task before parsing (§4, #81).
4. **No arbitrary execution**: the app never launches other programs except Explorer to open
   its own log folder, the default browser for the fixed repository/manual URLs and, after a
   click in a camera popup, for a checked page of the user's own Home Assistant (3), and its own
   installed exe after an install or a verified update (§2a). With the local setting
   `ha_open_in_app` (Connection page, **off** by default, not a managed setting and never over
   MQTT) that page goes to Microsoft Edge instead, in Home Assistant installed there as an app
   (`core/edgeapp.rs`, `win/edgeapp.rs`):
   - **Which app**: at every click, on the thread that opens the page, `AppExtensionCatalog`
     lists the app extensions `com.ms.webapp.internals.4` of this user (the wait for the answer is at most 3 s). Edge puts
     one in the package of each web app; its description holds
     `parameters?--app-id=<id> --ip-edge-aumid=<Edge>;profile-directory?<profile>;start-url?<address>`.
     The catalog answers with just those texts, without a list of all packages and without
     reading manifests; nothing is cached. Accepted only when every part is there exactly once,
     the start address has the scheme, host and port of `ha_url`, the app id is 32 letters
     `a`-`p`, the profile is `Default` or `Profile <number>`, and the text names stable Edge.
     The sender is not proven: any installed package (MSIX, Store), also a sandboxed one, can
     declare this extension with its own description. If it knows the origin of `ha_url` it can
     choose the Edge profile and the app id, or force the browser as a second candidate; never
     another program, extra arguments or another address. What Edge does with an unknown or
     foreign app id was not measured. There is no signature check, because the real package
     has `SignatureKind` `None` (measured) and would be refused.
   - **Start**: `msedge.exe` from `Microsoft\Edge\Application` in the Program Files folders that
     Windows names (never PATH, an environment variable or the current folder), directly without
     a shell, with exactly three arguments: `--profile-directory=`, `--app-id=` and
     `--app-launch-url-for-shortcuts-menu-item=<page>`. The checked page has no spaces or quotes,
     so it cannot become another argument. Nothing from MQTT chooses the program, the profile or
     the app id. Each start opens a new window.
   - **Otherwise the browser**, as with the setting off, with one warning in the log that gives
     only the reason: no app, more than one that fits, no Edge, no answer from Windows, or a
     failed start. What Edge does after it started is not seen; the log then says only that
     Edge was started.
   - **Two profiles**: with the app installed in two Edge profiles, Windows listed one package
     (measured with Edge 159), that of one of the profiles, so that one opens. Only when Windows
     lists more than one that fits does the browser open. There is no choice of profile.
   - Neither the description nor this command line is documented by Microsoft as far as we know:
     measured with Edge 159 on Windows 11 (2026-12-30). An ordinary `https` link opens a tab,
     also when the app is set to open supported links.
5. **Files**: all paths are fixed under `%LOCALAPPDATA%\TeamsHaLink`; settings and stats are
   written atomically (temp file + rename). Corrupt files are backed up and replaced by
   defaults rather than crashing. Log files rotate (5 × 1 MB) and never contain secrets,
   message content or full Teams log lines (only the extracted state).
6. **Teams logs** may contain personal and company data: parse only the minimum needed,
   keep nothing but the derived state, and never copy raw lines anywhere (including test
   fixtures: fixtures are synthetic).
7. **Minimal privileges — must fully work as a standard (non-admin) user** on a managed
   laptop: asInvoker manifest, never request elevation (no UAC prompt in any flow), never
   write to `HKLM`, `Program Files`, `ProgramData` or other users' profiles, no services, no
   scheduled tasks, no firewall rules, no listening sockets, no drivers. Every feature
   (including system-mic mute, toasts, autostart, home-network detection) must use APIs that
   work without admin rights; if an API fails with access denied, degrade gracefully and say
   so in the UI instead of asking for elevation. The manual states this explicitly.
8. **`unsafe`** only in small, documented FFI wrappers (`// SAFETY:` comment on each block);
   `#![deny(unsafe_op_in_unsafe_fn)]`, clippy pedantic-clean where reasonable, no
   `unwrap()`/`expect()` on runtime data (panics only for programmer errors).
   A panic hook writes a crash note to the log and ends the app with exit code 2 (LWT
   marks it offline; the update watch reads 2 as a crash). There are two exceptions. The
   window's panic over a lost graphics device unwinds to the window's event handler (§6).
   And checking a received picture (rich toast, camera popup): `core/panicguard.rs` marks the thread,
   the hook lets that one panic unwind to the check, which refuses the picture (`invalid`)
   and logs a warning with only the code location. A second panic while it unwinds, or any
   panic after the check on the same thread, still ends the app with code 2.
9. **Supply chain**: minimal dependency tree; `Cargo.lock` committed; `cargo deny`
   (licences MIT-compatible only, no unknown registries/git deps, bans duplicates where
   feasible, advisories) and `cargo audit` in CI; `RUSTFLAGS` hardening for MSVC
   (CFG `/guard:cf`, CET-compatible, static CRT `+crt-static` so no VC++ redistributable).
10. **Defender-friendly**: no packers, no self-modifying behaviour, no hidden persistence
    beyond the user-chosen `HKCU\...\Run` value.

## 8. Repository

- GitHub `mhoogenbosch/teams-ha-link`, public, default branch `main`, MIT `LICENSE`
  (© 2026 Martijn Hoogenbosch).
- Layout: Cargo workspace — `app/` (binary `teams-ha-link`), `xtask/` (changelog tool),
  platform-independent logic (log parsing, state machine, stats, discovery payloads,
  settings validation) in modules that compile and are unit-tested on Linux too.
- Docs: `README.md` (short, EN with NL section), `docs/manual.en.md`,
  `docs/handleiding.nl.md` (human, friendly, step by step with HA examples: install, first
  connection, home network, entities table, example automations, troubleshooting, removal,
  privacy), `SECURITY.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, `CHANGELOG.nl.md`.
- `.github/`: CI (fmt, clippy, tests on Linux + Windows, cross build x64 + ARM64), CodeQL
  (Rust), cargo-audit (weekly + on PR), cargo-deny, Dependabot (cargo + actions, grouped
  minor/patch, weekly Monday 05:00 Europe/Amsterdam), release workflow on tag `v*` (builds
  both exes, SHA-256 files, release notes from the changelog fragments, bilingual), issue
  templates, PR template with changelog-fragment checkbox. Workflow token permissions
  read-only by default; actions pinned by full commit SHA.

## 9. Changelog system

One source, two languages. Each PR adds `changelog.d/<pr-or-slug>.toml`:

```toml
type = "fixed"          # heads-up | new | improved | fixed | security
pr   = 42
[en]
summary = "One sentence: what the user notices."
detail  = "Optional, at most two sentences on why."
[nl]
summary = "Eén zin: wat de gebruiker merkt."
detail  = "Optioneel, hooguit twee zinnen over het waarom."
```

Release fragment `changelog.d/_release.toml` with `[en] tldr` / `[nl] tldr`.
`cargo xtask changelog <version>` validates (both languages present, known type, summary is
one sentence), renders into `CHANGELOG.md` (EN) and `CHANGELOG.nl.md` (NL) and
`target/release-notes.md` (EN, NL in a `<details>` block), then deletes the fragments.
Section order: ⚠️ Heads-up / Let op, ✨ New / Nieuw, 👍 Improved / Verbeterd,
🐛 Fixed / Opgelost, 🔒 Security / Beveiliging, then a collapsed "Under the hood /
Onder de motorkap: N dependency updates" list built from Dependabot PR titles since the
previous tag. Empty sections are omitted. Each release starts with "In short / In het kort".
`cargo xtask changelog --check` runs in CI on PRs.

## 10. Wish list (NOT in scope for v0.1 — do not implement)

Kept here so the design leaves room for it. Each item becomes a GitHub issue once the repo
exists.

1. **Done (#59, PR #71): rich toasts with image and action buttons**, see §4
   (`toast/rich`); no longer part of this wish list. Use case: the doorbell rings, the toast
   shows the camera snapshot with "Open door" / "Ignore" buttons, and the chosen button
   goes back to HA as an event, so HASS.Agent is no longer needed for this.
   Security design points to settle first:
   - the image comes in as bytes over MQTT (size cap, PNG/JPEG only, decoded with a
     memory-safe decoder), never as a URL the app fetches;
   - buttons are a whitelist of up to 3 `{id, title}` pairs; a click publishes only the
     `id` to a fixed `teamshalink/<device_id>/toast/action` topic (or an HA `event` entity);
   - the toast expires (default 30 s), and nothing runs locally on a click.
2. **Done (#2): auto-updater** with signed releases, see §2a. Installing from Home
   Assistant (an `update` entity with `install`): done (#94), §2a and §4 `update_install`.
3. **Done (#3): suppress toasts during screen sharing** + binary_sensor `screen_sharing`,
   see §3 and §4.
4. **Audio output device sensor**: `audio_output` (headset / speakers / other, plus
   device name) from the default communications render device. Lets HA lower the speakers
   only when the meeting audio comes from the speakers.
5. **Keyboard/mouse activity**: `idle_minutes` from `GetLastInputInfo` (no hooks, no
   keylogging, only the time since the last input). Reliable "at the desk" signal.
6. **Done (#6): docked / displays / power**: `display_count`, `on_ac_power` and `docked`
   (external display connected), see §3. "Docked + home network" ≈ at the office desk.
7. **Teams log health**: diagnostic sensor `teams_log_health` (`ok` / `stale` /
   `unknown_format` / `not_found`) plus `last_valid_log_line` timestamp, so a Teams update
   that changes the log format shows up in HA immediately.
8. **Meeting timing**: `current_meeting_minutes` and `minutes_since_last_meeting` (e.g.
   break reminders after back-to-back meetings).
9. **Speaking detection**: binary_sensor `speaking` from the capture peak level
   (`IAudioMeterInformation`); only a debounced on/off, never audio data, nothing stored.
10. **Auto-mute on lock**: setting (default off) that sets `system_mic_muted` on session
    lock and optionally restores it on unlock.
11. **Other meeting apps**: detect calls in Zoom, Webex and browsers (Meet/Teams web) via
    per-app microphone/camera use; sensor `meeting_app`.
12. **Windows Focus / Do Not Disturb state** as a sensor.
13. **Replace HASS.Agent for this user**: with 1, 5, 6 and session state, Teams HA Link
    covers what HASS.Agent is used for here. One signed app instead of two means less attack
    surface and less ASR hassle.

14. **Companion Home Assistant integration** (phase 2; separate repo
    `teams-ha-link-ha`, Python, installed from the HA Marketplace as a custom repository). It
    rides on MQTT via HA's own MQTT client: the app still opens no ports and never holds an HA token.
    Without it, plain MQTT Discovery keeps working. Features:
    - **Statistics backfill**: imports meeting minutes/counts per hour via
      `async_import_statistics`, so days the laptop was away appear at the right time in HA's
      long-term statistics instead of as one jump at reconnect.
    - **Action `teams_ha_link.send_toast`** with a target device, title, message, optional
      `camera` entity (the integration fetches the snapshot inside HA and sends the bytes),
      up to 3 buttons and a timeout; returns the chosen button as **response data**
      (`response_variable`), so an automation can simply wait for the answer.
    - **Repairs**: Teams log format unknown, app version outdated, clock skew, home-network
      list empty while away for a long time, MQTT TLS unverified.
    - **Manage the app from HA**: options flow for home gateway MACs, auto-mute on lock, toast
      behaviour during screen sharing, etc., pushed as a signed/validated settings message;
      one place for all laptops.
    - **Diagnostics download** (redacted) and an **update entity** showing the installed app
      version against the latest GitHub release.
    - **Config flow** with automatic discovery of apps announcing themselves on MQTT,
      NL/EN translations, proper device and entity naming.
    - **Device triggers and conditions** in the automation editor ("meeting started",
      "camera switched on", "muted"), plus bundled **blueprints** (do-not-disturb lamp,
      lower speakers during meetings, break reminder).
    - **Person-level aggregate**: "in a meeting on any device" per person (laptop at home +
      privé Surface Pro), so automations don't care which machine is in use.
    - **Assist intents**: "Zit Martijn in een meeting?" / "Is anyone in a call?".
    - **Dashboard**: a ready-made view or card with status, today/week totals and history.
    App-side prerequisite (cheap, already in v0.1): the retained `info` topic with a protocol
    version (§4).

Deliberately excluded (conflicts with "never talk to Microsoft services", §3): setting
Teams presence from HA, reading the Teams/Outlook calendar.

## 11. Release rule

No release is tagged until an independent security review (Fable) of the full diff since the
previous release has passed and its findings are fixed or explicitly accepted by the owner.
