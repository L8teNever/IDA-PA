# IDA Chats

Deine Beeper-Chats im IDA-Stil als eigene App (Dienst `chats`, Image `ida-chats`, PWA): Chats suchen (schwebende Leiste unten im Material-3-Expressive-Stil, 48 px hoch: links Filter Alle / Ungelesen / Archiv, Mitte Einstellungen (eigene Adresse `/einstellungen`: Benachrichtigungen an/aus mit Probemeldung, stumme und automatisch gelesene Chats) Neu laden und – wenn `VOICE_PUBLIC_URL` gesetzt ist – ein Mikrofon, das die Live-App mit `…/?start=1` öffnet und das Gespräch mit Stella direkt startet, rechts Suche mit eigener Adresse `/suche`; keine Kopfzeile mehr),
Unterhaltungen lesen, Nachrichten schreiben, auf Nachrichten antworten, Bilder sehen, Sprachnachrichten als Text anzeigen – und **live**.

```
Browser (chats.example.com, Cloudflare Access) ──> chats :8000 ──MCP──> Beeper Desktop (beeper.example.com/v0/mcp)
```

* **Fast kein eigener Speicher.** Chats und Nachrichten liegen in Beeper Desktop; der Dienst merkt sich nur gesehene Nachrichten (siehe „Löschen und gelöschte Nachrichten“) und die Texte umgewandelter Sprachnachrichten (siehe „Sprachnachrichten“). Der Dienst spricht dessen MCP-Adresse an (`BEEPER_MCP_URL`) mit dem Bearer-Token `BEEPER_MCP_TOKEN` an – dem Zugang, den IDA beim Beeper-Anbieter speichert.
  dieselbe wie beim Beeper-Anbieter in IDA).
* **Live, aber sparsam:** Nur solange die App irgendwo offen (und sichtbar) ist, fragt der Dienst alle `LIVE_POLL_S` Sekunden (Standard 5)
  die erste Seite der Chatliste ab und meldet geänderte per Server-Sent Events (`/api/v1/stream`).
* **Live-Kanal zu Beeper (seit 02.12.2026):** Hauptweg ist Beepers WebSocket `/v1/ws` (`live.listen()`): Nach `ready` meldet sich der Dienst mit
  `{"type":"subscriptions.set","chatIDs":["*"]}` an; jedes `chat.upserted`/`chat.deleted`/`message.upserted`/`message.deleted` weckt den Abgleich sofort
  (0,4 s sammeln, Chatliste ohne 5-s-Zwischenspeicher; findet er nichts Neues, 1,5 s später einmal nachsehen – Beepers Liste hinkt manchmal nach).
  Neue Nachrichten und Benachrichtigungen kommen so in unter einer Sekunde. Solange der Kanal steht, ist die Abfrage nur Sicherheitsnetz alle
  `LIVE_BACKUP_S` Sekunden (Standard 45); reißt er ab (PC schläft, Beeper/Proxy neu gestartet), gelten sofort wieder `LIVE_POLL_S`/`PUSH_POLL_S`, und er
  verbindet sich mit wachsender Pause (1 s … 30 s) neu. `LIVE_WS=false` schaltet den Kanal ab. Bei einer neuen Nachricht schickt Beeper nur
  `message.upserted` (meist zweimal), kein `chat.upserted`. Tippen und Online-Status gibt es über den Kanal nicht (auch nicht in Beepers Datenbank).
  **Proxy:** Der Weg läuft über den Proxy vor Beeper Desktop (`proxy.py`, siehe Sprachnachrichten/413). Der reichte bis 02.12.2026 nur HTTP durch –
  Cloudflare meldete 101, danach kam aiohttps `400 Invalid method`. Seitdem hat er die Route `ws_proxy` für `GET /v1/ws` (vor dem Catch-All, gleiche
  Token-Prüfung, ohne `beeper_lock`, `heartbeat=30` wegen Cloudflares Leerlauf-Trennung); Sicherung `proxy.py.bak-20261202`.
* **Beeper-Sammelchats:** Hat Beeper Chats selbst zusammengeführt (z. B. WhatsApp + Instagram einer Person), zeigt die App die Chats dahinter
  einzeln und führt sie einmalig als eigene Gruppe zusammen (Name aus Beeper; steckt einer schon in einer Gruppe, kommen die anderen dazu).
  Danach ist es eine normale Gruppe der App – auflösen, umbenennen, Chats herausnehmen; derselbe Sammelchat wird nie wieder übernommen
  (`kv.beeper_adopted`). Beeper selbst bleibt unverändert.
* **Liste sofort da:** Auch bei geschlossener App baut der Dienst die erste Seite der Liste alle `CACHE_POLL_S` Sekunden (Standard 15, 0 = aus) neu
  und hält sie im Speicher. Beim Öffnen bekommt die App diesen Stand sofort, ohne auf Beeper zu warten. Jede Änderung über die App (Senden, Lesen,
  Archivieren …) lässt die Liste beim nächsten Abruf frisch bauen; Suche, Filter und weitere Seiten kommen immer direkt von Beeper.
* **Medien:** Bilder, Sprachnachrichten und Videos holt der Dienst über `get_attachment_image` (liefert die Datei als Binärteil) und reicht
  sie unter `/api/v1/media` mit Range-Unterstützung (Spulen, iPhone) weiter; bis 60 MB je Datei, im Speicher zwischengehalten (120 MB).
  Nur Bild-, Audio- und Videotypen werden angezeigt, alles andere (HTML, SVG …) nur als Download.
* **Sprachnachrichten:** eigener Player (Wellenform, Tempo 1×/1,5×/2×, Spulen). Den Text liefert Beeper oft schon mit; sonst wandelt ihn je nach Einstellung Beeper,
  das **lokale Whisper-Modell** (Dienst `whisper`, large-v3-turbo, docs/WHISPER.md) oder **Cloudflare Workers AI** (Whisper large-v3-turbo, Deepgram Nova-3,
  Whisper alt – dieselben Modelle wie bei IDA Voice; ffmpeg macht daraus 16-kHz-WAV, IDA schickt es mit seinen Cloudflare-Zugangsdaten über
  `POST /api/v1/voice/stt/datei`) um (`/api/v1/transcript`). Einstellungen → **Sprachnachrichten als Text**: „Umwandeln mit“ (Beeper, Lokal oder ein Cloudflare-Modell; Pref `stt_cf`) und
  „Automatisch umwandeln“ (neue Sprachnachrichten von selbst, sonst erst beim Antippen des Text-Symbols; bei „Automatisch“ steht der Text gleich unter der Nachricht). **Jeder Text wird einmal
  umgewandelt und in `chats.db` gesichert** (Tabelle `transcripts`, Volume `chats-data`; `stt.py`, `store.sync_transcripts()`), bleibt also bei Updates erhalten und gilt auf allen Geräten.
  Texte, die Beeper schon mitliefert, werden beim Laden gleich mitgesichert. Dauert die Umwandlung über 50 s, antwortet `/transcript` mit `pending` und die Seite fragt weiter an (Cloudflare-Limit ~100 s). Verlässt man den Chat oder geht die App in den Hintergrund, rechnet der Dienst weiter (`&chat=` beim ersten Anstoß): die Seite fragt nicht mehr nach, die Nachrichten tragen solange `busy` („Wird umgewandelt …“), und am Ende kommt das Ereignis `stt`, das den offenen Chat neu lädt. Die Automatik läuft auf dem Server (auch bei geschlossener App) nur für neue, höchstens einen Tag alte Nachrichten anderer. **Neu umwandeln:** Text-Knopf an der Sprachnachricht lange drücken (am PC Rechtsklick) → `/transcript?redo=true` wandelt mit der aktuellen Einstellung noch einmal um, der neue Text ersetzt den alten (`voiceRedo()`, `save_transcript(force=True)`). **Mitlesen beim Abhören:** Ist der Text aufgeklappt, leuchtet beim Abspielen das gerade gesprochene Wort (Pille in Akzent- bzw. Netzwerkfarbe, etwas größer per `transform`; `vtextHtml()`, `hiWords()` per `requestAnimationFrame`, weil `timeupdate` zu selten kommt). Ein Wort antippen springt dorthin. Die Zeitpunkte kommen von Cloudflare: IDA gibt sie bei `/voice/stt/datei` als `words` (`[[Start s, Ende s, "Wort"], …]`, `speech.cf_words`, Whisper large-v3-turbo und Deepgram) mit, IDA Chats sichert sie mit dem Text (`transcripts.words`, Spalte kommt beim Start per `ALTER TABLE` dazu) und liefert sie bei `/transcript` und am Anhang (`files[].words`). Ohne Zeitpunkte (Beeper, lokales Whisper, ältere Umwandlungen) wird geschätzt: Die Seite dekodiert die Aufnahme einmal per Web Audio (`vadLoad()`, `speechSegs()`), misst die Lautstärke in 20-ms-Stücken und wertet leise Stellen ab 0,3 s als Pause (Schwelle 15 % zwischen dem 10- und 95-%-Wert). Die Buchstaben-Anteile der Wörter (`data-p`) verteilen sich nur auf die gesprochene Zeit (`vadTime()`), in Pausen bleibt die Markierung stehen. Klappt das Dekodieren nicht oder ist kein Unterschied zwischen leise und laut zu erkennen, bleibt es bei der gleichmäßigen Verteilung. Neu umwandeln holt bei Cloudflare die echten Zeitpunkte (seit 29.11.2026 gesichert).
* **Bedienung:** Fremde Nachrichten nach rechts, eigene nach links wischen (oder Pfeil am PC) antwortet darauf; langes Drücken am Handy bzw. Rechtsklick am PC öffnet das
  Menü (Antworten, Text kopieren, Datei öffnen); Tippen aufs Bild öffnet die Vollansicht.
* **Adressen für Bild und Video:** Ein geöffnetes Bild bekommt `/chat/<id>/foto/<Nachricht>` (bei mehreren Bildern in einer Nachricht `/<Nr>`),
  ein Video `/chat/<id>/video/<Nachricht>`, ein Profilbild `…/bild`. Beim Durchwischen ändert sich die Adresse mit. Zurück (auch die Taste am Handy)
  schließt das Vollbild; Neuladen oder ein Link öffnen es wieder, sofern die Nachricht im geladenen Verlauf liegt, sonst bleibt nur der Chat offen.
  Die Info-Seite (Tipp auf den Chat-Kopf) hat `/chat/<id>/info`; ein Bild von dort öffnet darüber, Zurück führt Schritt für Schritt zurück.
  Jedes Menü (Long-Press auf eine Nachricht, Chat-Menü in der Liste, Auswahl-Sheets) hängt `/menue` an die aktuelle Adresse; die Zurück-Taste schließt es, statt die Seite zu verlassen. Öffnet ein Menü-Punkt eine neue Ansicht, ersetzt sie den Menü-Eintrag.
  **Chat-Menü in der Liste** (`rowMenu(c, kat)`): oben Profilbild und Name, darunter Schnellknöpfe (Anpinnen, Stumm, Gelesen/Ungelesen, Archivieren), dann „Namen ändern“, die Kategorien „Startseite & Listen“ (Auf der Startseite, Listen, Privat-Modus) und „Zusammenführen“ (zusammenführen, Name/Profilbild/Standard, einen Chat herausnehmen, aufheben), unten Löschen. Jede Ebene hat eine eigene Adresse: `…/menue` → `…/menue/ordnen` → `…/menue/ordnen/lists` (Blatt aus dem Menü, `menuStep()`); die Zurück-Taste geht eine Ebene zurück (popstate zeichnet über `ROWM` die passende Ebene neu), ist das Menü ganz zu, springt `history.go(-mdepth)` über alle Ebenen auf einmal zurück. Unterseiten-Adressen gibt es nur über Übersicht/Chat, nicht über Info oder Einstellungen.
* **Videokreise (WhatsApp/Telegram-Videonachrichten):** Beeper liefert dafür kein eigenes Kennzeichen, nur ein quadratisches Video (WhatsApp 480×480).
  `is_round()` in `api.py` setzt dann `round: true` an der Datei (nur WhatsApp/Telegram, genau ein Anhang, Breite = Höhe, kein GIF). Die App zeigt
  es rund ohne Blase, Uhrzeit darunter, nie im Album-Stapel; der Video-Player spielt es ebenfalls im Kreis (`.vp.round`).
* **Anrufe:** Die Brücken liefern einen Anruf nur als englischen Hinweis („Incoming call. Use the WhatsApp app to answer.“, auch „Incoming video call …“, „Missed call“). Im Chat steht daraus eine eigene Karte mit rundem Telefon-Symbol („Sprachanruf“, „Videoanruf“, „Verpasster Anruf“), Antippen öffnet genau diesen Chat in WhatsApp (bzw. der App des Netzwerks, wie „In App öffnen“). In Chatliste, Zitat, gemerkten Nachrichten und Push-Meldung steht „📞 Sprachanruf“ statt des englischen Satzes (Erkennung: `CALL_RE` in app.js, `_CALL` in live.py).
* **Einmalansicht (WhatsApp):** Beeper liefert nur „You received a view once message. For added privacy, you can only open it on the WhatsApp app.“ bzw. „You sent a view once message from another device.“ (als Systemhinweis, ohne Anhang). Statt der grauen Zeile in der Mitte steht eine richtige Blase auf der Seite des Absenders mit derselben Karte wie beim Anruf (Symbol ①, „Einmalansicht“, darunter Uhrzeit und „Nur in WhatsApp zu öffnen“). Antippen öffnet den Chat in WhatsApp. In Chatliste, Zitat und Push-Meldung steht „① Einmalansicht“ (Erkennung: `ONCE_RE` in app.js, `_ONCE` in live.py).
* **Vollbild-Bild:** unten dieselbe Leiste wie im Video-Player (Reagieren, Antworten, Weiterleiten, Herunterladen). Neben Bildern und Videos im Verlauf
  gibt es keinen Download-Knopf mehr; heruntergeladen wird nur im Vollbild bzw. Video-Player.
* **Zoomen im Vollbild-Bild:** zwei Finger, Doppeltippen bzw. am PC Mausrad/Doppelklick zoomen nur das Bild (bis 5×), nie die Seite
  (`touch-action: pan-x pan-y` auf `.lightbox`, iOS zusätzlich `gesturestart`). Vergrößert (`.lightbox.zoomed`) verschiebt ein Finger bzw. die Maus
  das Bild, an den Rändern stoppt es; zum nächsten Bild wird erst nach dem Herauszoomen gewischt. Nach unten wischen schließt nur ohne Zoom.
* **Scrollen beim Öffnen:** Der Verlauf springt ans Ende und bleibt dort, solange Bilder, Video-Vorschauen oder Schrift nachladen
  (ResizeObserver auf die Nachrichten, `overflow-anchor: none`). Wer selbst hochscrollt, bleibt an seiner Stelle.
* **Profilbilder:** kommen aus der REST-API von Beeper Desktop (gleiche Adresse ohne `/v0/mcp`, gleicher Token; abweichend über
  `BEEPER_API_URL`): `GET /v1/chats/{id}` liefert `imgURL` von Chat und Teilnehmern (als `file:///…` oder Windows-Pfad), die Bilder holt
  `GET /v1/assets/serve?url=…`. Der Dienst gibt sie unter `/api/v1/avatar/{chat}` (Gruppenbild bzw. andere Person) und
  `/api/v1/avatar/{chat}?user={id}` (Gruppenmitglied) aus, zwischengespeichert; ohne Bild (404) bleibt der farbige Anfangsbuchstabe.
  In Gruppen steht das Bild an der letzten Nachricht einer Folge vom selben Absender. Der Name steht frei über der ersten Blase der Folge (nicht in der Blase), jede Person in eigener Farbe.
