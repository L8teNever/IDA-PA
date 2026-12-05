# IDA Chats in Rust – Umbauplan

Stand: 05.12.2026. Ziel: Das Backend von IDA Chats (heute `chats/app/*.py`, FastAPI, ~12 700 Zeilen, ~190 Endpunkte, 10 Hintergrund-Loops)
wird **vollständig** in Rust neu gebaut. Danach macht der Dienst genau das Gleiche wie vorher: dieselbe API, dieselben Antworten,
dieselbe Datenbank `/data/chats.db`, dieselbe Oberfläche. Die App (`frontend/chats/*`, Android-App) merkt keinen Unterschied.

Die Oberfläche (`frontend/chats/app.js`, `app.css`, `sw.js`, `index.html`) bleibt JavaScript, sie läuft im Browser. Sie wird nur
geändert, wenn es für den Umbau nötig ist. Das sollte nie der Fall sein.

---

## 0. Grundregeln (unbedingt einhalten)

1. **Python bleibt die Referenz und bleibt unangetastet**, bis Rust in allem gleichzieht. Nichts in `chats/app/`, `chats/tests/`,
   `chats/Dockerfile`, `docker-compose.yml` oder `.github/workflows/` ändern (Ausnahme: Abschnitt 9, und nur, wenn alles grün ist).
   Ausnahme in `chats/tests/conftest.py`: der Umschalter aus Abschnitt 6.1. Er darf das Verhalten ohne Umgebungsvariable nicht ändern.
2. **Neuer Code liegt in `chats/server/`** (eigenes Cargo-Projekt, Binary `ida-chats`). Die vorhandene Statistik-Bibliothek
   `chats/rust/` (Crate `ida_stats`) wird als **Pfad-Abhängigkeit** eingebunden und nicht kopiert.
3. **Gleichwertigkeit vor Schönheit.** Jede Antwort hat dieselben JSON-Felder, Typen, Statuscodes, Header (vor allem `cache-control`,
   `content-type`, `etag`) und Fehlermeldungen (`{"detail": "…"}` auf Deutsch, Wortlaut aus Python übernehmen).
   Wenn Python etwas Merkwürdiges tut, wird das Merkwürdige nachgebaut und im Code kommentiert.
4. **Gleiche Datenbank.** Rust öffnet die vorhandene `chats.db` und legt fehlende Tabellen und Spalten genau so an wie Python
   (`CREATE TABLE IF NOT EXISTS …`, dazu die `ALTER TABLE … ADD COLUMN`-Nachrüstungen). Ein Wechsel Python → Rust → Python muss
   ohne Datenverlust gehen. Keine Tabellen umbenennen, keine Spalten löschen, keine anderen JSON-Formate in Spalten schreiben.
5. **Gleiche Umgebungsvariablen** (siehe `chats/app/config.py`), gleiche Standardwerte, gleicher Port 8000.
6. **Code-Stil:** Kommentare auf Deutsch, kurz, im Ton der Python-Dateien (der erste Doc-Kommentar jedes Moduls sagt, wofür es da ist).
   `cargo fmt`, `cargo clippy -- -D warnings` sauber. Kein `unwrap()` in Request-Pfaden: Fehler werden zu HTTP-Antworten.
7. **Nicht committen und nicht pushen.** Das macht Ida über `code_commit`, wenn der Nutzer es will. Nichts auf dem Server ändern.
   Keine echten Dienste anrufen (Beeper, Google, Instagram, WhatsApp, FCM). Getestet wird nur gegen die Ersatz-Server aus den Tests.
8. **Toolchain:** liegt unter `/data/projects/.toolchain/` (cargo 1.100, rustup, `zigcc`/`zigar` als C-Compiler über Zig für
   rusqlite bundled, ring usw.). Das Home-Verzeichnis wird zwischendurch zurückgesetzt, deshalb **nicht** `~/.cargo` nutzen.
   Vor jedem Befehl: `source /data/projects/.toolchain/env.sh`. Python-Tests: `/data/projects/.venv-chats/bin/pytest` (aus `chats/`).
   Fehlt ein Python-Paket für Tests/Vergleich, dort mit `/data/projects/.venv-chats/bin/pip` installieren.

---

## 1. Technik

