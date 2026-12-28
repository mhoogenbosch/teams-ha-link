//! UI strings in English and Dutch.

use super::audiooutput::AudioOutput;
use super::presence::Presence;
use super::settings::{LanguagePref, Problem};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Nl,
}

impl Lang {
    /// Resolves the preference; `windows_ui_is_dutch` comes from the Windows UI language.
    pub fn resolve(pref: LanguagePref, windows_ui_is_dutch: bool) -> Lang {
        match pref {
            LanguagePref::English => Lang::En,
            LanguagePref::Dutch => Lang::Nl,
            LanguagePref::System => {
                if windows_ui_is_dutch {
                    Lang::Nl
                } else {
                    Lang::En
                }
            }
        }
    }
}

macro_rules! strings {
    ($($key:ident => $en:expr, $nl:expr;)*) => {
        /// Translatable string keys.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum T { $($key),* }

        impl T {
            /// All keys (for tests).
            pub const ALL: &'static [T] = &[$(T::$key),*];

            pub fn get(self, lang: Lang) -> &'static str {
                match lang {
                    Lang::En => match self { $(T::$key => $en),* },
                    Lang::Nl => match self { $(T::$key => $nl),* },
                }
            }
        }
    };
}

strings! {
    NavOverview => "Overview", "Overzicht";
    NavSensors => "Sensors", "Sensoren";
    NavNotifications => "Notifications", "Meldingen";
    NavConnection => "Connection", "Verbinding";
    NavAbout => "About", "Over";
    NavProblems => "problems: {}", "problemen: {}";

    OvInMeeting => "You are in a meeting", "Je zit in een vergadering";
    OvNotInMeeting => "You are not in a meeting", "Je zit niet in een vergadering";
    OvMeetingUnknown => "Not known whether you are in a meeting", "Niet bekend of je in een vergadering zit";
    OvTeamsNotRunning => "Teams is not running", "Teams draait niet";
    OvTeamsNotRunningSub => "As soon as Teams runs, you see here what the app sees.", "Zodra Teams draait, zie je hier wat de app ziet.";
    OvNothingKnown => "Nothing known yet", "Nog niets bekend";
    OvNothingKnownSub => "The app cannot tell yet whether Teams is running. Sensors shows what Home Assistant gets.", "De app kan nog niet zien of Teams draait. Bij Sensoren zie je wat Home Assistant krijgt.";
    OvFirstStart => "Not connected to Home Assistant yet", "Nog niet verbonden met Home Assistant";
    OvFirstStartSub => "First fill in your MQTT broker, under Connection.", "Vul eerst je MQTT-broker in, bij Verbinding.";
    OvToConnection => "Go to Connection", "Naar Verbinding";
    OvMicMuted => "microphone muted", "microfoon gedempt";
    OvMicOn => "microphone on", "microfoon aan";
    OvMicUnknown => "microphone unknown", "microfoon onbekend";
    OvCamOn => "camera on", "camera aan";
    OvCamOff => "camera off", "camera uit";
    OvCamUnknown => "camera unknown", "camera onbekend";
    OvScreenShared => "screen shared", "scherm gedeeld";
    OvScreenNotShared => "screen not shared", "scherm niet gedeeld";
    OvScreenUnknown => "screen sharing unknown", "scherm delen onbekend";

    PrNoConnection => "No connection to the broker", "Geen verbinding met de broker";
    PrCertChanged => "No connection: the broker has a different certificate", "Geen verbinding: de broker heeft een ander certificaat";
    PrInvalidSettings => "The connection settings are not right", "De verbindingsgegevens kloppen niet";
    PrInvalidSettingsText => "Fix the fields marked in red under Connection.", "Verbeter de rood gemarkeerde velden bij Verbinding.";
    PrPlaintext => "The connection is not encrypted", "De verbinding is niet versleuteld";
    PrSelfSigned => "Self-signed certificate", "Zelfondertekend certificaat";
    PrTls => "TLS could not be set up", "TLS kon niet worden ingesteld";
    PrRapid => "The broker keeps closing the connection", "De broker verbreekt steeds de verbinding";
    PrDuplicate => "Another PC uses the same device id", "Een andere pc gebruikt hetzelfde apparaat-id";
    PrViewCertificate => "View certificate", "Certificaat bekijken";

    SensorsTitle => "What Home Assistant sees", "Dit ziet Home Assistant";
    SensorsSub => "The values of this moment. What has a switch, you can turn off: then the app does not send it.", "De waarden van dit moment. Wat een schakelaar heeft, kun je uitzetten: dan stuurt de app het niet.";
    GroupTeams => "You in Teams", "Jij in Teams";
    GroupPc => "This PC", "Deze pc";
    NotSent => "not sent", "niet gestuurd";
    AudioDeviceNameRow => "Name of the sound device", "Naam van het geluidsapparaat";
    ScreenSharingSensorHelp => "Only looks whether Teams shows its Stop sharing button, never at your screen. A best effort: a share that just began can take up to about 15 seconds to be noticed, and sharing from other apps is not seen.", "Kijkt alleen of Teams de knop Delen stoppen toont, nooit naar je scherm. Een zo goed mogelijke poging: een net begonnen deelsessie kan tot ongeveer 15 seconden onopgemerkt blijven, en delen vanuit andere apps ziet de app niet.";

    NotifSub => "What Home Assistant may show on this PC.", "Wat Home Assistant op deze pc mag laten zien.";
    GroupWhileSharing => "While you share your screen", "Tijdens het delen van je scherm";
    WhileSharingHelp => "Toasts from Home Assistant are held back while you share your screen in Teams. When the app cannot tell, the toast is shown.", "Meldingen van Home Assistant worden tegengehouden terwijl je in Teams je scherm deelt. Als de app het niet weet, wordt de melding getoond.";
    SharingOffHint => "Turn on Screen sharing under Sensors to use this.", "Zet Scherm delen bij Sensoren aan om dit te gebruiken.";
    CameraPopups => "Camera popups", "Camerapopups";
    NotShown => "not shown", "niet getoond";
    SharingNotDetected => "sharing is not detected", "delen wordt niet herkend";
    PopupsWhileSharingHelp => "As far as the app sees the sharing: for that, Screen sharing under Sensors must be on.", "Voor zover de app het delen ziet: daarvoor moet Scherm delen bij Sensoren aan staan.";
    GroupDuringCall => "During a call", "Tijdens een gesprek";

    ConnSub => "The MQTT broker of your Home Assistant.", "De MQTT-broker van je Home Assistant.";
    Advanced => "Advanced", "Geavanceerd";

    StatsRow => "Meeting statistics", "Vergaderstatistieken";
    AppDataRow => "The app and all your settings", "De app en al je instellingen";
    RemoveDataHelp => "Removes your settings, statistics, logs and the installed app from this PC, and quits.", "Verwijdert je instellingen, statistieken, logbestanden en de geïnstalleerde app van deze pc, en sluit de app af.";

    HelpGroup => "Need help?", "Hulp nodig?";
    DiagnosticsHelp => "The diagnostics contain no password.", "De diagnose bevat geen wachtwoord.";
    ReadMore => "Read more", "Meer lezen";

    Teams => "Teams", "Teams";
    Presence => "Presence", "Aanwezigheid";
    Meeting => "Meeting", "Vergadering";
    TeamsMic => "Teams microphone", "Teams-microfoon";
    Video => "Video", "Video";
    Mic => "Microphone", "Microfoon";
    Camera => "Camera", "Camera";
    SystemMic => "System microphone", "Systeemmicrofoon";
    Locked => "Lock", "Vergrendeling";
    AudioOutput => "Audio output", "Audio-uitvoer";
    Idle => "Idle minutes", "Inactieve minuten";
    ScreenSharing => "Screen sharing", "Scherm delen";
    HomeNetwork => "Home network", "Thuisnetwerk";

    Running => "running", "actief";
    NotRunning => "not running", "niet actief";
    InMeeting => "in a meeting", "in vergadering";
    NotInMeeting => "not in a meeting", "geen vergadering";
    Muted => "muted", "gedempt";
    Unmuted => "unmuted", "niet gedempt";
    InUse => "in use", "in gebruik";
    Sharing => "sharing", "gedeeld";
    NotSharing => "not sharing", "niet gedeeld";
    NotInUse => "not in use", "niet in gebruik";
    On => "on", "aan";
    Off => "off", "uit";
    LockedState => "locked", "vergrendeld";
    UnlockedState => "unlocked", "ontgrendeld";
    HeadsetState => "headset", "headset";
    SpeakersState => "speakers", "speakers";
    OtherOutputState => "other device", "ander apparaat";
    Unknown => "unknown", "onbekend";
    AtHome => "at home", "thuis";
    Away => "away", "niet thuis";
    AnyNetwork => "any network", "elk netwerk";

    MqttConnected => "connected", "verbonden";
    MqttConnecting => "connecting…", "verbinden…";
    MqttDisconnected => "disconnected", "niet verbonden";
    MqttDisabled => "switched off", "uitgeschakeld";
    MqttNotConfigured => "not set up yet", "nog niet ingesteld";
    MqttAway => "paused (not on the home network)", "gepauzeerd (niet op het thuisnetwerk)";

    Totals => "Meeting time, last 14 days", "Vergadertijd, laatste 14 dagen";
    DaysAgo => "{} days ago", "{} dagen geleden";
    TodayLower => "today", "vandaag";
    NoStatsYet => "No meetings counted yet. After your first meeting, your meeting time shows here.", "Nog geen vergaderingen geteld. Na je eerste vergadering zie je hier je vergadertijd.";
    HoursShort => "h", "u";
    Today => "Today", "Vandaag";
    Yesterday => "Yesterday", "Gisteren";
    ThisWeek => "This week", "Deze week";
    LastWeek => "Last week", "Vorige week";
    Total => "Total", "Totaal";
    MinutesShort => "min", "min";
    MeetingsWord => "meetings", "vergaderingen";

    PresenceAvailable => "available", "beschikbaar";
    PresenceBusy => "busy", "bezet";
    PresenceDnd => "do not disturb", "niet storen";
    PresenceAway => "away", "afwezig";
    PresenceBrb => "be right back", "ben zo terug";
    PresenceInMeeting => "in a meeting", "in een vergadering";
    PresenceInCall => "in a call", "in gesprek";
    PresencePresenting => "presenting", "presenteert";
    PresenceOffline => "offline", "offline";

    Host => "Address", "Adres";
    Port => "Port", "Poort";
    Transport => "Connection type", "Soort verbinding";
    Protocol => "MQTT version", "MQTT-versie";
    WsPath => "WebSocket path", "WebSocket-pad";
    Username => "Username", "Gebruikersnaam";
    Password => "Password", "Wachtwoord";
    PasswordClear => "Remove password", "Wachtwoord verwijderen";
    AllowSelfSigned => "Allow self-signed certificate", "Zelfondertekend certificaat toestaan";
    SelfSignedWarning => "Warning: the broker's certificate is not checked by a certificate authority. The app trusts the first certificate it sees and refuses a different one until you confirm it, so check its fingerprint once under Connection, Advanced.", "Let op: het certificaat van de broker wordt niet door een certificaatautoriteit gecontroleerd. De app vertrouwt het eerste certificaat dat hij ziet en weigert een ander certificaat tot je dat bevestigt; controleer de vingerafdruk dus één keer bij Verbinding, Geavanceerd.";
    CertPinned => "Trusted certificate (SHA-256):", "Vertrouwd certificaat (SHA-256):";
    CertNotPinnedYet => "No certificate trusted yet: the first certificate the broker presents will be trusted.", "Nog geen certificaat vertrouwd: het eerste certificaat dat de broker laat zien, wordt vertrouwd.";
    CertPinHelp => "Compare with: openssl x509 -noout -fingerprint -sha256 -in <broker certificate>", "Vergelijk met: openssl x509 -noout -fingerprint -sha256 -in <brokercertificaat>";
    CertChangedWarning => "The broker presented a different certificate than the trusted one, so the app does not connect. If you replaced the broker certificate yourself, check the new fingerprint and trust it under Connection. Otherwise someone may be pretending to be your broker.", "De broker liet een ander certificaat zien dan het vertrouwde, dus de app verbindt niet. Heb je het brokercertificaat zelf vervangen, controleer dan de nieuwe vingerafdruk en vertrouw hem bij Verbinding. Zo niet, dan doet iemand zich misschien voor als jouw broker.";
    CertNewFingerprint => "New certificate (SHA-256):", "Nieuw certificaat (SHA-256):";
    CertTrustNew => "Trust the new certificate", "Nieuw certificaat vertrouwen";
    DuplicateDeviceIdWarning => "Another PC uses the same device id. The two overwrite each other's state in Home Assistant and can mark each other offline. Give one of them a different device id under Connection, Advanced.", "Een andere pc gebruikt hetzelfde apparaat-id. De twee overschrijven elkaars status in Home Assistant en kunnen elkaar offline melden. Geef een van beide een ander apparaat-id bij Verbinding, Geavanceerd.";
    PlaintextAlso => "Also:", "Verder:";
    PlaintextPublicShort => "the broker is not on a private network", "de broker staat niet op een privénetwerk";
    PlaintextCredentialsShort => "your username and password are sent readable", "je gebruikersnaam en wachtwoord gaan leesbaar over de lijn";
    PlaintextAnyNetworkShort => "without a home network this also happens on other networks", "zonder thuisnetwerk gebeurt dit ook op andere netwerken";
    PlaintextCredentialsWarning => "Warning: your MQTT username and password are sent without encryption. Anyone on the same network can read them. Use TLS.", "Let op: je MQTT-gebruikersnaam en -wachtwoord gaan onversleuteld over het netwerk. Iedereen op hetzelfde netwerk kan ze lezen. Gebruik TLS.";
    PlaintextAnyNetworkWarning => "Warning: no TLS and no home network set. On other networks (office, hotel, train) your data is sent unencrypted too. Use TLS, or set your home network under Connection.", "Let op: geen TLS en geen thuisnetwerk ingesteld. Ook op andere netwerken (kantoor, hotel, trein) gaan je gegevens dan onversleuteld over de lijn. Gebruik TLS, of stel bij Verbinding je thuisnetwerk in.";
    RapidDisconnectsWarning => "The broker closes the connection right after connecting (possible causes: another device with the same device id, or an oversized retained message on a subscribed topic). Reconnecting slowly until this is solved; see the manual.", "De broker verbreekt de verbinding steeds direct na het verbinden (mogelijke oorzaken: een ander apparaat met hetzelfde apparaat-id, of een te groot retained bericht op een topic waar de app op geabonneerd is). Tot dat is opgelost, verbindt de app langzaam opnieuw; zie de handleiding.";
    CaFile => "CA certificate", "CA-certificaat";
    PlaintextWarning => "Warning: this connection is not encrypted and the broker is not on a private network. Your MQTT password and data travel in plain text. Use TLS.", "Let op: deze verbinding is niet versleuteld en de broker staat niet op een privénetwerk. Je MQTT-wachtwoord en gegevens gaan leesbaar over het internet. Gebruik TLS.";
    DiscoveryPrefix => "Discovery prefix", "Discovery-prefix";
    DeviceId => "Device id", "Apparaat-id";
    HomeSection => "Only connect at home", "Alleen thuis verbinden";
    HomeHelp => "Only connect when the router (default gateway) has one of these MAC addresses. Leave empty to always connect.", "Alleen verbinden als de router (standaardgateway) een van deze MAC-adressen heeft. Laat leeg om altijd te verbinden.";
    UseCurrentNetwork => "Use current network", "Huidig netwerk gebruiken";
    Remove => "Remove", "Verwijderen";
    AddMac => "Add", "Toevoegen";
    GeneralSection => "General", "Algemeen";
    StartWithWindows => "Start with Windows", "Starten met Windows";
    Theme => "Theme", "Thema";
    ThemeSystem => "Like Windows", "Zoals Windows";
    ThemeLight => "Light", "Licht";
    ThemeDark => "Dark", "Donker";
    Language => "Language", "Taal";
    LangSystem => "Like Windows", "Zoals Windows";
    Saved => "Saved.", "Opgeslagen.";
    Save => "Save", "Opslaan";
    YesLower => "yes", "ja";
    NoLower => "no", "nee";
    PasswordSavedHint => "saved, type to replace", "opgeslagen, typ om te vervangen";
    PasswordClearPending => "removed when saved", "wordt verwijderd bij opslaan";
    ConnectionHelp => "Connection changes apply when you press Enter, leave the field or click Save.", "Wijzigingen in de verbinding gaan in als je op Enter drukt, het veld verlaat of op Opslaan klikt.";
    HostHelp => "Name or IP address of your broker, without mqtt:// and without port.", "Naam of IP-adres van je broker, zonder mqtt:// en zonder poort.";
    TransportHelp => "Choose TLS (or WSS) whenever your broker supports it.", "Kies TLS (of WSS) als je broker dat ondersteunt.";
    PortHelp => "Usually 1883 for TCP and 8883 for TLS.", "Meestal 1883 voor TCP en 8883 voor TLS.";
    ProtocolHelp => "Version 5 works with Mosquitto and other current brokers. Choose 3.1.1 only for an old broker.", "Versie 5 werkt met Mosquitto en andere actuele brokers. Kies 3.1.1 alleen voor een oude broker.";
    CaFileHelp => "Optional: a PEM file with your own CA certificate.", "Optioneel: een PEM-bestand met je eigen CA-certificaat.";
    PrefixHelp => "The MQTT discovery prefix of Home Assistant, usually homeassistant.", "Het MQTT-discoveryvoorvoegsel van Home Assistant, meestal homeassistant.";
    DeviceIdHelp => "Leave empty to use the computer name.", "Laat leeg om de computernaam te gebruiken.";
    HaDiscovery => "Create the entities with MQTT discovery", "Entiteiten aanmaken met MQTT-discovery";
    HaDiscoveryHelp => "Turn off when the Teams HA Link integration in Home Assistant creates the entities itself.", "Zet uit als de integratie Teams HA Link in Home Assistant de entiteiten zelf aanmaakt.";
    RemoteSettings => "Home Assistant may turn MQTT discovery on or off (asks you first)", "Home Assistant mag MQTT-discovery aan- of uitzetten (vraagt het je eerst)";
    AudioDeviceName => "Send the name of the sound device to Home Assistant", "Naam van het geluidsapparaat naar Home Assistant sturen";
    IdleMinutesSetting => "Send the idle minutes to Home Assistant", "Inactieve minuten naar Home Assistant sturen";
    ScreenSharingSetting => "Detect screen sharing in Teams", "Scherm delen in Teams herkennen";
    PopupInMeeting => "Show camera popups", "Camerapopups tonen";
    PopupInMeetingHelp => "A window with a large picture in the bottom-right corner, for example when the doorbell rings. With a locked PC, a Focus session or a full-screen app it always stays away.", "Een venster met een grote foto rechtsonder, bijvoorbeeld als de deurbel gaat. Bij een vergrendelde pc, een focussessie of een app op volledig scherm blijft hij altijd weg.";
    SharingToasts => "Notifications", "Meldingen";
    SharingToastsQueue => "Show afterwards (if still current)", "Daarna tonen (als nog actueel)";
    SharingToastsDrop => "Drop", "Weggooien";
    SharingToastsHelp => "Afterwards: shown when sharing ends, but only within the toast's own time (60 seconds for a plain one); at most 10 wait. A toast with buttons that is not shown tells Home Assistant suppressed.", "Daarna: getoond als het delen stopt, maar alleen binnen de eigen tijd van de melding (60 seconden voor een gewone); er wachten er hoogstens 10. Een melding met knoppen die niet getoond wordt, meldt suppressed aan Home Assistant.";
    IdleMinutesHelp => "Minutes since your last keyboard, mouse, touch or pen input, from Windows. Only that number, only to your own broker: no key presses, no hooks. Its history in Home Assistant shows when you are active; turn it off if you do not want that.", "Minuten sinds je laatste invoer met toetsenbord, muis, aanraking of pen, uit Windows. Alleen dat getal, alleen naar je eigen broker: geen toetsaanslagen, geen hooks. De geschiedenis in Home Assistant laat zien wanneer je actief bent; zet het uit als je dat niet wilt.";
    AudioDeviceNameHelp => "With the sensor Audio output (headset, speakers or other), for example \"Headset (Jabra Evolve2 65)\". Off by default: then only the kind.", "Bij de sensor Audio-uitvoer (headset, speakers of anders), bijvoorbeeld \"Headset (Jabra Evolve2 65)\". Standaard uit: dan alleen het soort.";
    RemoteSettingsHelp => "Through the Teams HA Link integration. Each change needs your Allow on this PC. Home networks, broker, password and TLS settings never.", "Via de integratie Teams HA Link. Elke wijziging vraagt eerst om Toestaan op deze pc. Thuisnetwerken, broker-, wachtwoord- en TLS-instellingen nooit.";
    ConfirmTitle => "Home Assistant wants to change a setting", "Home Assistant wil een instelling wijzigen";
    ConfirmDiscoveryOff => "Turn off MQTT discovery? The Teams HA Link integration then creates the entities.", "MQTT-discovery uitzetten? De integratie Teams HA Link maakt dan de entiteiten.";
    ConfirmDiscoveryOn => "Turn MQTT discovery back on?", "MQTT-discovery weer aanzetten?";
    Allow => "Allow", "Toestaan";
    Decline => "Decline", "Weigeren";
    DontAskAgain => "Don't ask again", "Niet meer vragen";
    ChangedTitle => "Setting changed by Home Assistant", "Instelling gewijzigd door Home Assistant";
    ChangedDiscoveryOff => "MQTT discovery is now off.", "MQTT-discovery staat nu uit.";
    ChangedDiscoveryOn => "MQTT discovery is now on.", "MQTT-discovery staat nu aan.";
    PendingApply => "Not applied yet: press Enter, leave the field or click Save.", "Nog niet toegepast: druk op Enter, verlaat het veld of klik op Opslaan.";
    NotSaved => "Not saved: fix the fields marked in red.", "Niet opgeslagen: verbeter de rood gemarkeerde velden.";
    DataSection => "Data", "Gegevens";
    ResetStats => "Reset statistics", "Statistieken wissen";
    ResetStatsConfirm => "Really reset all meeting statistics? This cannot be undone.", "Echt alle vergaderstatistieken wissen? Dit kan niet ongedaan worden gemaakt.";
    RemoveData => "Remove app data", "App-gegevens verwijderen";
    RemoveDataConfirm => "This removes your settings, statistics, logs, the autostart entry, the Start-menu shortcut and the installed copy of the app, and then quits. A copy you started from another folder stays. Continue?", "Dit verwijdert je instellingen, statistieken, logbestanden, de autostart, de snelkoppeling in het Startmenu en de geïnstalleerde kopie van de app, en sluit daarna de app af. Een kopie die je vanuit een andere map startte, blijft staan. Doorgaan?";

    InstallOffer => "This copy is not installed and runs from where it was saved, for example Downloads. Install it for this user in {} so the shortcut and autostart keep working? No administrator rights are needed.", "Deze kopie is niet geïnstalleerd en draait vanaf de plek waar hij is opgeslagen, bijvoorbeeld Downloads. Installeren voor deze gebruiker in {}, zodat de snelkoppeling en de autostart blijven werken? Je hebt geen beheerdersrechten nodig.";
    InstallButton => "Install for this user", "Installeren voor deze gebruiker";
    InstallDontAsk => "Don't ask again", "Niet meer vragen";
    InstallFailed => "Installing did not work: {}", "Installeren is niet gelukt: {}";
    InstallProgress => "Installing, step {} of {}: {}", "Installeren, stap {} van {}: {}";
    InstallStepCopy => "copying the app to the install folder", "de app naar de installatiemap kopiëren";
    InstallStepStart => "starting the installed copy", "de geïnstalleerde kopie starten";
    InstallStepShortcut => "updating the Start-menu shortcut", "de snelkoppeling in het Startmenu bijwerken";
    InstallStepAutostart => "updating Start with Windows", "Starten met Windows bijwerken";
    InstallDone => "Installed. This copy closes now and the installed copy takes over.", "Geïnstalleerd. Deze kopie sluit nu en de geïnstalleerde kopie neemt het over.";
    DeleteDownloadOffer => "The app is installed. Delete the downloaded copy at {}?", "De app is geïnstalleerd. De gedownloade kopie in {} verwijderen?";
    DeleteDownload => "Delete download", "Download verwijderen";
    KeepDownload => "Keep it", "Bewaren";
    RemovedLeftBehind => "The running app could not be moved to the temp folder, so it was renamed in its folder. Delete this file yourself once the app has closed: {}", "De draaiende app kon niet naar de map voor tijdelijke bestanden, dus hij is in zijn eigen map hernoemd. Verwijder dit bestand zelf zodra de app is afgesloten: {}";
    RemovedFailed => "The installed app could not be removed: {} ({}). Delete it yourself once the app has closed.", "De geïnstalleerde app kon niet worden verwijderd: {} ({}). Verwijder hem zelf zodra de app is afgesloten.";
    RemovedNotCleared => "Not everything could be cleared on the MQTT broker: {} of {} retained messages did not go out. Home Assistant may keep showing this PC; delete its device there yourself.", "Niet alles kon op de MQTT-broker worden gewist: {} van {} bewaarde berichten zijn niet verstuurd. Home Assistant kan deze pc blijven tonen; verwijder het apparaat daar zelf.";
    RemovedClearUnknown => "It is not known whether the retained messages on the MQTT broker were cleared. If Home Assistant keeps showing this PC, delete its device there yourself.", "Het is niet bekend of de bewaarde berichten op de MQTT-broker zijn gewist. Blijft Home Assistant deze pc tonen, verwijder het apparaat daar dan zelf.";
    HandoverFailed => "The previous copy of Teams HA Link did not quit, so the newly installed copy could not start. Quit the previous copy from its tray icon (or sign out of Windows) and start Teams HA Link again.", "De vorige kopie van Teams HA Link sloot niet af, dus de net geïnstalleerde kopie kon niet starten. Sluit de vorige kopie via het pictogram in het systeemvak (of meld je af bij Windows) en start Teams HA Link opnieuw.";
    DeleteDownloadFailed => "The download could not be deleted: {}. Close any program that has it open and try again, or delete it yourself.", "De download kon niet worden verwijderd: {}. Sluit programma's die het bestand openhouden en probeer het opnieuw, of verwijder het zelf.";
    RunRepairMissing => "Start with Windows points to a file that no longer exists: {}", "Starten met Windows verwijst naar een bestand dat niet meer bestaat: {}";
    RunRepairOther => "Start with Windows starts another copy of the app: {}", "Starten met Windows start een andere kopie van de app: {}";
    RunRepairFix => "Start this copy with Windows", "Deze kopie starten met Windows";
    NotNow => "Not now", "Niet nu";
    UpdateMode => "Updates", "Updates";
    UpdateModeAuto => "Install automatically", "Automatisch installeren";
    UpdateModeAsk => "Ask before installing", "Eerst vragen";
    UpdateModeOff => "Do not check", "Niet zoeken";
    UpdateModeHelp => "Looks on GitHub once a day. Only versions signed by the maker are installed. Automatic installs wait until you are not in a meeting or call and the camera and microphone are free.", "Kijkt eens per dag op GitHub. Alleen versies die de maker heeft ondertekend worden geïnstalleerd. Automatisch installeren wacht tot je niet in een vergadering of gesprek zit en camera en microfoon vrij zijn.";
    CheckForUpdates => "Check for updates", "Zoeken naar updates";
    UpdateChecking => "Looking for updates…", "Zoeken naar updates…";
    UpdateUpToDate => "Teams HA Link is up to date.", "Teams HA Link is bijgewerkt.";
    UpdateFailed => "The update did not work out. Details are in the log.", "De update is niet gelukt. Details staan in het logboek.";
    UpdateWaiting => "Version {} is ready and installs at a quiet moment.", "Versie {} staat klaar en wordt op een rustig moment geïnstalleerd.";
    UpdateStillWaiting => "Checked just now: version {} is ready and still waits for a quiet moment (no meeting or call, camera and microphone free).", "Net gekeken: versie {} staat klaar en wacht nog op een rustig moment (geen vergadering of gesprek, camera en microfoon vrij).";
    UpdateRolledBack => "Version {} did not start, so the previous version was put back. It is not installed again by itself; Check for updates tries again.", "Versie {} startte niet, dus de vorige versie is teruggezet. Hij wordt niet vanzelf opnieuw geïnstalleerd; Zoeken naar updates probeert het opnieuw.";
    UpdateNotQuit => "Version {} could not be installed: the running copy did not quit within 2 minutes, 3 times (a menu or dialog of it stayed open). It is not installed again by itself; Check for updates tries again.", "Versie {} kon niet worden geïnstalleerd: de draaiende kopie sloot 3 keer niet binnen 2 minuten af (er stond een menu of venster van open). Hij wordt niet vanzelf opnieuw geïnstalleerd; Zoeken naar updates probeert het opnieuw.";
    UpdateAvailable => "Teams HA Link {} is available", "Teams HA Link {} is beschikbaar";
    InstallUpdateNow => "Install now", "Nu installeren";
    TrayInstallUpdate => "Install update {} now", "Update {} nu installeren";
    UpdateInstall => "Install", "Installeren";
    UpdateLater => "Later", "Later";
    UpdateInstalled => "Teams HA Link was updated to version {}.", "Teams HA Link is bijgewerkt naar versie {}.";
    ReplaceNewer => "The installed version ({}) is newer than this one ({}). Replace it with the older version?", "De geïnstalleerde versie ({}) is nieuwer dan deze ({}). Vervangen door de oudere versie?";
    ReplaceUnknown => "The version of the installed copy could not be read. Replace it with this version ({})?", "De versie van de geïnstalleerde kopie is niet te lezen. Vervangen door deze versie ({})?";
    Replace => "Replace", "Vervangen";
    LeftoversOffer => "These older copies of Teams HA Link are in the install folder and are not running. Remove them?", "Deze oudere kopieën van Teams HA Link staan in de installatiemap en draaien niet. Verwijderen?";
    LeftoversFailed => "These older copies could not be removed:", "Deze oudere kopieën konden niet worden verwijderd:";
    Keep => "Keep", "Bewaren";
    Yes => "Yes", "Ja";
    Cancel => "Cancel", "Annuleren";

    Architecture => "Architecture", "Architectuur";
    Licence => "Licence", "Licentie";
    Repository => "Source code", "Broncode";
    Manual => "Manual", "Handleiding";
    OpenLogFolder => "Open log folder", "Logmap openen";
    CopyDiagnostics => "Copy diagnostics", "Diagnose kopiëren";
    Copied => "Copied to the clipboard.", "Gekopieerd naar het klembord.";
    Disclaimer => "Teams HA Link is not affiliated with, endorsed by or sponsored by Microsoft. \"Microsoft Teams\" is a trademark of Microsoft Corporation.", "Teams HA Link is niet verbonden aan, goedgekeurd door of gesponsord door Microsoft. \"Microsoft Teams\" is een handelsmerk van Microsoft Corporation.";
    NoAdmin => "Runs as a normal user. It never asks for administrator rights.", "Werkt als gewone gebruiker. Vraagt nooit om beheerdersrechten.";

    Limitations => "Limited functions", "Beperkte functies";
    FeatTeamsLogs => "Teams log files", "Teams-logbestanden";
    FeatProcessList => "Process list", "Proceslijst";
    FeatAudioSessions => "Audio sessions", "Audiosessies";
    FeatSystemMic => "System microphone", "Systeemmicrofoon";
    FeatPrivacyRegistry => "Microphone and camera use", "Gebruik van microfoon en camera";
    FeatUiAutomation => "Teams window", "Teams-venster";
    FeatToasts => "Notifications", "Meldingen";
    FeatNetworkInfo => "Network information", "Netwerkgegevens";
    FeatSessionEvents => "Lock and sleep notifications", "Meldingen bij vergrendelen en slaapstand";
    FeatAutostart => "Start with Windows", "Starten met Windows";
    FeatShortcut => "Start menu shortcut", "Snelkoppeling in het Startmenu";
    ReasonNoAccess => "no access (Windows or company policy)", "geen toegang (Windows of bedrijfsbeleid)";
    ReasonNoMicrophone => "no microphone found", "geen microfoon gevonden";
    ReasonNoAudioDevice => "no audio device found", "geen audioapparaat gevonden";
    ReasonNotFound => "not found", "niet gevonden";
    ReasonNotAvailable => "not available", "niet beschikbaar";

    TrayOpen => "Open", "Openen";
    TrayConnect => "Connect", "Verbinden";
    TrayDisconnect => "Disconnect", "Verbinding verbreken";
    TrayQuit => "Quit", "Afsluiten";

    ProbHostEmpty => "Enter the host name or IP address of your MQTT broker.", "Vul de hostnaam of het IP-adres van je MQTT-broker in.";
    ProbHostInvalid => "Not a valid host name or IP address (no mqtt:// and no port here).", "Geen geldige hostnaam of IP-adres (zonder mqtt:// en zonder poort).";
    ProbPort => "Port must be between 1 and 65535.", "De poort moet tussen 1 en 65535 liggen.";
    ProbWsPath => "Must start with / and contain no spaces.", "Moet beginnen met / en mag geen spaties bevatten.";
    ProbUsername => "Too long or contains invalid characters.", "Te lang of bevat ongeldige tekens.";
    ProbCaFile => "Choose a .pem, .crt or .cer file.", "Kies een .pem-, .crt- of .cer-bestand.";
    ProbPrefix => "Letters, digits, _ - and / only; no # or +.", "Alleen letters, cijfers, _ - en /; geen # of +.";
    ProbDeviceId => "Lowercase letters, digits and _ only (max 64).", "Alleen kleine letters, cijfers en _ (max. 64).";
    ProbMac => "Not a valid MAC address:", "Geen geldig MAC-adres:";
}

