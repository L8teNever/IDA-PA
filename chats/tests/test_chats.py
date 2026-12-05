"""IDA Chats: Liste, Nachrichten, Senden/Antworten, Bilder, Sprachnachricht, live, Oberfläche."""
import base64
import threading
import time

import pytest

API = "/api/v1"


def test_liste(client, fake):
    d = client.get(f"{API}/chats", params={"q": "lu"}).json()
    assert d["next"] == "abc"
    assert d["edge"] == "2026-11-12T10:35:40.548Z"   # bis hierher hat Beeper geliefert (vor dem Umsortieren) – die App lädt ab da nach
    a, b = d["items"]
    assert (a["id"], a["title"], a["network"], a["unread"], a["type"]) == ("1", "Luka", "snapchat", 0, "single")
    assert (b["network"], b["unread"], b["muted"], b["type"]) == ("matrix", 4, True, "group")
    assert fake.last("search_chats")["query"] == "lu" and fake.last("search_chats")["inbox"] == "primary"


def test_nachrichten(client, fake):
    d = client.get(f"{API}/chats/1/messages").json()
    assert [m["id"] for m in d["items"]] == ["8", "9"] and d["more"] and d["oldest"] == "8"   # alt → neu
    v = d["items"][1]
    assert v["reply_to"] == "8" and v["files"][0]["kind"] == "audio" and v["files"][0]["duration"] == 12
    assert v["files"][0]["transcript"] == "Hallo Mama" and "encryptedFileInfoJSON" in v["files"][0]["src"]
    assert v["reactions"] == [{"key": "👍", "n": 2, "mine": True}]
    assert d["items"][0]["files"][0]["kind"] == "image"
    # Lesebestätigung: nur bei meinen Nachrichten, ohne mich selbst, mit Namen wo bekannt
    assert d["items"][0]["read_by"] == [{"id": "@luka:x", "name": "Luka", "at": "2026-11-12T10:39:30Z"}, {"id": "@anna:x", "name": "", "at": "2026-11-12T10:39:45Z"}]
    assert d["items"][1]["read_by"] == []
    assert fake.last("rest_messages") == {}   # schneller Weg über die REST-API
    client.get(f"{API}/chats/1/messages", params={"cursor": "8"})
    assert fake.last("rest_messages") == {"cursor": "8", "direction": "before"}
    n = len(fake.calls)
    client.get(f"{API}/chats/1/messages", params={"cursor": "8"})
    assert len(fake.calls) == n   # ältere Seite kommt aus dem Zwischenspeicher
    client.get(f"{API}/chats/2/messages", params={"cursor": "5"})   # REST kennt den Chat nicht → über MCP
    assert fake.last("list_messages") == {"chatID": "2", "cursor": "5", "direction": "before"}


def test_senden_und_antworten(client, fake):
    assert client.post(f"{API}/chats/1/send", json={"text": " Hallo ", "reply_to": "9"}).json()["ok"]
    assert fake.last("send_message") == {"chatID": "1", "text": "Hallo", "replyToMessageID": "9"}
    assert client.post(f"{API}/chats/1/send", json={"text": "   "}).status_code == 400


@pytest.mark.python_only
def test_von_agent_gesendet_wird_markiert(client, fake, monkeypatch):
    """Routine/Ida schickt mit „by“: beim Empfänger normal (gleicher Beeper-Aufruf), in der App „Gesendet von …“."""
    from datetime import datetime
    from app import store
    from app import api
    sent = datetime.fromisoformat("2026-11-12T10:37:30+00:00").timestamp()   # Beepers Zeitstempel der Nachricht „Hi“: 10:38:00
    monkeypatch.setattr(store.time, "time", lambda: sent)
    monkeypatch.setattr(api, "SENT_WAIT", (0,))
    monkeypatch.setattr(api, "SENT_WAIT_BG", ())
    assert client.post(f"{API}/chats/1/send", json={"text": "Hi", "by": "Lena"}).json()["ok"]   # „Hi“ war schon da: nicht sofort binden
    assert fake.last("send_message") == {"chatID": "1", "text": "Hi"}   # nichts vom Agenten im Text
    store.note_agent_send("1", "Hi", "Ida")   # zweiter gleicher Text, der nie ankam: darf die erste Zuordnung nicht stören
    monkeypatch.undo()
    items = {m["id"]: m for m in client.get(f"{API}/chats/1/messages").json()["items"]}
    assert items["8"]["by"] == "Lena" and "by" not in items["9"]   # nur die eigene Nachricht mit gleichem Text
    items = {m["id"]: m for m in client.get(f"{API}/chats/1/messages").json()["items"]}
    assert items["8"]["by"] == "Lena"   # einmal zugeordnet: über die echte ID
    store.note_agent_send("2", "Hi", "Ida")   # anderer Chat, weit weg von der Zeit: keine Markierung
    assert "by" not in {m["id"]: m for m in client.get(f"{API}/chats/2/messages").json()["items"]}.get("8", {})


@pytest.mark.python_only
def test_gesendete_nachricht_bekommt_echte_id(client, fake, monkeypatch):
    """Nach dem Senden kommt die echte Beeper-ID zurück (normaler Link /chat/…?m=…); mit „by“ hängt die Markierung sofort an ihr."""
    from datetime import datetime
    from app import api, store
    store._agent().execute("DELETE FROM agent_sent")   # Zuordnung aus dem Test davor
    sent = datetime.fromisoformat("2026-11-12T10:37:50+00:00").timestamp()
    monkeypatch.setattr(store.time, "time", lambda: sent)
    monkeypatch.setattr(api, "SENT_WAIT", (0,))
    seen = []
    async def own(chat_id):   # vor dem Senden: „Hi“ (8) gab es noch nicht
        seen.append(chat_id)
        return set()
    monkeypatch.setattr(api, "_own_ids", own)
    r = client.post(f"{API}/chats/1/send", json={"text": "Hi"}).json()
    assert "id" not in r and not seen   # die App selbst wartet nicht auf die ID
    r = client.post(f"{API}/chats/1/send", json={"text": "Hi", "want_id": True}).json()
    assert r["id"] == "8"
    assert not store.agent_bound("1")   # ohne „by“: nichts markiert
    assert client.post(f"{API}/chats/1/send", json={"text": "Hi", "by": "Lena", "src": "x:<script>"}).status_code == 422
    r = client.post(f"{API}/chats/1/send", json={"text": "Hi", "by": "Lena", "src": "routine:248c237becab"}).json()
    assert r["id"] == "8" and store.agent_bound("1") == {"8"} and "send_id" not in r
    monkeypatch.undo()
    items = {m["id"]: m for m in client.get(f"{API}/chats/1/messages").json()["items"]}
    assert items["8"]["by"] == "Lena" and items["8"]["by_src"] == "routine:248c237becab"   # „Zur Routine“ im Menü


def test_bild_und_sprachnachricht(client, fake):
    r = client.get(f"{API}/image", params={"src": "mxc://x/img"})
    assert r.status_code == 200 and r.headers["content-type"] == "image/png" and r.content[:4] == b"\x89PNG"
    assert client.get(f"{API}/image", params={"src": "http://böse"}).status_code == 400
    assert client.get(f"{API}/transcript", params={"src": "mxc://x/voice2"}).json() == {"text": "Hallo Welt"}
    n = len(fake.calls)
    client.get(f"{API}/transcript", params={"src": "mxc://x/voice2"})
    assert len(fake.calls) == n   # zweites Mal aus dem Speicher


@pytest.mark.python_only
def test_live_meldet_geaenderten_chat(client, fake):
    from app import bus
    q = bus.subscribe()
    try:
        time.sleep(3)   # die Schleife schläft ohne Fenster 2 s; die erste Abfrage merkt sich dann den Stand
        fake.chats = fake.chats.replace("It has 4 unread", "It has 5 unread")
        evt = None
        deadline = time.time() + 5
        while time.time() < deadline and evt is None:
            try:
                evt = q.get_nowait()
            except Exception:
                time.sleep(0.1)
        assert evt and evt["type"] == "chat" and evt["id"] == "2" and evt["new"] and evt["unread"] == 5
    finally:
        bus.unsubscribe(q)
        fake.chats = fake.chats.replace("It has 5 unread", "It has 4 unread")


def test_oberflaeche(client):
    h = client.get("/chat/1")
    assert h.status_code == 200 and "<title>Chats</title>" in h.text and "/static/" not in h.text
    m = client.get("/manifest.webmanifest").json()
    assert m["short_name"] == "Chats" and m["display"] == "standalone"
    assert client.get("/sw.js").status_code == 200
    assert client.get("/icons/icon-192.png").status_code == 200
    assert client.get("/api/v1/health").json() == {"ok": True}


@pytest.mark.python_only
def test_audio_mit_range_und_unsichere_dateien(client):
    src = "mxc://x/voice?encryptedFileInfoJSON=abc"
    r = client.get(f"{API}/media", params={"src": src, "mime": "audio/ogg"})
    assert r.status_code == 200 and r.headers["content-type"] == "audio/ogg" and len(r.content) == 200 and r.headers["accept-ranges"] == "bytes"
    r = client.get(f"{API}/media", params={"src": src}, headers={"range": "bytes=10-19"})
    assert r.status_code == 206 and r.content == bytes(range(10, 20)) and r.headers["content-range"] == "bytes 10-19/200"
    r = client.get(f"{API}/media", params={"src": src}, headers={"range": "bytes=-5"})
    assert r.status_code == 206 and r.content == bytes(range(195, 200))
    assert client.get(f"{API}/media", params={"src": src}, headers={"range": "bytes=500-600"}).status_code == 416
    from app import api
    old, api.RANGE_CHUNK = api.RANGE_CHUNK, 50
    try:   # „ab hier bis Ende“ bei großen Dateien: nur ein Stück
        r = client.get(f"{API}/media", params={"src": src}, headers={"range": "bytes=100-"})
        assert r.status_code == 206 and r.content == bytes(range(100, 150)) and r.headers["content-range"] == "bytes 100-149/200"
    finally:
        api.RANGE_CHUNK = old
    r = client.get(f"{API}/media", params={"src": "mxc://x/page"})   # HTML kommt nie als HTML an
    assert r.headers["content-type"] == "application/octet-stream" and r.headers["content-disposition"] == "attachment"


def test_profilbilder(client, fake):
    r = client.get(f"{API}/avatar/7")   # Gruppenbild (Windows-Pfad → file://)
    assert r.status_code == 200 and r.headers["content-type"] == "image/png"
    assert fake.served[-1] == "file:///C:/Users/x/grp.png"
    assert client.get(f"{API}/avatar/7", params={"user": "@luka:x"}).status_code == 200   # Gruppenmitglied
    assert client.get(f"{API}/avatar/7", params={"user": "@me:x"}).status_code == 404     # ohne Bild: Buchstabe bleibt
    assert client.get(f"{API}/avatar/1").status_code == 200 and fake.served[-1].endswith("luka.png")   # Einzelchat: die andere Person
    n = len(fake.served)
    client.get(f"{API}/avatar/7")
    assert len(fake.served) == n   # zwischengespeichert
    assert client.get(f"{API}/avatar/x%2F..%2Fy").status_code in (400, 404)


def test_reagieren(client, fake):
    assert client.post(f"{API}/chats/1/messages/9/react", json={"key": "❤️"}).json() == {"ok": True}
    assert fake.rest[-1] == ("POST", "/v1/chats/1/messages/9/reactions", {"reactionKey": "❤️"})
    assert client.delete(f"{API}/chats/1/messages/9/react", params={"key": "❤️"}).status_code == 200
    assert fake.rest[-1][0] == "DELETE" and fake.rest[-1][1] == "/v1/chats/1/messages/9/reactions/%E2%9D%A4%EF%B8%8F"
    assert client.post(f"{API}/chats/1/messages/a%2Fb/react", json={"key": "x"}).status_code in (400, 404, 405)
    assert client.post(f"{API}/chats/1/read").json() == {"ok": True}
    assert fake.rest[-1] == ("POST", "/v1/chats/1/read", {"messageID": "9"})   # bis zur neuesten fremden Nachricht (Snap = geöffnet)
    assert client.post(f"{API}/chats/1/unread").json()["ok"] is True
    assert fake.rest[-1] == ("POST", "/v1/chats/1/unread", {})
    client.post(f"{API}/chats/1/unread", json={"message_id": "9"})
    assert fake.rest[-1] == ("POST", "/v1/chats/1/unread", {"messageID": "9"})