| Python | Rust |
|---|---|
| FastAPI + uvicorn | `axum` 0.8 + `tokio` (multi-thread) + `tower-http` (Trace, Kompression wie Python: **keine**, CORS: keine) |
| pydantic-settings | `serde` + eigenes `Settings::from_env()` (Feldnamen = Variablen in Großbuchstaben, `.env` per `dotenvy` lesen, wie `env_file=".env"`) |
| pydantic-Modelle der Bodies | `serde::Deserialize`-Structs mit `#[serde(default)]` überall, wo Python Defaults hat; unbekannte Felder ignorieren. Fehlende Pflichtfelder → **422** mit `{"detail": [...]}` wie FastAPI |
| sqlite3 | `rusqlite` (Feature `bundled`) hinter `tokio::task::spawn_blocking`; **eine** Verbindung pro Prozess hinter `Mutex` wie `store._db` (gleiche PRAGMAs übernehmen, z. B. WAL, busy_timeout) |
| httpx | `reqwest` (rustls, `json`, `stream`, `multipart`); Timeouts exakt aus Python übernehmen |
| websockets (Beeper-Live-Kanal `/v1/ws`) | `tokio-tungstenite` (rustls) |
| asyncssh (Snap-Bilder vom Windows-PC, `snapdb.py`) | `russh` + `russh-sftp` bzw. Befehlsausführung wie in Python (Passwort-Login, `known_hosts=None` → Hostschlüssel akzeptieren) |
| pywebpush | `web-push` Crate (VAPID, aes128gcm); VAPID-Schlüssel aus der Tabelle `kv` weiterverwenden, **nicht neu erzeugen** |
| FCM (HTTP v1, Service-Account-JWT) | `jsonwebtoken` (RS256) + `reqwest` |
| pyspellchecker (de + en) | `spellbook` oder `zspell` mit Hunspell-Wörterbüchern **oder** die pyspellchecker-Wortlisten (JSON.gz) einbetten. Ergebnis muss für die Testfälle gleich sein |
| ffmpeg-Aufrufe | `tokio::process::Command`, gleiche Argumente, gleiche Timeouts (60 s), gleiche Temp-Datei-Logik |
| asyncio-Queues (`bus.py`) | `tokio::sync::broadcast` |
| SSE `/api/v1/stream` | `axum::response::sse` mit gleichem Event-Format und Keep-Alive-Abstand |
| StaticFiles + Versions-Hash | `tower-http::services::ServeDir` + eigener Cache-Header-Layer (Abschnitt 3.2) |
| logging | `tracing` + `tracing-subscriber`, Format ähnlich `%(asctime)s %(levelname)s %(name)s: %(message)s` |
| `stats_rs.py` + `libida_stats.so` (ctypes) | Direktaufruf von `ida_stats::compute_from_wire` / `overview_from_wire` (kein FFI, kein Worker-Prozess mehr) |

Zeit: `chrono` / `time`. Zeitzone Europe/Berlin, wo Python sie nutzt (`chrono-tz`). IDs/Zufall: `rand`, `uuid` – gleiches
Format wie Python (z. B. `secrets.token_hex(n)` → n Bytes hex).

---

## 2. Struktur von `chats/server/`

```
chats/server/
  Cargo.toml            # [dependencies] ida_stats = { path = "../rust" } …
  src/
    main.rs             # Settings, Logging, DB öffnen, Loops starten, Router bauen, auf 0.0.0.0:8000 hören, sauber beenden (SIGTERM)
    config.rs           # = config.py
    state.rs            # AppState: Settings, Db, HTTP-Clients, Bus, Beeper-Client, Caches (alles, was Python als Modul-Global hält)
    error.rs            # ApiError → {"detail": …} + Statuscode; 422-Format wie FastAPI
    db.rs               # Verbindung, PRAGMAs, alle CREATE/ALTER aus allen Modulen an einem Ort, in derselben Reihenfolge wie Python
    bus.rs              # = bus.py
    mcp.rs              # = mcp.py (Beeper-MCP über HTTP, Antworttexte parsen)
    beeper.rs           # REST-Client für Beeper Desktop (der `_beeper`-Teil aus api.py)
    store.rs            # = store.py
    live.rs             # = live.py (WS + Abfrage-Schleife, pause_s, notify)
    api/                # = api.py, aufgeteilt nach Themen (Datei ≤ ~800 Zeilen):
      mod.rs list.rs messages.rs send.rs media.rs korrektur.rs merges.rs pins.rs stickers.rs avatars.rs link.rs stream.rs misc.rs
    ida.rs untis.rs keep.rs org.rs communities.rs schedule.rs stt.rs smartcopy.rs mailcodes.rs push.rs export.rs
    igstories.rs whatsapp.rs birthdays.rs stats.rs compact.rs history.rs groupav.rs snapdb.rs
    frontend.rs         # = der Frontend-Teil aus main.py (Version, index.html, manifest, sw.js, SPA-Fallback)
  tests/                # Rust-Tests (Unit + kleine Integrationstests); die große Absicherung ist Abschnitt 6
```

