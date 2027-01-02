# Changelog

All notable changes to Teams HA Link. Dutch version: [CHANGELOG.nl.md](CHANGELOG.nl.md).

<!-- next-release -->

## v0.7.3 — 2027-01-02

**In short:** A click on a notification that arrives too late no longer counts, if your automation works through the Teams HA Link integration; [update that to version 0.7.1](https://github.com/mhoogenbosch/teams-ha-link-ha/releases/tag/v0.7.1) for this. Two small problems with the window are also fixed. Your settings and everything that already worked stay as they are.

### 🐛 Fixed

- An old "could not be saved" message no longer stays in the window after the settings were saved after all. This happened when the later save came from the app itself, for example for a change by Home Assistant. (#152)
- A window you drag just after Windows restarted the graphics driver stays where you put it. It could go back to its old place for up to a minute after the restart. (#152)

### 🔒 Security

- A click on a notification that reaches Home Assistant more than 10 seconds late, for example after a network dropout, no longer counts, but only with integration 0.7.1 or newer and an automation that works through that integration. The automation then gets the answer too_late without a button, so if it checks the button it does not open the door; how long you wait before you click does not matter, also in the notification centre. An automation that reads the MQTT answer itself is not protected and has to compare the times itself, as the [manual](https://github.com/mhoogenbosch/teams-ha-link/blob/v0.7.3/docs/manual.en.md#a-notification-with-a-picture-and-buttons) explains. (#151)

## v0.7.2 — 2027-01-01

**In short:** The window keeps its size when Windows restarts the graphics driver, and Video on now also reads the camera button in Teams. That may help if you use a virtual camera, but it has not been tried with a real one yet. Your settings stay as they are, and this version works with the same Teams HA Link integration as app 0.7.1.

### 👍 Improved

- Video on now also reads the camera button in the Teams window, which may help with a virtual camera that Windows does not report (#125). The Dutch labels of that button were measured in Teams; the English labels and a real virtual camera have not been tried yet. When the app does not recognise the button, the sensor works as before. (#129)

### 🐛 Fixed

- The window keeps its size when Windows restarts the graphics driver. On a screen with a scale above 100%, for example 150%, it could come back smaller after every restart. (#149)

## v0.7.1 — 2027-01-01

**In short:** A button in a camera popup can now leave the popup open and show whether it worked, and a click in a camera popup that arrives too late no longer counts. If you use the Teams HA Link integration, [update it to version 0.7.0](https://github.com/mhoogenbosch/teams-ha-link-ha/releases/tag/v0.7.0) first: both need that version. Your settings and everything that already worked stay as they are. Version 0.7.0 of the app was skipped and never released.

### ✨ New

- A button in a camera popup can leave the popup open and show whether it worked, for example Opened or Failed after you open the door. If Home Assistant does not answer in time, the button says so. This needs integration 0.7.0 or newer and the option keep_open on the button; the [manual](https://github.com/mhoogenbosch/teams-ha-link/blob/v0.7.1/docs/manual.en.md#a-button-that-leaves-the-popup-open) has an example. (#142)

### 🐛 Fixed

- The app now also keeps running when the graphics driver restarts just as the window changes size. Before, the app could stop without a word in that case. A window you open yourself during such a restart now also comes to the front. (#141, #147)

### 🔒 Security

- A click in a camera popup that reaches Home Assistant more than 10 seconds late, for example after a network dropout, no longer counts, so it no longer opens a door. If the button also opens a page, that page still opens, because the app does that itself at the click. This needs integration 0.7.0 or newer; a popup that stays open then says Failed. (#144)

## v0.6.1 — 2026-12-31

**In short:** This version fixes a few problems and adds no new functions: when Windows restarts the graphics driver, the app now normally builds its window again instead of stopping, and the bar at the bottom shows a button only when it does something. If you use Allow self-signed certificate, the app is stricter in two rare cases in which it could trust a new certificate without asking. Your settings stay as they are, and the Teams HA Link integration does not need an update.

### 👍 Improved

- The bar at the bottom of the window shows a button only when it does something, so Save no longer shows after everything is already saved. If saving fails, the bar now says so and the button is called Try again. If a field under Connection needs fixing, the bar on the other pages only has Go to Connection. (#136)

### 🐛 Fixed

- The app now normally keeps running when Windows restarts the graphics driver, for example during a driver update. Before, the app stopped and Home Assistant saw the PC offline until you started it again. Now only the window is built again, in the same place, while Teams and the connection to Home Assistant carry on; in rare cases, or when the driver keeps failing, the app can still stop. (#135)
- A wrong CA certificate path no longer blocks saving when the connection does not use TLS and the field is hidden. The path is kept. Back on TLS or WSS, the field shows again with its error, and the switch to TLS is only saved once the path is right or empty. (#136)

### 🔒 Security

- With Allow self-signed certificate on, a damaged saved fingerprint no longer makes the app trust the first certificate it sees after you change a setting. The app keeps refusing, says that the saved fingerprint is damaged and shows the broker's one, so you can compare it and trust it yourself; if the broker's certificate passes the normal check, the app connects and a button under Advanced clears the damaged fingerprint. This could only happen when the settings file was damaged or edited by hand. (#137)
- With Allow self-signed certificate on, changing a setting or quitting at the very moment the app first trusts the broker's certificate no longer makes it trust the first certificate a second time. The app now keeps the fingerprint it just learned. Another broker or turning the option off and on still forgets it. (#138)

## v0.6.0 — 2026-12-31

**In short:** A page from a camera popup can now open in Home Assistant installed as an app in Microsoft Edge, if you turn that on under Connection. As far as we know Microsoft does not document this way to open an app, so a later version of Edge may change it; if pages no longer open well, turn the setting off. If you leave it off, nothing changes, and the Teams HA Link integration does not need an update.

### ✨ New

- Pages from a camera popup can open in Home Assistant installed as an app in Microsoft Edge, instead of in a browser tab. Turn on Open pages in the Home Assistant app on the Connection page; it is off by default. Every click opens a new window, and if the app is not found the page opens in your browser. (#133)

## v0.5.0 — 2026-12-29

**In short:** A camera popup can now have buttons, open a page of your Home Assistant and refresh its picture, and there are new sensors for your displays and mains power. If you use the Teams HA Link integration, update it to version 0.6.0 first: it needs that version for the new popup functions and the new sensors. To open pages, type the address of your Home Assistant on the Connection page; it is empty by default, and then nothing opens. Your settings and everything that already worked stay as they are.

### ✨ New

- A camera popup can have up to three buttons, and a click can open a page of your Home Assistant in the browser. A button can ask for a second click, and Home Assistant gets the button you chose. Pages open only on the Home Assistant address you type on this PC (Connection page), which is empty by default and never goes to the broker. (#126)
- New sensors: how many displays are active, whether an external display is connected, and mains power or battery. What Windows does not tell is unknown; over Remote Desktop that can happen. Only a number and on or off go to your broker, never the name of a display. (#127)
- The picture of a camera popup can refresh about every second while the popup is open. Off by default; you turn it on in the action in Home Assistant. It is a slow slide show, not video, and changes nothing else about the popup. (#128)

## v0.4.0 — 2026-12-28

**In short:** The window has a new layout with a menu; your settings stay as they are and nothing changes in Home Assistant.

### 👍 Improved

- The window has a new layout: a menu with Overview, Sensors, Notifications, Connection, General and About, with the connection state always in view. Overview tells your state in one sentence, shows each problem with a button to where you solve it, and your meeting time of the last 14 days as bars; Sensors shows the value Home Assistant gets now, with a switch where you can turn it off. On Connection the rare options are folded under Advanced, on Windows the app uses the Segoe UI font of your PC, and help texts are short with the details in the manual. (#121)
- The app now uses newer versions of the libraries tokio, zune-jpeg and tray-icon.

### 🐛 Fixed

- The scroll bar no longer covers the switches, buttons with a long text stay inside the window, and install errors are in your language. A page keeps room on its right for the scroll bar, so nothing moves when it appears. When installing or deleting the download fails, the app explains why in English or Dutch, with the message from Windows after it. (#122)
- A picture the app cannot read no longer stops the app: only that toast picture or camera popup is refused. Before, a bug in the image decoder that one received picture triggered ended the whole app, and Home Assistant saw it go offline. Now the app refuses that picture, writes a warning to its log and keeps running; any other error still stops the app as before. (#123)

<details><summary>Under the hood: 2 dependency updates</summary>

- Bump tray-icon from 0.28.0 to 0.29.0 (#120)
- Bump the cargo-minor-patch group with 2 updates (#119)

</details>

## v0.3.2 — 2026-12-27

**In short:** v0.3.0 and v0.3.1 were never released (a hand test of the v0.3.0 draft found that Screen sharing did not turn off again; the release check of v0.3.1 stopped on a new advisory for a Linux-only dependency that is not in the Windows app); everything from them is in 0.3.2, together with that fix. New for Home Assistant: sensors for where the sound of calls goes, your idle minutes and screen sharing in Teams, a camera popup with a large picture, and the integration's update entity can ask the app to look for an update now; with the Teams HA Link integration these need version 0.4.0 or newer.

### ✨ New

- With the companion integration (0.4.0 or newer), the app's update entity in Home Assistant can ask the installed app to look for an update now; it never installs by itself: a found update still waits for a quiet moment, or with Ask before installing the question appears on the PC. With Updates set to Do not check the request is refused, and while the app is already checking, downloading or installing it answers busy at once. Home Assistant sends no download address or file: the app checks GitHub and verifies the download exactly as before. (#103)
- New sensor Audio output: headset, speakers or other, from your default communications playback device, so Home Assistant can, for example, turn the office speakers down only when a call plays through the PC's speakers. A monitor or TV over HDMI or DisplayPort counts as speakers, and the device's name goes along as an attribute only when you turn on Send the name of the sound device to Home Assistant in Settings (off by default). The app reads only the kind and name of the device, never any sound. (#106)
- New sensor Idle minutes: the whole minutes since your last keyboard, mouse, touch or pen input, so Home Assistant knows whether you are at the PC, for example to turn the desk lamp off after ten quiet minutes outside a meeting. The app only asks Windows when the last input happened (GetLastInputInfo), without hooks and without ever seeing which key or button it was; after about 49.7 days without input (71581 minutes) it starts again at 0. It is on by default; turn off Send the idle minutes to Home Assistant in Settings and the entity goes away (removed with MQTT discovery, unavailable with the companion integration). (#108)
- New sensor Screen sharing, and while you share your screen in Teams the app holds notifications from Home Assistant back, so a doorbell picture does not appear in a meeting (a best effort, not a guarantee). The app only reads whether Teams shows its Stop sharing button, never the screen; sharing from other apps is not seen, a share that just began can take up to about 15 seconds to be noticed, and when the app cannot tell, the notification is shown. Under Toasts while sharing you choose to show them afterwards (if still current) or drop them; once a share is seen, notifications stay held until Teams has shown for 5 seconds that it ended, and a notification with buttons that is not shown answers suppressed. (#109)
- Home Assistant can show a camera popup on the PC: a window with a large picture (for example the doorbell) in the bottom-right corner that never takes the focus and closes after its time or with a click. It is not shown while you share your screen in Teams (as far as the app can see that), while the PC is locked, or during a Focus session or a full-screen app, and you can keep it away during calls too; the picture stays in memory only. With the companion integration this is the action teams_ha_link.show_popup (integration 0.4.0 or newer), with a width you choose from 240 to 1600 pixels. (#110)

### 🐛 Fixed

- When an update is undone because the running app did not quit in time (a menu or dialog of it stayed open), that app now simply keeps running, however long the menu or dialog stays open, and its window opens if you started the app in the meantime. Before, if the menu or dialog stayed open for more than 30 minutes, no copy was running once it closed. If the app does not quit 3 times for the same update, a notification says so and that version is no longer installed by itself. (#102)
- The app now recognises the microphone button of the new Teams in Dutch (Microfoon dempen, Microfoon niet meer dempen) and the English Mute mic / Unmute mic, so Screen sharing turns off again when you stop sharing and is no longer unknown at the start of a meeting. With those labels the button was not understood, so Teams microphone muted could not be read from the Teams window either: it came from the Teams log only, or showed not muted while the microphone was open. When the button is not recognised during a call, the log now says so once per call, with only the number of windows and buttons looked at. (#115)

## v0.2.2 — 2026-12-24

**In short:** The installed app now keeps itself up to date with signed releases, at a moment you are not in a meeting or call; coming from 0.2.1 or older, install this version once by hand.

### ⚠️ Heads-up

- From this version on, the app asks GitHub once a day, anonymously, whether there is a new version; choose Settings → Updates → Do not check if you do not want that. Version 0.2.1 and older cannot update themselves, so install 0.2.2 once by hand (quit the app from the tray, then run the new exe); after that, updates arrive by themselves. (#93)

### ✨ New

- The installed app now updates itself: once a day it looks for a new release on GitHub and installs it when you are not in a meeting or call and your camera and microphone are free. It is on by default; under Settings → Updates you can also choose Ask before installing or Do not check, and Install now (About tab or tray menu) installs a ready update at once. Only an exe signed with the project's own certificate from an immutable GitHub release is installed, and if the new version does not start completely within 30 seconds the previous one comes back by itself; the replaced version is always kept as teams-ha-link.previous.exe. (#93)

### 👍 Improved

- The app now uses version 0.101 of the Windows API bindings it is built with.
- The README and the manual now explain how the app, your MQTT broker and the Teams HA Link integration for Home Assistant fit together, and recommend that integration.

### 🐛 Fixed

- With MQTT 5, a message from the broker on an over-long or unreadable topic is now noted in the log, as it already was with MQTT 3.1.1. The log line names only the kind of problem, never the topic itself, and uses the same limit as other ignored messages.

### 🔒 Security

- A sandboxed program can no longer take over the signals the app uses to bring its running window to the front by creating them before the app starts. The app then ignores those signals and notes this in the log; a second launch starts a second copy instead of being answered by that program.
- The objects that keep the app to one running copy now live in a private Windows namespace that only your own account can create, so a sandboxed program or another user can no longer occupy them before the app starts, or open them while it runs. Older versions use the old names; the app still finds a running older version and the other way round. The log now says at every start how the app decided it is the only copy, and notes (at most every 10 seconds) when another start asked for the window; if two copies ever run at the same time, the manual's troubleshooting section says what to do.

## v0.2.1 — 2026-12-22

**In short:** A security update: floods of notification or settings requests over MQTT are now dropped before the app reads them, and can no longer fill the log.

### 🐛 Fixed

- A stream of oversized or stored (retained) command messages from the broker can no longer push older lines out of the log. The app now notes such messages in the log with the same limit as other ignored messages, and stored commands no longer count against the limit for live ones.

### 🔒 Security

- A flood of notification or settings requests from the broker is now dropped before the app reads it, so it can no longer keep the app busy. Normal use from Home Assistant, such as a few notifications at once, is not affected; requests over the limit get no answer and are counted in the log.

## v0.2.0 — 2026-12-21

**In short:** Home Assistant can now send notifications with a picture and buttons and ask to turn MQTT discovery off, so the Teams HA Link integration can take over the entities; camera and microphone detection works again on recent Windows builds.

### ⚠️ Heads-up

- The new option that lets Home Assistant turn MQTT discovery on or off is on by default, also after an update. It changes nothing else, and every change waits for your Allow in a notification on the PC. To refuse all changes, turn off "Home Assistant may turn MQTT discovery on or off" under Settings, Home Assistant, or click Don't ask again in the question.

### ✨ New

- Home Assistant can now ask to turn MQTT discovery off or on, so the Teams HA Link integration can take over the entities. Each change waits for your Allow in a notification on the PC, and Don't ask again or an option under Settings refuses all changes. Home networks, broker, password and TLS settings can never be read or changed this way.
- The app now publishes since when you are in a meeting, and whether your camera is on and you are muted, for a future version of the Teams HA Link integration. It is kept on one retained MQTT topic while you are in a meeting and cleared afterwards and when the app quits normally. It holds no meeting title and no participants.
- Home Assistant can now send a notification with a picture and up to three buttons, and hears back which button you clicked. The picture comes along in the message and the app shows its own clean copy, so it never fetches a link. A click only sends the button back to Home Assistant: nothing runs on the PC.
- The app now also keeps your meeting time per hour for the last 14 days and sends it to Home Assistant for the companion integration. With it, the companion integration can put meeting minutes at the right hour in Home Assistant's statistics, also for days the PC was away from home. The existing sensors do not change.

### 🐛 Fixed

- Camera in use, Microphone in use and Video on work again on recent Windows builds such as 26300, which no longer keep usage times in the privacy registry. The app now asks Windows directly which apps use a camera or record audio, and uses the registry only as a fallback. When no source can tell, these sensors show unknown instead of a wrong "not in use".
- Camera in use and Video on no longer stay on after a USB or dock camera is unplugged during a call. The app now forgets a camera as soon as it is unplugged or the app that used it has closed, also when Windows sends no further report for it.
- Notifications from Home Assistant no longer appear next to the question that asks you to allow a settings change. The meeting summary also keeps its last value while the meeting state is briefly unknown, and an update that could not be sent is tried again.

## v0.1.4 — 2026-12-20

**In short:** The first signed release: the exe now carries a Certum code signing signature, so Windows shows who published it.

### ✨ New

- Releases are signed with a Certum Open Source code signing certificate, so Windows shows who published the exe. The release notes, the README and SECURITY.md give the certificate's SHA-256 and say how to check a download. Signing happens on the maintainer's machine, and the signed files get their own build attestation.

## v0.1.3 — 2026-12-20

**In short:** New sensors for break reminders and for the health of the Teams log, plus a more reliable install handover and Remove app data.

### ✨ New

- New sensors for the current meeting's minutes and the minutes since the last meeting, for example for a break reminder after back-to-back meetings. They update once a minute and right away when a meeting starts or ends, and after an hour without meetings the time since the last one moves in steps of five minutes. A call under a minute does not count as a meeting, and the time since the last meeting is unknown until the first one and is kept across restarts.
- New diagnostic sensors show whether the app can still read the Teams log (ok, stale, unknown format or not found), and when it last read a line it recognised. A Teams update that changes the log becomes visible in Home Assistant this way, while a closed or idle Teams is never reported as a problem. Only the time of that line is published, never its content.

### 🐛 Fixed

- Install for this user no longer ends with no copy running when the old copy takes long to quit. The installed copy waited at most 15 seconds for the old one, and quit if that was still running. It now waits up to another 90 seconds, and if the old copy still has not quit, it says so in a message instead of closing without a word.
- Remove app data now waits until the broker has confirmed that the retained messages are cleared, and says so when not all of them went out. The app waits up to two seconds for the broker's confirmations, so on a slow connection the clears no longer get lost without notice. If some are missing or refused, or the app is set up but not connected at that moment, a message tells you to delete the device in Home Assistant yourself.

### 🔒 Security

- A broker connection over WebSocket can no longer crash the app by sending many empty messages at once. The WebSocket library is updated to ws_stream_tungstenite 0.15.1, which fixes RUSTSEC-2026-0694.

## v0.1.2 — 2026-12-17

**In short:** Install for this user no longer freezes the window, the single-instance check can no longer be fooled by a sandboxed program, and Remove app data cleans up the broker more completely without touching another PC's device.

### ⚠️ Heads-up

- If you come from v0.1.0, quit it from the tray icon before you start v0.1.2. v0.1.2 no longer recognises a running v0.1.0 and would start next to it.

### 👍 Improved

- Remove app data now also clears the last known state of every entity on the broker. Before, only the discovery configs, the info topic and availability were cleared, so the retained state messages stayed on the broker without anything reading them.

### 🐛 Fixed

- Delete download no longer says the file is still in use when it was already marked for deletion. If another program, such as a virus scanner, still has the download open, Windows removes it as soon as that program closes it. The offer now simply disappears instead of showing an error.
- Install for this user no longer freezes the window: it runs in the background and shows a progress bar with the current step. While it runs, the install buttons are hidden and Remove app data and Start with Windows are unavailable, and an error still shows as a message. Each step is logged with how long it took, and a temporary copy left by an interrupted install is removed by the next install.
- After installing, the offer to remove older copies now only lists copies that really are older (or the same version). A newer copy, or one whose version cannot be read, is no longer offered. Remove app data still removes every copy.
- Remove app data no longer removes the device of another PC that uses the same device id from Home Assistant. When the app has seen another PC with the same device id, it leaves the shared topics on the broker in place, only marks the device offline as on a normal quit, and logs why.
- After a network change, the app looks up the broker name again right away, so the warning about a public network is correct for the new network. Before, the result was only renewed at the next reconnect, so the warning could stay on (or stay away) after you moved between networks.

### 🔒 Security

- Another program can no longer stop the app from starting by pretending to be a running copy, unless it runs as the same user at the same integrity level. A second launch now gives way only when the running app really answers, and an answer from a program at a lower integrity level, such as a sandboxed process, is ignored. If you come from v0.1.0, which cannot answer, quit it from the tray first: v0.1.2 no longer recognises a running v0.1.0 and would start next to it.

## v0.1.1 — 2026-12-17

**In short:** Install for this user, a remembered broker certificate and a hardened release build, plus fixes from an independent security review.

### ⚠️ Heads-up

- To update, quit the running app from the tray icon first, then start the new exe and click Install for this user. A new version started while the old one still runs only brings the old window to the front. The manual has a new Updating section with these steps, and says where the Install button is after Don't ask again: on the About tab.

### ✨ New

- The app can now install itself for the current user, without administrator rights. Install for this user copies the verified app to %LOCALAPPDATA%\Programs\TeamsHaLink, moves the shortcut and autostart there and offers to delete the download. Remove app data now also removes the installed copy, and a Start with Windows entry that points to a missing file can be repaired.

### 👍 Improved

- The app now warns when another PC uses the same device id. Each installation puts a random id in its info topic and notices when a different one shows up there after its own; a leftover from a reinstall on the same PC does not count. Remove app data now also clears the info topic and the discovery configs on the broker, so Home Assistant drops the device.
- After installing, and on Remove app data, the app offers to remove older copies of itself from the install folder. Only teams-ha-link*.exe files whose version information says Teams HA Link and that are not running are listed; other files are never touched.
- The automatic layout check now draws the real Settings form and About tab instead of a copy. Every card, the optional connection rows and the longest save message are checked at the smallest window size, so a layout change that pushes text off the window is caught before a release.
- Without TLS the app now shows one warning instead of up to three, with the most serious reason first. A broker name that resolves to private addresses only, such as a local name for your home server, no longer counts as being on the internet.

### 🐛 Fixed

- After a network change the app reconnects right away, even while it was waiting minutes after repeated drops. Temporary files left behind by an interrupted save are now cleaned up at start. A 25-hour day at the end of daylight saving time is no longer trimmed to 24 hours when the statistics are loaded.
- The Teams microphone state no longer flickers when Teams answers slowly, and no longer starts a new call with the value from the previous one. A slow answer keeps the last known state for up to 30 seconds. An answer that arrives after a call ended is thrown away.

### 🔒 Security

- Release downloads now come with signed build provenance, so you can check that an exe was built by this repository's release workflow. Check a download with gh attestation verify <file> -R mhoogenbosch/teams-ha-link. The exe no longer contains a build time stamp or the build machine's folder names, which brings a rebuild from the same source closer to the same file; another runner image or MSVC or Windows SDK version can still change it.
- Another program that holds the single-instance lock can now in most cases no longer stop the app from starting. A second launch now gives way only when the running app answers; otherwise the app starts and logs a warning. For compatibility with v0.1.0 one case still counts as a running app, and that case will be removed in a later version.
- With Allow self-signed certificate on, the app now remembers the broker certificate and refuses a different one until you trust it. Settings shows the SHA-256 fingerprint so you can check it once; a certificate that passes the normal CA check is remembered as well, so a self-signed one that shows up later is refused. A changed certificate is reported on the Status tab with a button in Settings to trust it.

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