@pytest.mark.python_only
def test_bild_und_sprachnachricht_senden(client, fake, monkeypatch):
    from app import api
    r = client.post(f"{API}/chats/1/upload", files={"file": ("foto.jpg", b"\xff\xd8\xffdata", "image/jpeg")}, data={"text": "Schau", "reply_to": "8"})
    assert r.json() == {"ok": True, "id": "p7", "type": "image"}
    up, send = fake.rest[-2], fake.rest[-1]
    assert up[0] == "UPLOAD" and b"foto.jpg" in up[2]["raw"] and up[2]["ct"] == "multipart/form-data"
    assert send[1] == "/v1/chats/1/messages" and send[2] == {"attachment": {"uploadID": "up1", "type": "image", "mimeType": "image/jpeg", "fileName": "foto.jpg"},
                                                            "text": "Schau", "replyToMessageID": "8"}

    async def fake_ogg(data):
        return b"OggS" + data
    monkeypatch.setattr(api, "to_ogg", fake_ogg)   # ffmpeg gibt es im Test nicht unbedingt
    r = client.post(f"{API}/chats/1/upload", files={"file": ("a.webm", b"webmdata", "audio/webm;codecs=opus")}, data={"voice": "true", "duration": "4.2"})
    assert r.json()["type"] == "voice-note"
    att = fake.rest[-1][2]["attachment"]
    assert att == {"uploadID": "up1", "type": "voice-note", "mimeType": "audio/ogg; codecs=opus", "fileName": "Sprachnachricht.ogg", "duration": 4.2}
    assert b"OggSwebmdata" in fake.rest[-2][2]["raw"]
    assert client.post(f"{API}/chats/1/upload", files={"file": ("x", b"", "text/plain")}).status_code == 400


def test_sprachnachricht_nicht_umgewandelt_wird_nicht_gesendet(client, fake, monkeypatch):
    """Schlägt ffmpeg fehl, darf kein rohes WebM/MP4 als Sprachnachricht rausgehen – der Empfänger (WhatsApp) könnte es nicht abspielen."""
    from app import api

    async def kein_ogg(data):
        return None
    monkeypatch.setattr(api, "to_ogg", kein_ogg)
    vorher = len(fake.rest)
    r = client.post(f"{API}/chats/1/upload", files={"file": ("a.webm", b"webmdata", "audio/webm;codecs=opus")}, data={"voice": "true", "duration": "4.2"})
    assert r.status_code == 422 and "nochmal aufnehmen" in r.json()["detail"]
    assert len(fake.rest) == vorher   # nichts hochgeladen, nichts gesendet
    # Eine Aufnahme, die schon Ogg ist (Firefox), geht auch ohne Umwandlung raus
    r = client.post(f"{API}/chats/1/upload", files={"file": ("a.ogg", b"OggSdata", "audio/ogg;codecs=opus")}, data={"voice": "true"})
    att = fake.rest[-1][2]["attachment"]
    assert r.status_code == 200 and att["type"] == "voice-note" and att["mimeType"] == "audio/ogg; codecs=opus"


@pytest.mark.python_only
def test_upload_abgelehnt_steht_im_log(client, fake, monkeypatch, caplog):
    """Lehnt Beeper (bzw. der Proxy davor) die Datei ab – z. B. 413 bei zu großem Body –, sieht man es in der App und im Log."""
    import httpx
    from app import api

    def antwort(req):
        if req.url.path == "/v1/assets/upload":
            return httpx.Response(413, text="Maximum request body size 1048576 exceeded, actual body size 1097728")
        return httpx.Response(200, json={"pendingMessageID": "p7"})
    monkeypatch.setattr(api, "_rest", httpx.AsyncClient(transport=httpx.MockTransport(antwort)))
    with caplog.at_level("WARNING", logger="ida.chats"):
        r = client.post(f"{API}/chats/1/upload", files={"file": ("foto.jpg", b"\xff\xd8\xff" * 1000, "image/jpeg")}, data={"text": "geheim"})
    assert r.status_code == 502 and "Maximum request body size" in r.json()["detail"]
    zeile = next(x.getMessage() for x in caplog.records if "nicht gesendet" in x.getMessage())
    assert "HTTP 413" in zeile and "image an 1 (image/jpeg, 3000 Bytes)" in zeile
    assert "geheim" not in zeile and "foto.jpg" not in zeile   # weder Text noch Dateiname im Log

    def senden_kaputt(req):
        if req.url.path == "/v1/assets/upload":
            return httpx.Response(200, json={"uploadID": "up1"})
        return httpx.Response(500, json={"message": "kaputt"})
    monkeypatch.setattr(api, "_rest", httpx.AsyncClient(transport=httpx.MockTransport(senden_kaputt)))
    caplog.clear()
    with caplog.at_level("WARNING", logger="ida.chats"):
        r = client.post(f"{API}/chats/1/upload", files={"file": ("a.pdf", b"%PDF", "application/pdf")})
    assert r.status_code == 502
    assert any("hochgeladen, aber nicht verschickt" in x.getMessage() and "kaputt" in x.getMessage() for x in caplog.records)


def test_to_ogg_mit_echtem_ffmpeg(caplog):
    import asyncio
    import shutil
    import subprocess
    import pytest
    from app import api
    if not shutil.which("ffmpeg"):
        pytest.skip("ffmpeg fehlt")
    webm = subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-c:a", "libopus", "-f", "webm", "pipe:1"],
                          capture_output=True, check=True).stdout
    out = asyncio.run(api.to_ogg(webm))
    assert out and out.startswith(b"OggS")
    with caplog.at_level("WARNING", logger="ida.chats"):
        assert asyncio.run(api.to_ogg(b"das ist keine audiodatei")) is None
    assert "ffmpeg fehlgeschlagen" in caplog.text


def test_bild_schon_bei_beeper_heruntergeladen(client, fake):
    """Lädt Beeper ein Bild herunter, wird aus mxc:// ein lokaler Pfad – der muss weiter gehen, aber nur in Beepers Medienordner."""
    src = "file:///C:/Users/Docker/AppData/Roaming/BeeperTexts/media/local.beeper.com/l8tenever_QHHGiiEo9DGNXtDVOy7lcji6LxVad5CDG54ElzPeczWkmOcVPHk9IdIn8g3xjIoa"
    r = client.get(f"{API}/media", params={"src": src, "mime": "image/jpeg"})
    assert r.status_code == 200 and r.headers["content-type"] == "image/jpeg" and fake.served[-1] == src
    r = client.get(f"{API}/media", params={"src": src.replace("l8tenever_Q", "l8tenever_Z")})   # ohne Typ: aus den ersten Bytes
    assert r.status_code == 200 and r.headers["content-type"] == "image/png"
    for bad in ("file:///C:/Windows/win.ini", "file:///C:/Users/Docker/AppData/Roaming/BeeperTexts/media/../../secret.txt",
                "file:///C:/Users/Docker/Desktop/x.png", "http://evil/x.png"):
        assert client.get(f"{API}/media", params={"src": bad}).status_code == 400, bad


def test_anpinnen(client, fake):
    d = client.get(f"{API}/pins").json()
    assert d["max"] == 3 and [(c["id"], c["network"], c["unread"]) for c in d["items"]] == [("2", "whatsapp", 2)]
    for i in ("1", "3"):
        assert client.post(f"{API}/chats/{i}/pin", json={"pinned": True}).json() == {"ok": True}
    assert fake.rest[-1] == ("PATCH", "/v1/chats/3", {"isPinned": True})
    assert client.post(f"{API}/chats/4/pin", json={"pinned": True}).status_code == 400   # höchstens drei
    assert client.post(f"{API}/chats/2/pin", json={"pinned": False}).status_code == 200
    assert [c["id"] for c in client.get(f"{API}/pins").json()["items"]] == ["1", "3"]


def test_bearbeiten_und_weiterleiten(client, fake):
    assert client.put(f"{API}/chats/1/messages/9", json={"text": " Neu "}).json() == {"ok": True}
    assert fake.rest[-1] == ("PUT", "/v1/chats/1/messages/9", {"text": "Neu"})
    assert client.put(f"{API}/chats/1/messages/9", json={"text": "  "}).status_code == 400
    assert client.post(f"{API}/chats/2/forward", json={"text": "Hallo"}).json() == {"ok": True}
    assert fake.rest[-1] == ("POST", "/v1/chats/2/messages", {"text": "Hallo"})
    src = "file:///C:/Users/Docker/AppData/Roaming/BeeperTexts/media/local.beeper.com/abc"
    n = len(fake.rest)
    assert client.post(f"{API}/chats/2/forward", json={"text": "Schau", "files": [{"src": src, "mime": "image/png", "name": "", "kind": "image"}]}).status_code == 200
    assert [x[0] for x in fake.rest[n:]] == ["UPLOAD", "POST"]   # Text hängt am Bild, keine zweite Nachricht
    assert fake.rest[-1][2] == {"attachment": {"uploadID": "up1", "type": "image", "mimeType": "image/png", "fileName": "datei.png"}, "text": "Schau"}
    assert client.post(f"{API}/chats/2/forward", json={"files": [{"src": "file:///C:/Windows/win.ini"}]}).status_code == 400
    assert client.post(f"{API}/chats/2/forward", json={}).status_code == 400


def test_html_wird_zu_text():
    from app import api
    from app.api import plain
    assert plain("<p>Hallo</p>\n<p>Welt &amp; so</p>") == "Hallo\nWelt & so"
    assert plain('<a href="https://a.de/x?y=1" rel="noopener" target="_blank">https://a.de/x?y=1</a>') == "https://a.de/x?y=1"
    assert plain('Schau <a href="https://a.de">hier</a><br>und <b>da</b>') == "Schau hier (https://a.de)\nund da"
    assert plain("a < b und c > d <3") == "a < b und c > d <3"
    assert plain("Hab grad n Jahr &quot;frei&quot; &amp; so&#33;") == "Hab grad n Jahr \"frei\" & so!"
    assert plain("Tom & Jerry") == "Tom & Jerry"
    emo = 'Und selbst <img data-mx-emoticon="" src="mxc://local.beeper.com/l8_9Zl" alt=":Miaow_blinkers:" title=":Miaow_blinkers:" height="32"> &amp; so'
    assert plain(emo) == "Und selbst :Miaow_blinkers: & so"
    m = api.message({"id": "1", "text": emo})
    assert m["text"] == "Und selbst :Miaow_blinkers: & so" and m["emo"] == {":Miaow_blinkers:": "mxc://local.beeper.com/l8_9Zl"}
    assert "emo" not in api.message({"id": "1", "text": "Hi :x:"}) and api.emoticons(emo.replace("mxc://", "https://")) == {}


def test_geloeschtes_bleibt_lesbar_und_loeschen(client, fake):
    from app.api import keep_deleted
    m = {"id": "a1", "at": "2026-11-12T10:00:00Z", "text": "Geheim", "files": [], "deleted": False}
    assert keep_deleted("c9", [dict(m)])[0].get("was") is None
    gone = keep_deleted("c9", [{**m, "text": "", "deleted": True}])[0]
    assert gone["deleted"] and gone["text"] == "" and gone["was"] == {"text": "Geheim", "files": []}
    assert keep_deleted("c9", [{"id": "nie", "text": "", "files": [], "deleted": True}])[0]["was"] is None
    # für mich löschen: geht an Beeper und bleibt danach ausgeblendet
    assert client.delete(f"{API}/chats/c9/messages/a1").json() == {"ok": True}
    assert fake.rest[-1][:2] == ("DELETE", "/v1/chats/c9/messages/a1?forEveryone=false")
    assert keep_deleted("c9", [dict(m)]) == []
    client.delete(f"{API}/chats/c9/messages/a2", params={"everyone": "true"})
    assert fake.rest[-1][1].endswith("forEveryone=true")


@pytest.mark.python_only
def test_merge_combines_chats(client, monkeypatch):
    from app import api, store
    pages = {"a": {"items": [{"id": "1", "timestamp": "2026-11-12T10:00:00Z", "text": "von A"}], "hasMore": True, "oldestCursor": "ca"},
             "b": {"items": [{"id": "1", "timestamp": "2026-11-12T11:00:00Z", "text": "von B", "linkedMessageID": "0"}], "hasMore": False}}

    async def fake(chat_id, cursor, direction):
        return pages[chat_id] if not cursor else {"items": [], "hasMore": False}
    monkeypatch.setattr(api, "fetch_messages", fake)
    r = client.post("/api/v1/merges", json={"chats": [{"id": "a", "title": "Arne", "network": "whatsapp"}, {"id": "b", "network": "signal"}]})
    assert r.json()["id"] == "a"
    assert client.get("/api/v1/merges").json()["items"][0]["chats"][1]["network"] == "signal"
    d = client.get("/api/v1/chats/a/messages").json()
    assert [(m["chat"], m["mid"], m["id"]) for m in d["items"]] == [("a", "1", "a~1"), ("b", "1", "b~1")]
    assert d["items"][1]["reply_to"] == "b~0" and d["more"]
    assert client.get("/api/v1/chats/a/messages", params={"cursor": d["oldest"]}).json()["items"] == []
    assert client.patch("/api/v1/merges/a", json={"name": " Arne ", "avatar": "b", "send": "b"}).status_code == 200
    assert client.patch("/api/v1/merges/a", json={"send": "x"}).status_code == 400
    g = client.get("/api/v1/merges").json()["items"][0]
    assert (g["name"], g["avatar"], g["send"]) == ("Arne", "b", "b")
    client.delete("/api/v1/merges/a", params={"chat": "b"})
    assert store.groups() == {}