Ein Rust-Modul pro Python-Modul, gleiche Funktionsnamen (snake_case), damit man beide nebeneinander lesen kann.

---

## 3. Querschnitt (zuerst bauen, Phase 1)

### 3.1 Router-Reihenfolge und Pfade
Python bindet die Router in dieser Reihenfolge ein, und **die Reihenfolge ist wichtig** (spezielle Präfixe vor den allgemeinen Routen):
`ida` → `untis` → `keep` → `igstories` → `whatsapp` → `birthdays` → `communities` → `api` → `stats` → `schedule` → `stt` → `smartcopy`
→ `mailcodes` → `push` → `org` → `export`. Alle unter `/api/v1`.

axum matcht nicht nach Reihenfolge, sondern nach Spezifität. Deshalb: `/chats/{chat_id}/…`-Handler prüfen selbst, ob `chat_id`
mit `ida`, `untis:` oder `kept:` beginnt, und geben an das passende Modul weiter (Dispatcher in `api/mod.rs`). Für jede Python-Route
gibt es einen Eintrag in `docs/CHATS-RUST-ROUTEN.md` (Abschnitt 8) mit Datei und Status.

### 3.2 Middleware und Frontend (`main.py`)
- `fresh_list`: Jede Nicht-GET/HEAD/OPTIONS-Anfrage unter `/api/`, die **nicht** auf `READ_ONLY` passt (Regex wörtlich übernehmen),
  ruft `list_dirty()` **vor und nach** dem Handler auf.
- Frontend-Version: SHA-1 über Pfad + Inhalt aller Dateien in `chats`, `css`, `fonts`, `js/ui` (sortiert, rekursiv, wie
  `frontend_version`), erste 10 Hex-Zeichen. Assets unter `/s/{version}/…` mit `public, max-age=31536000, immutable`, `/icons` mit
  `public, max-age=86400`, sonst `no-cache`. Antworten, die nicht 200 sind, immer `no-cache`.
- `index.html`: `"/static/` → `"/s/{version}/`, `ida-url`-Meta und `voicebtn` genau wie Python einsetzen (HTML-escaped).
- `/version`, `/manifest.webmanifest` (JSON wörtlich), `/sw.js`, SPA-Fallback (`api/` und `s/` → 404 JSON `{"detail":"Nicht gefunden"}`).
- `/api/docs` und `/api/openapi.json` entfallen (nur FastAPI-Beigabe). Im Routen-Dokument vermerken.

### 3.3 Fehler und Validierung
`HTTPException(code, "Text")` → `ApiError::new(code, "Text")` → `{"detail":"Text"}`. Validierungsfehler 422 im FastAPI-Format
(`{"detail":[{"type":…,"loc":[…],"msg":…,"input":…}]}`). Das Frontend wertet meist nur den Statuscode aus. Inhalt so nah wie
vernünftig, mindestens `detail` als Liste.

### 3.4 Hintergrund-Loops (`lifespan`)
Als `tokio::spawn` beim Start, beim Beenden abbrechen. Bedingungen wie in Python:
`live::run`, `ida::run`, `untis::run`, `schedule::run`, `mailcodes::run`, `stats::startup_loop` (nur `archive_poll_s > 0`),
`igstories::run` (nur `igstories_url`), `whatsapp::run` + `whatsapp::typing_loop` (nur `whatsapp_url`), `compact::run`.
Ein Loop, der panict, darf den Dienst nicht beenden: jede Runde in `catch_unwind`/eigener Task kapseln, Fehler loggen, nach
derselben Pause wie Python weitermachen. **Nur ein Prozess** (der Live-Zustand liegt im Speicher), wie im Python-Dockerfile.

