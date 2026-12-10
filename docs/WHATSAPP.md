# IDA WhatsApp – Status und „online“ in IDA Chats

Der Dienst `whatsapp` (Rust, [`whatsapp-rust`](https://github.com/oxidezap/whatsapp-rust), MIT) hängt sich wie WhatsApp Web als **verknüpftes Gerät** an dein WhatsApp. IDA Chats zeigt damit:

- **Status als Ring ums Profilbild**, in der Chatliste und oben im Chat. Der Ring ist ein durchgehender Kreis in WhatsApp-Grün, innen hohl, sodass das Profilbild sichtbar bleibt. Hast du alle Status gesehen, wird er grau. Antippen öffnet den Status im selben Betrachter wie Instagram-Storys (Bild, Video oder Text).
- **„online“ neben dem Namen**, in der Liste und im Chat-Kopf. Im Chat-Kopf steht sonst „zuletzt online heute um 14:32“, wenn die Person das zeigt.
- **„schreibt …“ / „nimmt Audio auf …“**, wie in WhatsApp: in der Chatliste grün statt der letzten Nachricht, im Chat-Kopf unter dem Namen und unten im offenen Chat als Blase mit springenden Punkten (beim Aufnehmen mit Mikrofon). Kommt ohne Verzögerung an, verschwindet, sobald die Nachricht da ist, und sonst nach spätestens 25 s von selbst, falls WhatsApp das „aufgehört“ verschluckt. Nur Einzelchats: Beeper nennt für WhatsApp-Gruppen keine Gruppen-JID, IDA Chats kann Gruppen deshalb nicht zuordnen. Merkt sich außerdem den Zeitpunkt (`typed.json` / `wa_typed`): Hat die Person danach getippt oder aufgenommen, gelten frühere eigene Nachrichten auch ohne Lesebestätigung als „Gesehen“ (inkl. „Warte auf Antwort“; in der Nachrichteninfo steht „über ‚schreibt …‘“).
- **Angekommen / gelesen** neben der Uhrzeit (Nachrichten nach links wischen), für jede eigene Nachricht: gestrichelter Kreis mit Haken = gesendet, aber noch nicht beim Handy der Person (wie ein grauer Haken), voller Kreis = angekommen (zwei graue Haken), ausgefüllt in Akzentfarbe = gelesen (blaue Haken). „Angekommen“ meldet nur WhatsApp, und nur in Einzelchats: Der Dienst merkt sich je Person den Zeitpunkt der neuesten Zustellbestätigung, alles davor Geschickte ist angekommen. Was vor dem Start der Zählung (`since`) geschickt wurde und bei anderen Netzwerken zeigt nur den vollen Kreis („gesendet“).

- **Einmal-Medien (View-Once):** Einmal-Fotos, -Videos und -Sprachnachrichten (auch in Gruppen und die, die du selbst am Handy schickst) lädt und entschlüsselt der Dienst sofort, solange sie ankommen, und behält sie dauerhaft in `/data/viewonce/` (Index `viewonce.json`, nie vom 24-Stunden-Aufräumen der Status betroffen). IDA Chats zeigt sie danach als ganz normale Bilder, Videos und Sprachnachrichten im Chat statt des Platzhalters. Die Zuordnung zur Beeper-Nachricht läuft über Absender (bei eigenen über den Chat), Art und Zeit (höchstens 15 s Abstand), weil Beeper die WhatsApp-ID nicht nennt. Ob WhatsApp einem verknüpften Gerät Schlüssel und Pfad wirklich mitgibt, steht im Log (`Einmal-Medium (…): Schlüssel da/FEHLT`).

Nachrichten, Benachrichtigungen und Senden laufen weiter über Beeper. Der Dienst liest nur mit.

## Einrichten

1. In `.env` ein Token setzen: `WHATSAPP_TOKEN=$(openssl rand -hex 32)`. `WHATSAPP_URL` ist in der Compose schon `http://whatsapp:8000`.
2. `docker compose up -d whatsapp chats`
3. IDA Chats → Einstellungen → Konten & Dienste → **WhatsApp** → „Mit WhatsApp verbinden“. Den QR-Code scannst du am Handy unter WhatsApp → Einstellungen → Verknüpfte Geräte → Gerät hinzufügen.

Das belegt einen der 4 Plätze für verknüpfte Geräte.

## Anmeldung bleibt erhalten

Die Sitzung (Schlüssel, Gerät) liegt in `/data/whatsapp.db` im Volume **`whatsapp-data`**. Updates (`docker compose pull`, Watchtower) und Neustarts lassen sie unangetastet. Der Dienst trennt beim Stoppen sauber (`stop_grace_period: 20s`), damit nichts halb gespeichert ist.

Neu scannen musst du nur, wenn:
- du in den Einstellungen auf „Abmelden“ tippst,
- du das Gerät am Handy unter „Verknüpfte Geräte“ entfernst,
- das Handy etwa 14 Tage nicht online war (WhatsApp meldet verknüpfte Geräte dann ab),
- das Volume gelöscht wird (`docker compose down -v`, das also nicht tun).

## Verhalten

- **Dauerhaft online:** Der Dienst meldet sich als „online“, denn nur dann schickt WhatsApp den Online-Status der anderen. Deine Kontakte sehen dich deshalb rund um die Uhr als online. Die WhatsApp-App am Handy meldet neue Nachrichten in der Zeit nicht, Beeper und IDA Chats schon.
- **Kein „Gesehen“:** Status gelten nur in IDA Chats als gesehen (Tabelle `wa_seen` in chats.db). WhatsApp und die Person erfahren nichts davon.
- **Online-Status** gibt es nur bei Leuten, deren Privatsphäre-Einstellung ihn dir zeigt. Beobachtet werden die WhatsApp-Einzelchats unter den neuesten 200 Chats.
- **Tippen** schickt WhatsApp auch bei Leuten, die „zuletzt online“ verstecken, solange der Dienst online ist. Mitgelesen wird nur, solange IDA Chats irgendwo offen ist.
- **Online-Zeiten:** Der Dienst schreibt jeden Wechsel online/offline mit (`presence/d<Tag>.jsonl`, 90 Tage). In der Kontaktinfo zeigt die Karte „Online-Zeiten“ einen Balken über 24 Stunden für Heute, Gestern, 7 Tage, 30 Tage oder einen eigenen Zeitraum (höchstens 92 Tage), bei einem Tag auch die einzelnen Zeiten. Schraffiert = nicht mitverfolgt (Dienst neu gestartet, getrennt oder vor Beginn der Aufzeichnung). Das geht nur für die beobachteten Chats und nur bei Leuten, die dir „online“ zeigen.
- Status-Bilder und -Videos lädt der Dienst einmal herunter (`/data/media`). Nach 24 Stunden löscht er sie wieder, zurückgezogene Status sofort.
- Risiko: Das ist kein offizieller Zugang. WhatsApp kann solche Geräte sperren. Bei einem Gerät, das nur mitliest, ist das Risiko eher gering.

## Technik

| | |
|---|---|
| Dienst | `whatsapp/` (Rust, axum), Image `ghcr.io/l8tenever/ida-whatsapp`, distroless, ohne Root |
| Netz | kein Port nach außen. Nur `chats` fragt, mit `Authorization: Bearer $WHATSAPP_TOKEN` (`WA_TOKEN` im Dienst) |
| API | `GET /status`, `GET /qr.svg`, `POST /login`, `POST /logout`, `PUT /watch {jids}`, `GET /presence` (mit `delivered: {since, items: {Kennung: Unix-Sekunden}}`), `GET /presence/history?ids=&from=&to=` (Online-Verlauf: Wechsel `{t, on}` und Marken `up`/`down`, dazu `first`), `GET /typing[?wait=<seq>]` (Long-Poll, antwortet bei Änderung sofort, sonst nach 25 s), `GET /statuses`, `GET /media/<datei>`, `GET /viewonce`, `GET /viewonce/<datei>`, `GET /health` |
| Chats | `chats/app/whatsapp.py`: gleicht alle 30 s ab und ordnet Beeper-Chats über `@whatsapp_lid-<LID>` bzw. die Telefonnummer zu. Endpunkte unter `/api/v1/whatsapp/*` und `/api/v1/chats/{id}/whatsapp` (mit `typing`), `/api/v1/chats/{id}/whatsapp/online?from=&to=` rechnet daraus `{online: [[von, bis]], untracked, total, first}`. „schreibt …“ holt `typing_loop()` per Long-Poll und schickt Änderungen als Live-Ereignis `{"type": "typing", "ttl": 25, "items": {Chat-ID: {state, at} \| null}}`. Zustellbestätigungen kommen als `wa_dlv: {at, since}` an die Chats der Liste und live als `{"type": "delivered", "items": {Chat-ID: {at, since}}}` |
| Speicher | Volume `whatsapp-data`: `whatsapp.db` (Sitzung), `status.json`, `delivered.json` (Zustellbestätigungen), `presence/` (Online-Verlauf), `media/` |
