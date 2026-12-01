# IDA Info – Handy-Daten, Standort, Zeitleiste

Info ist wie Health eine **eigene App** im IDA-Stack (Dienst `info`, Port 8097, Volume `info-data`), gedacht für `info.kulbarts.com`.
Das Backend ist komplett in **Rust** (axum + SQLite), das Image ist klein und braucht nur wenige MB RAM.
Die Handy-App (`android-info/`, Tauri 2 für die Bedienseite, Kotlin für alles im Hintergrund) schickt Standort, Aktivität und Handy-Zustand. Ida liest das über die
`info_*`-Tools und Routinen können auf Wechsel reagieren („Zuhause verlassen“, „Autofahrt beendet“).

```
Handy-App        ──HTTPS + Geräteschlüssel──► info.kulbarts.com/api/v1/device/*  ◄── Website (du, Cloudflare Access)
       ▲                                       Dienst "info" (Rust, SQLite)
       │ stille Push-Nachricht (FCM)            │            ▲
       └────────────────────────────────────────┘            │ intern, Bearer INFO_IDA_TOKEN
                                     Wechsel ──► IDA-Backend (info_*-Tools, Auslöser „info“ für Routinen)
```

## Entscheidungen (Stand 2026-11-30, lassen sich später ändern)

| Frage | Entscheidung |
| --- | --- |
| Google Play Services | **ja** – Zonen (Geofencing), Aktivitätserkennung und Ortung kommen von Android selbst. Der größte Hebel beim Akku. |
| Karte und Ortsnamen | **komplett lokal.** Karte: eine PMTiles-Datei (OpenStreetMap-Vektordaten von Protomaps) in `/data/map/`, vom Dienst selbst ausgeliefert und im Browser mit `protomaps-leaflet` gezeichnet. Ortsnamen: GeoNames-Tabelle (Orte, Stadtteile, Gebäude) in `info.db`. Beides wird **einmal** geladen (Website → Geräte → Offline-Daten, oder automatisch beim ersten Start), danach fragt Info keinen fremden Dienst mehr – **Ausnahme:** Fahrten auf die Straße legen (FOSSGIS, abschaltbar, siehe Zeitleiste). |
| Aufbewahrung | Positionen **30 Tage genau**, danach höchstens eine pro 5 Minuten. Zeitleiste und Zustandswechsel bleiben dauerhaft. |
| Verschlüsselung | **TLS + Geräteschlüssel** (nicht Ende-zu-Ende: der Server muss die Daten lesen, um Zeitleiste und Auslöser zu berechnen). Der Schlüssel liegt auf dem Server nur als SHA-256. |

## Strom sparen (Grundregeln der App)

* **Kein Dauerdienst, keine offene Verbindung.** Android meldet Zonen-Wechsel und Aktivitäts-Wechsel selbst, die App wacht nur dann kurz auf.
* **Nur Wechsel werden geschickt**, gesammelt, mit Zeitstempel. Ohne Netz landen sie in einer Warteschlange und gehen später raus.
* **„Jetzt abfragen“** kommt als stille FCM-Nachricht über die Push-Verbindung, die Android sowieso offen hält.
* Stufen: **grob** (letzte bekannte Position, Aktivität, Akku – praktisch null Strom), **normal** (WLAN/Funkmasten), **genau** (GPS einmal, max. 20 s).
* **Bremse auf dem Server:** frische Daten (neueste Messung < 2 Min, nicht der letzte Upload) werden ohne Wecken beantwortet; „genau“ höchstens alle 10 Minuten; Routinen dürfen nur „grob“.
* Google stuft Push-Nachrichten herunter, wenn sie das Handy oft ohne sichtbare Meldung wecken – mit der Bremse bleiben wir weit darunter.

## Datenbank (`/data/info.db`, SQLite WAL)

| Tabelle | Inhalt |
| --- | --- |
| `devices` | gekoppelte Handys: Name, SHA-256 des Schlüssels, FCM-Token, letzter Kontakt, letzter Stand (JSON) |
| `positions` | Position, Genauigkeit, Geschwindigkeit, Quelle – je Gerät und Zeitpunkt (WITHOUT ROWID) |
| `states` | **nur Wechsel**: Aktivität, Bereich, Laden, Bildschirm, WLAN, Bluetooth, Akku (in 1-%-Schritten) |
| `segments` | fertige Zeitleiste: **Aufenthalt** (Ort/Bereich, von–bis) und **Weg** (Aktivität, von → nach, km) |
| `routes` | Fahrten auf der Straße (Linie je Gerät + Start + Ende, leer = ging nicht) |
| `zones` | Bereiche: Kreis (Mitte + Radius) oder Fläche (Punkte), Name, Farbe, Symbol |
| `requests` | Protokoll: wer wann was abgefragt hat, Stufe, Ergebnis |
| `places` | Ortsnamen aus GeoNames (Orte, Stadtteile, Gebäude), Suche über ein Raster von ~2 km |
| `geocache` | fertige Ortsnamen je Punkt (gerundet auf ~100 m) |
| `kv` | Einstellungen, FCM-Dienstkonto |