### 3.5 Gemeinsamer Zustand
Alles, was Python als Modul-Variable hält (`_beeper`, Listen-Cache, `list_dirty`, `_last_shown`, Rate-Limits wie die 45 s bei
Storys, Typing-Status, Poke-Event von `live`), kommt in `AppState` (Arc) mit `Mutex`/`RwLock`/`Notify`. Zeitabhängige Logik
bekommt eine injizierbare Uhr, damit Tests sie steuern können.

---

## 4. Module: was jeweils dazugehört

Die Zahl hinter dem Namen ist die Zeilenzahl in Python. Jeder Punkt heißt: **Python-Datei vollständig lesen und jede Funktion
nachbauen**, nicht nur die Routen. Viele Feinheiten stecken in Hilfsfunktionen (Text-Säuberung, Zeitstempel, Sortierung, Caching).

**Phase 1 – Gerüst und Datenebene**
- `config` (44), `bus` (26), `db` (alle `CREATE`/`ALTER` aus store, push, org, keep, schedule, igstories, whatsapp, stats),
  `store` (1079: Nachrichten merken, Edits, Transkripte, Dateien mit Hash-Dedup, kv, Sticker, Namen, Avatare, Merges, Drafts,
  Bookmarks, agent_sent, hidden_chats, Hintergründe), `history` (105), `compact` (79), `frontend` (main.py), `GET /api/v1/health`.
- Ergebnis: Server startet, liefert die App aus, `health` grün, liest und schreibt eine Kopie einer echten `chats.db` fehlerfrei.

**Phase 2 – Beeper-Anbindung und Kern-API**
- `mcp` (89: MCP-Aufrufe, Parser für die Markdown-Antworten wie in `conftest.CHATS`), `beeper`-REST-Client.
- `api.py` (3266) Kern: `/chats` (Liste inkl. Cache, Merges, Sichtbarkeit, Labels, Pins, `last_shown`, Snapchat-Systemzeilen
  ausblenden), `/chats/alive`, `/chats/{id}/messages` (inkl. gemerkter/gelöschter Nachrichten, Edits, Reaktionen, gesehen von,
  Discord-Emojis, Sprachnachrichten-Transkripte), `pins`, `search`, `read`, `unread`, `archive`, `pin`, `send` (Text, Antwort,
  Weiterleiten), `upload` (inkl. ffmpeg-Umwandlung von Sprachaufnahmen nach Ogg/Opus), `react`, Nachricht bearbeiten und löschen,
  `forward`, `dm`, `about`, Avatare (`/avatar/{id}`, `/avatars`, PUT/DELETE), `media`, `video` (Range-Requests!), `image`,
  `link` + `link/img` (Link-Vorschau), `stream` (SSE), Bookmarks, Drafts, Sticker, `ui`, Hintergrundbilder, `clientlog`,
  Merges (`/merges*`), `korrektur`, `korrektur/stil`, `korrektur/antwort` (Dienst `korrektur` + IDA/Haiku + Rechtschreibprüfung).
- `live` (378): Live-Kanal + Abfrage, `pause_s`, Benachrichtigungen auslösen.
- `groupav` (119), `communities` (116), `org` (321).

**Phase 3 – Eigene Chat-Quellen**
- `ida` (531: Chat „Ida“, Senden, Upload, Datei, Avatar, Weiterleiten an IDA), `untis` (781: WebUntis-Login, Schulsuche,
  Nachrichten, Dateien, Lehrer), `keep` (751: gesicherte Chats, Jobs, `kept_*`-Tabellen).

**Phase 4 – Zusatzdienste**
- `push` (626: Web-Push, FCM, Prefs, Mutes, Autoread), `schedule` (296: „Später senden“), `stt` (257: Transkription Beeper/
  Cloud/lokal Whisper, ffmpeg nach 16 kHz WAV), `smartcopy` (213), `mailcodes` (125), `export` (326), `stats` (960: über
  `ida_stats`), `snapdb` (299: SSH zum Windows-PC; `snapdb.ps1` wird wie in Python mitgeschickt/ausgeführt).

**Phase 5 – Externe Dienste und die neuen Funktionen**
- `igstories` (640) inkl. der **noch nicht committeten** Änderungen: Story gilt erst als geholt, wenn die neueste wirklich da ist;
  Antippen holt fehlende Storys nach (höchstens alle 45 s); abgebrochene Medien werden nachgeholt.
