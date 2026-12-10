# IDA Code – eigene App für den Code-Bereich

Der Code-Bereich (Projekte, Threads, Änderungen, Dateien, Vorschau) läuft als **eigene App** mit eigener Adresse und eigener PWA, so wie Kalender und Wiki:

* **Gleiche Arbeit wie in IDA**: KI-Accounts, Modelle, Projekte, Git und die GitHub-Anmeldung bleiben in IDA. Der Dienst `code` hat keine eigenen Daten. Er liefert die Oberfläche aus und reicht die API-Aufrufe intern an IDA (`http://app:8000`) weiter. Antworten werden gestreamt.
* **Nur freigegebene Endpunkte**: `bootstrap`, `usage`, `chat`/`chats/*`, `code/*`, `github/*`, `uploads`, `files`. Alles andere aus IDA ist über die Code-App nicht erreichbar.
* **Gleicher Look wie Kalender und Wiki**: dieselben Design-Dateien (`frontend/css/tokens.css`, `components.css`) und Schriften, Leiste links, Bereich rechts für Änderungen und Dateien.
* **Eigenständige PWA** unter `https://code.example.com` hinter **Cloudflare Zero Trust** (keine eigene Anmeldemaske).

## Advisor, Subagents und benutzte Modelle

* **Advisor**: Im Modell-Menü unter „Advisor“ lässt sich ein stärkeres Claude-Modell wählen. Claude darf es während der Aufgabe um Rat fragen (CLI-Flag `--advisor`). Die Wahl gilt für alle weiteren Nachrichten, auch die in der Warteschlange, bis du „Aus“ wählst. Bei Antigravity-Accounts bleibt der Advisor aus. Zur Wahl stehen nur Modelle, die stärker sind als das Hauptmodell; der Server prüft das noch einmal (`stronger` in `services/claude/models.py`), auch bei „Auto“. Grund: Jede Frage liest den ganzen Verlauf ohne Cache-Rabatt.
* **Im Thread**: Jeder Advisor-Aufruf erscheint als Karte „Advisor · <Modell> um Rat gefragt“. Seinen Rat schickt die API verschlüsselt nur an Claude, deshalb ist er nicht lesbar. Subagents (`Agent`/`Task`) erscheinen als Karte „Subagent · <Typ> · <Modell>“. Ohne eigenes Modell steht dort „wie Hauptmodell“.
* **Unter der Antwort** stehen alle Modelle, die mitgearbeitet haben (aus `modelUsage` der CLI). Die Liste erscheint, sobald es mehr als eins war oder ein Advisor gewählt ist. Sie wird in `meta.models` bzw. `meta.advisor` der Nachricht gespeichert.

## Token-Verbrauch

* **Feste Grenze:** Ab 150.000 Tokens fasst Claude den Verlauf zusammen, egal wie groß das Fenster des Modells ist (`CODE_COMPACT_TOKENS`, mindestens 67.000, 0 = Standard der CLI). Jeder Schritt liest den ganzen Verlauf neu, deshalb kosten lange Threads so viel. Die Anzeige „Kontext“ zählt bis zu dieser Grenze.
* **Sparsam lesen:** Der System-Prompt verlangt erst suchen, dann nur den passenden Abschnitt lesen (`code_section`).

## Umgebung der Shell

Claude bekommt nur die Variablen aus `ENV_KEEP` (`services/claude/runner.py`) und die Git-/GitHub-Werte des Projekts, nicht die Zugänge aus IDAs `.env`. Das verhindert, dass sie aus Versehen im Thread landen. Es ist keine harte Trennung: Die Shell läuft im selben Container und mit demselben Benutzer wie IDA.

## Einrichtung

1. In `.env` (siehe `.env.example`):
   ```ini
   CODE_PUBLIC_URL=https://code.example.com
   # CODE_PORT=8084
   # IDA_PUBLIC_URL=https://ida.example.com
   ```
2. **Cloudflare Tunnel**: `code.example.com` → `http://code:8000` (bzw. Host-Port `8084`).
3. **Cloudflare Access**: `code.example.com/*` → `Allow` (dein Login), genau wie beim Kalender und Wiki.
4. `docker compose pull && docker compose up -d`

Ist `CODE_PUBLIC_URL` gesetzt, öffnet „Code“ in der IDA-Seitenleiste die neue App, und alte Links nach `/code/...` leiten dorthin weiter. Ist es leer, bleibt der Code-Bereich wie bisher in IDA.

## Entwicklung

```sh
cd code && pip install -r requirements-dev.txt && python -m pytest
IDA_INTERNAL_URL=http://localhost:8080 FRONTEND_DIR=../frontend uvicorn app.main:app --port 8084
```


## Sandbox

Jeder Code-Thread bekommt eine eigene Sandbox: einen Linux-Container (`node:22-bookworm`) mit Root, Node, Python, git und Internet.
Die KI nutzt sie mit `sandbox_ausfuehren`, der Nutzer im Tab „Sandbox“ der Code-App.