* **Lesebestätigung:** Beeper liefert pro Nachricht `seen` ({Nutzer: Zeitpunkt}); die App zeigt nur einmal unter der
  letzten eigenen Nachricht „Gesendet“ (Häkchen) bzw. „Gesehen“ (zwei Häkchen, in Gruppen „Gesehen von …“ mit Namen); an den Blasen selbst steht nur die Uhr beim Senden (bei reinem Text rechts neben der letzten Zeile, nicht darunter: `.tm` floatet hinter `.tx`). Gelesen gilt rückwirkend (`seenOf`): Hängt die Bestätigung an einer späteren eigenen Nachricht desselben Chats (z. B. einer gelöschten), gilt sie auch für die letzte sichtbare; ebenso „Gesehen“, wenn die Person darauf reagiert oder danach im selben Chat geschrieben hat. Wer wann gelesen hat, zeigt langes Drücken → „Info“ (nicht mehr im Verlauf). Der offene Chat wird alle 4 s neu geholt.
* **Senden von Dateien und Sprachnachrichten:** „+“ öffnet Fotos & Videos, Kamera, Datei (auch Einfügen und Ziehen am PC); vor dem Senden
  eine Vorschau mit Bildunterschrift, bis 10 Dateien, je höchstens 95 MB (Cloudflare-Grenze). Bei leerem Feld wird aus Senden ein Mikrofon:
  Antippen nimmt auf (Wellenform, Zeit, Pause, Verwerfen, höchstens 15 Minuten). `POST /api/v1/chats/{id}/upload` lädt die Datei per
  `POST /v1/assets/upload` zu Beeper und schickt sie mit `POST /v1/chats/{id}/messages` (`attachment.uploadID`, Typ `voice-note` für
  Sprachnachrichten). Aufnahmen wandelt ffmpeg im Image vorher in Ogg/Opus (mono, 48 kbit/s) – das Format, das WhatsApp & Co. als Sprachnachricht erwarten.
  Das geschieht über Dateien statt Pipes (ffmpeg kann so in der Aufnahme springen). Klappt die Umwandlung nicht, schreibt der Dienst den Grund ins Log
  (`Sprachnachricht: ffmpeg fehlgeschlagen …`) und sendet **nichts** – die App meldet „bitte nochmal aufnehmen“, statt dass beim Empfänger (WhatsApp)
  eine Sprachnachricht mit Häkchen ankommt, die sich nicht abspielen lässt. Nur eine Aufnahme, die schon Ogg ist, geht ohne Umwandlung raus.
  Der Typ der Sprachnachricht lautet immer `audio/ogg; codecs=opus` (wie bei Beepers eigenen): Mit nacktem `audio/ogg` kam sie bei WhatsApp mit Häkchen an,
  ließ sich dort aber nicht abspielen (17.11.2026 an einer Nachricht an einen WhatsApp-Kontakt gesehen).
  Scheitert ein Anhang, steht es im Log (`Anhang … nicht gesendet` bzw. `… hochgeladen, aber nicht verschickt`, mit Typ, Größe und HTTP-Code, ohne Text und Dateiname).
  **413 „Maximum request body size 1048576 exceeded“:** Das kommt nicht von Beeper, sondern vom Proxy vor Beeper Desktop auf dem Windows-Rechner
  (`C:\Users\Docker\beeper-mcp-proxy\proxy.py`, aiohttp, Port 23374, Scheduled Task `BeeperAuthProxy`). aiohttp nimmt ohne `client_max_size` nur 1 MB an –
  so scheiterten bis 29.11.2026 Handyfotos, Videos und Sprachnachrichten ab etwa 3 Minuten. Seitdem steht dort `web.Application(client_max_size=200 * 1024 * 1024)`.
* **Sofort anzeigen:** Senden, Reagieren, Bearbeiten und Löschen gelten in der Anzeige gleich (mit Animation), der Dienst arbeitet im Hintergrund. `OPT` in `app.js` hält das auch, wenn der Chat mittendrin neu lädt. Geht es schief: Reaktion und Löschen werden zurückgenommen (mit kurzem Hinweis), Nachrichten und Dateien bleiben mit „Nicht gesendet“ im Chat stehen – antippen oder lange drücken: „Erneut versuchen“, Texte zurück ins Eingabefeld holen oder verwerfen. Texte überstehen das Schließen der App, Dateien nicht.
* **„Warte auf Antwort“ – gelesen:** Für Chats auf dieser Liste prüft `flags.rs` die Lesebestätigung der letzten eigenen Nachricht (alle 45 s, nach einem Tag alle 3 min) und meldet sie einmal aufs Handy (`type: "read"`) bzw. als Hinweis in der offenen App (`waitread`); in der Liste stehen dann zwei Häkchen vor der Sanduhr. Auf der Liste bleibt der Chat, bis eine Antwort kommt. Stummgeschaltete Chats melden nichts; ohne Lesebestätigungen (Netzwerk oder Person) geht es nicht.
* **Reaktionen:** langes Drücken → Reaktionsleiste; `POST`/`DELETE /api/v1/chats/{id}/messages/{msg}/react` → Beeper `…/reactions`. Anzeige als kleine Pille, die unten über den Rand der Blase ragt (fremde links, eigene rechts).
* **Bearbeiten:** langes Drücken auf eine eigene Textnachricht → „Bearbeiten“; `PUT /api/v1/chats/{id}/messages/{msg}` → Beeper `PUT …/messages/{msg}`.
  Ob das Netzwerk bearbeiten kann, steht in den `capabilities` des Chats (fehlt `edit`, z. B. Snapchat → `chat_caps()`/`caps_edit()`, 1 h gemerkt). Dann gibt es den Knopf nicht
  (`/messages` liefert `can_edit`), der Dienst lehnt mit 400 ab, und Bearbeitungen von woanders (Beeper zeigt „Message Not Sent“, die REST-API nur den neuen Text) tragen
  `edit_failed`: rot „nicht bearbeitet“ plus Hinweis unter der Blase mit der alten Fassung, die die anderen weiter sehen. Eine „Bearbeitung“ binnen 3 s nach dem Senden ist das Echo
  der Brücke und zählt nicht als bearbeitet (`real_edit()`).
  Nur Text, keine Nachrichten mit Anhang; ob und wie lange es geht, entscheidet das Netzwerk (sonst kommt die Fehlermeldung von Beeper).
* **Weiterleiten:** langes Drücken → „Weiterleiten“ → Chat aussuchen; `POST /api/v1/chats/{ziel}/forward` mit Text und Anhängen (`src`).
  Die Beeper-API hat kein echtes Weiterleiten: Der Dienst holt die Anhänge bei Beeper und sendet alles im Zielchat neu –
  beim Empfänger steht deshalb kein „Weitergeleitet“.
* **Grenzen von Beeper-MCP** (nicht der App): Kein Werkzeug für Reaktionen, Dateien und Gelesen-Markieren –
  dafür nutzt die App die REST-API. „Als gelesen markieren“ geht über `/v1/chats/{id}/read` mit der ID der neuesten fremden Nachricht (echte Lesebestätigung, auch in Beeper gelesen; bei Snapchat reicht das nicht, dort gilt ein Snap erst als geöffnet, wenn der Chat in Beeper Desktop wirklich aufgeht: der Dienst öffnet ihn deshalb zuerst per `/v1/focus`, solange er noch ungelesen ist, lässt ihn 4 s offen, markiert erst danach als gelesen und springt dann auf den Park-Chat „Note to self“ bzw. `BEEPER_PARK_CHAT`, damit im offenen Chat nicht jede weitere Nachricht von selbst als geöffnet gilt), „Als ungelesen markieren“
  (Knopf oben im Chat, „Ab hier ungelesen“ im Menü einer Nachricht) über `/v1/chats/{id}/unread`. Öffnen und Lesen allein markiert nichts.
  **Sammelchats von Beeper** (mehrere Chats in Beeper zu einem verbunden, REST-Feld `merge.chatIDs`; nicht zu verwechseln mit dem Zusammenführen nur in IDA Chats): Auf dem Sammelchat selbst
  lehnt Beeper `/read` ab (500, ohne Ungelesenes 404). Der Dienst markiert deshalb die Chats dahinter als gelesen (nur die mit Ungelesenem; ein Chat, den Beeper nicht mehr kennt, wird
  übersprungen). Geht einer nicht, kommen die übrigen trotzdem dran und erst danach kommt der Fehler – so auch bei in IDA Chats zusammengeführten Chats. Der Knopf „Als gelesen markieren“ sitzt wie in Beeper als Pille unten über dem Eingabefeld, über der ersten ungelesenen Nachricht steht eine Trennlinie „N ungelesen“. Umfragen erscheinen als Karte mit Hinweis (siehe unten).
  **Netzwerk eines Sammelchats:** Er hat selbst keins (Konto `matrix`, in der Liste leer – die App hätte „Chat“ gezeigt). Der Dienst (`beeper_nets`, 1 h gemerkt) setzt bei Chats ohne Netzwerk die Konten der Chats dahinter als `konto1|konto2` ein (Liste, Pins, Chat-Info, Zusammenführungen). Die App nimmt das erste Konto fürs Abzeichen und nennt alle („Instagram + WhatsApp“); App-Regeln („Automatisch als gelesen“, „Auf der Startseite“ pro App) gelten für solche Chats nicht. Chats, die Beeper nicht mehr kennt, bleiben bei „Chat“.
* **Schnell laden:** Nachrichten kommen über die REST-API (`GET /v1/chats/{id}/messages`, ~100 ms), nur wenn die nicht geht über MCP.
  Ältere Seiten hält der Dienst 10 Minuten im Speicher; die Seite holt die nächste ältere Seite schon im Hintergrund („Ältere laden“ ist sofort da)
  und merkt sich pro Chat die letzten 150 Nachrichten (40 Chats, `localStorage`), so steht ein Chat beim Öffnen sofort da und wird dann aufgefrischt.
  Geladene Profilbilder werden beim Neuzeichnen nicht neu eingeblendet.
* **Gelöschte letzte Nachricht:** Beeper meldet nach dem Löschen eine Weile noch die gelöschte Nachricht als neueste. Ist die Vorschau eine hier gelöschte (`mark_gone()`) oder von Beeper als gelöscht markierte Nachricht, bekommt der Chat Zeit und Vorschau der Nachricht davor (`skip_deleted()`); die Seite rückt ihn sofort nach dem Löschen um (`listAfterDelete()`).
* **Adressen für die Zurück-Taste:** Plus-Menü offen → `…/chat/<id>/anhang` (`readAtt()`, Zurück schließt es); Listen-Filter → `/filter/<Filter>` (`readFilter()`, `setFilter(f, push)`, Zurück führt zum vorigen Filter; `urlFor(null)` behält den Filter). Bilder/Videos im Vollbild hatten schon `…/foto/…`, `…/video/…`, `…/bild`.
* **Einstellungen und Chat-Info mit Unterseiten:** Die Einstellungen zeigen eine Übersicht mit Kategorien (`SETT_PAGES`: Benachrichtigungen, Darstellung, Chats & Startseite, Nachrichten, Snapchat, Konten & Dienste – darin WebUntis, WhatsApp, Instagram (`igCard`: Status, „Anmelden“ von Hand mit Benutzername/Passwort oder Browser-Cookie (`igLogin`), VPN-Profil nach Hause, siehe docs/IGSTORIES.md) und Android-App –, Daten & Statistiken), jede mit kurzer Zusammenfassung; die Karten liegen in `redrawSett` als `C.<schlüssel>`. In der Chat-Info sitzt oben rechts ein Drei-Punkte-Knopf (`infoMore`, kleines Dropdown `.idrop`, Adresse `…/info/menue`) mit „Anpinnen“/„Lösen“ und „Einstellungen“; Letzteres ersetzt den Menü-Eintrag durch `…/info/einstellungen` – dort steht die Liste mit Benachrichtigungen & Lesen, Aussehen (Profilbild, Hintergrund, Privat-Modus), Startseite/Listen/Zusammenführen und – falls vorhanden – Instagram-Storys; leere Seiten fehlen. Adressen `…/einstellungen/<seite>` und `…/chat/<id>/info/<seite>` mit eigenem Verlaufseintrag (`sp`/`ip`, `ip` = Tiefe: Info → Einstellungen → Seite = 2): Zurück führt eine Ebene zurück (Seite → Einstellungen → Info), „Chat“/Schließen geht mit `history.go(-1-ip)` ganz zu; ein Link auf eine Seite legt Info und Einstellungen davor. Neue Seite → nach oben (`pageTop`).
* **Eigenes Profilbild:** In der Chat-Info (Karte „Profilbild“) für jede Person, Gruppe und jeden zusammengeführten Chat (nicht Ida/Untis/gesicherte). Das Bild wird im Browser mittig quadratisch zugeschnitten und auf 512 px verkleinert (GIFs bleiben), liegt in `chat_avatars` (chats.db) und geht bei `GET /avatar/{id}` vor Beeper. `GET /avatars` liefert Chat → Version, die Oberfläche hängt `?a=<Version>` an die Bild-Adresse. Beim zusammengeführten Chat gilt das eigene Bild vor dem gewählten Mitglied. Live-Ereignis `avatars`. Nur in IDA Chats, Beeper bleibt unberührt.
* **Filter „Snapchat“:** nur Snapchat-Chats, auch zusammengeführte mit einem Snapchat-Chat darin. Ganz oben stehen die mit neuen, noch nicht angesehenen Snaps (ungelesen oder `snaps`, nur die Snapchat-Mitglieder zählen), darunter der Rest nach Zeit. Nutzt die geladene Liste wie „Alle“; nicht geladene Snapchat-Chats kommen aus dem Verzeichnis (`DIR`) hinten dazu. Ausgeblendete Snapchat-Chats stehen hier trotzdem.
* **Filter „Status“:** alle Chats, deren Person gerade einen WhatsApp-Status hat (`GET /api/v1/whatsapp/chats`, docs/WHATSAPP.md) – auch ältere Chats, die nicht geladen sind. Ungesehene oben, dann nach neuestem Status. Läuft der Status ab (24 Std.), fällt der Chat von selbst raus (Abgleich jede Minute, solange der Filter offen ist).
* **Filter „Ungelesen“:** filtert sofort die schon geladene Liste (die Zahlen stehen darin) und mischt im Hintergrund die Antwort von `/chats?unread=true` ein (`loadChats({merge})`, `S.full`), statt die Liste zu leeren und auf Beeper zu warten. Die volle Liste bleibt, zurück zu „Alle“ geht ohne Neuladen.
* **KI-Knopf (✨ im Eingabefeld, immer da):** zwei Reiter. „Antworten“ (`aiReply()`): drei Vorschläge aus den letzten 30 Nachrichten (Sprachnachrichten als Text, Fotos als Hinweis; Text im Feld gilt als Entwurf), darunter ein kleiner Chat für Wünsche („kürzer“, „sag zu …“), jeder Wunsch holt neue Vorschläge – `POST /api/v1/korrektur/antwort` → IDA `korrektur/antwort` (günstiges Modell, JSON `vorschlaege`). „Umschreiben“ (nur mit Text): wie bisher Rechtschreibung/Verbessern/Förmlich.
* **Lange Texte im Eingabefeld (`fitTxt()`):** Ab 3 Zeilen wird das Feld breit (`.composer.long`): das Plus verschwindet, der KI-Knopf steht über Senden. Nach oben wächst es bis auf 55 % der Chat-Höhe, erst dann wird gescrollt. Zurück geht es, wenn der Text deutlich kürzer ist als beim Umschalten (kein Hin- und Herspringen) oder gesendet wurde.
* **Neue Nachrichten zusammenfassen:** Bei mehr als 3 neuen Nachrichten steht neben „Als gelesen markieren“ der Knopf „Zusammenfassen“ (`sumSheet()`): kurzer Überblick, offene Fragen an dich und das Wichtigste, jeweils mit Absender und Zeit; Antippen springt zur Nachricht. Die KI nennt nur Nummern, Absender und Zeit kommen aus den echten Nachrichten. Nicht geladene neue Nachrichten werden geholt (höchstens die neuesten 200), dazu gehen 8 ältere zum Verstehen mit. Sprachnachrichten zählen mit Text, wenn sie schon umgewandelt sind. Als gelesen gilt dadurch nichts. `POST /api/v1/korrektur/zusammenfassung` (nur Rust) → IDA `korrektur/zusammenfassung`, immer mit dem neuesten Haiku aus Anthropics Modell-Liste. Der Knopf erscheint nur, wenn `GET` auf derselben Adresse `zusammenfassung: true` meldet. Nicht bei Ida, Untis und gesicherten Chats.
* **Anrufen:** Einzelchats, deren Gegenüber eine Telefonnummer hat (aus `/about`, z. B. WhatsApp; Snapchat/Instagram haben keine), bekommen ganz rechts im Kopf einen Anruf-Knopf (`callBtn()`, `callSheet()`): „Per WhatsApp anrufen“ oder „Per Telefon anrufen“. In der Android-App direkt über `NATIVE.callWhatsApp`/`callPhone` (`android/kotlin/Calls.kt`), sonst `wa.me`-Chat bzw. `tel:`.
* **Menüs weich wechseln:** Jedes `.ctx` (Menü, Blatt, Nachfrage) blendet beim Schließen aus (`ctxLeave()`, auch `d.remove()` läuft darüber). Kommt direkt ein neues, bleibt der dunkle Hintergrund stehen (`.swap`/`.swapped`) und nur der Inhalt wechselt; nach 320 ms (`.shown`) laufen keine Einblend-Animationen mehr, Neuzeichnen flackert also nicht.
* **Langes Drücken öffnet Menüs (`#ctx`) unter dem Finger:** Damit das Loslassen nicht den Knopf antippt, der dort jetzt liegt (z. B. „Info“), schluckt ein globaler Klick-Filter den ersten Klick im Menü, wenn es bei liegendem Finger aufging (`liftBlock`, bis 400 ms nach dem Loslassen).
* **Anpinnen:** Langes Drücken (am PC Rechtsklick) auf einen Chat in der Liste → „Anpinnen“, höchstens 3. Das sind echte Beeper-Pins
  (`PATCH /v1/chats/{id}` mit `isPinned`), sie stehen also auch in Beeper oben. In der Liste erscheinen sie ganz oben als große runde Profilbilder nebeneinander (Name darunter, Zähler am Bild) und nicht mehr als Zeilen. Welche angepinnt sind, liest `GET /api/v1/pins` aus `GET /v1/chats` (60 s gemerkt).
