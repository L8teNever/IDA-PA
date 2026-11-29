# IDA Chats für Android (APK)

Die Chats-App als installierbare Android-App. Ordner `android/`, gebaut mit **Tauri 2 (Rust)**: eine schlanke Hülle, die
`https://chats.example.com` in der System-WebView von Android zeigt. Es gibt nur eine Oberfläche (`frontend/chats`) – jede Änderung
an der Website ist sofort auch in der App, ohne neue APK.

**Strom:** Die App hat keinen Hintergrunddienst, keinen Timer und keine offene Verbindung, solange sie zu ist. Der Live-Abgleich
läuft nur, solange sie sichtbar ist (so macht es die Website selbst).

## Stand

| Schritt | Stand |
| --- | --- |
| 1 Gerüst (Rust/Tauri, WebView auf die Chats-Seite) | fertig |
| 2 Anmeldung (Cloudflare Access in der WebView, Cookie bleibt) | über die WebView; am Gerät prüfen |
| 3 Benachrichtigungen über FCM | läuft (Probemeldung am 16.11.2026 angekommen) |
| 4 Antworten direkt aus der Meldung (Gelesen noch offen) | erledigt (Share.kt, `ReplyReceiver`) |
| 5 Teilen aus anderen Apps (Zähler am Symbol noch offen) | erledigt (Share.kt, `shareInfo`/`shareChunk`) |
| 7 Bauen, Signieren, Release über GitHub Actions | fertig |
| In-App-Hinweis auf eine neuere Version | offen |

## Herunterladen und installieren

`https://github.com/L8teNever/IDA-PA/releases/latest/download/ida-chats.apk` im Browser am Handy öffnen, Datei antippen und
„Aus dieser Quelle zulassen“ bestätigen. Ein Update wird einfach über die vorhandene App installiert (gleicher Signierschlüssel,
höhere Versionsnummer).

## Bauen

`.github/workflows/android.yml` läuft bei jedem Push auf `main`, der `android/` ändert (oder von Hand über „Run workflow“):

1. Android-SDK 34, Build-Tools, NDK und Rust mit den Android-Zielen (arm64, armv7) einrichten.
2. Version auf `1.0.<Laufnummer>` setzen – Android erlaubt ein Update nur mit höherer Nummer.
3. `tauri icon` (aus `frontend/chats/icons/icon-512.png`) und `tauri android init` erzeugen das Android-Projekt (`src-tauri/gen/android`,
   liegt nicht im Repo). `android/scripts/patch-android.py` trägt danach Rechte (Mikrofon, Kamera, Benachrichtigungen), Firebase
   Messaging, die Brücke zur Seite (`android/kotlin/Push.kt`), das Öffnen von Links (`android/kotlin/Links.kt`) und das
   App-Symbol (`android/icons/`) ein.
4. `tauri android build --apk`, dann `zipalign` und `apksigner`.
5. Die fertige `ida-chats.apk` wird als Release `android-v1.0.<Laufnummer>` abgelegt.

## Fotos im Plus-Menü

Das Plus-Menü der Chats-Seite zeigt in der App die letzten Fotos und Videos (`android/kotlin/Media.kt`, Methoden `media…` der Brücke `window.IDAChatsNative`):
`mediaState`/`mediaAsk` (Erlaubnis), `mediaList(limit)` (IDs, neueste zuerst), `mediaThumb`, `mediaInfo`, `mediaChunk` (Datei in Stücken zu höchstens 2 MB als Base64, so kommt auch ein Video durch).
Die Seite nennt nur eine ID, die Adresse baut `Media.kt` selbst aus `MediaStore` – beliebige Pfade lassen sich darüber nicht lesen. Jeder Aufruf prüft, dass die Seite auf `*.example.com` läuft
(auf dem UI-Thread, weil `WebView.getUrl` nur dort erlaubt ist), und gibt bei jedem Fehler eine leere Antwort statt abzustürzen.
Rechte: ab Android 13 `READ_MEDIA_IMAGES`/`READ_MEDIA_VIDEO` (ab 14 auch „nur ausgewählte Fotos“, `READ_MEDIA_VISUAL_USER_SELECTED`), davor `READ_EXTERNAL_STORAGE`; gefragt wird erst beim
ersten Öffnen des Menüs („Zugriff erlauben“). Das braucht eine neue APK; die ältere App zeigt weiter nur die Leiste.

Antworten aus der Meldung (`android/kotlin/Share.kt`, `ReplyReceiver`): Jede Chat-Meldung (nicht Ida/WebUntis) hat „Antworten“ mit Texteingabe (RemoteInput). Der Empfänger schickt `POST {origin}/api/v1/chats/{from}/send` mit den Cookies der WebView (Cloudflare Access); `from` ist der echte Beeper-Chat aus der Meldung. Danach verschwindet die Meldung („Gesendet an …“); bei Fehler (z. B. Anmeldung abgelaufen) kommt sie leise mit dem Fehler wieder.