def test_unmerge_one(client):
    from app import store
    client.post("/api/v1/merges", json={"chats": [{"id": "a", "network": "whatsapp"}, {"id": "b", "network": "signal"}, {"id": "c", "network": "sms"}]})
    client.patch("/api/v1/merges/a", json={"name": "Arne", "avatar": "b", "send": "c"})
    # nur einen herausnehmen: die anderen bleiben zusammen, Name bleibt, Standard zum Senden zurück auf automatisch
    assert client.delete("/api/v1/merges/a", params={"chat": "c"}).json()["id"] == "a"
    assert [m["id"] for m in store.groups()["a"]] == ["a", "b"]
    assert store.metas()["a"] == {"name": "Arne", "avatar": "b", "send": ""}
    # den ersten herausnehmen: die Gruppe heißt nach dem nächsten, damit sie nicht dieselbe ID hat wie der wieder einzelne Chat
    client.post("/api/v1/merges", json={"chats": [{"id": "a"}, {"id": "c", "network": "sms"}]})
    assert client.delete("/api/v1/merges/a", params={"chat": "a"}).json()["id"] == "b"
    assert list(store.groups()) == ["b"] and [m["id"] for m in store.groups()["b"]] == ["b", "c"]
    assert store.metas()["b"]["name"] == "Arne" and "a" not in store.metas()
    # bleibt nur einer übrig: aufgelöst
    assert client.delete("/api/v1/merges/b", params={"chat": "b"}).json()["id"] is None
    assert store.groups() == {} and store.metas() == {}


@pytest.mark.python_only
def test_about(client, monkeypatch):
    from app import api

    class R:
        status_code = 200
        def json(self):
            return {"title": "Luka", "network": "WhatsApp", "description": "<p>Hey</p>", "type": "single", "isMuted": True,
                    "participants": {"items": [{"id": "u1", "fullName": "Luka", "phoneNumber": "+49 1", "imgURL": "file:///x"}, {"id": "me", "isSelf": True}], "total": 2}}

    async def fake(path, **kw):
        return R()
    monkeypatch.setattr(api, "rest_get", fake)
    d = client.get("/api/v1/chats/7/about").json()["chats"][0]
    assert (d["description"], d["muted"], d["total"]) == ("Hey", True, 2)
    assert d["people"][0]["phone"] == "+49 1" and "img" not in d["people"][0]


def test_korrektur(client, monkeypatch):
    from app import api
    from app.config import get_settings
    assert client.post(f"{API}/korrektur", json={"text": "eknn"}).json() == {"changed": False}   # Dienst aus
    monkeypatch.setattr(get_settings(), "korrektur_url", "http://127.0.0.1:9")                  # nicht erreichbar
    assert client.post(f"{API}/korrektur", json={"text": "eknn"}).json() == {"changed": False}
    api._fix = None


@pytest.mark.python_only
def test_push_und_stumm(client, monkeypatch):
    import asyncio

    from app import api, live, push
    key = client.get(f"{API}/push").json()["key"]
    assert len(key) > 80 and key == client.get(f"{API}/push").json()["key"]          # Schlüssel einmal erzeugt, bleibt gleich
    assert client.post(f"{API}/push/subscribe", json={"endpoint": "http://x", "keys": {"p256dh": "a", "auth": "b"}}).status_code == 400
    assert client.post(f"{API}/push/subscribe", json={"endpoint": "https://push.example/1", "keys": {"p256dh": "a", "auth": "b"}}).json()["ok"]
    assert push.has_subs()

    sent: list[dict] = []

    async def fake_send(p):
        sent.append(p)
        return 1
    monkeypatch.setattr(push, "send", fake_send)

    async def fake_rest():
        return [{"id": "1", "preview": {"text": "Na du?", "senderName": "Luka", "isSender": False, "timestamp": "2026-11-12T11:00:00Z"}},
                {"id": "2", "preview": {"text": "", "senderName": "Anna Maier", "attachments": [{"mimeType": "image/jpeg"}]}}]
    monkeypatch.setattr(api, "rest_chats", fake_rest)

    one = {"id": "1", "title": "Luka", "type": "single", "unread": 1, "at": "x", "muted": False}
    grp = {"id": "2", "title": "Maurice", "type": "group", "unread": 3, "at": "x", "muted": False}
    asyncio.run(live.notify([one, grp]))
    assert [(p["chat"], p["title"], p["body"], p["av"]) for p in sent] == [("1", "Luka", "Na du?", "1"), ("2", "Maurice", "Anna Maier: 📷 Foto", "2")]

    # Stumm für 8 Stunden: keine Meldung mehr; in Beeper stumm: auch keine
    sent.clear()
    r = client.put(f"{API}/chats/1/mute", json={"hours": 8}).json()
    assert r["until"] > time.time() + 7.9 * 3600
    asyncio.run(live.notify([one, {**grp, "muted": True}]))
    assert sent == []
    assert {m["id"] for m in client.get(f"{API}/mutes").json()["items"]} == {"1"}
    # für immer, dann aufheben
    assert client.put(f"{API}/chats/1/mute", json={"hours": 0}).json()["until"] == 0
    client.delete(f"{API}/chats/1/mute")
    assert client.get(f"{API}/mutes").json()["items"] == []
    asyncio.run(live.notify([one]))
    assert len(sent) == 1
    # abgelaufene Stummschaltung zählt nicht mehr
    push.mute("1", 0.0001); time.sleep(0.5)
    assert not push.muted("1")
    client.post(f"{API}/push/unsubscribe", json={"endpoint": "https://push.example/1"})
    assert not push.has_subs()


@pytest.mark.python_only
def test_pins_mit_lokaler_id(client, monkeypatch):
    """REST liefert Matrix-IDs, die Chatliste lokale – Pins müssen die lokale tragen, sonst steht der Chat doppelt da."""
    from app import api

    async def rest():
        return [{"id": "!abc:beeper.local", "localChatID": "66736", "title": "Ida", "isPinned": True}]
    monkeypatch.setattr(api, "rest_chats", rest)
    monkeypatch.setattr(api, "_pins", None)
    assert [c["id"] for c in client.get(f"{API}/pins").json()["items"]] == ["66736"]


def test_snap_oeffnen(monkeypatch):
    """Snapchat: gelesen markieren öffnet den Chat zusätzlich in Beeper Desktop und springt danach auf den Park-Chat."""
    import asyncio

    from app import api
    calls = []

    class R:
        status_code = 200

        def __init__(self, items):
            self._items = items

        def json(self):
            return {"items": self._items}

    async def rest_get(path, **params):
        if path == "/v1/chats":
            return R([{"id": "!n:x", "localChatID": 5, "type": "single", "title": "Note to self", "participants": {"items": [{}]}}])
        net = "snapchat" if "/7/" in path else "whatsapp"
        return R([{"id": "3", "isSender": True, "accountID": net}, {"id": "2", "isSender": False, "accountID": net}])

    async def rest_call(method, path, body=None):
        calls.append((path, body))
        return {}

    monkeypatch.setattr(api, "rest_get", rest_get)
    monkeypatch.setattr(api, "rest_call", rest_call)
    monkeypatch.setattr(api, "OPEN_HOLD_S", 0)
    monkeypatch.setattr(api.get_settings(), "snap_open", True)   # Standard an (SNAP_OPEN), hier ausdrücklich
    api._park.clear()

    async def run():
        await api.beeper_read("7")
        await api.beeper_read("8")
        await asyncio.gather(*api._open_tasks)

    asyncio.run(run())
    # WhatsApp: nur gelesen. Snapchat: erst öffnen (noch ungelesen), dann gelesen, dann Park-Chat
    assert calls == [("/v1/chats/8/read", {"messageID": "2"}), ("/v1/focus", {"chatID": "7", "messageID": "2"}),
                     ("/v1/chats/7/read", {"messageID": "2"}), ("/v1/focus", {"chatID": "5"})]


def test_beeper_sammelchat_ueber_die_chats_dahinter_lesen(monkeypatch):
    """Auf einem Sammelchat von Beeper (Feld „merge“) antwortet /read mit 500 – gelesen wird über die Chats dahinter, die Ungelesenes haben."""
    import asyncio
    from app import api
    calls = []

    class R:
        status_code = 200

        def __init__(self, data):
            self._d = data

        def json(self):
            return self._d

    chats = {"9": {"id": "!m:x", "localChatID": "9", "merge": {"chatIDs": ["!a:x", "!b:x", "!c:x", "!weg:x"]}, "unreadCount": 3},
             "!a:x": {"id": "!a:x", "localChatID": "11", "unreadCount": 2},
             "!b:x": {"id": "!b:x", "localChatID": "12", "unreadCount": 0},
             "!c:x": {"id": "!c:x", "localChatID": "13", "unreadCount": 1}}

    async def rest_get(path, **params):
        if path.endswith("/messages"):
            return R({"items": [{"id": "5", "isSender": False, "accountID": "whatsapp.1"}]})
        d = chats.get(path.rsplit("/", 1)[1].replace("%21", "!").replace("%3A", ":"))
        if d is None:   # Beeper kennt den Chat nicht mehr
            r = R({})
            r.status_code = 404
            return r
        return R(d)

    async def rest_call(method, path, body=None):
        calls.append(path)
        if path == "/v1/chats/13/read":
            raise api.HTTPException(502, "Beeper: kaputt")
        return {}
    monkeypatch.setattr(api, "rest_get", rest_get)
    monkeypatch.setattr(api, "rest_call", rest_call)

    async def run():
        try:
            await api.beeper_read("9")
        except api.HTTPException as e:
            return e
    err = asyncio.run(run())
    # nur die Chats mit Ungelesenem, nie der Sammelchat selbst, der unbekannte (404) wird übersprungen; der Fehler von 13 kommt erst nach dem Rest
    assert calls == ["/v1/chats/11/read", "/v1/chats/13/read"] and err and err.status_code == 502


@pytest.mark.python_only
def test_gruppe_lesen_ein_fehler_haelt_die_anderen_nicht_auf(client, monkeypatch):
    from app import api
    done = []

    async def fake_read(c, snaps=False):
        done.append(c)
        if c == "1":
            raise api.HTTPException(502, "Beeper: kaputt")
    monkeypatch.setattr(api, "beeper_read", fake_read)
    monkeypatch.setattr(api, "group_members", lambda cid: ["1", "2", "3"] if cid == "g" else [])
    r = client.post(f"{API}/chats/g/read")
    assert done == ["1", "2", "3"] and r.status_code == 502


@pytest.mark.python_only
def test_angepinnte_nachrichten(client, monkeypatch):
    """Beeper hat kein Pin-Feld – nur den Hinweis „Pinned a message“ mit Verweis auf die Nachricht. Gelöschtes und Hinweise ohne Verweis zählen nicht."""
    from app import api

    class R:
        status_code = 200

        def __init__(self, data, code=200):
            self._d, self.status_code = data, code

        def json(self):
            return self._d
    notes = [
        {"id": "9", "type": "NOTICE", "text": "Pinned a message", "linkedMessageID": "5", "timestamp": "2026-11-17T16:20:52.000Z", "senderName": "Maurice"},
        {"id": "8", "type": "NOTICE", "text": "Pinned a message", "linkedMessageID": "4", "timestamp": "2026-11-16T10:00:00.000Z", "senderName": "Finja"},
        {"id": "7", "type": "NOTICE", "text": "Pinned a message", "timestamp": "2026-11-15T10:00:00.000Z"},                      # ohne Verweis
        {"id": "6", "type": "NOTICE", "text": "Pinned a message", "linkedMessageID": "3", "timestamp": "2026-11-14T10:00:00.000Z"},   # Nachricht gelöscht
        {"id": "5", "type": "TEXT", "text": "pinned sessions are great", "linkedMessageID": "2", "timestamp": "2026-11-17T09:00:00.000Z"},   # nur das Wort, kein Hinweis
    ]
    targets = {"5": {"id": "5", "senderID": "@me:x", "isSender": True, "text": "Wer wäre bei Kino dabei", "isDeleted": False, "timestamp": "2026-11-17T16:17:49.000Z"},
               "4": {"id": "4", "senderID": "@f:x", "senderName": "Finja", "type": "TEXT", "text": "Treffpunkt 18 Uhr", "isDeleted": False, "timestamp": "2026-11-16T09:00:00.000Z"},
               "3": {"id": "3", "type": "TEXT", "text": "weg", "isDeleted": True}}
    seen = []

    async def rest_get(path, **params):
        seen.append((path, params))
        if path == "/v1/messages/search":
            return R({"items": notes})
        mid = path.rsplit("/", 1)[1]
        return R(targets[mid]) if mid in targets else R({}, 404)
    monkeypatch.setattr(api, "rest_get", rest_get)
    d = client.get(f"{API}/chats/9/pins").json()
    assert [(x["id"], x["text"], x["pinned_by"]) for x in d["items"]] == [("5", "Wer wäre bei Kino dabei", "Maurice"), ("4", "Treffpunkt 18 Uhr", "Finja")]
    assert d["items"][0]["pinned_at"] == "2026-11-17T16:20:52.000Z" and d["days"] == api.PIN_DAYS
    srch = seen[0][1]
    assert srch["chatIDs"] == ["9"] and srch["dateAfter"].endswith("Z")   # nur die letzten Tage