Die Zeitleiste wird laufend aus Positionen und Aktivität berechnet; abgeschlossene Abschnitte landen in `segments`, nur der letzte
(offene) wird bei jeder Abfrage frisch berechnet. Dadurch bleibt sie auch nach dem Ausdünnen der Positionen vollständig.

Wege innerhalb eines Ortes: Meldet das Handy mitten in einem Aufenthalt mindestens 2 Minuten Bewegung (z. B. quer über das
Schulgelände), wird der Aufenthalt dort geteilt: „Schule – zu Fuß in Schule – Schule“. Das gilt auch, wenn alle Punkte im
Bereich liegen. Kürzere Bewegung (eine Minute im Klassenzimmer) teilt nichts. Wege unter 1 km stehen in Metern da.

Fahrten erkennt die Zeitleiste nicht nur an Androids Aktivität, sondern gleicht sie mit den Punkten ab (`timeline::clean_acts`):

* **„Auto“ ohne Ortsänderung** (weniger als 300 m, z. B. im Zimmer) zählt nicht – kein „Auto 0 km“ mehr, der Aufenthalt bleibt ganz.
* **Angekommen = geparkt:** steht das Handy während einer Fahrt mind. 3 Minuten an derselben Stelle, endet die Fahrt beim
  letzten Punkt mit Bewegung (Android meldet oft noch 10 Minuten „Auto“). Der Fußweg danach ist ein eigener Weg.
* **Losgefahren:** Punkte während einer Fahrt hängen nicht mehr am Ort davor, die Abfahrt steht also nicht Minuten zu spät da.
* **Tempo:** mindestens drei Punkte hintereinander mit über 25 km/h gelten als Auto, auch wenn Android nichts gemerkt hat.
* Karte (`/track`) und Verlauf (`/history`) zeigen dieselbe bereinigte Aktivität; Auslöser für Routinen bleiben bei den echten Meldungen.
* Ändert sich die Berechnung, wird `timeline::VERSION` erhöht: beim Start rechnet der Dienst dann die gespeicherte Zeitleiste
  im genauen Zeitraum (`INFO_KEEP_EXACT_DAYS`) neu.

In der Zeitleiste stehen Wege von A nach B als „losgefahren 16:58 · Schule“ und „angekommen 17:46 · Schorndorf“.

**Fahrten auf der Straße** (`roads.rs`): Fertige Auto- und Fahrradfahrten ab 1,5 km legt der Dienst im Hintergrund über einen
freien OSRM-Dienst auf die Straße (Standard: FOSSGIS e. V., `routing.openstreetmap.de`, ohne Konto/Schlüssel; `INFO_ROUTING_URL`,
leer = aus). Das Ergebnis steht in der Tabelle `routes` und bleibt auch nach dem Ausdünnen der Positionen.
**Was FOSSGIS sieht:** nackte Koordinaten aus der Mitte der Fahrt und die IP des Servers – keine Uhrzeiten, kein Gerät, kein Name,
kein Konto (User-Agent nur „IDA-Info“). Die ersten und letzten 500 m und alles bis 300 m um einen Bereich (Zuhause, Schule …)
gehen nie raus. Die Stücke (max. 10 Punkte) kommen nacheinander von derselben IP, ließen sich also zur Strecke zusammensetzen –
nur ohne Start und Ziel. **Fallback:** passt ein Stück nicht (unplausible Länge, „NoMatch“), bleibt es, wie es ist; ist der
Dienst nicht erreichbar, wird nichts gespeichert und die Zeitleiste zeigt die Punkte wie bisher – neuer Versuch nach einem Tag.
Nutzungsregeln von FOSSGIS: max. 1 Anfrage pro Sekunde, keine Massennutzung – Info schickt höchstens eine alle 3 s, nur im Hintergrund.

## Website `info.kulbarts.com`

