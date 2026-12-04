# Stella – Live-Sprache in IDA

Stella ist der Agent für Gespräche. Gesprochen wird mit **Gemini Live** oder mit der **eigenen Kette** (Cloudflare → Claude → Piper,
siehe unten; umschalten unter Einstellungen → Stella), und zwar an zwei Stellen:

- **Live-Knopf in der IDA-App** (im Eingabefeld, wo früher das Mikrofon war). Du redest direkt mit Stella, ohne Anruf.
- **Telefon über Telnyx:** Stella ruft an (`stella_call`), oder du rufst sie an.

Nur das Gespräch selbst läuft über Gemini (`GEMINI_API_KEY`). Alles Geschriebene läuft über das Modell, das beim Agenten
Stella ausgewählt ist: der Text-Chat mit Stella und die Auswertung nach dem Gespräch (Zusammenfassung, Gedächtnis, Aufgaben an Ida).

## Aufbau

```
Browser ──(Ticket von IDA)──► voice:/live ─┐
Telnyx ──► voice:/telnyx/webhook + /media ──┼─► Gemini Live (WebSocket)
                                            │
                     voice ──intern──► app:/api/v1/voice/internal/*  (Kontext, Tools, Ergebnis)
```

- **Container `voice`:** gleiches Image wie IDA, eigener Prozess (`uvicorn app.voice.main:app`). Code: `backend/app/voice/`.
  Er hat keine eigenen Daten. Updates der App unterbrechen deshalb kein Gespräch, und Watchtower aktualisiert ihn nur,
  wenn gerade niemand spricht (Hook `python -m app.voice.idle`, Exit 75 = später).
- **IDA-Seite:** `backend/app/services/voice_bridge.py` und `backend/app/api/voice.py`. Die Gespräche stehen in der Tabelle
  `voice_calls`, die Mitschrift wird ein Chat des Agenten Stella.
- **Ida löst Anrufe aus** mit den internen Tools `stella_call`, `stella_call_status`, `stella_busy` und `stella_recent_calls`
  (Datei `services/mcp/voice_tools.py`). Diese Tools sehen nur Ida und Stella.

## Zwei Modi: entschieden nur über die Nummer

| Wer ist dran? | Kontext | Tools |
|---|---|---|
| **Du**: Live-Knopf in der App, Stella ruft `STELLA_OWNER_NUMBER` an, oder du rufst von dieser Nummer an | Profil von Stella, Gedächtnis, Wiki-Kern, Uhrzeit | ja (siehe unten) |
| **Jemand anderes** (nur, wenn Ida eine andere Nummer anrufen lässt) | nur Profil und Auftrag | **keine** |

- **Eingehende Anrufe von fremden Nummern** nimmt Stella gar nicht an. Sie werden als `rejected` vermerkt.
- **Nach Gesprächen mit Fremden** läuft keine Auswertung mit Tools. Es gibt nur die Mitschrift und einen Hinweis an dich.
  Was ein Fremder sagt, kann also keinen Agenten zu einer Aktion bringen.
- **Die Anrufernummer lässt sich fälschen** (Caller-ID-Spoofing). Das ist bewusst in Kauf genommen. Abgefedert wird es
  dadurch, dass Schreib-Aktionen dein Ja brauchen und SSH und Cloudflare gesperrt sind.

## Tools im Gespräch

- **Was Stella nutzen darf:** die internen Tools von IDA mit den Rechten eines normalen Laufs von Stella (Gedächtnis,
  Wiki, Kalender, Erinnerungen, Tracker, `agent_delegate` an Ida usw.). Dazu alle MCP-Connectoren, die **Ida oder Stella**
  freigegeben sind. Stella kann also, was Ida kann.
- **Direkt angeboten** wird nur ein Kernsatz (`VOICE_CORE_TOOLS`). Alle anderen erreicht Gemini über `tool_suchen` und
  `tool_ausfuehren`, denn mehr als 200 Tools auf einmal machen Gemini Live langsam und ungenau.