def test_systemhinweise_erkennen():
    """Hinweise des Netzwerks (Snapstreak, „left the chat“) sind keine Nachrichten von jemandem – Beeper schickt sie als NOTICE oder ganz ohne Typ."""
    from app import api
    assert api.is_system({"type": "NOTICE", "text": "You and Sophia started a Snapstreak", "isDeleted": False})
    assert api.is_system({"text": "Abi. Jeyaseelan left the chat", "senderName": "@signal_ddf1da39:beeper.local"})   # Signal: ganz ohne type und isDeleted
    assert api.is_system({"text": "Disappearing messages turned off"})
    assert not api.is_system({"type": "TEXT", "text": "Hi", "isDeleted": False})
    assert not api.is_system({"text": "Neu im Kino: Wild Horse Nine", "isDeleted": True})   # WhatsApp-Bot: ohne type, aber echter Inhalt
    assert not api.is_system({"type": "NOTICE", "text": ""}) and not api.is_system({"text": "  "})
    assert api.message({"id": "1", "text": "x left the chat"})["sys"] is True
    assert api.message({"id": "2", "type": "TEXT", "text": "hallo", "isDeleted": False})["sys"] is False


@pytest.mark.python_only
def test_snaps_still(client, monkeypatch):
    """Einstellung „Snaps nicht als neue Nachricht“: Snapchat-Chats zählen nur echte Nachrichten (Zeit, Ungelesen, Vorschau)."""
    from app import api
    assert api.is_snap({"type": "IMAGE"}) and api.is_snap({"type": "NOTICE", "text": "Your 46-day Snapstreak ended"})
    assert api.is_snap({"type": "IMAGE", "isSender": True, "attachments": [{"fileName": "SNAP-1.jpg"}]})
    assert not api.is_snap({"type": "TEXT", "text": "Hi"}) and not api.is_snap({"type": "IMAGE", "attachments": [{"fileName": "foto.jpg"}]})
    msgs = {"items": [{"id": "3", "timestamp": "2026-11-12T10:40:00Z", "type": "IMAGE", "isUnread": True},
                      {"id": "4", "timestamp": "2026-11-12T10:35:00Z", "text": "Luka was removed from the chat"},   # nur die Brücke (Einzelchat)
                      {"id": "2", "timestamp": "2026-11-12T10:30:00Z", "type": "TEXT", "text": "Na?", "senderName": "Luka"},
                      {"id": "1", "timestamp": "2026-11-12T10:20:00Z", "type": "TEXT", "text": "Hey", "isUnread": True}]}
    calls = []

    async def fake_fetch(chat_id, cursor, direction):
        calls.append(chat_id)
        return msgs
    monkeypatch.setattr(api, "fetch_messages", fake_fetch)
    api._snap_cache.clear()
    assert client.get(f"{API}/prefs").json() == {"snaps_quiet": False, "snap_join": True, "stt_local": False, "stt_auto": False, "mail_codes": False, "stt_cf": "", "snap_seen": "open", "snap_open": True, "mail_ok": False, "auto_keep": False, "wa_typing_push": True, "keys": ""}
    assert [c["id"] for c in client.get(f"{API}/chats").json()["items"]] == ["1", "2"] and not calls   # aus: wie Beeper
    assert client.put(f"{API}/prefs", json={"snaps_quiet": True}).json() == {"snaps_quiet": True, "snap_join": True, "stt_local": False, "stt_auto": False, "mail_codes": False, "stt_cf": "", "snap_seen": "open", "auto_keep": False, "wa_typing_push": True, "keys": ""}
    assert client.put(f"{API}/prefs", json={"snap_join": False}).json() == {"snaps_quiet": True, "snap_join": False, "stt_local": False, "stt_auto": False, "mail_codes": False, "stt_cf": "", "snap_seen": "open", "auto_keep": False, "wa_typing_push": True, "keys": ""}
    client.put(f"{API}/prefs", json={"snap_join": True})
    items = client.get(f"{API}/chats").json()["items"]
    assert [c["id"] for c in items] == ["2", "1"]   # der Snap schiebt den Chat nicht mehr nach oben
    assert (items[1]["at"], items[1]["unread"], items[1]["last"]["text"]) == ("2026-11-12T10:30:00Z", 1, "Na?")
    client.get(f"{API}/chats")
    assert calls == ["1"]   # gemerkt, solange im Chat nichts Neues passiert
    client.put(f"{API}/prefs", json={"snaps_quiet": False})


@pytest.mark.python_only
def test_fcm_android(client, monkeypatch):
    """Android-App: Firebase-Dateien liegen nur im Dienst, die App holt sich ihre Verbindungsdaten, Geräte melden sich an."""
    import base64
    import json

    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import padding, rsa

    from app import push
    from app.config import get_settings
    monkeypatch.setattr(get_settings(), "android_package", "com.example.chats")
    assert client.get(f"{API}/fcm").json() == {"client": False, "account": False, "project": "", "account_project": "", "package": "", "devices": 0}
    assert client.get(f"{API}/fcm/client").status_code == 404
    assert client.put(f"{API}/fcm/client", json={"foo": 1}).status_code == 400
    services = {"project_info": {"project_number": "123", "project_id": "ida-x"}, "client": [
        {"client_info": {"mobilesdk_app_id": "1:123:android:zzz", "android_client_info": {"package_name": "other.app"}}, "api_key": [{"current_key": "KEY-OTHER"}]},
        {"client_info": {"mobilesdk_app_id": "1:123:android:abc", "android_client_info": {"package_name": "com.example.chats"}}, "api_key": [{"current_key": "KEY"}]}]}
    assert client.put(f"{API}/fcm/client", json=services).json()["client"] is True
    assert client.get(f"{API}/fcm/client").json() == {"project_id": "ida-x", "sender_id": "123", "app_id": "1:123:android:abc", "api_key": "KEY", "package": "com.example.chats"}
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()).decode()
    assert client.put(f"{API}/fcm/account", json={"type": "service_account", "project_id": "ida-x"}).status_code == 400
    st = client.put(f"{API}/fcm/account", json={"type": "service_account", "project_id": "ida-x", "private_key": pem, "client_email": "a@ida-x.iam.gserviceaccount.com"}).json()
    assert st["account"] is True and st["account_project"] == "ida-x" and "private_key" not in json.dumps(st)
    # Das Anmelde-JWT fürs Dienstkonto ist gültig signiert
    h, b, sig = push._jwt(push.fcm_account()).split(".")
    key.public_key().verify(base64.urlsafe_b64decode(sig + "=="), f"{h}.{b}".encode(), padding.PKCS1v15(), hashes.SHA256())
    assert json.loads(base64.urlsafe_b64decode(b + "=="))["scope"] == push.FCM_SCOPE
    tok = "t" * 40
    assert client.post(f"{API}/fcm/register", json={"token": tok}).json() == {"ok": True}
    assert client.get(f"{API}/fcm").json()["devices"] == 1 and push.has_subs()
    client.post(f"{API}/fcm/unregister", json={"token": tok})
    assert client.delete(f"{API}/fcm").json()["client"] is False and push.fcm_account() is None


def test_fcm_reserved_keys():
    from app import push
    assert [push._fcm_key(k) for k in ("from", "chat", "gcm.x", "notification")] == ["sender", "chat", "x_gcm.x", "x_notification"]


def test_ordnung_startseite_und_listen(client, fake):
    # Sichtbarkeit pro Chat und pro Netzwerk, eigene Listen – gemerkt im Dienst, für alle Geräte
    assert client.get(f"{API}/org").json() == {"chats": [], "nets": {}, "labels": []}
    st = client.put(f"{API}/chats/1/vis", json={"mode": "hidden", "title": "Luka", "network": "snapchat"}).json()
    assert st["chats"] == [{"id": "1", "mode": "hidden", "title": "Luka", "network": "snapchat"}]
    assert client.put(f"{API}/chats/1/vis", json={"mode": "egal"}).status_code == 400
    assert client.put(f"{API}/chats/1/vis", json={"mode": ""}).json()["chats"] == []
    assert client.put(f"{API}/nets/snapchat/vis", json={"mode": "new"}).json()["nets"] == {"snapchat": "new"}
    assert client.put(f"{API}/nets/Snap Chat/vis", json={"mode": "new"}).status_code in (400, 404)
    assert client.put(f"{API}/nets/snapchat/vis", json={"mode": ""}).json()["nets"] == {}
    r = client.post(f"{API}/labels", json={"name": "  Tagesmutter "}).json()
    lid = r["created"]
    assert [x["name"] for x in r["labels"]] == ["Tagesmutter"]
    assert client.post(f"{API}/labels", json={"name": "tagesmutter"}).status_code == 409
    st = client.put(f"{API}/labels/{lid}/chats/2", json={"on": True, "title": "Familie", "network": "whatsapp"}).json()
    assert st["labels"][0]["chats"] == [{"id": "2", "title": "Familie", "network": "whatsapp"}]
    assert client.put(f"{API}/labels/{lid}", json={"name": "Kita"}).json()["labels"][0]["name"] == "Kita"
    assert client.put(f"{API}/labels/zzz/chats/2", json={"on": True}).status_code == 404
    assert client.delete(f"{API}/labels/{lid}").json()["labels"] == []


def test_archivieren(client, fake):
    n = len(fake.rest)
    assert client.post(f"{API}/chats/1/archive", json={"archived": True}).json() == {"ok": True}
    assert fake.rest[n:] == [("POST", "/v1/chats/1/archive", {"archived": True})]


def test_suche_kurz_gemerkt(client, fake):
    client.get(f"{API}/chats", params={"q": "zwischen"})
    n = sum(1 for c, _ in fake.calls if c == "search_chats")
    client.get(f"{API}/chats", params={"q": "zwischen"})
    assert sum(1 for c, _ in fake.calls if c == "search_chats") == n   # zweites Mal aus dem Zwischenspeicher
    client.get(f"{API}/chats")
    assert sum(1 for c, _ in fake.calls if c == "search_chats") == n + 1   # die normale Liste ist immer frisch


def test_meldung_weg_wenn_gelesen(monkeypatch):
    """Gelesen (hier oder anderswo): die Android-App bekommt ein stilles Signal und nimmt die Meldung weg – nur einmal."""
    import asyncio

    from app import api, live, push
    got: list[tuple[dict, bool]] = []

    async def fake_fcm(p, tokens=None, urgent=True):
        got.append((p, urgent))
        return 1
    monkeypatch.setattr(push, "fcm_send", fake_fcm)
    monkeypatch.setattr(push, "fcm_tokens", lambda: ["t" * 40])
    monkeypatch.setattr(push, "_dismissed", {})
    monkeypatch.setattr(push, "has_subs", lambda: False)
    monkeypatch.setattr(push, "snaps_quiet", lambda: False)
    monkeypatch.setattr(push, "note_key", lambda c: c)
    unread = {"n": 2}

    async def first_page():
        return {"items": [{"id": "1", "title": "Luka", "at": "x", "unread": unread["n"]}], "next": None}
    monkeypatch.setattr(api, "build_first_page", first_page)
    monkeypatch.setattr(live.get_settings(), "archive_poll_s", 0)

    async def run():
        st: dict = {}
        await live.check(st)
        unread["n"] = 0           # auf einem anderen Gerät gelesen
        await live.check(st)
        await asyncio.sleep(0)
        await push.dismiss("1")   # gleich danach noch einmal (Markieren + Abgleich): nichts Doppeltes
    asyncio.run(run())
    assert got == [({"type": "dismiss", "chat": "1"}, False)]
    push.new_note("1")            # neue Meldung: das nächste Gelesen darf sie wieder wegnehmen
    asyncio.run(push.dismiss("1"))
    assert len(got) == 2


def test_vorschlaege_zusammenfuehren(client):
    from app import org
    assert org.norm_name("꧁☬Moro☬꧂") == "moro" and org.norm_name("Lúka  Meier (Arbeit)") == "luka meier"
    chats = [{"id": "w1", "title": "Luka Meier", "network": "whatsapp", "type": "single"},
             {"id": "i1", "title": "luka.meier", "network": "instagramgo", "type": "single"},
             {"id": "s1", "title": "Luka", "network": "snapchat", "type": "single"},
             {"id": "s2", "title": "Luka", "network": "snapchat", "type": "single"},       # zweiter Luka im selben Netzwerk: nicht dazu
             {"id": "w2", "title": "Familie", "network": "whatsapp", "type": "group"},
             {"id": "i2", "title": "Anna", "network": "instagram", "type": "single"},
             {"id": "m1", "title": "Luka Meier", "network": "matrix", "type": "single"}]    # Beeper selbst: nie
    got = org.suggest(chats, set(), set())
    assert len(got) == 1
    ids = {c["id"] for c in got[0]["chats"]}
    assert {"w1", "i1"} <= ids and len(ids & {"s1", "s2"}) == 1 and "m1" not in ids and got[0]["reason"] == "Gleicher Name"
    # schon zusammengeführt oder abgelehnt: kommt nicht mehr
    assert org.suggest(chats, {"w1", "i1"}, set()) == []   # übrig: zwei Snapchat-Chats – dasselbe Netzwerk wird nie vorgeschlagen
    assert client.post(f"{API}/merges/suggestions/dismiss", json={"chats": ["w1", "i1"]}).json() == {"ok": True}
    nope = org.nopes()
    assert ("i1", "w1") in nope
    assert all({"w1", "i1"} - {c["id"] for c in s["chats"]} for s in org.suggest(chats, set(), nope))
    assert client.post(f"{API}/merges/suggestions/dismiss", json={"chats": ["w1"]}).status_code == 422