* **Systemhinweise:** Hinweise des Netzwerks erkennt der Dienst als `sys` (`is_system()`): Typ `NOTICE` (Snapstreak gestartet/beendet, Verlauf gesendet …) oder eine Nachricht ganz ohne
  `type` und ohne `isDeleted` (Signal und Snapchat-Gruppen: „… left/joined the chat“, „… was invited …“, „Disappearing messages turned off“; die Kino-News des WhatsApp-Bots haben auch kein
  `type`, aber `isDeleted` – das sind echte Inhalte). `bubble()` zeichnet sie nicht als Blase, sondern als kleine
  graue Zeile in der Mitte mit Symbol (`isSys()`, `sysIcon()`, Klasse `.sysrow`) – ohne Absender, ohne Menü und ohne Wischen zum Antworten. Die Texte bleiben, wie Beeper sie liefert (englisch).
* **Sprachnachrichten verschieben:** Das Wellenbild antippen oder ziehen springt an die Stelle (`seekTo()`, Zeiger-Ereignisse auf `.wave`, wie in WhatsApp). Beim Ziehen zeigen Balken, ein Griff (`.knob`) und die Zeit
  die Stelle; losgelassen wird dorthin gesprungen, eine laufende Nachricht spielt von dort weiter, eine fremde wird geladen und gespielt. Senkrechtes Wischen scrollt weiter den Chat und bricht das Ziehen ab;
  Halten im Wellenbild öffnet kein Nachrichten-Menü.
* **Später senden:** Beeper kann das in seiner API nicht – der Dienst übernimmt es (`app/schedule.py`, Tabelle `scheduled` in `chats.db`, Takt alle 10 s auch bei geschlossener App). Eigene Zeit: Drehräder für Datum und Uhrzeit im selben Blatt (`wheel()`/`whenWheels()` in `app.js`) statt der Auswahl von Android.
  Senden-Knopf lange drücken (oder Rechtsklick) → Fenster `pickWhen()`: In 1 Stunde, Heute Abend (20:00), Morgen früh (08:00), am Wochenende Montag früh oder eigene Zeit; Schalter
  **„Nur, wenn ich nichts schreibe“** (merkt sich die Wahl auf dem Gerät). Gesendet wird über denselben Weg wie jede Nachricht (`api.send`), mit Antwort-Bezug und Erwähnungen; bei
  zusammengeführten Chats über das gerade gewählte Netzwerk. `POST /api/v1/chats/{id}/schedule`, `GET /api/v1/scheduled`, `PATCH`/`DELETE /api/v1/scheduled/{id}`, `POST …/{id}/send` (jetzt senden).
  **Nur wenn ich nichts schreibe:** Beim Fälligwerden prüft der Takt die neuesten Nachrichten des Chats (bei Zusammenführung aller Chats der Gruppe): Hat der Nutzer seit dem Planen selbst etwas
  geschickt (Reaktionen und Hinweise zählen nicht, ebenso nicht, was der Takt selbst aus Geplantem gesendet hat), wird nicht gesendet (Status `skipped`). Lässt sich das nicht prüfen, wird später
  erneut versucht. **Stati:** `pending` (steht aus), `sent` (jetzt eine normale Nachricht, verschwindet aus der Liste), `skipped`, `missed` (der Dienst war länger als 30 Minuten über die Zeit hinaus aus –
  nicht mehr senden), `failed` (3 Versuche im Abstand von 30 s). Nicht Gesendetes bleibt 3 Tage sichtbar, bis man es verwirft oder neu plant. Im Chat steht Geplantes als gestrichelte Blase ganz unten
  (Antippen: jetzt senden, Zeit ändern, „nur wenn ich nichts schreibe“ umschalten, zurück ins Eingabefeld, abbrechen), in der Liste ein Symbol, in den Einstellungen eine Übersicht. Der Dienst meldet
  Änderungen per SSE (`type: sched`). Nur Text (keine Anhänge), nicht für Ida und WebUntis.
* **Plus-Menü:** Das Plus unter dem Eingabefeld öffnet unter dem Feld eine Leiste (Galerie, Kamera, Dateien) und wird zum Kreuz (`attachMenu()`, `#attpanel`). In der Android-App steht darunter ein
  Raster der letzten 60 Fotos und Videos, die erste Kachel ist die Kamera. Das Raster wird bei jedem Öffnen und beim Zurückkehren in die App frisch geladen. Eine Kachel antippen (egal wo)
  legt das Foto in die Ablage (Kreis mit Nummer, nochmal = raus); lange drücken (am PC Rechtsklick) öffnet erst eine große Vorschau mit „Hinzufügen“ (`pickNative()`, `trayPeek()`, `attHeld`).
* **Ablage im Eingabefeld (wie Beeper):** Alles, was angehängt wird (Galerie-Raster, Chips Galerie/Kamera/Dateien, Einfügen, Ziehen), landet als Kacheln über dem Text (`#tray`, `TRAY`, `trayAdd()`).
  ✕ nimmt eine Kachel raus, antippen zeigt sie groß (blättern, Entfernen). Senden schickt alle (höchstens 10) nacheinander, der Text geht mit dem ersten mit (`sendTray()`). Beim Chatwechsel wird die Ablage geleert.
  Ein Browser darf die Galerie nicht lesen – ohne die Brücke (`NATIVE.mediaList`) gibt es nur die Leiste. Mehrere Dateien auf einmal: Chip „Galerie“. Details der Brücke: `docs/CHATS-ANDROID.md`.
* **Angepinnte Nachrichten:** Beeper hat dafür kein Feld, nur den Hinweis `NOTICE` „Pinned a message“ mit `linkedMessageID` auf die Nachricht. `GET /api/v1/chats/{id}/pins` sucht diese Hinweise
  (`/v1/messages/search`, Wort „pinned“, `dateAfter`) und holt die Nachrichten dazu; die Oberfläche zeigt unter dem Kopf eine Leiste (`pinBar()`), Antippen springt zur Nachricht (lädt bei Bedarf
  den Verlauf nach), bei mehreren der Reihe nach. **Grenze:** Aufheben und Ablaufen eines Pins meldet Beeper nicht (es gibt keinen „Unpinned“-Hinweis) – darum zählen nur Pins der letzten
  `PIN_DAYS` = 7 Tage (WhatsApp-Standard), neueste zuerst, höchstens 3.
* **Geteilte Instagram-Beiträge:** Beeper schickt einen geteilten Beitrag als **eine** Nachricht: das Bild des Beitrags als Datei und als Text `Benutzername Beschreibung` mit dem Link direkt dahinter
  (ohne Leerzeichen) und gleich noch einmal `(Link?is_sponsored=…)` – die Klammer unterscheidet ihn von einem getippten Link. `igShare()` erkennt das, `bubble()` zeichnet daraus **eine Karte** (`igHtml()`, Klasse `igcard`):
  das echte Bild in seinem Seitenverhältnis (Tipp öffnet es groß), darunter Instagram-Symbol, Benutzername (Tipp öffnet den Beitrag bei Instagram) und die Beschreibung (6 Zeilen, Tipp klappt auf), kein Rohtext mit
  zwei Links und nicht mehr das zugeschnittene Vorschaubild der Seite zusätzlich. Ohne Datei (reiner Text-Beitrag) gibt es die Karte mit dem Vorschaubild der Seite, mit mehreren Dateien bleibt es beim alten Bild. Reels als
  reiner Link bleiben die bisherige Linkkarte mit Abspielen (`soleLink()`). Zitate und die Antwortleiste zeigen „Name · Beschreibung“ (`quoteText()`).
* **Menü beim langen Drücken:** Reaktionsleiste, Nachricht und Aktionen stehen so nah an der echten Stelle wie möglich, aber ganz im Bild – oben unterhalb der Statusleiste, unten oberhalb der Gestenleiste
  (`inset()` misst `env(safe-area-inset-*)`; in der Android-App oben mindestens 28 px). Früher las `place()` eine nie gesetzte Variable `--sat`: der Abstand war 0, und bei einer Nachricht ganz oben lag die
  Reaktionsleiste unter der Statusleiste, wo man nicht tippen kann.
