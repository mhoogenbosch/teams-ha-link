# Security policy

Teams HA Link runs on work laptops and handles an MQTT password, so security reports are
very welcome.

## Supported versions

Only the latest release gets security fixes.

## Reporting a vulnerability

Please **do not open a public issue** for a security problem. Use GitHub's private
"Report a vulnerability" button on the Security tab of this repository. Include:

- the version (About page) and architecture;
- what an attacker can do, and what they need for it (for example: control of the MQTT
  broker, a position on the network, a local account);
- steps to reproduce, if you have them.

You get a first answer within a week. Fixes are released as soon as they are ready and
are listed under "Security" in the changelog. Reporters are credited unless they prefer
not to be.

## What the app promises

- It never needs or asks for administrator rights.
- The MQTT password is stored with Windows DPAPI (current user) and never logged.
- TLS certificates are verified unless the user explicitly allows self-signed
  certificates. Then the first certificate is pinned and a different one is refused until
  the user trusts it; a saved pin that cannot be read trusts nothing. It never falls back to plain text by itself.
- Everything that arrives over MQTT is treated as untrusted: strict size limits, exact
  command matching, and nothing received over MQTT is ever executed. Nothing received over
  MQTT opens anything by itself either, and an address in a message is never opened. There is
  one deliberate exception for a *page*: when the user clicks a camera popup, the app can open
  a page of the user's own Home Assistant (next point).
- Pages of Home Assistant (capability `popup_actions`): a message may name a path such as
  `/lovelace/door`, never an address. The address comes from the setting **Home Assistant
  address** on this PC; it is empty by default (then nothing opens), cannot be read or changed
  over MQTT, and never goes to the broker or into the log. The path must start with exactly one
  `/`, is at most 256 bytes, and holds only letters, digits and `-._~/`, with `=&:,+` too after
  one `?` or `#`: no second slash, backslash, scheme, `@`, `%`, quotes, spaces, control or
  non-ASCII characters, and no `.` or `..` step. Refused as well, because a link there can hand
  out access or prepare a change: everything under `/auth`, `/api`, `/config` (the settings,
  with the developer tools), `/hassio`, `/developer-tools`, `/marketplace` and `/hacs`, any
  `_my_redirect` step, an `auth_callback` in the query, and another address (`//`) in the query
  or the fragment. This is a list of the pages of Home Assistant we know of: a custom panel or a
  dashboard on your own system decides itself what its link does. The joined address is parsed again and its scheme, host and port must be those of
  the setting. Only then, and only for a mouse click on a popup that is on the screen, it goes to the
  default browser (`ShellExecuteW`, `http` or `https` only). So somebody who can write to the
  broker can choose which of the other pages of the user's own Home Assistant a click opens, and
  what the popup says.
- With the setting **Open pages in the Home Assistant app** on this PC (off by default, cannot be
  read or changed over MQTT) such a page goes to Microsoft Edge, in Home Assistant installed there
  as an app. The app starts `msedge.exe` itself, without a shell, only from the Program Files
  folders, with three fixed switches. The app id and the Edge profile come from the web apps that
  Windows lists for this user, never from a message: only an app installed from the same scheme,
  host and port as the setting counts, the id must be 32 letters `a` to `p`, and the profile
  `Default` or `Profile <number>`. The page is the checked address above; it holds no spaces or
  quotes, so it cannot add an argument. In every other case the default browser opens it.
  Windows does not prove that such an entry comes from Edge: every installed package (MSIX,
  Microsoft Store), also one in a sandbox, can declare the same extension with a text of its own,
  and the name of Edge in that text proves nothing about the sender. A package that knows the
  address of your Home Assistant can so choose the Edge profile and the app id, or, as a second
  candidate, make the browser open instead. It cannot choose another program, extra arguments or
  another address. What Edge does with an app id that is unknown or belongs to another app was
  not measured. The signature is not checked: the package that Edge made on the PC we measured
  has none that Windows reports (`SignatureKind` `None`), so a check would refuse the real app.