def _future(seconds=3600):
    from datetime import datetime, timedelta, timezone
    return (datetime.now(timezone.utc) + timedelta(seconds=seconds)).strftime("%Y-%m-%dT%H:%M:%SZ")


def test_spaeter_senden_anlegen_aendern_loeschen(client):
    from datetime import datetime, timedelta, timezone
    r = client.post(f"{API}/chats/1/schedule", json={"text": "  Guten Morgen  ", "at": _future(), "silent": True, "reply_to": "5"})
    assert r.status_code == 200
    x = r.json()
    assert (x["chat"], x["target"], x["text"], x["status"], x["silent"], x["reply_to"]) == ("1", "1", "Guten Morgen", "pending", True, "5")
    assert any(i["id"] == x["id"] for i in client.get(f"{API}/scheduled").json()["items"])
    # ändern: Zeit und „nur wenn ich nichts schreibe“
    new = (datetime.now(timezone.utc) + timedelta(days=1)).isoformat()
    y = client.patch(f"{API}/scheduled/{x['id']}", json={"at": new, "silent": False}).json()
    assert y["silent"] is False and y["at"] != x["at"]
    # Fehler: Vergangenheit, Ida/WebUntis, leer, fremder Zielchat, Unsinn
    assert client.post(f"{API}/chats/1/schedule", json={"text": "x", "at": "2020-01-01T00:00:00Z"}).status_code == 400
    assert client.post(f"{API}/chats/ida/schedule", json={"text": "x", "at": _future()}).status_code == 400
    assert client.post(f"{API}/chats/1/schedule", json={"text": "   ", "at": _future()}).status_code == 400
    assert client.post(f"{API}/chats/1/schedule", json={"text": "x", "at": _future(), "target": "2"}).status_code == 400
    assert client.post(f"{API}/chats/1/schedule", json={"text": "x", "at": "morgen"}).status_code == 400
    assert client.delete(f"{API}/scheduled/{x['id']}").status_code == 200
    assert not any(i["id"] == x["id"] for i in client.get(f"{API}/scheduled").json()["items"])
    assert client.delete(f"{API}/scheduled/{x['id']}").status_code == 404


@pytest.mark.python_only
def test_spaeter_senden_takt(client, monkeypatch):
    """Der Takt sendet Fälliges; mit „nur wenn ich nichts schreibe“ nur, wenn man bis dahin nicht selbst geschrieben hat."""
    import asyncio
    import time
    from app import api, schedule
    sent, mine = [], []

    async def fake_send(chat_id, body):
        if body.text == "kaputt":
            raise api.HTTPException(502, "Beeper nicht erreichbar")
        sent.append((chat_id, body.text, body.reply_to))
        return {"ok": True}

    async def fake_fetch(chat_id, cursor, direction):
        return {"items": mine}
    monkeypatch.setattr(api, "send", fake_send)
    monkeypatch.setattr(api, "fetch_messages", fake_fetch)

    def make(text, silent=False, secs=120):
        r = client.post(f"{API}/chats/1/schedule", json={"text": text, "at": _future(secs), "silent": silent}).json()
        return r["id"], schedule._get(r["id"])["due"]

    def status(sid):
        return next((i for i in client.get(f"{API}/scheduled").json()["items"] if i["id"] == sid), None)

    # 1) normal: gesendet, danach nicht mehr in der Liste (ist jetzt eine echte Nachricht)
    a, due = make("Hallo")
    asyncio.run(schedule.run_due(now=due - 10))
    assert sent == [] and status(a)["status"] == "pending"   # noch nicht fällig
    asyncio.run(schedule.run_due(now=due + 1))
    assert sent == [("1", "Hallo", None)] and status(a) is None
    # 2) nur wenn ich nichts schreibe – nichts dazwischen: gesendet; Eigenes von VOR dem Planen und Reaktionen zählen nicht
    mine[:] = [{"isSender": True, "type": "TEXT", "text": "alt", "timestamp": "2020-01-01T00:00:00.000Z"},
               {"isSender": True, "type": "REACTION", "timestamp": "2099-01-01T00:00:00.000Z"}]
    b, due = make("Ruhig", silent=True)
    asyncio.run(schedule.run_due(now=due + 1))
    assert sent[-1][1] == "Ruhig"
    # 3) selbst geschrieben, nachdem geplant wurde: nicht gesendet, bleibt als „übersprungen“ sichtbar
    mine[:] = [{"isSender": True, "type": "TEXT", "text": "bin schon da", "timestamp": "2099-01-01T00:00:00.000Z"}]
    n = len(sent)
    c, due = make("Zu spät", silent=True)
    asyncio.run(schedule.run_due(now=due + 1))
    assert len(sent) == n and status(c)["status"] == "skipped" and "selbst geschrieben" in status(c)["note"]
    #    … und „Jetzt senden“ geht trotzdem
    assert client.post(f"{API}/scheduled/{c}/send").status_code == 200 and sent[-1][1] == "Zu spät" and status(c) is None
    # 4) Dienst war aus: viel zu spät → verpasst, nicht mehr gesendet
    d, due = make("Viel zu spät")
    n = len(sent)
    asyncio.run(schedule.run_due(now=due + schedule.GRACE_S + 60))
    assert len(sent) == n and status(d)["status"] == "missed"
    #    neu planen setzt es wieder auf „steht aus“
    assert client.patch(f"{API}/scheduled/{d}", json={"at": _future(600)}).json()["status"] == "pending"
    # 5) Senden schlägt fehl: noch zweimal versucht, dann „fehlgeschlagen“
    e, due = make("kaputt")
    now = due + 1
    for _ in range(schedule.MAX_TRIES):
        asyncio.run(schedule.run_due(now=now))
        now += schedule.RETRY_S + 1
    assert status(e)["status"] == "failed" and "Beeper nicht erreichbar" in status(e)["note"]
    for sid in (d, e):
        client.delete(f"{API}/scheduled/{sid}")


def test_automatisch_gelesen_pro_app(client):
    from app import push
    sms = "gmessages.l8tenever@gmail.com/1782000966145"   # so steht SMS (Google Messages) in Beeper
    assert client.put("/api/v1/nets/gmessages/autoread", json={"mode": "bogus"}).status_code == 400
    assert client.put("/api/v1/nets/Evil!/autoread", json={"mode": "open"}).status_code == 400
    assert client.put("/api/v1/nets/gmessages/autoread", json={"mode": "always"}).status_code == 200
    assert client.get("/api/v1/autoread").json()["nets"] == {"gmessages": "always"}
    assert push.autoread_of("c1", network=sms) == "always"          # App-Regel greift …
    assert push.autoread_of("c1", network="whatsapp") == ""         # … nur für diese App
    assert push.autoread_of("c1") == ""                             # ohne Netzwerk nichts
    assert client.put("/api/v1/chats/c1/autoread", json={"mode": "off"}).status_code == 200
    assert push.autoread_of("c1", network=sms) == ""                # "off" am Chat schlägt die App-Regel
    assert client.put("/api/v1/chats/c1/autoread", json={"mode": "open"}).status_code == 200
    assert push.autoread_of("c1", network=sms) == "open"            # eigene Einstellung schlägt die App-Regel
    client.put("/api/v1/chats/c1/autoread", json={"mode": ""})
    assert push.autoread_of("c1", network=sms) == "always"          # zurück auf „wie alle“
    client.post("/api/v1/merges", json={"chats": [{"id": "c1", "title": "A", "network": "gmessages"}, {"id": "c2", "network": "whatsapp"}]})
    assert push.autoread_of("c1", network=sms) == ""                # zusammengeführte Chats folgen keiner App-Regel
    client.delete("/api/v1/merges/c1")
    client.put("/api/v1/nets/gmessages/autoread", json={"mode": ""})
    assert client.get("/api/v1/autoread").json()["nets"] == {}


def test_beeper_sammelchat_netzwerke(client, monkeypatch):
    """Beeper-Sammelchat hat selbst kein Netzwerk („Chat“): es kommen die Konten der Chats dahinter, ein normaler Chat bleibt unberührt."""
    from app import api
    import asyncio

    class R:
        def __init__(self, d, code=200):
            self._d, self.status_code = d, code

        def json(self):
            return self._d

    chats = {"66675": {"accountID": "matrix", "merge": {"chatIDs": ["!i:x", "!w:x", "!i2:x"]}},
             "!i:x": {"accountID": "instagramgo.1"}, "!w:x": {"accountID": "whatsapp.2"}, "!i2:x": {"accountID": "instagramgo.1"}}

    async def rest_get(path, **params):
        d = chats.get(path.rsplit("/", 1)[1].replace("%21", "!").replace("%3A", ":"))
        return R(d) if d is not None else R({}, 404)
    monkeypatch.setattr(api, "rest_get", rest_get)
    api._nets_cache.clear()

    items = [{"id": "66675", "network": ""}, {"id": "5", "network": "whatsapp.2"}, {"id": "66637", "network": ""}, {"id": "ida", "network": ""}]
    out = asyncio.run(api.fill_nets(items))
    assert [c["network"] for c in out] == ["instagramgo.1|whatsapp.2", "whatsapp.2", "", ""]   # doppelte Konten einmal, Unbekanntes bleibt leer


def test_bearbeitet_zeigt_fruehere_fassungen(client, fake):
    from app.api import keep_deleted
    m = {"id": "e1", "at": "2026-11-12T10:00:00Z", "text": "Eins", "files": [], "deleted": False, "edited": False}
    keep_deleted("c8", [dict(m)])
    assert keep_deleted("c8", [{**m, "text": "Zwei", "edited": True}])[0]["prev"] == ["Eins"]
    out = keep_deleted("c8", [{**m, "text": "Drei", "edited": True}])[0]
    assert out["prev"] == ["Eins", "Zwei"]
    assert keep_deleted("c8", [{**m, "text": "Drei", "edited": True}])[0]["prev"] == ["Eins", "Zwei"]


@pytest.mark.python_only
def test_beeper_sammelchat_wird_aufgeteilt(client, monkeypatch):
    """Ein Sammelchat von Beeper (Instagram + WhatsApp in einem) erscheint als die Chats dahinter, jeder mit eigenem Netzwerk;
    Gruppen, die ihn noch enthalten, bekommen an seiner Stelle die Chats dahinter."""
    import asyncio
    from app import api, store
    asked = []

    class R:
        def __init__(self, data, code=200):
            self._d, self.status_code = data, code

        def json(self):
            return self._d
    chats = {"9": {"id": "!m:x", "localChatID": "9", "accountID": "matrix", "title": "Nils", "merge": {"chatIDs": ["!ig:x", "!wa:x", "!weg:x"]},
                   "preview": {"id": "50", "chatID": "!wa:x", "text": "Ja", "timestamp": "2026-11-18T16:16:17Z", "isSender": False}},
             "!ig:x": {"id": "!ig:x", "localChatID": "11", "accountID": "instagramgo.1", "title": "Nils", "type": "single", "lastActivity": "2026-07-29T01:41:24Z", "unreadCount": 0},
             "!wa:x": {"id": "!wa:x", "localChatID": "12", "accountID": "whatsapp.49", "title": "Nils Primel", "type": "single", "lastActivity": "2026-11-18T16:16:17Z", "unreadCount": 2}}

    async def rest_get(path, **params):
        asked.append(path)
        d = chats.get(path.rsplit("/", 1)[1].replace("%21", "!").replace("%3A", ":"))
        return R(d) if d else R({}, 404)

    async def msgs(chat_id, cursor, direction):
        return {"items": [{"id": "7", "text": "Hey", "timestamp": "2026-07-29T01:41:24Z"}] if chat_id == "11" else []}
    monkeypatch.setattr(api, "rest_get", rest_get)
    monkeypatch.setattr(api, "fetch_messages", msgs)
    monkeypatch.setattr(api, "_subs_cache", {})
    monkeypatch.setattr(api, "_last_cache", {})
    items = [{"id": "1", "title": "Luka", "network": "snapchat", "type": "single", "at": "2026-11-18T10:00:00Z", "unread": 0},
             {"id": "9", "title": "Nils", "network": "", "type": "single", "at": "2026-11-18T16:16:17Z", "unread": 2}]
    out = asyncio.run(api.split_merged([dict(c) for c in items], with_last=True))
    assert [(c["id"], c["network"], c["unread"]) for c in out] == [("12", "whatsapp.49", 2), ("1", "snapchat", 0), ("11", "instagramgo.1", 0)]
    assert out[0]["last"]["text"] == "Ja" and out[2]["last"]["text"] == "Hey" and out[0]["title"] == "Nils Primel"
    # einmalig auch in der App zusammengeführt, mit dem Namen aus Beeper
    g = store.groups()
    assert [sorted(m["id"] for m in ms) for ms in g.values()] == [["11", "12"]] and store.metas()[next(iter(g))]["name"] == "Nils"
    store.split(next(iter(g)))   # aufgelöst: kommt nicht wieder
    n = len(asked)
    asyncio.run(api.split_merged([dict(c) for c in items]))   # unverändert: aus dem Gedächtnis, keine neuen Aufrufe
    assert store.groups() == {}
    assert len(asked) == n
    # kein Sammelchat (404 / ohne merge): bleibt, wie er ist
    assert asyncio.run(api.split_merged([{"id": "5", "network": "", "at": "", "unread": 0}])) == [{"id": "5", "network": "", "at": "", "unread": 0}]

    # alte Gruppe mit dem Sammelchat als Profilbild und Standard: die Chats dahinter rücken an seine Stelle
    store.merge([{"id": "9", "title": "Nils", "network": ""}, {"id": "30", "title": "Nils", "network": "snapchat"}])
    store.set_meta("9", avatar="9", send="9")
    monkeypatch.setattr(api, "rest_chats", lambda: asyncio.sleep(0, []))
    r = client.get(f"{API}/merges").json()["items"]
    assert [[m["id"] for m in g["chats"]] for g in r] == [["11", "12", "30"]] and r[0]["id"] == "9"
    assert r[0]["avatar"] == "11" and r[0]["send"] == ""
    store.split("9")
    # Sammelchat (alter Eintrag am Handy) zu seinen eigenen Chats dazu zusammengeführt: er fällt raus, nichts kommt doppelt
    gid = client.post(f"{API}/merges", json={"chats": [{"id": "12", "title": "Nils Primel", "network": "whatsapp.49"},
                                                      {"id": "9", "title": "Nils", "network": "whatsapp.49"}, {"id": "30", "title": "Nils", "network": "snapchat"}]}).json()["id"]
    r = client.get(f"{API}/merges").json()["items"]
    assert [sorted(m["id"] for m in g["chats"]) for g in r] == [["11", "12", "30"]]
    store.split(gid)