Gleiche Schriften, Farben und Bausteine wie die anderen IDA-Apps (`frontend/css/tokens.css`, `components.css`, `frontend/fonts`).
Karte: Leaflet + `protomaps-leaflet` (beide unter `frontend/vendor/`), Daten aus der lokalen Datei `/api/v1/map.pmtiles` (Range-Anfragen). Kein Aufruf an fremde Server.

Layout: am Handy Reiter oben und Karte über dem Inhalt. Ab 760 px (Tablet) eine schmale Leiste links, ab 1180 px (Desktop) eine Seitenleiste mit Text und Gerät. Bei Jetzt, Zeitleiste, Karte und Bereichen steht links ein Seitenteil und rechts die Karte in voller Höhe.

* **Jetzt:** Karte mit dem aktuellen Punkt, Kacheln für Aktivität, Ort/Bereich, Akku, Bildschirm, WLAN, Bluetooth – jeweils „vor 3 Min“.
  Knopf **„Jetzt abfragen“** (grob/normal/genau).
* **Zeitleiste:** Tag für Tag – 🏠 Aufenthalte und 🚗 Wege. Klick zeigt die Strecke auf der Karte.
* **Verlauf:** wie bei Home Assistant: Balken je Wert über die Zeit, Akku als Linie, Zeitraum wählbar.
* **Karte:** Strecke über einen Zeitraum, farbig nach Aktivität.
* **Bereiche:** ansehen, neu anlegen **am Handy-Standort** (fragt das Handy „genau“, Radius nach Genauigkeit), als Kreis oder Fläche zeichnen, verschieben, umbenennen, löschen. Beim Bearbeiten eines Kreises: „Mitte auf Handy-Standort“. Die Handy-Position ist auf der Karte zu sehen, der Knopf rechts unten springt dorthin.
* **Geräte:** koppeln (QR-Code), Zustand, letzte Meldung, Abfrage-Protokoll, FCM-Dienstkonto, **Offline-Daten** (Karte: Baden-Württemberg / Deutschland laden, Ortsnamen laden, Fortschritt).

## API

Alles unter `/api/v1`. Oberfläche und API: der Browser nur mit **geprüftem** Cloudflare-Access-JWT (`INFO_ACCESS_TEAM` + `INFO_ACCESS_AUD`
müssen gesetzt sein), IDA mit `Authorization: Bearer INFO_IDA_TOKEN`. Kopfzeilen wie `cf-access-authenticated-user-email` werden
nicht ungeprüft geglaubt – wer Port 8097 direkt erreicht, kommt damit nicht rein. Ohne Access-Angaben bleibt die Website zu;
`ALLOW_OPEN=1` öffnet alles (nur zum Testen).

| Methode | Pfad | Wofür |
| --- | --- | --- |
| GET | `/health` | Lebenszeichen (offen) |
| GET | `/now?device=` | aktueller Stand (Position, Bereich, Aktivität, Akku …) + Satz für Ida |
| POST | `/request` | `{level: grob\|normal\|genau, by, wait_sec}` – weckt das Handy, wartet max. 30 s, sonst letzter Stand |
| GET | `/timeline?day=JJJJ-MM-TT` oder `?from=&to=` | Aufenthalte und Wege |
| GET | `/history?from=&to=&keys=activity,zone` | Zustandswechsel |
| GET | `/track?from=&to=` | Punkte für die Karte (mit Aktivität). Sagt die Aktivität „ruhig“, der Punkt liegt aber deutlich weiter weg als die Ungenauigkeit, zählt das Tempo (`geschaetzt: true`) |
| GET/POST | `/zones` | Bereiche; POST auch mit `address` statt Koordinaten |
| PATCH/DELETE | `/zones/{id}` | Bereich ändern/löschen |
| GET | `/devices`, PATCH/DELETE `/devices/{id}` | Geräte |
| POST | `/pair-codes` | Einmal-Code zum Koppeln (10 Min) |
| GET | `/requests` | Abfrage-Protokoll |
| GET | `/events` | Live-Änderungen für die Website (Server-Sent Events) |
| GET/PUT | `/settings` | Einstellungen, FCM-Dienstkonto |
| GET | `/offline` | Stand der Offline-Daten (Karte, Ortsnamen, laufender Download) |
| POST | `/offline/{bw\|de\|de15\|places}` | Karte bzw. Ortsnamen (neu) laden – im Hintergrund |
| GET | `/map.pmtiles` | die Offline-Karte (Range-Anfragen) |

**Handy** (ohne Cloudflare Access, nur mit Geräteschlüssel `Authorization: Bearer <secret>`):

