# Wijzigingen

Alle belangrijke wijzigingen in Teams HA Link. Engelse versie: [CHANGELOG.md](CHANGELOG.md).

<!-- next-release -->

## v0.7.3 — 2027-01-02

**In het kort:** Een klik op een melding die te laat aankomt, telt niet meer, als je automatisering via de integratie Teams HA Link werkt; [werk die daarvoor bij naar versie 0.7.1](https://github.com/mhoogenbosch/teams-ha-link-ha/releases/tag/v0.7.1). Ook zijn twee kleine problemen met het venster opgelost. Je instellingen en alles wat al werkte, blijven zoals ze zijn.

### 🐛 Opgelost

- Een oude melding dat opslaan mislukte blijft niet meer staan nadat de instellingen alsnog zijn opgeslagen. Dat gebeurde als de app later zelf opsloeg, bijvoorbeeld bij een wijziging door Home Assistant. (#152)
- Een venster dat je versleept vlak nadat Windows het grafische stuurprogramma herstartte, blijft waar je het neerzet. Het kon tot een minuut na de herstart terugspringen naar de oude plek. (#152)

### 🔒 Beveiliging

- Een klik op een melding die meer dan 10 seconden te laat bij Home Assistant aankomt, bijvoorbeeld na een netwerkstoring, telt niet meer, maar alleen met integratie 0.7.1 of nieuwer en een automatisering die via die integratie werkt. De automatisering krijgt dan het antwoord too_late zonder knop, dus als die op de knop controleert, gaat de deur niet open; hoe lang je wacht voordat je klikt maakt niet uit, ook niet in het meldingencentrum. Een automatisering die het MQTT-antwoord zelf leest, is niet beschermd en moet de tijden zelf vergelijken, zoals de [handleiding](https://github.com/mhoogenbosch/teams-ha-link/blob/v0.7.3/docs/handleiding.nl.md#een-melding-met-een-afbeelding-en-knoppen) uitlegt. (#151)

## v0.7.2 — 2027-01-01

**In het kort:** Het venster houdt zijn grootte als Windows het grafische stuurprogramma herstart, en Video on leest nu ook de cameraknop in Teams. Dat kan helpen als je een virtuele camera gebruikt, maar met een echte is het nog niet geprobeerd. Je instellingen blijven zoals ze zijn, en deze versie werkt met dezelfde integratie Teams HA Link als app 0.7.1.

### 👍 Verbeterd

- Video on leest nu ook de cameraknop in het Teams-venster, wat kan helpen bij een virtuele camera die Windows niet meldt (#125). De Nederlandse opschriften van die knop zijn gemeten in Teams; de Engelse opschriften en een echte virtuele camera zijn nog niet geprobeerd. Herkent de app de knop niet, dan werkt de sensor zoals voorheen. (#129)

### 🐛 Opgelost

- Het venster houdt zijn grootte als Windows het grafische stuurprogramma herstart. Op een scherm met een schaal boven 100%, bijvoorbeeld 150%, kon het na elke herstart kleiner terugkomen. (#149)

## v0.7.1 — 2027-01-01

**In het kort:** Een knop in een camerapopup kan de popup nu open laten en tonen of het gelukt is, en een klik in een camerapopup die te laat aankomt, telt niet meer. Gebruik je de integratie Teams HA Link, [werk die dan eerst bij naar versie 0.7.0](https://github.com/mhoogenbosch/teams-ha-link-ha/releases/tag/v0.7.0): beide vragen die versie. Je instellingen en alles wat al werkte blijven zoals ze zijn. Versie 0.7.0 van de app is overgeslagen en nooit uitgebracht.

### ✨ Nieuw

- Een knop in een camerapopup kan de popup open laten en tonen of het gelukt is, bijvoorbeeld Geopend of Mislukt nadat je de deur opent. Antwoordt Home Assistant niet op tijd, dan zegt de knop dat. Dit vraagt integratie 0.7.0 of nieuwer en de optie keep_open op de knop; in de [handleiding](https://github.com/mhoogenbosch/teams-ha-link/blob/v0.7.1/docs/handleiding.nl.md#een-knop-die-de-popup-open-laat) staat een voorbeeld. (#142)

### 🐛 Opgelost

- De app blijft nu ook draaien als het grafische stuurprogramma herstart net terwijl het venster van grootte verandert. Voorheen kon de app dan zonder melding stoppen. Een venster dat je zelf opent tijdens zo'n herstart komt nu ook naar voren. (#141, #147)

### 🔒 Beveiliging

- Een klik in een camerapopup die meer dan 10 seconden te laat bij Home Assistant aankomt, bijvoorbeeld na een netwerkstoring, telt niet meer, dus hij opent geen deur meer. Opent de knop ook een pagina, dan gaat die nog wel open, omdat de app dat zelf doet bij de klik. Dit vraagt integratie 0.7.0 of nieuwer; een popup die open blijft, zegt dan Mislukt. (#144)

## v0.6.1 — 2026-12-31

**In het kort:** Deze versie lost een paar problemen op en heeft geen nieuwe functies: als Windows het grafische stuurprogramma herstart, bouwt de app nu normaal gesproken zijn venster opnieuw op in plaats van te stoppen, en de balk onderaan toont alleen nog een knop als die iets doet. Gebruik je Zelfondertekend certificaat toestaan, dan is de app strenger in twee zeldzame gevallen waarin hij zonder vraag een nieuw certificaat kon vertrouwen. Je instellingen blijven zoals ze zijn, en de integratie Teams HA Link hoeft niet te worden bijgewerkt.

### 👍 Verbeterd

- De balk onderaan het venster toont alleen nog een knop als die iets doet, dus Opslaan staat er niet meer als alles al is opgeslagen. Mislukt het opslaan, dan zegt de balk dat nu en heet de knop Opnieuw proberen. Moet een veld bij Verbinding verbeterd worden, dan staat op de andere onderdelen alleen Naar Verbinding in de balk. (#136)

### 🐛 Opgelost

- De app blijft nu normaal gesproken draaien als Windows het grafische stuurprogramma herstart, bijvoorbeeld tijdens een update daarvan. Voorheen stopte de app en zag Home Assistant de pc offline tot je hem weer startte. Nu wordt alleen het venster opnieuw opgebouwd, op dezelfde plek, en lopen Teams en de verbinding met Home Assistant door; in zeldzame gevallen, of als het stuurprogramma blijft uitvallen, kan de app nog steeds stoppen. (#135)
- Een verkeerd pad bij CA-certificaat houdt het opslaan niet meer tegen als de verbinding geen TLS gebruikt en het veld verborgen is. Het pad blijft bewaard. Terug op TLS of WSS staat het veld er weer met de fout, en de overstap naar TLS wordt pas opgeslagen als het klopt of leeg is. (#136)

### 🔒 Beveiliging

- Met Zelfondertekend certificaat toestaan aan zorgt een beschadigde bewaarde vingerafdruk er niet meer voor dat de app na het wijzigen van een instelling het eerste certificaat vertrouwt dat hij ziet. De app blijft weigeren, zegt dat de bewaarde vingerafdruk beschadigd is en toont die van de broker, zodat je hem kunt vergelijken en zelf vertrouwen; doorstaat het certificaat van de broker de gewone controle, dan verbindt de app en wis je de beschadigde vingerafdruk met een knop bij Geavanceerd. Dit kon alleen als het instellingenbestand beschadigd was of met de hand was aangepast. (#137)
- Met Zelfondertekend certificaat toestaan aan zorgt een instelling wijzigen of afsluiten op het moment dat de app het certificaat van de broker voor het eerst vertrouwt, er niet meer voor dat hij nog een keer het eerste certificaat vertrouwt. De app houdt de net geleerde vingerafdruk nu vast. Een andere broker, of de optie uit- en weer aanzetten, vergeet hem nog steeds. (#138)

## v0.6.0 — 2026-12-31

**In het kort:** Een pagina uit een camerapopup kan nu openen in Home Assistant als geïnstalleerde app in Microsoft Edge, als je dat aanzet bij Verbinding. Voor zover wij weten beschrijft Microsoft deze manier om een app te openen nergens, dus een latere versie van Edge kan dit veranderen; openen pagina's niet goed meer, zet de instelling dan uit. Laat je de instelling uit, dan verandert er niets, en de integratie Teams HA Link hoeft niet te worden bijgewerkt.

### ✨ Nieuw

- Pagina's uit een camerapopup kunnen openen in Home Assistant als geïnstalleerde app in Microsoft Edge, in plaats van in een browsertabblad. Zet bij Verbinding Open pagina's in de Home Assistant-app aan; standaard staat dit uit. Elke klik opent een nieuw venster, en wordt de app niet gevonden, dan opent de pagina in je browser. (#133)

## v0.5.0 — 2026-12-29

**In het kort:** Een camerapopup kan nu knoppen hebben, een pagina van je Home Assistant openen en zijn foto verversen, en er zijn nieuwe sensoren voor je beeldschermen en netstroom. Gebruik je de integratie Teams HA Link, werk die dan eerst bij naar versie 0.6.0: die versie is nodig voor de nieuwe popupfuncties en de nieuwe sensoren. Om pagina's te openen vul je bij Verbinding het adres van je Home Assistant in; standaard is het leeg en dan opent er niets. Je instellingen en alles wat al werkte blijven zoals ze zijn.

### ✨ Nieuw

- Een camerapopup kan tot drie knoppen hebben, en een klik kan een pagina van je Home Assistant openen in de browser. Een knop kan om een tweede klik vragen, en Home Assistant krijgt de knop die je koos. Pagina's openen alleen op het adres van Home Assistant dat je op deze pc invult (onderdeel Verbinding), dat standaard leeg is en nooit naar de broker gaat. (#126)
- Nieuwe sensoren: hoeveel beeldschermen actief zijn, of er een extern beeldscherm is aangesloten, en netstroom of accu. Wat Windows niet zegt is onbekend; via Extern bureaublad kan dat gebeuren. Alleen een getal en aan of uit gaan naar je broker, nooit de naam van een beeldscherm. (#127)
- De foto van een camerapopup kan ongeveer elke seconde verversen zolang de popup open is. Staat standaard uit; je zet het aan in de actie in Home Assistant. Het is een trage diavoorstelling, geen video, en verandert verder niets aan de popup. (#128)

## v0.4.0 — 2026-12-28

**In het kort:** Het venster heeft een nieuwe indeling met een menu; je instellingen blijven zoals ze zijn en in Home Assistant verandert er niets.

### 👍 Verbeterd

- Het venster heeft een nieuwe indeling: een menu met Overzicht, Sensoren, Meldingen, Verbinding, Algemeen en Over, met de verbindingsstatus altijd in beeld. Het Overzicht vertelt je toestand in één zin, toont elk probleem met een knop naar de plek waar je het oplost, en je vergadertijd van de laatste 14 dagen als staven; Sensoren toont de waarde die Home Assistant nu krijgt, met een schakelaar waar je hem kunt uitzetten. Bij Verbinding staan de zeldzame opties ingeklapt onder Geavanceerd, op Windows gebruikt de app het lettertype Segoe UI van je pc, en de hulpteksten zijn kort met de details in de handleiding. (#121)
- De app gebruikt nu nieuwere versies van de bibliotheken tokio, zune-jpeg en tray-icon.

### 🐛 Opgelost

- De schuifbalk valt niet meer over de schakelaars, knoppen met een lange tekst blijven binnen het venster en foutmeldingen bij het installeren zijn in jouw taal. Een pagina houdt rechts ruimte vrij voor de schuifbalk, zodat er niets verspringt als hij verschijnt. Lukt het installeren of het verwijderen van de download niet, dan legt de app in het Nederlands of Engels uit waarom, met de melding van Windows erachter. (#122)
- Een foto die de app niet kan lezen stopt de app niet meer: alleen die foto bij een melding of camerapopup wordt geweigerd. Eerst stopte de hele app als één ontvangen foto een fout in de beeldlezer raakte, en zag Home Assistant hem offline gaan. Nu weigert de app die foto, schrijft een waarschuwing in het logboek en draait door; elke andere fout stopt de app zoals voorheen. (#123)

<details><summary>Onder de motorkap: 2 afhankelijkheden bijgewerkt</summary>

- Bump tray-icon from 0.28.0 to 0.29.0 (#120)
- Bump the cargo-minor-patch group with 2 updates (#119)

</details>

## v0.3.2 — 2026-12-27

**In het kort:** v0.3.0 en v0.3.1 zijn nooit uitgebracht (een handtest van de concept-release van v0.3.0 vond dat Screen sharing niet meer uit ging; de releasecontrole van v0.3.1 stopte op een nieuwe beveiligingsmelding voor een afhankelijkheid die alleen onder Linux bestaat en niet in de Windows-app zit); alles daaruit zit in 0.3.2, samen met die oplossing. Nieuw voor Home Assistant: sensoren voor waar het geluid van gesprekken heen gaat, je inactieve minuten en scherm delen in Teams, een camerapopup met een grote foto, en de update-entiteit van de integratie kan de app nu vragen naar een update te kijken; met de integratie Teams HA Link vraagt dit versie 0.4.0 of nieuwer.

### ✨ Nieuw

- Met de companion-integratie (0.4.0 of nieuwer) kan de update-entiteit van de app in Home Assistant de geïnstalleerde app vragen nu naar een update te kijken; installeren doet hij nooit uit zichzelf: een gevonden update wacht nog steeds op een rustig moment, of bij Eerst vragen verschijnt de vraag op de pc. Staat Updates op Niet zoeken, dan wordt het verzoek geweigerd, en is de app al aan het zoeken, downloaden of installeren, dan antwoordt hij meteen dat hij bezig is. Home Assistant stuurt geen downloadadres of bestand mee: de app kijkt zelf bij GitHub en controleert de download precies zoals voorheen. (#103)
- Nieuwe sensor Audio output (audio-uitvoer): headset, speakers of anders, van je standaard communicatie-afspeelapparaat, zodat Home Assistant bijvoorbeeld de kantoorspeakers alleen zachter zet als een gesprek uit de speakers van de pc komt. Een beeldscherm of tv via HDMI of DisplayPort telt als speakers, en de naam van het apparaat gaat alleen mee als attribuut als je Naam van het geluidsapparaat naar Home Assistant sturen bij Instellingen aanzet (standaard uit). De app leest alleen het soort en de naam van het apparaat, nooit geluid. (#106)
- Nieuwe sensor Idle minutes (inactieve minuten): de hele minuten sinds je laatste invoer met toetsenbord, muis, aanraking of pen, zodat Home Assistant weet of je achter de pc zit, bijvoorbeeld om de bureaulamp uit te zetten na tien stille minuten buiten een vergadering. De app vraagt Windows alleen wanneer de laatste invoer was (GetLastInputInfo), zonder hooks en zonder ooit te zien welke toets of knop het was; na ongeveer 49,7 dagen zonder invoer (71581 minuten) begint hij weer bij 0. Hij staat standaard aan; zet Inactieve minuten naar Home Assistant sturen bij Instellingen uit en de entiteit verdwijnt (weg met MQTT-discovery, onbeschikbaar met de companion-integratie). (#108)
- Nieuwe sensor Screen sharing (scherm delen), en terwijl je in Teams je scherm deelt houdt de app meldingen van Home Assistant tegen, zodat een deurbelfoto niet in een vergadering verschijnt (een zo goed mogelijke poging, geen garantie). De app leest alleen of Teams de knop Delen stoppen toont, nooit het scherm; delen vanuit andere apps ziet hij niet, een net begonnen deelsessie kan tot ongeveer 15 seconden onopgemerkt blijven, en als de app het niet weet, wordt de melding getoond. Bij Meldingen tijdens delen kies je daarna tonen (als nog actueel) of weggooien; is een deelsessie eenmaal gezien, dan blijven meldingen tegengehouden tot Teams 5 seconden laat zien dat hij voorbij is, en een melding met knoppen die niet getoond wordt, antwoordt suppressed. (#109)
- Home Assistant kan een camerapopup op de pc tonen: een venster met een grote foto (bijvoorbeeld de deurbel) rechtsonder dat nooit de focus pakt en sluit na zijn tijd of met een klik. Hij verschijnt niet terwijl je in Teams je scherm deelt (voor zover de app dat ziet), als de pc vergrendeld is, of tijdens een focussessie of een app op volledig scherm, en je kunt hem ook tijdens gesprekken weghouden; de foto blijft alleen in het geheugen. Met de companion-integratie is dit de actie teams_ha_link.show_popup (integratie 0.4.0 of nieuwer), met een breedte die je zelf kiest van 240 tot 1600 pixels. (#110)

### 🐛 Opgelost

- Als een update wordt teruggedraaid omdat de draaiende app niet op tijd stopte (er stond een menu of venster van open), blijft die app nu gewoon draaien, hoe lang het menu of venster ook open blijft, en gaat zijn venster open als je de app intussen startte. Voorheen draaide er geen kopie meer als het menu of venster langer dan 30 minuten openstond. Stopt de app 3 keer niet voor dezelfde update, dan zegt een melding dat en wordt die versie niet meer vanzelf geïnstalleerd. (#102)
- De app herkent nu de microfoonknop van de nieuwe Teams in het Nederlands (Microfoon dempen, Microfoon niet meer dempen) en het Engelse Mute mic / Unmute mic, zodat Screen sharing weer uit gaat als je stopt met delen en aan het begin van een vergadering niet meer onbekend is. Met die opschriften werd de knop niet begrepen, dus kon ook Teams microphone muted niet uit het Teams-venster gelezen worden: die kwam alleen uit het Teams-logboek, of stond op niet gedempt zolang de microfoon open was. Als de knop tijdens een gesprek niet herkend wordt, meldt het logboek dat nu één keer per gesprek, met alleen het aantal bekeken vensters en knoppen. (#115)

## v0.2.2 — 2026-12-24

**In het kort:** De geïnstalleerde app houdt zichzelf nu bij met ondertekende releases, op een moment dat je niet in een vergadering of gesprek zit; heb je 0.2.1 of ouder, installeer deze versie dan één keer met de hand.

### ⚠️ Let op

- Vanaf deze versie vraagt de app eens per dag anoniem aan GitHub of er een nieuwe versie is; kies Instellingen → Updates → Niet zoeken als je dat niet wilt. Versie 0.2.1 en ouder kunnen zichzelf niet bijwerken, dus installeer 0.2.2 één keer met de hand (sluit de app af via het systeemvak en start de nieuwe exe); daarna komen updates vanzelf. (#93)

### ✨ Nieuw

- De geïnstalleerde app werkt zichzelf nu bij: eens per dag kijkt hij op GitHub naar een nieuwe release, en installeert die als je niet in een vergadering of gesprek zit en je camera en microfoon vrij zijn. Dit staat standaard aan; onder Instellingen → Updates kies je ook Eerst vragen of Niet zoeken, en Nu installeren (tabblad Over of menu in het systeemvak) installeert een klaarstaande update meteen. Alleen een exe die met het eigen certificaat van het project is ondertekend en uit een onveranderlijke GitHub-release komt wordt geïnstalleerd, en start de nieuwe versie niet binnen 30 seconden volledig, dan komt de vorige vanzelf terug; de vervangen versie blijft altijd bewaard als teams-ha-link.previous.exe. (#93)

### 👍 Verbeterd

- De app gebruikt nu versie 0.101 van de Windows-API-koppeling waarmee hij gebouwd wordt.
- De README en de handleiding leggen nu uit hoe de app, je MQTT-broker en de integratie Teams HA Link voor Home Assistant samenhangen, en raden die integratie aan.

### 🐛 Opgelost

- Met MQTT 5 noteert de app een bericht van de broker met een te lang of onleesbaar topic nu in het logboek, zoals dat met MQTT 3.1.1 al gebeurde. De logregel noemt alleen het soort probleem, nooit het topic zelf, en gebruikt dezelfde begrenzing als andere genegeerde berichten.

### 🔒 Beveiliging

- Een programma in een sandbox kan de signalen waarmee de app zijn open venster naar voren haalt niet meer overnemen door ze vóór de start van de app aan te maken. De app negeert die signalen dan en noteert dat in het logboek; een tweede start opent dan een tweede exemplaar in plaats van door dat programma beantwoord te worden.
- De objecten die ervoor zorgen dat de app maar één keer draait, staan nu in een eigen Windows-naamruimte die alleen je eigen account kan aanmaken, zodat een programma in een sandbox of een andere gebruiker ze niet meer vóór de start van de app kan bezetten, en ook niet kan openen terwijl hij draait. Oudere versies gebruiken de oude namen; de app vindt een draaiende oudere versie nog steeds, en andersom. Het logboek zegt nu bij elke start hoe de app besloot dat hij het enige exemplaar is, en meldt (hooguit eens per 10 seconden) wanneer een andere start om het venster vroeg; draaien er ooit twee exemplaren tegelijk, dan staat in het hoofdstuk Problemen oplossen van de handleiding wat je doet.

## v0.2.1 — 2026-12-22

**In het kort:** Een beveiligingsupdate: een stroom meldings- of instellingsverzoeken via MQTT gooit de app nu weg voordat hij ze leest, en die kan het logboek niet meer volschrijven.

### 🐛 Opgelost

- Een stroom te grote of opgeslagen (retained) commandoberichten via de broker kan geen oudere regels meer uit het logboek duwen. De app noteert zulke berichten nu in het logboek met dezelfde begrenzing als andere genegeerde berichten, en opgeslagen commando's tellen niet meer mee voor de limiet van live verzoeken.

### 🔒 Beveiliging

- Een stroom meldings- of instellingsverzoeken via de broker gooit de app nu weg voordat hij ze leest, zodat die hem niet meer bezig kan houden. Gewoon gebruik vanuit Home Assistant, zoals een paar meldingen tegelijk, merkt hier niets van; verzoeken boven de limiet krijgen geen antwoord en worden in het logboek geteld.

## v0.2.0 — 2026-12-21

**In het kort:** Home Assistant kan nu meldingen met een afbeelding en knoppen sturen en vragen om MQTT-discovery uit te zetten, zodat de integratie Teams HA Link de entiteiten kan overnemen; camera- en microfoonherkenning werkt weer op recente Windows-builds.

### ⚠️ Let op

- De nieuwe optie waarmee Home Assistant MQTT-discovery aan of uit kan zetten staat standaard aan, ook na een update. Verder kan hij niets wijzigen, en elke wijziging wacht op jouw Toestaan in een melding op de pc. Wil je alle wijzigingen weigeren, zet dan "Home Assistant mag MQTT-discovery aan- of uitzetten" uit bij Instellingen, Home Assistant, of klik in de vraag op Niet meer vragen.

### ✨ Nieuw

- Home Assistant kan nu vragen om MQTT-discovery uit of aan te zetten, zodat de integratie Teams HA Link de entiteiten kan overnemen. Elke wijziging wacht op jouw Toestaan in een melding op de pc, en met Niet meer vragen of een optie bij Instellingen weiger je alle wijzigingen. Thuisnetwerken, broker-, wachtwoord- en TLS-instellingen zijn zo nooit te lezen of te wijzigen.
- De app publiceert nu sinds wanneer je in een vergadering zit, en of je camera aan staat en je gedempt bent, voor een toekomstige versie van de integratie Teams HA Link. Dit staat op één retained MQTT-topic zolang je vergadert en wordt daarna en bij een nette afsluiting leeggemaakt. Er staat geen titel en er staan geen deelnemers in.
- Home Assistant kan nu een melding met een afbeelding en hooguit drie knoppen sturen, en hoort terug op welke knop je klikte. De afbeelding zit in het bericht zelf en de app toont een eigen schone kopie, dus hij haalt nooit een link op. Een klik stuurt alleen de knop terug naar Home Assistant: er start niets op de pc.
- De app houdt je vergadertijd nu ook per uur bij voor de laatste 14 dagen en stuurt die naar Home Assistant voor de companion-integratie. Daarmee kan de companion-integratie vergaderminuten op het juiste uur in de statistieken van Home Assistant zetten, ook voor dagen waarop de pc niet thuis was. De bestaande sensoren veranderen niet.

### 🐛 Opgelost

- Camera in use, Microphone in use en Video on werken weer op recente Windows-builds zoals 26300, die geen gebruikstijden meer in het privacyregister bijhouden. De app vraagt Windows nu rechtstreeks welke apps een camera gebruiken of geluid opnemen, en gebruikt het register alleen nog als terugval. Kan geen enkele bron het zien, dan staan deze sensoren op onbekend in plaats van een verkeerde "niet in gebruik".
- Camera in use en Video on blijven niet meer aan staan als je tijdens een gesprek een USB- of dockcamera loskoppelt. De app vergeet een camera nu zodra hij is losgekoppeld of de app die hem gebruikte is gesloten, ook als Windows er geen nieuw bericht meer over stuurt.
- Meldingen van Home Assistant verschijnen niet meer naast de vraag of je een instellingswijziging toestaat. De vergadersamenvatting houdt ook haar laatste waarde vast als de vergaderstatus even onbekend is, en een update die niet verstuurd kon worden wordt opnieuw geprobeerd.

## v0.1.4 — 2026-12-20

**In het kort:** De eerste ondertekende release: de exe heeft nu een handtekening van Certum, zodat Windows laat zien wie hem heeft uitgebracht.

### ✨ Nieuw

- Releases zijn ondertekend met een Certum Open Source-certificaat, zodat Windows laat zien wie de exe heeft uitgebracht. De release-notes, de README en SECURITY.md geven de SHA-256 van het certificaat en leggen uit hoe je een download controleert. Ondertekenen gebeurt op de pc van de beheerder, en de ondertekende bestanden krijgen een eigen build-attestatie.

## v0.1.3 — 2026-12-20

**In het kort:** Nieuwe sensoren voor pauzeherinneringen en voor de gezondheid van het Teams-logboek, plus een betrouwbaardere overdracht bij installeren en App-gegevens verwijderen.

### ✨ Nieuw

- Nieuwe sensoren voor de minuten van de huidige vergadering en de minuten sinds de laatste vergadering, bijvoorbeeld voor een pauzeherinnering na vergaderingen achter elkaar. Ze worden elke minuut bijgewerkt en meteen bij het begin of einde van een vergadering, en na een uur zonder vergadering loopt de tijd sinds de laatste in stappen van vijf minuten. Een gesprek korter dan een minuut telt niet als vergadering, en de tijd sinds de laatste vergadering is onbekend tot de eerste en blijft bewaard na een herstart.
- Nieuwe diagnostische sensoren tonen of de app het Teams-logboek nog kan lezen (ok, verouderd, onbekend formaat of niet gevonden), en wanneer hij voor het laatst een herkende regel las. Zo is in Home Assistant te zien wanneer een Teams-update het logboek verandert, terwijl een gesloten of rustige Teams nooit als probleem wordt gemeld. Alleen de tijd van die regel wordt verstuurd, nooit de inhoud.

### 🐛 Opgelost

- Installeren voor deze gebruiker eindigt niet meer zonder draaiende app als de oude kopie traag afsluit. De geïnstalleerde kopie wachtte hooguit 15 seconden op de oude, en stopte als die nog draaide. Hij wacht nu nog tot 90 seconden extra, en is de oude kopie dan nog steeds niet afgesloten, dan meldt hij dat in plaats van zonder iets te zeggen te stoppen.
- App-gegevens verwijderen wacht nu tot de broker heeft bevestigd dat de bewaarde berichten zijn gewist, en meldt het als dat niet voor alle berichten lukte. De app wacht tot twee seconden op de bevestigingen van de broker, zodat wisopdrachten op een trage verbinding niet meer ongemerkt verloren gaan. Ontbreken er een paar of worden ze geweigerd, of is de app ingesteld maar op dat moment niet verbonden, dan vertelt een melding dat je het apparaat zelf in Home Assistant verwijdert.

### 🔒 Beveiliging

- Een brokerverbinding via WebSocket kan de app niet meer laten crashen door heel veel lege berichten tegelijk te sturen. De WebSocket-bibliotheek is bijgewerkt naar ws_stream_tungstenite 0.15.1, die RUSTSEC-2026-0694 oplost.

## v0.1.2 — 2026-12-17

**In het kort:** Installeren voor deze gebruiker laat het venster niet meer vastlopen, de controle op één draaiend exemplaar is niet meer te misleiden door een programma in een sandbox, en App-gegevens verwijderen ruimt de broker vollediger op zonder het apparaat van een andere pc te raken.

### ⚠️ Let op

- Kom je van v0.1.0, sluit die dan af via het systeemvak voordat je v0.1.2 start. v0.1.2 herkent een draaiende v0.1.0 niet meer en zou ernaast starten.

### 👍 Verbeterd

- App-gegevens verwijderen wist nu ook de laatst bekende status van elke entiteit op de broker. Eerder werden alleen de discovery-configuraties, het info-topic en de beschikbaarheid gewist, waardoor de bewaarde statusberichten op de broker bleven staan zonder dat iets ze nog las.

### 🐛 Opgelost

- Download verwijderen meldt niet meer dat het bestand nog in gebruik is als het al gemarkeerd is om te verwijderen. Houdt een ander programma, zoals een virusscanner, de download nog open, dan verwijdert Windows hem zodra dat programma hem sluit. Het aanbod verdwijnt nu gewoon in plaats van een foutmelding te tonen.
- Installeren voor deze gebruiker laat het venster niet meer vastlopen: het draait op de achtergrond en toont een voortgangsbalk met de huidige stap. Zolang het loopt, zijn de installatieknoppen verborgen en zijn App-gegevens verwijderen en Starten met Windows niet beschikbaar, en een fout verschijnt nog steeds als melding. Elke stap komt met zijn duur in het logboek, en een tijdelijke kopie van een onderbroken installatie ruimt de volgende installatie op.
- Na het installeren toont het aanbod om oudere kopieën te verwijderen alleen nog kopieën die echt ouder zijn (of dezelfde versie hebben). Een nieuwere kopie, of een kopie waarvan de versie niet te lezen is, wordt niet meer aangeboden. App-gegevens verwijderen haalt nog steeds alle kopieën weg.
- App-gegevens verwijderen haalt het apparaat van een andere pc met hetzelfde apparaat-id niet meer weg uit Home Assistant. Heeft de app een andere pc met hetzelfde apparaat-id gezien, dan laat hij de gedeelde topics op de broker staan, meldt hij het apparaat alleen offline zoals bij gewoon afsluiten, en zet hij de reden in het logboek.
- Na een netwerkwissel zoekt de app de brokernaam meteen opnieuw op, zodat de waarschuwing over een openbaar netwerk klopt voor het nieuwe netwerk. Eerder werd de uitkomst pas bij de volgende herverbinding vernieuwd, waardoor de waarschuwing na een wissel van netwerk kon blijven staan (of wegblijven).

### 🔒 Beveiliging

- Een ander programma kan het starten van de app niet meer tegenhouden door te doen alsof het een draaiende kopie is, tenzij het als dezelfde gebruiker op hetzelfde integriteitsniveau draait. Een tweede start wijkt nu alleen als de draaiende app echt antwoordt, en een antwoord van een programma op een lager integriteitsniveau, zoals een programma in een sandbox, telt niet mee. Kom je van v0.1.0, die niet kan antwoorden, sluit die dan eerst af via het systeemvak: v0.1.2 herkent een draaiende v0.1.0 niet meer en zou ernaast starten.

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

