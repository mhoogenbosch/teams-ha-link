<p align="center"><img src="assets/logo/logo.png" alt="Teams HA Link" width="420"></p>

# 💼 Teams HA Link

A small Windows tray app that shows your Microsoft Teams status in Home Assistant.

It reads Teams' own local log files plus a few Windows signals and publishes the derived
state to **your own MQTT broker**. Home Assistant picks it up from there: presence, in a
meeting, Teams microphone muted, camera on, microphone and camera in use, session locked,
where the sound of calls goes (headset or speakers), minutes since your last keyboard,
mouse, touch or pen input, whether you share your screen in Teams, how many displays are active, whether the PC runs on mains power, and meeting statistics. You can also mute the Windows microphone, send a notification
to the PC, and show a camera popup with a large picture (for example the doorbell) from Home Assistant.

🔗 **How it fits together:** Teams HA Link on the PC → your MQTT broker (for example
Mosquitto) → the [Teams HA Link integration](https://github.com/mhoogenbosch/teams-ha-link-ha) in Home Assistant. MQTT is always the
transport between the app and the broker.

- 🧩 **Recommended: the companion integration** [`teams_ha_link`](https://github.com/mhoogenbosch/teams-ha-link-ha), installed from
  the Marketplace (as a custom repository). It finds each PC by itself and, with app 0.2.0 or newer
  and integration 0.2.0 or newer, owns that PC's entities: one device per PC, with update
  check, repairs, automation triggers, a person-level "in a meeting on any device" sensor,
  toasts with a camera picture and buttons, and camera popups (a window with a large
  picture that never takes the focus, and is not shown while you share your screen, while
  the PC is locked, or during a Focus session or a full-screen app; with up to three buttons,
  and a click can open a page of your Home Assistant, in the browser or in Home Assistant
  installed as an app in Edge; the picture can refresh about every second).
  The camera popup, the sensors Audio output,
  Idle minutes and Screen sharing, and the **Install** button of the update entity need app
  0.3.2 or newer and integration 0.4.0 or newer. The buttons, the page and the refreshing
  picture of a camera popup, and the sensors Displays, External display and On AC power need
  app 0.5.0 or newer and integration 0.6.0 or newer. Opening that page in Home Assistant
  installed as an app in Edge needs app 0.6.0 or newer, and no newer integration. A button that
  leaves the popup open and shows whether it worked needs app 0.7.1 and integration 0.7.0 or
  newer. Moving an existing PC over keeps every
  entity_id, its history and long-term statistics. See its
  [installation steps](https://github.com/mhoogenbosch/teams-ha-link-ha#installation).
- 📡 **Without the integration** the app still works on its own: with **Create the entities
  with MQTT discovery** on (setting `ha_discovery`, on by default) it announces its
  entities through MQTT Discovery, and they appear under the MQTT integration. The
  integration takes over from there when you accept its repair, which asks the app (with
  your OK on the PC) to turn that setting off.

- 📦 One portable `.exe` per architecture (x64 and ARM64). Windows 10 22H2 and Windows 11.
- 👤 **No admin rights needed, ever.** Everything stays under your own user account.
- 🔒 No cloud, no Microsoft account access, no message content. Only the derived state
  leaves the PC, and only to your own MQTT broker.
- 🔄 **Automatic updates, only signed releases.** The installed app updates itself, never
  during a meeting or call, and only installs an exe signed with the project's own
  certificate (checksum, Windows signature check, pinned signer, architecture, version,
  product name) from an immutable release, and puts the previous version back if the new
  one does not start. A ready update waits for a quiet moment, or you click **Install now**.
  You can choose to be asked first, or to turn it off. With the companion integration,
  Home Assistant's update entity can ask the app to look now; it never installs by itself
  (a quiet moment or your **Install** still decides). The update check is one anonymous
  request a day to the GitHub API; its User-Agent holds only the app name and version, no
  user or PC data, and there is no telemetry. Coming from 0.2.1 or older? Install 0.2.2 once
  by hand; from then on updates arrive by themselves.
- 🦀 100% Rust, MIT licence.

📖 Get started with the manual: [English](docs/manual.en.md) · [Nederlands](docs/handleiding.nl.md).
🏠 The Home Assistant side: [Teams HA Link integration](https://github.com/mhoogenbosch/teams-ha-link-ha).

📜 Changes: [CHANGELOG.md](CHANGELOG.md). 🔒 Security: [SECURITY.md](SECURITY.md).
🤝 Contributing: [CONTRIBUTING.md](CONTRIBUTING.md).

<a id="signed-releases"></a>

### 🔏 Signed releases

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

<a id="nederlands"></a>

## 🌷 Nederlands

Teams HA Link is een kleine Windows-app in het systeemvak die je Microsoft Teams-status
naar Home Assistant stuurt. De app leest de eigen logbestanden van Teams en een paar
Windows-signalen, en publiceert de status naar **je eigen MQTT-broker**. Home Assistant
haalt hem daar op: aanwezigheid, in een vergadering, microfoon gedempt in Teams, camera aan,
waar het geluid van gesprekken uit komt (headset of speakers), minuten sinds je laatste
invoer (toetsenbord, muis, aanraking of pen), of je je scherm deelt in Teams, hoeveel
beeldschermen actief zijn, of de pc op netstroom draait, en
statistieken over je vergadertijd. Vanuit Home Assistant kun je ook de
Windows-microfoon dempen, een melding op de pc laten verschijnen en een camerapopup met een
grote foto tonen (bijvoorbeeld de deurbel).

🔗 **Zo hangt het samen:** Teams HA Link op de pc → je MQTT-broker (bijvoorbeeld Mosquitto) →
de [integratie Teams HA Link](https://github.com/mhoogenbosch/teams-ha-link-ha) in Home Assistant. Tussen app en broker gaat het altijd
via MQTT.

- 🧩 **Aanbevolen: de companion-integratie** [`teams_ha_link`](https://github.com/mhoogenbosch/teams-ha-link-ha), te installeren via de Marketplace
  (als custom repository). Die vindt elke pc vanzelf en beheert, met app 0.2.0 of nieuwer
  en integratie 0.2.0 of nieuwer, de entiteiten van die pc: één apparaat per pc, met
  updatecontrole, reparatiemeldingen, triggers voor automatiseringen, een sensor "in een
  vergadering op een van je apparaten" per persoon, meldingen met camerabeeld en knoppen, en
  camerapopups (een venster met een grote foto dat nooit de focus pakt, en niet verschijnt
  terwijl je je scherm deelt, als de pc vergrendeld is, of tijdens een focussessie of een app op volledig scherm; met tot drie knoppen, en een klik kan een pagina van je Home
  Assistant openen, in de browser of in Home Assistant geïnstalleerd als app in Edge; de foto kan ongeveer elke seconde verversen). De camerapopup,
  de sensoren Audio output, Idle minutes en Screen sharing, en de knop **Installeren** van de
  update-entiteit vragen app 0.3.2 of nieuwer en integratie 0.4.0 of nieuwer. De knoppen, de pagina en de
  verversende foto van een camerapopup, en de sensoren Displays, External display en On AC
  power vragen app 0.5.0 of nieuwer en integratie 0.6.0 of nieuwer. Die pagina openen in Home
  Assistant als geïnstalleerde app in Edge vraagt app 0.6.0 of nieuwer, en geen nieuwere integratie.
  Een knop die de popup open laat en toont of het gelukt is, vraagt app 0.7.1 en integratie 0.7.0
  of nieuwer.
  Bij het overzetten van een bestaande pc blijven alle entity_id's, de geschiedenis en de
  langetermijnstatistiek behouden.
- 📡 **Zonder de integratie** werkt de app ook: met **Entiteiten aanmaken met MQTT-discovery**
  aan (instelling `ha_discovery`, standaard aan) meldt hij zijn entiteiten via MQTT
  Discovery, en die verschijnen bij de MQTT-integratie. De integratie neemt het daarna over
  als je haar reparatiemelding accepteert; die vraagt de app (na jouw akkoord op de pc) die
  instelling uit te zetten.

🔒 Je hebt **geen beheerdersrechten** nodig. Alles blijft onder je eigen gebruikersaccount,
en er gaat niets naar de cloud: alleen de status, en alleen naar je eigen MQTT-broker.

🔄 De geïnstalleerde app **werkt zichzelf bij**, nooit tijdens een vergadering of gesprek, en
installeert alleen een exe die met het eigen certificaat van het project is ondertekend. Je
kunt ook kiezen voor eerst vragen, of het uitzetten. Met de companion-integratie kan de
update-entiteit in Home Assistant de app vragen nu te kijken; installeren gebeurt dan nog
steeds pas op een rustig moment of na jouw **Installeren**. Voor de controle vraagt de app eens per dag
anoniem aan de GitHub-API of er een nieuwe versie is; de User-Agent bevat alleen de naam en
versie van de app, geen gebruikers- of pc-gegevens, en er is geen telemetrie. Heb je 0.2.1
of ouder? Installeer 0.2.2 één keer met de hand; daarna komen updates vanzelf.

📖 Lees de [handleiding](docs/handleiding.nl.md) om te beginnen.

🔏 De exe's zijn digitaal ondertekend door "Open Source Developer Bernardus M. Hoogenbosch"
(Certum); de vingerafdruk van het certificaat staat hierboven en in
[docs/CODESIGNING.md](docs/CODESIGNING.md).

---

Teams HA Link is not affiliated with, endorsed by or sponsored by Microsoft.
"Microsoft Teams" is a trademark of Microsoft Corporation.

The icon and logo are original artwork made for this project and are released under the
same MIT licence as the code.