| Methode | Pfad | Wofür |
| --- | --- | --- |
| POST | `/device/pair` | `{code, name, fcm_token?}` → `{device_id, secret}` |
| POST | `/device/report` | `{points: [{t, lat, lon, acc, speed, src}], states: [{t, key, value}], state: {t, activity, battery, …}, request_id?, app_version?}` – gesammelt, `t` in ms |
| GET | `/device/zones` | Bereiche für die Android-Zonen (mit `version`) |
| PUT | `/device/fcm` | neues FCM-Token |
| GET | `/device/config` | Firebase-Verbindungsdaten für die App (aus der hochgeladenen `google-services.json`), `zones_version` |

**Wichtig für Cloudflare Access:** die Access-App für `info.kulbarts.com` braucht eine **Bypass-Regel für `/api/v1/device/*`**, sonst
kommt das Handy nicht durch. Dort zählt nur der Geräteschlüssel.

Stille Push-Nachricht ans Handy (FCM, nur `data`): `{t: "req", id, level, exp, sig}` mit `sig = HMAC-SHA256(secret, "id|level|exp")`
(Schlüssel = der SHA-256 des Geräteschlüssels als Hex-Text – mehr kennt der Server nicht) – die App prüft Unterschrift und Ablauf
(`exp` in Sekunden) und ignoriert alles andere. Sie antwortet mit `POST /device/report` und `request_id`. Ändert sich ein Bereich: `{t: "zones", version}`.

## Ida

| Tool | Was es macht |
| --- | --- |
| `info_aktuell` | aktueller Stand; `frisch=true` + `stufe` weckt das Handy |
| `info_zeitleiste` | Aufenthalte und Wege für einen Tag oder Zeitraum |
| `info_verlauf` | Zustandswechsel („wann bin ich heute Auto gefahren?“) |
| `info_bereiche_liste`, `info_bereich_erstellen`, `info_bereich_bearbeiten`, `info_bereich_loeschen` | Bereiche verwalten |

Dazu kommt ein kurzer Satz in Idas Kontext, z. B. „Handy (vor 4 Min): fährt Auto seit 07:31“.

## Auslöser für Routinen (`trigger.type = "info"`)

Info meldet jeden Wechsel sofort an `POST http://app:8000/api/v1/ext/info` (Bearer `INFO_IDA_TOKEN`). IDA prüft alle Routinen mit
Auslöser „info“ und startet passende sofort – ohne KI für die Prüfung.

```json
{"type": "info", "event": "zone_enter", "zone": "Schule", "activity": "", "in_zone": "", "below": 20, "cooldown_sec": 600}
```

| event | feuert wenn |
| --- | --- |
| `zone_enter` / `zone_leave` | Bereich `zone` (Name oder id) betreten/verlassen |
| `activity` | Aktivität wechselt zu `activity` (auto, fahrrad, gehen, laufen, still); mit `from_activity` nur von dort |
| `charging_on` / `charging_off` | Laden beginnt/endet |
| `battery_below` | Akku fällt unter `below` % |
| `any` | jeder Wechsel |

Optional `in_zone`: nur wenn das Handy dabei in diesem Bereich ist (z. B. „Auto beendet **und** in Schule“).
`cooldown_sec` (Standard 600) verhindert Dauerfeuer am Bereichsrand.

## Handy-App (`android-info/`)

**Aufbau.** Tauri 2 (Rust) zeigt nur die Bedienseite `dist/index.html` (Koppeln, Rechte, Status, Protokoll). Die eigentliche Arbeit macht
**Kotlin** (`kotlin/*.kt`), denn Android weckt die App für Zonen, Aktivität und Push ohne Fenster – da laufen weder Rust noch die WebView.

| Datei | Was |
| --- | --- |
| `Info.kt` | Kopplung, Warteschlange (`files/queue.jsonl`, überlebt Neustarts), Senden an `/device/report`, Handy-Zustand (Akku, Laden, Netz, Stromsparen), WorkManager (Senden mit Netz-Bedingung, Lebenszeichen alle 30 Min) |
| `Tracker.kt` | Aktivitäts-Wechsel (still, gehen, laufen, Fahrrad, Auto), Positionen **nur in Bewegung** (Auto/Fahrrad GPS 60 s/100 m, zu Fuß WLAN/Funk 2 min/50 m, gebündelt max. alle 5 Min), Bereiche als Android-Zonen (max. 99, Flächen als umschließender Kreis) plus Zone „hier“ (250 m) um den letzten Ruheort, Neustart-Empfänger |
| `Push.kt` | Firebase ohne `google-services.json` in der APK (Verbindungsdaten beim Koppeln bzw. über `/device/config`), prüft Unterschrift + Ablauf von „Jetzt abfragen“, beantwortet grob/normal/genau, neues Token → `/device/fcm`, `t: zones` → Bereiche neu laden |
| `Bridge.kt` | `window.IDAInfoNative` für die Bedienseite, Rechte Schritt für Schritt, Deep-Link `idainfo://pair?url=…&code=…` |

