<p align="center"><img src="../assets/logo/logo.png" alt="Teams HA Link" width="360"></p>

# Teams HA Link — manual

Teams HA Link is a small app for the Windows system tray (the icons next to the clock).
It shows what you are doing in Microsoft Teams inside Home Assistant: whether you are in a
meeting, whether your microphone is muted, whether your camera is on, and more. You can use
that for automations, such as a red lamp at your office door during meetings, or pausing
the music when a call starts.

This manual takes you through it step by step. You do not need to be a developer.

## Contents

1. [What you need](#1-what-you-need)
2. [No administrator rights needed](#2-no-administrator-rights-needed)
3. [Installing](#3-installing) (also [Updating](#updating): automatic, your choice, going back)
4. [Preparing Home Assistant](#4-preparing-home-assistant) (also [The Teams HA Link integration](#the-teams-ha-link-integration-recommended))
5. [First connection](#5-first-connection)
6. [Only at home: the home network](#6-only-at-home-the-home-network)
7. [What appears in Home Assistant](#7-what-appears-in-home-assistant)
8. [Meeting statistics](#8-meeting-statistics)
9. [Example automations](#9-example-automations)
10. [The window and the tray icon](#10-the-window-and-the-tray-icon)
11. [Troubleshooting](#11-troubleshooting)
12. [Removing the app](#12-removing-the-app)
13. [Privacy](#13-privacy)

## 1. What you need

- Windows 10 (22H2) or Windows 11, on a normal PC (x64) or an ARM PC (for example a
  Surface with a Snapdragon chip).
- The new Microsoft Teams (the one that came after "classic Teams").
- Home Assistant with an MQTT broker, for example the **Mosquitto broker** app (add-on)
  and the **MQTT** integration.
- The PC and the broker must be able to reach each other, for example on the same home
  network, or through a VPN.

## 2. No administrator rights needed

Teams HA Link works completely as a **normal user**. It never asks for administrator
rights and never shows a Windows "Do you want to allow this app to make changes" (UAC)
prompt. That makes it suitable for a company laptop where you are not an administrator.

What that means in practice:

- Everything the app stores is in your own user folder,
  `%LOCALAPPDATA%\TeamsHaLink\`, and in your own part of the registry (`HKCU`).
- It does not install a service, a scheduled task, a driver or a firewall rule, and it
  does not open a port that others can connect to. It only makes outgoing connections:
  to your MQTT broker, and once a day to GitHub to look for an update (see
  [Updating](#updating); you can turn that off). That request carries no data about you
  or your PC, and the app sends no telemetry.
- Every function uses Windows features that any user may use:

| Function | How it works without admin rights |
|---|---|
| Reading the Teams state | Reads Teams' log files in your own user folder, read-only |
| Microphone/camera in use | Asks Windows which apps record audio (the normal audio interface) and which apps use a camera (the Media Foundation camera activity report). Only when that does not work, it reads your own privacy settings in `HKCU` |
| Muting the Windows microphone | The normal Windows volume control for your own audio device, just like the volume slider |
| Teams mute and camera button | Windows UI Automation (the accessibility interface screen readers use) on your own Teams window |
| Notifications | Normal Windows notifications, through a shortcut in your own Start menu |
| Start with Windows | A value in your own `HKCU\...\Run` key, the same as the "Startup apps" setting |
| Home network detection | Reads the router address from the network table, which any user may read |
| Password storage | Windows DPAPI for your own account |

If Windows refuses something anyway (for example because your company blocks it), the app
keeps working with what is left and shows this under **Limited functions** on the **Sensors**
page. It never asks for more rights.

## 3. Installing

There is no installer. The app is a single file.

1. Download the right file from the Releases page:
   - `teams-ha-link-x64.exe` for most PCs (Intel or AMD);
   - `teams-ha-link-arm64.exe` for ARM PCs (Snapdragon).

   Not sure? Open **Settings → System → About**. Under "System type" it says "x64" or
   "ARM-based".
2. Optional but recommended: check the download. Next to each exe there is a `.sha256`
   file. In PowerShell: `Get-FileHash .\teams-ha-link-x64.exe -Algorithm SHA256` and
   compare the result with the content of the `.sha256` file.
3. Double-click the exe. Releases are code-signed: Windows names the publisher "Open Source
   Developer Bernardus M. Hoogenbosch". To check, right-click the exe → **Properties →
   Digital Signatures**, or run `Get-AuthenticodeSignature .\teams-ha-link-x64.exe` (Status
   `Valid`); see [Code signing](CODESIGNING.md). A new certificate has no reputation with
   SmartScreen yet, so Windows may still show a blue "Windows protected your PC" window for a
   while: click **More info → Run anyway**. Older releases (up to v0.1.3) are not signed.
4. The **Overview** page offers **Install for this user**. Click it: the app copies itself to
   `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.exe`, points the Start-menu
   shortcut (and **Start with Windows**, if it was on) there, and restarts from that
   folder. No administrator rights are needed. While it works, a progress bar shows the
   current step; copying can take a little while, because Windows checks the new exe. If
   something goes wrong, the reason is shown and the button comes back. The installed copy
   then offers to delete
   the downloaded file. A folder full of other downloads is not a safe place to start
   programs from, so it is best not to keep using the download. You can also install
   later with the button on the About page, or choose **Don't ask again**.

How the copy is made safely: the app only copies its own running file, writes it to a new
temporary file in the install folder, reads it back and compares size and SHA-256 before it
replaces the installed exe. It refuses if the install folder is a link to somewhere else.
After the switch nothing is started from the download folder, and the downloaded file is
only deleted when you ask and when it is byte-for-byte the same as the installed app.
If an installed copy already exists and its version is newer than the one you start the
install from, or its version cannot be read, the app asks before it replaces it.

Did you place an older version in the install folder by hand, for example as
`teams-ha-link-x64.exe`? After installing, the app lists such older copies and offers to
remove them. It only lists `teams-ha-link*.exe` files whose version information says
"Teams HA Link" and that are not running; it never touches other files.

On every start the app also checks **Start with Windows**: if it points to a file that no
longer exists, or the installed copy runs while the entry starts another copy, the Overview
page offers to repair it. A downloaded copy never takes autostart or the shortcut over from
the installed copy.

On the first start, the app places a shortcut called "Teams HA Link" in your Start menu.
Windows needs that for notifications. The app icon appears in the system tray. If you do
not see it, click the small arrow next to the clock.

### Updating

The installed app keeps itself up to date. You do not have to do anything: a new version
arrives by itself, at a moment it does not get in your way.

**When the app checks.** A few minutes after it starts, and then once a day, the app asks
GitHub whether there is a new release. Only the installed copy (in
`%LOCALAPPDATA%\Programs\TeamsHaLink\`) does this; a copy you start from your Downloads
folder never updates itself.

**When it installs.** The app first downloads the new exe and checks it (see below). Then it
waits for a quiet moment: you are not in a Teams meeting or call, and no app is using your
camera or microphone, for at least two minutes in a row. Only what the app knows for sure
counts: if it cannot tell whether you are in a meeting, or whether the camera or microphone
is in use, it treats that as busy and keeps waiting. Then the app replaces itself and
restarts. While it waits, the About page says "Version … is ready and installs at a quiet
moment."

If there has been no quiet moment 24 hours after the app downloaded and checked the new
version (for example because Windows never reports the camera), it installs at the next
moment when you are not in a known Teams meeting or call. The 24 hours also count across a
restart of the app. It never installs in the middle of a meeting or call that it knows of.

**What you see afterwards.** The new version starts in the tray, without opening the
window, and shows one notification once it has started: "Teams HA Link was updated to
version …". Your settings, statistics and connection stay as they were. In Home Assistant the
entities are unavailable for a few seconds while the app restarts.

**Your choice: the Updates setting.** Under **General**, **Updates**
has three choices:

| Choice | What happens |
|---|---|
| **Install automatically** (default) | Checks once a day and installs at a quiet moment, as described above |
| **Ask before installing** | Checks once a day. When a checked update is ready, a notification asks **Install** or **Later**. Nothing happens until you click **Install**. **Later** skips this version until the app restarts; after closing the notification, **Check for updates** shows the question again |
| **Do not check** | The app never contacts GitHub by itself |

With every choice, **Check for updates** on the About page looks right away. With **Install
automatically** a found update then still waits for a quiet moment; with the other two
choices you get the question. Home Assistant cannot change this setting.

**From Home Assistant.** With the [companion integration](https://github.com/mhoogenbosch/teams-ha-link-ha) (v0.4.0 or later),
the app's update entity in Home Assistant gets an **Install** button. It does the same as
**Check for updates**, with two differences. It never installs by itself: with **Install
automatically** a found update still waits for a quiet moment (never during a meeting or
call), and with **Ask before installing** the question appears on the PC, and only your
**Install** installs. With **Do not check** Home Assistant's request is refused, and while the
app is checking, downloading or installing, or still answering an earlier request, it is
refused at once as busy. And a version
that failed a check or did not start is not tried again (**Check for updates** on the PC
does try it). Home Assistant sends no download address, file or version: the app always asks
GitHub itself and checks the download exactly as described below. Only the installed copy
offers this. See [Update requests from Home Assistant](#update-requests-from-home-assistant).

**Only signed releases.** Only a release that GitHub marks as immutable (its files can no
longer be changed after publishing) is considered. Before anything is installed, the app
checks the download in this order, and stops at the first check that fails:

1. the SHA-256 checksum from the release's `.sha256` file;
2. the Windows signature check (the same check Windows itself uses);
3. the signer: it must be the maker's own code-signing certificate, whose fingerprint is
   built into the app (see [Code signing](CODESIGNING.md)); another valid certificate is
   not enough;
4. the timestamp of the signature;
5. the architecture (x64 or ARM64, the same as the running app) and the build settings;
6. the version inside the exe, which must match the release, and the product name, which
   must be Teams HA Link.

The download is at most 64 MB, is kept in `%LOCALAPPDATA%\TeamsHaLink\update\` under a
random name, and is locked while it is checked and installed.

**A refused update.** If a check fails, or the download or the install goes wrong, the app
deletes the download, keeps running the version you have, and writes the reason in the log
(About → **Open log folder**). The About page shows "The update did not work out". A download
or install that went wrong (a dropped connection, a virus scanner holding the file) is tried
again later, after about 15 minutes and then twice as long each time, at most three times
per version; a download that fails a check is not tried again. Either way the app does not try that version again by itself until it restarts;
**Check for updates** tries again right away. Nothing is ever installed half-way: the old
exe is only replaced once the new one has been written and read back completely.

**Install now.** As soon as an update is downloaded and checked, the About page shows
**Install now** next to "Version … is ready", and the tray menu gets **Install update …
now**. Clicking it installs right away, also during a meeting: it is your choice. The
install itself is the same as the automatic one, with the same checks and the same way
back if the new version does not start. With **Ask before installing** (or after **Check
for updates** with **Do not check**) the button works like **Install** in the question.

**When the new version does not start.** After installing, the old version quits and a
small watcher (the previous exe, without a window) starts the new one. The new version
reports back once it has run for 5 seconds, its window has been set up and its background
part (which talks to Home Assistant) is running; it does not need to draw anything, so this
also works while the PC is locked. If it does not report within 30 seconds, or stops before
that, the watcher stops it, puts the previous exe back and starts it in the tray. A
notification then says that the update did not start; the app does not install that
version again by itself (**Check for updates** still tries it). If instead the old version
does not quit within 2 minutes (for example because a menu or dialog of it is open), the
update is undone without a notification and tried again at a later check. The old version
then simply keeps running, however long the menu or dialog stays open. Starting the app
while it waits for that menu or dialog does nothing at first; its window opens as soon as
you close the menu or dialog. If you choose **Quit** in that menu within the 2 minutes, the
update goes ahead and the new version starts in the tray; after that, **Quit** quits. When
the old version does not quit 3 times for the same update, a notification says so, and the
app does not install that version again by itself (**Check for updates** still tries it).
Versions up to 0.2.1 cannot
report back: an update to one of those only checks that it keeps running for 3 seconds. If
the watcher itself is stopped in those first minutes (signing out, shutting down, or ending
it in Task Manager), nothing is rolled back automatically: if the new version does not
work, start `teams-ha-link.previous.exe` as described under "Going back to the previous
version".

**When the PC goes off during an update.** For a moment during the install, the installed
exe is renamed aside before the new one takes its place. If the PC goes off just then, the
Start-menu shortcut and Autostart point at a missing file, so the app does not start by
itself. Start `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.previous.exe` once (or
the downloaded exe): at its start it sees that an update was interrupted and puts the
previous version back as the installed copy. An exe you deleted yourself is not brought
back.

**Checking while an update waits.** With **Install automatically**, **Check for updates**
while a downloaded update waits for a quiet moment says "Checked just now: version … is
ready and still waits for a quiet moment".

**Going back to the previous version.** At every update the app keeps the version it
replaces as `teams-ha-link.previous.exe` in the install folder (until the next update
replaces it). To go back:

1. Set **Updates** to **Do not check**, otherwise the app installs the new version again.
2. Quit the app (tray icon → **Quit**).
3. Start `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.previous.exe` and click
   **Install for this user** on the About page. The app asks before it replaces the newer
   version; choose **Replace**.

**Updating by hand.** This always works, and it is the route for versions up to 0.2.1,
which do not update themselves yet, or when **Updates** is off:

1. Quit the running app: right-click the tray icon and choose **Quit**. Closing the window
   is not enough, because the app keeps running in the tray, and a new version started
   next to it only brings the old window to the front. If you come from v0.1.0, quit it
   from the tray first: v0.1.2 no longer recognises a running v0.1.0 and would start next
   to it.
2. Download the new exe (see step 1 above) and start it.
3. On the **Overview** page, click **Install for this user**. The new version replaces the
   installed copy, keeps your settings and statistics, and offers to delete the download.
   If you chose **Don't ask again** earlier, the Overview page no longer shows this; the
   **Install for this user** button is then on the About page.

If the installed copy is newer than the one you start, the app asks before it replaces it.

## 4. Preparing Home Assistant

If you already use MQTT in Home Assistant, you can skip this.

1. In Home Assistant go to **Settings → Apps** (or **Add-ons**), install **Mosquitto
   broker** and start it.
2. Go to **Settings → Devices & services**. Home Assistant usually finds MQTT by itself;
   click **Configure** on it. Otherwise add the **MQTT** integration.
3. Make a separate user for the app: **Settings → People → Users → Add user**, for example
   `teamshalink`, with a strong password. (Mosquitto accepts Home Assistant users.)

### The Teams HA Link integration (recommended)

The app sends its state to your MQTT broker. In Home Assistant, the
[Teams HA Link integration](https://github.com/mhoogenbosch/teams-ha-link-ha) (`teams_ha_link`) is the recommended way to receive it:

- It finds every PC running the app by itself (**Settings → Devices & services →
  Discovered**).
- With app 0.2.0 or newer and integration 0.2.0 or newer it owns the PC's entities: **one
  device per PC** under Teams HA Link. Moving a PC over happens only after you click the
  repair "Move the entities of *PC* to this integration" in Home Assistant and click
  **Allow** on the PC (see [Settings from Home Assistant](#settings-from-home-assistant)).
  Every entity keeps its entity_id, its history and its long-term statistics.
- It adds an update check, repairs, automation triggers and conditions ("meeting
  started", "camera switched on" and so on), a person sensor "in a meeting on any
  device", and toasts with a camera picture and buttons
  ([A notification with a picture and buttons](#a-notification-with-a-picture-and-buttons)).

Install it from the Marketplace as a custom repository; the steps are in
[its README](https://github.com/mhoogenbosch/teams-ha-link-ha#installation). MQTT stays the connection between
the app and the broker either way.

**Without the integration** the app works on its own through MQTT Discovery: with
**Create the entities with MQTT discovery** on (the default), the entities appear under the
MQTT integration, as described in chapters 5 and 7. If you install the integration later,
it offers to take them over without losing anything.

## 5. First connection

1. Click the tray icon to open the window, and go to **Connection** in the menu. On the
   first start the **Overview** page has a button **Go to Connection**.
2. Fill in:
   - **Address**: the address of your Home Assistant or broker, for example
     `homeassistant.local` or `192.168.1.10`. Just the name or address: no `mqtt://`
     and no port.
   - **Port**: `1883` for a normal connection, `8883` for TLS.
   - **Connection type**: TCP, TLS, WebSocket (WS) or secure WebSocket (WSS). Choose **TLS** (or
     WSS) whenever your broker supports it. Plain TCP or WS is only acceptable on a home
     network you trust; the app then shows a warning, because your login travels
     unencrypted (see "About security" below).
   - **Username** and **Password**: the user from step 4.
   - **MQTT version** (under **Advanced**): `5` by default. Only choose `3.1.1` if your broker is too old for
     MQTT 5.
3. Connection fields (host, port, username, password and so on) take effect when you press
   **Enter**, leave the field, or click **Save** in the bar that appears at the bottom; going
   to another page applies them too. The other settings
   are saved automatically; the bar then says "Saved." for a moment, without a button.
   Fields with a problem turn red with an explanation; once you fix one, the app saves it as
   above. While one blocks saving, the bar also shows on the other pages, with a button
   **Go to Connection**. If saving itself fails, the bar says "Could not save:" with the
   error from Windows, and has a button **Try again**. **Quit** and
   signing out of Windows also save a pending edit, as long as all fields are valid.
4. Under the menu, the connection state turns to "Connected". In Home Assistant, a new
   device "Teams HA Link (YOUR-PC-NAME)" appears under the MQTT integration. With the
   [Teams HA Link integration](#the-teams-ha-link-integration-recommended) installed, the
   PC also shows up under **Discovered**; add it there.

About security:

- **Use TLS if you can.** Without TLS, your MQTT username and password travel over the
  network readable for anyone on the same network. The best choice is TLS (or WSS) with
  a real certificate, for example from Let's Encrypt or your own certificate authority.
  Second best is a self-signed certificate (see below). Plain TCP is only reasonable on
  a home network you trust.
- The app warns you when you connect without TLS while a username or password is set,
  and when you connect without TLS and have no home network set (chapter 6), because it
  would then also send unencrypted data on office, hotel or train wifi.
- Your password is stored encrypted with Windows DPAPI, for your Windows account only. It
  never appears in logs or in the diagnostics.
- With **TLS** or **WSS**, the broker's certificate is checked against the certificates
  Windows trusts. Does your broker use its own certificate authority? Choose its CA file
  under **Advanced → CA certificate**. Without TLS that field is hidden and does not count;
  the app keeps what was there and checks it again with TLS or WSS.
- **Allow self-signed certificate** (under **Advanced**) encrypts the connection without a certificate
  authority. The app trusts the first certificate the broker presents and shows its
  SHA-256 fingerprint under the switch; compare it once with
  `openssl x509 -noout -fingerprint -sha256 -in <broker certificate>`. If the broker later
  presents a different certificate, the app does not connect and shows the new fingerprint on the **Overview** page and at
  the top of the **Connection** page. Replaced the certificate yourself? Check it and click
  **Trust the new certificate** there. That button is only there while TLS and **Allow
  self-signed certificate** are on; otherwise the block says so.
  If the saved fingerprint itself is damaged (the settings file was changed or damaged), the
  app does not trust any self-signed certificate either and says so in the same place:
  compare the fingerprint it shows and trust it in the same way. If the broker's certificate
  passes the normal check, the app connects anyway, and you can remove the damaged one with
  **Clear fingerprint** under **Advanced**. After that the next certificate the broker
  presents is trusted without a question, as on first use. The button is not there while a
  setting is invalid.
  Changing the host, port or transport, or turning the option off, forgets the trusted
  certificate.
- If you connect without encryption to an address outside your own network, the app warns
  you too. Use TLS in that case.

Under **Connection → Advanced**: **Discovery prefix** stays `homeassistant` unless you changed it in Home Assistant.
**Device id** is the name used in topics and entity IDs. It is your PC name by default.
**Create the entities with MQTT discovery** is on by default. Leave it to the
[Teams HA Link integration](#the-teams-ha-link-integration-recommended) to turn it off: its
repair asks the app, and you allow it on the PC (see
[Settings from Home Assistant](#settings-from-home-assistant)). Turning it off yourself
while Home Assistant runs makes MQTT drop the device before the integration can read its
area, name and labels.
The **Sensors** page shows per sensor the value Home Assistant gets now; three have a
switch, and off means "not sent".
**Send the name of the sound device to Home Assistant** (the switch at **Name of the sound
device**) is off by default: the sensor
**Audio output** then sends only the kind (headset, speakers or other). Turn it on to also
show the name of your communications playback device, as Windows shows it under Sound.
**Send the idle minutes to Home Assistant** (the switch at **Idle minutes**) is on by default: the sensor **Idle minutes**
counts the minutes since your last keyboard, mouse, touch or pen input. It is one number
and goes only to your own broker, but its history in Home Assistant's recorder does show
when you are active at the PC (an activity profile); turn it off if you do not want that.
Turn it off and the app reads nothing any more and the entity goes away (with MQTT
discovery the app removes it; with the Teams HA Link integration it becomes unavailable
and you can then delete it).
**Detect screen sharing in Teams** (the switch at **Screen sharing**) is on by default: the sensor **Screen sharing** shows
when you share your screen in a Teams call, and notifications from Home Assistant are held
back meanwhile, so a doorbell picture does not appear on a shared screen. The app only reads
whether Teams shows its **Stop sharing** button, never what is on the screen. This is a best
effort, not a guarantee: a share that just began can take a few seconds (up to about 15) to
be noticed, sharing from other apps is not seen, and when the app cannot tell, the
notification is shown. Once sharing was seen in a call, the app keeps holding notifications
back until Teams clearly shows that sharing stopped (for at least 5 seconds) or the call
has ended (also for at least 5 seconds); a moment in which the Teams window cannot be read
does not count as stopped. During a
call a new notification can be up to 3 seconds late: the app first takes a fresh look at the
Teams window.
On the **Notifications** page, **Notifications** under *While you share your screen*
chooses what happens to those notifications:
**Show afterwards (if still current)** (the default) shows them once sharing ends, but only
within their own time (the `timeout` of a notification with buttons, 60 seconds for an
ordinary one). At most 10 wait; once sharing ends they are shown in order, with
at most 5 notifications with buttons open at the same time (the rest follow as those are
answered). **Drop** throws them away. A notification with buttons
that is not shown answers `suppressed`, so the automation that sent it goes on. Notifications
of the app that are on screen when you start sharing are taken away. Turn the detection
off and nothing is held back, and the sensor goes away like Idle minutes.
A camera popup (a window with a large picture, see
[A camera popup with a large picture](#a-camera-popup-with-a-large-picture)) is never held
back: while you share it is not shown at all. **Show camera popups** (Notifications page, *During a call*) (on by
default) keeps it away during every call when you turn it off.

## 6. Only at home: the home network

With a laptop, you probably only want to send data when you are at home. On the **Connection**
page, under **Only connect at home**, you can add the MAC address of your router:

1. Connect to your home network.
2. Click **Use current network**. The router's MAC address is added to the list.

From now on the app only connects when one of these routers is your current router (the
"default gateway"). At the office or on another network it pauses, and Home Assistant
shows the entities as unavailable. VPNs and docking stations do not get in the way: it is
enough that one of the routers matches. An empty list means: always connect.

Meeting statistics keep counting while the app is paused (see chapter 8).

**Important:** the home network setting is a convenience, not a security feature. A MAC
address is easy to fake, so a network that pretends to be your home network could still
get your data. It protects nothing on its own: use TLS for that.

## 7. What appears in Home Assistant

All entities belong to the device "Teams HA Link (PC name)": under the MQTT integration,
or, once the [Teams HA Link integration](#the-teams-ha-link-integration-recommended) has
taken them over, under that integration. The entity IDs are the same either way and start
with `teamshalink_<device id>_`. With a PC called `LAPTOP-1234`, for example:
`binary_sensor.teamshalink_laptop_1234_in_meeting`.

| Entity | Type | What it means |
|---|---|---|
| Teams running | binary sensor | Teams is open |
| Presence | sensor | Your Teams status: `available`, `busy`, `do_not_disturb`, `away`, `be_right_back`, `in_a_meeting`, `in_a_call`, `presenting`, `offline` (or unknown) |
| In meeting | binary sensor | You are in a Teams meeting or call |
| Teams microphone muted | binary sensor | Muted inside the Teams meeting; unknown outside a meeting |
| Video on | binary sensor | Your camera is on in the meeting: Teams itself uses the camera, or the camera button in the Teams window says it is on. Unknown when the app cannot tell (see below) |
| Microphone in use | binary sensor | Any app records from a microphone |
| Camera in use | binary sensor | Any app uses a camera |
| Session locked | binary sensor | Your Windows screen is locked |
| Audio output | sensor | Where the sound of calls goes: `headset` (also headphones), `speakers` (also a monitor or TV over HDMI or DisplayPort; a headphone jack on such a monitor cannot be told apart and counts as `speakers` too), `other` (for example a line out or S/PDIF) or `unknown`. Taken from the kind of your **default communications device** for playback in Windows (Sound settings). If you pick another speaker in Teams under Settings → Devices, the sensor can differ from what Teams plays on. The attribute `device_name` holds its name, for example "Headset (Jabra Evolve2 65)", only when you turn that on (see above); otherwise it is `null` |
| Idle minutes | sensor (min) | Whole minutes since your last keyboard, mouse, touch or pen input (rounded down), from Windows (`GetLastInputInfo`). Goes up at most once a minute and back to 0 as soon as you do something. Counted per Windows session: it keeps counting while the screen is locked or over Remote Desktop, and also while the PC sleeps or hibernates (after waking it shows, for example, 480 until your first input), and input from a tool (a mouse jiggler, remote-control software) counts as yours. After about 49.7 days without input it starts again (the Windows counter wraps). `unknown` when Windows does not say. Can be turned off (see above) |
| Displays | sensor | How many displays show a picture now, the built-in one included; the same picture on two displays counts as two. A display that is connected but not used (Windows set to *PC screen only*) does not count, and one that dropped its connection in sleep does not count until it wakes up. While the PC is locked, the last number stays when Windows does not let the app look, until the displays change (you undock it, for example): then it is `unknown` until the app can look again. Not locked, it is `unknown` at once; over Remote Desktop it can be. A change shows after about 5 seconds |
| External display | binary sensor | At least one of those displays is an external one on a cable: HDMI, DisplayPort, USB-C, a dock or a USB display adapter. Its key is `docked`. A wireless display (Miracast) or a virtual one does not count here. On a desktop PC every monitor is external |
| On AC power | binary sensor | The PC runs on mains power; `off` means on battery. A PC without a battery is always on mains power. A change shows after about 5 seconds. `unknown` when Windows does not say |
| Screen sharing | binary sensor | You share your screen (or a window or PowerPoint) in a Teams call: Teams shows its **Stop sharing** button. `off` outside a call. Once `on`, it stays `on` until Teams shows for at least 5 seconds that sharing stopped, or the call has ended for at least 5 seconds. `unknown` during a call when the app cannot read the Teams window (for example Teams in another language than English or Dutch). Sharing from other apps (Zoom, a browser, OBS), Teams in a browser and projecting with Win+P are not seen. It may take up to about 15 seconds before a share that just started shows here. Can be turned off (see above) |
| System microphone muted | switch | The Windows mute of your communications microphone. You can switch it from Home Assistant |
| Toast | notify | Shows a Windows notification on the PC |
| Meeting minutes today / yesterday / this week / last week / total | sensor (min) | Time in meetings |
| Meetings today / this week / last week / total | sensor | Number of meetings |
| Current meeting minutes | sensor (min) | Minutes in the meeting you are in now; 0 outside a meeting |
| Minutes since last meeting | sensor (min) | Minutes since your last meeting ended; 0 during a meeting, unknown until the first meeting |
| Teams log health | sensor (diagnostic) | Whether the app can read the Teams log: `ok`, `stale`, `unknown_format` or `not_found` (see below) |
| Teams log last valid line | sensor (diagnostic, timestamp) | When the app last read a Teams log line it recognised (only the time, never the line) |

When the app stops, the PC sleeps or the connection drops, all entities become
**unavailable**. That is on purpose: Home Assistant should not show an old "in meeting".

Good to know: the app also keeps a small retained message on the topic
`teamshalink/<device id>/info`, with the app version, architecture and the list of
functions, plus a random installation id. It contains no personal data. It is meant for
tools that want to find the app. The app also reads it back: when another PC publishes
there with the same device id, the **Overview** page warns you to give one of them a different
**Device id**. A message left by an earlier installation on this PC (after a reinstall) does
not count: the app only compares after its own message has come back.

### For the companion integration

The [companion integration](https://github.com/mhoogenbosch/teams-ha-link-ha) uses a few
extra topics under `teamshalink/<device id>/`. Plain MQTT discovery does not need them. The
app lists what it supports in `features` of its `info` message (here: `stats_hourly`, `toast_rich`,
`managed_settings`, `ha_discovery_setting`, `meeting`, `popup_image`, `popup_actions`,
`popup_refresh`, `popup_keep_open`, and `update_install` from the installed copy only). The camera popup, the sensors Audio output, Idle minutes and
Screen sharing, and update requests from Home Assistant came in app 0.3.2; the companion
integration supports them from v0.4.0. The buttons, the page and the refreshing picture of a
camera popup, and the sensors Displays, External display and On AC power came in app 0.5.0; the
companion integration supports them from v0.6.0. A button that leaves the popup open came in
app 0.7.1, with companion integration v0.7.0. With plain MQTT discovery the sensors need no
companion at all.

| Topic | Direction | What it holds |
|---|---|---|
| `stats/hourly` | app → Home Assistant, retained | Meeting minutes and meetings per UTC hour of the last 14 days (see [Meeting statistics](#8-meeting-statistics)) |
| `stats/request` | Home Assistant → app | `{"since": "2030-01-07T09:00:00Z"}`: send the hours from this whole UTC hour on again |
| `toast/rich` | Home Assistant → app | A notification with a picture and up to three buttons (see [A notification with a picture and buttons](#a-notification-with-a-picture-and-buttons)) |
| `toast/result` | app → Home Assistant | The outcome: which button, or why it ended |
| `popup/show` | Home Assistant → app | A camera popup: a window with a large picture (see [A camera popup with a large picture](#a-camera-popup-with-a-large-picture)) |
| `popup/update` | Home Assistant → app | A newer picture for the open popup (see [A picture that refreshes](#a-picture-that-refreshes)) |
| `popup/feedback` | Home Assistant → app | What came of a button that leaves the popup open (see [A button that leaves the popup open](#a-button-that-leaves-the-popup-open)) |
| `popup/result` | app → Home Assistant | Why the popup ended, or why it was not shown |
| `settings/state` | app → Home Assistant, retained | The settings Home Assistant may change (see [Settings from Home Assistant](#settings-from-home-assistant)) |
| `settings/set` | Home Assistant → app | A change of those settings |
| `settings/result` | app → Home Assistant | Whether the change was applied, and if not, why |
| `update/install` | Home Assistant → app | Look for an update now (see [Update requests from Home Assistant](#update-requests-from-home-assistant)) |
| `update/result` | app → Home Assistant | What came of that request |
| `meeting` | app → Home Assistant, retained | In a meeting: `{"since": "2030-01-07T09:02:13Z", "camera": true, "muted": false}` (`since`: the wall-clock start in UTC, a few seconds after the real start because the app first confirms the meeting; fixed for the whole meeting, so the time since then includes any sleep of the PC; `camera` and `muted` are `null` while Teams does not show them). Empty outside a meeting and after a normal quit. After a crash or power loss the last message stays, so it only counts while `availability` is `online`. No title, no participants |

The app checks every incoming message strictly: a fixed layout, a size limit and a rate
limit, and stored (retained) requests are ignored. Anything else is ignored and noted in the
log. These topics stay inside `teamshalink/<device id>/`, so a broker that only allows the
app `teamshalink/<device id>/#` (and `homeassistant/#` for discovery) needs no change.

### Settings from Home Assistant

The companion integration may change one setting, and only that one: **Create the entities
with MQTT discovery**. The home networks, broker, username, password and TLS settings can
never be read or changed over MQTT; the MAC addresses of your home networks never go to the
broker. Turn **Home Assistant may turn MQTT discovery on or off (asks you first)** off under
**Connection → Advanced** to refuse every change; it is on by default.

**Every change asks you first.** A notification on the PC says what Home Assistant wants to
change, with **Allow**, **Decline** and **Don't ask again**. Only after **Allow** does the
app change the setting, and another notification confirms it. **Decline**, closing the
notification with the X or no answer while it is on screen (about 25 seconds) leaves
everything as it was. A click on the notification itself, not on a button, also leaves
everything as it was. **Don't ask again** also turns off **Home Assistant may turn MQTT
discovery on or off** under **Connection → Advanced**. One question at a time. So a stream of questions
cannot wear you down: after **Decline**, the X or no answer, the app declines every change
for 10 minutes without asking, and after 3 of them until the app restarts. To allow
questions again sooner, turn **Home Assistant may turn MQTT discovery on or off** off and on
again. A click on the notification itself and quitting the app do not count. Changing the option or MQTT
discovery yourself in the window while a question is open closes that question.

- `settings/state` (retained) holds `{"revision": 4, "remote_allowed": true,
  "ha_discovery": true}`.
- A change on `settings/set` is `{"revision": 4, "changes": {"ha_discovery": false}}`, at
  most 4 KiB. `revision` must be the current one, so a change made in the window in the
  meantime is never overwritten.
- The app answers on `settings/result`: first
  `{"revision": 4, "ok": false, "errors": {"request": "pending"}}` while it asks you, then
  `{"revision": 5, "ok": true, "errors": {}}` after **Allow**, or `"request": "declined"`.
  A refusal names the field and the reason: `revision: stale`, `changes: empty`,
  `changes: invalid` (a key that is not a setting name), `<field>: invalid` (wrong type),
  `<field>: not_allowed` (any setting other than `ha_discovery`), `request: invalid` (an
  unreadable request), `request: busy` (another question is still open; this request gets
  no later answer), `request: declined` (also without a question during the cool-down) or
  `request: remote_disabled`.
- More than 3 changes within 10 seconds (then more than one per 10 seconds) get no answer
  at all: the app reads them and then ignores them. Above 6 at once (then more than one per
  5 seconds) the app drops them straight away, without reading them. Either way the sender
  only sees its own time-out.
- With MQTT discovery off, the app removes its own discovery messages (only those of this
  device id) at every connection; the entities then come from the integration. Everything
  under `teamshalink/<device id>/` stays the same. Turning it back on publishes them again.

### Update requests from Home Assistant

Only the installed copy announces `update_install`: a copy started from elsewhere never
updates itself, and answers a request with `not_available`.

- A request on `update/install` is `{"id": "<request id>"}` (1–64 of `A-Z a-z 0-9 _ -`),
  at most 256 bytes, and nothing else: no address, file or version.
- What the app does depends on **Updates** (see [Updating](#updating)), which Home
  Assistant cannot change. **Install automatically**: it looks right away; a found update
  is downloaded, checked and installed at the next quiet moment. **Ask before
  installing**: it looks right away and shows the Install/Later question, also for a
  version you put off with **Later**. **Do not check**: refused.
- The app answers on `update/result` with
  `{"id": "<request id>", "result": "…", "reason": null, "version": null}`:
  `checking` first when it starts looking (another answer follows), then one of
  `up_to_date`, `waiting` (with `version`: ready, installs at a quiet moment), `asked`
  (with `version`: the question is on the PC), `failed` (the check, download or
  verification failed, or GitHub asked the app to wait before it looks again; the log says
  why), `disabled` (**Do not check**) or `refused` with a `reason`: `busy` (the app is
  checking, downloading or installing right now, or an earlier request has no answer yet;
  answered at once, try again in a few minutes), `rate_limited`,
  `not_available` or `version_refused` (this version failed a check or did not start
  earlier; the app does not try it again until it restarts).
- At most 3 requests at once, then one per 10 minutes; a request beyond that is answered
  `refused` / `rate_limited` (and beyond 5 of those within a few seconds, not at all).
  Stored (retained) requests and anything that does not match exactly are ignored without
  an answer.
- Anyone who may write `teamshalink/<device id>/update/install` on your broker can make the
  app look for an update now and, with **Ask before installing**, show the question. After
  **Later** the app throws the download away, so every new request downloads the update
  again (about 13 MB) and shows the question again: up to about 3 plus 6 per hour.
  Installing still needs a quiet moment or your **Install**, and only a signed release that
  passes every check is installed. See [SECURITY.md](../SECURITY.md).

### Teams log health

The app reads its Teams information from the Teams log on your PC. **Teams log health** shows
whether that still works:

- `ok`: the log is found and looks as expected.
- `stale`: Teams runs, but nothing the app can read was written for an hour. When Teams is
  closed, a quiet log is normal and never counts as stale. The hour starts again when Teams
  starts and after the PC wakes up.
- `unknown_format`: the log no longer looks as expected for at least five minutes: the last
  200 lines all have an unknown layout, or, since Teams started, 30,000 lines went by
  without any line the app understands (presence, call or mute). Once Teams showed one such
  line, an idle Teams (for example overnight, status unchanged) never counts as an unknown
  format. This usually means a Teams update changed the log; look for an app update.
- `not_found`: there is no Teams log folder or no log file in it (new Teams not installed or
  never started), or the log file could not be read three times in a row. A single read
  error (for example while Teams rotates its log) does not change the state.

**Teams log last valid line** only holds the time of that line, rounded down to the minute
and updated at most every five minutes. Teams logs contain company data, so the content of a
line is never sent anywhere.

### Break reminders

**Current meeting minutes** and **Minutes since last meeting** update once a minute and right
away when a meeting starts or ends. A call shorter than 60 seconds does not count as a
meeting: it neither resets nor ends the time since the last meeting. After more than an hour
without meetings, **Minutes since last meeting** moves in steps of five minutes (65, 70, …),
so it does not send a new value every minute all night. The time of the last meeting end is
kept in `stats.json`, so it survives a restart; after a crash during a meeting, or when the
PC went to sleep during it, the last moment it was seen running counts as the end. Example: a
reminder after 90 minutes of meetings in a row is an automation on **Current meeting
minutes** above 90.

## 8. Meeting statistics

The app counts meeting time **itself, on the PC**, also when there is no connection to
Home Assistant (for example at the office, or when the broker is down). As soon as the
connection is back, the right numbers show up again.

- A meeting counts as a meeting from 60 seconds on. Shorter calls only add minutes.
- A meeting that runs past midnight is split over both days.
- A week runs from Monday to Sunday.
- Changing the clock or daylight saving time does not affect the numbers.
- The history of the last 400 days is kept in `%LOCALAPPDATA%\TeamsHaLink\stats.json`.
- **Meeting minutes today** has an attribute `history` with the last 14 days.
- For the [companion integration](#for-the-companion-integration), the app also keeps the
  meeting time and the meetings **per hour** (in UTC) of the last 14 days and publishes them
  on `stats/hourly`, so Home Assistant can put days the PC was away at the right hour. Only
  finished hours are sent: once an hour, after every connect and when the companion asks.
  Minutes are rounded per hour, so the hours add up to about the day's total. A meeting
  counts in the hour in which it reaches 60 seconds. After **Reset statistics** the message
  also holds `reset_at`, the moment of the reset.
- Numbers only go down at the start of a new day or week, or when you click **Reset
  statistics** under **General** (with confirmation).

For graphs and the Home Assistant statistics, use **Meeting minutes total** and **Meetings
total**. They only go up and also catch up correctly after a period offline. You can feed
them into a `utility_meter` helper for a month or year total. "Yesterday" and "last week"
are reports and deliberately have no long-term statistics.

## 9. Example automations

Replace `laptop_1234` with your own device id. You can paste these in Home Assistant under
**Settings → Automations → New automation → ⋮ → Edit in YAML**.

### A red lamp at the door during meetings

```yaml
alias: Office lamp red during Teams meetings
mode: restart
triggers:
  - trigger: state
    entity_id: binary_sensor.teamshalink_laptop_1234_in_meeting
    not_from: [unavailable, unknown]
    not_to: [unavailable, unknown]
actions:
  - choose:
      - conditions:
          - condition: state
            entity_id: binary_sensor.teamshalink_laptop_1234_in_meeting
            state: "on"
        sequence:
          - action: light.turn_on
            target:
              entity_id: light.office_door
            data:
              rgb_color: [255, 0, 0]
              brightness_pct: 80
    default:
      - action: light.turn_off
        target:
          entity_id: light.office_door
```

### Pause the music when a meeting starts

```yaml
alias: Pause music during Teams meetings
triggers:
  - trigger: state
    entity_id: binary_sensor.teamshalink_laptop_1234_in_meeting
    from: "off"
    to: "on"
actions:
  - action: media_player.media_pause
    target:
      entity_id: media_player.office
```

### Lower the office speakers only when the call plays through the PC speakers

With a headset on, the music in the room can stay; with the call on the PC's speakers it
goes down. Set back to a fixed volume afterwards (change the numbers to your liking).

```yaml
alias: Office speakers down while the call plays through the PC speakers
mode: restart
triggers:
  - trigger: state
    entity_id:
      - binary_sensor.teamshalink_laptop_1234_in_meeting
      - sensor.teamshalink_laptop_1234_audio_output
    not_to: [unavailable, unknown]
actions:
  - choose:
      - conditions:
          - condition: state
            entity_id: binary_sensor.teamshalink_laptop_1234_in_meeting
            state: "on"
          - condition: state
            entity_id: sensor.teamshalink_laptop_1234_audio_output
            state: speakers
        sequence:
          - action: media_player.volume_set
            target:
              entity_id: media_player.office
            data:
              volume_level: 0.05
      - conditions:
          - condition: or
            conditions:
              - condition: state
                entity_id: binary_sensor.teamshalink_laptop_1234_in_meeting
                state: "off"
              - condition: state
                entity_id: sensor.teamshalink_laptop_1234_audio_output
                state: headset
        sequence:
          - action: media_player.volume_set
            target:
              entity_id: media_player.office
            data:
              volume_level: 0.3
```

The state `unknown` changes nothing: the speakers stay where they are. There is no
`not_from` on purpose: the change from `unknown` to `speakers` (for example right after the
app starts) must still lower them.

### Desk lamp off when you are away from the PC

After ten minutes without input (keyboard, mouse, touch or pen), and not in a meeting (listening to a
meeting without typing does not count as away), the desk lamp goes off.

```yaml
alias: Desk lamp off after 10 minutes without input
mode: single
triggers:
  - trigger: numeric_state
    entity_id: sensor.teamshalink_laptop_1234_idle_minutes
    above: 9
  - trigger: state
    entity_id: binary_sensor.teamshalink_laptop_1234_in_meeting
    to: "off"
conditions:
  - condition: numeric_state
    entity_id: sensor.teamshalink_laptop_1234_idle_minutes
    above: 9
  - condition: state
    entity_id: binary_sensor.teamshalink_laptop_1234_in_meeting
    state: "off"
actions:
  - action: light.turn_off
    target:
      entity_id: light.desk_lamp
```

The second trigger covers sitting still for ten minutes during a meeting: the lamp goes
off as soon as the meeting ends. There is no `not_from` on purpose: the change from
`unknown` to a number above 9 (right after the app starts) must still turn the lamp off.
An unknown or unavailable value does not match `above: 9`, so then nothing happens.

### A sign while you share your screen

The lamp at the office door turns orange while you share your screen, and back to white
afterwards.

```yaml
alias: Door lamp orange while sharing the screen
mode: restart
triggers:
  - trigger: state
    entity_id: binary_sensor.teamshalink_laptop_1234_screen_sharing
    to:
      - "on"
      - "off"
actions:
  - if:
      - condition: state
        entity_id: binary_sensor.teamshalink_laptop_1234_screen_sharing
        state: "on"
    then:
      - action: light.turn_on
        target:
          entity_id: light.office_door
        data:
          color_name: orange
    else:
      - action: light.turn_on
        target:
          entity_id: light.office_door
        data:
          color_name: white
```

There is no `not_from` on purpose: the change from `unknown` to `on` (the app starts while
you share) must still turn the lamp orange. You do not need such an automation to protect
notifications: the app holds them back by itself.

### Mute your microphone with a button

```yaml
alias: Desk button mutes the PC microphone
triggers:
  - trigger: state
    entity_id: event.desk_button
    not_from: [unavailable, unknown]
actions:
  - action: switch.turn_on
    target:
      entity_id: switch.teamshalink_laptop_1234_system_mic_muted
```

### Send a notification to the PC

```yaml
action: notify.send_message
target:
  entity_id: notify.teamshalink_laptop_1234_toast
data:
  message: "The washing machine is done."
```

Want a title too? Publish JSON to the toast topic:

```yaml
action: mqtt.publish
data:
  topic: teamshalink/laptop_1234/toast/send
  payload: '{"title": "Front door", "message": "Someone is at the door."}'
```

The text is shown as plain text. The app never opens links or files from a notification.
To protect against floods, the app shows at most about one notification every 2 seconds
(short bursts of up to 5 are fine) and handles at most two microphone commands per second.
Commands that the broker keeps as "retained" messages are ignored: a command only counts
when it is sent live.

### A notification with a picture and buttons

The [companion integration](#for-the-companion-integration) (v0.3.0 or later) does this for
you with the action `teams_ha_link.send_toast`, with a camera snapshot and the chosen button
as the answer of the action. Without it, publish JSON to `toast/rich` and listen on
`toast/result`:

```yaml
action: mqtt.publish
data:
  topic: teamshalink/laptop_1234/toast/rich
  payload: >-
    {"id": "door-1", "title": "Front door", "message": "Someone is at the door.",
     "buttons": [{"id": "open", "title": "Open door"}, {"id": "ignore", "title": "Ignore"}],
     "timeout": 30}
```

The answer on `teamshalink/laptop_1234/toast/result` is, for example,
`{"id": "door-1", "button": "open", "reason": "clicked"}`. `reason` is `clicked` (a button,
or the notification itself with `button` null), `dismissed` (closed), `timeout` (no answer
in time; the notification then disappears), `suppressed` (not shown: notifications are off
for the app, too many at once, the picture check took longer than 30 seconds, or Windows
refused it, or you shared your screen: dropped, too many waiting, or no longer current when
sharing ended; see [screen sharing](#5-first-connection)), `duplicate` (a notification with this
`id` is still waiting and will answer itself; ignore this answer) or `invalid` (the request was
refused, for example a picture that is not a PNG or JPEG).

An answer `clicked` also has `elapsed_ms`: how many milliseconds after the request you clicked.
**A click that comes too late no longer counts**: with companion integration v0.7.1 or later and
app 0.7.3 or later, a click that was on its way for more than 10 seconds, for example because the
network dropped out, gives the answer `too_late` without a button. The notification is gone by
then and says nothing; let your automation tell you. How long you waited before you clicked does
not matter, also in the notification centre. Without the integration, compare `elapsed_ms` with
the time since you sent the request, and ignore the click if they differ by more than 10 seconds.
For a door a [camera popup](#buttons-and-pages-in-a-camera-popup) is the better choice: its
buttons can ask for a second click.

- `id`: 1 to 64 letters, digits, `_` or `-`. Only used to match the answer.
- `message` is required; `title` is optional. Both are shown as plain text.
- `image` (optional): a PNG or JPEG as base64, at most 384 KiB (the whole message at most
  512 KiB), at most 4096 × 4096 pixels and at most 4 megapixels. The app never fetches a URL. It reads the picture
  itself, makes it at most 768 pixels wide or high, and shows a fresh copy, so nothing else
  of the original file reaches Windows.
- `buttons` (optional): at most 3, each with an `id` (1 to 32 of `a-z`, `0-9`, `_`) and a
  `title` (at most 40 characters). A click only sends the button id back: nothing runs on
  the PC.
- `timeout` (optional): 5 to 300 seconds, default 30.

Rich notifications share the limit of ordinary ones, and at most 5 can wait for an answer
at the same time. Answers without a shown notification (`suppressed`, `duplicate`,
`invalid`) are limited too: a flood of bad requests gets at most a few answers. A flood of
more than 10 rich notifications at once (then more than one per second) is dropped
straight away, without reading it and without any answer: the sender then only sees its own
time-out. The same goes for ordinary notifications on `toast/send`, each topic counted on its
own. The answer is
not kept on the broker: when the app is not connected at that moment, it is lost and the
sender only sees its own time-out. When the app quits, waiting notifications are removed and
answered with `suppressed`. Unlike a click in a camera popup, a click on a notification button
is not checked for its age: after a network dropout it can arrive late and still count, so for
a door use the [camera popup](#buttons-and-pages-in-a-camera-popup) instead.

Every rich notification stays the long Windows time (about 25 seconds) as a banner, also one
with buttons. The app deliberately does not use the Windows "reminder" style: that one breaks
through Do not disturb, also while you present or share your screen. With Do not disturb on,
the notification goes straight to the notification centre without a banner. Once it is in
the notification centre, a click there may not reach the app, so the answer is then more
often `timeout`.

**Mind your privacy.** A picture appears on the screen as it is, depending on your Windows
settings also on the lock screen. While you share your screen in Teams the app holds
notifications back (**Detect screen sharing in Teams**), but sharing from other apps is not
seen. Send camera
pictures only when nobody else can see them, for example with conditions in the automation
that `in_meeting` and `session_locked` of this PC are `off`.

### A camera popup with a large picture

A Windows notification is only as wide as Windows makes it, so a doorbell picture in it is
small. A camera popup is a window of the app itself with a title and a large picture, in the
bottom-right corner of your main screen, just above the taskbar. It never takes the keyboard
from the window you are typing in. It closes by itself after its time, or when you click it.
Esc does not close it: the popup never gets the keyboard (it would need a keyboard hook, which
the app does not use). It can have [buttons, and open a page](#buttons-and-pages-in-a-camera-popup)
of your Home Assistant. One popup at a time: a new one replaces the one on the screen.

With the [companion integration](#for-the-companion-integration) (v0.4.0 or later) this is
the action `teams_ha_link.show_popup`: it takes the camera snapshot itself.

```yaml
alias: Doorbell picture on the PC
mode: single
triggers:
  - trigger: state
    entity_id: binary_sensor.front_door_doorbell
    from: "off"
    to: "on"
actions:
  - action: teams_ha_link.show_popup
    data:
      device_id: 0123456789abcdef0123456789abcdef  # the PC, picked in the editor
      title: Front door
      camera: camera.front_door
      timeout: 20
      width: 800
```

The trigger needs no `not_from: [unavailable, unknown]`: `from: "off"` already leaves out a
doorbell that comes back from unavailable or unknown, so a reconnect does not show an old
visitor. You do not need conditions for screen sharing, a locked PC or a Focus session:
the app checks that itself (see below).

**Falling back to a toast.** When the popup is not shown (`suppressed`, see below), the
automation can send a plain toast instead. The popup answers `suppressed` at once, so the
toast is not late; a toast follows its own rules while you share (**Notifications** (Notifications page, while sharing))
and has no picture here. `mode: restart` lets a second ring start over: the new popup
replaces the old one. `continue_on_error: true` keeps the automation going when
`show_popup` itself fails (the camera gives no picture, the PC is offline): then
`popup` is not set, and the toast follows too. The error still shows in the automation's
trace and in the log. A mistake in the action's data (for example a `width` outside
240–1600) still stops the automation. With the PC offline the toast fails as well; send a
notification to your phone for that case.

```yaml
alias: Doorbell on the PC, a toast when the popup cannot show
mode: restart
triggers:
  - trigger: state
    entity_id: binary_sensor.front_door_doorbell
    from: "off"
    to: "on"
actions:
  - action: teams_ha_link.show_popup
    data:
      device_id: 0123456789abcdef0123456789abcdef  # pick the PC in the editor
      title: Front door
      camera: camera.front_door
    response_variable: popup
    continue_on_error: true
  - if:
      - condition: template
        value_template: "{{ popup is not defined or popup.reason == 'suppressed' }}"
    then:
      - action: teams_ha_link.send_toast
        data:
          device_id: 0123456789abcdef0123456789abcdef
          title: Front door
          message: Someone is at the front door
```

Instead of `response_variable` you can also react to the event
`teams_ha_link_popup_result` (with `device_id`, `id` and `reason`) in another automation.

Without the integration, publish JSON to `popup/show` and listen on `popup/result`:

```yaml
action: mqtt.publish
data:
  topic: teamshalink/laptop_1234/popup/show
  payload: >-
    {"id": "door-1", "title": "Front door", "image": "<base64 JPEG>",
     "timeout": 20, "width": 800}
```

- `id`: 1 to 64 letters, digits, `_` or `-`. Only used to match the answer.
- `title` (optional): shown as plain text on one line.
- `image` (required): a PNG or JPEG as base64, at most 1 MiB (the whole message at most
  1.5 MiB), at most 4096 pixels per side and at most 8.3 megapixels (4K, 3840 × 2160). The app
  never fetches a URL. It reads the picture itself in memory and keeps it at most 1920 pixels
  on its longest side (a larger picture is scaled down once); it is never written to disk or
  to the log, and it is gone once the popup closes.
- `timeout` (optional): 5 to 120 seconds, default 15.
- `width` (optional): the width of the picture in pixels at 100 % display scaling, 240 to
  1600, default 640. At 150 % scaling 640 becomes 960 screen pixels. The height follows from
  the picture. The popup always stays within 90 % of the width and height of the work area of
  your main screen (a value larger than your screen simply gives the largest popup that fits),
  and a small picture is enlarged at most twice: beyond that it only gets blurrier.

The answer on `teamshalink/laptop_1234/popup/result` is, for example,
`{"id": "door-1", "reason": "timeout"}`, exactly one per request: `clicked` (you clicked it),
`timeout` (it closed by itself), `replaced` (a newer popup took its place; the open popup
stays until the newer picture passed its checks, so a broken newer picture only answers
`invalid` itself), `suppressed` (not
shown, or taken away: see below; also too many requests or Windows could not show it),
`duplicate` (a popup with this `id` is still open and answers itself; ignore this answer) or
`invalid` (refused, for example a `width` outside 240–1600 or a picture that is not a PNG or
JPEG). The time only starts once the popup is on the screen; checking a large picture takes
under a second, at most 10 seconds (then `suppressed`).

**When it is not shown.** The popup is never queued: an old doorbell picture is no use. It
answers `suppressed` straight away, or closes when it is already on the screen, while:

- you share your screen in Teams, as far as the app can see that (**Detect screen sharing
  in Teams**, best effort: see [First connection](#5-first-connection); during a call the app
  first takes a fresh look at the Teams window, which can delay the popup by up to 3
  seconds). Whether **Notifications** (Notifications page, while sharing) says show afterwards or drop does not matter for
  popups. On top of that the popup window asks Windows to keep it out of screen captures
  (`WDA_EXCLUDEFROMCAPTURE`, Windows 10 2004 and later), so in most screen sharing apps,
  also those the app cannot detect, the window is missing from the recording: you see what
  is behind it. On older Windows the app falls back to `WDA_MONITOR`, which shows a black
  area instead;
- the PC is locked, the screen saver runs or another user is signed in;
- Windows wants quiet: a Focus session (Windows 11, which turns Do not disturb on), a
  full-screen app or game (also a PowerPoint slide show or a video in full screen), or
  presentation mode. Do not disturb switched on by hand without a Focus session has no
  public Windows API, so the app cannot see it. A packaged app in a window (Settings, the
  new Teams) or an open Start menu does not count. The app's log says which source asked
  for quiet, and for every popup that is shown it notes what Windows said;
- you are in a call and turned **Show camera popups** (Notifications page, *During a call*) off (on by default).

When the app cannot tell (for example the Teams window cannot be read), the popup is shown.

Popups have the same limits as rich notifications (in buckets of their own): about one every 2 seconds, bursts of up
to 5, and more than 10 at once (then more than one per second) are dropped without reading
and without an answer. The picture travels over your broker, like that of a rich
notification: see [Privacy](#13-privacy).

### Buttons and pages in a camera popup

A camera popup can have up to three buttons below the picture, and a click can open a page of
your Home Assistant in the browser, for example the page with the live camera. This needs a
companion integration v0.6.0 or later (or your own MQTT message).

**First set the address.** On the **Connection** page, under *Home Assistant pages*, type the
**Home Assistant address** as you use it in the browser on this PC, for example
`https://ha.example.com:8123`: only `http://` or `https://`, the name or IP address and the
port, no page behind it. It is empty by default, and then nothing opens (a notification tells
you so when you click). The address stays on this PC: it never goes to the broker, and Home
Assistant cannot see or change it. A message can only name the page, such as `/lovelace/door`.

**In the Home Assistant app instead of the browser?** If you installed Home Assistant as an app
in Microsoft Edge on this PC (in Edge, open Home Assistant and choose to install the site as an
app), you can turn on **Open pages in the Home Assistant app**, below the address. It is off by
default. This needs app 0.6.0 or newer; the companion integration does not need an update for it.

- Every click opens a new window of the app; it does not reuse one that is already open.
- Teams HA Link looks for the app at every click, and only takes one that was installed from
  exactly the address you typed (the same `http` or `https`, name and port). If it does not find
  one, if Windows reports more than one that fits, or if Edge cannot be started, the page opens
  in your browser, and the log says why.
- Is the app installed in more than one Edge profile? Windows may still report only one of them
  (that is what we saw with Edge 159), and then the page opens in that profile. You cannot
  choose the profile in Teams HA Link.
- Only the normal Edge works, not Beta, Dev or Canary, and not another browser.
- Microsoft does not document this way to open a page in an installed app, as far as we know. It
  works with Edge 159 on Windows 11; a later Edge can change it. If that happens, turn the
  setting off.
- The setting is only on this PC: Home Assistant cannot see or change it.

What a click does:

- A click on the picture opens the page of the popup. Without a page it just closes the popup.
- A button sends its `id` to Home Assistant, and opens its own page if it has one.
- A button that asks for confirmation turns orange and says "Click again". Only a second click
  within 5 seconds counts, and a double click is not enough. Otherwise it goes back.
- Clicks in the first 0.7 seconds do not count, so you do not press a button by accident when
  the popup appears where you are clicking. Clicking on and on does not help: every click that
  comes too soon starts that time again.
- The right mouse button closes the popup and opens nothing.

```yaml
alias: Doorbell popup with buttons
mode: parallel  # a second ring gets its own popup and answer
max: 3
triggers:
  - trigger: state
    entity_id: binary_sensor.front_door_doorbell
    from: "off"
    to: "on"
actions:
  - action: teams_ha_link.show_popup
    data:
      device_id: 0123456789abcdef0123456789abcdef  # pick the PC in the editor
      title: Front door
      camera: camera.front_door
      timeout: 20
      width: 1000
      path: /lovelace/door
      buttons:
        - title: Talk
          id: talk
          path: /lovelace/door
        - title: Open the door
          id: open
          confirm: true
    response_variable: popup
  - if:
      - condition: template
        value_template: "{{ popup.reason == 'clicked' and popup.button == 'open' }}"
    then:
      - action: lock.unlock
        target:
          entity_id: lock.front_door
```

With `mode: parallel` every ring waits for the answer of its own popup. The newer popup takes
the place of the older one, which answers `replaced`, so the older run does nothing. Do not use
`mode: restart` here: a second ring would throw away the answer to the popup you are just
clicking.

**When may a button open a lock?** The answer travels over your broker: whoever can read
`popup/show` and write `popup/result` there can answer in your place, and whoever can write
`popup/show` or `popup/update` can show you another picture above the real button. So use a button for a
lock only when the broker has an active ACL that keeps everyone but Home Assistant and this PC
off those topics, the button has `confirm: true`, and the automation acts on the answer of its
own request with a short `timeout` (20 seconds above), not on any answer that comes in later.
The MQTT password of this PC may write that answer, so it is in effect a key to the door. The
companion integration explains the ACL under
[Broker security](https://github.com/mhoogenbosch/teams-ha-link-ha/blob/main/docs/broker-security.md).
Remember that anybody at your unlocked PC can click.

**A click that comes too late no longer counts.** When the network drops out for a moment, a click
can reach Home Assistant up to about a minute later. With companion integration v0.7.0 or later
and app 0.7.1 or later, a click that was on its way for more than 10 seconds no longer counts:
the answer is then `too_late`, without a button, so the door stays shut. A popup that stays open
says "Failed". Open the door in another way.

In your own MQTT message these are the extra fields of `popup/show`:

- `path` (optional): the page for a click on the picture. It starts with one `/`, has at most
  256 characters, and holds only letters, digits and `- . _ ~ /`, and after a `?` or `#` also
  `= & : , +`. An address, `//`, `..` and pages that can hand out access or prepare a change are
  refused: those under `/auth`, `/api`, `/config`, `/hassio`, `/developer-tools`, `/marketplace`
  and `/hacs`, and `_my_redirect` links.
- `buttons` (optional): at most three of `{"id": "open", "title": "Open the door",
  "confirm": true, "path": "/lovelace/door"}`. `id` is 1 to 32 of `a-z`, `0-9` and `_`, each
  one once; `title` at most 40 characters; `confirm` and `path` are optional.

One wrong field refuses the whole popup (`invalid`). The answer to a button is
`{"id": "door-1", "button": "open", "reason": "clicked"}`; the other answers do not change. App
0.4.0 and older refuse these fields: send them only when `popup_actions` is in `features`.

### A picture that refreshes

With `refresh: true` in `teams_ha_link.show_popup`, Home Assistant sends a new picture about
every second for as long as the popup is open. It is a slow slide show, not video, and has no
sound; let a click open a page with the camera to really watch or talk. It is off by default
and needs companion integration v0.6.0 or later.

- Only the picture changes: the popup keeps its size and its timeout, and a button that waits
  for its second click keeps waiting. A picture of another shape gets bars beside it.
- A picture that arrives while the previous one is still being checked is skipped, and after a
  picture that cannot be used the last good one stays.
- It costs more: a picture per second from your camera, over your broker and to this PC. Every
  PC with an open popup that refreshes gets its own, so two PCs ask the camera for two pictures
  per second. Leave it off for a battery camera.

In your own MQTT messages, send `{"id": "door-1", "image": "<base64 JPEG>"}` to
`teamshalink/laptop_1234/popup/update`, not retained and at most twice per second, with the
`id` of the popup that is open. The picture is at most 384 KiB and 1920 pixels per side (the
message at most 528 KiB). There is no answer: the app ignores a message for another popup, or
one that comes too late. Stop when `popup/result` has the answer of that popup. App 0.4.0 and
older do not know this topic: look for `popup_refresh` in `features`.

### A button that leaves the popup open

Normally a click closes the popup. For a door you want to see who comes in, and whether it
really opened. Give the button `keep_open: true` for that. This needs app 0.7.1 and companion
integration v0.7.0 or later; without the option nothing changes.

- After the click (with `confirm`: the second one) Home Assistant gets the answer at once, and
  the popup stays. The button says **Busy…** and is off: it cannot be clicked again in this
  popup, so nothing runs twice. The other buttons and the picture keep working.
- Home Assistant then says what came of it, with the action `teams_ha_link.update_popup`. The
  button turns green with a ✓ or red with a ✕, and says "Done", "Failed" or your own words. A
  screen reader that supports notifications of Windows is told as well.
- When the app hears nothing within 15 seconds, it says **No answer from Home Assistant**. Then you
  do not know whether it worked: check the door. The app never says by itself that something
  worked.
- The popup closes 20 seconds after the click, whatever was left of its timeout. You can choose
  10 to 60 seconds with `keep_open_time`, and close it earlier with a click on the picture or the
  right mouse button. It still disappears at once when you share your screen or lock the PC, and
  a newer popup takes its place.

```yaml
# In place of the last part of the example above; the button has keep_open: true as well.
  - if:
      - condition: template
        value_template: "{{ popup.reason == 'clicked' and popup.button == 'open' }}"
    then:
      - action: lock.unlock
        target:
          entity_id: lock.front_door
        continue_on_error: true
      - wait_template: "{{ is_state('lock.front_door', 'unlocked') }}"
        timeout: 10
      - action: teams_ha_link.update_popup
        data:
          device_id: 0123456789abcdef0123456789abcdef
          popup_id: "{{ popup.id }}"
          success: "{{ wait.completed }}"
          message: "{{ 'Unlocked' if wait.completed else 'Not unlocked' }}"
```

In your own MQTT messages (only when `popup_keep_open` is in `features`): `"keep_open": true` in
a button and `"keep_open_time": 20` next to `buttons` in `popup/show`. The click answers
`{"id": "door-1", "button": "open", "open": true, "reason": "clicked"}`, and one more
`popup/result` without `open` follows when the popup closes: keep sending pictures until then.
Send `{"id": "door-1", "button": "open", "ok": true, "text": "Opened"}` to
`teamshalink/laptop_1234/popup/feedback`, not retained. `text` is optional, at most 40
characters. Only the first message counts, and only for a clicked button of the popup that is
still open; there is no answer.

Every answer with the reason `clicked` also has `elapsed_ms`: how many milliseconds after the
request you clicked. Compare it with the time since you sent the request; if they differ by more
than 10 seconds, ignore the click. If your broker's ACL lists topics one by one, add
`popup/feedback`: Home Assistant writes it and this PC reads it.

## 10. The window and the tray icon

The tray icon shows the state at a glance:

| Icon | Meaning |
|---|---|
| no dot | Idle |
| red dot | In a meeting |
| orange dot | In a meeting and muted |
| grey | Not connected to MQTT |

Left-click opens the window. Right-click gives the menu: **Open**, **Connect/Disconnect**,
**Start with Windows** and **Quit**. Closing the window only hides it; the app keeps
running. Use **Quit** to stop it.

The window has a menu on the left (at the top when the window is narrow), with the
connection state and the broker under it:

- **Overview**: one sentence about your state, during a meeting with microphone, camera and
  screen under it;
  a block per problem with a button to the place where you solve it (the menu shows how
  many there are); the offers to install; and your meeting time: a bar per day for the
  last 14 days, plus today, yesterday, this week, last week and the total.
- **Sensors**: per sensor the value Home Assistant gets now, with a switch where you can
  turn it off (off is "not sent"; "unknown" is not the same as "no"), and the limited
  functions. The row shows what the app really sends: when a change could not be saved (a
  field under **Connection** needs fixing, or saving failed), it says "not applied yet" under
  the value.
- **Notifications**: what Home Assistant may show while you share your screen and during a
  call.
- **Connection**: everything from chapters 5 and 6. The rare options (self-signed
  certificate, CA certificate, MQTT version, device id, discovery prefix, MQTT discovery
  and what Home Assistant may change) are folded under **Advanced**. A bar at the bottom
  appears while a connection edit is not applied yet; going to another page applies it.
- **General**: start with Windows, **Updates** (see [Updating](#updating)), theme,
  language, **Reset statistics** and **Remove app data**.
- **About**: version, architecture, licence, links to this manual, **Check for updates**,
  **Open log folder** and **Copy diagnostics** (without passwords; handy when you report a
  problem).

On Windows the app uses Segoe UI from the PC itself, and its semibold for titles; a file
that is missing, larger than 32 MiB or damaged is skipped, and then the font built into the
app is used.

## 11. Troubleshooting

**Two copies run at the same time.**
Normally a second start only brings the running window to the front. If two copies run
anyway, they take turns on the same MQTT connection. Quit both from the tray and start one.
The log says at every start how the app decided it is the only copy ("single instance: this
is the first instance", with the reason), and the running copy logs each later start that
found it ("another launch asked for the window", at most once per 10 seconds); add those
lines when you report it.

**The connection state stays on "Disconnected" or "Connecting…".**
Check the address, port and connection type. Do port and connection type belong together (1883 with
TCP, 8883 with TLS)? Is the username and password right? The log file (About → **Open log
folder**) says what went wrong.

**It says "paused (not on the home network)".**
Your current router is not in the home network list. Click **Use current network** while
you are at home, or empty the list.

**Presence stays "unknown".**
The app reads Teams' log files. Start Teams and change your status once; then it appears.
Only the new Teams is supported.

**"Teams microphone muted" stays unknown during a meeting.**
The app looks for the mute button in the Teams meeting window and knows these labels:
**Mute** / **Unmute**, **Mute mic** / **Unmute mic**, **Dempen** / **Dempen opheffen** and
**Microfoon dempen** / **Microfoon niet meer dempen** (**Unmute mic** is assumed as the
counterpart of the documented **Mute mic**, not measured). If Teams uses another label (another language, or
a Teams update), the state stays unknown, and so does **Screen sharing** during a call. The
app's log then says once per call that the microphone button was not recognised (with only
the number of windows and buttons it looked at). "In meeting" and the other signals keep
working.

**"Video on" stays off with a virtual camera.**
With a virtual camera (for example NVIDIA Broadcast or OBS) that program uses the real camera,
and Windows may not see that Teams uses one. Since app 0.7.2 the app therefore also looks for
the camera button in the Teams meeting window, with these labels: **Turn camera on** / **Turn camera off** and
**Camera inschakelen** / **Camera uitschakelen**. The Dutch labels were measured in the Teams
desktop app (January 2027). The English ones come from Microsoft's guide for Teams in the
browser and have not been measured in the desktop app yet, so the app may not recognise the
button in an English Teams. Then it only follows what Windows reports, and its log says once per
call that the camera button was not recognised. This has not been tried with a real virtual
camera yet. The button can only turn *Video on* on: when Windows says
that Teams uses the camera, that counts. With a virtual camera a change can take up to about
15 seconds to show.

**The window disappears for a moment and comes back by itself.**
Windows restarted the graphics driver, for example during a driver update. The app builds its
window again after a few seconds; Teams and the connection to Home Assistant carry on, and
what you were typing stays. The page starts at the top again. If the window feels slower
afterwards, Windows may be drawing it without the graphics card (the log then says "drawn
without the graphics card"); restart the app to use the card again. If the driver keeps
failing (more than 5 times in 10 minutes, or the window cannot be built again), the app tells
you so in a notification and stops, and Home Assistant shows the PC as unavailable. The log
(About → **Open log folder**, or `%LOCALAPPDATA%\TeamsHaLink\logs`) then says "the app stops"
with the reason. Start the app again once the driver works.

One case the app cannot handle: if the graphics driver itself crashes inside the app, Windows
ends the app at once, without a notification or a line in the log. Start the app again; if it
happens more often, update the graphics driver.

**No notifications appear.**
Check **Settings → System → Notifications** in Windows: notifications must be on, also for
"Teams HA Link". Focus mode ("Do not disturb") holds notifications back. The shortcut in
the Start menu must exist; the app creates it again at every start.

**Something is shown under "Limited functions".**
Windows refused one of the functions, often because of a company policy. The rest keeps
working. The app never asks for administrator rights to fix this.

**"Microphone and camera use" is limited, and Microphone in use, Camera in use or Video on is unknown.**
The app asks Windows which apps use a microphone or camera. If Windows cannot answer, it
falls back to the privacy settings in the registry. Recent Windows builds (seen on build
26300) no longer keep usage times there. The app then shows these sensors as unknown
instead of "not in use", so an automation never acts on a wrong "off".
Windows N and KN without the Media Feature Pack cannot report camera use at all: there the
app uses the registry for the camera, or shows it as limited. Install the Media Feature Pack
(an optional feature in Windows Settings) to fix this. For a few seconds after the app starts,
the camera is unknown until Windows sends its first report.

**"The broker closes the connection right after connecting".**
The connection drops again within seconds every time the app connects. Until this is
solved, the app reconnects only every few minutes. There are two usual causes:

- **Two PCs use the same device id**, for example after copying settings to a new laptop.
  The broker then keeps kicking one of them off. Give each PC its own **Device id** under
  Connection → Advanced.
- **An oversized retained message** sits on one of the app's topics (its command topics
  under `teamshalink/<device id>/` or `homeassistant/status`). The app refuses packets
  over 1 MiB and has to disconnect, and the broker sends the same message again after
  every reconnect. Delete the retained message, for example in Home Assistant with
  **mqtt.publish** to that topic with an empty payload and *retain* switched on, or with a
  tool such as MQTT Explorer.

**The entities in Home Assistant are "unavailable".**
That is normal while the app is not running, the PC sleeps, or you
are not on your home network. When Home Assistant restarts, the app sends everything again
automatically.

## 12. Removing the app

1. In the window, go to **General → Remove app data** and confirm. This removes your
   settings, statistics, logs, the autostart entry, the Start-menu shortcut and the
   installed copy in `%LOCALAPPDATA%\Programs\TeamsHaLink\`, and quits the app. While
   it runs, the installed exe cannot be deleted, so it is moved to your temp folder
   (`%TEMP%`) as `teams-ha-link-removed-….exe`. Windows does not always empty that folder
   by itself: delete the file there, or let Disk Cleanup or Storage Sense do it. If the
   move is not possible, the exe is renamed in its own folder and the app tells you which
   file to delete. If older copies of the app are still in that folder (see
   section 3), the app lists them and asks whether to remove them too.
2. If you also kept a downloaded copy, delete that exe.
3. If the app was connected to the broker, it also clears its retained messages there, so
   Home Assistant removes the device "Teams HA Link (PC name)". If it was not connected,
   delete that device under the MQTT integration yourself. If the app has warned that
   another PC uses the same device id, it leaves those messages in place and only marks the
   device offline. Because both PCs share that device, the other PC's entities then also
   show as unavailable until it publishes again, the same as after a normal quit. It can
   only know that from the warning: if this PC saw the other PC's
   information only as a stored message from earlier (no warning yet), the messages for
   that device id are cleared, just as after a reinstall. The other PC sends them again the
   next time it connects.

Doing it by hand: quit the app, untick **Start with Windows**, delete the exe, the folder
`%LOCALAPPDATA%\Programs\TeamsHaLink\`, the folder `%LOCALAPPDATA%\TeamsHaLink\` and the
Start-menu shortcut "Teams HA Link".

## 13. Privacy

- The app reads Teams' log files only to find your status, calls and mute state. It keeps
  nothing but that state. It never stores or sends log lines, chat messages, names or
  meeting titles.
- It never talks to Microsoft and does not need your Teams login.
- Data only goes to the MQTT broker you configure yourself.
- To look for updates, the app asks GitHub (`api.github.com`) once a day which release is
  the newest, and downloads that release from GitHub. The request is anonymous: no
  account, no device id, no PC or user name; the User-Agent only says `TeamsHaLink/` and
  the app version. **Updates → Do not check** turns this off.
- For **Audio output** the app reads only the kind and the name of your communications
  playback device from Windows, never any sound. The name (as Windows shows it, at most 64
  characters) goes to your broker only when you turn on **Send the name of the sound
  device to Home Assistant** (off by default).
- For **Idle minutes** the app only asks Windows *when* your last keyboard, mouse, touch or
  pen input happened (`GetLastInputInfo`). There are no hooks: the app never sees which key
  or button it was and stores nothing; only the number of minutes goes to your own broker.
  Its history in Home Assistant does show when you are active. On by default; **Send the
  idle minutes to Home Assistant** turns it off.
- For **Displays**, **External display** and **On AC power** the app asks Windows only how
  many displays are active, how they are attached and whether the PC runs on mains power.
  Never a name, serial number or resolution. Their history can show when a laptop was at a
  desk.
- For **Screen sharing** the app reads, during a Teams call, the labels of the buttons in
  the Teams windows (the same look that reads the mute button) and checks whether **Stop
  sharing** is among them. It never captures or sees the screen; only on, off or unknown
  goes to your broker. **Detect screen sharing in Teams** turns it off.
- A camera popup's picture travels over your broker (like that of a rich notification), so
  anyone who may read `teamshalink/<device id>/popup/show` and `popup/update` there can see it; protect your
  broker with TLS and an ACL. On the PC the picture stays in memory only: it is never written
  to disk or to the log, and it is gone once the popup closes.
- The **Home Assistant address** for pages from a camera popup stays on this PC, in the app's
  settings file. It never goes to the broker or into the log or the diagnostics. With **Open
  pages in the Home Assistant app** on, a click asks Windows which web apps Edge installed for
  you; the answer is only compared with that address, and not stored, sent or logged.
- The app's own log files (`%LOCALAPPDATA%\TeamsHaLink\logs\`) contain no passwords and no
  Teams content, and are limited to 5 files of 1 MB.
- The diagnostics you can copy contain no passwords or host names.

---

Teams HA Link is not affiliated with, endorsed by or sponsored by Microsoft.
"Microsoft Teams" is a trademark of Microsoft Corporation.
