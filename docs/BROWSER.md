# Browser für die Agenten

Alle Agenten (Chats, Routinen, Code-Threads) können Webseiten ansehen und bedienen: klicken, tippen, Formulare, ziehen, Tasten, Videos, Tabs, Konsole.
Der Browser läuft bei Cloudflare ([Browser Run](https://developers.cloudflare.com/browser-run/)), nicht auf dem Server. Stella hat ihn im Gespräch nicht.

## Einrichten

`CLOUDFLARE_ACCOUNT_ID` und `CLOUDFLARE_API_TOKEN` in der `.env`, der Token braucht das Recht **Browser Rendering – Edit**
(oder ein eigener Token in `CLOUDFLARE_BROWSER_TOKEN`). Ohne Token gibt es die Tools nicht.

## Modi

| `modus` | Browser | Kann | Kosten | Schließt ohne Nutzung nach |
|---|---|---|---|---|
| `schnell` (Standard) | Kitesurf | Lesen, Klicken, Formulare, Screenshots; keine Videos, kein WebGL, kein `confirm()`, keine Tabs | kostenlos (Beta) | 10 Minuten |
| `voll` | Chromium | alles, auch Videos und Spiele | Browserzeit des Kontos (Workers Free: 10 Minuten am Tag) | 2 Minuten |

Kommt `schnell` mit einer Seite nicht zurecht, öffnet IDA sie von selbst mit `voll`.

## Tools

- `browser_oeffnen`: Seite öffnen (`geraet`: desktop oder handy). Liefert Text, bedienbare Elemente mit Nummern und einen Screenshot.
- `browser_aktion`: eine oder mehrere Aktionen nacheinander (klick, tippen, taste, waehlen, ziehen, scrollen, warten, video, tab, dialog …).
- `browser_ansehen`: jetziger Stand; mit `bilder` mehrere Screenshots nacheinander (Videos, Animationen).
- `browser_js`, `browser_konsole`: Skript ausführen, Fehler der Seite lesen.
- `browser_zeigen`: Screenshot für den Nutzer im Chat.
- `browser_schliessen`.

## Apps aus der Sandbox testen

In Code-Threads ist `http://localhost:PORT` die Sandbox des Threads, auch über mehrere Ports (Frontend und API). Nichts davon wird öffentlich:
Der Browser ruft `https://p<PORT>.sandbox.test` auf, einen Namen, den es im Internet nicht gibt. IDA fängt diese Anfragen ab und führt sie über
den Sandbox-Dienst (`POST /sandbox/{thread}/http`) im Container aus. Fremde Webseiten im selben Browser dürfen das nicht nutzen.

Grenzen: keine WebSockets (Vite-HMR, Live-Verbindungen), Antworten kommen erst, wenn sie fertig sind (kein Streaming), höchstens 10 MB je Antwort und 1 MB je Anfrage.

## Eigene Seiten hinter Cloudflare Access

Ida und die Code-Threads öffnen freigegebene Seiten angemeldet, z. B. um dort Fehler zu suchen. Andere Agenten nicht.

- IDA hat das Service-Token „IDA Browser“ (`/data/browser-access.json`, gültig 1 Jahr). Es bleibt auf dem Server, der Browser bekommt nur das Anmelde-Cookie der Seite.
- Freigegeben ist jede Access-App mit einer Service-Auth-Regel für dieses Token. Weitere Seiten im Container `app`:
  `python -m app.services.browser.access neu.example.com`. Wegnehmen: die Regel „IDA Browser“ in Zero Trust bei der App löschen (IDA merkt es nach 5 Minuten).
- Token abgelaufen: in Zero Trust löschen und den Befehl mit allen Seiten noch einmal ausführen.
- **Nur ansehen** ist Standard: IDA weist alles außer GET ab. `aendern` erlaubt mehr; in Code-Threads ohne Vollzugriff fragt das vorher nach, in Routinen geht es nie.
  WebSockets prüft IDA nicht.
- Bewusst nicht freigegeben: `dashboard`, `server` und `health`. Dort gibt es Terminals und volle Kontrolle über Server und Geräte, an den Freigaben der `server_*`- und `geraet_*`-Tools vorbei.

## Grenzen

- Manche Seiten sperren Browser aus Rechenzentren. YouTube öffnet, spielt Videos aber meist nicht ab. Solche Sperren umgeht IDA nicht.
- Anmeldungen gelten nur, bis der Browser schließt. Dateien hochladen geht nicht.
- Interne Adressen des Servers sind nicht erreichbar.

Code: `backend/app/services/browser/` (Verbindung, Sitzung, Skript in der Seite), `backend/app/services/mcp/browser_tools.py` (Tools).