**Koppeln.** Website → Geräte → Koppeln zeigt einen QR-Code. Mit der Kamera scannen öffnet die App mit Adresse und Code (oder abtippen).

**Rechte.** Standort → „Immer zulassen“ (ab Android 11 in den Einstellungen) → Bewegung erkennen → Akku-Optimierung aus (empfohlen).
Ohne die ersten drei sammelt die App nichts im Hintergrund.

**Bauen.** `.github/workflows/android-info.yml` (bei Änderungen in `android-info/`). Paketname aus der GitHub-Variable `INFO_ANDROID_PACKAGE`,
sonst `ANDROID_PACKAGE` + `.info`. Signiert mit demselben Schlüssel wie IDA Chats. Download:
`https://github.com/L8teNever/IDA-PA/releases/download/info-android/ida-info.apk` – fester Tag **ohne** `--latest`, weil
`releases/latest` IDA Chats gehört.

## Phasen

| Phase | Inhalt | Stand |
| --- | --- | --- |
| 1 | Dienst `info`: Gerüst, Datenbank, Koppeln, Empfang, Docker und Actions, Eintrag im Stack | ✅ |
| 2 | Handy-App: Zonen, Aktivität, Senden, Offline-Warteschlange, APK-Build | geschrieben – erster Build und Test auf dem Handy offen |
| 3 | Website: Jetzt, Karte, Bereiche bearbeiten | ✅ |
| 4 | Zeitleiste und Verlauf | ✅ |
| 5 | Ida-Tools, Kontext-Satz, Auslöser für Routinen | ✅ |
| 6 | „Jetzt abfragen“ über Push (Server ✅, App geschrieben, ungetestet), Schlaf, Feinschliff am Akku | teils |

## Einrichten im Stack

1. In der `.env`: `INFO_IDA_TOKEN` (zufällig, z. B. `openssl rand -hex 32`), `INFO_PUBLIC_URL=https://info.kulbarts.com`,
   `INFO_ACCESS_TEAM` + `INFO_ACCESS_AUD` (aus der Access-App).
2. `docker compose up -d info` (Port `INFO_PORT`, Standard 8097).
3. Cloudflare: Tunnel-Route `info.kulbarts.com → http://info:8000`, Access-App mit Bypass für `/api/v1/device/*`.
4. Push: unter **Geräte → Push** zwei Dateien aus Firebase hochladen (dasselbe Projekt wie IDA Chats):
   die Schlüssel-Datei des Dienstkontos (Server sendet) und die `google-services.json` (App empfängt). Dafür in Firebase eine
   Android-App mit dem Paketnamen von IDA Info anlegen (Standard: Paketname von IDA Chats + `.info`).

| Variable | Standard | Wofür |
| --- | --- | --- |
| `INFO_IDA_TOKEN` | – | IDA ↔ Info (beide Richtungen) |
| `INFO_PUBLIC_URL` | – | Adresse für QR-Code und Links |
| `INFO_ACCESS_TEAM`, `INFO_ACCESS_AUD` | – | Cloudflare-Access-JWT prüfen – **Pflicht für die Website** |
| `INFO_KEEP_EXACT_DAYS` | 30 | Positionen so lange vollständig |
| `INFO_KEEP_DAYS` | 0 | danach ganz löschen (0 = nie) |
| `INFO_MAP_REGION` | `bw` | Offline-Karte beim ersten Start: `bw` (~1 GB, volle Details), `de` (~3,5 GB, bis Zoom 14), `de15` (~7,4 GB); leer = nur von Hand |
| `INFO_GEONAMES_URL` | `…/export/dump/DE.zip` | Ortsnamen (einmal geladen); leer = keine |
| `INFO_ROUTING_URL` | `https://routing.openstreetmap.de` | Fahrten auf die Straße legen (anonym, s. o.); leer = aus |
| `IDA_WEBHOOK_URL` | `http://app:8000/api/v1/ext/info` | Wechsel an IDA; leer = aus |