/// Text for a validation problem.
pub fn problem_text(p: &Problem, lang: Lang) -> String {
    match p {
        Problem::HostEmpty => T::ProbHostEmpty.get(lang).to_owned(),
        Problem::HostInvalid => T::ProbHostInvalid.get(lang).to_owned(),
        Problem::PortZero => T::ProbPort.get(lang).to_owned(),
        Problem::WsPathInvalid => T::ProbWsPath.get(lang).to_owned(),
        Problem::UsernameInvalid => T::ProbUsername.get(lang).to_owned(),
        Problem::CaFileInvalid => T::ProbCaFile.get(lang).to_owned(),
        Problem::PrefixInvalid => T::ProbPrefix.get(lang).to_owned(),
        Problem::DeviceIdInvalid => T::ProbDeviceId.get(lang).to_owned(),
        Problem::MacInvalid(m) => format!("{} {m}", T::ProbMac.get(lang)),
    }
}

/// Human text for a presence value.
pub fn presence_text(p: Presence, lang: Lang) -> &'static str {
    let k = match p {
        Presence::Available => T::PresenceAvailable,
        Presence::Busy => T::PresenceBusy,
        Presence::DoNotDisturb => T::PresenceDnd,
        Presence::Away => T::PresenceAway,
        Presence::BeRightBack => T::PresenceBrb,
        Presence::InAMeeting => T::PresenceInMeeting,
        Presence::InACall => T::PresenceInCall,
        Presence::Presenting => T::PresencePresenting,
        Presence::Offline => T::PresenceOffline,
        Presence::Unknown => T::Unknown,
    };
    k.get(lang)
}

/// The kind of the communications playback device (#4), for the Sensors page.
pub fn audio_output_text(o: AudioOutput, lang: Lang) -> &'static str {
    match o {
        AudioOutput::Headset => T::HeadsetState,
        AudioOutput::Speakers => T::SpeakersState,
        AudioOutput::Other => T::OtherOutputState,
        AudioOutput::Unknown => T::Unknown,
    }
    .get(lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_empty_strings() {
        for k in T::ALL {
            assert_ne!(k.get(Lang::En), "", "{k:?} en");
            assert_ne!(k.get(Lang::Nl), "", "{k:?} nl");
        }
    }

    #[test]
    fn resolve() {
        assert_eq!(Lang::resolve(LanguagePref::System, true), Lang::Nl);
        assert_eq!(Lang::resolve(LanguagePref::System, false), Lang::En);
        assert_eq!(Lang::resolve(LanguagePref::English, true), Lang::En);
        assert_eq!(Lang::resolve(LanguagePref::Dutch, false), Lang::Nl);
    }

    #[test]
    fn presence_texts() {
        for p in Presence::ALL {
            assert_ne!(presence_text(p, Lang::Nl), "");
        }
    }
}
