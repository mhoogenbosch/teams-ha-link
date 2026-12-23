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