* **Snap-Bilder aus Beeper Desktops Datenbank (`snapdb.py`, `BEEPER_SSH`):** Snaps zum einmal Ansehen (`viewLimitedMedia`) gibt die Beeper-API ohne Anhang heraus, obwohl Beeper Desktop das Bild hat und anzeigt. In seiner `index.db` (Tabelle `mx_room_messages`, `message → attachments`; die Zeilen-ID ist die Nachrichten-ID der API) steht die `mxc://`-Adresse, und die lädt die API normal über `assets/serve`. Ist `BEEPER_SSH` gesetzt (`ssh://Benutzer:Passwort@Host:Port` des Windows-Rechners mit Beeper Desktop, beim Docker-Windows `dockurr/windows` Standard `Docker`/`admin`), ergänzt `fetch_messages` bei Snapchat-Bildern/-Videos ohne Anhang die Anhänge: per SSH (asyncssh) läuft dort `snapdb.ps1` (wird beim ersten Mal als `ida-snapdb.ps1` in den Home-Ordner geladen; nur lesend, nur Windows-Bordmittel `winsqlite3.dll`), ~1,5 s für alle offenen Snaps auf einmal. Gefundenes bleibt gemerkt, nicht Gefundenes wird 60 s lang nicht erneut gefragt. Danach sichert `keep_snaps` die Datei wie jede andere.
* **„Gesehen“ bei Snapchat (`snapdb.receipts`/`apply`):** Bei Snapchat liefert die Beeper-API in `seen` nur die eigene Lesebestätigung, ob die andere Person meinen Snap oder meine Nachricht geöffnet hat, fehlt. In `index.db` steht es aber (`mx_read_receipts`, pro Raum und Nutzer der Zeitpunkt in ms). Beim Anzeigen eines Snapchat-Chats (`add_receipts`, nur `/chats/{id}/messages` und zusammengeführte Chats, nicht Export/Verlauf-Sync) holt `snapdb.ps1 -room …` sie per SSH. Gemerkt werden sie 20 s, danach frisch im Hintergrund, beim ersten Mal wird höchstens 4 s gewartet. Alles, was ich bis zu ihrem Zeitpunkt geschickt habe, bekommt sie in `seen`, so zeigt die Seite unter meiner letzten Nachricht „Gesehen“. Brücken-Bots (`@snapchatbot`) zählen nicht.
* **Ladeanzeige für Bilder und Videos:** Solange ein Bild (oder das Vorschaubild eines Videos) lädt, läuft ein Lichtbogen in der Netzwerkfarbe um die Kachel, in der Mitte Symbol und „Bild/Video/Snap lädt …“ (`loadOv()`); dahinter baut sich das Bild unscharf über einem weichen Farbschein auf. Ist es geladen, wird es scharf und die Anzeige blendet aus (`loadedMedia()` über `load`/`loadeddata`/`error`). Einmal Geladenes merkt `LOADED`, damit beim Neuzeichnen nichts erneut aufblinkt. Bilder stehen dafür in `<span class="pl">`, Sticker nicht.
* **Info-Seite und Einstellungen ohne Flackern:** Beide werden mit `morphHtml()` neu gezeichnet: nur was sich geändert hat, ändert sich, die Scroll-Stelle bleibt. Elemente mit `data-key`/`data-src` (die Bilder unter „Medien“) findet `morphKids()` über den Schlüssel wieder und verschiebt sie nur – kommt eine Nachricht dazu, lädt kein Bild neu.
* **Info-Seite zweispaltig (Desktop/Tablet):** Ab ~820 px Breite der Info-Seite (Container-Abfrage auf `.info`) links Bild, Name, Knöpfe, Mitglieder und „Chat sichern“, rechts Medien, Statistiken und Gemerktes (die Einstellungen des Chats liegen hinter den drei Punkten oben rechts). Am Handy eine Spalte in der gewohnten Reihenfolge: die Hüllen `.icols/.icol/.iitem` sind dort `display: contents`, `--o` an jeder `.iitem` legt die Reihenfolge fest.
* **Suche im Chat breit:** Ab ~820 px Breite nutzt die Suche die ganze Fläche: Filter-Chips in einer Zeile (Gruppen durch einen Strich getrennt), Treffer in Spalten (mind. 380 px), Datumsköpfe über die volle Breite, Medien als breites Raster.
* **Gruppeninfo → Mitglied antippen:** öffnet den Einzelchat mit dieser Person (`openDm()`, `GET /chats/{gruppe}/dm?user=<Teilnehmer-ID>`). Beeper kann nicht nach Teilnehmern suchen; der Dienst baut aus allen Seiten der Chatliste (~1 s für 500 Chats) ein Verzeichnis Konto + Person → Einzelchat (`dm_index()`, 5 Minuten gemerkt, bei Fehltreffer nach 30 s neu). Gleiches Konto wie die Gruppe geht vor. Steckt der Einzelchat in einem zusammengeführten Chat, öffnet der mit dem Filter auf genau diesen Teil (`NEXT_ONLY`), damit Schreiben über dieselbe App geht. Gibt es keinen Einzelchat: Hinweis „Noch kein Einzelchat mit …“. Das Profilbild antippen zeigt weiter das Bild groß.
* **Snaps als gesehen markieren** (Einstellungen → Snapchat, `snap_seen`, für alle Geräte): Seit die Bilder aus Beepers Datenbank kommen (`snapdb.py`), sieht man einen Snap, ohne dass er in Snapchat als geöffnet gilt. „Beim Öffnen des Chats“ (Standard): Liegt im offenen Chat ein ungeöffneter Snap (`m.unseen` = in Beeper ungelesen), öffnet `autoSnaps()` ihn wie bisher über Beeper Desktop. „Nur per Knopf“: Unter dem Snap steht „Als gesehen markieren“; erst der schickt `POST /chats/{id}/read` mit `{"snaps": true}`. Bis dahin lässt der Dienst einen Chat mit ungeöffnetem Snap in Beeper ungelesen (`read_chat`, `unread_snap()`), auch wenn er sonst automatisch gelesen würde – sonst ginge das spätere Öffnen nicht mehr.
* **Instagram-Storys als Karte:** Erwähnungen, Antworten und Reaktionen auf Storys kommen von Beeper als Bild/Video plus „https://instagram.com/stories/<name>/<id>?… Mentioned you in their story“. `igStory()` erkennt das, `storyHtml()` zeigt eine Karte wie bei geteilten Beiträgen: Story-Bild hochkant (antippen = groß), darunter „Hat dich in der Story erwähnt“ bzw. „Du hast … in deiner Story erwähnt“, „@name · Story“ als Link zu Instagram, ein Antworttext darunter. Zitate zeigen „📷 Instagram-Story“.
* **Geteilte Instagram-Profile als Karte:** „Shared Kati's profile: @name (https://instagram.com/name)“ plus Link-Vorschau wird zur Profil-Karte (`igProfile()`, `profileHtml()`): rundes Profilbild aus der Vorschau, Name, @Name, „84 Follower · 117 gefolgt · 14 Beiträge“ (aus der Vorschau-Beschreibung) und „Profil ansehen“. Zitate zeigen „👤 Name (@name)“.
* **Antworten wie in Beeper:** Über einer Antwort steht das Zitat als Pille auf der Seite der zitierten Nachricht, der Bogen auf der Seite der Antwort (`replyHead()`). Mehrere Antworten hintereinander vom selben Absender auf dieselbe Nachricht zeigen das Zitat nur einmal (`rmode = "cont"`). Steht die zitierte Nachricht direkt darüber, gibt es kein Zitat, nur einen kurzen Bogen unter ihr (`rmode = "adj"`, `.rqrow.adj`). Der Antwort-Pfeil (nur mit Maus) liegt absolut neben der Blase, damit Blasen, Zitate und Bögen bündig am Rand stehen.
* **Senden mit Zurückholen:** Jede Nachricht wartet 3 s (`HOLD`, Ida-Chat sofort). Solange ist die Textblase nur ein Umriss in der Netzwerkfarbe und füllt sich von rechts nach links mit ihrer Farbe (`.b.me.hold`, `holdB()`); links daneben sitzt ein runder ✕-Knopf mit ablaufendem Ring (`undoBtn()`). ✕ oder die Blase antippen holt die Nachricht zurück, der Text steht wieder im Eingabefeld. Bilder, Videos und Sticker sind solange grau und gedimmt, die Farbe läuft ebenfalls von rechts nach links hinein (`.b.me.holdm`, Overlay mit `backdrop-filter`); bei Bild + Text laufen beide Blasen. Andere Dateien füllen sich wie Text. Die Animation läuft über einen negativen `animation-delay` weiter, wenn die Liste neu gezeichnet wird.
* **Code auf der Startseite:** Dieselbe Regel-Erkennung wie der Code-Banner im Chat (`codeIn()`, `CODE_MS` = 3 Minuten) läuft auch über die letzte Nachricht jeder Chatzeile. Kam ein Code rein, steht unter den angepinnten Chats eine Karte (`codeCard()`): Profilbild des Absenders (antippen öffnet den Chat), „Code · Name“, der Code groß, rechts der Kopier-Knopf mit ablaufendem Ring. Antippen kopiert, ✕ blendet ihn aus. Der Server macht dasselbe auch bei geschlossener App (`mailcodes.from_chats()` in `live.check()`, alle ~15 s über die Chatliste): Codes aus Chats (SMS, WhatsApp, …) bleiben 3 Minuten gemerkt, kommen live als Ereignis `code` und beim Öffnen/Zurückholen über `GET /api/v1/codes` (`loadCodes()`), so ist die Karte gleich da. Erkannte Codes werden gemerkt (`LCODES`), damit die Karte die vollen 3 Minuten bleibt, auch wenn danach noch eine Nachricht kommt. Es steht immer nur der neueste Code da; bei mehreren schaltet „1/2“ weiter. Nur im Filter „Alle“ ohne Suche; eigene Nachrichten, Ida/Untis/gesicherte und ausgeblendete Chats zählen nicht.
* **Codes aus Mails:** Einstellungen → Bestätigungscodes → „Codes aus Mails“ (`mail_codes`, gilt auf allen Geräten; braucht `MAIL_URL`, im Stack `http://mail:8000`). Eingeschaltet fragt `mailcodes.loop()` immer alle 15 s, egal ob die App offen ist, den Dienst „mail“ nach Posteingangs-Mails der letzten 3 Minuten (`after:`) und sucht mit derselben Regel wie im Chat (`smartcopy.CODE_AFTER/CODE_BEFORE`) zuerst in Betreff + Vorschau; steht dort nur das Stichwort, wird die Mail einmal ganz gelesen (Text, sonst HTML ohne Tags). Eigene Mails zählen nicht. Funde gehen als Live-Ereignis `mailcode` raus und stehen 3 Minuten lang über `GET /api/v1/codes` bereit – öffnest du die App erst danach, ist der Code sofort da; die Startseite zeigt sie in derselben Code-Karte mit Mail-Symbol und „Mail · Absender“. Nichts wird gespeichert, keine KI.
* **Smart Copy:** Im Nachrichten-Menü „Text kopieren“ **gedrückt halten** (450 ms, am PC Rechtsklick; ein kleiner Funken am Knopf zeigt es an) → Blatt „Smart Copy“ (`smartCopy()`): oben die ganze Nachricht,
  darunter jeder kopierbare Teil als eigene Zeile mit Symbol und Name – Bestätigungscode, E-Mail-Adresse, Telefonnummer, Adresse, Link, IBAN, Datum, Uhrzeit, Betrag, Nummer (Bestell-, Rechnungs-, Sendungsnummer, Kennungen, Nummern in Blöcken), Sonstiges (Benutzernamen, WLAN …). Bewusst großzügig: alles Sinnvolle, nur kleine Zahlen im Fließtext („3 Katzen“) nicht. Ein Tipp kopiert genau diesen Wert und schließt das Blatt.
  Ablauf: Die einfache Erkennung des Dienstes (`smartcopy.local_items()`, Regeln für Codes mit Stichwort, E-Mail, Telefon, deutsche Straße + PLZ/Ort, Links, IBAN mit Prüfsumme, Datum, Uhrzeit, Betrag, Nummern ab 4 Ziffern oder Buchstaben+Ziffern) zeigt ihre Treffer sofort
  (`POST /api/v1/smartcopy` mit `fast`), während **Claude Haiku** (`cheap_model`, „Claude Haiku 5.5“) die Nachricht liest: der Dienst fragt IDA (`IDA_URL`, `POST /api/v1/smartcopy/haiku`, `backend/app/api/smartcopy.py`,
  bei Limit der nächste Claude-Account) nach einem JSON-Array `{type, label, value}`. **Haikus Werte zählen nur, wenn sie wörtlich in der Nachricht stehen** (`present()`: Codes, Telefon-/sonstige Nummern und IBANs als ganze Zahl,
  nur Leerzeichen/Bindestriche dürfen anders stehen) – Erfundenes fliegt raus. Das Ergebnis ist die Vereinigung beider (Haikus Namen zuerst, gleiche Werte nur einmal, höchstens 20), eine Stunde gemerkt;
  ein Fehler wird nicht gemerkt. Ist Haiku nicht erreichbar oder am Limit, bleibt die einfache Erkennung („Einfache Erkennung – Haiku war gerade nicht erreichbar“). Die Nachricht geht dafür an Claude.
* **Umfragen:** Beeper liefert von einer Umfrage nur die Frage als Text, ohne Typ, ohne Optionen und ohne Stimmen (REST-`Message` hat keine Umfragefelder, der Chat nur die Fähigkeit `poll`;
  die Matrix-Ereignisse sind verschlüsselt und lassen sich Beepers Nachrichten-IDs nicht zuordnen). Erkannt wird sie trotzdem: Sie kommt ohne `type`, aber mit `isHidden` (`is_poll` in `api.py`).
  Antworten und Stimmen holt `snapdb.polls()` wie die Snapchat-Daten aus Beepers `index.db` (`message.extra.poll`, Stimmen über `answers[].id` zugeordnet, 20 s frisch).
  Dann zeigt die Karte Frage, Antworten mit Balken, Stimmenzahl, Namen und die eigene Wahl mit Haken. Ohne Datenbank bleibt die alte Karte mit Hinweis.
  **Abstimmen geht nur in WhatsApp/Signal** (Knopf „In … öffnen“): Beepers API kann es nicht, und über den eigenen WhatsApp-Dienst soll bewusst nichts gesendet werden.
* **Nicht anzeigbare Nachrichten** (leer angekommen: Standort, Kontakt, neue Nachrichtenarten) zeigen einen Hinweis und denselben Knopf.
* **In App öffnen** (`appUrl`/`openApp` in `app.js`, auch in der Kontaktinfo, bei zusammengeführten Chats je App ein Knopf): bei Einzelchats direkt der Chat bzw. das Profil (WhatsApp/Signal über die Nummer, Instagram/Telegram/Snapchat/Messenger/X über den Benutzernamen), sonst nur die App. Am Handy als `intent://` mit Paketname; passt der Link nicht, startet `android/kotlin/Links.kt` die App einfach so. Am PC die Web-Version.
* **Zusammenführen:** Langes Drücken auf einen Chat → „Zusammenführen“ → „Mit anderem Chat zusammenführen“. Das passiert nur in IDA Chats (Tabelle `merges` in
  `chats.db`), Beeper bleibt unberührt. Die Gruppe heißt nach dem ersten Chat, ihre ID ist dessen ID. `GET /api/v1/chats/{gruppe}/messages` liefert
  alle Chats als einen Verlauf; jede Nachricht hat `chat` und `mid` (echte ID), `id` ist `chat~mid`, der Cursor merkt sich pro Chat den Stand.
  Gesendet wird über den Chip im Eingabefeld (Standard: Chat der letzten eingehenden Nachricht), Antworten gehen in den Chat der zitierten Nachricht – der Chip springt dabei auf dessen Netzwerk.
  Eingabefeld und Senden-Knopf tragen die Farbe des Netzwerks, über das gerade gesendet wird.
  **Filter:** In einem zusammengeführten Chat sitzt oben rechts ein Filter-Knopf (`filterBtn()`, `filterMenu()`): „Alle Apps“ oder nur eine App (z. B. nur WhatsApp). `drawMsgs()` zeichnet dann
  nur die Nachrichten dieses Chats (`m.chat`), `S.msgs` bleibt vollständig, ebenso Zwischenspeicher und Nachladen; geschrieben wird mit Filter über dieselbe App (`target()`).
  Wählt man unten im Eingabefeld ein anderes Sendeziel, solange gefiltert wird, wechselt der Filter auf dieses Netzwerk mit.
  **Nachladen und Abgleich rechnen je Chat:** Die neueste Seite eines zusammengeführten Chats besteht aus der neuesten Seite *jedes* Chats der Gruppe, und die reichen verschieden weit zurück. Darum gelten der
  Zeitraum, in dem Fehlendes als gelöscht zählt (`staleTest()` in `loadMsgs()`), und die Frage, ob der Verlauf schon tiefer geladen ist als die neueste Seite (`deeper()`), pro Chat (`m.chat`) – sonst warf der Abgleich alle 5 s
  den nachgeladenen Verlauf des regen Chats heraus und schob beim Hochwischen nach unten. Beim Nachladen älterer Seiten wird nie etwas entfernt.
  **Speicher nach Zusammenführen/Aufheben:** Die Gruppe trägt die ID ihres ersten Chats, im Gerät liegt unter dieser ID aber noch der Verlauf des einzelnen Chats (IDs `id` statt `chat~id`). `fitMsgs()` wirft beim Öffnen, Vorladen und Abgleich alles heraus, was nicht zur Form passt (`grpMode()`: was der Dienst schickt, sonst `MERGES`), samt dessen „Ältere laden“-Stand – sonst stand jede Nachricht doppelt da.
  Der Knopf ist hervorgehoben, solange gefiltert wird. Einstellungen → „Filter im Chat“ → „Filter merken“ (nur auf diesem Gerät, `localStorage` `chats-filter-keep`/`chats-filter`):
  aus (Standard) = beim Verlassen des Chats springt der Filter auf „Alle Apps“ zurück, an = er bleibt pro Chat, bis man ihn ändert.
  Aufheben bzw. einen Chat herausnehmen fragt vorher nach (eigenes Blatt `sure()`, kein `confirm()` – das zeigt die WebView der APK nicht sicher).
  **Einen Chat herausnehmen**, ohne alles aufzulösen: in der Info unter Einstellungen → „Zusammengeführte Chats“ neben jedem Chat (dort auch „Name, Profilbild, Standard“ und „Zusammenführung aufheben“) (Symbol `link_off`) oder im Menü oben „Einen Chat herausnehmen“. Die anderen bleiben samt Name zusammen; war der Chat Profilbild oder Standard zum Senden, geht das zurück auf automatisch. Ist es der erste Chat (= ID der Gruppe), heißt die Gruppe danach nach dem nächsten (`store.split()` zieht `merges` und `merge_meta` um, die Antwort nennt die neue `id`) – sonst hätten Gruppe und wieder einzelner Chat dieselbe ID. Bleibt nur ein Chat übrig, wird aufgelöst (`id: null`). Am Gerät gespeicherte Einstellungen der Gruppe (Hintergrund usw.) hängen an der alten ID und bleiben dann beim herausgenommenen Chat.
  In der Liste trägt das Profilbild unten rechts das Logo der App (`NET_SVG`, eigene vereinfachte Zeichnungen), Zusammengeführte ein eigenes Zeichen.
