# Security policy

Teams HA Link runs on work laptops and handles an MQTT password, so security reports are
very welcome.

## Supported versions

Only the latest release gets security fixes.

## Reporting a vulnerability

Please **do not open a public issue** for a security problem. Use GitHub's private
"Report a vulnerability" button on the Security tab of this repository. Include:

- the version (About tab) and architecture;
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
  the user trusts it. It never falls back to plain text by itself.
- Everything that arrives over MQTT is treated as untrusted: strict size limits, exact
  command matching, and nothing received over MQTT is ever executed or opened.
- It never stores or sends Teams log lines, message content or meeting titles.

Anything that breaks one of these promises is a security bug.

## Out of scope

Other programs running as the same Windows user, at the same or a higher integrity level,
are inside the trust boundary: they can already read the app's memory, end it or change its
files. For example, such a program can answer the single-instance check in the app's place.
The app does check that something really answers, and only believes an answer at its own
integrity level (capped at medium). So merely holding the instance lock does not stop it
from starting, and neither does a program at a lower integrity level, such as a sandboxed
process at Low.

## Releases

GitHub Actions builds the release exes from a tagged commit, with a `.sha256` file per exe.
When code signing is turned on, the exes are Authenticode-signed with a Certum certificate
before the hashes are made. The release notes say whether a release is signed. See
[docs/CODESIGNING.md](docs/CODESIGNING.md), which also says what to do if a signing secret
leaks.

## Beveiligingsproblemen melden (NL)

Meld een beveiligingsprobleem **niet** in een openbaar issue, maar via de knop "Report a
vulnerability" op het tabblad Security van deze repository. Je krijgt binnen een week een
eerste reactie.
