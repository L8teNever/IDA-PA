# Instagram-Storys (Dienst `igstories`)

Wie der Status bei WhatsApp: Unter **Filter → Instagram** siehst du alle, die gerade eine Story haben. Die Storys landen **nicht
im Chat**, nur was du im Betrachter **speicherst**. Einen Story-Modus pro Person gibt es nicht mehr (früher Chat-Info →
„Instagram-Storys“ mit Aus/Still/Als neu/Neu mit Push; die Tabelle `ig_watch` bleibt nur liegen).

- **Instagram-Liste** (Filter „Instagram“): alle aus der Story-Leiste der Instagram-App, ungesehene zuerst, darunter „Angesehen“.
  Profilbilder lädt der Dienst einmal herunter. Pro Zeile ein Knopf, der den Chat mit der Person öffnet (wenn es einen gibt).
- **Ring ums Profilbild** in der Chatliste und im Chat-Kopf, solange die Person laut Leiste eine Story hat: bunt = neu, grün = Enge
  Freunde, grau = angesehen (in IDA Chats oder schon in der Instagram-App). Antippen öffnet den Betrachter.
  Angesehen gilt auf allen Geräten: gemerkt in chats.db (`ig_viewed`), abgeglichen beim Öffnen der App und der Instagram-Liste (nicht live).
- **Betrachter:** Balken oben, tippen rechts/links = weiter/zurück, gedrückt halten = Pause, Pause-Knopf oben = bleibt stehen, nach unten wischen = zu. Die Storys
  lädt der Dienst bei jeder Runde vor (alle mit neuer Story in der Leiste), Antippen zeigt sie dann sofort aus dem Gemerkten –
  auch angesehene lassen sich beliebig oft wieder öffnen. Nur wenn die Leiste etwas Neueres kennt als das Vorgeladene, holt er beim
  Antippen genau diese Person (ein `reels_media`, höchstens alle 5 Minuten pro Person, mindestens 8 s Abstand). Videos laufen komplett.
  - **Liken:** echtes Story-Like an Instagram (`story_interactions/send_story_like`), nochmal tippen nimmt es zurück. Beim Liken gilt
    die Story wie in der App als gesehen, sonst zeigt Instagram das Herz nicht. Gemerkt in chats.db (`ig_likes`).
  - **Antworten:** Feld unten, geht als echte Story-Antwort an Instagram (`direct_v2/threads/broadcast/reel_share/`). Bei der Person
    steht sie wie aus der App mit der Story darüber, über Beeper kommt sie dann normal in den Chat. Nur Text, nur solange online.
  - **Speichern** (Lesezeichen oben): legt die Story in den Chat mit der Person – nur in IDA Chats (`ig_saved`), Beeper und
    Instagram merken davon nichts. Darüber steht „📖 Story von …“, bei Enge Freunde grün. Gelöscht/abgelaufen bleibt sie mit
    Hinweis stehen. Nochmal antippen nimmt sie wieder heraus, im Chat geht das auch:
    Story gedrückt halten → „Aus dem Chat entfernen“. Speichern geht nur, wenn es in Beeper einen Instagram-Einzelchat mit der
    Person gibt. Auf eine gespeicherte Story kannst du im Chat antworten und sie liken, solange sie online ist.
  - **Als gesehen markieren** (Auge oben): sagt Instagram ausdrücklich, dass du die Story angeschaut hast (`media_seen`) – die
    Person sieht dich dann bei den Zuschauern, der Ring in der App wird grau. Nur auf Knopfdruck, nur solange sie online ist.
  - **Markierte Personen** (i oben rechts): alle, die auf der Story markiert sind, auch im Bild unsichtbare. Kommt ohne eigene Anfrage
    mit der Story mit (`parse.tags`); Antippen öffnet das Instagram-Profil. Vor dieser Funktion geholte Storys kennen das noch nicht.
- Die Person sieht nicht, dass du die Story angeschaut hast: `story_seen`/`media_seen` nur beim Liken und bei „Als gesehen markieren“.
- Keine Benachrichtigung und nichts ungelesen für neue Storys.

## Aufbau