* **Vorschläge zum Zusammenführen** (Einstellungen): `GET /api/v1/merges/suggestions` sucht in den neuesten 200 Chats dieselbe Person in
  verschiedenen Apps (`org.suggest`: gleicher Name nach `norm_name`, sehr ähnlicher Name oder gleicher Vorname bei Einzelchats; gleiche Art;
  pro Netzwerk höchstens einer; `norm_name` entfernt dabei auch unsichtbare Formatierungszeichen wie `\u00ad`, Zero-Width- und Bidi-Steuerzeichen). Antippen: abwählen, weitere dazunehmen, Namen geben, speichern (`POST /merges` + `PATCH`).
  „Nicht vorschlagen“ → `POST /merges/suggestions/dismiss` merkt alle Paare (Tabelle `merge_nope`); Abgewählte werden beim Speichern ebenso gemerkt.
* **Tote Chats in Zusammenführungen** (Einstellungen → „Tote Chats prüfen“, `loadDead()`, `deadSheet()`): `GET /api/v1/merges/dead` prüft alle
  Mitglieder zusammengeführter Gruppen gegen Beeper (`GET /v1/chats/{id}`, 404 = tot) und sucht aus den lebenden Chats desselben Kontos
  passende Ersatzkandidaten (`candidates`, bester ab `0.62` vorgewählt bzw. Hinweis falls die App schon lebendig in der Gruppe steckt).
  `POST /api/v1/merges/replace` ersetzt oder entfernt ausgewählte Einträge gesammelt in einer Transaktion (`store.replace_dead()`) und zieht
  dabei Gruppen-ID, `merge_meta`, `chat_vis`, `autoread`, `mutes`, `label_chats` sowie `ui_settings` sauber mit um.
* **Link-Vorschauen:** Doppelte Links von Beeper (kurz/lang, mit/ohne www, gleicher Titel+Bild) werden zu einer Vorschau zusammengefasst;
  besteht der Text nur aus dem Link, steht nur die Vorschau da. Liefert Beeper keine Vorschau (z. B. Snapchat), holt der Dienst sie selbst:
  `GET /api/v1/link?url=` liest og:-Titel/-Text/-Bild der Seite, `GET /api/v1/link/img?u=` reicht das Bild durch. Nur öffentliche Adressen
  (jede Weiterleitung wird geprüft, keine privaten IPs), Größenlimit, 6 h im Speicher; die Seite fragt nur die letzten 40 Nachrichten ab.
  `POST /api/v1/merges`, `DELETE /api/v1/merges/{gruppe}[?chat=…]` (ganze Gruppe bzw. einen Chat herausnehmen; Antwort `{id}` = Gruppe danach oder `null`).
* **Farben:** Eigene Nachrichten in der Farbe des Netzwerks; eingehende bleiben dunkel mit einem Hauch Netzwerkfarbe (7 %), Akzente (Name, Zitat, Links, Sprachnachricht,
  Antwortleiste) bekommen die Netzwerkfarbe. Der Netzwerkname steht nicht mehr in der Blase, die Farbe zeigt es. Mehrere Konten pro Netzwerk (z. B. ein zweites, lokal verbundenes Signal) erkennt die App am Kontonamen.
* **Tippfehler-Vorschlag:** 1 s nach dem letzten Tippen fragt die App den Dienst `korrektur` (docs/KORREKTUR.md). Hat er etwas korrigiert, steht der
  Vorschlag über dem Eingabefeld, geänderte Wörter markiert, mit eigenem Senden-Knopf. Der normale Knopf schickt dein Original, Antippen des
  Vorschlags übernimmt ihn ins Feld. `POST /api/v1/korrektur` `{text}` → `{changed, text, parts}`; `KORREKTUR_URL` leer = aus.

## Einrichten

1. `.env`: `BEEPER_MCP_URL=https://beeper.example.com/v0/mcp`, `BEEPER_MCP_TOKEN=…`, `CHATS_PORT=10.7.0.1:8454`, optional `CHATS_PUBLIC_URL`. `docker compose up -d chats korrektur whisper`.
2. Cloudflare: Access-App für `chats.example.com` (wie IDA), dann Tunnel-Route → `http://10.7.0.1:8454` (über das Dashboard).

## API (für die Oberfläche)

`GET /api/v1/chats?q=&unread=&inbox=&cursor=` · `GET /api/v1/chats/{id}/messages?cursor=&direction=` ·
`POST /api/v1/chats/{id}/send` `{text, reply_to}` · `GET /api/v1/image?src=` · `GET /api/v1/transcript?src=&mime=[&redo=true]` · `GET /api/v1/stt/local` · `GET /api/v1/stream` (SSE; auch `{type: "stt"}`, wenn die Automatik einen Text fertig hat)

## Löschen und gelöschte Nachrichten

- **Löschen:** Lange auf eine Nachricht drücken → ein Knopf „Löschen“, der ein Blatt mit eigener Adresse öffnet (`delSheet()`, `…/chat/<id>/loeschen/<Nachricht>`, Zurück schließt es). Eigene: „Für alle löschen“ (auch im Netzwerk, z. B. WhatsApp, wenn es das kann) oder
  „Nur für mich löschen“. Fremde: „Für mich löschen“. Läuft über `DELETE /v1/chats/{id}/messages/{id}?forEveryone=…` der Beeper-REST-API.
  Für mich Gelöschtes blendet der Dienst zusätzlich selbst aus.
- **Gelöschtes bleibt lesbar:** Der Dienst merkt sich jede Nachricht, die er einmal gesehen hat (`chats.db` im Volume `chats-data`,
  `DATA_DIR=/data`). Meldet Beeper eine Nachricht später als gelöscht, steht in der (grauen) Blase nur der
  frühere Inhalt, ausgegraut, mit einem kleinen ⦸-Symbol dahinter (`delmk`, Tooltip „… gelöscht“); ohne gesicherten Inhalt „Diese Nachricht wurde gelöscht“. Anhänge sind nur noch da, solange Beeper die Datei noch liefert.
- **Bearbeitete Nachrichten:** Ändert sich der Text einer gemerkten Nachricht, legt der Dienst die alte Fassung in `chats.db` (Tabelle `edits`) ab und
  liefert sie als `prev` (älteste zuerst). In der Blase steht statt „bearbeitet“ nur ein kleiner Stift; Tippen irgendwo auf die Blase (nicht auf Links) klappt die früheren Fassungen als kleine Zeitleiste auf („Original“, „2. Fassung“, …, älteste oben, durchgestrichen; bei mehreren „N× bearbeitet“), der Stift wird dann farbig.
  „Bearbeiten“ im Menü gibt es nur, solange es geht: `edit_rule()` liest aus den Fähigkeiten des Chats `edit`, `editMaxAge` und `editMaxCount`
  (`/messages` → `edit`, zusammengeführt → `edit_by` je Chat). Instagram 15 min und höchstens 5×, WhatsApp ohne Frist (Beeper meldet 900 s, über Beeper ging Bearbeiten aber auch später noch), Snapchat gar nicht (fehlt `edit`; zur Sicherheit auch fest in `canEdit()`).
  Nur was der Dienst vor der Bearbeitung schon gesehen hatte, ist dabei.
- **Merken im Hintergrund:** Auch bei geschlossener App fragt der Dienst alle `ARCHIVE_POLL_S` Sekunden (Standard 60, 0 = aus) die
  30 zuletzt aktiven Chats ab und lädt geänderte einmal. Was innerhalb dieser Zeit geschickt und wieder gelöscht wird, fehlt.

## Benachrichtigungen und Stummschalten

- **Einschalten:** Zahnrad unten in der Leiste → Einstellungen → Schalter „Benachrichtigungen“ und erlauben. Das meldet dieses Gerät per Web Push an (`chats/app/push.py`,
  Bibliothek `pywebpush`). Die Schlüssel (VAPID) erzeugt der Dienst beim ersten Gebrauch selbst, Schlüssel und Abos liegen in `chats.db`.
- **Akku:** Die App läuft dafür nicht, es gibt keinen Timer und keine offene Verbindung. Der Dienst fragt Beeper alle `PUSH_POLL_S`
  Sekunden (Standard 10, 0 = keine Benachrichtigungen), solange mindestens ein Gerät angemeldet ist. Steigt bei einem Chat die
  Ungelesen-Zahl, geht eine Meldung über den Push-Dienst des Browsers raus (Android/Chrome: Googles FCM, Inhalt Ende-zu-Ende
  verschlüsselt, `Urgency: high`). Das Handy wird nur dann geweckt.
- **Meldung:** Titel ist der Chat bzw. der eigene Name einer Zusammenführung, darunter der Text (in Gruppen „Name: Text“, ohne Text
  „📷 Foto“, „🎤 Sprachnachricht“ …). Als Bild dient das Profilbild der Person bzw. des Chats, im Service Worker rund zugeschnitten.
  Eine Meldung pro Chat (`tag`), neue ersetzen die alte. Tippen öffnet den Chat. Ist die App gerade offen und im Vordergrund,
  kommt keine Meldung, weil dort schon der Hinweis oben erscheint. Öffnest du einen Chat, verschwinden seine Meldungen.
- **Stummschalten:** Chat-Kopf antippen → Info → „Stummschalten“ (oder in der Liste lange drücken): 1 Stunde, 8 Stunden oder bis du
  es aufhebst. Das gilt nur für Benachrichtigungen dieser App, Beeper bleibt unberührt. In Beeper stummgeschaltete Chats bleiben
  ebenfalls still. In der Liste zeigt ein durchgestrichenes Glocken-Symbol stumme Chats.
- **Snaps still (Snapchat):** Einstellungen → „Snaps nicht als neue Nachricht“ (gilt für alle Geräte, gespeichert in `chats.db`, Standard aus).
  Dann zählen bei Snapchat-Chats nur echte Nachrichten: Ein Snap (Bild/Video ohne Text, fremd ungeöffnet ohne Anhang, eigene als
  `SNAP-….jpg`) und Hinweise wie „Your Snapstreak ended“ lösen keine Meldung aus, zählen nicht als ungelesen und schieben den Chat nicht
  nach oben. Dafür liest der Dienst die letzten Nachrichten des Chats (gemerkt, bis sich dort etwas tut) und setzt Zeit, Ungelesen-Zahl
  und Vorschau auf die letzte echte Nachricht. Gibt es auf der ersten Seite keine, steht der Chat hinter dem ältesten geladenen Snap.
  Im Chat selbst bleiben die Snaps sichtbar. API: `GET /prefs`, `PUT /prefs` (`{"snaps_quiet": true}`).
- API: `GET /push` (öffentlicher Schlüssel), `POST /push/subscribe`, `POST /push/unsubscribe`, `GET /mutes`,
  `PUT /chats/{id}/mute` (`{"hours": 1 | 8 | 0}`, 0 = für immer), `DELETE /chats/{id}/mute`.

## Tastenkürzel

`KEY_ACTIONS` in `app.js`: jede Aktion mit Standard-Kürzel, alle unter Einstellungen → Tastenkürzel neu belegbar oder abschaltbar
(Aufnahme-Blatt `keyRecord`, doppelte Belegung schaltet die andere Aktion aus). Abweichungen liegen im Dienst als Einstellung `keys`
(JSON `{aktion: "Ctrl+Shift+KeyX" | ""}`, geprüft in `push._check_keys`) und gelten so auf allen Geräten. Strg = Cmd auf dem Mac; jedes
Kürzel braucht Strg oder Alt (oder eine F-Taste), damit es beim Tippen nicht stört.

Standards: Strg+Leertaste Chats durchsuchen (Suchfeld offen, direkt tippen) · Strg+Umschalt+F im Chat suchen · Strg+I ins Eingabefeld ·
Strg+J KI-Assistent · Alt+↓/↑ nächster/vorheriger Chat · Alt+Umschalt+↓ nächster ungelesener · Alt+R gelesen · Alt+I Chat-Info ·
Alt+W Chat schließen · Strg+Umschalt+A Ida · Strg+Umschalt+L Filter · Strg+Umschalt+P Privat-Modus · Strg+Umschalt+D Hell/Dunkel ·
Strg+, Einstellungen · Strg+/ Übersicht der Kürzel.

## Helles Design

Einstellungen → Darstellung → Design: **Dunkel** (Standard), **Hell** oder **Wie das System**, pro Gerät (`localStorage` `chats-theme`,
`applyTheme` in `app.js`). Hell setzt `body.light`; die Farben stehen am Ende von `app.css` („Helles Design“): Grundfarben über die
Variablen (`--surface`, `--on-surface`, `--accent` …), dazu alles, was im dunklen Design fest weiß-durchscheinend oder schwarz ist.
Netzfarben als Schrift/Rand (`--acc`) werden dunkler gemischt, damit z. B. Snapchat-Gelb auf Weiß lesbar bleibt. Vollbild-Ansichten
(Bilder, Videos, Alben, Storys) bleiben absichtlich dunkel. Neue feste Farben in `app.css` brauchen eine passende `body.light`-Regel.

## Privat-Modus

Wie „Obscure messages“ bei Beeper Desktop: Nachrichten sind unscharf, bis du sie ansiehst. Gleich in der Webseite und in der
Android-App (dieselbe Seite), alles in `frontend/chats/app.js` (`pvApply`, `pvScope`, `pvPeek`) und `app.css`.

- **An/aus:** Strg+Umschalt+P, Einstellungen → „Privat-Modus“ oder optional über das Auge in der Leiste unten (`#pvbtn`, Standard aus – einschaltbar unter Einstellungen → „Auge in der Leiste unten“, `PV.btn`; grün wenn der Modus an ist).
- **Unscharf:** Vorschau in der Liste, Text der Blasen, Zitate, umgewandelte Sprachnachrichten, Umfragen, Dateien und Link-Vorschauen.
  Schalter „Medien unscharf“ (Standard an): auch Fotos, Videos, Sticker. Schalter „Namen und Bilder unscharf“ (Standard aus): auch
  Namen und Profilbilder. Eingabefeld und Entwürfe bleiben lesbar, unscharfer Text lässt sich nicht markieren.
- **Ansehen:** Handy: einmal antippen deckt nur diese Nachricht bzw. Zeile auf, ohne den Chat, das Bild oder ein Menü zu öffnen; erst
  das nächste Antippen wirkt normal. Langes Drücken öffnet weiter das Menü. Nach „Wieder unscharf nach“ (3/5/10/30 s oder nie,
  Standard 5 s) ist sie wieder unscharf, erneutes Antippen startet die Zeit neu. PC: Maus drüber deckt auf, kurz nach dem Wegfahren
  wird es wieder unscharf. Wechselst du App oder Tab (`visibilitychange`), ist sofort alles wieder unscharf.
- **Pro Chat:** Chat-Kopf antippen → Info → „Privat-Modus“ oder in der Liste lange drücken: „Wie überall“, „Immer unscharf“ (auch
  wenn der Modus aus ist) oder „Nie unscharf“ (auch wenn er an ist). Die Ausnahmen stehen in den Einstellungen unter „Einzelne Chats“.
