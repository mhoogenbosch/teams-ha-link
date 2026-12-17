# Wijzigingen

Alle belangrijke wijzigingen in Teams HA Link. Engelse versie: [CHANGELOG.md](CHANGELOG.md).

<!-- next-release -->

## v0.1.1 — 2026-12-17

**In het kort:** Installeren voor deze gebruiker, een onthouden brokercertificaat en een verharde release-build, plus verbeteringen uit een onafhankelijke beveiligingsreview.

### ⚠️ Let op

- Om bij te werken sluit je eerst de draaiende app af via het pictogram in het systeemvak, start je de nieuwe exe en klik je op Installeren voor deze gebruiker. Een nieuwe versie die je start terwijl de oude nog draait, haalt alleen het oude venster naar voren. De handleiding heeft een nieuw onderdeel Bijwerken met deze stappen, en zegt waar de installatieknop staat na Niet meer vragen: op het tabblad Over.

### ✨ Nieuw

- De app kan zichzelf nu installeren voor de huidige gebruiker, zonder beheerdersrechten. Installeren voor deze gebruiker kopieert de gecontroleerde app naar %LOCALAPPDATA%\Programs\TeamsHaLink, verplaatst de snelkoppeling en de autostart daarheen en biedt aan de download te verwijderen. App-gegevens verwijderen ruimt nu ook de geïnstalleerde kopie op, en een autostart die naar een verdwenen bestand wijst, is te herstellen.

### 👍 Verbeterd

- De app waarschuwt nu als een andere pc hetzelfde apparaat-id gebruikt. Elke installatie zet een willekeurig id in zijn info-topic en merkt het als daar na zijn eigen id een ander id verschijnt; een restant van opnieuw installeren op dezelfde pc telt niet. App-gegevens verwijderen wist nu ook het info-topic en de discovery-configuraties op de broker, zodat Home Assistant het apparaat verwijdert.
- Na het installeren, en bij App-gegevens verwijderen, biedt de app aan oudere kopieën van zichzelf uit de installatiemap te verwijderen. Alleen teams-ha-link*.exe-bestanden waarvan de versie-informatie Teams HA Link zegt en die niet draaien, staan in de lijst; andere bestanden blijven altijd staan.
- De automatische lay-outcontrole tekent nu het echte instellingenformulier en het tabblad Over, in plaats van een kopie. Elke kaart, de optionele verbindingsregels en de langste opslagmelding worden gecontroleerd bij het kleinste venster, zodat een lay-outwijziging die tekst buiten het venster duwt vóór een release opvalt.
- Zonder TLS toont de app nu één waarschuwing in plaats van maximaal drie, met de ernstigste reden bovenaan. Een brokernaam die alleen naar privéadressen verwijst, zoals een lokale naam voor je thuisserver, telt niet meer als een broker op internet.

### 🐛 Opgelost

- Na een netwerkwissel verbindt de app meteen opnieuw, ook als hij na herhaalde verbrekingen minutenlang aan het wachten was. Tijdelijke bestanden van een onderbroken opslag ruimt de app nu bij het starten op. Een dag van 25 uur aan het eind van de zomertijd wordt bij het laden van de statistieken niet meer ingekort tot 24 uur.
- De status van de Teams-microfoon knippert niet meer als Teams traag antwoordt, en begint een nieuw gesprek niet meer met de waarde van het vorige. Bij een traag antwoord blijft de laatst bekende status tot 30 seconden staan. Een antwoord dat pas na het einde van een gesprek binnenkomt, wordt weggegooid.

### 🔒 Beveiliging

- Downloads van een release hebben nu een ondertekende herkomstverklaring, zodat je kunt controleren dat een exe door de release-workflow van deze repository is gebouwd. Controleer een download met gh attestation verify <bestand> -R mhoogenbosch/teams-ha-link. De exe bevat geen bouwtijdstempel en geen mapnamen van de bouwmachine meer, waardoor een nieuwe build van dezelfde broncode dichter bij hetzelfde bestand komt; een ander runner-image of een andere versie van MSVC of de Windows SDK kan het nog veranderen.
- Een ander programma dat de vergrendeling voor één exemplaar vasthoudt, kan het starten van de app nu in de meeste gevallen niet meer blokkeren. Een tweede start wijkt nu alleen als de draaiende app antwoordt; anders start de app gewoon en schrijft hij een waarschuwing in het logboek. Voor de compatibiliteit met v0.1.0 telt één geval nog als draaiende app; dat geval verdwijnt in een latere versie.
- Met Zelfondertekend certificaat toestaan onthoudt de app nu het certificaat van de broker en weigert hij een ander certificaat tot je dat vertrouwt. Bij Instellingen staat de SHA-256-vingerafdruk, zodat je die één keer kunt controleren; een certificaat dat de gewone CA-controle doorstaat, onthoudt de app ook, zodat een zelfondertekend certificaat dat later opduikt wordt geweigerd. Een gewijzigd certificaat meldt de app op het tabblad Status, met een knop bij Instellingen om het te vertrouwen.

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

