# Instagram-Storys im Chat (Dienst `igstories`)

Für einzelne Instagram-Chats eingeschaltet, erscheint jede neue Story der Person **im Chat mit ihr**, als hätte sie das Bild oder
Video geschickt. Das passiert nur in IDA Chats, Beeper und Instagram bleiben unberührt.

- Darüber steht „📖 Story von …“. Bei Enge-Freunde-Storys kommen ein grünes Abzeichen „Enge Freunde“ und ein grüner Rand dazu.
- Videos laufen komplett im Chat.
- Wird eine Story gelöscht, bleibt sie mit „Story gelöscht“ stehen. Nach 24 Stunden heißt es „Abgelaufen“.
- Die Person sieht nicht, dass du die Story angeschaut hast: `story_seen` und `media_seen` werden nur beim Liken aufgerufen (siehe unten).
- **Liken:** Herz an der Story-Karte im Chat oder unten im Story-Betrachter. Geht als echtes Story-Like an Instagram
  (`story_interactions/send_story_like`), nochmal tippen nimmt es zurück. Beim Liken gilt die Story wie in der App als gesehen, sonst
  zeigt Instagram das Herz nicht. Gemerkt wird es in chats.db (`ig_likes`) und im Verlauf als `story.liked`.
- **Ring in der Chatliste:** Hat jemand, den du eingeschaltet hast (egal welcher Modus), gerade eine Story online, hat sein Profilbild
  einen Ring wie bei Instagram: bunt = noch nicht angesehen, grün = Enge Freunde dabei, grau = alles gesehen (merkt sich das Gerät).
  Ring antippen öffnet den Story-Betrachter: Balken oben, tippen rechts/links = weiter/zurück, gedrückt halten = Pause, nach unten
  wischen = zu, unten ein Feld zum Antworten. Daten: `GET /api/v1/chats/{id}/igstories/live`, in der Chatliste `ig: {pks, close}`.
- **Antworten:** Auf eine laufende Story antwortest du wie auf jede Nachricht (Wischen, Antworten-Knopf oder Menü). Die Antwort geht
  über den Dienst als echte Story-Antwort an Instagram (`direct_v2/threads/broadcast/reel_share/`). Bei der Person steht sie also
  wie aus der App mit der Story darüber, und über Beeper kommt sie dann normal in den Chat. Geht nur mit Text und nur, solange die
  Story online ist. Dass du antwortest, zeigt natürlich, dass du die Story gesehen hast.

## Einschalten (pro Person)

Chat-Info eines Instagram-Einzelchats → **Instagram-Storys**. Bei zusammengeführten Chats steht dort jeder Instagram-Chat aus der
Gruppe einzeln. Standard ist **Aus**.

| Modus | Verhalten |
|---|---|
| Aus | Keine Storys |
| Still | Storys erscheinen im Chat, der Chat wird aber nicht ungelesen |
| Als neu | Chat wird ungelesen und rutscht nach oben, Vorschau „📖 Story“, keine Benachrichtigung |
| Neu mit Push | Wie „Als neu“, zusätzlich Benachrichtigung aufs Handy („📖 Neue Story“ bzw. „💚 Neue Story (Enge Freunde)“). Stummgeschaltete Chats bleiben still |

Storys, die beim Einschalten schon laufen, erscheinen im Chat, zählen aber nicht als neu. Beim Öffnen des Chats (gelesen) zählen
neue Storys nicht mehr als ungelesen.

## Aufbau

- **`igstories/`** ist ein eigener Dienst ohne Port nach außen. Er hält den Instagram-Login (instagrapi), ruft die Story-Leiste ab
  und lädt Bilder und Videos sofort herunter, weil die Instagram-Adressen nach Stunden ablaufen. Dazu merkt er sich die Storys in
  `/data/igstories.db`, jede Änderung mit einer fortlaufenden Nummer.
  - `PUT /api/v1/watch`: wen beobachten (Instagram-Benutzernamen)
  - `GET /api/v1/stories?since=N`: neue und geänderte Storys
  - `GET /api/v1/media/{pk}/image|video`
  - `POST /api/v1/reply`: Antwort auf eine Story (`pk`, `user_pk`, `text`, `kind`)
  - `POST /api/v1/like`: Story liken oder Like zurücknehmen (`pk`, `user_pk`, `on`)
  - `GET /api/v1/status`, `POST /api/v1/poll`, `POST /api/v1/challenge`
