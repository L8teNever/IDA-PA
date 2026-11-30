# IDA

Persönliche KI-Assistentin mit mehreren Agents (Ida, Stella, Lea …), Chats, Routinen, Auslösern („neue Mail → Routine“), Skills und Langzeit-Gedächtnis.
Läuft als Docker-Compose-Stack: Python-Backend (FastAPI) mit Weboberfläche, PostgreSQL-Datenbank, Claude über die Claude-Code-CLI (Abo, kein API-Key).

## Starten

```bash
git clone https://github.com/L8teNever/IDA-PA.git && cd IDA-PA     # oder nur docker-compose.yml + .env.example kopieren
cp .env.example .env          # POSTGRES_PASSWORD eintragen
docker compose up -d          # zieht ghcr.io/l8tenever/ida-pa:latest
```

Dann `http://<server>:8080` öffnen.

**Keine eigene Anmeldung:** IDA hat kein Passwort und kein Login. Wer die Adresse erreicht, kann alles bedienen –
auch die verbundenen MCPs (Mails senden, SSH …). Den Zugang deshalb davor absichern, z. B. mit Cloudflare Zero Trust
oder einem VPN, und den Port nicht offen ins Internet stellen.

* **Updates:** `docker compose pull && docker compose up -d` – oder automatisch mit `docker compose --profile autoupdate up -d` (Watchtower prüft alle 10 Minuten).
* **Privates Repo:** einmal `docker login ghcr.io` (GitHub-Token mit `read:packages`), sonst kann das Image nicht geladen werden.
* **Selbst bauen:** `docker compose -f docker-compose.yml -f docker-compose.dev.yml up -d --build`

### Claude-Account anmelden

Unter **Einstellungen → Claude-Accounts → „Im Browser anmelden“**: Link öffnen, bei Claude einloggen, den angezeigten Code
in IDA einfügen. Die Claude-CLI speichert den Login selbst im Daten-Volume (inkl. automatischer Erneuerung).
Alternativ: `~/.claude/.credentials.json` hochladen oder einen Token aus `claude setup-token` einfügen.

Mehrere Accounts sind möglich; ist einer am Limit, nehmen Chats, Routinen und Agents automatisch den nächsten.

### Daten vom alten Prototyp übernehmen

```bash
docker compose cp legacy/node-app app:/tmp/legacy
docker compose exec app python -m app.cli import-legacy /tmp/legacy
```

Routinen kommen pausiert an (erst prüfen, dann einschalten).

## Seiten

| URL | Inhalt |
|---|---|
| `/` | Start: Infos (Benachrichtigungen der Agents) und Heute |
| `/a/<agent>` | Startseite eines Agents, Chat mit ihm |
| `/chat/<id>`, `/chats?q=` | Chats |
| `/nachrichten` | Benachrichtigungen, Nachrichten zwischen Agents |
| `/routinen`, `/routinen/neu`, `/routinen/<id>` | Routinen (Zeitplan oder Auslöser) |
| `/limits` | KI-Limit aller Accounts |
| `/einstellungen/agents/<id>`, `/mcp/<id>`, `/skills/<id>`, `/gedaechtnis`, `/accounts` | Einstellungen |

API-Doku: `/api/docs`.

## Eigene Adressen

Im Repo steht keine eigene Domain. Alle Adressen kommen aus der Konfiguration – fehlt eine, ist die Funktion aus (oder meldet, was fehlt).

| Wo | Was | Wofür |
|---|---|---|
| `.env` (Server-Stack) | `IDA_PUBLIC_URL` | IDA selbst: OAuth-Rücksprung, Google, Push, Link in Chats |
| | `WIKI_PUBLIC_URL`, `KALENDER_PUBLIC_URL`, `TASKS_PUBLIC_URL`, `MAIL_PUBLIC_URL`, `CHATS_PUBLIC_URL`, `CODE_PUBLIC_URL`, `DASHBOARD_PUBLIC_URL`, `SERVER_PUBLIC_URL`, `VOICE_PUBLIC_URL` | Links zwischen den Apps |
| | `HEALTH_PUBLIC_URL` | Install-Befehl und Koppeln in Health (ohne: kein Install-Befehl) |
| | `INFO_PUBLIC_URL` | QR-Code zum Koppeln der Handy-App in IDA Info |
| | `SITES_TOKEN_DOMAIN` | Websites mit „fester Adresse“ (ohne: aus) |
| | `LINKS_DOMAINS` | Kurzlinks, erste = Standard (ohne: aus) |
| | `CHATS_ANDROID_PACKAGE` | Paketname der Android-App für Firebase |
| GitHub → Settings → Secrets and variables → Actions → **Variables** | `CHATS_URL`, `ANDROID_PACKAGE` | Android-APK (siehe docs/CHATS-ANDROID.md); fehlen sie, bricht der Build ab |
| Geräte (ida-connect) | `--server` beim Installieren | steht im Befehl aus Health → „Gerät hinzufügen“ |

