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
- **Pausen statt Wiederholung:** Bremst Instagram („bitte warten“, Rate-Limit), pausiert der Dienst 1–2 Stunden.
- **Nie von selbst neu anmelden:** Die Sitzung samt Gerät liegt in `/data/session.json`. Beim Start (auch nach Update/Neustart)
  wird nur sie weiterbenutzt, ohne Login-Aufruf. Fehlt sie oder beendet Instagram sie (`LoginRequired`/`ChallengeRequired`), steht
  der Dienst auf **„abgemeldet“** und schickt nichts mehr an Instagram, bis du in IDA Chats unter **Einstellungen → Konten & Dienste →
  Instagram → Anmelden** tippst (`POST /api/v1/login`). Das ist der einzige Weg zu einem neuen Login. Dabei bleibt das „Gerät“ (uuids)
  gleich. Story-Antworten und Likes melden sich ebenfalls nie neu an.
- **VPN nach Hause:** Unter Einstellungen → Instagram → **VPN nach Hause** lässt sich ein WireGuard-Profil (`.conf`) hochladen,
  z. B. aus der FRITZ!Box (Internet → Freigaben → VPN (WireGuard) → Gerät hinzufügen, **„Internet über VPN“** an). Der Dienst startet
  damit [wireproxy](https://github.com/whyvl/wireproxy) (WireGuard ganz im Programm, ohne Root/NET_ADMIN, nach innen SOCKS5 auf
  `127.0.0.1:25344`) und schickt alles an Instagram samt Downloads darüber (`socks5h`, auch DNS durch den Tunnel). Ein neues Profil
  gilt erst, wenn darüber eine Anfrage ins Internet klappt und die IP nicht die des Servers ist. **Kill-Switch:** Ist ein Profil
  gesetzt und der Tunnel steht nicht, heißt es „vpn getrennt“ und es geht nichts direkt raus (alle 10–15 Min. neuer Versuch).
  Das Profil liegt nur in `/data/wg.conf` (0600), nach außen gehen nur Endpunkt, Adresse und Ausgangs-IP. DNS-Namen im Profil
  (FRITZ!Box: `DNS = 192.168.178.1, fritz.box`) werden entfernt, die versteht wireproxy nicht. Reihenfolge beim Einrichten:
  erst Profil, dann anmelden, damit schon der Login von zu Hause kommt.

## Einrichten

1. Mit `docker compose up -d igstories chats` starten, optional das VPN-Profil hochladen.
2. In IDA Chats unter Einstellungen → Konten & Dienste → Instagram auf **Anmelden** tippen und **Benutzername (oder E-Mail) und
   Passwort** eingeben. Der Dienst merkt sie sich in `/data/account.json` (0600, nur im Volume, nie im Repo). Das Passwort geht
   nie zurück an die App und landet in keinem Log. Sie gehen vor `IG_USERNAME`/`IG_PASSWORD` aus der `.env`, die weiter als
   Rückfall gehen. Sind sie gemerkt, reicht später ein Tipp auf „Anmelden“ mit leerem Passwortfeld. Ein **anderes Konto**
   verwirft die gemerkte Sitzung, damit wirklich mit dem neuen angemeldet wird. Gleiches Konto mit neuem Passwort behält sie.
3. Verlangt Instagram beim Login einen Bestätigungscode (Mail/SMS), zeigen die Einstellungen und die Chat-Info
   **Code eingeben**. Der Dienst wartet darauf 15 Minuten.

### Wenn der Login scheitert („App veraltet“)

Instagram lehnt den Passwort-Login über die inoffizielle Schnittstelle immer wieder ab, meist mit „Deine Version von Instagram
ist veraltet“ (instagrapi, Fehler #2971). Oft steckt dahinter eigentlich ein falsches Passwort oder eine Kontobestätigung.
Der Dienst versucht es dann **nicht** wieder, bis du von Hand neu anmeldest, damit das Konto nicht durch viele Fehlversuche auffällt.

Ausweg ohne Passwort-Login: die Sitzung aus dem Browser übernehmen.

1. Am PC auf instagram.com anmelden.
2. Entwicklertools öffnen (F12) → **Anwendung/Application** (Firefox: **Web-Speicher**) → **Cookies** → `https://www.instagram.com`.
3. Den Wert von `sessionid` kopieren (beginnt mit Ziffern, enthält `%3A`).
4. In IDA Chats unter Einstellungen → Instagram → **Anmelden** → „Stattdessen mit Browser-Cookie“ einfügen (geht vor Passwort und `IG_SESSIONID`). Alternativ in
   die `.env` als `IG_SESSIONID=…`. Das gilt dann nur, wenn kein Passwort gesetzt ist, denn beim Anmelden ohne Cookie im Feld geht
   das Passwort vor.

Die Sitzung merkt sich der Dienst in `/data/session.json`. Im Browser danach **nicht** auf „Abmelden“ klicken, das macht die
Sitzung ungültig; den Tab einfach schließen.

## Grenzen

- Ein Instagram-Konto, das inoffizielle Schnittstellen nutzt, kann Instagram jederzeit sperren oder zur Bestätigung zwingen.
  Seltene Abrufe senken das Risiko, ausschließen kann man es nicht.
- Storys, die zwischen zwei Abrufen erscheinen und wieder gelöscht werden, sieht der Dienst nicht.
- Auf Storys antworten oder reagieren geht hier nicht. Dafür „Instagram öffnen“ über den Link in der Karte nutzen.