@pytest.mark.python_only
def test_liste_liegt_fertig_bereit(client, fake, monkeypatch):
    """Die erste Seite kommt aus dem Speicher, solange sie jung ist; jede Änderung über die App (außer reinen Rechen-POSTs) baut sie neu."""
    import time

    from app import api, live

    async def still(state):   # Hintergrund-Abgleich (LIVE_POLL_S 0,2 s) fragt sonst zwischendurch Beeper und verfälscht die Zählung
        return None
    monkeypatch.setattr(live, "check", still)
    monkeypatch.setattr(live, "pause_s", lambda *a: (1000.0, 1000.0))   # setzt er SNAP_MAX_AGE neu, dann groß wie hier
    time.sleep(0.5)   # ein schon laufender Abgleich ist durch
    monkeypatch.setattr(api, "SNAP_MAX_AGE", 60.0)
    count = lambda: sum(1 for n, _ in fake.calls if n == "search_chats")  # noqa: E731
    a = client.get(f"{API}/chats").json()
    n = count()
    b = client.get(f"{API}/chats").json()
    assert count() == n and a == b   # sofort, ohne Beeper
    b["items"][0]["title"] = "verändert"
    assert client.get(f"{API}/chats").json() == a   # Kopie: was der Aufrufer ändert, bleibt draußen
    client.post(f"{API}/korrektur", json={"text": "hallo"})
    client.get(f"{API}/chats")
    assert count() == n   # Tippfehler-Prüfung ändert nichts an Chats
    client.post(f"{API}/chats/1/send", json={"text": "Hi"})
    client.get(f"{API}/chats")
    assert count() == n + 1   # nach dem Senden frisch
    client.get(f"{API}/chats", params={"q": "lu"})
    assert count() == n + 2   # Suche nie aus dem Speicher
    monkeypatch.setattr(live, "pause_s", lambda *a: (0.0, 0.0))   # Abgleich aus – auch der Hintergrund setzt dann 0
    monkeypatch.setattr(api, "SNAP_MAX_AGE", 0.0)
    client.get(f"{API}/chats")
    assert count() == n + 3   # Abgleich läuft nicht: immer frisch


@pytest.mark.python_only
def test_snap_wird_gesichert_und_bleibt(client, monkeypatch):
    """Ein Snap von jemand anderem mit Datei (SNAP-…) wird gesichert; liefert Beeper ihn später ohne Datei, zeigt die App weiter das Bild."""
    import asyncio

    from app import api, store
    page = {"items": [{"id": "s1", "timestamp": "2026-11-19T10:00:00Z", "senderID": "@k:x", "senderName": "Klara", "type": "IMAGE", "text": "", "isSender": False,
                       "attachments": [{"srcURL": "file:///C:/Users/Docker/AppData/Roaming/BeeperTexts/media/local.beeper.com/snap1", "type": "img",
                                        "mimeType": "image/jpeg", "fileName": "SNAP-123.jpg"}]}], "hasMore": False}
    got = []

    async def fake_fetch(chat_id, cursor, direction):
        return page

    async def fake_media(src, mime):
        got.append(src)
        return b"\xff\xd8jpeg", "image/jpeg"
    monkeypatch.setattr(api, "fetch_messages", fake_fetch)
    monkeypatch.setattr(api, "fetch_media", fake_media)

    async def run():
        api.shape_messages(await fake_fetch("77", "", "before"), "77")
        for _ in range(20):
            await asyncio.sleep(0.01)
    asyncio.run(run())
    assert got and store.load_file(got[0]) == (b"\xff\xd8jpeg", "image/jpeg")
    page["items"][0]["attachments"] = []   # Beeper hat die Datei entfernt
    m = client.get(f"{API}/chats/77/messages").json()["items"][0]
    assert m["files"][0]["name"] == "SNAP-123.jpg"
    monkeypatch.undo()
    r = client.get(f"{API}/media", params={"src": m["files"][0]["src"], "mime": "image/jpeg"})
    assert r.status_code == 200 and r.content == b"\xff\xd8jpeg"


def test_sticker_favorites(client, fake):
    # Sticker aus einer Nachricht merken: Datei wird geholt und gesichert, doppelt gibt es ihn nicht
    r = client.post(f"{API}/stickers", json={"src": "mxc://x/img", "mime": "image/png"})
    assert r.status_code == 200 and r.json()["already"] is False
    sid = r.json()["id"]
    dup = client.post(f"{API}/stickers", json={"src": "mxc://x/img", "mime": "image/png"})
    assert dup.json()["id"] == sid and dup.json()["already"] is True
    # Gleicher Sticker unter anderer Quelle wird per SHA-256 als bereits favorisiert erkannt
    chk = client.get(f"{API}/stickers/check", params={"src": "mxc://x/other", "mime": "image/png"})
    assert chk.status_code == 200 and chk.json() == {"id": sid, "favorite": True}
    items = client.get(f"{API}/stickers").json()["items"]
    assert [x["id"] for x in items] == [sid] and items[0]["src"] == "mxc://x/img"
    f = client.get(f"{API}/stickers/{sid}")
    assert f.status_code == 200 and f.headers["content-type"].startswith("image/") and f.content
    assert client.post(f"{API}/stickers", json={"src": "javascript:alert(1)"}).status_code == 400
    assert client.get(f"{API}/stickers/check", params={"src": "javascript:alert(1)"}).status_code == 400
    assert client.get(f"{API}/stickers/../../etc").status_code == 404
    # als Sticker senden (nicht als Foto)
    fake.rest.clear()
    r = client.post(f"{API}/chats/1/upload", files={"file": ("sticker.webp", b"RIFF0000WEBPVP8 ", "image/webp")}, data={"sticker": "true"})
    assert r.status_code == 200 and r.json()["type"] == "sticker"
    send = [x for x in fake.rest if x[0] == "POST"][-1]
    assert send[2]["attachment"]["type"] == "sticker"
    # entfernen
    assert client.delete(f"{API}/stickers/{sid}").status_code == 200
    assert client.get(f"{API}/stickers/check", params={"src": "mxc://x/other", "mime": "image/png"}).json() == {"id": sid, "favorite": False}
    assert client.get(f"{API}/stickers").json()["items"] == []
    assert client.get(f"{API}/stickers/{sid}").status_code == 404


@pytest.mark.python_only
def test_tote_chats(client, monkeypatch):
    from app import api

    class R:
        def __init__(self, code):
            self.status_code = code

    async def fake(path, **kw):
        return R(404 if path.endswith("/111") else 503 if path.endswith("/333") else 200)
    monkeypatch.setattr(api, "rest_get", fake)
    monkeypatch.setattr(api, "_alive_cache", {})
    d = client.post("/api/v1/chats/alive", json={"ids": ["111", "222", "333", "ida", "untis:x", "111"]}).json()
    assert d["gone"] == ["111"]   # nur sicher unbekannte (404); Beeper-Fehler und eigene Chats bleiben


def test_entwuerfe(client):
    import time
    T = time.time() * 1000
    # gesammelt speichern; ein älterer Stand (anderes Gerät) überschreibt nichts, ein neuerer schon; leer = gelöscht
    r = client.post(f"{API}/drafts", json={"items": {"a": {"t": "Hallo", "at": T + 2000}, "b": {"t": "Hi", "at": T + 1000}}})
    assert r.status_code == 200 and r.json()["items"]["a"]["t"] == "Hallo"
    client.post(f"{API}/drafts", json={"items": {"a": {"t": "alt", "at": T + 1500}}})
    assert client.get(f"{API}/drafts").json()["items"]["a"] == {"t": "Hallo", "at": T + 2000}
    client.post(f"{API}/drafts", json={"items": {"a": {"t": "", "at": T + 3000}}})
    items = client.get(f"{API}/drafts").json()["items"]
    assert items["a"]["t"] == "" and items["b"]["t"] == "Hi"
    client.post(f"{API}/drafts", json={"items": {"a": {"t": "wieder", "at": T + 2500}}})   # älter als das Löschen: bleibt gelöscht
    assert client.get(f"{API}/drafts").json()["items"]["a"]["t"] == ""


def test_poll_erkannt():
    from app import api
    poll = {"id": "1", "text": "Welcher Tag?", "isSender": False, "isHidden": False, "isDeleted": False}
    normal = {"id": "2", "type": "TEXT", "text": "Hi", "isSender": False, "isDeleted": False}
    hinweis = {"id": "3", "text": "X left the chat"}
    assert api.message(poll)["poll"] and not api.message(poll)["sys"]
    assert not api.message(normal)["poll"]
    assert not api.message(hinweis)["poll"] and api.message(hinweis)["sys"]


@pytest.mark.python_only
def test_lesezeichen(client, monkeypatch):
    """Nachrichten merken (mit Notiz): Liste, Info-Seite, Suche nur Gemerkte und Fund über die Notiz in der normalen Suche."""
    from app import api

    class R:
        status_code = 200

        def json(self):
            return {"items": [{"id": "7", "type": "TEXT", "text": "Montag 8 bis 16 Uhr", "timestamp": "2026-11-10T09:00:00Z", "senderName": "Chef"}]}

    async def rest_get(path, **params):
        return R()
    monkeypatch.setattr(api, "rest_get", rest_get)
    foto = {"id": "8", "at": "2026-11-11T09:00:00Z", "text": "", "files": [{"kind": "image", "src": "mxc://x", "name": "plan.jpg"}], "pending": True}
    assert client.put(f"{API}/bookmarks/1/7", json={"msg": {"id": "7", "at": "2026-11-10T09:00:00Z", "text": "Montag 8 bis 16 Uhr"}}).json()["note"] == ""
    assert client.put(f"{API}/bookmarks/1/8", json={"msg": foto, "note": "Schichtplan"}).status_code == 200
    assert client.put(f"{API}/bookmarks/1/7", json={"note": " Arbeitszeiten "}).json()["msg"]["text"] == "Montag 8 bis 16 Uhr"   # Notiz ändern, Kopie bleibt
    assert client.put(f"{API}/bookmarks/1/9", json={}).status_code == 400
    assert client.put(f"{API}/bookmarks/1/a%20b", json={"note": "x"}).status_code == 400
    lite = client.get(f"{API}/bookmarks").json()["items"]
    assert [(x["chat"], x["id"], x["note"]) for x in lite] == [("1", "8", "Schichtplan"), ("1", "7", "Arbeitszeiten")] and "msg" not in lite[0]
    full = client.get(f"{API}/chats/1/bookmarks").json()["items"]
    assert full[0]["files"][0]["name"] == "plan.jpg" and "pending" not in full[0] and full[1]["bookmark"]["note"] == "Arbeitszeiten"
    assert client.get(f"{API}/chats/2/bookmarks").json()["items"] == []
    # nur Gemerkte: Suchbegriff in Text, Dateiname oder Notiz; Medienart
    s = lambda **p: [x["id"] for x in client.get(f"{API}/chats/1/search", params=p).json()["items"]]
    assert s(bm="1") == ["8", "7"] and s(bm="1", q="arbeitszeiten") == ["7"] and s(bm="1", q="plan") == ["8"] and s(bm="1", media="image") == ["8"]
    assert s(bm="1", q="montag arbeit") == ["7"] and s(bm="1", q="dienstag") == []
    # normale Suche: Beeper findet „Montag“; über die Notiz kommt das Foto vorne dazu, doppelt wird nichts
    assert s(q="Montag") == ["7"]
    assert s(q="Schichtplan") == ["8", "7"]
    client.delete(f"{API}/bookmarks/1/8")
    assert [x["id"] for x in client.get(f"{API}/bookmarks").json()["items"]] == ["7"]