- **Beim Öffnen an:** Nach jedem Start bzw. Neuladen ist der Modus an.
- **Benachrichtigungen:** Ist ein Chat unscharf, zeigt seine Meldung nur „Neue Nachricht von …“, mit „Namen und Bilder“ nur „Neue
  Nachricht“ ohne Namen und Bild. Das macht das Gerät selbst, der Server schickt weiter den vollen Text: Im Browser liest der Service
  Worker die Einstellung aus dem Cache `chats-flags` (`/__privacy`), in der Android-App merkt sie sich die App über
  `IDAChatsNative.setPrivacy(json)`. Für die Meldungen gilt „an“, sobald der Modus an ist oder „Beim Öffnen an“ eingeschaltet ist.
- **Technik:** Nur Klassen, nichts wird neu gezeichnet: `body.privacy` (+ `pv-media`, `pv-names`), `.pvc` an Zeilen/Kacheln privater
  Chats und an `#conv`, wenn der offene Chat privat ist; aufgedeckt = `.peek` an `.bw` bzw. `.row`. Weil Liste und Verlauf neu
  gezeichnet werden, merkt sich `PEEK` die aufgedeckten Nachrichten/Chats und `pvReapply()` setzt Klassen danach wieder richtig.
- **Synchron auf allen Geräten:** Gespeichert auf dem Server (`chats.db`, `kv.ui_settings`, `GET/PUT /api/v1/ui`, Live-Abgleich per SSE `type: "ui"`) und lokal im Browser (`localStorage` `chats-privacy`) für den Sofortstart gepuffert. Beim ersten Abgleich (`rev === 0`) lädt ein Gerät vorhandene lokale Einstellungen einmalig hoch.

## Chat-Hintergrund

Bild hinter dem Verlauf, für alle Chats und/oder pro Chat (`frontend/chats/app.js`: `bgLoad`, `bgPut`, `bgOf`, `bgApply`, `bgInfoApply`).

- **Für alle:** Einstellungen → „Hintergrund“ → „Für alle Chats“: „Profilbild“ (das Profilbild des jeweiligen Chats), „Eigenes Bild
  wählen“ oder „Keiner“. „Abdunkeln für alle“: nicht/leicht/mittel/stark/sehr stark (0–80 %, Standard 40 %), dazu **Automatisch · Leicht/Mittel/Stark**: misst die Helligkeit des Bildes (`bgLum()`, verkleinert auf 32 × 32, Mittel aus Durchschnitt und 75 %-Grenze, je Bild-URL gemerkt) und dunkelt auf eine Ziel-Helligkeit ab (0,5 / 0,34 / 0,22; `bgAutoDim()`, höchstens 85 %) – helle Bilder stärker, dunkle kaum. Gespeichert als −20/−40/−60; bis gemessen ist oder wenn nicht messbar gilt 20/40/60 %. Die Info zeigt dann die gerade wirksame Stufe („– gerade 52 %“). Chats mit eigener Stufe
  behalten sie; „Eigene Abdunklung überall zurücksetzen“ nimmt sie allen weg.
- **Kontaktinfo (`#info`):** Einstellungen → „Auch in Kontaktinfo“ (`BG_INFO`, Standard aus) und „Kontaktinfo abdunkeln“ (`BG_INFO_DIM`, Standard *Wie im Chat*), pro Chat in der Info unter „Info-Hintergrund“ (`BG_INFOS_OF`) und „Info-Abdunklung“ (`BG_INFO_DIMS_OF`). Angezeigt als `::before` von `#info` (`.info.hasbg`, Variablen `--infobg`, `--infodim`, `--infoblur`, `--infopos`; am Desktop ab 820 px im sichtbaren Container abgeschnitten).
- **Pro Chat:** Chat-Kopf antippen → Info → „Hintergrund“: „Wie alle Chats“, „Profilbild“, „Eigenes Bild wählen“ oder „Keiner“ (auch
  wenn es einen für alle gibt). Ist ein Hintergrund da, zusätzlich „Hintergrund abdunkeln“ (eigene Stufe oder wie alle). Es geht also
  auch: keiner für alle und nur einzelne Chats mit eigenem Bild. Einstellungen → „Einzelne Chats“ listet alle Chats mit eigener
  Einstellung, Antippen setzt einen Chat ganz zurück (Bild, Abdunkeln, Weichzeichnen, Ausschnitt, Info-Einstellung, Filter).
- **Profilbild als Hintergrund:** Profilbilder sind klein, deshalb stark weich gezeichnet und etwas satter (`.conv.bgsoft`). Das wirkt
  wie ein Farbverlauf in den Farben des Bilds. Es kommt über `/avatar/{id}` wie in der Liste und ist meist schon im Browser-Cache.
- **Weichzeichnen:** Einstellungen → „Weichzeichnen für alle“: automatisch/nicht/leicht/mittel/stark/sehr stark (8–80 px). Automatisch
  (Standard) = Profilbild stark (40 px), eigenes Bild scharf. Pro Chat in der Info „Hintergrund weichzeichnen“ (eigene Stufe oder wie
  alle), „Eigenes Weichzeichnen überall zurücksetzen“ nimmt die eigenen Stufen weg. `localStorage` `chats-bg-blur`, `chats-bg-blurs`,
  CSS-Variable `--bgblur`. Ohne Weichzeichnen wird ein Profilbild groß gezogen pixelig.
- **Ausschnitt:** Einstellungen → „Ausschnitt für alle“ bzw. pro Chat Info → „Hintergrund-Ausschnitt“: wo das Bild bündig anliegt, der
  Rest wird abgeschnitten (immer formatfüllend): Mitte (Standard), Oben, Unten, Links, Rechts, die vier Ecken. `localStorage`
  `chats-bg-pos`, `chats-bg-poss`, CSS-Variable `--bgpos` (Wert = `background-position`).
- **Zusammengeführte Chats:** Info → „Hintergrund folgt dem Filter“. Aus: immer der gewählte Hintergrund (bei „Profilbild“ das Bild der
  Zusammenführung). An: Ist oben rechts der Filter z. B. auf WhatsApp, steht das Profilbild des WhatsApp-Chats dahinter, bei „Alle Apps“
  wieder der gewählte Hintergrund. „Keiner“ bleibt keiner.
- **Synchron auf allen Geräten & lokal gepuffert:** Eigene Bilder werden beim Wählen verkleinert (max. 2000 px, JPEG), per
  `PUT /api/v1/bg/image` auf den Server geladen (`chats.db`, Tabelle `bgs`, Auslieferung unter `GET /api/v1/bg/image/{id}`; nicht
  mehr verwendete Bilder werden beim Speichern nach 5 Minuten automatisch aufgeräumt) und lokal in IndexedDB `chats-bg` gepuffert (`uiLoad()`, `uiPush()`). Alle Stufen, Info-Optionen und Zuordnungen liegen in `kv.ui_settings` (`GET/PUT /api/v1/ui`, SSE `type: "ui"`) und werden für den Sofortstart zusätzlich im `localStorage` gehalten.
- Angezeigt als `::before` von `#conv` (`.conv.hasbg`, `overflow: hidden`, Variablen `--chatbg`, `--bgdim`). Der Verlauf scrollt darüber, das Bild bleibt stehen; `bgWarm()` dekodiert Hintergrundbilder vorab und `html.vt-run` schaltet `backdrop-filter` während des View-Transition-Übergangs ab, damit es am Handy unten links beim Einblenden nicht rauscht.

## Gleiche Nachrichten zusammenfassen

Schickt jemand dieselbe Nachricht mehrmals direkt hintereinander, steht sie nur einmal da (die neueste) und daneben „3×“: bei
fremden Nachrichten rechts, bei eigenen links (`frontend/chats/app.js`: `sameMsg`, `dupBadge`, in `drawMsgs`).

- **Gleich heißt exakt gleich:** gleiche Person (im zusammengeführten Chat auch dieselbe App), gleicher Text, gleiches Zitat und Datei für
  Datei dieselbe Quelle oder gleiche Art, MIME-Typ, Bytes und Pixelmaße. Ein zweites Mal hochgeladen hat ein Bild oder Sticker eine neue
  Adresse, ist aber Byte für Byte gleich groß. Ohne bekannte Größe zählt nur dieselbe Quelle. Gelöschte, noch sendende, System-Nachrichten,
  Umfragen und Snapchat-Clips werden nie zusammengefasst, über einen Tageswechsel hinweg auch nicht.
- Läuft vor den Bild-Stapeln: drei gleiche Fotos werden „3×“, nicht ein Album.
- **„3×“ antippen** zeigt die Folge einzeln (bis zum Neuladen), die Position am Ende bleibt.
- Reaktionen, Antworten und Menü gehören zur angezeigten (neuesten) Nachricht.
- **Einstellung:** Einstellungen → „Gleiche Nachrichten“ → „Gleiche hintereinander zusammenfassen“, Standard an, nur auf diesem Gerät
  (`localStorage` `chats-dedupe`, `"0"` = aus).

## Übergang Übersicht ⇄ Chat (Handy)

Beim Öffnen und Schließen eines Chats läuft am Handy (bis 860 px Breite) ein Übergang über die View-Transitions-API des Browsers
(`route()` in `frontend/chats/app.js`, Namen und Tempo am Ende von `app.css`): Das Profilbild wandert aus der Zeile in den Kopf, die
Leiste unten wird zur Eingabe (links Filter → Plus, Mitte → Textfeld, rechts Suche → Senden/Mikrofon) und zurück. Die Leiste bleibt
beim Scrollen stehen. Ohne View Transitions im Browser oder bei „Bewegung reduzieren“ bleibt es beim einfachen Reinschieben.

## Videos und Alben

- **Snaps von anderen als Bild:** Beeper liefert einen Snap nur mit Datei (`SNAP-….jpg`), nachdem er in Beeper Desktop geöffnet wurde –
  das macht der Dienst beim Lesen eines Snapchat-Chats über die App, wenn `SNAP_OPEN` an ist (Standard; `SNAP_OPEN=false` schaltet es ab) (siehe oben, `/v1/focus`) – Liegt im offenen Chat ein ungeöffneter Snap und ist der Chat noch ungelesen, öffnet die App ihn von selbst (beim Öffnen des Chats und wenn ein neuer Snap reinkommt, höchstens alle 40 s; solange steht „Snap wird geöffnet …“ da) – sonst beim Antippen von „Neuer Snap – antippen zum Öffnen“ (die App lädt danach nach 7, 15 und 27 s nach). Wurde er vorher am Handy in Snapchat geöffnet,
  bekommt Beeper ihn nicht mehr. Sobald der Dienst einen Snap mit Datei sieht (beim Laden, im Hintergrund und direkt nach dem Öffnen in Beeper,
  sofort und noch einmal nach 20 s), sichert er die Datei in `chats.db` (Tabelle `files`, bis 25 MB). Löscht Beeper sie später, zeigt die App
  weiter das gesicherte Bild.
- **Snapchat-Videostücke:** Snapchat teilt lange Videos in ~10-Sekunden-Stücke. Aufeinanderfolgende reine Videos desselben Absenders
  (höchstens 90 s Abstand) zeigt die App als ein Video – nur bei Snapchat und nur, solange „Video-Stücke zusammenfügen“ in den
  Einstellungen an ist (`snap_join`, Standard an, gilt für alle Geräte). Bei anderen Netzwerken wird nie zusammengefügt.
- **Album:** Mehrere Bilder und/oder Videos hintereinander vom selben Absender (höchstens 3 min Abstand) stehen als Stapel da.
  Tipp aufs oberste Bild/Video öffnet es, Tipp daneben (Rand, Zahl, Kachel-Knopf) öffnet die Übersicht mit allen als Kacheln
  (eigene Adresse `…/chat/<id>/album/<Nachricht>`, Zurück schließt sie). Tipp auf eine Kachel öffnet das Bild bzw. Video.


## Entwürfe

- Was im Eingabefeld steht und nicht gesendet ist, bleibt pro Chat liegen: Chat verlassen und wieder öffnen, App schließen – der Text ist wieder da. In der Chatliste steht dann **Entwurf: …** (außer beim gerade offenen Chat).
- Sparsam gebaut: Beim Tippen geht nichts übers Netz. Die App schreibt den Entwurf 1,5 s nach der letzten Taste in den Gerätespeicher (`localStorage`, `chats-drafts`). Zum Dienst gehen nur geänderte Entwürfe, gesammelt in einer Anfrage (`POST /drafts`, `keepalive`), wenn man den Chat verlässt oder die App in den Hintergrund geht.
- Andere Geräte holen die Entwürfe beim Start und beim Zurückholen der App (`GET /drafts`). Kein Timer, keine Live-Verbindung. Der neuere Stand gewinnt; Gesendet oder Geleert bleibt als leerer Eintrag 30 Tage stehen, damit ein anderes Gerät seinen alten Entwurf nicht zurückbringt. Gespeichert in `chats.db` (Tabelle `drafts`).
- Beim Bearbeiten einer Nachricht wird nichts als Entwurf gespeichert; nach dem Bearbeiten steht der Entwurf wieder im Feld.

## Gemerkte Nachrichten (Lesezeichen)

- Lange auf eine Nachricht drücken → **Merken** (Text, Foto, Video, Datei, Sprachnachricht, auch eigene). Gemerkte Nachrichten tragen in der Blase ein kleines Lesezeichen. Im selben Menü: **Notiz hinzufügen/bearbeiten** und **Nicht mehr merken**; nach dem Merken führt ein Tipp auf den Hinweis direkt zur Notiz.
- **Notiz** (z. B. „Arbeitszeiten“): Die Suche im Chat findet die Nachricht auch über ihre Notiz – solche Treffer stehen ganz oben, die Notiz steht unter dem Text.
- **Info-Seite** (oben auf den Namen tippen): Karte „Gemerkte Nachrichten“ mit Anzahl, den neuesten drei und „Alle ansehen“. Antippen springt zur Nachricht im Verlauf.
- **Suche**: Filter **Gemerkt** (auch zusammen mit Fotos/Videos/Links/Dateien, Tag und App). Suchwörter müssen in Text, Dateiname oder Notiz stehen.
- Nur in IDA Chats, Beeper weiß davon nichts. Gespeichert in `chats.db` (Tabelle `bookmarks`: Chat, ID, Notiz und eine Kopie der Nachricht, damit Liste und Suche ohne Beeper-Abfrage gehen). Bei zusammengeführten Chats zählt der echte Chat der Nachricht.
- Sparsam: Das Gerät hält nur „Chat|ID → Notiz“ (`localStorage`, `chats-bm`) und holt die Liste beim Start und beim Zurückholen der App (`GET /bookmarks`). Kein Timer, kein Live. API: `PUT/DELETE /bookmarks/{chat}/{id}`, `GET /chats/{id}/bookmarks`, Suche mit `bm=1`.

## Chat löschen und Chats sichern

- **Chat löschen** (Chat lange drücken oder Chat-Info → „Chat löschen“, mit Rückfrage): Beeper kann Chats über seine Schnittstelle nicht löschen. Der Chat wird deshalb in Beeper archiviert und hier ausgeblendet (Tabelle `hidden_chats` in `chats.db`), bis eine neue Nachricht kommt, wie bei WhatsApp. Die Suche findet ihn weiter, damit man neu schreiben kann. Bei zusammengeführten Chats gilt das für alle Chats dahinter.
- **Chat sichern** (Chat-Info → „Chat sichern“): Der ganze Verlauf samt Bildern, Videos und Sprachnachrichten (höchstens 1 GB je Chat) landet in `chats.db` (Tabellen `kept`, `kept_msgs`, Dateien in `files`). Das läuft im Hintergrund (`POST /kept/{id}`, Fortschritt `GET /kept/{id}/job`), auch wenn man die Seite verlässt. Nochmal sichern ergänzt Neues.
- Kennt Beeper den Chat nicht mehr (z. B. Signal nach Nummernwechsel neu verbunden), steht die Sicherung als eigener Chat `kept:<Chat-ID>` in der Liste: nur lesen, mit Suche und Lesezeichen. Sie bleibt, bis man sie selbst löscht („Sicherung löschen“, mit Rückfrage, `DELETE /kept/{id}`). Code: `chats/app/keep.py`.