- It never stores or sends Teams log lines, message content or meeting titles.
- It never records or sends sound. For the `audio_output` sensor it reads only the kind of
  the default communications playback device and its name; the name (cleaned, at most 64
  characters) is not sent unless the user turns on the setting **Send the name of the sound
  device to Home Assistant** (off by default).
- It never logs keystrokes or installs input hooks. For the `idle_minutes` sensor it asks
  Windows only for the time of the last keyboard, mouse, touch or pen input
  (`GetLastInputInfo`) and sends the whole minutes since then, nothing else, and only to
  the user's own broker. That is on by default: it is one number, but a series of those
  minutes in Home Assistant's recorder does show when the user is active (an activity
  profile). The setting **Send the idle minutes to Home Assistant** turns it off: then
  nothing is read, the app removes its MQTT discovery entity and clears the retained state;
  with the companion integration the entity becomes unavailable.
- For `display_count`, `docked` and `on_ac_power` (#6) it asks Windows only how many displays
  are active, how they are attached and whether the PC runs on mains power, and sends a
  number and on/off values: never a display's name, serial number or resolution. Their
  history can show when a laptop was at a desk.
- It never captures or reads the screen. For the `screen_sharing` sensor (#3) it reads,
  during a Teams call and with UI Automation, only the labels of the buttons in the Teams
  windows (the same read-only look as for the mute button), and checks for Teams' **Stop
  sharing** button; it publishes only on, off or unknown, and nothing is clicked or stored.
  The labels never go to the log: when the microphone button is not recognised in a call,
  the log says so once per call with only the number of windows and buttons looked at.
  While the screen is shared, toasts from Home Assistant are queued or dropped, so a camera
  picture does not appear on a shared screen. This is a best effort, not a guarantee:
  sharing from other apps, Teams in a browser and projecting a display are not seen, and a
  share that just began can take a few seconds (up to about 15) to be noticed; an unknown
  state shows the toast (fail-open), except right after sharing was seen in the same call,
  when toasts stay held until Teams clearly shows that sharing stopped or the call ends. The setting **Detect screen sharing in Teams** (on by default) turns it
  off: then nothing is looked for, no toast is held back, the MQTT discovery entity is
  removed and the retained state cleared.
- For `video_on` (#125) the same look checks the button labels for Teams' camera button; only
  on or off comes out of it. When the button is not recognised the log says so once per call,
  without any label.
- A camera popup (#101) shows a picture that Home Assistant sends over MQTT (base64 PNG or
  JPEG, never a link the app fetches). The picture travels over the user's broker like that
  of a rich toast, so anyone who may read `teamshalink/<device_id>/popup/show` can see it:
  use TLS and a broker ACL. The app checks it like a rich toast's picture (signature, at most
  1 MiB, 4096 px per side and 8.3 MP, decoded in Rust before any pixel is drawn; a picture
  that makes the decoder panic is refused, and the app goes on) and keeps it
  in memory only: it is never written to disk or to the log, and it is dropped when the
  popup closes. The window never takes the focus, opens nothing except the page above after a
  click, and asks Windows to leave it out of screen captures (or, on older Windows, to show it
  black there). It is not shown while the screen is shared in Teams, as far as the app can
  see that (best effort, see above; never queued), while the session is locked, or while
  Windows wants quiet (a Focus session, a full-screen app, presentation mode); a manual Do
  not disturb without a Focus session has no public API and is not seen.
- With the capability `popup_refresh`, Home Assistant can send newer pictures for the popup on
  the screen on `popup/update`, about one per second. They pass the same checks with smaller
  caps (384 KiB, 1920 px per side, 2.8 MP), one at a time and rate limited, and stay in memory
  only. Such a message can change nothing but the picture, and only with the id of the popup
  that is open now; a retained message is ignored. Who may read that topic sees the pictures,
  and who may write it (and read the id) can put another picture above the real buttons. So
  with a button for a door, that topic needs the same protection as the other two (next point).
- The buttons of a camera popup only send the id of the button to Home Assistant, once, and
  only while the popup is on the screen; clicks in its first 0.7 seconds do not count, and a
  click that comes too soon starts that time again. The
  answer is as trustworthy as the broker: whoever can read `popup/show` and write
  `popup/result` can answer in the user's place, and whoever can write `popup/show` or
  `popup/update` chooses the picture the user decides on. Let a button open a door only with an active
  broker ACL, with the second click (`confirm`) on, and only right after the request; see
  "Broker security" of the companion integration. The PC's own MQTT password may write
  `popup/result`, so with a button for a door that password is in effect a key to that door.
- A click in a camera popup or on a toast that is stuck on the network can reach Home Assistant up to about a minute later, when
  nobody expects a door to open any more. Every click therefore says how long after the request
  it was made (`elapsed_ms`, a duration on the PC's own clock, no time of day), and the companion
  integration refuses one that was on its way for more than 10 seconds. This is against delay,
  not against an attacker: who may write `popup/result` or `toast/result` can write any number there. An
  automation of your own on these topics must do this check itself.
- A button with `keep_open` (capability `popup_keep_open`) leaves the popup open after its
  click. It still counts once per popup, in the window and in the engine. What Home Assistant
  says on `popup/feedback` only changes the text and the colour of that button: never a click, a
  page or an answer. It is taken once, live only, for the id of the popup on the screen and a
  button that was clicked in it; the text is cleaned, plain and at most 40 characters. The app
  never claims a result itself. Whoever can write that topic and read the id can make the popup
  say "Opened" while the door is not, so it needs the same broker ACL. The label is also the name
  of the window and goes to screen readers; other programs of the user can read it there.
- The window reads Segoe UI (`segoeui.ttf`, and `seguisb.ttf` or `segoeuib.ttf` for titles)
  read-only from the Windows Fonts folder that Windows reports (not from an environment
  variable), at most 32 MiB per file, and checks each file before egui gets it; on any
  problem it keeps the font built into the app. No font is bundled or sent anywhere.
- It only installs an update that passes every check of the update path below, and never
  runs a downloaded file that failed one.

Anything that breaks one of these promises is a security bug.

## Releases

GitHub Actions builds the release exes from a tagged commit on main and attests them. The
maintainer then signs them with Authenticode on his own machine, the key being in Certum's
cloud HSM, and attests the signed files as well. No signing credential is stored on GitHub.
Every published exe must carry a valid signature from this certificate, with an RFC 3161
timestamp:

- Subject: `CN=Open Source Developer Bernardus M. Hoogenbosch, O=Open Source Developer, S=Gelderland, C=NL`
- SHA-256: `5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B`

An exe signed with any other certificate, or not signed, did not come from this project. See
[docs/CODESIGNING.md](docs/CODESIGNING.md) for the procedure and how to verify a download.

## The update path

The installed copy looks for a new release once a day (setting **Updates**: install
automatically, the default; ask first; or do not check). It talks to GitHub only:

- One anonymous `GET https://api.github.com/repos/mhoogenbosch/teams-ha-link/releases/latest`,
  with the User-Agent `TeamsHaLink/<version>` and nothing else that identifies the user or
  the PC. No telemetry. GitHub's rate-limit answers (`Retry-After`, `X-RateLimit-*`) are
  respected; failures back off from 15 minutes up to a day.
- Only a published, non-prerelease release that GitHub marks `immutable` is accepted (its
  assets cannot be replaced after publishing). From that answer only the tag is used, parsed strictly as `vMAJOR.MINOR.PATCH`. The
  download URLs are built from the tag and the fixed asset names
  (`teams-ha-link-x64.exe` or `teams-ha-link-arm64.exe`, and its `.sha256`); no URL, path or file name is taken
  from the answer.
- WinHTTP with TLS 1.2 or newer and the system proxy. Redirects are not followed
  automatically: the app follows at most 5 by hand, only over HTTPS on port 443, and only
  to these hosts, matched exactly: `api.github.com`, `github.com`,
  `objects.githubusercontent.com` and `release-assets.githubusercontent.com` (where GitHub
  serves release assets today). Anything else ends the download.
- The exe is at most 64 MiB, the `.sha256` at most 256 bytes. The exe is written to
  `%LOCALAPPDATA%\TeamsHaLink\update\update-<random>.exe` (the folder may not be a link),
  and kept open with read-only sharing until it is installed or deleted, so it cannot be
  swapped between the checks and the install.

The download is verified in this order; the first failure deletes it and stops:

1. its SHA-256 equals the release's `.sha256` file (exact `sha256sum` format);
2. `WinVerifyTrust` accepts the Authenticode signature (with revocation checking; only when
   revocation information cannot be reached is the check repeated without it);
3. the signer certificate's SHA-256 is on the pin list built into the app (see
   [docs/CODESIGNING.md](docs/CODESIGNING.md#pin-list-in-the-app)); a signature by any other
   certificate, also a valid one, is refused;
4. the signature has an RFC 3161 timestamp from Certum;
5. the PE Machine field matches the running app (x64 or ARM64), and `DependentLoadFlags`
   is `0x800` (load DLLs from System32 only);
6. the version resource equals the release version, which must be newer than the running
   one, and its ProductName is `Teams HA Link`.

Only then is the file installed: through the same path as **Install for this user**
(written to a temporary file, read back and compared, then renamed into place). The
replaced exe is kept as `teams-ha-link.previous.exe` for a manual rollback. The old
process then starts a watch from the previous exe (`--watch-update`, no window or lock)
and quits. The watch only acts when it is itself the previous exe of the install folder
(by file identity) and the old process, if still running, runs from that folder; the old
process only starts a watch from a previous exe that is its own file. The watch creates
the event `Local\TeamsHaLink-start-<token>` (64-bit token from the system's secure random
source; if the event already exists or cannot be made, the new version is started without
a watch) and only then starts the new version, in the tray. The new version sets the event
once it has run for 5 seconds, its event loop has started and its engine thread runs; it
does not wait for a painted frame. If that does not happen within 30 seconds after the old
process quit, or the new process exits first, the watch stops it, deletes the new exe (or, if Windows still holds
it, renames it to `teams-ha-link.failed.exe`, deleted at the next start), renames the
previous exe back, starts it (or, if that fails, whichever exe is left), and records the
version in `update\rolled-back.txt` so it is not installed again by itself; the reason goes
to `update\watch-result.txt`, which the next run logs once and deletes. A new process that
finds another copy running exits with code 3, which the watch does not treat as a failed
start; before it starts the new version a second time, the watch only checks whether a
single-instance mutex still exists (it does not ask for a window), so a process of the same
user that holds those names can make it skip that second start (inside the trust boundary
described above for the single-instance check). If the old process does not quit within
2 minutes, the update is undone in the same way; the old process quits for an update with
exit code 4 and first checks by file identity whether the installed exe is its own file
again, in which case it stays. After a rollback the watch therefore starts the previous exe
only when the old process has ended (within 60 seconds) with another code than 0, the
user's own Quit. A copy that stays opens its window for a launch that asked meanwhile,
except the watch's own start of the new version, which makes a session-wide event
`Local\TeamsHaLink-update-start-<pid>` while it asks (checked per request; in a rare timing case the window may still open once); a process that creates that event can only keep the
window closed. If the watch itself is killed (sign-out, shutdown, Task Manager) within about 150
seconds, there is no automatic rollback; recovery is manual via
`teams-ha-link.previous.exe`. An update to a version up to 0.2.1 (which cannot report) is
watched for 3 seconds by the old process instead. While the installed exe is renamed aside,
a marker `teams-ha-link.updating` exists; a start that finds the marker and no installed
exe renames the previous exe back (only a start of some copy does this; the shortcut and
Autostart point at the missing exe). **Remove app data** deletes the previous exe, the
failed exe and the marker. A download or install error is retried after 15 minutes,
doubling, at most 3 times per version; a failed verification is not retried. **Install
now** (About page or tray) only skips the wait for a quiet moment; it installs the same
verified download through the same path. In the
automatic mode the install waits until the user is known not to be in a meeting or call
and the camera and microphone are known not to be in use (unknown counts as busy); only when
there was no such moment for 24 hours does it install at the first moment without a known
meeting or call. Home Assistant cannot trigger an install or change
the **Updates** setting.

Home Assistant can only ask the installed copy to look for an update now (#94, capability
`update_install`, topic `teamshalink/<device_id>/update/install`): `{"id": "<request id>"}`,
at most 256 bytes, live (retained requests are ignored), 3 at once and then one per 10
minutes. The request holds no URL, path, file or version; the app runs its own check,
download and verification exactly as above. It never installs because of it: in `auto` the
update still waits for a quiet moment, in `ask` the user's **Install** decides, and in `off`
the request is refused. A version refused in this session (failed verification, rollback)
stays refused. The answer on `update/result` holds only the request id, a fixed result
word, a fixed reason word and the version number. Anyone who may publish to
`update/install` on the broker can therefore make the app ask GitHub sooner (bounded by
the rate limit; while GitHub itself asks to wait, a request is answered `failed` without
asking it) and, in `ask`, show the question again. In `ask`, **Later** discards the
download, so each new request downloads the exe again (about 13 MB) and shows the question
again: up to about 3 plus 6 per hour downloads and questions. It cannot make the app
install anything: that still needs a quiet moment (`auto`) or the user's **Install**
(`ask`), and only a signed release that passes every check above. Limit who may write
`teamshalink/<device_id>/#` in the broker ACL to Home Assistant and the app, as for the
other command topics.

What this protects against: a compromised network, proxy or DNS, a changed GitHub answer,
and a release asset replaced by someone without the signing key. It does not protect
against a compromised signing key (see the key handling in CODESIGNING.md).

## Out of scope

Other programs running as the same Windows user, at the same or a higher integrity level,
are inside the trust boundary: they can already read the app's memory, end it or change its
files. For example, such a program can answer the single-instance check in the app's place.

The single-instance objects (a mutex and two events) live in a private namespace whose
boundary holds the user's SID and the medium integrity label, one per session. Windows only
lets a process create that namespace when its token carries that SID at medium integrity or
higher. The namespace's security descriptor lets only that user open it, with a medium
label that refuses reading, writing and traversal from below medium. What this guarantees:
a sandboxed process of the same user at Low cannot create the namespace before the app, and
cannot open it once the app made it. A test in CI checks both by impersonating a Low token:
opening the app's namespace is refused with `ERROR_ACCESS_DENIED`, and creating it fails once
the app is gone; another test reads the medium label with no-write-up, no-read-up and
no-execute-up back (through Windows' own SDDL conversion) from the security descriptor the
namespace is created with.
Another user cannot create it with this user's SID. What it does not change: a process of
the same user at medium or higher can still create or open it, as before. When the
namespace cannot be created or opened, the app falls back to the session-wide names of
v0.2.x and logs a warning; the checks below then apply as before. For older versions the
app also holds and answers those session-wide names, but only while it holds their mutex.

The app does check that something really answers, and only believes an answer at its own
integrity level (capped at medium). So merely holding the instance lock does not stop it
from starting, and neither does a program at a lower integrity level, such as a sandboxed
process at Low. The running app applies the same rule to its own single-instance events:
when such a program created them first, the app does not use them and logs a warning. It
then runs without the single-instance guarantee for that session, but the program cannot
answer or intercept the app's signals.

## Beveiligingsproblemen melden (NL)

Meld een beveiligingsprobleem **niet** in een openbaar issue, maar via de knop "Report a
vulnerability" op het tabblad Security van deze repository. Je krijgt binnen een week een
eerste reactie.
