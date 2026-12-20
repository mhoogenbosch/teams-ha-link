<p align="center"><img src="assets/logo/logo.png" alt="Teams HA Link" width="420"></p>

# Teams HA Link

A small Windows tray app that shows your Microsoft Teams status in Home Assistant.

It reads Teams' own local log files plus a few Windows signals and publishes them to
Home Assistant over MQTT, using MQTT Discovery. The entities appear in Home Assistant
by themselves: presence, in a meeting, Teams microphone muted, camera on, microphone and
camera in use, session locked, and meeting statistics. You can also mute the Windows
microphone and send a notification to the PC from Home Assistant.

- One portable `.exe` per architecture (x64 and ARM64). Windows 10 22H2 and Windows 11.
- **No admin rights needed, ever.** Everything stays under your own user account.
- No cloud, no Microsoft account access, no message content. Only the derived state
  leaves the PC, and only to your own MQTT broker.
- 100% Rust, MIT licence.

Get started with the manual: [English](docs/manual.en.md) · [Nederlands](docs/handleiding.nl.md).

Changes: [CHANGELOG.md](CHANGELOG.md). Security: [SECURITY.md](SECURITY.md).
Contributing: [CONTRIBUTING.md](CONTRIBUTING.md).

### Signed releases

The release exes are Authenticode-signed with a Certum Open Source code signing certificate.
Windows shows the publisher as "Open Source Developer Bernardus M. Hoogenbosch".

- Subject: `CN=Open Source Developer Bernardus M. Hoogenbosch, O=Open Source Developer, S=Gelderland, C=NL`
- Certificate SHA-256: `5752D13AA6A892F2B971779BB82B5B16E8A55F836D6CA2D4D79B7ECF4438990B`

Check a download with `Get-AuthenticodeSignature .\teams-ha-link-x64.exe` (Status `Valid`,
same certificate) and its origin with:

```powershell
gh attestation verify .\teams-ha-link-x64.exe -R mhoogenbosch/teams-ha-link --signer-workflow mhoogenbosch/teams-ha-link/.github/workflows/attest-signed.yml --source-ref refs/heads/main
```

The release workflow's attestation of the unsigned build (its SHA-256 is in the release notes)
checks with `--signer-workflow mhoogenbosch/teams-ha-link/.github/workflows/release.yml
--source-ref refs/tags/<tag>`.
See [docs/CODESIGNING.md](docs/CODESIGNING.md).

## Nederlands

Teams HA Link is een kleine Windows-app in het systeemvak die je Microsoft Teams-status
naar Home Assistant stuurt. De app leest de eigen logbestanden van Teams en een paar
Windows-signalen, en publiceert die via MQTT. In Home Assistant verschijnen de entiteiten
vanzelf: aanwezigheid, in een vergadering, microfoon gedempt in Teams, camera aan, en
statistieken over je vergadertijd. Vanuit Home Assistant kun je ook de Windows-microfoon
dempen en een melding op de pc laten verschijnen.

Je hebt **geen beheerdersrechten** nodig. Alles blijft onder je eigen gebruikersaccount,
en er gaat niets naar de cloud: alleen de status, en alleen naar je eigen MQTT-broker.

Lees de [handleiding](docs/handleiding.nl.md) om te beginnen.

De exe's zijn digitaal ondertekend door "Open Source Developer Bernardus M. Hoogenbosch"
(Certum); de vingerafdruk van het certificaat staat hierboven en in
[docs/CODESIGNING.md](docs/CODESIGNING.md).

---

Teams HA Link is not affiliated with, endorsed by or sponsored by Microsoft.
"Microsoft Teams" is a trademark of Microsoft Corporation.

The icon and logo are original artwork made for this project and are released under the
same MIT licence as the code.