- `whatsapp` (646: Status-Ring, online, Typing-Loop, QR, Login/Logout, Medien).
- `birthdays` (180, **neu, noch nicht committet**): Geburtstage und besondere Tage aus Google Kontakte (Dienst `google`,
  Werkzeug aus `google/app/services/contacts.py`), Zuordnung zu Chats über Telefonnummern/Namen, Kachel oben in der Liste,
  Kuchen-Knopf im Chat eine Woche vorher, Anzeige in der Kontaktinfo.
- Die übrigen noch nicht committeten Änderungen aus `api.py` (Discord-Emojis als Bild, Snapchat-„was invited/joined/was removed“
  in Einzelchats ausblenden und in der Liste nicht als letzte Nachricht zählen) müssen ebenfalls drin sein. `git diff chats/app`
  zeigt sie. **Python im Arbeitsverzeichnis ist die Referenz, nicht der letzte Commit.**

**Phase 6 – Neue Funktionen, nur in Rust** (erst, wenn Phase 1 bis 5 grün sind)

Neue Funktionen für IDA Chats werden nicht mehr in Python gebaut. Für sie gibt es keine Python-Referenz, sie bekommen eigene
Rust-Tests und stehen im Routen-Dokument unter „Neu in Rust“. Der Vergleichslauf (6.2) lässt sie aus.

- **`summary` – „Zusammenfassen“:** Hat ein Chat mehr als 3 neue Nachrichten, steht neben „Als gelesen markieren“ ein Knopf
  „Zusammenfassen“. Haiku fasst nur die neuen Nachrichten zusammen: das Wichtigste und wer es gesagt hat, offene Fragen an den
  Nutzer und Umfragen. Wo eine Antwort oder Reaktion sinnvoll ist, kommt ein Vorschlag dazu, sonst keiner. Vorschläge werden
  nie von selbst gesendet. Haiku wird über denselben Weg wie in `korrektur/antwort` angesprochen.
  Dafür darf (und muss) `frontend/chats/` geändert werden. Der Knopf erscheint nur, wenn der Server die Funktion anbietet,
  damit er mit dem Python-Server nicht ins Leere führt.
- **Einmal-Ping „Sag Bescheid, wenn X …“:** Pro Chat ein Glocken-Schalter mit zwei Arten: „… online kommt“ (nur WhatsApp-Chats,
  Online-Status aus `whatsapp`) und „… meine letzte Nachricht liest“ (wo der Messenger Lesebestätigungen schickt). Genau **ein**
  Push über `push`, danach schaltet sich der Ping selbst ab. „Online“ heißt das **nächste** Online-Kommen: Ist die Person beim
  Einschalten schon online, wartet der Ping auf offline → online. Gespeichert in einer neuen Tabelle (z. B. `pings`), damit er
  einen Neustart übersteht. Der Schalter erscheint nur, wenn der Server die Funktion anbietet.
- **„Senden, sobald X online kommt“:** In „Später senden“ neben der Uhrzeit eine Option „wenn X online kommt“, mit Rückfall
  „spätestens um …“ (z. B. 22 Uhr). Baut auf `schedule` und dem Online-Ereignis aus `whatsapp` auf (gleiche Erkennung wie beim
  Ping). Nur in WhatsApp-Chats anbieten. Die geplante Nachricht wird genau einmal gesendet: beim Online-Kommen oder spätestens
  zum Rückfall-Zeitpunkt, je nachdem, was zuerst kommt.
- **WhatsApp-Status speichern:** Wie der Speichern-Knopf bei Instagram-Storys (`igstories`), nur für WhatsApp-Status
  (Bild/Video/Text) aus `whatsapp`. Gespeicherte Status bleiben über die 24 h hinaus im Chat sichtbar.
- **Zurückgezogene WhatsApp-Status behalten:** Löscht jemand seinen Status, nicht sofort entfernen, sondern bis zum Ablauf
  der 24 h behalten und mit kleinem Hinweis „zurückgezogen“ anzeigen.

**Nur Oberfläche (`frontend/chats/`, kein Backend nötig, kann jederzeit gebaut werden):**
- **Mini-Player oben:** Eine laufende Sprachnachricht spielt weiter, wenn man hochscrollt oder kurz in einen anderen Chat
  wechselt; oben eine schmale Leiste mit Name, Fortschritt, Pause und Schließen.