- Der Dienst `sandbox` (`app/sandbox/main.py`) hat als einziger für IDA den Docker-Socket und kennt keine Zugangsdaten (kein `env_file`). Er kann nur Sandbox-Container anlegen.
- Das Projekt kommt als Kopie nach `/workspace`, ohne `.git` und `.env`. Änderungen landen nicht im echten Projekt.
- 2 GB RAM und 2 CPUs. Mehr RAM (bis `SANDBOX_MAX_GB`, Standard 6) fragt die KI mit `sandbox_mehr_ram`, der Nutzer bestätigt im Thread. Das gilt bis zum nächsten Stopp.
- 15 Minuten ohne Befehl: Die Sandbox stoppt samt allem, was darin läuft. Dateien bleiben, nach 7 Tagen ohne Nutzung wird alles gelöscht.
- **Installationen sind gemeinsam:** Was ein Thread installiert, haben alle Sandboxen. `/usr/local` (npm -g, pip), `/root` (Rust/cargo, ~/.local, Caches von npm/pip/uv/pnpm) liegen in den Volumes `ida-sandboxes-local` und `ida-sandboxes-root`. apt-Pakete merkt sich ein Hook in `/root/.ida-sandbox/apt-pakete`, eine neue Sandbox installiert sie beim Anlegen aus dem gemeinsamen Paket-Cache (`ida-sandboxes-apt`, `ida-sandboxes-apt-lists`) nach (höchstens 75 s). Nur `/workspace` mit `node_modules`, `.venv`, `target` gehört jedem Thread allein, das Installieren dort geht dank der Caches schnell.
- Ältere Sandboxen ohne diese Volumes werden beim nächsten Start neu angelegt, ihr `/workspace` bleibt.
- Ist etwas Gemeinsames kaputt (z. B. ein schlechtes `npm i -g`): im Tab „Sandbox“ der Knopf ↺ bzw. `POST /api/v1/code/sandbox-shared/reset`. Geht nur, wenn keine Sandbox läuft; die Projektordner bleiben.
- Eingeschaltet wird sie mit `SANDBOX_SECRET` in der `.env`.
- Netz: Internet ja, Server und lokales Netz nein. Das regelt die Firewall des Servers über die Schnittstelle `ida-sandbox0` (`ida-sandbox-firewall.service`, auf dem Server eingerichtet). Auf einem neuen Server muss sie dort neu eingerichtet werden, sonst erreicht die Sandbox interne Dienste.

## Browser

Die KI testet Weboberflächen selbst: Sie startet den Server in der Sandbox und öffnet `http://localhost:PORT` mit `browser_oeffnen`. Siehe [BROWSER.md](BROWSER.md).

## Server-Stack (Docker auf dem Server)

Pro Projekt lassen sich im Projekt-Menü unter **Server-Stacks wählen** ein oder mehrere Docker-Stacks des Servers einstellen (Liste aus dem
Dashboard). Bei mehreren gibt die KI bei jedem Tool `stack` an. Die KI im Thread bekommt dann diese Tools. Sie gehen über die interne API des Dashboards (`DASHBOARD_URL`,
Standard `http://dashboard:8000`), SSH braucht es dafür nicht:

| Tool | Was es macht | Freigabe |
|---|---|---|
| `server_status` | Dienste, Zustand, Image, Health, öffentliche URLs mit Schutz (Zero Trust / öffentlich) | nie |
| `server_logs` | letzte Zeilen eines Dienstes, optional gefiltert | nie |
| `server_befehl` | Shell-Befehl im laufenden Container (`docker exec … sh -c`), wie ein Terminal | bei „Nachfragen“ und „Bearbeiten“ |
| `server_aktion` | `update` (pull + up -d), `restart`, `start`, `stop`, `up`; wartet, bis der Vorgang fertig ist | bei „Nachfragen“ und „Bearbeiten“ |
| `server_dateien` | Compose-Dateien und `.env` des Stacks mit Pfad | nie |
| `server_datei_lesen` | eine dieser Dateien lesen | nie |
| `server_datei_schreiben` | eine dieser Dateien schreiben (YAML wird geprüft, alter Stand im Dashboard gesichert); wirkt nach `server_aktion up` | bei „Nachfragen“ und „Bearbeiten“ |

„Immer erlauben“ gilt bei Befehlen für alle Befehle in diesem Stack und bei Aktionen je Aktion, jeweils nur in diesem Thread.
Ohne gewählten Stack sagen die Tools das. Das Dashboard selbst nimmt keine Befehle an. Im Prompt steht, welcher Stack zum Projekt gehört.

**Projekt aus Server-Stacks:** Beim Hinzufügen gibt es den Reiter „Server-Stacks“ für Docker-Sachen, die in keinem Repo liegen
(z. B. ein Minecraft-Server). Das Projekt ist ein lokaler Ordner (Notizen, Skripte) mit einer kurzen `CLAUDE.md`, die echten Dateien
bleiben auf dem Server und laufen über die Tools oben.

## Projekt-Kontext

Im Projekt-Menü (und auf der Projektseite) unter **Kontext für alle Threads** steht freier Text, der in jedem Thread des Projekts im
Prompt landet (`<projekt_kontext>`), ab der nächsten Nachricht auch in bestehenden Threads.