## Sticker und Sticker-Favoriten

- Beeper markiert Sticker (`isSticker`, meist WebP). Die App zeigt sie ohne Blase, höchstens 160 px groß, wie WhatsApp.
- Sticker lange drücken (am PC Rechtsklick) → **Zu Sticker-Favoriten**. Der Dienst holt die Datei einmal und sichert sie in `chats.db` (Tabelle `stickers`, Volume `chats-data`). Gleiche Datei = gleiche ID (SHA-256), doppelt gibt es also nichts. Bei einem Favoriten steht dort **Aus Sticker-Favoriten** mit Hinweis **Favorit** (auch wenn derselbe Sticker aus einer anderen Nachricht/Quelle kommt, erkannt per SHA-256).
- In der Vollbild-Ansicht (Sticker oder Foto antippen) gibt es unten ein Herz: **Zu Sticker-Favoriten** bzw. **Aus Sticker-Favoriten**. So lassen sich auch normale Fotos als Sticker merken (bis 2 MB).
- Plus-Menü → **Sticker** zeigt alle Favoriten. Antippen sendet den Sticker mit 3 Sekunden Rückgängig (Upload mit `sticker=true` → Beeper-Typ `sticker`). Über **Bearbeiten**, langes Drücken oder Rechtsklick lassen sich Favoriten entfernen.
- API: `GET/POST /stickers`, `GET /stickers/check`, `GET/DELETE /stickers/{id}`. Bei Ida und WebUntis gibt es das nicht.

## Chat „Ida“

In der Liste steht ein eigener Chat **Ida** (nach Zeit einsortiert wie alle anderen). Darin schreibst du direkt mit Ida, dem Haupt-Agenten von IDA
(`chats/app/ida.py`). Dahinter liegt ein normaler IDA-Chat: Er wird beim ersten Senden angelegt, seine ID steht in `chats.db` (kv `ida_chat`).
Wird er in IDA gelöscht, legt das nächste Senden einen neuen an. Die Antwort läuft in IDA weiter, auch wenn die App zu ist; solange sie läuft,
zeigt der Chat drei springende Punkte.

- **Benachrichtigungen:** Alles, was in IDA an dich geht (Erinnerungen, `notify_user`, Antworten anderer Agenten), steht im selben Verlauf.
  Der Dienst schaut alle 60 s (App offen: 20 s) ins IDA-Postfach und meldet Neues am Handy wie eine Chat-Nachricht. Idas Antworten melden sich
  ebenfalls, wenn die App gerade nirgends offen ist. Stummschalten geht wie bei jedem Chat (lange drücken).
- **Gelesen:** Öffnen markiert den Chat gelesen (auch die Meldungen im IDA-Postfach).
- **An Ida schicken:** Nachricht in einem anderen Chat lange drücken → „An Ida schicken“. Sie geht sofort an Ida, mit Chatname, Netzwerk,
  Beeper-Chat-ID und bis zu 8 Nachrichten davor als Kontext (Sprachnachrichten mit Transkript). Ein Tipp auf den Hinweis öffnet den Ida-Chat.
- Ohne `IDA_URL` gibt es den Chat nicht. Anhänge und Sprachnachrichten gehen im Ida-Chat (noch) nicht.

### Ida liest und schreibt deine Chats (chats_*-Tools)

Umgekehrt greift Ida über IDA Chats selbst auf deine Chats zu: `backend/app/services/mcp/chats_tools.py` mit dem Client
`chats_client.py`, intern über `CHATS_URL` (Standard in Compose `http://chats:8000`, leer = Tools aus). Das ist der bevorzugte Weg statt der
rohen Beeper-Tools, weil hier gilt, was du in der App eingestellt hast:

| Tool | Was | Wer |
|---|---|---|
| `chats_liste` | Chats suchen (`suche`, `ungelesen`). Zusammengeführte Chats sind ein Eintrag mit allen Apps (`zusammengefuehrt`), eigene Namen gelten. | Ida |
| `chats_lesen` | Verlauf (älteste zuerst, `aelter` = Cursor `weiter`); jede Nachricht mit `app`, `von` („Simon“ = du), `zeit` in Europe/Berlin, Anhänge, vorhandenem Text der Sprachnachricht (sonst `ohne_text`). Optional `app` = nur eine App der Zusammenführung. | Ida |
| `chats_suchen` | Suche in einem Chat (bei Zusammenführung in allen Apps), optional `art` = image/video/link/file. | Ida |
| `chats_sprachnachricht` | Wandelt eine Sprachnachricht über `GET /api/v1/transcript` um, also mit der Einstellung der App (Cloudflare oder lokal), und sichert den Text in `chats.db`. Fragt bei `pending` nach (bis ~100 s). `neu=true` = neu umwandeln. | Ida |
| `chats_zeigen` | Zeigt eine Nachricht als Zitat-Karte in Idas Antwort (Absender, App, Zeit, Text bzw. Anhang, optional `titel`). In der IDA-App an der Stelle der Antwort, an der Ida sie zeigt (`refHtml` in `frontend/js/pages/chat.js`, Link „In IDA Chats öffnen“ = `CHATS_PUBLIC_URL/chat/<Teil-Chat>?m=<ID>`); im Ida-Chat hier unter Idas Nachricht (`ida.chat_refs` → `refs`, `refHtml`/`gotoMsg` in `app.js`), Antippen springt zur Nachricht. | Ida |
| `chats_merken` | Lesezeichen setzen (`PUT /bookmarks/{Teil-Chat}/{ID}` mit Kopie der Nachricht, optional `notiz`) oder mit `entfernen` wegnehmen. Andere Geräte sehen es beim nächsten Start bzw. Zurückholen der App. | Ida |
| `chats_senden` | Text senden, nur mit `bestaetigt=true`; ohne kommt `BESTAETIGUNG_NOETIG` mit Empfänger und App. Schickt den Namen des Agenten mit (`als_agent=false` lässt ihn weg). | Ida im Chat, jeder Agent in Routinen/geplanten Aufgaben |

**WhatsApp-Communities:** Beepers API liefert nur die einzelnen Gruppen. In Beeper Desktops `index.db` steht die Community als Matrix-Space mit ihren Gruppen (`m.space.child`, je Gruppe das neueste Ereignis, leeres `via` = herausgenommen). `snapdb.ps1 -spaces 1` liest das per `BEEPER_SSH`, `communities.py` ordnet die Räume den lokalen Chat-IDs zu. Beepers Konto-Spaces („WhatsApp (+49…)“, mehr als 60 Gruppen) und „Direct Messages“ fallen weg. Neu gelesen wird höchstens alle 10 Minuten, der letzte Stand liegt in kv `communities`. `GET /communities` liefert `{id: "comm:…", title, chats: [{id, title}], announce}`. Die App fasst die Gruppen in der Liste zu einer Zeile zusammen (Bild der Ankündigungsgruppe, neueste Nachricht mit Gruppenname, ungelesen zusammengezählt; nicht in der Suche und bei „Ausgeblendet“). Antippen öffnet eine Seite mit allen Gruppen, eine Gruppe antippen öffnet den Chat.

**WhatsApp-Kanäle und Chats ohne Schreibrecht:** Beeper liefert einen WhatsApp-Kanal als Gruppe mit `isReadOnly`, nur man selbst als Mitglied, und jede Nachricht kommt vom Bridge-Bot (`@whatsappbot:beeper.local`). `api.ro_kind` macht daraus `channel`. Andere Chats mit `isReadOnly` (z. B. SMS von Diensten wie TikTok) werden nur `read_only`. Gemerkt in kv `chat_ro` (aus der REST-Chatliste und beim Öffnen über `chat_caps`). Die Liste und `/chats/{id}/messages` tragen `channel`/`read_only`. Bei Kanälen ist der Absender jeder Nachricht der Kanal statt des Bots, die Vorschau in der Liste und die Push-Mitteilung kommen ohne Absender. Die Seite zeigt „Kanal“ statt „Gruppe“, keine Namen und Bilder je Nachricht und statt der Eingabe eine Leiste „nur lesen“. Antworten ist gesperrt, Reagieren geht weiter.

**Von Agenten gesendet:** `POST /chats/{id}/send` nimmt optional `by` (Name des Agenten). Beim Empfänger kommt nur der Text an. IDA Chats merkt sich Chat, Text und Zeit (Tabelle `agent_sent`) und ordnet die eigene Nachricht beim Laden zu (gleicher Text, höchstens 10 Min Abstand, danach über die echte ID). Die Nachricht trägt dann `by`, die Seite zeigt darüber mittig eine Zeile „Lena hat Arne geschrieben“ (in Gruppen „… hat in die Gruppe geschrieben“) und die Blase warm rot getönt. Nie zugeordnete Einträge fallen nach 2 Tagen weg.

**Herkunft:** `send` nimmt außerdem `src` (`routine:<id>`, `reminder:<id>` oder `chat:<id>`). IDA setzt das in `chats_senden` aus dem Lauf (Identity.source bei Routinen und geplanten Aufgaben, sonst der IDA-Chat). Die Nachricht trägt dann `by_src`. Im Menü nach langem Drücken steht „Zur Routine“, „Zur Aufgabe“ oder „Zum Chat mit …“ und öffnet die Stelle in IDA (`IDA_PUBLIC_URL`, als `<meta name="ida-url">` in der Seite).

**Echte ID nach dem Senden:** Jede Nachricht, ob bekommen oder gesendet, hat ihre Beeper-ID, und der normale Link `/chat/<Chat>?m=<ID>` springt zu ihr (wie bei `chats_zeigen`/`chats_merken`). Beim Senden liefert Beeper diese ID nicht direkt. Mit `want_id: true` (oder `by`) merkt sich `send` vorher die eigenen Nachrichten, sucht danach (bis ~7 s) die neue mit gleichem Text und gibt ihre `id` zurück. Mit `by` hängt die Markierung dann sofort fest an dieser ID. Klappt das nicht rechtzeitig, ordnet ein Hintergrundlauf (~4 Min) weiter zu, sonst greift beim Laden Text und Zeit. `chats_senden` schickt immer `want_id` und gibt `nachricht` und `link` zurück wie bei `chats_lesen`. Die App selbst sendet ohne `want_id` und wartet nicht.

- **Lesen markiert nichts gelesen:** Die Tools rufen nur `GET …/messages`, nie `POST …/read`.
- **Welche App beim Senden in zusammengeführten Chats:** `app` (z. B. `whatsapp`, `sms`) → App der Nachricht bei `antwort_auf` →
  in der App eingestellte Sende-App (`send` der Zusammenführung) → App, über die die Person zuletzt geschrieben hat → erste.
  Nachrichten-IDs in Zusammenführungen sind `teilchat~id`; beim Antworten geht es in den Teil-Chat mit der nackten ID.
- **Direkt zu einer Nachricht:** `…/chat/<id>?m=<ID>` öffnet den Chat (auch einen Teil-Chat einer Zusammenführung) und lädt den Verlauf nach, bis die Nachricht da ist (`gotoMsg`); der Parameter verschwindet danach aus der Adresse.
- **Karten bleiben klein:** Text höchstens 350 Zeichen, weil IDA Werkzeug-Ergebnisse auf 2000 Zeichen kürzt.
- **Keine Pfade für Ida:** Die `file:///`-Quellen der Sprachnachrichten merkt sich das Tool selbst (aus `chats_lesen`).
- Der Proxy vor Beeper arbeitet Anfragen nacheinander ab – deshalb kleine Seiten (höchstens 100 Nachrichten, 50 Chats).

## WebUntis-Nachrichten

Einstellungen → **WebUntis** → „Mit WebUntis anmelden“: Schule suchen (öffentliches Untis-Verzeichnis), Benutzername, Passwort. Der Dienst
meldet sich sofort an und speichert die Daten nur in `chats.db` (kv `untis_login`, nie im Repo; das Passwort geht nie zurück an die Seite).
Code: `chats/app/untis.py`.

- **Pro Lehrkraft ein Chat** (`untis:<name>`, Abzeichen mit Schulhut), nach Zeit zwischen den anderen Chats. Darin stehen ihre Nachrichten
  (Betreff als erste Zeile, ganzer Text, Verlauf der Unterhaltung) und deine an sie. Lehrkräfte ohne Nachrichten findet die Suche – so
  fängst du einen neuen Chat an.
- **Schreiben:** antwortet auf ihre letzte Nachricht („AW: Betreff“). Mit „Antworten“ (Wischen oder Menü) auf eine bestimmte Nachricht.
  Erlaubt sie keine Antworten oder gibt es noch keine Nachricht von ihr, geht eine **neue Nachricht** an sie; Betreff = erste Zeile des Textes.
- **Gelesen:** Öffnen des Chats markiert ihre Nachrichten auch in WebUntis als gelesen (WebUntis tut das beim Abrufen des ganzen Textes).
  Die Liste allein ändert nichts.
- **Meldungen:** alle 2 Minuten (App offen: 30 s) schaut der Dienst ins Postfach; Neues meldet sich am Handy wie eine Chat-Nachricht.
- Anhänge zeigt der Chat nur als Hinweis („in WebUntis öffnen“); senden kann man nur Text.

Schnittstellen: dieselben, die die WebUntis-Webseite nutzt (aus ihrem Code abgelesen, nicht offiziell dokumentiert) – Anmeldung per
JSON-RPC `authenticate`, dann JWT von `/api/token/new`; Postfach `v1/messages`, Gesendet `v1/messages/sent`, Lehrkräfte
`v1/messages/recipients/static/teachers`, neu `POST v2/messages`, Antwort `POST v2/messages/{id}/reply` (multipart, Teil `request`).
Ändert Untis daran etwas, bricht genau dieser Teil – der Rest der App läuft weiter.

## Startseite, Listen und Archiv

Alles gilt auf allen Geräten (gespeichert im Dienst, `chats/app/org.py`, Tabellen `chat_vis`, `net_vis`, `labels`, `label_chats`);
Beeper bleibt unberührt – außer beim Archivieren. Benachrichtigungen ändert nichts davon, dafür gibt es Stummschalten.

- **Pro Chat** (Chat lange drücken oder Kontaktinfo → „Auf der Startseite“): *Immer*, *Nur bei neuen Nachrichten* (taucht nur auf,
  solange etwas ungelesen ist) oder *Ausblenden*. `PUT /chats/{id}/vis` mit `mode` = `show` | `new` | `hidden` | `""`.
- **Pro Netzwerk** (Einstellungen → Startseite, z. B. alle Snapchat-Chats): *Nur bei neuen Nachrichten* oder *Ausblenden*,
  `PUT /nets/{net}/vis`. **Zusammengeführte Chats** zählen nicht dazu: sie bleiben auf der Startseite, darin schreibt man weiter
  auch über das ausgeblendete Netzwerk. Ein einzelner Chat kann die Netzwerk-Regel mit *Immer zeigen* (`show`) überstimmen.