- **Animationen:** Öffnen und Schließen von Chats, Menüs, Blättern und Dialogen kurz und flüssig (150–220 ms, `--ease-out`),
  nur `transform`/`opacity`, keine Endlos-Animationen, kein dauerhaftes `will-change`, `prefers-reduced-motion` schaltet ab.
  Schließen entfernt das Element spätestens nach der Dauer (Timeout als Rückfall), damit nichts hängen bleibt.

---

## 5. Knifflige Stellen (bekannte Fallen)

- **Listen-Cache und `list_dirty`:** Ein Abruf, der während einer Änderung baut, darf nicht als frisch gelten (Generationszähler
  wie in Python). `cache_poll_s` baut die Liste auch bei geschlossener App neu.
- **App offen?** Mehrere Loops fragen nur, solange die App irgendwo offen ist (`/chats/alive`, SSE-Abonnenten über `bus.count()`).
  Diese Logik genau übernehmen, sonst fragt der Dienst Beeper ständig ab.
- **Range-Requests** bei `/video` und Audio (Seeking auf dem Handy). Statuscode 206, `content-range`, `accept-ranges`.
- **Dateien mit Hash-Dedup** (`files`, `files_hash`, `ref`): `compact` verweist gleiche Dateien aufeinander. Lesen muss `ref` auflösen.
- **Zeitstempel:** Python mischt ISO-Strings (`at TEXT`) und Unix-Floats (`REAL`). Genau dieselbe Form schreiben, sonst
  sortiert die Liste falsch (z. B. `Z` vs `+00:00`, Millisekunden).
- **JSON-Ausgabe:** Python `json.dumps` gibt Floats als `1.0` aus, ganze Zahlen ohne Punkt. serde macht es genauso, aber
  `f64`-Felder, die in Python `int` sind, als `i64` führen. Schlüssel-Reihenfolge ist egal, `null` gegenüber fehlendem Feld **nicht**.
- **Snapchat öffnen** (`snap_open`, `/v1/focus`, `beeper_park_chat`): Reihenfolge und Wartezeiten übernehmen.
- **Web-Push-Schlüssel** liegen in `kv`. Neu erzeugen würde alle angemeldeten Geräte abmelden.
- **Rechtschreibprüfung:** Ergebnisse vergleichen; wo die Bibliothek anders vorschlägt, die Python-Wortlisten einbetten.
- **Panics in Loops** dürfen nicht den Prozess beenden (siehe 3.4).

---

## 6. Absicherung: Gleichwertigkeit beweisen

### 6.1 Die vorhandenen Python-Tests (186 laut `pytest --collect-only`) gegen den Rust-Server laufen lassen
`chats/tests/conftest.py` startet schon Ersatz-Server für Beeper (MCP + REST) und Whisper. Umschalter einbauen:
- Ist `CHATS_RS_BIN` gesetzt, startet die `client`-Fixture **statt** `TestClient(create_app())` das Rust-Binary als Unterprozess
  (eigenes Temp-`DATA_DIR`, gleiche Umgebungsvariablen, die die Fixture heute setzt, freier Port) und gibt einen `httpx.Client`
  mit `base_url` zurück. Er hat dieselbe Schnittstelle wie der TestClient (`get/post/put/delete/patch`, `.json()`, `.status_code`).
- Ohne `CHATS_RS_BIN` ändert sich **nichts**.
- Tests, die Python-Interna patchen (`monkeypatch` auf `app.*`, direkte Aufrufe von `store.*` usw.), laufen gegen Rust nicht.
  Sie werden mit `@pytest.mark.python_only` markiert, und für jeden davon gibt es einen gleichwertigen Rust-Test in
  `chats/server/tests/` (gleicher Name). Liste in `docs/CHATS-RUST-ROUTEN.md`.
- Ziel: `CHATS_RS_BIN=… pytest -m "not python_only"` grün **und** `cargo test` grün **und** ohne Variable weiterhin alle 186 grün.