- **`igstories/`** ist ein eigener Dienst ohne Port nach außen. Er hält den Instagram-Login (instagrapi), ruft die Story-Leiste ab
  und lädt Bilder und Videos sofort herunter, weil die Instagram-Adressen nach Stunden ablaufen. Dazu merkt er sich die Storys in
  `/data/igstories.db`, jede Änderung mit einer fortlaufenden Nummer.
  - `PUT /api/v1/watch`: wen beobachten (Instagram-Benutzernamen) und ob die ganze Story-Leiste gemerkt wird (`tray`)
  - `GET /api/v1/tray`, `GET /api/v1/avatar/{pk}`, `POST /api/v1/user/{user_pk}` (Storys einer Person holen)
  - `GET /api/v1/stories?since=N`: neue und geänderte Storys
  - `GET /api/v1/media/{pk}/image|video`
  - `POST /api/v1/reply`: Antwort auf eine Story (`pk`, `user_pk`, `text`, `kind`)
  - `POST /api/v1/like`: Story liken oder Like zurücknehmen (`pk`, `user_pk`, `on`)
  - `POST /api/v1/seen`: Storys bei Instagram als gesehen markieren (`items`: je `pk`, `user_pk`; höchstens 50)
  - `GET /api/v1/status`, `POST /api/v1/poll`, `POST /api/v1/challenge`
- **`chats/server/src/igstories.rs`** in IDA Chats (Rust):
  - Sagt dem Dienst „Story-Leiste merken, niemanden einzeln beobachten“ (`PUT /api/v1/watch` mit `users: [], tray: true`).
  - Holt alle 60 s Neues und sichert die Dateien als `igstory:<pk>.jpg|.mp4` in chats.db.
  - `GET /api/v1/igstories/tray` (Liste, Ring), `GET /igstories/user/{user_pk}?latest=` (Antippen; ist `latest` schon vorgeladen, ohne Anfrage an den Dienst),
    `POST /igstories/story/{pk}/like|reply|save`, `POST /igstories/seen` (`pks`, höchstens 50; geht an Instagram und gilt auch hier als angesehen).
    Instagram-Benutzername → Chat (`find_chat`): Beeper-Chatliste (`chat_index`), sonst beobachteter Chat (`ig_watch`), sonst Beepers
    Chat-Suche nach Anzeigename und Benutzername (`search_chat`, nur Instagram-Einzelchats mit genau dieser Person, 5 Minuten gemerkt).
    Die Suche geht nur über den Chat-Titel: archivierte Chats und solche mit verziertem Namen (z. B. 𝐒𝐨𝐟𝐢𝐚) findet Beeper teils nicht.
  - Mischt nur gespeicherte Storys in den Verlauf (`inject`, nur auf der passenden Seite).
  - Meldet neue Storys über SSE als `igtray` (`announce`), ohne Push.
  - Storys landen nicht in Statistik oder Sicherung, weil sie erst nach `shape_messages` dazukommen.
- Die Benutzernamen liefert Beeper: `GET /v1/chats/{id}` → `participants[].username`.

## Wie ein Mensch

- **Seltene Abrufe:** Die Story-Leiste wird zufällig alle 15–25 Minuten abgerufen (`IG_POLL_MIN_S`/`IG_POLL_MAX_S`), nachts
  (0–7 Uhr) dreimal seltener. Zwischen den Anfragen liegen zufällige Pausen.
- **Anfragen pro Runde:** die Leiste (wie das Öffnen der App) und, nur wenn nötig, gebündelte `reels_media` (bis zu 20 Personen je
  Anfrage, wie das Vorladen der App) für alle mit neuer Story in der Leiste und für beobachtete Personen mit laufenden Storys
  (Prüfung auf „gelöscht“). Ohne Neues nur die Leiste. Gesehen wird dabei nichts markiert.
- **Ohne Einrichtung keine Anfrage:** Erst wenn IDA Chats die Story-Leiste anfordert, geht etwas an Instagram.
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
3. Verlangt Instagram beim Login einen Bestätigungscode (Mail/SMS), zeigen die Einstellungen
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
