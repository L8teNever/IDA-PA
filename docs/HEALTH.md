# IDA Health – Geräte mit ida-connect

Health ist wie Dashboard und Tasks eine **eigene App** im IDA-Stack (Dienst `health`, Port 8096, Volume `health-data`), gedacht für
`health.example.com`. Sie zeigt und bedient alle Geräte, auf denen der Agent **ida-connect** läuft
([github.com/L8teNever/Ida-connect](https://github.com/L8teNever/Ida-connect), Rust, ~1,2 MB):

* **Übersicht**: alle Geräte als Karten, live: online/offline, CPU, GPU (falls vorhanden), RAM, Platte, Temperatur, Netz, Mesh-IP, CPU-Verlauf der letzten Stunde.
* **Gerät → Übersicht**: Kacheln (CPU, GPU, RAM, Speicher, Temperatur + Lüfter, Netz, Laufzeit) und Verläufe für CPU (Mittel + Spitze),
  RAM/Swap, Temperatur, Netz, Platten-Durchsatz, GPU (nur wenn das Gerät eine meldet) und Last (nicht unter Windows) – 1 Std bis 1 Jahr, Zoom per Ziehen. Darunter je Kern, je Grafikkarte (Auslastung, VRAM, Temperatur), je Sensor,
  je Laufwerk, je Netzwerkkarte. Solange jemand zuschaut, schickt das Gerät alle 2 s, sonst alle 10 s.
* **Terminal**: Shell als root auf dem Gerät im Browser (xterm.js) – wie SSH, nur über Health.
* **Dateien**: Ordner durchsehen, Textdateien bearbeiten (Strg+S), hoch- und herunterladen (beliebig groß, in Stücken), umbenennen, löschen.
* **Wartung** (Tab pro Gerät): **Gesundheit** (SMART von SSD/HDD/NVMe, SD-/eMMC-Karte, Dateisystemfehler, Unterspannung beim Raspberry Pi),
  **Lüfter** (Auto, feste Stärke oder eigene Kurve: ab X °C Y %, Kurve per Ziehen im Diagramm) und **Selbstheilung** (Regeln wie
  „Container X läuft nicht → neu starten“, mit Bremse gegen Dauerschleifen). Läuft im Agent auf dem Gerät; Aktionen der Selbstheilung stehen im Protokoll.
* **Docker**: Compose-Stacks mit ihren Containern – Aktualisieren (`pull` + `up -d`), Neu starten, Stoppen/Starten, Logs,
  Compose-Datei und `.env` bearbeiten. Auch gestoppte Container. **Wer verbraucht was** (oben im Tab und in der Übersicht):
  CPU und RAM aufgeteilt in System (alles außerhalb von Docker) und Docker, je Container CPU (Anteil am ganzen Gerät) und RAM,
  Platz von Images/Containern/Volumes/Build-Cache und Images ohne Container. Momentaufnahme per `docker stats --no-stream`
  (nur mit `GET …/docker?stats=1`, die Oberfläche fragt so; ohne bleibt die Antwort wie bisher, z. B. für `geraet_docker`); die Übersicht lädt sie höchstens einmal pro Minute.
* **System**: Hardware und System, Updates prüfen und installieren (apt/dnf/apk/pacman), ida-connect aktualisieren, Neustart,
  Cloudflare Mesh einrichten, Name/Notizen, Gerät entfernen, **Protokoll** aller Aktionen (wer, was, wann).

## Wie es zusammenhängt

```
Gerät (ida-connect) ──WebSocket, ausgehend──► health.example.com/api/v1/agent/ws ──► Dienst health (SQLite)
                                                                                      ▲            ▲
Browser (Cloudflare Access) ── health.example.com ───────────────────────────────────┘            │
IDA (geraet_*-Tools, intern http://health:8000, Bearer HEALTH_IDA_TOKEN) ──────────────────────────┘
```

Alles läuft über die eine Verbindung, die das Gerät aufbaut: Messwerte, Anfragen (`req`/`res`) und Shell-Sitzungen (`pty_*`).
Kein offener Port am Gerät, klappt hinter NAT und Mobilfunk. Protokoll: [HEALTH-PROTOKOLL.md](HEALTH-PROTOKOLL.md).

**Speicher** (`health.db`, SQLite WAL): eine schmale Zeile je Gerät und Zeitpunkt (`samples`, WITHOUT ROWID, Schlüssel Gerät+Auflösung+Zeit)
mit CPU, CPU-Spitze, RAM, Swap, Last, Temperatur (max. aller Sensoren), Netz, Platten-Durchsatz und -Belegung, GPU (höchste Auslastung aller Grafikkarten; fehlende Spalten werden
beim Start nachgerüstet). GPU-Quellen im Agenten: `nvidia-smi` (Linux/Windows), amdgpu über `/sys` (Linux), unter Windows die
Leistungsindikatoren wie im Task-Manager (auch Intel/AMD). Einzelwerte höchstens alle
10 s, 48 Stunden lang; danach 5-Minuten-Mittel (mit Spitzen) für 400 Tage. Geschrieben wird gesammelt alle 5 s in einer Transaktion.
Details (je Kern, Sensor, Laufwerk, Netzwerkkarte) gibt es nur als letzten Stand. Auf dem Gerät wird nichts gespeichert.

## Gerät hinzufügen

1. Auf dem Gerät: `curl -fsSL https://raw.githubusercontent.com/L8teNever/Ida-connect/main/install.sh | sudo sh`
2. `http://<gerät>:1111` öffnen, PIN aus der Installation eingeben, **„Mit IDA verbinden“**.
3. Health öffnet sich (Cloudflare-Anmeldung), Name prüfen, „Ins Cloudflare Mesh aufnehmen“ an/aus, **Verbinden**.

Oder in Health **„Gerät hinzufügen“** → fertiger Befehl mit Einmal-Code (`--code …`, 10 Minuten gültig) – dann ganz ohne Browser.
Mit Häkchen „Mesh“ legt Health dabei gleich den Mesh-Knoten an und hängt `--mesh-token …` (und, wenn Health selbst im Mesh ist,
`--mesh-server http://<Mesh-IP>:8000`) an. Das Skript richtet damit WARP ein, bevor ida-connect zum ersten Mal startet, und schon das
Koppeln läuft übers Mesh. Wird der Code nie benutzt, löscht Health den Knoten nach Ablauf wieder.
ida-connect läuft auf dem Gerät als Systemdienst (`ida-connect.service`, systemd, kein Docker). Optionen des Install-Skripts (Update, Entfernen, anderer Port): siehe README von Ida-connect.

### Windows-PC

In „Gerät hinzufügen“ auf **Windows** umschalten. Der Befehl ist für eine normale PowerShell; das Skript fragt einmal per UAC nach Administrator-Rechten:
`& ([scriptblock]::Create((irm -Headers @{Authorization='Pair <code>'} '<Health>/api/v1/agent/install.ps1'))) -Server '<Health>' -Code '<code>' -Health`
(ohne GitHub-Token in Health kommt `install.ps1` direkt von GitHub). Verbunden wird über die öffentliche Adresse (`HEALTH_PUBLIC_URL`,
Bypass für `/api/v1/agent`). Der Einmal-Code wird beim ersten Verbinden gegen Geräte-Id und Secret getauscht, Mesh gibt es unter
Windows nicht. ida-connect liegt dann in `%LOCALAPPDATA%\Programs\ida-connect`, startet bei der Anmeldung ohne Fenster
(Aufgabenplanung, Aufgabe „ida-connect“, „Mit höchsten Privilegien“) und läuft **als der Benutzer mit Administrator-Rechten** (ohne: `-NoAdmin` anhängen). Befehle aus Health und IDA (`geraet_befehl`) laufen in
PowerShell, Pfade sind `C:/…`, und im Datei-Browser ist `/` die Liste der Laufwerke. Den Docker-Tab blendet Health bei Windows-Geräten
aus. Lüfter, SMART und Systemupdates gibt es dort nicht. Programm im Release: `ida-connect-windows-x86_64.exe`
(Download über Health: `/api/v1/agent/download/windows-x86_64`).

## Cloudflare Mesh

Mit Mesh bekommt das Gerät eine eigene IP aus `100.96.0.0/12`; alles, was darauf läuft, ist dann von jedem WARP-Gerät aus erreichbar.
Beim Koppeln (Häkchen) oder unter System → „Einrichten“ legt Health per API einen Mesh-Knoten an
(`POST /accounts/{id}/warp_connector`, Token: `GET …/warp_connector/{id}/token`) und schickt den Token ans Gerät; der Agent installiert
`cloudflare-warp` (apt, Debian/Ubuntu/Raspberry Pi OS) und meldet sich mit `warp-cli connector new <token>` an.

* Braucht `HEALTH_CLOUDFLARE_API_TOKEN` mit **Cloudflare One Connectors Write** (eigener Token, nicht der des Dashboards).
  Ohne Token: in Cloudflare unter Networking → Mesh einen Knoten anlegen und den Token unter System → „Mit eigenem Token“ (oder auf
  der lokalen Seite des Geräts) einfügen.
* Einmal pro Konto muss Mesh in Cloudflare eingeschaltet sein (Assistent unter Networking → Mesh).
* Nur 64-Bit (x86_64, aarch64). 32-Bit-Geräte haben alles andere, aber kein Mesh.
* Gerät entfernen löscht auch den Mesh-Knoten (sofern Health ihn angelegt hat und kein anderes Gerät ihn benutzt).
* Ein neuer Versuch („Einrichten“) nimmt den Knoten, den das Gerät schon hat – es entsteht kein weiterer.

### Nur über das Mesh

Einstellung **„Nur über das Mesh“** (Standard an, `MESH_ONLY`): Sobald Health selbst im Mesh ist, reden Geräte mit WARP nur noch
über das Mesh mit Health, nicht mehr über das Internet. Ist WARP am Gerät getrennt, verbindet ida-connect es neu. Die öffentliche Adresse
nimmt ein Gerät dann nur noch zum Koppeln (solange WARP dort noch nicht läuft), ohne WARP (32-Bit) und als **Notweg**, wenn das Mesh
15 Minuten lang nicht geht – danach wechselt es von selbst zurück. Ist Health nicht im Mesh, gilt die Einstellung nicht.

**Voraussetzung: UDP nach außen.** WARP braucht UDP (WireGuard 2408/500, MASQUE 443). Lässt eine Firewall vor dem Server keine
UDP-Antworten durch (z. B. die Hetzner-Robot-Firewall ohne UDP-Regel), bleibt WARP bei „Connecting“ hängen.
Ausweg ohne UDP: MASQUE, das auf HTTP/2 über TCP 443 zurückfällt. Das Zero-Trust-Geräteprofil „Mesh Network Profile“ hat
`tunnel_protocol: masque`, greift aber nur, wenn sein Match zur Team-Domain passt (`warp_connector@<team>.cloudflareaccess.com`).
Nach einem Wechsel der Team-Domain zeigt der Match oft noch auf die alte. Dann landen die Knoten im Standardprofil und nutzen
WireGuard. Prüfen: `warp-cli settings` → `Profile ID` und `WARP tunnel protocol`.

### Health selbst im Mesh

Der Container hat WARP (`cloudflare-warp`). Unter **Einstellungen → Cloudflare Mesh → „Health ins Mesh aufnehmen“** legt Health
einen eigenen Knoten `ida-health` an, verbindet WARP damit und schickt seine Adresse `http://<Mesh-IP>:8000` an alle Geräte
(`config.mesh_server`). Geräte, die selbst im Mesh sind, schicken dann alles über das Mesh – sonst oder bei Problemen über die
öffentliche Adresse. Beim Gerät steht unter System „Verbunden über“.

* Braucht im Compose beim Dienst `health`: `cap_add: [NET_ADMIN]`, `devices: [/dev/net/tun]` und
  `sysctls: net.ipv4.conf.all.src_valid_mark=1` (steht so in `docker-compose.yml`). Fehlt das, startet Health normal, nur ohne WARP;
  die Einstellungsseite sagt dann, was fehlt. `HEALTH_WARP=0` schaltet WARP ganz ab.
* Die Registrierung liegt in `/data/warp` (Volume `health-data`) und übersteht Updates.
* **Über die Mesh-IP ist nur der Agent-Pfad erreichbar** (`/api/v1/agent/*`), nicht Oberfläche und API – dort steht kein
  Cloudflare Access davor. Geprüft wird die lokale Adresse der Verbindung, die sich nicht per Header fälschen lässt.
* Feste Adresse statt der automatischen: Einstellung „Adresse von Health im Mesh“.

## Updates von ida-connect

Beim Gerät unter **System → ida-connect**: „Nach Update suchen“ (das Gerät fragt GitHub), „Jetzt installieren“ und Auto-Update
(Standard an, alle 6 Stunden). Auf dem Gerät: `sudo ida-connect update`. Kopplung und Einstellungen bleiben; startet die neue Version
nicht, kommt die alte zurück.

### GitHub-Zugang (Repos privat)

Unter **Einstellungen → GitHub** (oder in der .env) zwei Tokens eintragen:
- `GITHUB_TOKEN` – bleibt auf dem Server: fein abgestuft, nur Repo Ida-connect, „Contents: Read-only“.
- `GITHUB_PACKAGES_TOKEN` – geht an die Geräte (`docker login ghcr.io`): klassisch, **nur** `read:packages`.

Dann:
- holen Geräte Version, Install-Skript und Programm von ida-connect über Health (`/api/v1/agent/release`, `/api/v1/agent/install.sh`, `/api/v1/agent/install.ps1`,
  `/api/v1/agent/download/<arch>`, Anmeldung mit Geräte-Secret oder Einmal-Code) – das Repo kann privat sein;
- zeigt „Gerät hinzufügen“ einen Install-Befehl, der das Skript von Health lädt statt von GitHub;
- meldet Health Geräte mit Docker bei `ghcr.io` an (beim Verbinden und nach Änderung des Tokens; abschaltbar), private Images
  lassen sich normal ziehen. Von Hand: `POST /api/v1/devices/<id>/registry-login`.

Reihenfolge beim Umstellen: erst alle Geräte auf eine ida-connect-Version mit diesem Weg bringen, Token in Health eintragen, dann Repos
privat stellen. Ältere Agenten fragen direkt GitHub und bleiben sonst hängen.

## Einrichten im Stack

`.env` (siehe `.env.example`):

```
HEALTH_PORT=10.7.0.1:8457             # nur für den Tunnel
HEALTH_PUBLIC_URL=https://health.example.com
HEALTH_IDA_TOKEN=<openssl rand -hex 32>
HEALTH_ACCESS_TEAM=<team>             # aus <team>.cloudflareaccess.com
HEALTH_ACCESS_AUD=<AUD-Tag der Access-App>
HEALTH_CLOUDFLARE_API_TOKEN=          # optional, nur für Mesh
```

Cloudflare (Zero Trust):

1. Tunnel-Route `health.example.com` → `http://10.7.0.1:8457` (WebSockets sind bei Cloudflare automatisch an).
2. Access-App **health.example.com** – Policy „Allow“ nur für dich.
3. Zweite Access-App **health.example.com/api/v1/agent** – Policy **Bypass** (Everyone). Ohne sie bekommt der Agent nur die
   Login-Seite und meldet „Cloudflare Access blockiert den Agent-Pfad“. Dieser Pfad hat eigene Anmeldung: Einmal-Code beim Koppeln,
   danach Geräte-Id + Secret (Health speichert nur SHA-256). Statt Bypass geht auch ein Service-Token (Felder `cf_client_id` /
   `cf_client_secret` in `/etc/ida-connect/config.json`).
4. AUD-Tag der Access-App aus Schritt 2 als `HEALTH_ACCESS_AUD` eintragen – dann prüft Health das Access-JWT selbst
   (Signatur, Aussteller, Zielgruppe) und ein direkter Aufruf am Port hilft niemandem.

Ohne `HEALTH_ACCESS_AUD`, aber mit `HEALTH_IDA_TOKEN`, lässt Health Browser nur durch, wenn Cloudflare Access davor stand (Header des
Tunnels). Ganz ohne beides bleibt Health **zu** (503 „nicht abgesichert“); nur mit `ALLOW_OPEN=1` ist es zum Testen offen.

## Sicherheit

* Die Shell ist root auf dem Gerät. Darum: Oberfläche nur hinter Access, Port nur an die Tunnel-IP binden.
* Browser-WebSockets (Live, Terminal) und Uploads prüfen den `Origin` (gegen fremde Seiten), Koppeln hat einen CSRF-Token.
* Rücksprung beim Koppeln nur zu `http(s)://<gerät>/pair/done` – keine anderen Adressen. Liegt die Seite des Geräts nicht in einem
  privaten Netz (privat, Loopback, CGNAT/Mesh, `.local`/`.lan`), warnt die Bestätigungsseite und Mesh ist nicht vorausgewählt.
* Docker- und Update-Befehle setzt Health selbst zusammen (`shlex.quote`), Aktionen nur aus einer festen Liste.
* Jede Aktion (Befehl, Shell, Datei schreiben/löschen, Docker, Update, Mesh, Koppeln) landet im Protokoll des Geräts.

## IDA und IDA Code

Mit `HEALTH_URL` (Standard `http://health:8000`) und `HEALTH_IDA_TOKEN` bekommt IDA die Tools `geraete_liste`, `geraet_status`,
`geraet_befehl`, `geraet_dateien`, `geraet_datei_lesen`, `geraet_datei_schreiben`, `geraet_docker`, `geraet_docker_aktion`,
`geraet_docker_logs`, `geraet_update` (`services/mcp/device_tools.py`).

* **Ida** (Haupt-Agent) im Chat: alle Geräte. Ändern nur nach klarem Auftrag (steht so in den Tools).
* **Code-Threads**: nur die Geräte, die beim Projekt gewählt sind (Projekt-Menü → **„Geräte wählen“**, gespeichert in
  `code_projects.devices`). Befehle, Schreiben, Docker-Aktionen und Updates brauchen in „Nachfragen“/„Bearbeiten“ deine Freigabe,
  bei „Voller Zugriff“ laufen sie direkt. Der Prompt des Threads nennt die Geräte.
* Stella (Telefon/Live) bekommt die Tools nicht (`VOICE_DENY_TOOLS` enthält `geraet*`).

## API (Auszug)

| | |
|---|---|
| `GET /api/v1/devices` | alle Geräte mit `online`, `info`, `latest` |
| `GET /api/v1/devices/{id oder Name}/history?range=3600` | Verlauf |
| `POST /api/v1/devices/{id}/exec` | `{cmd, timeout, user}` |
| `GET …/fs/list?path=`, `GET …/fs/read?path=`, `GET …/fs/download?path=`, `POST …/fs/write`, `POST …/fs/upload?path=` | Dateien |
| `GET …/docker`, `POST …/docker/stack {name, action}`, `POST …/docker/container`, `GET …/docker/logs` | Docker |
| `GET …/updates`, `POST …/update {target: system\|agent}`, `POST …/mesh {token?}` | System |
| `GET …/agent-update`, `POST …/auto-update {on}` | Update von ida-connect prüfen, Auto-Update am Gerät |
| `GET /api/v1/settings/mesh-self`, `POST …/mesh-self/join`, `POST …/mesh-self/leave` | Health selbst im Mesh (nur Browser) |
| `POST /api/v1/pair-codes {name, mesh, platform: linux\|windows}` | Einmal-Code + Install-Befehl (Windows: PowerShell, ohne Mesh) |
| `WS /api/v1/live?dev=`, `WS /api/v1/devices/{id}/shell` | Live-Werte, Terminal |
| `WS /api/v1/agent/ws` | die Geräte (Bypass in Access) |