def test_snap_nur_per_knopf(client, monkeypatch):
    """„Snaps als gesehen markieren: Nur per Knopf“: Chat mit ungeöffnetem Snap bleibt in Beeper ungelesen – außer über den Knopf."""
    import asyncio
    from app import api, push
    calls = []

    async def fake_newest(cid, out=None):
        if out is not None:
            out["snap"] = True
        return "5", "snapchat.me"

    async def fake_send(cid, mid):
        calls.append(("read", cid))

    async def fake_open(cid, mid):
        calls.append(("open", cid))
    monkeypatch.setattr(api, "newest_incoming", fake_newest)
    monkeypatch.setattr(api, "send_read", fake_send)
    monkeypatch.setattr(api, "open_in_beeper", fake_open)
    push.set_prefs({"snap_seen": "button"})
    try:
        async def run(snaps):
            await api.read_chat("7", snaps)
            await asyncio.sleep(0)   # open_in_beeper läuft als Aufgabe
        asyncio.run(run(False))
        assert calls == []
        asyncio.run(run(True))
        assert calls == [("open", "7")]
        assert api.unread_snap([{"type": "IMAGE", "isUnread": True}]) and not api.unread_snap([{"type": "IMAGE", "isUnread": True, "isSender": True}])
    finally:
        push.set_prefs({"snap_seen": "open"})


def test_norm_name_unsichtbare_zeichen():
    from app import org
    assert org.norm_name("Le\u00adna\u200b\u200f \u200cMül\ufeffler") == "lena muller"
    sugg = org.suggest([
        {"id": "a", "title": "Le\u00adna", "network": "whatsapp", "type": "single"},
        {"id": "b", "title": "Lena", "network": "signal", "type": "single"},
    ], set(), set())
    assert len(sugg) == 1 and {c["id"] for c in sugg[0]["chats"]} == {"a", "b"}


@pytest.mark.python_only
def test_ui_sync_und_hintergrundbilder(client):
    from app import bus, store
    init = client.get(f"{API}/ui").json()
    assert init["rev"] == 0
    assert init["pv"]["btn"] is False and init["pv"]["media"] is True
    assert init["bg"]["info"] is False and init["bg"]["info_dim"] is None

    # Hintergrundbild hochladen + abrufen + Validierung
    assert client.put(f"{API}/bg/image", files={"file": ("x.svg", b"<svg/>", "image/svg+xml")}).status_code == 400
    assert client.put(f"{API}/bg/image", files={"file": ("empty.jpg", b"", "image/jpeg")}).status_code == 400
    assert client.get(f"{API}/bg/image/not-hex").status_code == 400
    assert client.get(f"{API}/bg/image/{'0' * 32}").status_code == 404

    r1 = client.put(f"{API}/bg/image", files={"file": ("bg1.jpg", b"\xff\xd8\xff\xe0img1", "image/jpeg")})
    r2 = client.put(f"{API}/bg/image", files={"file": ("bg2.png", b"\x89PNGimg2", "image/png")})
    assert r1.status_code == 200 and r2.status_code == 200
    bid1, bid2 = r1.json()["id"], r2.json()["id"]
    img = client.get(f"{API}/bg/image/{bid1}")
    assert img.status_code == 200 and img.content == b"\xff\xd8\xff\xe0img1"
    assert img.headers["content-type"] == "image/jpeg"
    assert img.headers["x-content-type-options"] == "nosniff"

    # UI-Einstellungen speichern + SSE-Event prüfen + partielle Updates + Clamping
    q = bus.subscribe()
    try:
        saved = client.put(f"{API}/ui", json={
            "pv": {"on": True, "btn": True, "secs": 10, "chats": {"c1": 1}},
            "bg": {
                "all": f"img:{bid1}", "chats": {"c2": "avatar", "c3": "none", "bad": "http://evil"},
                "dim": -200, "dims": {"c2": 60}, "blur": 20, "pos": "top",
                "info": True, "infos": {"c1": 1}, "info_dim": -40, "info_dims": {"c1": 80},
            },
        }).json()
        assert saved["rev"] == 1
        assert saved["pv"] == {"on": True, "media": True, "names": False, "secs": 10, "start": False, "btn": True, "chats": {"c1": 1}}
        assert saved["bg"]["all"] == f"img:{bid1}" and saved["bg"]["dim"] == -60 and saved["bg"]["pos"] == "top"
        assert saved["bg"]["chats"] == {"c2": "avatar", "c3": "none"}
        assert saved["bg"]["info"] is True and saved["bg"]["info_dim"] == -40 and saved["bg"]["info_dims"] == {"c1": 80}
        ev = q.get_nowait()
        assert ev == {"type": "ui", "rev": 1}
    finally:
        bus.unsubscribe(q)

    # Partielles Update lässt bg und übrige pv-Felder unberührt
    p2 = client.put(f"{API}/ui", json={"pv": {"on": False}}).json()
    assert p2["rev"] == 2 and p2["pv"]["btn"] is True and p2["bg"]["all"] == f"img:{bid1}"

    # Nicht mehr referenzierte Bilder (> 5 min alt) werden aufgeräumt
    with store._lock:
        store._bgs().execute("UPDATE bgs SET at=? WHERE id=?", (time.time() - 600, bid2))
        store.db().commit()
    client.put(f"{API}/ui", json={"bg": {"info_dim": None}})
    assert client.get(f"{API}/bg/image/{bid1}").status_code == 200
    assert client.get(f"{API}/bg/image/{bid2}").status_code == 404


@pytest.mark.python_only
def test_tote_zusammenfuehrungen_pruefen_und_ersetzen(client, monkeypatch):
    from app import api, org, push, store

    # Gruppe 1: primärer Chat g1_old ist tot (404), hat aber passenden Ersatz g1_new auf gleichem Konto (mit \u00ad im Namen)
    # Gruppe 2: g2_dead_sig ist tot (Signal), g2_live_sig ist aber bereits lebendiges Signal-Mitglied derselben Gruppe
    # Gruppe 3: 2 Chats, g3_old (= grp) wird ohne Ersatz entfernt → Gruppe löst sich auf, Einstellungen wandern zum Überlebenden
    store.merge([{"id": "g1_old", "title": "Max\u00ad Mustermann", "network": "signal.1"},
                 {"id": "g1_live", "title": "Max Mustermann", "network": "whatsapp.1"}])
    store.set_meta("g1_old", name="Maxi", avatar="g1_old", send="g1_old")
    assert client.put(f"{API}/chats/g1_old/vis", json={"mode": "new", "title": "Maxi"}).status_code == 200
    push.set_autoread("g1_old", "always")
    push.mute("g1_old", 0)
    lid = client.post(f"{API}/labels", json={"name": "Familie"}).json()["created"]
    assert client.put(f"{API}/labels/{lid}/chats/g1_old", json={"on": True, "title": "Maxi"}).status_code == 200

    store.merge([{"id": "g2_live_wa", "title": "Lisa", "network": "whatsapp.1"},
                 {"id": "g2_dead_sig", "title": "Lisa", "network": "signal.1"},
                 {"id": "g2_live_sig", "title": "Lisa Neu", "network": "signal.2"}])

    store.merge([{"id": "g3_old", "title": "Tom", "network": "signal.1"},
                 {"id": "g3_surv", "title": "Tom", "network": "whatsapp.1"}])
    assert client.put(f"{API}/chats/g3_old/vis", json={"mode": "hidden", "title": "Tom"}).status_code == 200
    store.save_ui_settings({"pv": {"chats": {"g1_old": 1, "g3_old": 1}}, "bg": {"chats": {"g1_old": "avatar"}, "infos": {"g1_old": 1}}})

    live_chats = [
        {"id": "g1_live", "title": "Max Mustermann", "accountID": "whatsapp.1", "type": "single", "lastActivity": "2026-11-24T10:00:00Z"},
        {"id": "g1_new", "title": "Max Mustermann", "accountID": "signal.2", "type": "single", "lastActivity": "2026-11-25T10:00:00Z"},
        {"id": "g2_live_wa", "title": "Lisa", "accountID": "whatsapp.1", "type": "single", "lastActivity": "2026-11-24T10:00:00Z"},
        {"id": "g2_live_sig", "title": "Lisa Neu", "accountID": "signal.2", "type": "single", "lastActivity": "2026-11-25T10:00:00Z"},
        {"id": "g3_surv", "title": "Tom", "accountID": "whatsapp.1", "type": "single", "lastActivity": "2026-11-24T10:00:00Z"},
    ]
    live_ids = {c["id"] for c in live_chats}

    class R:
        def __init__(self, d, code=200):
            self._d, self.status_code = d, code

        def json(self):
            return self._d

    async def fake_rest_chats():
        return live_chats[:3]   # signal-Konto absichtlich nicht komplett in den letzten 200 → _live_for_dead holt per Konto nach

    async def fake_rest_get(path, **kw):
        if path == "/v1/accounts":
            return R([{"accountID": "signal.2"}, {"accountID": "whatsapp.1"}])
        if path == "/v1/chats":
            aid = (kw.get("accountIDs") or [""])[0]
            return R({"items": [c for c in live_chats if c["accountID"] == aid]})
        cid = path.rsplit("/", 1)[-1]
        if cid in live_ids:
            return R({"id": cid, "accountID": next(c["accountID"] for c in live_chats if c["id"] == cid)})
        return R({}, 404)

    monkeypatch.setattr(api, "rest_chats_safe", fake_rest_chats)
    monkeypatch.setattr(api, "rest_get", fake_rest_get)
    api._alive_cache.clear()
    api._nets_cache.clear()

    dead = client.get(f"{API}/merges/dead", params={"fresh": "true"}).json()["items"]
    by_old = {x["old"]["id"]: x for x in dead}
    assert set(by_old) == {"g1_old", "g2_dead_sig", "g3_old"}
    assert by_old["g1_old"]["best"]["id"] == "g1_new" and by_old["g1_old"]["already"] is False
    assert by_old["g2_dead_sig"]["already"] is True and by_old["g2_dead_sig"]["best"] is None
    assert by_old["g3_old"]["best"] is None and by_old["g3_old"]["already"] is False

    # Gesammelt ersetzen/entfernen
    rev_before = store.ui_settings()["rev"]
    res = client.post(f"{API}/merges/replace", json={"ops": [
        {"grp": "g1_old", "old": "g1_old", "new": {"id": "g1_new", "title": "Max Mustermann", "network": "signal.2"}},
        {"grp": "g2_live_wa", "old": "g2_dead_sig", "new": None},
        {"grp": "g3_old", "old": "g3_old", "new": None},
    ]})
    assert res.status_code == 200
    groups = store.groups()
    assert set(groups) == {"g1_new", "g2_live_wa"}
    assert [m["id"] for m in groups["g1_new"]] == ["g1_new", "g1_live"]
    assert [m["id"] for m in groups["g2_live_wa"]] == ["g2_live_wa", "g2_live_sig"]
    assert store.metas()["g1_new"] == {"name": "Maxi", "avatar": "g1_new", "send": "g1_new"}
    ost = org.state()
    vis_by = {x["id"]: x["mode"] for x in ost["chats"]}
    assert vis_by.get("g1_new") == "new" and "g1_old" not in vis_by
    assert vis_by.get("g3_surv") == "hidden" and "g3_old" not in vis_by
    assert push.autoreads().get("g1_new") == "always"
    assert "g1_new" in push.mutes() and "g1_old" not in push.mutes()
    assert any(l["id"] == lid and any(c["id"] == "g1_new" for c in l["chats"]) for l in ost["labels"])
    ui_after = store.ui_settings()
    assert ui_after["rev"] > rev_before
    assert ui_after["pv"]["chats"].get("g1_new") == 1 and "g1_old" not in ui_after["pv"]["chats"]
    assert ui_after["pv"]["chats"].get("g3_surv") == 1 and "g3_old" not in ui_after["pv"]["chats"]
    assert ui_after["bg"]["chats"].get("g1_new") == "avatar" and ui_after["bg"]["infos"].get("g1_new") == 1

    # Aufräumen
    store.split("g1_new")
    store.split("g2_live_wa")
    client.delete(f"{API}/labels/{lid}")
    client.put(f"{API}/chats/g1_new/vis", json={"mode": ""})
    client.put(f"{API}/chats/g3_surv/vis", json={"mode": ""})
    push.set_autoread("g1_new", "")
    push.unmute("g1_new")