- **Eigenes Wissen:** `wissen_suchen` durchsucht Gedächtnis und Wiki (`memory/`, `privat/`) in einem Schritt und liefert
  die Inhalte gleich mit. Stella fragt dafür nicht Ida und nicht den Nutzer. Beim Anruf bekommt sie außerdem deutlich mehr
  Gedächtnis mit als ein normaler Lauf, weil es da noch keine Frage gibt, nach der man auswählen könnte.
- **Ida im Gespräch:** `ida_fragen` kommt sofort zurück, Ida arbeitet im Hintergrund und Stella redet normal weiter. Der
  Voice-Container holt die Antwort mit `ida_warten` ab, zeigt sie gleich im Chat und gibt sie Gemini in der nächsten Sprechpause.
  Der Aufruf darf nicht auf Ida warten: Redet der Nutzer weiter, bricht Gemini offene Tool-Aufrufe ab und die Antwort ginge
  verloren. Aufträge laufen nacheinander. Ist das Gespräch vorbei, kommt die Antwort als Nachricht.
  Bleibt Stella nach `ida_fragen` still, wird sie nach 3,5 s angestoßen weiterzureden.
- **Gespräch weiterführen (Live-App):** Der Knopf holt über `/pwa/recent` die letzten eigenen Gespräche (`internal/recent`).
  Antippen startet `/live?…&resume=<id>`, IDA hängt den alten Verlauf an den Kontext und Stella knüpft kurz daran an.
- **Lesen geht sofort.** Für Schreib-Aktionen (alles, was laut Name nicht nur liest) gilt `bestaetigt=true`. Ohne diesen
  Wert führt IDA nichts aus und sagt Gemini, dass es erst nachfragen soll. Ausgenommen sind `memory_save` („merk dir …“)
  und `tracker_check`.
- **Nie erlaubt** sind Tools aus `VOICE_DENY_TOOLS` (Standard: SSH, Cloudflare, Code, `stella_*`, Agenten und Skills
  verwalten, Löschen von Routinen, Trackern und Gedächtnis).

## Einrichten

1. **`.env` ausfüllen:** `VOICE_SECRET` (`openssl rand -hex 32`), `VOICE_PUBLIC_URL`, `GEMINI_API_KEY`, `STELLA_OWNER_NUMBER`.
   Fürs Telefon zusätzlich `TELNYX_API_KEY`, `TELNYX_CONNECTION_ID`, `TELNYX_FROM_NUMBER` und `TELNYX_PUBLIC_KEY`.
2. **Cloudflare-Tunnel:** `voice.example.com` auf `http://<server>:8086` leiten. Davor darf **kein Cloudflare Access**
   stehen, weil Telnyx und der Browser-WebSocket hin müssen. Geschützt ist der Dienst trotzdem:
   - Webhooks nur mit gültiger Ed25519-Signatur,
   - Media-Streams nur mit einem Schlüssel pro Anruf,
   - `/live` nur mit einem Ticket von IDA (eine Minute gültig, nur einmal nutzbar),
   - `/internal/*` nur mit `VOICE_SECRET`.
3. **Telnyx (Mission Control):** Die Webhook-URL der Call-Control-App auf `https://voice.example.com/telnyx/webhook` stellen.
   Der alte Pfad `/webhooks/telnyx` geht auch. Wer vom alten Stella umzieht, lässt die URL also, wie sie ist, und legt
   `VOICE_PORT` auf den alten Port, zum Beispiel `10.7.0.1:7878`.
4. **Starten:** `docker compose up -d`. In der App erscheint der Live-Knopf, sobald `VOICE_SECRET` und `VOICE_PUBLIC_URL`
   gesetzt sind.
5. **Altes Stella abschalten:** den alten Container stoppen und die `stella_*`-Tools im Connector `ida_1` ausschalten,
   damit Ida die neuen internen Tools nimmt. Danach das alte Stella-Repo archivieren.

## Lautsprecher (ida-speaker)

