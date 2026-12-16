# Wijzigingen

Alle belangrijke wijzigingen in Teams HA Link. Engelse versie: [CHANGELOG.md](CHANGELOG.md).

<!-- next-release -->

## v0.1.0 — 2026-12-16

**In het kort:** Eerste versie: je Microsoft Teams-status in Home Assistant, via een kleine app in het systeemvak die geen beheerdersrechten nodig heeft.

### ✨ Nieuw

- Home Assistant laat je Teams-status zien, of je in een vergadering zit, of je in Teams gedempt bent en of je camera aan staat. De app leest alleen de eigen logbestanden van Teams en het vergadervenster, en bewaart niets anders dan de status.
- Home Assistant ziet ook wanneer een app je microfoon of camera gebruikt en wanneer je scherm vergrendeld is.
- Vanuit Home Assistant kun je de Windows-microfoon dempen en een melding op de pc laten verschijnen. De tekst van een melding verschijnt altijd als platte tekst, en niets wat via MQTT binnenkomt wordt ooit geopend of uitgevoerd.
- Vergaderminuten en aantal vergaderingen voor vandaag, gisteren, deze week, vorige week en in totaal, geteld op de pc, ook als Home Assistant onbereikbaar is. De laatste 400 dagen blijven op de pc bewaard, en de klok verzetten of zomertijd verandert niets aan de getallen.
- Verbindt via MQTT 5 (of 3.1.1) over TCP, TLS of WebSockets, en kan alleen op je thuisnetwerk verbinding maken, herkend aan je router.
- Een app in het systeemvak, in het Nederlands en Engels, met een statusvenster, instellingen die zichzelf opslaan (verbindingsgegevens zodra je ze bevestigt), licht en donker thema en starten met Windows. Eén los bestand voor x64 en één voor ARM64, en de app heeft nooit beheerdersrechten nodig.

### 🔒 Beveiliging

- Je MQTT-wachtwoord wordt versleuteld bewaard, alleen voor jouw Windows-account, en TLS-certificaten worden altijd gecontroleerd, tenzij je zelf een zelfondertekend certificaat toestaat.
- De app waarschuwt als je MQTT-login onversleuteld over de lijn zou gaan, negeert verouderde (retained) opdrachten en beperkt hoe vaak Home Assistant de microfoon kan dempen of een melding kan tonen. Ook laadt de app geen DLL's uit de map waar de exe staat.