Vorlage: `.env.example`.

## Aufbau

```
backend/app/
  main.py          App, Start (Migrationen, Seed, Scheduler), Auslieferung der Seiten
  config.py        Einstellungen aus der Umgebung
  db.py, models/   Datenbank und Tabellen (eine Datei je Bereich)
  schemas/         Eingaben der API
  api/             ein Router je Bereich (+ serializers.py für die Ausgaben)
  services/        Logik: claude/ (CLI, Prompts, Limits), mcp/ (Connector-Client, internes Agent-MCP),
                   memory/ (Gedächtnis), agents, routines, triggers, chat, jobs, scheduler, skills
  cli.py           Import alter Daten, Passwort setzen
backend/alembic/   Datenbank-Migrationen
backend/tests/     pytest (startet die echte App mit einem Fake-Claude)
frontend/          index.html, css/ (Design), js/ (Router, API, ui/, pages/ – eine Datei pro Seite)
```

**Erweitern:** neue Tabelle → `models/` + `alembic revision --autogenerate`; neue API → Router in `api/` und in `main.py` eintragen; neue Seite → Datei in `frontend/js/pages/` und Route in `main.js`; neues Agent-Tool → `services/mcp/hub.py`.

## Entwicklung

```bash
cd backend
python -m venv .venv && .venv/Scripts/pip install -r requirements-dev.txt   # Linux/Mac: .venv/bin/pip
APP_PASSWORD=test .venv/Scripts/uvicorn app.main:app --reload               # SQLite unter ./data
.venv/Scripts/python -m pytest
```

Ohne `DATABASE_URL` nutzt die App SQLite unter `data/` – praktisch zum Entwickeln. Im Compose läuft PostgreSQL.
GitHub Actions testet bei jedem Push gegen SQLite **und** PostgreSQL und baut danach das Image.

Details zum Umbau und zu den Entscheidungen: [docs/PLAN.md](docs/PLAN.md).

Eigene Apps im Stack (eigener Port, eigene PWA): Kalender ([docs/KALENDER.md](docs/KALENDER.md)), Wiki ([docs/WIKI.md](docs/WIKI.md)),
Code ([docs/CODE.md](docs/CODE.md)), Dashboard für den Server – Docker-Stacks, Leistung, Speicher ([docs/DASHBOARD.md](docs/DASHBOARD.md)) – und IDA Server zum Einrichten: Websites, Veröffentlichen über den Tunnel, Stacks, Dateien ([docs/SERVER.md](docs/SERVER.md)). IDA Health zeigt und bedient deine Geräte mit dem Agenten ida-connect – Messwerte im Verlauf, Shell, Dateien, Docker, Updates, Cloudflare Mesh ([docs/HEALTH.md](docs/HEALTH.md)).
IDA Info (Rust) – Handy-Daten: Standort, Aktivität, Akku, Bereiche, Zeitleiste und Verlauf; Ida fragt sie ab, Routinen starten bei Wechseln ([docs/INFO.md](docs/INFO.md)).
Tasks – Aufgaben-App mit Wischen (heute, geplant, erledigt) und Stella im Aufgaben-Modus ([docs/TASKS.md](docs/TASKS.md)).
IDA Mail – Gmail im IDA-Stil: lesen, schreiben, antworten, live ([docs/MAIL.md](docs/MAIL.md)).
IDA HTML – Code-Editor mit Live-Vorschau im Browser ([docs/HTML.md](docs/HTML.md)).
Stella – Live-Gespräch mit Gemini Live über den Live-Knopf und am Telefon (Telnyx), eigener Container „voice“ ([docs/STELLA.md](docs/STELLA.md)).