@pytest.mark.python_only
def test_eigene_namen_und_zusammenfuehrung(client):
    from app import bus, stats, store

    assert client.get(f"{API}/names").json() == {"names": {}}
    assert client.put(f"{API}/chats/bad id/name", json={"name": "Test"}).status_code == 400

    q = bus.subscribe()
    try:
        r = client.put(f"{API}/chats/c1/name", json={"name": "  Yoda   Privat  "})
        assert r.status_code == 200
        assert r.json() == {"ok": True, "id": "c1", "name": "Yoda Privat", "merged": False, "names": {"c1": "Yoda Privat"}}
        assert client.get(f"{API}/names").json() == {"names": {"c1": "Yoda Privat"}}
        assert client.get(f"{API}/org").json() == {"chats": [], "nets": {}, "labels": []}
        assert q.get_nowait() == {"type": "names"}
        assert stats._meta_map()["c1"]["title"] == "Yoda Privat"

        # Zusammenführen erbt den eigenen Namen des Mitglieds in merge_meta.name
        store.merge([{"id": "c1", "title": "yoda8470", "network": "discord"}, {"id": "c2", "title": "yoda8470", "network": "whatsapp"}])
        assert store.metas()["c1"]["name"] == "Yoda Privat"

        # Umbenennen auf der Gruppe aktualisiert merge_meta.name und sendet type="merges"
        r2 = client.put(f"{API}/chats/c1/name", json={"name": "Leon"})
        assert r2.status_code == 200 and r2.json() == {"ok": True, "id": "c1", "name": "Leon", "merged": True}
        assert store.metas()["c1"]["name"] == "Leon"
        assert q.get_nowait() == {"type": "merges"}

        # Zurücksetzen auf Originalname
        r3 = client.put(f"{API}/chats/c1/name", json={"name": ""})
        assert r3.status_code == 200 and r3.json()["name"] == ""
        assert store.metas()["c1"]["name"] == ""
        assert q.get_nowait() == {"type": "merges"}
    finally:
        bus.unsubscribe(q)
        store.split("c1")
        client.put(f"{API}/chats/c1/name", json={"name": ""})
        assert client.get(f"{API}/names").json() == {"names": {}}


@pytest.mark.python_only
def test_gelesen_abgleich_ueber_geraete(client, fake, monkeypatch):
    from app import api, bus

    monkeypatch.setattr(api, "_read_hold", {})
    q = bus.subscribe()
    try:
        # Beeper meldet Chat "2" mit 4 ungelesenen Nachrichten (letzte Aktivität aus fake)
        items_before = client.get(f"{API}/chats").json()["items"]
        c2 = next(c for c in items_before if c["id"] == "2")
        assert c2["unread"] == 4

        # Handy markiert Chat "2" als gelesen -> Event sofort auf bus, _read_hold hält /chats auf 0, auch wenn Beeper noch 4 liefert
        r = client.post(f"{API}/chats/2/read", json={"at": c2["at"]})
        assert r.status_code == 200
        ev = q.get_nowait()
        assert ev["type"] == "read" and ev["id"] == "2" and "2" in ev["ids"] and ev["at"] == c2["at"]

        items_after = client.get(f"{API}/chats").json()["items"]
        assert next(c for c in items_after if c["id"] == "2")["unread"] == 0
        # Auch apply_read_hold auf /pins hält ungelesen auf 0
        assert api.apply_read_hold([{"id": "2", "at": c2["at"], "unread": 4}])[0]["unread"] == 0

        # Neuere Nachricht (at > hold_at) löst den Read-Hold automatisch wieder
        assert api.apply_read_hold([{"id": "2", "at": "2099-01-01T00:00:00Z", "unread": 1}])[0]["unread"] == 1

        # Als ungelesen markieren räumt den Hold wieder weg und sendet type="unread"
        api._read_hold["2"] = (c2["at"], 1e18, False)
        r_un = client.post(f"{API}/chats/2/unread", json={})
        assert r_un.status_code == 200
        ev_un = q.get_nowait()
        assert ev_un["type"] == "unread" and ev_un["id"] == "2" and "2" not in api._read_hold
    finally:
        bus.unsubscribe(q)
        api._read_hold.clear()
        api._pins = api._chats_cache = None




def test_eigenes_profilbild(client):
    """Eigenes Bild pro Chat (auch Gruppe/zusammengeführt): geht vor Beeper, lässt sich entfernen; Ida/Untis/gesicherte gehen nicht."""
    from tests.conftest import PNG
    png = base64.b64decode(PNG)
    assert client.get(f"{API}/avatars").json() == {"avatars": {}}
    r = client.put(f"{API}/avatar/grp:abc", files={"file": ("a.png", png, "image/png")})
    assert r.status_code == 200 and "grp:abc" in r.json()["avatars"]
    g = client.get(f"{API}/avatar/grp:abc")
    assert g.status_code == 200 and g.content == png and g.headers["content-type"] == "image/png"
    for bad in ("untis:x", "kept:x"):
        assert client.put(f"{API}/avatar/{bad}", files={"file": ("a.png", png, "image/png")}).status_code == 400
    assert client.delete(f"{API}/avatar/grp:abc").json()["avatars"] == {}


def test_question_mark_added():
    """Korrektur hängt bei erkennbaren Fragen ein „?“ an – vorsichtig, Ausrufe und Aussagen bleiben."""
    from app.api import is_question
    yes = ["und wie ist es mit Herr Rosskopf gelaufen", "hast du morgen Zeit", "Kannst du mich abholen", "was machst du Freitag",
           "Ok und wann kommst du", "ist es weit", "Achso wo genau", "are you coming"]
    no = ["wie geil", "Ist gut dort", "Kann sein", "passt", "ich komme morgen", "was machst du Freitag?", "wie ist es 😂",
          "Wie geil ist das denn", "ja", "hast"]
    assert [t for t in yes if not is_question(t)] == []
    assert [t for t in no if is_question(t)] == []


def test_korrektur_adds_question_mark_without_ai(client, monkeypatch):
    from app import api

    async def opts():
        return {"engine": "haiku", "vorfilter": True, "kontext": False, "kontext_n": 5}
    async def no_ai(*a, **k):
        raise AssertionError("richtig geschrieben: keine KI")
    monkeypatch.setattr(api, "fix_options", opts)
    monkeypatch.setattr(api, "fix_haiku", no_ai)
    monkeypatch.setattr(api, "fix_t5", no_ai)
    d = client.post("/api/v1/korrektur", json={"text": "hast du morgen Zeit"}).json()
    assert d["changed"] and d["text"] == "hast du morgen Zeit?" and d["engine"] == "regel"
    assert client.post("/api/v1/korrektur", json={"text": "ich habe morgen Zeit"}).json()["changed"] is False


def test_prefs_keys_roundtrip(client):
    """Eigene Tastenkürzel liegen im Dienst (für alle Geräte); Unsinn wird abgelehnt."""
    import json as _j
    k = _j.dumps({"search": "Ctrl+Shift+KeyK", "ai": ""})
    assert client.put("/api/v1/prefs", json={"keys": k}).json()["keys"] == k
    assert client.get("/api/v1/prefs").json()["keys"] == k
    assert client.put("/api/v1/prefs", json={"keys": "{kaputt"}).status_code == 400
    assert client.put("/api/v1/prefs", json={"keys": _j.dumps({"search": "<script>"})}).status_code == 400
    assert client.put("/api/v1/prefs", json={"keys": ""}).json()["keys"] == ""


@pytest.mark.python_only
def test_whatsapp_kanal_und_nur_lesen(client, monkeypatch):
    """Kanal (WhatsApp, nur lesen, nur man selbst drin): „channel“, Absender = Kanal statt Bridge-Bot; SMS-Dienst ohne Antworten: nur „read_only“."""
    from app import api
    me = {"items": [{"id": "@me:beeper.com", "isSelf": True}], "total": 1}
    kanal = {"localChatID": "k1", "title": "joko", "accountID": "whatsapp.49", "type": "group", "isReadOnly": True, "participants": me, "capabilities": {"reaction": 2}}
    sms = {"localChatID": "s1", "title": "TikTok", "accountID": "gmessages.x", "type": "single", "isReadOnly": True, "participants": {"items": [], "total": 2}}
    gruppe = {"localChatID": "g1", "title": "Klasse", "accountID": "whatsapp.49", "type": "group", "isReadOnly": False, "participants": {"items": [], "total": 20}}
    assert [api.ro_kind(x) for x in (kanal, sms, gruppe)] == ["c", "r", ""]
    api._caps.clear()

    class R:
        status_code = 200
        def __init__(self, d): self.d = d
        def json(self): return self.d

    async def rest_get(path, **kw):
        return R(kanal if path.endswith("/k1") else gruppe)

    async def fetch(chat_id, cursor, direction, with_snaps=True):
        return {"items": [{"id": "5", "timestamp": "2026-11-29T19:49:41Z", "text": "ich schaue wsmds", "senderID": "@whatsappbot:beeper.local",
                           "senderName": "@whatsappbot:beeper.local", "isSender": False, "type": "TEXT", "isDeleted": False}], "hasMore": False}
    monkeypatch.setattr(api, "rest_get", rest_get)
    monkeypatch.setattr(api, "fetch_messages", fetch)
    d = client.get("/api/v1/chats/k1/messages").json()
    assert d["channel"] is True and d["read_only"] is True and d["items"][0]["sender"] == "joko"
    d = client.get("/api/v1/chats/g1/messages").json()
    assert "channel" not in d and "read_only" not in d
    items = [{"id": "k1", "type": "group", "last": {"text": "x", "sender": "@whatsappbot:beeper.local"}}, {"id": "g1", "type": "group", "last": None}]
    api.apply_ro(items)
    assert items[0]["channel"] and items[0]["read_only"] and items[0]["last"]["sender"] == "" and "channel" not in items[1]
    api.note_ro([{**kanal, "isReadOnly": False}])   # Beeper meldet es nicht mehr: vergessen
    assert api.ro_of("k1") == ""


@pytest.mark.python_only
def test_merge_ohne_luecke(client, monkeypatch):
    """Zusammengeführt: Hat WhatsApp noch ältere Seiten, steht ein älterer Instagram-Beitrag nicht schon über dieser Lücke, sondern kommt
    erst beim Weiterblättern – zusammen mit den fehlenden WhatsApp-Nachrichten (Sprachnachrichten), in der richtigen Reihenfolge."""
    from app import api, store
    wa = [{"id": str(i), "sortKey": str(100 + i), "timestamp": f"2026-11-29T19:2{i}:00Z", "text": f"wa{i}", "type": "TEXT", "isDeleted": False} for i in (5, 6)]
    wa_old = [{"id": "3", "sortKey": "103", "timestamp": "2026-11-29T19:10:00Z", "text": "", "type": "VOICE", "isDeleted": False}]
    ig = [{"id": "9", "sortKey": "500", "timestamp": "2026-11-26T12:00:00Z", "text": "ig alt", "type": "TEXT", "isDeleted": False}]

    async def fake(chat_id, cursor, direction, with_snaps=True):
        if chat_id == "wa":
            return {"items": list(reversed(wa)), "hasMore": True, "oldestCursor": "105"} if not cursor else {"items": wa_old, "hasMore": False}
        return {"items": ig, "hasMore": False, "oldestCursor": "500"} if not cursor else {"items": [], "hasMore": False}
    monkeypatch.setattr(api, "fetch_messages", fake)
    client.post("/api/v1/merges", json={"chats": [{"id": "wa", "network": "whatsapp"}, {"id": "ig", "network": "instagram"}]})
    d = client.get("/api/v1/chats/wa/messages").json()
    assert [m["id"] for m in d["items"]] == ["wa~5", "wa~6"] and d["more"]   # „ig alt“ wartet
    d2 = client.get("/api/v1/chats/wa/messages", params={"cursor": d["oldest"]}).json()
    assert [m["id"] for m in d2["items"]] == ["ig~9", "wa~3"]
    for g in list(store.groups()):
        client.delete(f"/api/v1/merges/{g}")


@pytest.mark.python_only
def test_whatsapp_communities(client, monkeypatch):
    """Communities aus Beepers Spaces: Konto-Spaces („WhatsApp (+49…)“) fallen weg, Räume werden zu lokalen Chat-IDs, die Gruppe mit dem
    Namen der Community ist die Ankündigungsgruppe."""
    from app import api, communities, snapdb
    out = ("S:!bk:beeper.local|BK\t!a:beeper.local\nS:!bk:beeper.local|BK\t!b:beeper.local\nS:!bk:beeper.local|BK\t!a:beeper.local\n"
           "S:!wa:beeper.local|WhatsApp (+4917)\t!a:beeper.local\nS:!wa:beeper.local|WhatsApp (+4917)\t!c:beeper.local\nkaputt\n")
    sp = snapdb.parse_spaces(out)
    assert sp["!bk:beeper.local"] == {"title": "BK", "rooms": ["!a:beeper.local", "!b:beeper.local"]}

    async def spaces():
        return sp

    async def rest_chats():
        return [{"id": "!a:beeper.local", "localChatID": "11", "title": "BK"}]

    class R:
        status_code = 200
        def json(self): return {"localChatID": "12", "title": "Mathe"}

    async def rest_get(path, **kw):
        return R()
    monkeypatch.setattr(snapdb, "spaces", spaces)
    monkeypatch.setattr(api, "rest_chats", rest_chats)
    monkeypatch.setattr(api, "rest_get", rest_get)
    communities._cache = None
    items = client.get("/api/v1/communities").json()["items"]
    assert len(items) == 1 and items[0]["title"] == "BK" and items[0]["id"].startswith("comm:")
    assert items[0]["chats"] == [{"id": "11", "title": "BK"}, {"id": "12", "title": "Mathe"}] and items[0]["announce"] == "11"
    communities._cache = None
