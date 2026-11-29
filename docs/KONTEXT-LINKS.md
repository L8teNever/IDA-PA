# Kontext-Chats: Kontext-Links und Board-Chats

Ein **Kontext-Chat** ist ein normaler Chat mit Ida, der von Anfang an alles zu einem Thema weiß. Ida bekommt bei **jeder Antwort** einen Kontext-Block in den System-Prompt (`services/context_links.chat_extra`), auch im Live-Gespräch aus diesem Chat.

| Art | Woher | Was Ida bei jeder Antwort bekommt |
|---|---|---|
| Kontext-Link `/k/<token>` | Ida legt ihn an (`kontext_link_erstellen`), z. B. für einen Termin | den Text des Links, bei einem Termin dessen **aktuellen Stand** aus dem IDA Kalender |
| Board-Chat | Knopf **Chat** an einem Smart Board im Wiki | das Board **frisch aus dem Wiki** (Titel, Auftrag, Inhalt bis 16 000 Zeichen, Dateinamen) |

## Kontext-Links

- **Anlegen:** Ida mit `kontext_link_erstellen` (Titel, Kontext bis 8000 Zeichen, optional `termin` = ID im IDA Kalender, `ablauf`). Die URL schreibt sie in das Feld `url` des Termins.
- **Ablauf:** standardmäßig **30 Tage**, `nie` = läuft nie ab, ein Datum `JJJJ-MM-TT` oder eine Anzahl Tage. Ein abgelaufener Link öffnet nichts mehr, der Chat dahinter bleibt.
- **Öffnen:** `https://<IDA>/k/<token>` → `POST /api/v1/kontext/<token>/open` → beim ersten Mal entsteht der Chat, danach führt der Link immer in denselben.
- **Übersicht:** IDA → Einstellungen → **Kontext-Links** (öffnen, Link kopieren, Ablauf ändern, löschen). Ida: `kontext_links_liste`, `kontext_link_aendern`, `kontext_link_loeschen`.

## Board-Chats (Smart Boards im Wiki)

- Der Chat liegt in IDA (`Chat.context_board = <Board-ID>`, Titel „Board: …“) und steht auch in IDAs Chat-Liste. Das Wiki reicht nur durch:
  `GET/POST /api/v1/boards/<id>/chat`, `GET …/chat/live`, `POST …/chat/stop` → IDA `POST /api/v1/kontext/board/<id>` (holt oder legt den Chat an), `/api/v1/chat`, `/api/v1/chats/<id>`.
- **Modell** wählst du oben im Chat; es gilt ab der nächsten Nachricht und bleibt am Chat.
- Wird ein Board gelöscht, bleibt der Chat in IDA (Ida weiß dann, dass das Board weg ist).
- Ida bedient Boards auch aus jedem anderen Chat: `board_liste`, `board_lesen`, `board_erstellen`, `board_aendern` (Titel, Auftrag, Modell, Inhalt ersetzen oder `ergaenzen`), `board_aktualisieren`, `board_loeschen`. Der Wiki-Dienst erlaubt `/api/v1/boards` dafür der Oberfläche und IDA-Agents, nicht externen MCP-Clients.

## Live-Gespräch

Im Kontext-Chat zeigt IDA oben den Knopf **Live sprechen** (`/live?k=<Chat-ID>`); im Board-Chat des Wikis öffnet das Symbol mit der Schallwelle dieselbe Seite in IDA. Die Live-Seite hängt `resume=k-<Chat-ID>` an die Verbindung, `voice_bridge.start` gibt Stella den Kontext-Block und das bisher Geschriebene mit. Die Mitschrift des Gesprächs landet am Ende **im selben Chat** statt in einem neuen.

Voraussetzung: `IDA_PUBLIC_URL` (Links) und für das Live-Gespräch die Stimme (`VOICE_*`).