- **`chats/app/igstories.py`** in IDA Chats:
  - Speichert den Modus pro Chat (`ig_watch`) und schickt die Beobachtungsliste an den Dienst.
  - Holt alle 60 s Neues und sichert die Dateien als `igstory:<pk>.jpg|.mp4` in chats.db.
  - Mischt die Storys in den Verlauf (`inject`, nur auf der passenden Seite) und zählt sie in der Chatliste als ungelesen (`apply_list`).
  - Meldet neue Storys über SSE und Push (`announce`).
  - Storys landen nicht in Statistik oder Sicherung, weil sie erst nach `shape_messages` dazukommen.
- Die Benutzernamen liefert Beeper: `GET /v1/chats/{id}` → `participants[].username`.

## Wie ein Mensch

- **Seltene Abrufe:** Die Story-Leiste wird zufällig alle 15–25 Minuten abgerufen (`IG_POLL_MIN_S`/`IG_POLL_MAX_S`), nachts
  (0–7 Uhr) dreimal seltener. Zwischen den Anfragen liegen zufällige Pausen.
- **Zwei Anfragen pro Runde:** die Leiste (wie das Öffnen der App) und, nur wenn nötig, ein gebündeltes `reels_media` für die
  beobachteten Personen. Das läuft nur bei Personen mit neuer Story oder mit laufenden Storys, die auf „gelöscht“ geprüft werden.
- **Keine Anfrage ohne Beobachtete:** Solange niemand eingeschaltet ist, geht nichts an Instagram, auch kein Login.
- **Pausen statt Wiederholung:** Bremst Instagram („bitte warten“, Rate-Limit), pausiert der Dienst 1–2 Stunden. Muss er sich neu
  anmelden, wartet er eine Stunde, statt es gleich wieder zu versuchen.
- **Gemerkte Sitzung:** Die Sitzung samt Gerät liegt in `/data/session.json`. Nach dem ersten Login meldet sich der Dienst nicht neu
  an, er nutzt die Sitzung weiter.

## Einrichten

1. In die `.env` des Stacks schreiben (nie ins Repo):

   ```
   IG_USERNAME=…
   IG_PASSWORD=…
   ```

2. Mit `docker compose up -d igstories chats` starten. Der Login passiert erst, wenn die erste Person eingeschaltet wird.
3. Verlangt Instagram beim ersten Login vom Server aus einen Bestätigungscode (Mail/SMS), zeigt die Chat-Info
   „Instagram will einen Bestätigungscode“ mit **Code eingeben**. Der Dienst wartet darauf 15 Minuten.

### Wenn der Login scheitert („App veraltet“)

Instagram lehnt den Passwort-Login über die inoffizielle Schnittstelle immer wieder ab, meist mit „Deine Version von Instagram
ist veraltet“ (instagrapi, Fehler #2971). Oft steckt dahinter eigentlich ein falsches Passwort oder eine Kontobestätigung.
Der Dienst versucht es dann **nicht** wieder, bis er neu gestartet wird, damit das Konto nicht durch viele Fehlversuche auffällt.

Ausweg ohne Passwort-Login: die Sitzung aus dem Browser übernehmen.

1. Am PC auf instagram.com anmelden.
2. Entwicklertools öffnen (F12) → **Anwendung/Application** (Firefox: **Web-Speicher**) → **Cookies** → `https://www.instagram.com`.
3. Den Wert von `sessionid` kopieren (beginnt mit Ziffern, enthält `%3A`).
4. In die `.env`: `IG_SESSIONID=…` (Passwort darf stehen bleiben), dann `docker compose up -d igstories`.

Die Sitzung merkt sich der Dienst in `/data/session.json`. Im Browser danach **nicht** auf „Abmelden“ klicken, das macht die
Sitzung ungültig; den Tab einfach schließen.

## Grenzen

- Ein Instagram-Konto, das inoffizielle Schnittstellen nutzt, kann Instagram jederzeit sperren oder zur Bestätigung zwingen.
  Seltene Abrufe senken das Risiko, ausschließen kann man es nicht.
- Storys, die zwischen zwei Abrufen erscheinen und wieder gelöscht werden, sieht der Dienst nicht.
- Auf Storys antworten oder reagieren geht hier nicht. Dafür „Instagram öffnen“ über den Link in der Karte nutzen.