[ida-speaker](https://github.com/L8teNever/ida-speaker) ist ein Raspberry Pi mit Mikrofon und Lautsprecher, der auf ein
Wort wie „Stella“ hört und dann ein Live-Gespräch öffnet (Modus `speaker`: kurze gesprochene Antworten, kein Bildschirm).

1. In der `.env` von IDA und voice `VOICE_DEVICES=wohnzimmer` setzen (mehrere mit Komma), dann `docker compose up -d`.
2. Schlüssel holen: angemeldet `GET /api/v1/voice/devices` öffnen. Der Schlüssel hängt nur am Namen.
3. Auf der Einstellungsseite des Pi Adresse des voice-Dienstes (intern über Cloudflare WARP, z. B. `http://<server>:8086`),
   Gerätename und Schlüssel eintragen.
4. Gerät sperren: den Namen aus `VOICE_DEVICES` streichen.

Der Pi holt sich mit `POST /device/ticket` (`x-device-name`, `x-device-key`) ein Ticket und verbindet sich mit
`/live?ticket=…&mode=speaker`.

Im Body des Tickets kann der Pi `{"prompt": …, "smart_home": true}` mitschicken. Beides gilt nur für das Gespräch zu genau
diesem Ticket, zusätzlich zu den normalen Regeln:
- Der Prompt kommt als eigener Block („Anweisungen für diesen Lautsprecher“) in den Kontext, höchstens 4000 Zeichen.
- Mit `smart_home` stehen die `homeassistant_*`-Tools direkt bereit. An, aus und umschalten laufen ohne Nachfrage
  (`SPEAKER_FREE` in `services/voice_bridge.py`).

App, Tasks-App und Telefon bekommen davon nie etwas.

## Eigene Kette statt Gemini Live

Unter **Einstellungen → Stella** wählst du den Modus. *Gemini Live* (Standard) macht alles in einem, ist am schnellsten, kostet aber
Google-Guthaben – auch für jede Sekunde Stille, solange das Gespräch offen ist, und bei jedem Zug den ganzen Kontext samt Tools neu.
Die **eigene Kette** zahlt nur für Gesagtes:

```
Mikro ─► VAD (wie bisher) ─► nach VOICE_PIPELINE_PAUSE_MS Stille: Cloudflare Workers AI (Sprache → Text)
      ─► app:/api/v1/voice/internal/brain/turn ─► Claude (ein offener CLI-Prozess pro Gespräch, Tools über /mcp/voice/<token>)
      ─► jeder fertige Satz ─► piper:/api/v1/tts ─► 24 kHz PCM an Browser/Telefon
```

- **Zuhören:** Cloudflare Workers AI, Modell wählbar: *Whisper large-v3-turbo* (Standard, ~47 Neurons/Min., also rund 210 Gratis-Minuten
  am Tag bei 10.000 freien Neurons), *Deepgram Nova-3* (~473/Min.) oder das ältere *Whisper*. Nötig in der `.env`: `CLOUDFLARE_AI_ACCOUNT_ID`
  und `CLOUDFLARE_AI_TOKEN` (API-Token mit dem Recht **Workers AI**; ohne diese gelten `CLOUDFLARE_ACCOUNT_ID`/`CLOUDFLARE_API_TOKEN`).
  Alternativ **Google Speech-to-Text** (Modell `GOOGLE_STT_MODEL`, Standard `latest_short`; 60 Min./Monat frei, dann ~1,6 ct/Min.):
  `GOOGLE_STT_API_KEY` = API-Schlüssel eines Google-Cloud-Projekts mit Zahlungsmethode und aktivierter „Cloud Speech-to-Text API“
  (leer = `GEMINI_API_KEY`, klappt nur, wenn dort die Speech-API freigeschaltet ist). Eine Anfrage pro Satz, kein Streaming.
  Typische Whisper-Erfindungen bei Rauschen („Untertitel der Amara.org-Community“) werden verworfen, Geräusche unter 0,3 s gar nicht geschickt.
- **Antworten:** ein Claude-Modell der Accounts, Standard Haiku. Pro Gespräch startet IDA **einen** Claude-Prozess
  (`runner.Conversation`, `--input-format stream-json`), der bis zum Ende offen bleibt – kein Neustart pro Satz. Er bekommt dieselben
  Tools wie Gemini (inkl. `ida_fragen`, `wissen_suchen`, Bestätigungsregel) plus `auflegen`. Code: `services/voice_brain.py`,
  MCP-Seite `voice_bridge.mcp_handle`. Ein Prozess, der `VOICE_BRAIN_IDLE_MIN` nichts tut, wird beendet.
- **Sprechen:** Piper im Stack (Dienst `piper`, siehe [PIPER.md](PIPER.md)), Stimme und Tempo in den Einstellungen mit Hörprobe.
  Standard `de_DE-thorsten-high` (männlich; deutsche Frauenstimmen gibt es bei Piper nur in einfacher Qualität, z. B. `kerstin`).
- **Dazwischenreden:** Fängt der Nutzer an zu sprechen, verstummt Stella sofort, der Rest der Antwort wird verworfen, und Claude
  erfährt beim nächsten Satz, bis wohin sie gekommen war.
- **Grenzen:** Antworten kommen spürbar später als bei Gemini (Erkennung + erster Satz von Claude + Piper, grob 2–4 s). Fehlt der
  Cloudflare-Zugang oder Piper, bricht das Gespräch mit einem klaren Hinweis ab; ist IDA nicht erreichbar, läuft es wie bisher über Gemini.
  Nova-3 über die REST-Schnittstelle ist nicht gegen den echten Dienst getestet.

## Schnelle Kette (aus Test Voice)

Dritter Modus unter **Einstellungen → Stella → Schnell**, übernommen aus dem Testprojekt *Test Voice* (Repo `L8teNever/Test-voice`).
Ziel: Antwort fast so schnell wie Gemini, aber nur Gesagtes kostet.

```
Mikro ─► VAD ─► nach VOICE_FAST_PAUSE_MS: smart-turn-v2 (Cloudflare) prüft am Tonfall, ob der Satz fertig ist
      │            (klingt er unfertig, gilt er erst nach VOICE_FAST_FALLBACK_MS als fertig)
      │            gleichzeitig läuft schon Whisper (Cloudflare) – wie in Test Voice, spart rund 1 s
      ─► Claude (Standard: das Modell der eigenen Kette, meist Haiku) oder ein Workers-AI-Modell
      ─► jeder fertige Satz ─► Piper ─► 24 kHz PCM
```

- **Code:** `voice/fast.py` (`FastSession` = `PipelineSession` mit smart-turn; Gehirn `ClaudeBrain` wie die eigene Kette
  oder `WorkersBrain` über /ai/v1/chat/completions), `speech.turn_complete`,
  in IDA `voice_bridge._fast_tools`. Hören, Piper, Dazwischenreden, Floskeln und Idas Antworten kommen unverändert aus `pipeline.py`.
- **Was das Modell selbst kann:** Mails lesen (`google_mails_suchen`, `google_mail_lesen`), Termine (`calendar_day_brief`,
  `calendar_events`, `google_termine_liste`), Smart Home (`homeassistant_einschalten/ausschalten/umschalten` **ohne Nachfrage**,
  `homeassistant_zustand_lesen`, `homeassistant_zustaende_liste`), `wissen_suchen`, `auflegen`; am Lautsprecher zusätzlich Musik und Timer.
  Lichter, Schalter und Ventilatoren (Name = entity_id) holt IDA beim Start einmal in den Prompt, „Licht an“ geht so in einem Schritt.
- **Alles andere** gibt es jedes Mal mit `ida_fragen` an Ida (Nachrichten, Mails schreiben, Termine anlegen, Schule, Recherche …).
  Ida arbeitet im Hintergrund, ihre Antwort kommt wie bei den anderen Modi von selbst ins Gespräch.
- **Gehirn (Standard Claude):** Claude sieht über `/mcp/voice/<token>` nur die schnellen Tools oben. Gemessen (23.11.2026): Haiku
  ~0,9 s bis zum ersten Wort – der Großteil der Wartezeit sind Pause und Erkennen, nicht das Modell. Darum ist Haiku Standard.
- **Lampenfarbe und Helligkeit** schaltet Stella selbst (`licht_einstellen`, fest auf `light.turn_on`), ohne Ida.
- **Schweigen am Lautsprecher:** Zu bloßem Schalten und zu `ida_fragen` sagt sie nichts. Das regelt `voice_brain.Hush`, weil sich die Modelle
  nicht an den Prompt halten. Fehler, Rückfragen und Antworten auf Fragen spricht sie weiter.
- **Ausreden lassen:** Klingt der Satz unfertig, gilt er erst nach 1,8 s Stille (`VOICE_FAST_FALLBACK_MS`). Redet der Nutzer weiter, während sie
  denkt, legt sie nicht auf und bekommt beide Teile zusammen. War es nur ein Geräusch, gilt ihre Antwort.
- **Idas Antwort:** Im Befehls-Modus bleibt die Leitung bis zu 50 s dafür offen, danach kommt sie als Nachricht.
- **Workers AI (wählbar):** phonellm ~0,3–0,5 s, grob 25 Neurons pro Satz; Llama 4 Scout und Llama 3.3 70B langsamer und teurer.
  Im Test hat phonellm bei Schule, Uhrzeit und „Merken“ Antworten erfunden statt Ida zu fragen – nur zum Ausprobieren.
- **Prompt klein:** nur Persona, Gedächtnis (15 Einträge, 2.500 Zeichen), Sprech-Regeln, kein Wiki und keine Liste aller Apps.
- **Lautsprecher:** Der Pi schickt nur rohes Mikro, das Satzende erkennt der Server. Server-VAD hier mit kurzer Stille
  (`VOICE_FAST_VAD_SILENCE_MS`, 200 ms statt 500), dann smart-turn. Statt einer Begrüßung über Claude kommt sofort ein „Ja?“ aus dem
  Floskel-Vorrat, Claude wird parallel mit einem Probe-Zug aufgewärmt. Die Home-Assistant-Geräteliste liegt 10 Minuten im
  Zwischenspeicher, damit der Start nicht auf HA wartet.
- **Erkennen** geht hier nur über Cloudflare (smart-turn braucht es ohnehin); ist Google gewählt, nimmt die schnelle Kette Whisper.
- **Grenzen:** Wird ein Workers-Modell bei Cloudflare abgeschaltet (wie qwen3 am 20.11.2026), sagt Stella „Ich komme gerade nicht an mein Gehirn“: dann in
  den Einstellungen ein anderes wählen.

## Feineinstellungen (`.env` & App)

- `VOICE_FAST_PAUSE_MS` (250), `VOICE_FAST_FALLBACK_MS` (1200), `VOICE_FAST_TURN_THRESHOLD` (0.5), `VOICE_FAST_MAX_TOKENS` (220): schnelle Kette, siehe oben.
- `VOICE_PIPELINE_PAUSE_MS` (700): so lange Stille, bis ein Satz in der eigenen Kette als fertig gilt. `VOICE_BRAIN_IDLE_MIN` (20).
- **Stimme auswählen:** Direkt in der App unter **Einstellungen → Stella** (oder bei Agent Stella). Dort können alle 21 Gemini-Stimmen mit Audiobeispielen probegehört und ausgewählt werden. Änderungen greifen sofort ohne Neustart.
- Die Stimme wird nur in den Einstellungen (Stella-Stimme) gewählt, nicht in der `.env`; ohne Auswahl gilt `Aoede`.
- `GEMINI_LIVE_MODEL` und `GEMINI_LIVE_FALLBACKS`: Die Fallbacks werden nur beim Verbindungsaufbau versucht.
- `VOICE_PHONE_VAD`, `VOICE_VAD_RMS`, `VOICE_VAD_SILENCE_MS`, `VOICE_VAD_MIN_SPEECH_MS`: die eigene Sprach-Erkennung am
  Telefon gegen Auto- und Motorgeräusche (aus dem alten Stella).
- `VOICE_GREETING_BARGE_IN_S`: Wie lange Geräusche auf der Leitung die erste Begrüßung nicht unterbrechen dürfen.
- `VOICE_ECHO_RMS_FACTOR`: Echo-Sperre, solange Stella noch zu hören ist.
- `VOICE_MAX_CALL_MIN`: Nach so vielen Minuten legt Stella spätestens auf.