### 6.2 Vergleichslauf Python ↔ Rust
Skript `chats/server/parity/compare.py`: startet Python (uvicorn) und Rust nebeneinander gegen **dieselben** Ersatz-Server
(aus conftest importieren), jeweils mit eigener Kopie derselben Start-Datenbank. Dann eine Liste von Anfragen (mindestens jede
GET-Route einmal, dazu die wichtigsten POST/PUT/DELETE in sinnvoller Reihenfolge) an beide schicken und Statuscode, JSON
(normalisiert: Zeitstempel und zufällige IDs maskiert) und wichtige Header vergleichen. Ausgabe: Tabelle mit „gleich/abweichend“
und Diff. Ziel: keine Abweichungen außer dokumentierten, gewollten.

### 6.3 Echte Datenbank (nur lesen)
Mit einer **Kopie** einer echten `chats.db` (falls lokal keine da ist, mit einer aus den Tests gefüllten) prüfen: Rust startet,
migriert nichts kaputt, Python kann die Datei danach weiter öffnen und liefert dieselben Daten.

### 6.4 Leistung
Kurzer Vergleich mit `oha` oder einem kleinen Skript: `/api/v1/chats` und `/api/v1/chats/1/messages` gegen die Ersatz-Server,
Speicherbedarf im Leerlauf. Ergebnis ins Routen-Dokument.

---

## 7. Arbeitsweise und Reihenfolge

1. Phase für Phase (Abschnitt 4). Nach jeder Phase: `cargo fmt`, `cargo clippy`, `cargo test`, dann 6.1 für die bis dahin
   fertigen Routen. Erst weitermachen, wenn das grün ist.
2. Pro Python-Modul: Datei ganz lesen → Rust-Modul schreiben → Routen in `CHATS-RUST-ROUTEN.md` abhaken → Tests.
3. Nichts weglassen, weil es „selten gebraucht“ wird. Wenn etwas wirklich nicht geht (z. B. eine Bibliothek fehlt), im
   Routen-Dokument unter „Offen“ mit Grund eintragen und weitermachen, nicht stillschweigend auslassen.
4. Kein Raten bei Beeper-Formaten: die Ersatz-Server in `conftest.py` und die Parser in Python sind die Quelle.
5. Zwischenstand regelmäßig in `docs/CHATS-RUST-ROUTEN.md` festhalten (was fertig, was offen, was abweicht), damit die Arbeit
   bei einem Abbruch weitergeführt werden kann.

---

## 8. `docs/CHATS-RUST-ROUTEN.md` (vom Umbau gepflegt)

Tabelle aller Routen aus allen Python-Routern und `main.py`: Methode, Pfad, Python-Datei:Zeile, Rust-Datei, Status
(offen / fertig / getestet / Abweichung), Bemerkung. Dazu: Liste der Hintergrund-Loops, Liste der `python_only`-Tests mit ihrem
Rust-Gegenstück, Abschnitt „Offen“, Abschnitt „Gewollte Abweichungen“, Messwerte aus 6.4.

---

## 9. Umstellung (erst, wenn 6.1 bis 6.3 grün sind)

Diese Schritte **vorbereiten, aber nicht scharf schalten**. Ida entscheidet mit dem Nutzer:
- Neues `chats/Dockerfile.rs`: Stage 1 `rust:1-slim` baut `chats/server` (mit `chats/rust` als Abhängigkeit), Stage 2
  `debian:bookworm-slim` mit `tini`, `ffmpeg`, `ca-certificates`, Frontend-Dateien wie im heutigen Dockerfile, Nutzer `ida`
  (uid 1000), `/data`, Port 8000, Healthcheck mit `curl` oder einem eingebauten `ida-chats --health`.
- Vorschlag für `.github/workflows/docker-publish.yml`: Job `chats-rs-test` (cargo test + pytest gegen das Binary) als Text im
  Routen-Dokument, **nicht** in die Workflow-Datei schreiben.
- Rückweg: Das alte Python-Image bleibt baubar. Weil die Datenbank gleich bleibt, kann man jederzeit zurückwechseln.

---

## 10. Fertig heißt

- Jede Route aus Abschnitt 8 hat Status „getestet“ oder eine begründete gewollte Abweichung.
- `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` grün.
- `CHATS_RS_BIN=… pytest -m "not python_only"` grün, ohne Variable alle Python-Tests grün.
- Vergleichslauf 6.2 ohne ungeklärte Abweichungen.
- `Dockerfile.rs` baut (`docker build -f chats/Dockerfile.rs .`, falls Docker hier verfügbar ist, sonst nur `cargo build --release`).
- Kurzer Abschlussbericht: was fertig ist, was offen ist, was abweicht, Messwerte.
