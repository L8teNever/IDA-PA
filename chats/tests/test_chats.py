"""IDA Chats: Liste, Nachrichten, Senden/Antworten, Bilder, Sprachnachricht, live, Oberfläche."""
import base64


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


def test_bild_und_sprachnachricht(client, fake):
    r = client.get(f"{API}/image", params={"src": "mxc://x/img"})
    assert r.status_code == 200 and r.headers["content-type"] == "image/png" and r.content[:4] == b"\x89PNG"
    assert client.get(f"{API}/image", params={"src": "http://böse"}).status_code == 400
    assert client.get(f"{API}/transcript", params={"src": "mxc://x/voice2"}).json() == {"text": "Hallo Welt"}
    n = len(fake.calls)
    client.get(f"{API}/transcript", params={"src": "mxc://x/voice2"})
    assert len(fake.calls) == n   # zweites Mal aus dem Speicher


def test_oberflaeche(client):
    h = client.get("/chat/1")
    assert h.status_code == 200 and "<title>Chats</title>" in h.text and "/static/" not in h.text
    m = client.get("/manifest.webmanifest").json()
    assert m["short_name"] == "Chats" and m["display"] == "standalone"
    assert client.get("/sw.js").status_code == 200
    assert client.get("/icons/icon-192.png").status_code == 200
    assert client.get("/api/v1/health").json() == {"ok": True}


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


def test_prefs_keys_roundtrip(client):
    """Eigene Tastenkürzel liegen im Dienst (für alle Geräte); Unsinn wird abgelehnt."""
    import json as _j
    k = _j.dumps({"search": "Ctrl+Shift+KeyK", "ai": ""})
    assert client.put("/api/v1/prefs", json={"keys": k}).json()["keys"] == k
    assert client.get("/api/v1/prefs").json()["keys"] == k
    assert client.put("/api/v1/prefs", json={"keys": "{kaputt"}).status_code == 400
    assert client.put("/api/v1/prefs", json={"keys": _j.dumps({"search": "<script>"})}).status_code == 400
    assert client.put("/api/v1/prefs", json={"keys": ""}).json()["keys"] == ""


