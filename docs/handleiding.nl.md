<p align="center"><img src="../assets/logo/logo.png" alt="Teams HA Link" width="360"></p>

# Teams HA Link — handleiding

Teams HA Link is een kleine app die rechtsonder in het systeemvak naast de klok staat. De
app laat in Home Assistant zien wat je in Microsoft Teams doet: zit je in een vergadering,
staat je microfoon uit, is je camera aan? Daar kun je automatiseringen op bouwen. Denk aan
een rode lamp bij de deur van je werkkamer zolang je vergadert, of muziek die vanzelf
pauzeert als er een gesprek begint.

Je hoeft geen programmeur te zijn. Deze handleiding neemt je stap voor stap mee.

## Inhoud

1. [Wat heb je nodig?](#1-wat-heb-je-nodig)
2. [Geen beheerdersrechten nodig](#2-geen-beheerdersrechten-nodig)
3. [Installeren](#3-installeren) (ook [Bijwerken](#bijwerken): automatisch, jouw keuze, terug naar de vorige versie)
4. [Home Assistant klaarzetten](#4-home-assistant-klaarzetten) (ook [De integratie Teams HA Link](#de-integratie-teams-ha-link-aanbevolen))
5. [De eerste verbinding](#5-de-eerste-verbinding)
6. [Alleen thuis: het thuisnetwerk](#6-alleen-thuis-het-thuisnetwerk)
7. [Wat zie je in Home Assistant?](#7-wat-zie-je-in-home-assistant)
8. [Vergaderstatistieken](#8-vergaderstatistieken)
9. [Voorbeeldautomatiseringen](#9-voorbeeldautomatiseringen)
10. [Het venster en het pictogram](#10-het-venster-en-het-pictogram)
11. [Problemen oplossen](#11-problemen-oplossen)
12. [De app verwijderen](#12-de-app-verwijderen)
13. [Privacy](#13-privacy)

## 1. Wat heb je nodig?

- Windows 10 (22H2) of Windows 11. Dat mag een gewone pc zijn (x64) of een ARM-pc, zoals
  een Surface met een Snapdragon-chip.
- De nieuwe Microsoft Teams, dus niet "Teams klassiek".
- Home Assistant met een MQTT-broker. De makkelijkste route is de app (add-on) **Mosquitto
  broker** samen met de integratie **MQTT**.
- Een pc die de broker kan bereiken: op hetzelfde thuisnetwerk, of via een VPN.

## 2. Geen beheerdersrechten nodig

Teams HA Link werkt helemaal als **gewone gebruiker**. De app vraagt nooit om
beheerdersrechten en je krijgt dus ook nooit het Windows-venster "Wilt u toestaan dat deze
app wijzigingen aanbrengt?" te zien. Daarmee is de app geschikt voor een laptop van de zaak
waarop je geen beheerder bent.

Concreet:

- Alles wat de app bewaart, staat in je eigen gebruikersmap
  (`%LOCALAPPDATA%\TeamsHaLink\`) en in jouw deel van het register (`HKCU`).
- Er komt geen service, geen geplande taak, geen stuurprogramma en geen firewallregel bij.
  De app opent ook geen poort waar anderen mee kunnen verbinden: hij maakt alleen zelf
  uitgaande verbindingen: met je MQTT-broker, en eens per dag met GitHub om naar een update
  te kijken (zie [Bijwerken](#bijwerken); dat kun je uitzetten). Dat verzoek bevat geen
  gegevens over jou of je pc, en de app stuurt geen telemetrie.
- Elke functie gebruikt onderdelen van Windows die iedere gebruiker mag gebruiken:

| Functie | Zo werkt het zonder beheerdersrechten |
|---|---|
| Teams-status lezen | Leest de logbestanden van Teams in je eigen gebruikersmap, alleen lezen |
| Microfoon/camera in gebruik | Vraagt Windows welke apps geluid opnemen (de gewone audio-interface) en welke apps een camera gebruiken (het camera-activiteitsrapport van Media Foundation). Alleen als dat niet lukt, leest de app je eigen privacy-instellingen in `HKCU` |
| Windows-microfoon dempen | De gewone volumeregeling van je eigen audioapparaat, net als de volumeschuif |
| Demp- en cameraknop in Teams | UI Automation van Windows (de toegankelijkheidslaag die ook schermlezers gebruiken) op je eigen Teams-venster |
| Meldingen | Gewone Windows-meldingen, via een snelkoppeling in je eigen Startmenu |
| Starten met Windows | Een waarde in je eigen `HKCU\...\Run`, net als bij "Opstart-apps" |
| Thuisnetwerk herkennen | Leest het adres van de router uit de netwerktabel; dat mag iedere gebruiker |
| Wachtwoord bewaren | Windows DPAPI voor jouw eigen account |

Weigert Windows toch iets, bijvoorbeeld door een bedrijfsbeleid? Dan werkt de app door met
wat wel kan en zie je bij **Sensoren** een blok **Beperkte functies**. Om meer rechten
vraagt de app nooit.

## 3. Installeren

Er is geen installatieprogramma: de app is één bestand.

1. Download het juiste bestand van de pagina Releases:
   - `teams-ha-link-x64.exe` voor de meeste pc's (Intel of AMD);
   - `teams-ha-link-arm64.exe` voor ARM-pc's (Snapdragon).

   Weet je het niet zeker? Kijk bij **Instellingen → Systeem → Info**. Bij "Systeemtype"
   staat "x64" of "ARM".
2. Wil je zeker weten dat het bestand niet onderweg is veranderd? Naast elke exe staat
   een `.sha256`-bestand. In PowerShell:
   `Get-FileHash .\teams-ha-link-x64.exe -Algorithm SHA256`. De uitkomst moet gelijk zijn
   aan wat in het `.sha256`-bestand staat.
3. Dubbelklik op de exe. De releases zijn digitaal ondertekend: Windows noemt als uitgever
   "Open Source Developer Bernardus M. Hoogenbosch". Controleren kan met rechts klikken op de
   exe → **Eigenschappen → Digitale handtekeningen**, of met
   `Get-AuthenticodeSignature .\teams-ha-link-x64.exe` (Status `Valid`); zie
   [Code signing](CODESIGNING.md). Een nieuw certificaat heeft bij SmartScreen nog geen
   reputatie, dus Windows kan nog een tijd een blauw venster "Uw pc is beveiligd" tonen: klik
   dan op **Meer informatie → Toch uitvoeren**. Oudere releases (tot en met v0.1.3) zijn niet
   ondertekend.
4. Op het **Overzicht** staat **Installeren voor deze gebruiker**. Klik erop: de app
   kopieert zichzelf naar `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.exe`, laat
   de snelkoppeling in het Startmenu (en **Starten met Windows**, als dat aan stond)
   daarheen wijzen en start opnieuw vanuit die map. Beheerdersrechten zijn niet nodig.
   Tijdens het werk toont een voortgangsbalk de huidige stap; kopiëren kan even duren,
   omdat Windows de nieuwe exe controleert. Gaat er iets mis, dan zie je de reden en komt
   de knop terug. De geïnstalleerde kopie biedt daarna aan het gedownloade bestand te verwijderen. Tussen
   allerlei andere downloads is geen veilige plek om programma's te starten, dus gebruik
   de download liever niet meer. Je kunt ook later installeren met de knop bij
   Over, of kiezen voor **Niet meer vragen**.

Zo gebeurt het kopiëren veilig: de app kopieert alleen zijn eigen draaiende bestand, schrijft
het naar een nieuw tijdelijk bestand in de installatiemap, leest het terug en vergelijkt
grootte en SHA-256 voordat het de geïnstalleerde exe vervangt. Is de installatiemap een
koppeling naar een andere plek, dan weigert de app. Na de overstap wordt niets meer vanuit
de downloadmap gestart, en het gedownloade bestand wordt alleen verwijderd als jij dat vraagt
en als het precies hetzelfde is als de geïnstalleerde app.
Staat er al een geïnstalleerde kopie met een nieuwere versie dan de kopie waarmee je
installeert, of is de versie niet te lezen? Dan vraagt de app eerst of je hem wilt vervangen.

Heb je eerder zelf een oudere versie in de installatiemap gezet, bijvoorbeeld als
`teams-ha-link-x64.exe`? Na het installeren toont de app zulke oudere kopieën en biedt hij
aan ze te verwijderen. Hij toont alleen `teams-ha-link*.exe`-bestanden waarvan de
versie-informatie "Teams HA Link" zegt en die niet draaien; andere bestanden laat hij met rust.

Bij elke start controleert de app ook **Starten met Windows**: wijst die naar een bestand
dat niet meer bestaat, of draait de geïnstalleerde kopie terwijl de autostart een andere
kopie start, dan biedt het **Overzicht** aan dat te herstellen. Een gedownloade kopie neemt
de autostart of de snelkoppeling nooit over van de geïnstalleerde kopie.

Bij de eerste start zet de app een snelkoppeling "Teams HA Link" in je Startmenu. Die heeft
Windows nodig voor de meldingen. Het pictogram verschijnt in het systeemvak; zie je het
niet, klik dan op het pijltje naast de klok.

### Bijwerken

De geïnstalleerde app houdt zichzelf bij. Je hoeft niets te doen: een nieuwe versie komt
vanzelf binnen, op een moment dat je er geen last van hebt.

**Wanneer de app kijkt.** Een paar minuten na het starten, en daarna eens per dag, vraagt de
app aan GitHub of er een nieuwe release is. Alleen de geïnstalleerde kopie (in
`%LOCALAPPDATA%\Programs\TeamsHaLink\`) doet dit; een kopie die je vanuit je map Downloads
start, werkt zichzelf nooit bij.

**Wanneer de app installeert.** Eerst downloadt de app de nieuwe exe en controleert die (zie
hieronder). Daarna wacht hij op een rustig moment: je zit niet in een Teams-vergadering of
-gesprek, en geen enkele app gebruikt je camera of microfoon, minstens twee minuten achter
elkaar. Alleen wat de app zeker weet telt: weet hij niet of je in een vergadering zit, of
camera of microfoon in gebruik is, dan geldt dat als bezet en wacht hij verder. Pas dan
vervangt de app zichzelf en start opnieuw. Zolang hij wacht, staat bij Over:
"Versie … staat klaar en wordt op een rustig moment geïnstalleerd."

Is er 24 uur nadat de app de nieuwe versie heeft gedownload en gecontroleerd nog geen rustig
moment geweest (bijvoorbeeld omdat Windows de camera nooit doorgeeft), dan installeert hij
op het eerstvolgende moment dat je niet in een bekende Teams-vergadering of -gesprek zit.
Die 24 uur tellen ook door als de app tussendoor opnieuw start. Midden in een vergadering of
gesprek waarvan de app weet, installeert hij nooit.

**Wat je daarna ziet.** De nieuwe versie start in het systeemvak, zonder het venster te
openen, en geeft één melding zodra hij gestart is: "Teams HA Link is bijgewerkt naar versie
…". Je instellingen, statistieken en verbinding blijven zoals ze waren. In Home Assistant zijn de
entiteiten een paar seconden niet beschikbaar terwijl de app opnieuw start.

**Jouw keuze: de instelling Updates.** Onder **Algemeen** heeft
**Updates** drie keuzes:

| Keuze | Wat er gebeurt |
|---|---|
| **Automatisch installeren** (standaard) | Kijkt eens per dag en installeert op een rustig moment, zoals hierboven beschreven |
| **Eerst vragen** | Kijkt eens per dag. Staat er een gecontroleerde update klaar, dan vraagt een melding **Installeren** of **Later**. Er gebeurt niets tot je op **Installeren** klikt. **Later** slaat deze versie over tot de app opnieuw start; heb je de melding gesloten, dan toont **Zoeken naar updates** de vraag opnieuw |
| **Niet zoeken** | De app neemt uit zichzelf nooit contact op met GitHub |

Bij elke keuze kijkt **Zoeken naar updates** bij Over meteen. Bij **Automatisch
installeren** wacht een gevonden update dan nog steeds op een rustig moment; bij de andere
twee keuzes krijg je de vraag. Home Assistant kan deze instelling niet wijzigen.

**Vanuit Home Assistant.** Met de [companion-integratie](https://github.com/mhoogenbosch/teams-ha-link-ha) (v0.4.0 of later)
krijgt de update-entiteit van de app in Home Assistant een knop **Installeren**. Die doet
hetzelfde als **Zoeken naar updates**, met twee verschillen. Hij installeert nooit uit
zichzelf: bij **Automatisch installeren** wacht een gevonden update nog steeds op een rustig
moment (nooit tijdens een vergadering of gesprek), en bij **Eerst vragen**
verschijnt de vraag op de pc en installeert alleen jouw **Installeren**. Bij **Niet zoeken**
wordt het verzoek van Home Assistant geweigerd, en terwijl de app zoekt, downloadt of
installeert, of nog een eerder verzoek beantwoordt, meteen als bezig (busy). En een versie die een controle niet doorstond
of niet startte, probeert hij niet opnieuw (**Zoeken naar updates** op de pc doet dat wel).
Home Assistant stuurt geen downloadadres, bestand of versie mee: de app vraagt het altijd
zelf aan GitHub en controleert de download precies zoals hieronder beschreven. Alleen de
geïnstalleerde kopie biedt dit. Zie [Updateverzoeken vanuit Home Assistant](#updateverzoeken-vanuit-home-assistant).

**Alleen ondertekende releases.** Alleen een release die GitHub als onveranderlijk (immutable)
markeert, komt in aanmerking: de bestanden ervan kunnen na publicatie niet meer worden
gewijzigd. Voordat er iets geïnstalleerd wordt, controleert de app de download in deze
volgorde, en stopt bij de eerste controle die faalt:

1. de SHA-256-controlesom uit het `.sha256`-bestand van de release;
2. de handtekeningcontrole van Windows (dezelfde controle die Windows zelf gebruikt);
3. de ondertekenaar: dat moet het eigen code-signing-certificaat van de maker zijn, waarvan
   de vingerafdruk in de app is ingebouwd (zie [Code signing](CODESIGNING.md)); een ander
   geldig certificaat is niet genoeg;
4. de tijdstempel van de handtekening;
5. de architectuur (x64 of ARM64, dezelfde als de draaiende app) en de build-instellingen;
6. de versie in de exe, die moet kloppen met de release, en de productnaam, die Teams HA
   Link moet zijn.

De download is hoogstens 64 MB, staat onder een willekeurige naam in
`%LOCALAPPDATA%\TeamsHaLink\update\`, en zit op slot zolang hij gecontroleerd en
geïnstalleerd wordt.

**Een geweigerde update.** Faalt een controle, of gaat de download of de installatie mis,
dan verwijdert de app de download, blijft de versie draaien die je hebt, en schrijft de
reden in het logboek (Over → **Logmap openen**). Bij Over staat dan "De update is
niet gelukt". Een download of installatie die misging (een weggevallen verbinding, een
virusscanner die het bestand vasthoudt) probeert de app later opnieuw, na ongeveer 15 minuten
en daarna telkens twee keer zo lang, hoogstens drie keer per versie; een download die een controle niet doorstaat, probeert hij niet opnieuw. Daarna
probeert de app die versie uit zichzelf pas opnieuw na een herstart; **Zoeken naar updates**
probeert het meteen opnieuw. Er wordt nooit half geïnstalleerd: de oude exe wordt pas
vervangen als de nieuwe helemaal is weggeschreven en teruggelezen.

**Nu installeren.** Zodra een update is gedownload en gecontroleerd, staat bij
Over **Nu installeren** naast "Versie … staat klaar", en krijgt het menu in het systeemvak
**Update … nu installeren**. Een klik installeert meteen, ook tijdens een vergadering: dat is
jouw keuze. De installatie zelf is dezelfde als de automatische, met dezelfde controles en
dezelfde weg terug als de nieuwe versie niet start. Met **Eerst vragen** (of na **Zoeken naar
updates** met **Niet zoeken**) werkt de knop als **Installeren** in de vraag.

**Als de nieuwe versie niet start.** Na het installeren stopt de oude versie, en een kleine
bewaker (de vorige exe, zonder venster) start de nieuwe. De nieuwe versie meldt zich zodra
hij 5 seconden draait, zijn venster is opgezet en zijn achtergronddeel (dat met Home
Assistant praat) loopt; hij hoeft daarvoor niets te tekenen, dus dit werkt ook als de pc
vergrendeld is. Meldt hij zich niet binnen 30 seconden, of stopt hij eerder, dan stopt de
bewaker hem, zet de vorige exe terug en start die in het systeemvak. Een melding zegt dan dat
de update niet startte; de app installeert die versie niet vanzelf opnieuw (**Zoeken naar
updates** probeert het nog wel). Stopt in plaats daarvan de oude versie niet binnen 2 minuten
(bijvoorbeeld omdat er een menu of venster van open staat), dan wordt de update zonder melding
teruggedraaid en later opnieuw geprobeerd. De oude versie blijft dan gewoon draaien, hoe lang
dat menu of venster ook open blijft. Start je de app terwijl hij op dat menu of venster wacht,
dan gebeurt er eerst niets; zijn venster gaat open zodra je het menu of venster sluit. Kies je
binnen die 2 minuten **Afsluiten** in dat menu, dan gaat de update door en start de nieuwe
versie in het systeemvak; daarna sluit **Afsluiten** de app gewoon af. Stopt de oude versie
3 keer niet voor dezelfde update, dan zegt een melding dat, en installeert de app die versie
niet vanzelf opnieuw (**Zoeken naar updates** probeert het nog wel). Versies tot en met 0.2.1 kunnen zich niet melden: bij een
update naar zo'n versie kijkt de app alleen of hij 3 seconden blijft draaien. Wordt de
bewaker zelf in die eerste minuten gestopt (afmelden, afsluiten, of beëindigen in
Taakbeheer), dan wordt er niets vanzelf teruggezet: werkt de nieuwe versie niet, start dan
`teams-ha-link.previous.exe` zoals beschreven onder "Terug naar de vorige versie".

**Als de pc uitgaat tijdens een update.** Tijdens het installeren wordt de geïnstalleerde exe
heel even opzij gezet voordat de nieuwe zijn plaats inneemt. Gaat de pc precies dan uit, dan
wijzen de snelkoppeling in het Startmenu en Autostart naar een ontbrekend bestand, en start
de app niet vanzelf. Start dan één keer
`%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.previous.exe` (of de gedownloade exe):
bij het starten ziet hij dat een update werd onderbroken, en zet hij de vorige versie terug
als geïnstalleerde kopie. Een exe die je zelf hebt verwijderd, komt niet terug.

**Zoeken terwijl een update wacht.** Met **Automatisch installeren** zegt **Zoeken naar
updates**, terwijl een gedownloade update op een rustig moment wacht: "Net gekeken: versie …
staat klaar en wacht nog op een rustig moment".

**Terug naar de vorige versie.** Bij elke update bewaart de app de versie die hij vervangt
als `teams-ha-link.previous.exe` in de installatiemap (tot de volgende update hem
vervangt). Zo ga je terug:

1. Zet **Updates** op **Niet zoeken**, anders installeert de app de nieuwe versie opnieuw.
2. Sluit de app af (pictogram in het systeemvak → **Afsluiten**).
3. Start `%LOCALAPPDATA%\Programs\TeamsHaLink\teams-ha-link.previous.exe` en klik bij
   Over op **Installeren voor deze gebruiker**. De app vraagt eerst of hij de nieuwere
   versie mag vervangen; kies **Vervangen**.

**Met de hand bijwerken.** Dit werkt altijd, en het is de route voor versies tot en met
0.2.1, die zichzelf nog niet bijwerken, of als **Updates** uit staat:

1. Sluit de draaiende app af: klik met de rechtermuisknop op het pictogram in het systeemvak
   en kies **Afsluiten**. Het venster sluiten is niet genoeg: de app blijft dan in het
   systeemvak draaien, en een nieuwe versie die je ernaast start, haalt alleen het oude
   venster naar voren. Kom je van v0.1.0, sluit die dan eerst af via het systeemvak: v0.1.2
   herkent een draaiende v0.1.0 niet meer en zou ernaast starten.
2. Download de nieuwe exe (zie stap 1 hierboven) en start hem.
3. Klik op het **Overzicht** op **Installeren voor deze gebruiker**. De nieuwe versie
   vervangt de geïnstalleerde kopie, houdt je instellingen en statistieken, en biedt aan de
   download te verwijderen. Koos je eerder **Niet meer vragen**, dan staat dit niet meer op
   het Overzicht; de knop **Installeren voor deze gebruiker** staat dan bij Over.

Is de geïnstalleerde kopie nieuwer dan de kopie die je start, dan vraagt de app eerst of je
hem wilt vervangen.

## 4. Home Assistant klaarzetten

Gebruik je MQTT al in Home Assistant? Sla dit hoofdstuk dan over.

1. Ga in Home Assistant naar **Instellingen → Apps** (of **Add-ons**), installeer
   **Mosquitto broker** en start hem.
2. Ga naar **Instellingen → Apparaten & diensten**. Meestal vindt Home Assistant MQTT
   zelf; klik dan op **Configureren**. Zo niet, voeg de integratie **MQTT** toe.
3. Maak een aparte gebruiker voor de app aan via **Instellingen → Personen → Gebruikers →
   Gebruiker toevoegen**, bijvoorbeeld `teamshalink`, met een sterk wachtwoord. Mosquitto
   accepteert Home Assistant-gebruikers.

### De integratie Teams HA Link (aanbevolen)

De app stuurt zijn status naar je MQTT-broker. In Home Assistant is de
[integratie Teams HA Link](https://github.com/mhoogenbosch/teams-ha-link-ha) (`teams_ha_link`) de aanbevolen manier om die te ontvangen:

- Ze vindt elke pc met de app vanzelf (**Instellingen → Apparaten & diensten → Ontdekt**).
- Met app 0.2.0 of nieuwer en integratie 0.2.0 of nieuwer beheert ze de entiteiten van de pc
  zelf: **één apparaat per pc** onder Teams HA Link. Een pc gaat pas over als je in Home
  Assistant op de reparatiemelding "Entiteiten van *pc* naar deze integratie verplaatsen"
  klikt en op de pc **Toestaan** kiest (zie
  [Instellingen vanuit Home Assistant](#instellingen-vanuit-home-assistant)). Elke entiteit
  houdt haar entity_id, geschiedenis en langetermijnstatistiek.
- Ze voegt een updatecontrole, reparatiemeldingen, triggers en voorwaarden voor
  automatiseringen ("vergadering begonnen", "camera aangezet" enzovoort), een
  persoonssensor "in een vergadering op een van je apparaten" en meldingen met camerabeeld
  en knoppen toe ([Een melding met een afbeelding en knoppen](#een-melding-met-een-afbeelding-en-knoppen)).

Installeer haar via de Marketplace als custom repository; de stappen staan in
[haar README](https://github.com/mhoogenbosch/teams-ha-link-ha#installation). Tussen app en broker blijft het
hoe dan ook MQTT.

**Zonder de integratie** werkt de app zelfstandig via MQTT Discovery: met **Entiteiten
aanmaken met MQTT-discovery** aan (standaard) verschijnen de entiteiten bij de
MQTT-integratie, zoals beschreven in hoofdstuk 5 en 7. Installeer je de integratie later,
dan biedt ze aan ze over te nemen zonder dat er iets verloren gaat.

## 5. De eerste verbinding

1. Klik op het pictogram om het venster te openen en ga in het menu naar **Verbinding**. Bij
   de eerste start heeft het **Overzicht** een knop **Naar Verbinding**.
2. Vul in:
   - **Adres**: het adres van je Home Assistant of broker, bijvoorbeeld
     `homeassistant.local` of `192.168.1.10`. Alleen de naam of het adres, dus zonder
     `mqtt://` en zonder poort.
   - **Poort**: `1883` voor een gewone verbinding, `8883` voor TLS.
   - **Soort verbinding**: TCP, TLS, WebSocket (WS) of beveiligde WebSocket (WSS). Kies **TLS**
     (of WSS) als je broker dat ondersteunt. Gewoon TCP of WS kan alleen op een
     thuisnetwerk dat je vertrouwt; de app laat dan een waarschuwing zien, omdat je login
     onversleuteld over de lijn gaat (zie "Over veiligheid" hieronder).
   - **Gebruikersnaam** en **Wachtwoord**: de gebruiker uit hoofdstuk 4.
   - **MQTT-versie** (onder **Geavanceerd**): standaard `5`. Kies alleen `3.1.1` als je broker te oud is voor
     MQTT 5.
3. Verbindingsvelden (host, poort, gebruikersnaam, wachtwoord enzovoort) gaan in als je op
   **Enter** drukt, het veld verlaat of op **Opslaan** klikt in de balk die dan onderaan
   verschijnt; naar een ander onderdeel gaan past ze ook toe. De andere instellingen
   worden vanzelf opgeslagen; de balk zegt dan even "Opgeslagen.", zonder knop. Klopt een
   veld niet, dan wordt het rood en staat erbij wat er mis is; heb je het verbeterd, dan
   slaat de app het op zoals hierboven. Zolang zo'n veld het opslaan tegenhoudt, staat de
   balk ook op de andere onderdelen, met een knop **Naar Verbinding**. Mislukt het opslaan
   zelf, dan staat er "Opslaan mislukt:" met de fout van Windows, en een knop **Opnieuw proberen**. Ook **Afsluiten** en afmelden bij Windows slaan een openstaande wijziging op, als
   alle velden kloppen.
4. Onder het menu springt de verbindingsstatus op "Verbonden". In Home Assistant verschijnt bij
   de MQTT-integratie een nieuw apparaat "Teams HA Link (NAAM-VAN-JE-PC)". Heb je de
   [integratie Teams HA Link](#de-integratie-teams-ha-link-aanbevolen) geïnstalleerd, dan
   staat de pc ook onder **Ontdekt**; voeg hem daar toe.

Over veiligheid:

- **Gebruik TLS als het kan.** Zonder TLS gaan je MQTT-gebruikersnaam en -wachtwoord
  leesbaar over het netwerk, voor iedereen op datzelfde netwerk. Het beste is TLS (of
  WSS) met een echt certificaat, bijvoorbeeld van Let's Encrypt of van je eigen
  certificaatautoriteit. Daarna komt een zelfondertekend certificaat (zie hieronder).
  Gewoon TCP is alleen redelijk op een thuisnetwerk dat je vertrouwt.
- De app waarschuwt als je zonder TLS verbindt terwijl er een gebruikersnaam of
  wachtwoord is ingesteld, en als je zonder TLS verbindt zonder thuisnetwerk (hoofdstuk
  6): dan gaan je gegevens ook op kantoor-, hotel- of treinwifi onversleuteld over de lijn.
- Je wachtwoord wordt versleuteld bewaard met Windows DPAPI, alleen te openen door jouw
  Windows-account. Het komt nooit in een logbestand of in de diagnose.
- Bij **TLS** of **WSS** controleert de app het certificaat van de broker met de
  certificaten die Windows vertrouwt. Heeft je broker een eigen certificaatautoriteit?
  Kies dan het CA-bestand bij **Geavanceerd → CA-certificaat**. Zonder TLS is dat veld
  verborgen en telt het niet mee; de app bewaart wat er stond, en met TLS of WSS controleert
  hij het weer.
- **Zelfondertekend certificaat toestaan** (onder **Geavanceerd**) versleutelt de verbinding zonder
  certificaatautoriteit. De app vertrouwt het eerste certificaat dat de broker laat zien en
  toont de SHA-256-vingerafdruk onder de schakelaar; vergelijk die één keer met
  `openssl x509 -noout -fingerprint -sha256 -in <brokercertificaat>`. Laat de broker later
  een ander certificaat zien, dan verbindt de app niet en toont hij de nieuwe vingerafdruk op het **Overzicht** en
  bovenaan **Verbinding**. Heb je het certificaat zelf vervangen? Controleer het en klik daar
  op **Nieuw certificaat vertrouwen**. Die knop staat er alleen zolang TLS en
  **Zelfondertekend certificaat toestaan** aan staan; anders zegt het blok dat.
  Is de bewaarde vingerafdruk zelf beschadigd (het instellingenbestand is gewijzigd of
  beschadigd), dan vertrouwt de app ook geen enkel zelfondertekend certificaat en zegt hij
  dat op dezelfde plek: vergelijk de vingerafdruk die hij toont en vertrouw hem op dezelfde
  manier. Doorstaat het certificaat van de broker de gewone controle, dan verbindt de app wel
  en kun je de beschadigde weghalen met **Vingerafdruk wissen** bij **Geavanceerd**. Daarna
  wordt het eerstvolgende certificaat dat de broker laat zien zonder vraag vertrouwd, net als
  bij het eerste gebruik. De knop is er niet zolang een instelling ongeldig is. Verander je host, poort of transport, of zet je de optie uit, dan vergeet
  de app het vertrouwde certificaat.
- Maak je zonder versleuteling verbinding met een adres buiten je eigen netwerk, dan krijg
  je ook een waarschuwing. Gebruik in dat geval TLS.

Onder **Verbinding → Geavanceerd**: **Discovery-prefix** laat je op `homeassistant` staan, tenzij je dat in Home Assistant hebt
veranderd. **Apparaat-id** is de naam in de topics en entiteit-ID's; standaard is dat de
naam van je pc.
**Entiteiten aanmaken met MQTT-discovery** staat standaard aan. Laat het uitzetten over aan
de [integratie Teams HA Link](#de-integratie-teams-ha-link-aanbevolen): haar
reparatiemelding vraagt het de app, en jij staat het toe op de pc (zie
[Instellingen vanuit Home Assistant](#instellingen-vanuit-home-assistant)). Zet je hem zelf
uit terwijl Home Assistant draait, dan haalt MQTT het apparaat weg voordat de integratie de
ruimte, naam en labels kan overnemen.
**Sensoren** toont per sensor de waarde die Home Assistant nu krijgt; drie hebben een
schakelaar, en uit betekent "niet gestuurd".
**Naam van het geluidsapparaat naar Home Assistant sturen** (de schakelaar bij **Naam van
het geluidsapparaat**) staat standaard uit: de sensor
**Audio output** (in de integratie: Audio-uitvoer) stuurt dan alleen het soort (headset,
speakers of anders). Zet het aan om ook de naam van je communicatie-afspeelapparaat te
tonen, zoals Windows die bij Geluid laat zien.
**Inactieve minuten naar Home Assistant sturen** (de schakelaar bij **Inactieve minuten**)
staat standaard aan: de sensor **Idle
minutes** (in de integratie: Inactieve minuten) telt de minuten sinds je laatste
invoer met toetsenbord, muis, aanraking of pen. Het is één getal en gaat alleen naar je
eigen broker, maar de geschiedenis in de recorder van Home Assistant laat wel zien wanneer
je actief bent aan de pc (een activiteitsprofiel); zet het uit als je dat niet wilt. Zet
je het uit, dan leest de app niets meer en verdwijnt de entiteit (met MQTT-discovery haalt de app hem weg; bij de
integratie Teams HA Link wordt hij onbeschikbaar en kun je hem daarna verwijderen).
**Scherm delen in Teams herkennen** (de schakelaar bij **Scherm delen**) staat standaard aan: de sensor **Screen sharing** (in de
integratie: Scherm delen) laat zien wanneer je in een Teams-gesprek je scherm deelt, en
meldingen van Home Assistant worden zolang tegengehouden, zodat een deurbelfoto niet op een
gedeeld scherm verschijnt. De app leest alleen of Teams de knop **Delen stoppen** toont, nooit
wat er op het scherm staat. Dit is een zo goed mogelijke poging, geen garantie: een net
begonnen deelsessie kan een paar seconden (tot ongeveer 15) onopgemerkt blijven, delen vanuit
andere apps ziet de app niet, en als de app het niet weet, wordt de melding getoond. Heeft de
app in een gesprek eenmaal gezien dat je deelt, dan houdt hij meldingen tegen tot Teams
duidelijk laat zien dat het delen gestopt is (minstens 5 seconden) of het gesprek voorbij is
(ook minstens 5 seconden); een moment waarop het Teams-venster niet te lezen is, telt niet als
gestopt. Tijdens een gesprek
kan een nieuwe melding tot 3 seconden later komen: de app kijkt eerst opnieuw naar het
Teams-venster. Bij **Meldingen** bepaalt **Meldingen** onder *Tijdens het delen van je
scherm* wat er met die meldingen gebeurt: **Daarna tonen (als nog actueel)** (standaard) toont ze als het delen stopt, maar
alleen binnen hun eigen tijd (de `timeout` van een melding met knoppen, 60 seconden voor een
gewone). Er wachten er hoogstens 10; als het delen stopt, verschijnen ze op volgorde, met
hoogstens 5 meldingen met knoppen tegelijk open (de rest volgt zodra die beantwoord zijn).
**Weggooien** gooit ze weg. Een melding met knoppen die niet
getoond wordt, antwoordt `suppressed`, zodat de automatisering die hem stuurde verdergaat.
Meldingen van de app die op het scherm staan als je begint te delen, worden weggehaald. Zet
je het herkennen uit, dan wordt niets tegengehouden en verdwijnt de sensor, net als bij Idle
minutes. Een camerapopup (een venster met een grote foto, zie
[Een camerapopup met een grote foto](#een-camerapopup-met-een-grote-foto)) wacht nooit: zolang
je deelt verschijnt hij helemaal niet. **Camerapopups tonen** (onderdeel Meldingen, *Tijdens een gesprek*) (standaard
aan) houdt hem tijdens elk gesprek weg als je het uitzet.

## 6. Alleen thuis: het thuisnetwerk

Op een laptop wil je waarschijnlijk alleen thuis gegevens versturen. Daarvoor voeg je bij
**Verbinding**, onder **Alleen thuis verbinden**, het MAC-adres van je router toe:

1. Zorg dat je thuis bent en op je eigen netwerk zit.
2. Klik op **Huidig netwerk gebruiken**. Het MAC-adres van je router komt in de lijst.

Vanaf dan maakt de app alleen verbinding als een van deze routers je huidige router (de
"standaardgateway") is. Op kantoor of op een ander netwerk pauzeert de app, en in Home
Assistant staan de entiteiten dan op niet beschikbaar. Een VPN of dockingstation zit niet
in de weg: het is genoeg als één van de routers klopt. Is de lijst leeg, dan maakt de app
altijd verbinding.

De vergaderstatistieken tellen gewoon door terwijl de app gepauzeerd is (zie hoofdstuk 8).

**Belangrijk:** de instelling Thuisnetwerk is er voor het gemak, niet voor de beveiliging.
Een MAC-adres is makkelijk na te maken, dus een netwerk dat zich voordoet als jouw
thuisnetwerk kan je gegevens alsnog ontvangen. Voor echte bescherming gebruik je TLS.

## 7. Wat zie je in Home Assistant?

Alle entiteiten horen bij het apparaat "Teams HA Link (pc-naam)": bij de MQTT-integratie,
of, zodra de [integratie Teams HA Link](#de-integratie-teams-ha-link-aanbevolen) ze heeft
overgenomen, bij die integratie. De entiteit-ID's zijn in beide gevallen hetzelfde en
beginnen met `teamshalink_<apparaat-id>_`. Heet je pc `LAPTOP-1234`, dan krijg je bijvoorbeeld
`binary_sensor.teamshalink_laptop_1234_in_meeting`. De namen in Home Assistant zijn Engels.

| Entiteit | Soort | Betekenis |
|---|---|---|
| Teams running | binaire sensor | Teams is geopend |
| Presence | sensor | Je Teams-status: `available` (beschikbaar), `busy` (bezet), `do_not_disturb` (niet storen), `away` (afwezig), `be_right_back` (ben zo terug), `in_a_meeting`, `in_a_call`, `presenting`, `offline`, of onbekend |
| In meeting | binaire sensor | Je zit in een Teams-vergadering of -gesprek |
| Teams microphone muted | binaire sensor | Gedempt in de Teams-vergadering; onbekend buiten een vergadering |
| Video on | binaire sensor | Je camera staat aan in de vergadering: Teams zelf gebruikt de camera, of de cameraknop in het Teams-venster zegt dat hij aan staat. Onbekend als de app het niet kan zien (zie hieronder) |
| Microphone in use | binaire sensor | Een app neemt op met een microfoon |
| Camera in use | binaire sensor | Een app gebruikt een camera |
| Session locked | binaire sensor | Je Windows-scherm is vergrendeld |
| Audio output | sensor | Waar het geluid van gesprekken uit komt: `headset` (ook een koptelefoon), `speakers` (ook een beeldscherm of tv via HDMI of DisplayPort; een koptelefoonaansluiting op zo'n beeldscherm is daarvan niet te onderscheiden en telt ook als `speakers`), `other` (bijvoorbeeld een lijnuitgang of S/PDIF) of `unknown` (onbekend). Volgt uit het soort van je **standaardapparaat voor communicatie** bij afspelen in Windows (Geluidsinstellingen). Kies je in Teams bij Instellingen → Apparaten een andere luidspreker, dan kan de sensor afwijken van waar Teams op speelt. Het attribuut `device_name` bevat de naam, bijvoorbeeld "Headset (Jabra Evolve2 65)", alleen als je dat aanzet (zie hierboven); anders is het `null` |
| Idle minutes | sensor (min) | Hele minuten sinds je laatste invoer met toetsenbord, muis, aanraking of pen (naar beneden afgerond), uit Windows (`GetLastInputInfo`). Gaat hooguit één keer per minuut omhoog en meteen terug naar 0 zodra je iets doet. Telt per Windows-sessie: ook bij een vergrendeld scherm of via Extern bureaublad loopt hij gewoon door, en ook tijdens slaapstand of sluimerstand (na het wekken staat er bijvoorbeeld 480 tot je eerste invoer), en invoer van een hulpmiddel (een muis-jiggler, software voor overname op afstand) telt mee als jouw invoer. Na ongeveer 49,7 dagen zonder invoer begint hij opnieuw (de teller van Windows loopt dan over). `unknown` als Windows het niet zegt. Uit te zetten (zie hierboven) |
| Displays | sensor | Hoeveel beeldschermen nu beeld tonen, het ingebouwde scherm meegeteld; hetzelfde beeld op twee schermen telt als twee. Een scherm dat wel is aangesloten maar niet wordt gebruikt (Windows op *Alleen pc-scherm*) telt niet mee, en een scherm dat in de slaapstand zijn verbinding verbreekt telt pas weer mee als het wakker wordt. Is de pc vergrendeld, dan blijft het laatste aantal staan als Windows de app niet laat kijken, tot de schermen veranderen (je haalt hem bijvoorbeeld uit het dock): dan is het `unknown` (onbekend) tot de app weer kan kijken. Niet vergrendeld is het meteen `unknown`; via Extern bureaublad kan dat gebeuren. Een wijziging zie je na ongeveer 5 seconden |
| External display | binaire sensor | Minstens één van die schermen is een extern scherm aan een kabel: HDMI, DisplayPort, USB-C, een dock of een USB-beeldschermadapter. De sleutel is `docked`. Een draadloos scherm (Miracast) of een virtueel scherm telt hier niet mee. Op een desktop-pc is elke monitor extern |
| On AC power | binaire sensor | De pc draait op netstroom; `off` betekent op de accu. Een pc zonder accu draait altijd op netstroom. Een wijziging zie je na ongeveer 5 seconden. `unknown` als Windows het niet zegt |
| Screen sharing | binaire sensor | Je deelt je scherm (of een venster of PowerPoint) in een Teams-gesprek: Teams toont de knop **Delen stoppen**. `off` buiten een gesprek. Eenmaal `on`, blijft hij `on` tot Teams minstens 5 seconden laat zien dat het delen gestopt is, of het gesprek minstens 5 seconden voorbij is. `unknown` tijdens een gesprek als de app het Teams-venster niet kan lezen (bijvoorbeeld Teams in een andere taal dan Engels of Nederlands). Delen vanuit andere apps (Zoom, een browser, OBS), Teams in een browser en projecteren met Win+P ziet hij niet. Het kan tot ongeveer 15 seconden duren voor een net begonnen deelsessie hier staat. Uit te zetten (zie hierboven) |
| System microphone muted | schakelaar | De Windows-demping van je communicatiemicrofoon; kun je vanuit Home Assistant omzetten |
| Toast | melding (notify) | Laat een Windows-melding op de pc zien |
| Meeting minutes today / yesterday / this week / last week / total | sensor (min) | Vergadertijd vandaag, gisteren, deze week, vorige week en in totaal |
| Meetings today / this week / last week / total | sensor | Aantal vergaderingen |
| Current meeting minutes | sensor (min) | Minuten in de vergadering waar je nu in zit; 0 buiten een vergadering |
| Minutes since last meeting | sensor (min) | Minuten sinds je laatste vergadering afliep; 0 tijdens een vergadering, onbekend tot de eerste vergadering |
| Teams log health | sensor (diagnostisch) | Of de app het Teams-logboek kan lezen: `ok`, `stale` (verouderd), `unknown_format` (onbekend formaat) of `not_found` (niet gevonden); zie hieronder |
| Teams log last valid line | sensor (diagnostisch, tijdstip) | Wanneer de app voor het laatst een herkende regel uit het Teams-logboek las (alleen de tijd, nooit de regel) |

Stopt de app, slaapt de pc of valt de verbinding weg, dan gaan alle entiteiten naar **niet
beschikbaar**. Dat is bewust: Home Assistant moet geen oude "in vergadering" blijven tonen.

Verder zet de app een klein, blijvend (retained) bericht op het topic
`teamshalink/<apparaat-id>/info`, met de versie, de architectuur, de lijst met functies en
een willekeurig installatie-id. Daar staan geen persoonlijke gegevens in. Het is bedoeld
voor hulpmiddelen die de app willen vinden. De app leest het ook zelf terug: publiceert een
andere pc daar met hetzelfde apparaat-id, dan waarschuwt het **Overzicht** je om een van
beide een ander **Apparaat-id** te geven. Een bericht van een eerdere installatie op deze pc
(na opnieuw installeren) telt niet mee: de app vergelijkt pas als zijn eigen bericht is
teruggekomen.

### Voor de companion-integratie

De [companion-integratie](https://github.com/mhoogenbosch/teams-ha-link-ha) gebruikt een paar
extra topics onder `teamshalink/<apparaat-id>/`. Gewone MQTT-discovery heeft ze niet nodig.
In `features` van het `info`-bericht staat wat de app ondersteunt (hier: `stats_hourly`, `toast_rich`,
`managed_settings`, `ha_discovery_setting`, `meeting`, `popup_image`, `popup_actions`,
`popup_refresh`, `popup_keep_open`, en alleen bij de
geïnstalleerde kopie `update_install`). De camerapopup, de sensoren Audio output, Idle
minutes en Screen sharing, en updateverzoeken vanuit Home Assistant kwamen in app 0.3.2; de
companion-integratie ondersteunt ze vanaf v0.4.0. De knoppen, de pagina en de verversende foto
van een camerapopup, en de sensoren Displays, External display en On AC power kwamen in app
0.5.0; de companion-integratie ondersteunt ze vanaf v0.6.0. Een knop die de popup open laat kwam
in app 0.7.1, met companion-integratie v0.7.0. Met gewone MQTT-discovery hebben de
sensoren helemaal geen companion nodig.

| Topic | Richting | Inhoud |
|---|---|---|
| `stats/hourly` | app → Home Assistant, retained | Vergaderminuten en vergaderingen per UTC-uur van de laatste 14 dagen (zie [Vergaderstatistieken](#8-vergaderstatistieken)) |
| `stats/request` | Home Assistant → app | `{"since": "2030-01-07T09:00:00Z"}`: stuur de uren vanaf dit hele UTC-uur opnieuw |
| `toast/rich` | Home Assistant → app | Een melding met een afbeelding en hooguit drie knoppen (zie [Een melding met een afbeelding en knoppen](#een-melding-met-een-afbeelding-en-knoppen)) |
| `toast/result` | app → Home Assistant | De afloop: welke knop, of waarom hij eindigde |
| `popup/show` | Home Assistant → app | Een camerapopup: een venster met een grote foto (zie [Een camerapopup met een grote foto](#een-camerapopup-met-een-grote-foto)) |
| `popup/update` | Home Assistant → app | Een nieuwere foto voor de open popup (zie [Een foto die ververst](#een-foto-die-ververst)) |
| `popup/feedback` | Home Assistant → app | Wat er is geworden van een knop die de popup open laat (zie [Een knop die de popup open laat](#een-knop-die-de-popup-open-laat)) |
| `popup/result` | app → Home Assistant | Waarom de popup eindigde, of waarom hij niet verscheen |
| `settings/state` | app → Home Assistant, retained | De instellingen die Home Assistant mag wijzigen (zie [Instellingen vanuit Home Assistant](#instellingen-vanuit-home-assistant)) |
| `settings/set` | Home Assistant → app | Een wijziging van die instellingen |
| `settings/result` | app → Home Assistant | Of de wijziging is doorgevoerd, en zo niet, waarom |
| `update/install` | Home Assistant → app | Zoek nu naar een update (zie [Updateverzoeken vanuit Home Assistant](#updateverzoeken-vanuit-home-assistant)) |
| `update/result` | app → Home Assistant | Wat er van dat verzoek kwam |
| `meeting` | app → Home Assistant, retained | In een vergadering: `{"since": "2030-01-07T09:02:13Z", "camera": true, "muted": false}` (`since`: het begin op de klok, in UTC, een paar seconden na het echte begin omdat de app de vergadering eerst bevestigt; vast voor de hele vergadering, dus de tijd sindsdien telt ook een slaapstand van de pc mee; `camera` en `muted` zijn `null` zolang Teams ze niet toont). Leeg buiten een vergadering en na een nette afsluiting. Na een crash of stroomuitval blijft het laatste bericht staan, dus het telt alleen zolang `availability` `online` is. Geen titel, geen deelnemers |

De app controleert elk binnenkomend bericht streng: een vaste opbouw, een maximale grootte en
een maximaal aantal per tijdseenheid, en opgeslagen (retained) verzoeken negeert hij. Al het
andere wordt genegeerd en in het logboek genoteerd. Deze topics blijven binnen
`teamshalink/<apparaat-id>/`, dus een broker die de app alleen `teamshalink/<apparaat-id>/#`
(en `homeassistant/#` voor discovery) toestaat, hoeft niet te worden aangepast.

### Instellingen vanuit Home Assistant

De companion-integratie mag één instelling wijzigen, en alleen die: **Entiteiten aanmaken met
MQTT-discovery**. De thuisnetwerken, broker, gebruikersnaam, wachtwoord en TLS-instellingen
zijn via MQTT nooit te lezen of te wijzigen; de MAC-adressen van je thuisnetwerken gaan nooit
naar de broker. Zet bij **Verbinding → Geavanceerd** de optie **Home Assistant mag MQTT-discovery aan- of
uitzetten (vraagt het je eerst)** uit om elke wijziging te weigeren; standaard staat hij aan.

**Elke wijziging vraagt het je eerst.** Een melding op de pc zegt wat Home Assistant wil
wijzigen, met **Toestaan**, **Weigeren** en **Niet meer vragen**. Pas na **Toestaan** wijzigt
de app de instelling, en een tweede melding bevestigt dat. **Weigeren**, de melding
wegklikken met het kruisje of geen antwoord zolang hij op het scherm staat (zo'n 25
seconden) laat alles zoals het was. Een klik op de melding zelf, niet op een knop, laat ook
alles zoals het was. **Niet meer vragen** zet bovendien bij **Verbinding → Geavanceerd** de optie **Home
Assistant mag MQTT-discovery aan- of uitzetten** uit. Eén vraag tegelijk. Zodat een stroom
vragen je niet murw maakt: na **Weigeren**, het kruisje of geen antwoord weigert de app 10
minuten lang elke wijziging zonder te vragen, en na 3 daarvan tot de app opnieuw start. Wil
je eerder weer vragen toestaan, zet **Home Assistant mag MQTT-discovery aan- of uitzetten**
dan uit en weer aan. Een klik op de melding zelf en het afsluiten van de app tellen niet
mee. Wijzig je zelf
in het venster de optie of MQTT-discovery terwijl er een vraag openstaat, dan vervalt die
vraag.

- `settings/state` (retained) bevat `{"revision": 4, "remote_allowed": true,
  "ha_discovery": true}`.
- Een wijziging op `settings/set` is `{"revision": 4, "changes": {"ha_discovery": false}}`,
  hooguit 4 KiB. `revision` moet de actuele zijn, zodat een wijziging die intussen in het
  venster is gedaan nooit wordt overschreven.
- De app antwoordt op `settings/result`: eerst
  `{"revision": 4, "ok": false, "errors": {"request": "pending"}}` terwijl hij het je vraagt,
  daarna `{"revision": 5, "ok": true, "errors": {}}` na **Toestaan**, of
  `"request": "declined"`. Een weigering noemt het veld en de reden: `revision: stale`,
  `changes: empty`, `changes: invalid` (een sleutel die geen instellingsnaam is),
  `<veld>: invalid` (verkeerd type), `<veld>: not_allowed` (elke andere instelling dan
  `ha_discovery`), `request: invalid` (een onleesbaar verzoek), `request: busy` (er staat
  nog een vraag open; dit verzoek krijgt geen later antwoord), `request: declined` (ook
  zonder vraag tijdens de afkoelperiode) of `request: remote_disabled`.
- Meer dan 3 wijzigingen binnen 10 seconden (daarna meer dan één per 10 seconden) krijgen
  helemaal geen antwoord: de app leest ze en negeert ze dan. Boven 6 tegelijk (daarna meer
  dan één per 5 seconden) gooit de app ze meteen weg, zonder ze te lezen. In beide gevallen
  ziet de afzender alleen zijn eigen time-out.
- Met MQTT-discovery uit verwijdert de app bij elke verbinding zijn eigen discoveryberichten
  (alleen die van dit apparaat-id); de entiteiten komen dan van de integratie. Alles onder
  `teamshalink/<apparaat-id>/` blijft hetzelfde. Zet je hem weer aan, dan publiceert de app
  ze opnieuw.

### Updateverzoeken vanuit Home Assistant

Alleen de geïnstalleerde kopie meldt `update_install`: een kopie die je van elders start,
werkt zichzelf nooit bij en beantwoordt een verzoek met `not_available`.

- Een verzoek op `update/install` is `{"id": "<verzoek-id>"}` (1–64 tekens uit
  `A-Z a-z 0-9 _ -`), hooguit 256 bytes, en verder niets: geen adres, bestand of versie.
- Wat de app doet, hangt af van **Updates** (zie [Bijwerken](#bijwerken)), en die
  instelling kan Home Assistant niet wijzigen. **Automatisch installeren**: hij kijkt meteen;
  een gevonden update wordt gedownload, gecontroleerd en op het volgende rustige moment
  geïnstalleerd. **Eerst vragen**: hij kijkt meteen en toont de vraag
  Installeren/Later, ook voor een versie die je met **Later** had uitgesteld. **Niet
  zoeken**: geweigerd.
- De app antwoordt op `update/result` met
  `{"id": "<verzoek-id>", "result": "…", "reason": null, "version": null}`:
  eerst `checking` als hij gaat kijken (er volgt nog een antwoord), daarna een van
  `up_to_date`, `waiting` (met `version`: klaar, installeert op een rustig moment), `asked`
  (met `version`: de vraag staat op de pc), `failed` (zoeken, downloaden of controleren
  mislukte, of GitHub vroeg de app te wachten voor hij opnieuw kijkt; het logboek zegt
  waarom), `disabled` (**Niet zoeken**) of `refused` met een `reason`: `busy` (hij zoekt,
  downloadt of installeert op dit moment, of een eerder verzoek heeft nog geen antwoord;
  meteen geantwoord, probeer het over een paar
  minuten opnieuw), `rate_limited`,
  `not_available` of `version_refused` (deze versie doorstond eerder een controle niet of
  startte niet; de app probeert hem pas na een herstart weer).
- Hooguit 3 verzoeken tegelijk, daarna één per 10 minuten; een verzoek daarboven krijgt
  `refused` / `rate_limited` (en boven 5 daarvan binnen een paar seconden helemaal geen
  antwoord). Opgeslagen (retained) verzoeken en alles wat niet precies klopt, negeert hij
  zonder antwoord.
- Wie op je broker naar `teamshalink/<apparaat-id>/update/install` mag schrijven, kan de app
  nu laten zoeken en, bij **Eerst vragen**, de vraag laten tonen. Na **Later** gooit de app
  de download weg, dus elk nieuw verzoek downloadt de update opnieuw (zo'n 13 MB) en toont
  de vraag opnieuw: tot zo'n 3 plus 6 per uur. Installeren vraagt nog steeds een rustig
  moment of jouw **Installeren**, en alleen een ondertekende release die elke controle
  doorstaat wordt geïnstalleerd. Zie [SECURITY.md](../SECURITY.md).

### Gezondheid van het Teams-logboek

De app haalt zijn Teams-gegevens uit het Teams-logboek op je pc. **Teams log health** laat
zien of dat nog werkt:

- `ok`: het logboek is gevonden en ziet eruit zoals verwacht.
- `stale` (verouderd): Teams draait, maar er is een uur lang niets geschreven dat de app kan
  lezen. Is Teams gesloten, dan is een stil logboek normaal en telt het nooit als
  verouderd. Het uur begint opnieuw als Teams start en als de pc uit de slaapstand komt.
- `unknown_format` (onbekend formaat): het logboek ziet er al minstens vijf minuten anders
  uit dan verwacht: de laatste 200 regels hebben allemaal een onbekende opbouw, of er
  kwamen sinds de start van Teams 30.000 regels voorbij zonder één regel die de app begrijpt
  (status, gesprek of dempen). Heeft Teams eenmaal zo'n regel geschreven, dan telt een
  rustige Teams (bijvoorbeeld 's nachts, status ongewijzigd) nooit als onbekend formaat.
  Meestal heeft een Teams-update het logboek veranderd; kijk dan of er een app-update is.
- `not_found` (niet gevonden): er is geen map met Teams-logboeken of er staat geen
  logbestand in (nieuwe Teams niet geïnstalleerd of nooit gestart), of het logbestand kon
  drie keer achter elkaar niet worden gelezen. Eén leesfout (bijvoorbeeld als Teams een nieuw
  logbestand begint) verandert de toestand niet.

**Teams log last valid line** bevat alleen de tijd van die regel, naar beneden afgerond op de
minuut en hooguit elke vijf minuten bijgewerkt. Teams-logboeken bevatten bedrijfsgegevens,
dus de inhoud van een regel wordt nergens heen gestuurd.

### Pauzeherinneringen

**Current meeting minutes** en **Minutes since last meeting** worden elke minuut bijgewerkt,
en meteen als een vergadering begint of eindigt. Een gesprek korter dan 60 seconden telt
niet als vergadering: het zet de tijd sinds de laatste vergadering niet terug en beëindigt
hem ook niet. Na meer dan een uur zonder vergadering loopt **Minutes since last meeting** in
stappen van vijf minuten (65, 70, …), zodat er niet de hele nacht elke minuut een nieuwe
waarde wordt verstuurd. Het tijdstip van het laatste einde staat in `stats.json` en blijft
dus bewaard na een herstart; na een crash tijdens een vergadering, of als de pc tijdens de
vergadering in slaap viel, telt het laatste moment waarop hij nog liep als einde. Voorbeeld: een herinnering na 90 minuten vergaderen
achter elkaar is een automatisering op **Current meeting minutes** boven 90.

## 8. Vergaderstatistieken

De app telt je vergadertijd **zelf, op de pc**. Dat gaat ook door als er geen verbinding met
Home Assistant is, bijvoorbeeld op kantoor of als de broker plat ligt. Zodra de verbinding
terug is, staan de juiste getallen weer in Home Assistant.

- Een vergadering telt mee vanaf 60 seconden. Kortere gesprekken tellen alleen in minuten.
- Loopt een vergadering over middernacht heen, dan wordt de tijd over beide dagen verdeeld.
- Een week loopt van maandag tot en met zondag.
- De klok verzetten of de overgang naar zomer- of wintertijd verandert niets aan de
  getallen.
- De geschiedenis van de laatste 400 dagen staat in `%LOCALAPPDATA%\TeamsHaLink\stats.json`.
- **Meeting minutes today** heeft een attribuut `history` met de laatste 14 dagen.
- Voor de [companion-integratie](#voor-de-companion-integratie) houdt de app ook de
  vergadertijd en het aantal vergaderingen **per uur** (in UTC) van de laatste 14 dagen bij,
  op `stats/hourly`. Zo kan Home Assistant dagen waarop de pc niet thuis was op het juiste uur
  zetten. Alleen afgelopen uren worden verstuurd: elk uur, na elke verbinding en als de
  companion erom vraagt. Minuten worden per uur afgerond, zodat de uren samen ongeveer het
  dagtotaal geven. Een vergadering telt in het uur waarin hij 60 seconden haalt. Na
  **Statistieken wissen** staat in het bericht ook `reset_at`, het moment van wissen.
- Getallen gaan alleen omlaag bij een nieuwe dag of week, of als je bij Algemeen op
  **Statistieken wissen** klikt (na bevestiging).

Voor grafieken en de statistieken van Home Assistant gebruik je **Meeting minutes total** en
**Meetings total**. Die gaan alleen omhoog en halen een periode zonder verbinding netjes in.
Wil je een maand- of jaartotaal, koppel ze dan aan een `utility_meter`-helper. "Gisteren" en
"vorige week" zijn overzichten en krijgen bewust geen langetermijnstatistiek.

## 9. Voorbeeldautomatiseringen

Vervang `laptop_1234` door je eigen apparaat-id. Je plakt de voorbeelden in Home Assistant
via **Instellingen → Automatiseringen → Nieuwe automatisering → ⋮ → Bewerken in YAML**.

### Rode lamp bij de deur zolang je vergadert

```yaml
alias: Lamp werkkamer rood tijdens Teams-vergadering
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
              entity_id: light.deur_werkkamer
            data:
              rgb_color: [255, 0, 0]
              brightness_pct: 80
    default:
      - action: light.turn_off
        target:
          entity_id: light.deur_werkkamer
```

### Muziek op pauze als een vergadering begint

```yaml
alias: Muziek pauzeren bij Teams-vergadering
triggers:
  - trigger: state
    entity_id: binary_sensor.teamshalink_laptop_1234_in_meeting
    from: "off"
    to: "on"
actions:
  - action: media_player.media_pause
    target:
      entity_id: media_player.werkkamer
```

### Kantoorspeakers alleen zachter als het gesprek uit de pc-speakers komt

Met een headset op mag de muziek in de kamer blijven; komt het gesprek uit de speakers van
de pc, dan gaat hij zachter. Daarna terug naar een vast volume (pas de getallen naar wens
aan).

```yaml
alias: Kantoorspeakers zachter als het gesprek uit de pc-speakers komt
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
              entity_id: media_player.kantoor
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
              entity_id: media_player.kantoor
            data:
              volume_level: 0.3
```

De stand `unknown` verandert niets: de speakers blijven zoals ze zijn. Er staat bewust geen
`not_from` in: de overgang van `unknown` naar `speakers` (bijvoorbeeld vlak na het starten
van de app) moet ze wel zachter zetten.

### Bureaulamp uit als je even niet achter de pc zit

Na tien minuten zonder invoer (toetsenbord, muis, aanraking of pen), en niet in een vergadering (luisteren
naar een vergadering zonder te typen telt niet als weg), gaat de bureaulamp uit.

```yaml
alias: Bureaulamp uit na 10 minuten zonder invoer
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
      entity_id: light.bureaulamp
```

De tweede trigger vangt het geval dat je al tien minuten stil zat tijdens een vergadering:
dan gaat de lamp uit zodra de vergadering stopt. Er staat bewust geen `not_from` in: ook
de overgang van `unknown` naar een getal boven de 9 (vlak na het starten van de app) moet
de lamp uitzetten. Een onbekende of onbeschikbare waarde voldoet niet aan `above: 9`, dus
dan gebeurt er niets.

### Een teken als je je scherm deelt

De lamp bij de kantoordeur wordt oranje zolang je je scherm deelt, en daarna weer wit.

```yaml
alias: Deurlamp oranje tijdens scherm delen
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
          entity_id: light.kantoordeur
        data:
          color_name: orange
    else:
      - action: light.turn_on
        target:
          entity_id: light.kantoordeur
        data:
          color_name: white
```

Er staat bewust geen `not_from` in: ook de overgang van `unknown` naar `on` (de app start
terwijl je deelt) moet de lamp oranje maken. Om meldingen te beschermen heb je zo'n
automatisering niet nodig: dat doet de app zelf.

### Microfoon dempen met een knop

```yaml
alias: Bureauknop dempt de microfoon van de pc
triggers:
  - trigger: state
    entity_id: event.bureauknop
    not_from: [unavailable, unknown]
actions:
  - action: switch.turn_on
    target:
      entity_id: switch.teamshalink_laptop_1234_system_mic_muted
```

### Een melding naar de pc sturen

```yaml
action: notify.send_message
target:
  entity_id: notify.teamshalink_laptop_1234_toast
data:
  message: "De wasmachine is klaar."
```

Wil je er ook een titel bij? Stuur dan JSON naar het topic voor meldingen:

```yaml
action: mqtt.publish
data:
  topic: teamshalink/laptop_1234/toast/send
  payload: '{"title": "Voordeur", "message": "Er staat iemand voor de deur."}'
```

De tekst verschijnt als platte tekst. De app opent nooit links of bestanden uit een melding.
Tegen een stortvloed aan berichten toont de app hooguit ongeveer één melding per 2 seconden
(een korte reeks van maximaal 5 mag) en voert hij hooguit twee microfoonopdrachten per
seconde uit. Opdrachten die de broker als "retained" bericht bewaart, negeert de app: een
opdracht telt alleen als hij op dat moment wordt verstuurd.

### Een melding met een afbeelding en knoppen

De [companion-integratie](#voor-de-companion-integratie) (v0.3.0 of later) doet dit voor je
met de actie `teams_ha_link.send_toast`, met een camerabeeld en de gekozen knop als antwoord
van de actie. Zonder die integratie stuur je JSON naar `toast/rich` en luister je op
`toast/result`:

```yaml
action: mqtt.publish
data:
  topic: teamshalink/laptop_1234/toast/rich
  payload: >-
    {"id": "deur-1", "title": "Voordeur", "message": "Er staat iemand voor de deur.",
     "buttons": [{"id": "open", "title": "Deur open"}, {"id": "negeer", "title": "Negeren"}],
     "timeout": 30}
```

Het antwoord op `teamshalink/laptop_1234/toast/result` is bijvoorbeeld
`{"id": "deur-1", "button": "open", "reason": "clicked"}`. `reason` is `clicked` (een knop, of
de melding zelf met `button` null), `dismissed` (weggeklikt), `timeout` (niet op tijd
beantwoord; de melding verdwijnt dan), `suppressed` (niet getoond: meldingen staan uit voor de
app, te veel tegelijk, de controle van de afbeelding duurde langer dan 30 seconden, of
Windows weigerde, of je deelde je scherm: weggegooid, te veel wachtend, of niet meer actueel
toen het delen stopte; zie [scherm delen](#5-de-eerste-verbinding)), `duplicate` (een melding met deze `id` wacht nog en
antwoordt zelf; negeer dit antwoord) of `invalid` (het verzoek is geweigerd, bijvoorbeeld een
afbeelding die geen PNG of JPEG is).

Een antwoord `clicked` heeft ook `elapsed_ms`: hoeveel milliseconden na het verzoek je klikte.
**Een klik die te laat aankomt, telt niet meer**: met companion-integratie v0.7.1 of later en app
0.7.3 of later geeft een klik die langer dan 10 seconden onderweg was, bijvoorbeeld omdat het
netwerk wegviel, het antwoord `too_late` zonder knop. De melding is dan al weg en zegt zelf niets;
laat je automatisering het melden. Hoe lang je wachtte voordat je klikte maakt niet uit, ook niet
in het meldingencentrum. Zonder de integratie vergelijk je `elapsed_ms` zelf met de tijd sinds je
het verzoek stuurde; is het verschil meer dan 10 seconden, negeer de klik dan. Voor een deur is
een [camerapopup](#knoppen-en-paginas-in-een-camerapopup) de betere keus: de knoppen daarvan
kunnen om een tweede klik vragen.

- `id`: 1 tot 64 letters, cijfers, `_` of `-`. Alleen om het antwoord te koppelen.
- `message` is verplicht, `title` mag. Beide verschijnen als platte tekst.
- `image` (optioneel): een PNG of JPEG als base64, hooguit 384 KiB (het hele bericht hooguit
  512 KiB), hooguit 4096 × 4096 pixels en hooguit 4 megapixel. De app haalt nooit een URL op. Hij leest de
  afbeelding zelf, maakt hem hooguit 768 pixels breed of hoog en toont een nieuwe kopie,
  zodat er verder niets van het oorspronkelijke bestand bij Windows komt.
- `buttons` (optioneel): hooguit 3, elk met een `id` (1 tot 32 tekens uit `a-z`, `0-9`, `_`)
  en een `title` (hooguit 40 tekens). Een klik stuurt alleen de id van de knop terug: er
  start niets op de pc.
- `timeout` (optioneel): 5 tot 300 seconden, standaard 30.

Rijke meldingen delen de limiet van gewone meldingen, en er kunnen er hooguit 5 tegelijk op
een antwoord wachten. Antwoorden zonder getoonde melding (`suppressed`, `duplicate`,
`invalid`) zijn ook begrensd: een stroom foute verzoeken krijgt hooguit een paar antwoorden.
Een stroom van meer dan 10 uitgebreide meldingen tegelijk (daarna meer dan één per seconde)
gooit de app meteen weg, zonder ze te lezen en zonder antwoord: de afzender ziet dan alleen
zijn eigen time-out. Dat geldt ook voor gewone meldingen op `toast/send`, elk topic apart
geteld.
Het antwoord blijft niet op de broker staan: is de app op dat moment niet verbonden, dan gaat
het verloren en ziet de afzender alleen zijn eigen time-out. Stopt de app, dan verdwijnen
wachtende meldingen en krijgen ze het antwoord `suppressed`. Anders dan bij een camerapopup
wordt een klik op een knop van een melding niet op ouderdom getoetst: na een netwerkstoring kan
hij laat aankomen en dan nog steeds tellen, dus gebruik voor een deur liever de
[camerapopup](#knoppen-en-paginas-in-een-camerapopup).

Elke uitgebreide melding blijft de lange Windows-tijd (zo'n 25 seconden) als banner staan,
ook een melding met knoppen. De app gebruikt bewust niet de Windows-stijl "herinnering": die
breekt door Niet storen heen, ook als je presenteert of je scherm deelt. Staat Niet storen
aan, dan gaat de melding zonder banner direct naar het meldingencentrum. Staat hij eenmaal in
het meldingencentrum, dan komt een klik daar mogelijk niet bij de app aan; het antwoord is
dan vaker `timeout`.

**Let op je privacy.** Een afbeelding verschijnt zoals hij is op het scherm, afhankelijk van
je Windows-instellingen ook op het vergrendelscherm. Terwijl je in Teams je scherm deelt,
houdt de app meldingen tegen (**Scherm delen in Teams herkennen**), maar delen vanuit andere
apps ziet hij niet. Stuur camerabeelden alleen als niemand anders meekijkt, bijvoorbeeld met
voorwaarden in de automatisering dat `in_meeting` en `session_locked` van deze pc `off` zijn.

### Een camerapopup met een grote foto

Een Windows-melding is maar zo breed als Windows hem maakt, dus een deurbelfoto daarin is
klein. Een camerapopup is een eigen venster van de app met een titel en een grote foto,
rechtsonder op je hoofdscherm, net boven de taakbalk. Hij pakt nooit het toetsenbord af van
het venster waarin je typt. Hij sluit vanzelf na zijn tijd, of als je erop klikt. Esc sluit
hem niet: de popup krijgt het toetsenbord nooit (daarvoor zou een toetsenbordhook nodig zijn,
en die gebruikt de app niet). Hij kan
[knoppen hebben en een pagina openen](#knoppen-en-paginas-in-een-camerapopup) van je Home
Assistant. Eén popup tegelijk: een nieuwe vervangt de popup die op het scherm staat.

Met de [companion-integratie](#voor-de-companion-integratie) (v0.4.0 of later) is dit de
actie `teams_ha_link.show_popup`: die maakt zelf de camerafoto.

```yaml
alias: Deurbelfoto op de pc
mode: single
triggers:
  - trigger: state
    entity_id: binary_sensor.voordeur_deurbel
    from: "off"
    to: "on"
actions:
  - action: teams_ha_link.show_popup
    data:
      device_id: 0123456789abcdef0123456789abcdef  # de pc, gekozen in de editor
      title: Voordeur
      camera: camera.voordeur
      timeout: 20
      width: 800
```

De trigger heeft geen `not_from: [unavailable, unknown]` nodig: `from: "off"` laat een
deurbel die terugkomt uit unavailable of unknown al buiten, dus een herverbinding toont geen
oude bezoeker. Voorwaarden voor scherm delen, een vergrendelde pc of een focussessie heb je
niet nodig: dat controleert de app zelf (zie hieronder).

**Terugvallen op een melding.** Verschijnt de popup niet (`suppressed`, zie hieronder), dan
kan de automatisering in plaats daarvan een gewone melding sturen. De popup antwoordt
`suppressed` meteen, dus de melding komt niet te laat; een melding volgt tijdens het delen
haar eigen regels (**Meldingen** (onderdeel Meldingen, tijdens het delen)) en heeft hier geen foto. Met `mode: restart`
begint een tweede keer aanbellen opnieuw: de nieuwe popup vervangt de oude. Met
`continue_on_error: true` gaat de automatisering door als `show_popup` zelf een fout geeft
(de camera levert geen foto, de pc is offline): dan is `popup` niet gezet en volgt de
melding ook. De fout blijft zichtbaar in de trace van de automatisering en in het logboek.
Een fout in de gegevens van de actie (bijvoorbeeld een `width` buiten 240–1600) stopt de
automatisering nog steeds. Is de pc offline, dan mislukt de melding ook; stuur voor dat geval
een melding naar je telefoon.

```yaml
alias: Deurbel op de pc, een melding als de popup niet kan
mode: restart
triggers:
  - trigger: state
    entity_id: binary_sensor.voordeur_deurbel
    from: "off"
    to: "on"
actions:
  - action: teams_ha_link.show_popup
    data:
      device_id: 0123456789abcdef0123456789abcdef  # de pc, gekozen in de editor
      title: Voordeur
      camera: camera.voordeur
    response_variable: popup
    continue_on_error: true
  - if:
      - condition: template
        value_template: "{{ popup is not defined or popup.reason == 'suppressed' }}"
    then:
      - action: teams_ha_link.send_toast
        data:
          device_id: 0123456789abcdef0123456789abcdef
          title: Voordeur
          message: Er staat iemand voor de deur
```

In plaats van `response_variable` kun je ook in een andere automatisering reageren op het
event `teams_ha_link_popup_result` (met `device_id`, `id` en `reason`).

Zonder de integratie stuur je JSON naar `popup/show` en luister je op `popup/result`:

```yaml
action: mqtt.publish
data:
  topic: teamshalink/laptop_1234/popup/show
  payload: >-
    {"id": "deur-1", "title": "Voordeur", "image": "<base64 JPEG>",
     "timeout": 20, "width": 800}
```

- `id`: 1 tot 64 letters, cijfers, `_` of `-`. Alleen om het antwoord te koppelen.
- `title` (optioneel): getoond als platte tekst op één regel.
- `image` (verplicht): een PNG of JPEG als base64, hooguit 1 MiB (het hele bericht hooguit
  1,5 MiB), hooguit 4096 pixels per zijde en hooguit 8,3 megapixel (4K, 3840 × 2160). De app
  haalt nooit een URL op. Hij leest de foto zelf in het geheugen en bewaart hem op hooguit
  1920 pixels aan de langste zijde (een grotere foto wordt één keer verkleind); die wordt
  nooit naar schijf of naar het logboek geschreven, en is weg zodra de popup sluit.
- `timeout` (optioneel): 5 tot 120 seconden, standaard 15.
- `width` (optioneel): de breedte van de foto in pixels bij 100 % schermschaal, 240 tot 1600,
  standaard 640. Bij 150 % schaal wordt 640 dan 960 schermpixels. De hoogte volgt uit de foto.
  De popup blijft altijd binnen 90 % van de breedte en hoogte van het werkgebied van je
  hoofdscherm (een waarde groter dan je scherm geeft gewoon de grootste popup die past), en
  een kleine foto wordt hooguit twee keer vergroot: daarboven wordt hij alleen waziger.

Het antwoord op `teamshalink/laptop_1234/popup/result` is bijvoorbeeld
`{"id": "deur-1", "reason": "timeout"}`, precies één per verzoek: `clicked` (je klikte erop),
`timeout` (vanzelf gesloten), `replaced` (een nieuwere popup nam zijn plaats in; de open
popup blijft staan tot de nieuwere foto door de controle is, dus een kapotte nieuwere foto
antwoordt alleen zelf `invalid`), `suppressed`
(niet getoond, of weggehaald: zie hieronder; ook te veel verzoeken of Windows kon hem niet
tonen), `duplicate` (een popup met deze `id` staat nog open en antwoordt zelf; negeer dit
antwoord) of `invalid` (geweigerd, bijvoorbeeld een `width` buiten 240–1600 of een foto die
geen PNG of JPEG is). De tijd begint pas als de popup op het scherm staat; een grote foto
controleren duurt minder dan een seconde, hooguit 10 seconden (dan `suppressed`).

**Wanneer hij niet verschijnt.** De popup wacht nooit in een rij: een oude deurbelfoto heeft
geen zin. Hij antwoordt meteen `suppressed`, of sluit als hij al op het scherm staat, zolang:

- je in Teams je scherm deelt, voor zover de app dat ziet (**Scherm delen in Teams
  herkennen**, naar beste kunnen: zie [De eerste verbinding](#5-de-eerste-verbinding); tijdens een gesprek kijkt
  de app eerst opnieuw naar het Teams-venster, waardoor de popup tot 3 seconden later kan
  komen). Of **Meldingen** (onderdeel Meldingen, tijdens het delen) op daarna tonen of weggooien staat, maakt voor
  popups niet uit. Daarnaast vraagt het popupvenster Windows om het buiten schermopnamen te
  houden (`WDA_EXCLUDEFROMCAPTURE`, Windows 10 2004 en later), zodat het venster in de
  meeste apps die je scherm delen, ook apps die de app niet herkent, ontbreekt in de opname:
  je ziet wat erachter staat. Op oudere Windows valt de app terug op `WDA_MONITOR`, dat in
  plaats daarvan een zwart vlak toont;
- de pc vergrendeld is, de schermbeveiliging loopt of een andere gebruiker is aangemeld;
- Windows rust wil: een focussessie (Windows 11, die zet Niet storen aan), een app of game op
  volledig scherm (ook een PowerPoint-diavoorstelling of een video op volledig scherm), of de
  presentatiemodus. Niet storen dat je met de hand aanzet zonder focussessie heeft geen
  openbare Windows-API, dus dat ziet de app niet. Een verpakte app in een venster
  (Instellingen, de nieuwe Teams) of een open Startmenu telt niet mee. In het logboek van de
  app staat welke bron om rust vroeg, en bij elke getoonde popup wat Windows zei;
- je in een gesprek zit en **Camerapopups tonen** (onderdeel Meldingen, *Tijdens een gesprek*) uit hebt gezet
  (standaard aan).

Als de app het niet weet (bijvoorbeeld omdat het Teams-venster niet te lezen is), wordt de
popup getoond.

Popups hebben dezelfde limieten als uitgebreide meldingen (met eigen emmers): ongeveer één per 2 seconden, pieken tot
5, en meer dan 10 tegelijk (daarna meer dan één per seconde) worden zonder lezen en zonder
antwoord weggegooid. De foto gaat over je broker, net als die van een uitgebreide melding:
zie [Privacy](#13-privacy).

### Knoppen en pagina's in een camerapopup

Een camerapopup kan tot drie knoppen onder de foto hebben, en een klik kan een pagina van je
Home Assistant openen in de browser, bijvoorbeeld de pagina met het livebeeld. Dit vraagt een
companion-integratie v0.6.0 of later (of je eigen MQTT-bericht).

**Vul eerst het adres in.** Typ in het onderdeel **Verbinding**, onder *Pagina's van Home
Assistant*, het **Adres van Home Assistant** zoals je het op deze pc in de browser gebruikt,
bijvoorbeeld `https://ha.example.com:8123`: alleen `http://` of `https://`, de naam of het
IP-adres en de poort, zonder pagina erachter. Het is standaard leeg, en dan opent er niets
(een melding zegt dat als je klikt). Het adres blijft op deze pc: het gaat nooit naar de
broker, en Home Assistant kan het niet zien of wijzigen. Een bericht kan alleen de pagina
noemen, zoals `/lovelace/deur`.

**In de Home Assistant-app in plaats van de browser?** Heb je Home Assistant op deze pc als app
geïnstalleerd in Microsoft Edge (open Home Assistant in Edge en kies ervoor de site als app te
installeren), dan kun je onder het adres **Open pagina's in de Home Assistant-app** aanzetten.
Dit staat standaard uit. Het vraagt app 0.6.0 of nieuwer; de companion-integratie hoeft er niet
voor te worden bijgewerkt.

- Elke klik opent een nieuw venster van de app; een venster dat al open is, wordt niet
  hergebruikt.
- Teams HA Link zoekt de app bij elke klik, en neemt alleen een app die is geïnstalleerd vanaf
  precies het adres dat je invulde (dezelfde `http` of `https`, naam en poort). Vindt hij er
  geen, meldt Windows meer dan één passende app, of start Edge niet, dan opent de pagina in je
  browser, en staat de reden in het logboek.
- Staat de app in meer dan één Edge-profiel? Dan kan Windows er toch maar één melden (dat zagen
  wij met Edge 159), en opent de pagina in dat profiel. Je kunt het profiel niet kiezen in
  Teams HA Link.
- Alleen de gewone Edge werkt, niet Beta, Dev of Canary, en geen andere browser.
- Voor zover wij weten beschrijft Microsoft deze manier om een pagina in een geïnstalleerde app
  te openen nergens. Het werkt met Edge 159 op Windows 11; een latere Edge kan dit veranderen.
  Zet de instelling dan uit.
- De instelling staat alleen op deze pc: Home Assistant kan haar niet zien of wijzigen.

Wat een klik doet:

- Een klik op de foto opent de pagina van de popup. Zonder pagina sluit die klik alleen de
  popup.
- Een knop stuurt zijn `id` naar Home Assistant, en opent zijn eigen pagina als hij die heeft.
- Een knop die om bevestiging vraagt wordt oranje met "Klik nogmaals". Alleen een tweede klik
  binnen 5 seconden telt, en een dubbelklik is niet genoeg. Anders springt hij terug.
- Klikken in de eerste 0,7 seconde tellen niet, zodat je niet per ongeluk een knop indrukt als
  de popup verschijnt waar je net klikt. Doorklikken helpt niet: elke klik die te vroeg komt
  laat die tijd opnieuw beginnen.
- De rechtermuisknop sluit de popup en opent niets.

```yaml
alias: Deurbelpopup met knoppen
mode: parallel  # twee keer bellen: elk een eigen popup en antwoord
max: 3
triggers:
  - trigger: state
    entity_id: binary_sensor.voordeur_deurbel
    from: "off"
    to: "on"
actions:
  - action: teams_ha_link.show_popup
    data:
      device_id: 0123456789abcdef0123456789abcdef  # de pc, gekozen in de editor
      title: Voordeur
      camera: camera.voordeur
      timeout: 20
      width: 1000
      path: /lovelace/deur
      buttons:
        - title: Praten
          id: praten
          path: /lovelace/deur
        - title: Deur openen
          id: open
          confirm: true
    response_variable: popup
  - if:
      - condition: template
        value_template: "{{ popup.reason == 'clicked' and popup.button == 'open' }}"
    then:
      - action: lock.unlock
        target:
          entity_id: lock.voordeur
```

Met `mode: parallel` wacht elke keer bellen op het antwoord van zijn eigen popup. De nieuwere
popup vervangt de oudere, die `replaced` antwoordt, dus de oudere uitvoering doet niets. Gebruik
hier geen `mode: restart`: een tweede keer bellen gooit dan het antwoord weg op de popup waar je
net op klikt.

**Wanneer mag een knop een slot openen?** Het antwoord gaat over je broker: wie daar
`popup/show` mag lezen en `popup/result` mag schrijven, kan in jouw plaats antwoorden, en wie
`popup/show` of `popup/update` mag schrijven, kan je een andere foto tonen boven de echte knop. Gebruik
een knop dus alleen voor een slot als de broker een actieve ACL heeft die iedereen behalve Home
Assistant en deze pc van die topics weghoudt, de knop `confirm: true` heeft, en de
automatisering handelt op het antwoord van haar eigen verzoek met een korte `timeout` (hierboven
20 seconden), niet op een antwoord dat later binnenkomt. Het MQTT-wachtwoord van deze pc mag dat
antwoord schrijven, en is dan dus feitelijk een sleutel van de deur. De companion-integratie legt de ACL uit
onder [Broker security](https://github.com/mhoogenbosch/teams-ha-link-ha/blob/main/docs/broker-security.md).
Bedenk dat iedereen achter je ontgrendelde pc kan klikken.

**Een klik die te laat aankomt, telt niet meer.** Valt het netwerk even weg, dan kan een klik tot
ongeveer een minuut later bij Home Assistant aankomen. Met companion-integratie v0.7.0 of later
en app 0.7.1 of later telt een klik die langer dan 10 seconden onderweg was niet meer: het
antwoord is dan `too_late`, zonder knop, dus de deur blijft dicht. Een popup die open blijft,
zegt "Mislukt". Open de deur dan op een andere manier.

In je eigen MQTT-bericht zijn dit de extra velden van `popup/show`:

- `path` (optioneel): de pagina voor een klik op de foto. Begint met één `/`, hooguit 256
  tekens, alleen letters, cijfers en `- . _ ~ /`, en na een `?` of `#` ook `= & : , +`. Een
  adres, `//`, `..` en pagina's die toegang kunnen geven of een wijziging klaarzetten worden
  geweigerd: die onder `/auth`, `/api`, `/config`, `/hassio`, `/developer-tools`, `/marketplace`
  en `/hacs`, en `_my_redirect`-links.
- `buttons` (optioneel): hooguit drie keer `{"id": "open", "title": "Deur openen",
  "confirm": true, "path": "/lovelace/deur"}`. `id` is 1 tot 32 van `a-z`, `0-9` en `_`, elk
  één keer; `title` hooguit 40 tekens; `confirm` en `path` zijn optioneel.

Eén fout veld weigert de hele popup (`invalid`). Het antwoord op een knop is
`{"id": "deur-1", "button": "open", "reason": "clicked"}`; de andere antwoorden veranderen
niet. App 0.4.0 en ouder weigeren deze velden: stuur ze alleen als `popup_actions` in
`features` staat.

### Een foto die ververst

Met `refresh: true` in `teams_ha_link.show_popup` stuurt Home Assistant ongeveer elke seconde
een nieuwe foto zolang de popup open is. Het is een trage diavoorstelling, geen video, en er is
geen geluid; laat een klik een pagina met de camera openen om echt te kijken of te praten. Het
staat standaard uit en vraagt companion-integratie v0.6.0 of later.

- Alleen de foto verandert: de popup houdt zijn grootte en zijn tijd, en een knop die op zijn
  tweede klik wacht, blijft wachten. Een foto met een andere vorm krijgt balken ernaast.
- Een foto die binnenkomt terwijl de vorige nog wordt gecontroleerd, wordt overgeslagen, en na
  een onbruikbare foto blijft de laatste goede staan.
- Het kost meer: elke seconde een foto van je camera, over je broker en naar deze pc. Elke pc
  met een open popup die ververst krijgt zijn eigen foto's, dus twee pc's vragen de camera om
  twee foto's per seconde. Laat het uit voor een camera op een batterij.

In je eigen MQTT-berichten stuur je `{"id": "deur-1", "image": "<base64 JPEG>"}` naar
`teamshalink/laptop_1234/popup/update`, niet retained en hooguit twee keer per seconde, met de
`id` van de popup die open is. De foto is hooguit 384 KiB en 1920 pixels per zijde (het bericht
hooguit 528 KiB). Er komt geen antwoord: de app negeert een bericht voor een andere popup, of
een dat te laat komt. Stop als `popup/result` het antwoord van die popup heeft. App 0.4.0 en
ouder kennen dit topic niet: kijk of `popup_refresh` in `features` staat.

### Een knop die de popup open laat

Normaal sluit een klik de popup. Bij een deur wil je juist zien wie er binnenkomt, en of hij echt
openging. Geef de knop daarvoor `keep_open: true`. Dit vraagt app 0.7.1 en companion-integratie
v0.7.0 of later; zonder de optie verandert er niets.

- Na de klik (met `confirm`: de tweede) krijgt Home Assistant meteen het antwoord, en de popup
  blijft staan. Op de knop staat **Bezig…** en hij is uit: in deze popup kun je er niet nog een
  keer op klikken, dus niets wordt dubbel uitgevoerd. De andere knoppen en de foto blijven werken.
- Home Assistant meldt daarna wat ervan geworden is, met de actie `teams_ha_link.update_popup`.
  De knop wordt groen met een ✓ of rood met een ✕, met "Gelukt", "Mislukt" of je eigen woorden.
  Een schermlezer die meldingen van Windows ondersteunt krijgt het ook door.
- Hoort de app binnen 15 seconden niets, dan staat er **Geen antwoord van Home Assistant**. Je
  weet dan niet of het gelukt is: kijk naar de deur. De app zegt nooit uit zichzelf dat iets
  gelukt is.
- De popup sluit 20 seconden na de klik, hoeveel er ook over was van zijn tijd. Met
  `keep_open_time` kies je 10 tot 60 seconden, en met een klik op de foto of de rechtermuisknop
  sluit je hem eerder. Hij verdwijnt nog steeds meteen als je je scherm deelt of de pc
  vergrendelt, en een nieuwere popup neemt zijn plaats in.

```yaml
# In plaats van het laatste deel van het voorbeeld hierboven; de knop heeft ook keep_open: true.
  - if:
      - condition: template
        value_template: "{{ popup.reason == 'clicked' and popup.button == 'open' }}"
    then:
      - action: lock.unlock
        target:
          entity_id: lock.voordeur
        continue_on_error: true
      - wait_template: "{{ is_state('lock.voordeur', 'unlocked') }}"
        timeout: 10
      - action: teams_ha_link.update_popup
        data:
          device_id: 0123456789abcdef0123456789abcdef
          popup_id: "{{ popup.id }}"
          success: "{{ wait.completed }}"
          message: "{{ 'Van het slot' if wait.completed else 'Niet van het slot' }}"
```

In je eigen MQTT-berichten (alleen als `popup_keep_open` in `features` staat): `"keep_open": true`
in een knop en `"keep_open_time": 20` naast `buttons` in `popup/show`. De klik antwoordt
`{"id": "deur-1", "button": "open", "open": true, "reason": "clicked"}`, en als de popup sluit
volgt nog één `popup/result` zonder `open`: stuur tot dan foto's. Stuur
`{"id": "deur-1", "button": "open", "ok": true, "text": "Geopend"}` naar
`teamshalink/laptop_1234/popup/feedback`, niet retained. `text` is optioneel, hooguit 40 tekens.
Alleen het eerste bericht telt, en alleen voor een aangeklikte knop van de popup die nog open is;
er komt geen antwoord.

Elk antwoord met de reden `clicked` heeft ook `elapsed_ms`: hoeveel milliseconden na het verzoek
je klikte. Vergelijk dat met de tijd sinds je het verzoek stuurde; is het verschil meer dan 10
seconden, negeer de klik dan. Staan de topics één voor één in de ACL van je broker, voeg dan
`popup/feedback` toe: Home Assistant schrijft het en deze pc leest het.

## 10. Het venster en het pictogram

Aan het pictogram zie je in één oogopslag hoe het ervoor staat:

| Pictogram | Betekenis |
|---|---|
| zonder stip | Niets bijzonders |
| rode stip | In een vergadering |
| oranje stip | In een vergadering en gedempt |
| grijs | Geen verbinding met MQTT |

Met de linkermuisknop open je het venster. Met de rechtermuisknop krijg je het menu:
**Openen**, **Verbinden/Verbinding verbreken**, **Starten met Windows** en **Afsluiten**.
Sluit je het venster, dan verdwijnt alleen het venster; de app blijft draaien. Met
**Afsluiten** stop je hem echt.

Het venster heeft links een menu (bovenaan als het venster smal is), met daaronder de
verbindingsstatus en de broker:

- **Overzicht**: één zin over je toestand, tijdens een vergadering met daaronder microfoon,
  camera en scherm; per
  probleem een blok met een knop naar de plek waar je het oplost (het menu toont hoeveel het
  er zijn); de aanbiedingen om te installeren; en je vergadertijd: een staaf per dag voor de
  laatste 14 dagen, plus vandaag, gisteren, deze week, vorige week en het totaal.
- **Sensoren**: per sensor de waarde die Home Assistant nu krijgt, met een schakelaar waar
  je hem kunt uitzetten (uit is "niet gestuurd"; "onbekend" is niet hetzelfde als "nee"), en
  de beperkte functies. De rij toont wat de app echt stuurt: kon een wijziging niet worden
  opgeslagen (een veld bij **Verbinding** moet verbeterd worden, of het opslaan mislukte), dan
  staat er "nog niet toegepast" onder de waarde.
- **Meldingen**: wat Home Assistant mag laten zien terwijl je je scherm deelt en tijdens een
  gesprek.
- **Verbinding**: alles uit hoofdstuk 5 en 6. De zeldzame opties (zelfondertekend
  certificaat, CA-certificaat, MQTT-versie, apparaat-id, discovery-prefix, MQTT-discovery en
  wat Home Assistant mag wijzigen) staan ingeklapt onder **Geavanceerd**. Onderaan verschijnt
  een balk zolang een wijziging in de verbinding nog niet is toegepast; naar een ander
  onderdeel gaan past hem toe.
- **Algemeen**: starten met Windows, **Updates** (zie [Bijwerken](#bijwerken)), thema, taal,
  **Statistieken wissen** en **App-gegevens verwijderen**.
- **Over**: versie, architectuur, licentie, links naar deze handleiding, **Zoeken naar
  updates**, **Logmap openen** en **Diagnose kopiëren** (zonder wachtwoorden; handig als je
  een probleem meldt).

Op Windows gebruikt de app het lettertype Segoe UI van de pc zelf, en de halfvette variant
voor titels; een bestand dat ontbreekt, groter is dan 32 MiB of beschadigd is, slaat hij
over, en dan gebruikt hij het lettertype dat in de app zit.

## 11. Problemen oplossen

**Er draaien twee exemplaren tegelijk.**
Normaal haalt een tweede start alleen het draaiende venster naar voren. Draaien er toch twee,
dan nemen ze om beurten dezelfde MQTT-verbinding over. Sluit beide af via het systeemvak en
start er één. Het logboek zegt bij elke start hoe de app besloot dat hij het enige exemplaar
is ("single instance: this is the first instance", met de reden), en het draaiende exemplaar
logt latere starts die hem vonden ("another launch asked for the window", hooguit eens per
10 seconden); stuur die
regels mee als je het meldt.

**De verbindingsstatus blijft op "Niet verbonden" of "Verbinden…" staan.**
Controleer adres, poort en soort verbinding. Horen poort en soort verbinding bij elkaar (1883 met TCP,
8883 met TLS)? Kloppen gebruikersnaam en wachtwoord? In het logbestand (Over → **Logmap
openen**) staat wat er misging.

**Er staat "gepauzeerd (niet op het thuisnetwerk)".**
Je huidige router staat niet in de lijst bij Alleen thuis verbinden. Klik thuis op **Huidig netwerk
gebruiken**, of maak de lijst leeg.

**Aanwezigheid blijft "onbekend".**
De app leest de logbestanden van Teams. Start Teams en zet je status één keer om; dan
verschijnt hij. Alleen de nieuwe Teams wordt ondersteund.

**"Teams microphone muted" blijft onbekend tijdens een vergadering.**
De app zoekt de dempknop in het vergadervenster van Teams en kent deze opschriften:
**Microfoon dempen** / **Microfoon niet meer dempen**, **Dempen** / **Dempen opheffen**,
**Mute** / **Unmute** en **Mute mic** / **Unmute mic** (**Unmute mic** is aangenomen als
tegenhanger van het gedocumenteerde **Mute mic**, niet gemeten). Gebruikt Teams een ander opschrift (een andere taal,
of na een Teams-update), dan blijft de stand onbekend, en tijdens een gesprek ook **Screen
sharing**. Het logboek van de app meldt dan één keer per gesprek dat de microfoonknop niet
herkend is (met alleen het aantal vensters en knoppen dat hij bekeek). "In meeting" en de
andere signalen werken gewoon door.

**"Video on" blijft uit met een virtuele camera.**
Met een virtuele camera (bijvoorbeeld NVIDIA Broadcast of OBS) gebruikt dat programma de echte
camera, en ziet Windows misschien niet dat Teams er een gebruikt. Sinds app 0.7.2 zoekt de app
daarom ook de cameraknop in het vergadervenster van Teams, met deze opschriften: **Camera inschakelen** /
**Camera uitschakelen** en **Turn camera on** / **Turn camera off**. De Nederlandse opschriften
zijn gemeten in de desktop-app van Teams (januari 2027). De Engelse komen uit Microsofts uitleg
over Teams in de browser en zijn in de desktop-app nog niet gemeten, dus in een Engelstalige
Teams herkent de app de knop misschien niet. Dan volgt hij alleen wat Windows meldt, en staat er
één keer per gesprek in het logboek dat de cameraknop niet herkend is. Met een echte virtuele
camera is dit nog niet geprobeerd. De knop kan *Video on* alleen
aanzetten: zegt Windows dat Teams de camera gebruikt, dan telt dat. Met een virtuele camera kan
het tot ongeveer 15 seconden duren voor een wijziging te zien is.

**Het venster verdwijnt even en komt vanzelf terug.**
Windows heeft het grafische stuurprogramma herstart, bijvoorbeeld tijdens een update daarvan.
De app bouwt zijn venster na een paar seconden opnieuw op; Teams en de verbinding met Home
Assistant lopen door, en wat je aan het typen was blijft staan. De pagina begint weer
bovenaan. Voelt het venster daarna trager, dan tekent Windows het misschien zonder de
videokaart (in het logbestand staat dan "drawn without the graphics card"); start de app
opnieuw om de videokaart weer te gebruiken. Blijft het stuurprogramma uitvallen (meer dan 5
keer in 10 minuten, of het venster lukt niet meer), dan meldt de app dat in een melding en
stopt hij, en staat de pc in Home Assistant op niet beschikbaar. In het logbestand (Over →
**Logmap openen**, of `%LOCALAPPDATA%\TeamsHaLink\logs`) staat dan "the app stops" met de
reden. Start de app weer zodra het stuurprogramma werkt.

Eén geval kan de app niet opvangen: crasht het grafische stuurprogramma zelf binnen de app, dan
sluit Windows de app meteen af, zonder melding of regel in het logbestand. Start de app dan
opnieuw; gebeurt het vaker, werk dan het grafische stuurprogramma bij.

**Er verschijnen geen meldingen.**
Kijk in Windows bij **Instellingen → Systeem → Meldingen**: meldingen moeten aan staan, ook
voor "Teams HA Link". In de focusmodus ("Niet storen") houdt Windows meldingen tegen. De
snelkoppeling in het Startmenu moet bestaan; de app maakt hem bij elke start opnieuw aan.

**Er staat iets bij "Beperkte functies".**
Windows heeft een functie geweigerd, vaak door een bedrijfsbeleid. De rest werkt door. De
app vraagt nooit om beheerdersrechten om dit op te lossen.

**"Gebruik van microfoon en camera" is beperkt, en Microphone in use, Camera in use of Video on is onbekend.**
De app vraagt Windows welke apps een microfoon of camera gebruiken. Kan Windows dat niet
beantwoorden, dan valt de app terug op de privacy-instellingen in het register. Recente
Windows-builds (gezien op build 26300) houden daar geen gebruikstijden meer bij. De app toont
deze sensoren dan als onbekend in plaats van "niet in gebruik", zodat een automatisering
nooit op een verkeerde "uit" reageert.
Windows N en KN zonder Media Feature Pack kunnen het cameragebruik helemaal niet melden: daar
gebruikt de app voor de camera het register, of toont hij de functie als beperkt. Installeer
het Media Feature Pack (een optionele functie in de Windows-instellingen) om dit op te lossen.
De eerste paar seconden na het starten van de app is de camera onbekend, tot Windows zijn
eerste melding stuurt.

**"De broker verbreekt de verbinding steeds direct na het verbinden".**
Elke keer dat de app verbinding maakt, valt die binnen een paar seconden weer weg. Tot dat
is opgelost, probeert de app maar eens in de paar minuten opnieuw. Meestal zit het in een
van deze twee dingen:

- **Twee pc's gebruiken hetzelfde apparaat-id**, bijvoorbeeld nadat je de instellingen naar
  een nieuwe laptop hebt gekopieerd. De broker gooit er dan steeds één van de twee uit. Geef
  elke pc bij Verbinding → Geavanceerd een eigen **Apparaat-id**.
- **Er staat een te groot retained bericht** op een van de topics van de app (de
  opdracht-topics onder `teamshalink/<apparaat-id>/` of `homeassistant/status`). De app
  weigert pakketten groter dan 1 MiB en moet dan de verbinding verbreken, en de broker
  stuurt hetzelfde bericht na elke nieuwe verbinding opnieuw. Verwijder dat bericht,
  bijvoorbeeld in Home Assistant met **mqtt.publish** naar dat topic met een lege payload en
  *retain* aan, of met een programma als MQTT Explorer.

**De entiteiten in Home Assistant staan op "niet beschikbaar".**
Dat klopt zolang de app niet draait, de pc slaapt of je niet op je thuisnetwerk zit. Na een
herstart van Home Assistant stuurt de app alles vanzelf opnieuw.

## 12. De app verwijderen

1. Ga in het venster naar **Algemeen → App-gegevens verwijderen** en bevestig. Je
   instellingen, statistieken, logbestanden, de autostart, de snelkoppeling in het
   Startmenu en de geïnstalleerde kopie in `%LOCALAPPDATA%\Programs\TeamsHaLink\`
   verdwijnen, en de app sluit af. Zolang de geïnstalleerde exe draait, kan hij niet
   worden verwijderd. Hij gaat daarom als `teams-ha-link-removed-….exe` naar je map voor
   tijdelijke bestanden (`%TEMP%`). Windows maakt die map niet altijd vanzelf leeg:
   verwijder het bestand daar, of laat Schijfopruiming of Opslaginzicht het doen. Lukt
   het verplaatsen niet, dan wordt de exe in zijn eigen map hernoemd en vertelt de app
   welk bestand je moet verwijderen. Staan er nog oudere kopieën van de app in die map (zie hoofdstuk 3), dan
   toont de app die en vraagt hij of ze ook weg mogen.
2. Heb je ook een gedownloade kopie bewaard, verwijder die exe dan.
3. Was de app met de broker verbonden, dan wist hij daar ook zijn blijvende berichten, zodat
   Home Assistant het apparaat "Teams HA Link (pc-naam)" verwijdert. Was hij niet verbonden,
   verwijder dat apparaat dan zelf bij de MQTT-integratie. Heeft de app gewaarschuwd dat een
   andere pc hetzelfde apparaat-id gebruikt, dan laat hij die berichten staan en meldt hij
   het apparaat alleen offline. Omdat beide pc's dat apparaat delen, staan de entiteiten
   van de andere pc dan ook op niet beschikbaar tot die weer iets publiceert, net als na
   gewoon afsluiten. Dat weet hij alleen door die waarschuwing: zag deze pc de
   gegevens van de andere pc alleen als bewaard bericht van eerder (nog geen waarschuwing),
   dan worden de berichten voor dat apparaat-id gewist, net als na een herinstallatie. De
   andere pc stuurt ze opnieuw zodra hij weer verbinding maakt.

Liever met de hand? Sluit de app af, zet **Starten met Windows** uit, en verwijder de exe,
de map `%LOCALAPPDATA%\Programs\TeamsHaLink\`, de map `%LOCALAPPDATA%\TeamsHaLink\` en de
snelkoppeling "Teams HA Link" in het Startmenu.

## 13. Privacy

- De app leest de logbestanden van Teams alleen om je status, gesprekken en demping te
  bepalen. Alleen die status blijft bewaard. Logregels, chatberichten, namen en titels van
  vergaderingen worden nooit opgeslagen of verstuurd.
- De app praat nooit met Microsoft en heeft je Teams-login niet nodig.
- Gegevens gaan alleen naar de MQTT-broker die je zelf instelt.
- Om naar updates te kijken, vraagt de app eens per dag aan GitHub (`api.github.com`) welke
  release de nieuwste is, en downloadt die release van GitHub. Het verzoek is anoniem: geen
  account, geen apparaat-id, geen pc- of gebruikersnaam; de User-Agent zegt alleen
  `TeamsHaLink/` en de versie van de app. **Updates → Niet zoeken** zet dit uit.
- Voor **Audio output** leest de app alleen het soort en de naam van je
  communicatie-afspeelapparaat uit Windows, nooit geluid. De naam (zoals Windows hem toont,
  hooguit 64 tekens) gaat alleen naar je broker als je **Naam van het geluidsapparaat naar
  Home Assistant sturen** aanzet (standaard uit).
- Voor **Idle minutes** vraagt de app Windows alleen *wanneer* je laatste invoer met
  toetsenbord, muis, aanraking of pen was (`GetLastInputInfo`). Er zijn geen hooks: de app
  ziet nooit welke toets of knop het was en slaat niets op; alleen het aantal minuten gaat
  naar je eigen broker. De geschiedenis in Home Assistant laat wel zien wanneer je actief
  bent. Staat standaard aan; **Inactieve minuten naar Home Assistant sturen** zet het uit.
- Voor **Displays**, **External display** en **On AC power** vraagt de app Windows alleen
  hoeveel beeldschermen actief zijn, hoe ze zijn aangesloten en of de pc op netstroom
  draait. Nooit een naam, serienummer of resolutie. De geschiedenis kan wel laten zien
  wanneer een laptop aan een bureau stond.
- Voor **Screen sharing** leest de app tijdens een Teams-gesprek de opschriften van de knoppen
  in de Teams-vensters (dezelfde blik die de dempknop leest) en kijkt of **Delen stoppen**
  erbij staat. Hij maakt of ziet nooit een schermbeeld; alleen aan, uit of onbekend gaat naar
  je broker. **Scherm delen in Teams herkennen** zet het uit.
- De foto van een camerapopup gaat over je broker (net als die van een uitgebreide melding),
  dus wie daar `teamshalink/<apparaat-id>/popup/show` en `popup/update` mag lezen, kan hem zien; bescherm je
  broker met TLS en een ACL. Op de pc blijft de foto alleen in het geheugen: hij wordt nooit
  naar schijf of naar het logboek geschreven, en is weg zodra de popup sluit.
- Het **Adres van Home Assistant** voor pagina's uit een camerapopup blijft op deze pc, in het
  instellingenbestand van de app. Het gaat nooit naar de broker, het logboek of de diagnose. Met **Open pagina's in de Home
  Assistant-app** aan vraagt een klik aan Windows welke webapps Edge voor jou heeft
  geïnstalleerd; dat antwoord wordt alleen met dat adres vergeleken, en niet bewaard, verstuurd
  of gelogd.
- De eigen logbestanden van de app (`%LOCALAPPDATA%\TeamsHaLink\logs\`) bevatten geen
  wachtwoorden en geen Teams-inhoud, en zijn beperkt tot 5 bestanden van 1 MB.
- In de diagnose die je kunt kopiëren staan geen wachtwoorden en geen hostnamen.

---

Teams HA Link is niet verbonden aan, goedgekeurd door of gesponsord door Microsoft.
"Microsoft Teams" is een handelsmerk van Microsoft Corporation.
