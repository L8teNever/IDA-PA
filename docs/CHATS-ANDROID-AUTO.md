# IDA Chats auf Android Auto und Akku (Plan)

## Was Android Auto kann
Für Messenger zeigt Android Auto **keine eigene Oberfläche**, sondern Benachrichtigungen: vorlesen, per Sprache antworten, „Gelesen“.
Eine Chat-Liste im Auto wäre nur über die Car App Library (Kategorie MESSAGING) möglich; ob Googles Kategorie für Apps außerhalb des
Play Store offen ist, ist **ungeprüft** (Phase 2).

## Phase 1 (umgesetzt, ungetestet – Kotlin lässt sich hier nicht bauen)
- `Push.show` nutzt immer `MessagingStyle` (vorher nur mit Profilbild) und behält die letzten 4 Nachrichten des Chats: Auto liest mehr als die letzte Zeile.
- Aktion „Antworten“ (RemoteInput, `SEMANTIC_ACTION_REPLY`) gab es schon; neu: „Gelesen“ (`SEMANTIC_ACTION_MARK_AS_READ`, `MarkReadReceiver` in `Share.kt`, ruft `POST /api/v1/chats/{chat}/read`).
- `patch-android.py` trägt `MarkReadReceiver`, `res/xml/automotive_app_desc.xml` (`uses notification`) und den `meta-data`-Eintrag `com.google.android.gms.car.application` ein.

## Wichtig: Sideload
Die APK kommt nicht aus dem Play Store. Android Auto blendet solche Apps oft aus. Am Handy: Android-Auto-Einstellungen → mehrmals auf
„Version“ tippen → Entwicklereinstellungen → „Unbekannte Quellen“ einschalten. Erst dann zeigt das Auto die Meldungen.

## Akku
Es gibt keinen Dienst und keine offene Verbindung; Auto braucht nichts davon. Nur FCM weckt die App. Das Rust-Backend sendet Nachrichten mit
Priorität HIGH, `dismiss` mit NORMAL (`chats/server/src/push.rs`). Der Verlauf kommt aus der vorhandenen Meldung, ohne Netz.

## Phase 2 (offen)
Chat-Liste im Auto per `CarAppService` (nur wenn die Kategorie frei ist), Daten nur laden, solange der Bildschirm sichtbar ist.

## Sprachnachrichten, Fotos und Dateien im Auto
- Android Auto kann keine Audiodatei aus einer Meldung abspielen. Es liest nur Text vor.
- Die Meldung zeigt darum Wörter statt Symbolen („Sprachnachricht“, „Foto“, „Video“, „Audio“, „Datei“), damit die Sprachausgabe sie richtig liest (`Push.speakable`).
- Der Server wandelt neue Sprachnachrichten sofort beim Eintreffen um (`stt::on_arrival`, aufgerufen aus `live.rs`) – unabhängig von „Automatisch
  umwandeln“, von der App und vom Handy, auch in stummen Chats. Der Text liegt danach in chats.db.
- Das Handy bekommt danach leise eine zweite Meldung (`type=text`): dieselbe Unterhaltung, letzte Zeile ersetzt durch „Sprachnachricht: <Text>“. Android Auto
  liest sie vor. Das dauert bei Serverlast etwa 40 Sekunden. Nur Nachrichten der letzten Stunde, höchstens 10 Minuten lang.