Teilen an IDA Chats (`Share.kt`, Manifest: `SEND`/`SEND_MULTIPLE` für Text, Bilder, Videos, Audio, Dateien): Die Activity merkt sich Text und Adressen (`Share.take`), die Seite fragt beim Start bzw. auf das Ereignis `ida-share` nach (`shareInfo()`, einmal pro Teilen), lässt einen Chat wählen (`chatPick`) und lädt die Dateien stückweise (`shareChunk(i, off, len)`) in die Ablage; Text/Link kommt ins Eingabefeld. Höchstens 10 Dateien, je 95 MB.

Anrufen aus dem Chat-Kopf (`android/kotlin/Calls.kt`, Brücke `callPhone`, `callWhatsApp`, `contactsState`): Telefon ruft mit dem Recht `CALL_PHONE` direkt an, sonst öffnet sich die Telefon-App mit der Nummer (das Recht wird dabei erfragt). WhatsApp hat keinen öffentlichen Anruf-Link; `Calls.kt` sucht in den Kontakten die Zeile „Sprachanruf“ (`vnd.com.whatsapp.voip.call`), die WhatsApp zu jeder Nummer mit WhatsApp anlegt, und öffnet sie. Dafür braucht es `READ_CONTACTS`, und die Nummer muss in den Kontakten stehen; sonst öffnet die Seite den WhatsApp-Chat (`wa.me`). `CALL_PHONE` und `READ_CONTACTS` trägt `patch-android.py` ins Manifest ein, dazu `<queries>` für `com.whatsapp`/`com.whatsapp.w4b` (Android 11+). Bis 29.11.2026 fehlten beide Rechte: Android fragte nie nach, der WhatsApp-Anruf blieb ohne Reaktion. Kommt das Recht nicht binnen 12 s (abgelehnt, „nicht mehr fragen“, alte App), öffnet die Seite den WhatsApp-Chat.

## Name, Symbol und Links

- Die App heißt auf dem Handy nur **„Chats“** (`productName` in `android/src-tauri/tauri.conf.json`).
- **Symbol:** Android zeigt bei adaptiven Symbolen nur die Mitte des Vordergrunds (66 von 108 dp, oft rund zugeschnitten).
  `tauri icon` nimmt das ganze Bild als Vordergrund – dann war die Sprechblase angeschnitten. Deshalb liegen in `android/icons/`
  eigene Vordergründe (aus `frontend/chats/icons/maskable-512.png`, auf 85 % verkleinert) plus dunkelgrüner Hintergrund
  (`#153321`); das Skript ersetzt damit die von Tauri erzeugten.
- **Links** aus den Chats öffnen in der passenden App (Instagram, YouTube …) oder im Browser, nicht in der App selbst
  (`Links.kt`, eingehängt in `RustWebViewClient.shouldOverrideUrlLoading`). Vorher lud die WebView Instagram selbst, das auf
  `instagram://` weiterleitete → „ERR_UNKNOWN_URL_SCHEME“. In der App bleiben eigene Seiten (`*.example.com`), Weiterleitungen
  und alles ohne Antippen – so läuft die Anmeldung (Cloudflare, Google) weiter in der App. Andere Schemata (`instagram://`,
  `intent://`, `mailto:`, `tel:`) gehen immer an Android.

## Benachrichtigungen (FCM)

Android weckt eine geschlossene App nur über Googles Push-Dienst FCM, und der braucht ein Firebase-Projekt (kostenlos). Weil das Repo
öffentlich ist, steckt **nichts davon im Repo oder in der APK**: Beide Dateien aus Firebase liegen nur im Chats-Dienst (`chats.db`).

**Einrichten (einmal):**

1. https://console.firebase.google.com → Projekt erstellen (Google Analytics aus).
2. Android-App hinzufügen, Paketname genau `com.example.chats` → `google-services.json` herunterladen.
3. Projekteinstellungen → Dienstkonten → „Neuen privaten Schlüssel generieren“ → JSON-Datei herunterladen.
4. In IDA Chats (Website oder App): Einstellungen → „Android-App“ → beide Dateien hochladen.
5. In der Android-App: Einstellungen → „Benachrichtigungen“ einschalten und erlauben, dann „Probemeldung“.

**So läuft es:**

- Die App fragt nach der Anmeldung `GET /api/v1/fcm/client` (Projekt-ID, App-ID, Absender-Nummer, API-Schlüssel aus der
  `google-services.json`) und richtet Firebase damit zur Laufzeit ein (`Push.init`). Die Daten merkt sie sich, damit Meldungen auch
  nach einem Neustart des Handys ankommen, ohne dass die Seite offen ist.