- **Filter „Ausgeblendet“** zeigt alles, was nicht auf der Startseite steht; die Suche findet ausgeblendete Chats immer.
  Ausgeblendete zählen nicht im Titel und am App-Symbol mit.
- **Eigene Listen** (z. B. „Tagesmutter“): im Filter-Menü unten links „Neue Liste …“, Chat lange drücken → Listen. Jede Liste ist ein
  Filter. Titel und Netzwerk werden mitgemerkt, damit die Liste auch Chats zeigt, die weit unten stehen und noch nicht geladen sind.
  `GET /org`, `POST /labels`, `PUT|DELETE /labels/{id}`, `PUT /labels/{id}/chats/{chat}` (`on`, `title`, `network`).
- **Archivieren** (Chat lange drücken): in Beeper archivieren bzw. im Filter „Archiv“ zurückholen, bei Zusammengeführten alle
  (`POST /chats/{id}/archive`, `archived`). Der Hinweis danach macht es mit einem Tipp rückgängig.

## Schneller durch Zwischenspeichern

- **Startseite** (die ersten 80 Chats) liegt im Browser und steht beim Öffnen sofort da; Frisches kommt gleich danach.
- **Verzeichnis** (`chats-dir`, bis 1500 Chats): Name und Netzwerk jedes Chats, der einmal geladen war. Die Suche zeigt daraus
  sofort beim Tippen Treffer (ohne Groß/klein, Akzente und Schnörkel wie „꧁☬…“), Beepers Antwort kommt kurz danach dazu.
  Auch Listen, „Ausgeblendet“ und aus einer Meldung geöffnete Chats haben damit gleich Namen und Bild.
  **Tote Chats:** Treffer, die nur das Gerät kennt, aber genauso heißen wie ein Treffer von Beeper (gleicher Name, gleiche App),
  zeigt die Suche nicht. Die App fragt außerdem mit `POST /api/v1/chats/alive` (`{ids}` → `{gone}`) nach, welche Beeper nicht mehr
  kennt (404, 1 h gemerkt), und löscht sie aus dem Verzeichnis. Bei Fehlern von Beeper bleibt alles stehen.
- **Suchergebnisse** merkt sich die Seite für die Sitzung, der Dienst 30 s (nur Suchen, die normale Liste ist immer frisch).
- Nachrichten pro Chat, Profilbilder und die nächste ältere Seite waren schon zwischengespeichert bzw. vorab geladen.

## Eigene Namen

Jeder Chat (einzeln, Gruppe, gesichert oder zusammengeführt – außer IDA) kann einen eigenen Namen bekommen: in Kontakt-/Gruppeninfo über das Stift-Symbol neben dem Namen oder im Menü (lange drücken / Rechtsklick) über „Namen ändern“ (`renameSheet()`). Leer lassen stellt den Originalnamen von Beeper wieder her; die Suche findet immer sowohl den eigenen als auch den Originalnamen.

- **Schnittstellen & Speicherung:** `GET /api/v1/names` → `{names}`, `PUT /api/v1/chats/{id}/name` `{name}` (max. 100 Zeichen). Bei Einzel-/Gruppenchats in `chats.db` (Tabelle `chat_names`, Live-Signal `type: "names"`), bei zusammengeführten Chats in `merge_meta.name` (Live-Signal `type: "merges"`). Beim Zusammenführen übernimmt die Gruppe einen vorhandenen eigenen Namen des ersten Mitglieds.

## Gelesen markieren

„Als gelesen markieren“ merkt sich die Zeit der letzten Nachricht und zeigt den Chat sofort gelesen. Gleichzeitig schickt der Server ein Live-Signal (`type: "read"`, bei „Als ungelesen markieren“ `type: "unread"`) an alle offenen Geräte und hält den Chat serverseitig bis zu 120 s auf `0` ungelesen (`_read_hold`), bis Beeper Desktop nachgezogen hat oder eine neuere Nachricht ankommt (auch für angepinnte Chats unter `/pins`). Wird in Beeper oder einer Messenger-App auf dem Handy gelesen, erkennt der Live-Abgleich auch angepinnte Chats außerhalb der ersten 40 Chats sowie gelesene Snaps und synchronisiert offene Fenster sofort. Leiste und Trennlinie „… ungelesen“ blenden sanft aus.

### Automatisch als gelesen

Pro Chat (Chat öffnen → oben auf den Namen → „Automatisch als gelesen“) und pro App (Einstellungen → „Automatisch als gelesen“,
z. B. alle SMS-Chats). Zwei Stufen: **Beim Öffnen** (die Seite markiert den Chat gelesen, sobald er offen ist) und **Sofort** (der Dienst
markiert neue Nachrichten in Beeper gleich als gelesen, auch ohne offene App – keine Meldung aufs Handy; schon Ungelesenes bleibt, bis
etwas Neues kommt).

- **Reihenfolge:** eigene Einstellung des Chats → Einstellung seiner Gruppe → Regel der App. Am Chat nimmt **Aus** ihn von der App-Regel
  aus (gespeichert als `off`), „Wie alle SMS-Chats“ löscht seine eigene Einstellung.
- **Zusammengeführte Chats** folgen der App-Regel nicht (wie bei „Auf der Startseite“); sie haben nur eine eigene Einstellung.
- **Schnittstellen:** `GET /autoread` → `{items, nets}`, `PUT /chats/{id}/autoread` mit `mode` = `open` | `always` | `off` | `""`,
  `PUT /nets/{app}/autoread` mit `mode` = `open` | `always` | `""` (App = Schlüssel wie `gmessages` für SMS, `whatsapp`, …). Gespeichert in
  `chats.db` (Tabellen `autoread`, `autoread_net`), gilt auf allen Geräten. Der Dienst ordnet Beepers Konto-Text (`gmessages.…`) mit
  `org.net_key` derselben App zu wie die Seite mit `netKey`.

## Geteilte Beiträge und Links

- Instagram schickt einen geteilten Reel als Text „url (url?id=…)“ plus Vorschaubild als Anhang. Das war bisher Bild, Link und
  noch einmal die Link-Vorschau mit demselben Bild. Jetzt ist es **eine Karte**: Bild aus dem Anhang, darunter Titel und Text der Seite.
- **Abspielen:** Tipp aufs Bild spielt Instagram-, YouTube- und TikTok-Videos im eingebetteten Player der jeweiligen Seite ab
  (ohne Anmeldung, eigene Adresse `…/video/<Nachricht>`, Zurück schließt). Oben rechts öffnet es in deren App.
- Links öffnen immer in einem neuen Tab bzw. in der Android-App außerhalb (siehe `docs/CHATS-ANDROID.md`).

## Instagram-Storys im Chat

Chat-Info eines Instagram-Chats → **Instagram-Storys**: Neue Storys der Person erscheinen im Chat, als hätte sie das Bild oder Video geschickt.
Darüber steht „📖 Story von …“, bei Enge Freunden in Grün. Gelöschte und abgelaufene Storys bleiben mit Hinweis stehen. Der Modus ist pro
Person einstellbar, auch für jeden Instagram-Chat in einer Zusammenführung: Aus (Standard), Still, Als neu oder Neu mit Push.
Den Kontakt zu Instagram hält der Dienst `igstories` (`IGSTORIES_URL`), Details in [IGSTORIES.md](IGSTORIES.md).

## WhatsApp-Status und „online“

Hat ein WhatsApp-Kontakt einen Status, liegt ein durchgehender grüner Ring um sein Profilbild, in der Liste und oben im Chat. Hast du ihn gesehen, wird der Ring grau. Antippen öffnet den Status. In der Liste steht neben dem Namen „online“ – auch bei zusammengeführten Chats – und zieht sich live nach, solange die App offen ist. Im Chat-Kopf zeigt ein Punkt am Profilbild den Zustand (grün = online, grau = offline); nur offline steht klein und kurz unter dem Namen „zuletzt heute 13:50“ (bzw. „zuletzt gestern …“ oder „zuletzt 28.11. …“), damit es in die Pille passt; online bleibt es beim Namen.
Das liefert der Dienst `whatsapp` (`WHATSAPP_URL`, `WHATSAPP_TOKEN`), angemeldet per QR-Code unter Einstellungen → Konten & Dienste → WhatsApp. Details in [WHATSAPP.md](WHATSAPP.md).

## Ältere Nachrichten

Oben im Chat steht statt „Ältere laden“ ein sich drehendes Zeichen; kommt man oben an, lädt die nächste Seite von selbst (meist
schon vorab geholt). Während des Auftritts beim Öffnen eines Chats wartet es, damit nicht gleich beim Öffnen nachgeladen wird.

## Chats anonym exportieren

Einstellungen → „Export“ → „Chats exportieren (anonym)“: Chats wählen (auch zusammengeführte), dann Zeitraum (alles / 1 Jahr /
3 Monate / 30 Tage), Format (Text oder JSON) und ob du „Ich“ oder „User 1“ heißt. Der Dienst (`chats/app/export.py`) holt den
Verlauf Seite für Seite, so weit Beeper ihn hat, als Auftrag im Hintergrund (`POST /api/v1/export` → `GET /api/v1/export/{id}`
für den Fortschritt → `GET /api/v1/export/{id}/file`, eine Stunde abrufbar, nur im Arbeitsspeicher).

- Personen heißen User 1, User 2 … – dieselbe Person hat in allen Chats des Exports dieselbe Nummer; Chats heißen Chat 1, Chat 2 …
- Ersetzt werden Namen im Text (ganzer Name und jeder Teil ab 3 Buchstaben, auch @Erwähnungen), Telefonnummern, E-Mail-Adressen
  und Links (bleibt nur die Domain). Dateinamen, IDs, Pfade und Kontonummern kommen nicht mit; Systemhinweise („X left the chat“) fallen weg.
- Jede Nachricht hat eine Nummer; Antworten zeigen `↩ #12 (User 2: „…“)` bzw. „auf eine ältere Nachricht“, darunter Reaktionen mit Deckname.
  Sprachnachrichten stehen mit Text da, soweit umgewandelt. WebUntis- und Ida-Chats sind nicht dabei.

## Chat-Statistiken und Antwortzeit

- **Automatisch für alle Chats (in Rust, `chats/rust/` + `chats/app/stats_rs.py`):** Statistiken laufen automatisch für alle Chats – einschließlich Snapchat-Chats und gesicherter Chats (`kept:`), ausgenommen nur `ida` und WebUntis (`untis:*`).
- **Keine Snaps in der Statistik:** Snaps (ungeöffnete/abgelaufene `IMAGE`/`VIDEO` ohne Text, `SNAP-…`-Dateien, `NOTICE`-Hinweise sowie View-Once-Snaps aus `snapdb`) werden komplett herausgefiltert – sie zählen weder als Nachrichten noch lösen sie eine Neuberechnung aus; echte Snapchat-Textnachrichten und Sprachnachrichten zählen dagegen ganz normal mit.
- **Pro Nachricht (Halte-Menü → Info):** `msgTiming()` zeigt in der Nachrichteninfo zusätzlich die Antwortzeit direkt an der Nachricht (für Snaps ausgeblendet) – wie lange du bzw. die andere Person auf die vorige echte Nachricht geantwortet hat und wie schnell danach eine Antwort kam (bei zusammengeführten Chats auch app-übergreifend, inkl. App-Hinweis).
- **Profil-/Info-Seite (Karte „Statistiken“, `chats/app/stats.py`):**
  - **Nachrichtenanteil:** prozentualer Anteil und Anzahl aller echten Nachrichten (Du vs. Kontakt/Andere) mit Balken.
  - **Durchschnittliche Antwortzeit:** Durchschnitt (`Ø`), Median und Anzahl erfasster Antworten für beide Seiten. Gezählt wird pro Gesprächszug (Wechsel der schreibenden Person innerhalb eines laufenden Gesprächs bis 6 Stunden Pause, alternativ explizite Zitate bis 48 Stunden; bei sehr langsamen Chats Fallback bis 48 Stunden).
  - **Gesprächsanfänge:** wie oft du bzw. die Gegenseite nach mindestens 6 Stunden Funkstille ein Gespräch neu begonnen hat (plus erste Nachricht).
  - **Zusammengeführte Chats:** kombiniert alle Teil-Chats zeitlich in einem gemeinsamen Verlauf und zeigt zusätzlich eine Aufteilung pro App (`by_chat`) inklusive durchschnittlicher Antwortzeit pro App (`reply_mine`, `reply_other`). Antwortzeiten zählen dabei nur innerhalb derselben App (Gesprächszüge pro Teil-Chat in `compute_raw`, ebenso `msgTiming()`): Antwortet jemand auf einen Snap über Instagram, ist das keine Snapchat-Antwort. Gesprächsstarts zählen weiter über alle Apps.
- **Gesamt-Statistiken in den Einstellungen (`GET /api/v1/stats/overview`):** Aggregiert die vorberechneten Chat-Blobs in Rust über alle Chats (Nachrichtenanteil, Antwortzeiten, Gesprächsstarts, Netzwerk-Verteilung) und zeigt die Liste aller erfassten Chats.
- **Einmalig erfasst, Cache & Aktualisierung nur bei echter Aktivität (`chats.db`):**
  - Jeder Chat wird einmalig vollständig erfasst (inkl. sanftem Hintergrund-Abgleich nach Serverstart über `stats.startup_loop()` / `auto_schedule`) und sein Ergebnis samt komprimiertem Roh-Blob (`raw`) in `chat_stats_cache` gespeichert. Erneutes Öffnen der Info-Seite oder der Einstellungen liest direkt aus dem Cache, ohne Beeper erneut abzufragen oder neu zu rechnen.
  - Erst wenn eine echte Nachricht gesendet oder empfangen wird (oder manuell auf `↻` getippt wird), wird der Chat wieder aktualisiert – und zwar erst beim nächsten Öffnen (Info-Seite oder Gesamt-Statistik), nicht sofort im Hintergrund.
  - **Gemeinsames Nachladen (`chats/app/history.py`):** Sicherung und Statistik nutzen dieselbe Seiten-Logik (`sync_pages`: erst Neues bis zur Überlappung, dann ab gemerktem Cursor zurück; ist der Cursor ungültig, geht es dort weiter, wo der erste Schritt aufhörte) sowie dieselbe Snap-Erkennung (`is_shaped_snap`) und Zeitumrechnung (`ts`).
  - **Server bleibt flüssig:** Laden aus `chats.db` und Rechnen in Rust laufen in einem eigenen Thread (`asyncio.to_thread`). Während des Erstabgleichs gilt die Gesamt-Statistik 30 s (`OVERVIEW_SYNC_TTL_S`), die Oberfläche fragt dann alle 10 s nach (Info-Seite alle 4 s). Der Live-Abgleich plant die ganze Startseite nur alle 60 s ein (`SCHEDULE_ALL_S`) und holt angepinnte Chats ohne Änderung höchstens alle 20 s frisch (`PIN_RECHECK_S`).
  - Sind Chats bereits gesichert (`kept_msgs`, manuell oder über `auto_keep`), lesen die Statistiken direkt daraus statt Verläufe doppelt zu speichern oder doppelt abzurufen. Andernfalls nutzt der Dienst `chat_msgs` / `chat_stats_sync`. `POST /api/v1/chats/{id}/stats/sync` stößt einen Abgleich manuell an.