- Google vergibt ein Geräte-Token; die Seite meldet es mit `POST /fcm/register` am Dienst an.
- Bei einer neuen Nachricht schickt der Dienst (`fcm_send` in `chats/app/push.py`) eine reine Daten-Meldung mit hoher Priorität über
  die FCM-HTTP-v1-API. Dafür meldet er sich mit dem Dienstkonto bei Google an (JWT, Token 50 min gemerkt). Die App baut daraus
  die Benachrichtigung (eine pro Chat, Tipp öffnet den Chat). Ist die App gerade offen, zeigt sie keine – dort erscheint der Hinweis
  der Seite. Stumme Chats und „Snaps nicht als neue Nachricht“ gelten wie bei Web Push, weil derselbe Weg im Dienst sie auslöst.
- Vorn in der Meldung steht das Profilbild des Chats statt des App-Symbols (`Push.avatar`): Die App holt es von `/api/v1/avatar/…`
  mit den Cookies der WebView (Cloudflare-Anmeldung), schneidet es rund und merkt es sich einen Tag. Die Meldung ist dafür eine
  Unterhaltung (MessagingStyle + Kurzbefehl pro Chat). Klappt das Laden nicht, bleibt das App-Symbol. Noch nicht am Handy geprüft.
- Meldung wieder weg: Öffnest du den Chat, nimmt die Seite seine Meldung sofort weg (`IDAChatsNative.dismiss(chat)`, im Browser über
  den Service Worker). Wird er anderswo gelesen (andere Geräte, Beeper), sieht das der Abgleich (`live.check`, Ungelesen fällt auf 0)
  bzw. `POST /chats/{id}/read` und schickt `{"type": "dismiss", "chat": …}` mit normaler Priorität (weckt das Handy nicht, kommt
  spätestens beim Aufwecken an; `push.dismiss`, höchstens einmal pro Minute und Chat). Zusammengeführte Chats erst, wenn keiner der
  Gruppe mehr ungelesen ist. Im Browser geht das nur beim Öffnen: Web Push muss jedes Mal eine sichtbare Meldung zeigen.
- Der Schlüssel des Dienstkontos verlässt den Server nie; `GET /fcm` zeigt nur, ob er da ist.
- API: `GET /fcm` (Stand), `PUT /fcm/client`, `PUT /fcm/account` (Datei als Body), `DELETE /fcm`, `GET /fcm/client`,
  `POST /fcm/register`, `POST /fcm/unregister`, `POST /fcm/test` (jeweils `{"token": …}`). Einstellung `ANDROID_PACKAGE` (Standard
  `com.example.chats`) wählt die passende App aus der `google-services.json`.
- Brücke Seite ⇄ App: `window.IDAChatsNative` (`pushState()`, `pushSetup(json)`, `pushOff()`, `pendingChat()`, `dismiss(chat)`, `setPrivacy(json)` für den Privat-Modus der Meldungen), Antworten als
  Ereignisse `ida-fcm` (`{token, error}`) und `ida-open` (`{chat}`). Die Brücke reagiert nur auf Seiten unter `example.com`.

## Signierschlüssel

Liegt als PKCS12 in den Repo-Secrets `ANDROID_KEYSTORE_B64` (Base64) und `ANDROID_KEYSTORE_PASSWORD`, Alias `ida`. Secrets lassen
sich nicht wieder auslesen; eine Sicherung liegt auf dem Server neben den Code-Projekten unter `.android-keys/` (nicht im Repo).
Geht der Schlüssel verloren, lassen sich neue Versionen nur nach Deinstallieren der alten App installieren.

## Einstellungen

- Adresse der Seite und Kennung (Paketname) stehen **nicht im Repo**: GitHub-Variablen `CHATS_URL` (z. B. `https://chats.example.com`)
  und `ANDROID_PACKAGE` (z. B. `com.example.chats`) unter Settings → Secrets and variables → Actions → Variables.
  `android/scripts/configure.py` setzt sie vor dem Bauen ein (Platzhalter `@CHATS_URL@`, `@PKG@`, `@OWN_DOMAIN@`). Lokal:
  `ANDROID_PACKAGE=… CHATS_URL=… python3 scripts/configure.py`. Der Paketname darf sich nicht ändern, sonst ist es eine neue App.
  Im Server-Stack gehört derselbe Paketname in `CHATS_ANDROID_PACKAGE`.
- Name der App: `android/src-tauri/tauri.conf.json`.
- Die WebView meldet sich als normales Chrome am Handy (`userAgent`), weil Google die Anmeldung in eingebetteten Browsern sonst ablehnt.
