"""Instagram-Storys (igstories.py): Instagram-Liste, gespeicherte Storys im Verlauf, Abgleich mit dem Dienst igstories."""
import json
import time

import httpx
import pytest

from ._db import store

API = "/api/v1"


@pytest.fixture(autouse=True)
def clean_tables(client):   # nach dem Start des Servers: sonst öffnet store.db() eine andere chats.db (CHATS_RS_BIN)
    with store._lock:
        d = store.db()
        for t in ("ig_watch", "ig_stories", "ig_seen", "ig_meta", "ig_likes", "ig_saved", "ig_viewed"):
            d.execute(f"DELETE FROM {t}")
        d.commit()
    yield


def _info(cid, user="melwiesel80", net="instagramgo.1784"):
    return {"id": cid, "title": "Meli", "network": net, "type": "single",
            "people": [{"id": "@instagramgo_1:beeper.local", "name": "Meli", "username": user, "self": False},
                       {"id": "@me:beeper.com", "name": "me", "username": "", "self": True}]}


def _story(pk, at, state="live", close=False, kind="image"):
    return {"pk": pk, "username": "melwiesel80", "full_name": "Meli", "taken_at": at, "expires_at": at + 86400, "kind": kind, "close": close,
            "caption": "Sonne", "has_img": True, "has_vid": kind == "video", "w": 1080, "h": 1920, "duration": 4.0, "state": state}


def _fake_service(stories, seq):
    calls = []

    def handler(req: httpx.Request):
        calls.append((req.method, req.url.path, req.url.query.decode()))
        if req.url.path == "/api/v1/watch":
            return httpx.Response(200, json={"users": json.loads(req.content)["users"]})
        if req.url.path == "/api/v1/stories":
            return httpx.Response(200, json={"items": stories, "seq": seq})
        if req.url.path.startswith("/api/v1/media/"):
            return httpx.Response(200, content=b"JPG" if req.url.path.endswith("/image") else b"MP4")
        if req.url.path == "/api/v1/status":
            return httpx.Response(200, json={"status": "ok", "error": ""})
        return httpx.Response(404)
    return handler, calls


def _save(pk, chat, user="melwiesel80"):
    with store._lock:
        d = store.db()
        d.execute("INSERT OR REPLACE INTO ig_saved (pk, chat, ts) VALUES (?, ?, 1)", (pk, chat))
        d.commit()


# ---------------- Über HTTP mit einem Ersatz-Dienst igstories: gegen Python und Rust (CHATS_RS_BIN) ----------------
import threading  # noqa: E402
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer  # noqa: E402



class FakeIg:
    """Ersatz für den Dienst igstories (echter HTTP-Server). stories/seq/tray stellt der Test, calls protokolliert alles."""

    def __init__(self):
        self.stories, self.seq, self.tray, self.calls, self.bodies = [], 0, [], [], []
        self.down: set[str] = set()   # Pfade, die mit 500 antworten
        self.vpn_error = ""
        outer = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def reply(self, code, obj=None, raw=None, ct="application/json"):
                out = raw if raw is not None else json.dumps(obj).encode()
                self.send_response(code); self.send_header("content-type", ct); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

            def handle_any(self, method):
                from urllib.parse import urlparse
                u = urlparse(self.path)
                n = int(self.headers.get("content-length") or 0)
                body = json.loads(self.rfile.read(n)) if n else None
                outer.calls.append((method, u.path))
                outer.bodies.append((method, u.path, body))
                p = u.path
                if p in outer.down:
                    return self.reply(500, {"detail": "kaputt"})
                if p == "/api/v1/watch":
                    return self.reply(200, {"users": body["users"]})
                if p == "/api/v1/stories":
                    return self.reply(200, {"items": outer.stories, "seq": outer.seq})
                if p.startswith("/api/v1/media/"):
                    return self.reply(200, raw=b"JPG" if p.endswith("/image") else b"MP4", ct="application/octet-stream")
                if p == "/api/v1/tray":
                    return self.reply(200, {"at": 1700000000, "items": outer.tray})
                if p.startswith("/api/v1/user/"):
                    return self.reply(200, {"cached": False})
                if p in ("/api/v1/like", "/api/v1/reply", "/api/v1/login", "/api/v1/seen"):
                    return self.reply(200, {"ok": True})
                if p == "/api/v1/vpn" and method == "PUT":
                    return self.reply(400, {"detail": outer.vpn_error or "Kein Internet über den Tunnel"})
                if p == "/api/v1/vpn":
                    return self.reply(200, {"configured": False})
                if p.startswith("/api/v1/avatar/"):
                    return self.reply(200, raw=b"AV", ct="image/jpeg")
                if p == "/api/v1/status":
                    return self.reply(200, {"status": "ok", "error": ""})
                return self.reply(404, {"detail": "nicht da"})

            def do_GET(self):
                self.handle_any("GET")

            def do_POST(self):
                self.handle_any("POST")

            def do_PUT(self):
                self.handle_any("PUT")

            def do_DELETE(self):
                self.handle_any("DELETE")

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.srv.server_port}"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()


IG_CHATS = [{"id": "1", "type": "single", "title": "Meli", "accountID": "instagramgo.1784",
             "participants": {"items": [{"id": "@me:x", "isSelf": True, "username": "ich"}, {"id": "@ig_1:beeper.local", "username": "@MelWiesel80"}]}},
            {"id": "9", "type": "single", "title": "WA", "accountID": "whatsapp", "participants": {"items": [{"id": "@wa:x", "username": "fremd"}]}}]


@pytest.fixture
def ig(client, fake, monkeypatch):
    f = FakeIg()
    fake.chat_list = IG_CHATS
    try:
        from tests.conftest import rust_with_env
        with rust_with_env(client, igstories_url=f.url):
            yield f
    finally:
        fake.chat_list = None


def _touch(client, user_pk="77", username="melwiesel80", **q):
    """Antippen in der Instagram-Liste: der Dienst holt die Storys, danach gleicht der Server ab."""
    r = client.get(f"{API}/igstories/user/{user_pk}", params={"username": username, **q})
    assert r.status_code == 200, r.text
    return r.json()


def _story_msgs(client, chat="1"):
    return [m for m in client.get(f"{API}/chats/{chat}/messages").json()["items"] if m.get("story")]


def test_http_tray_view_save_like_reply(client, ig):
    now = int(time.time())
    ig.stories = [{**_story("101", now - 600), "user_pk": "77", "seq": 1}, {**_story("102", now - 300, close=True, kind="video"), "user_pk": "77", "seq": 2},
                  {**_story("103", now - 90000), "user_pk": "77", "seq": 3}, {**_story("601", now - 10), "username": "fremd", "full_name": "Fremd", "user_pk": "22", "seq": 4}]
    ig.seq = 4
    ig.tray = [{"username": "melwiesel80", "pk": "77", "full_name": "Meli", "latest": now - 300, "seen": True, "has_pic": False},
               {"username": "Fremd", "pk": 22, "full_name": "Fremd", "latest": now - 10, "seen": False, "has_pic": True}]

    v = _touch(client, latest=0)
    assert ("POST", "/api/v1/user/77") in ig.calls
    assert [m["id"] for m in v["items"]] == ["igs:101", "igs:102"] and v["chat"] == "1"   # abgelaufene 103 nicht
    assert v["items"][1]["files"][0] == {"src": "igstory:102.mp4", "kind": "video", "mime": "video/mp4", "name": "story-102.mp4", "size": 0, "duration": 4.0,
                                        "w": 1080, "h": 1920, "transcript": "", "sticker": False, "gif": False, "poster": "igstory:102.jpg"}
    assert v["items"][1]["story"]["close"] is True and v["items"][0]["chat"] == "1" and "saved" not in v["items"][0]["story"]
    assert client.get(f"{API}/media", params={"src": "igstory:101.jpg"}).content == b"JPG"
    assert client.get(f"{API}/media", params={"src": "igstory:102.mp4"}).content == b"MP4"
    assert _story_msgs(client) == []   # nicht gespeichert: nicht im Chat

    # schon da und nichts Neueres in der Leiste: ohne den Dienst
    n = ig.calls.count(("POST", "/api/v1/user/77"))
    assert [m["id"] for m in _touch(client, latest=now - 300)["items"]] == ["igs:101", "igs:102"]
    assert ig.calls.count(("POST", "/api/v1/user/77")) == n

    d = client.get(f"{API}/igstories/tray").json()
    assert d["enabled"] is True and d["at"] == 1700000000
    assert [x["username"] for x in d["items"]] == ["fremd", "melwiesel80"]   # ungesehene zuerst
    fremd, meli = d["items"]
    assert meli["chat"] == "1" and meli["list_id"] == "1" and meli["pks"] == ["101", "102"] and meli["known"] == now - 300 and meli["close"] is True
    assert fremd == {"user_pk": "22", "username": "fremd", "name": "Fremd", "latest": now - 10, "close": False, "seen_ig": False,
                     "av": "/api/v1/igstories/avatar/22", "pks": ["601"], "viewed": [], "known": now - 10, "chat": "", "list_id": ""}
    assert client.get(f"{API}/igstories/avatar/22").content == b"AV"
    assert client.get(f"{API}/igstories/avatar/x").status_code == 404

    # angesehen: auf allen Geräten
    for _ in range(2):
        assert client.post(f"{API}/igstories/viewed", json={"pks": ["101", "wa:x"]}).json() == {"ok": True}
    assert client.get(f"{API}/igstories/tray").json()["items"][1]["viewed"] == ["101"]

    # Speichern: im Chat 1 (Person aus Beepers Chatliste), dort als gespeichert
    r = client.post(f"{API}/igstories/story/101/save", json={"on": True}).json()
    assert r == {"ok": True, "saved": True, "chat": "1", "list_id": "1"}
    st = _story_msgs(client)
    assert [m["id"] for m in st] == ["igs:101"] and st[0]["story"]["saved"] and not st[0]["mine"] and not st[0]["unseen"]
    assert _touch(client)["items"][0]["story"]["saved"] is True
    assert client.post(f"{API}/igstories/story/601/save", json={"on": True}).status_code == 409   # kein Chat mit @fremd
    assert client.post(f"{API}/igstories/story/999/save", json={"on": True}).status_code == 404

    # Liken im Chat und ohne Chat
    assert client.post(f"{API}/chats/1/igstories/101/like", json={"on": True}).json() == {"ok": True, "liked": True}
    assert _story_msgs(client)[0]["story"]["liked"] is True
    assert client.post(f"{API}/chats/2/igstories/101/like", json={"on": True}).status_code == 404   # fremder Chat
    assert client.post(f"{API}/igstories/story/601/like", json={}).json() == {"ok": True, "liked": True}
    assert [b for m, p, b in ig.bodies if p == "/api/v1/like"] == [{"pk": "101", "user_pk": "77", "on": True}, {"pk": "601", "user_pk": "22", "on": True}]

    # Antworten: als Story-Antwort über den Dienst, nicht über Beeper
    r = client.post(f"{API}/chats/1/send", json={"text": " schön! ", "reply_to": "igs:101"})
    assert r.status_code == 200 and r.json()["info"] == "Story-Antwort"
    assert client.post(f"{API}/igstories/story/102/reply", json={"text": " hi "}).json() == {"ok": True}
    assert [b for m, p, b in ig.bodies if p == "/api/v1/reply"] == [{"pk": "101", "user_pk": "77", "text": "schön!", "kind": "image"},
                                                                    {"pk": "102", "user_pk": "77", "text": "hi", "kind": "video"}]
    assert client.post(f"{API}/chats/1/send", json={"text": "x", "reply_to": "igs:102"}).status_code == 404   # nicht im Chat gespeichert
    assert client.post(f"{API}/igstories/story/103/reply", json={"text": "x"}).status_code == 409   # abgelaufen
    assert client.post(f"{API}/igstories/story/101/reply", json={"text": ""}).status_code == 422

    # Zustand ändert sich (gelöscht): beim nächsten Abgleich im Chat nachgezogen
    ig.stories = [{**_story("101", now - 600), "user_pk": "77", "state": "deleted", "seq": 5}]
    ig.seq = 5
    _touch(client, latest=now + 100)
    assert {m["id"]: m["story"]["state"] for m in _story_msgs(client)} == {"igs:101": "deleted"}

    # Speichern zurücknehmen
    assert client.post(f"{API}/igstories/story/101/save", json={"on": False}).json() == {"ok": True, "saved": False, "chat": "1"}
    assert _story_msgs(client) == []


def test_http_seen_and_chat_by_search(client, ig, fake):
    """„Als gesehen markieren“ geht an Instagram; fehlt jemand in der Chatliste, findet Beepers Suche den Instagram-Chat."""
    now = int(time.time())
    ig.stories = [{**_story("101", now - 600), "user_pk": "77", "seq": 1}, {**_story("102", now - 300), "user_pk": "77", "seq": 2},
                  {**_story("103", now - 90000), "user_pk": "77", "seq": 3},
                  {**_story("701", now - 60), "username": "hannah15", "full_name": "Hannah", "user_pk": "33", "seq": 4}]
    ig.seq = 4
    ig.tray = [{"username": "melwiesel80", "pk": "77", "full_name": "Meli", "latest": now - 300, "seen": False, "has_pic": False},
               {"username": "hannah15", "pk": "33", "full_name": "Hannah", "latest": now - 60, "seen": False, "has_pic": False},
               {"username": "ohnechat", "pk": "44", "full_name": "Niemand", "latest": now - 30, "seen": False, "has_pic": False}]
    fake.chat_search = [
        {"id": "50", "type": "single", "title": "Hannah", "accountID": "matrix",   # falsches Netz: zählt nicht
         "participants": {"items": [{"id": "@h:x", "username": "hannah15"}, {"id": "@me:x", "isSelf": True}]}},
        {"id": "51", "type": "single", "title": "Hannah", "accountID": "instagramgo.1784",
         "participants": {"items": [{"id": "@h:ig", "username": "Hannah15"}, {"id": "@me:x", "isSelf": True}]}},
        {"id": "52", "type": "single", "title": "Niemand", "accountID": "instagramgo.1784",   # andere Person mit gleichem Namen
         "participants": {"items": [{"id": "@n:ig", "username": "jemand_anders"}, {"id": "@me:x", "isSelf": True}]}}]
    try:
        _touch(client, latest=0)
        d = {x["username"]: x for x in client.get(f"{API}/igstories/tray").json()["items"]}
        assert d["melwiesel80"]["chat"] == "1" and d["hannah15"]["chat"] == "51" and d["ohnechat"]["chat"] == ""
        n = sum(1 for c in fake.calls if c[0] == "chat_search")
        client.get(f"{API}/igstories/tray")
        assert sum(1 for c in fake.calls if c[0] == "chat_search") == n   # gemerkt, auch der Fehlschlag
        assert client.post(f"{API}/igstories/story/701/save", json={"on": True}).json()["chat"] == "51"

        # als gesehen markieren: mit Person an den Dienst, danach auch in IDA Chats angesehen
        assert client.post(f"{API}/igstories/seen", json={"pks": ["102", "101", "101"]}).json() == {"ok": True, "seen": ["101", "102"]}
        assert [b for m, p, b in ig.bodies if p == "/api/v1/seen"] == [{"items": [{"pk": "101", "user_pk": "77"}, {"pk": "102", "user_pk": "77"}]}]
        meli = next(x for x in client.get(f"{API}/igstories/tray").json()["items"] if x["username"] == "melwiesel80")
        assert meli["viewed"] == ["101", "102"]
        assert client.post(f"{API}/igstories/seen", json={"pks": ["103"]}).status_code == 409   # abgelaufen
        assert client.post(f"{API}/igstories/seen", json={"pks": ["999"]}).status_code == 404
        assert client.post(f"{API}/igstories/seen", json={"pks": []}).status_code == 400
        assert client.post(f"{API}/igstories/seen", json={"pks": [str(i) for i in range(51)]}).status_code == 422
        ig.down = {"/api/v1/seen"}
        r = client.post(f"{API}/igstories/seen", json={"pks": ["701"]})
        assert r.status_code == 502 and "kaputt" in r.json()["detail"]
    finally:
        fake.chat_search = None


def test_http_missing_file_retried(client, ig):
    now = int(time.time())
    ig.stories = [{**_story("951", now - 600), "user_pk": "77", "seq": 1}, {**_story("952", now - 300), "user_pk": "77", "seq": 2}]
    ig.seq = 2
    ig.down = {"/api/v1/media/951/image"}
    assert [m["id"] for m in _touch(client)["items"]] == ["igs:952"]
    with store._lock:
        assert store.db().execute("SELECT v FROM ig_meta WHERE k='seq'").fetchone()[0] == "0"
    ig.down = set()
    assert [m["id"] for m in _touch(client, latest=now + 1)["items"]] == ["igs:951", "igs:952"]
    assert client.get(f"{API}/media", params={"src": "igstory:951.jpg"}).content == b"JPG"
    with store._lock:
        assert store.db().execute("SELECT v FROM ig_meta WHERE k='seq'").fetchone()[0] == "2"


def test_http_login_vpn_status(client, ig):
    assert client.post(f"{API}/igstories/login", json={"sessionid": " abc "}).json() == {"ok": True}
    r = client.put(f"{API}/igstories/vpn", json={"conf": "[Interface]\nPrivateKey = x\n" * 2})
    assert r.status_code == 400 and r.json()["detail"] == "Kein Internet über den Tunnel"
    assert client.put(f"{API}/igstories/vpn", json={"conf": "kurz"}).status_code == 422
    assert client.delete(f"{API}/igstories/vpn").json() == {"configured": False}
    assert [b for b in ig.bodies if b[1] == "/api/v1/login"] == [("POST", "/api/v1/login", {"sessionid": "abc", "username": "", "password": ""})]
    assert client.get(f"{API}/igstories/status").json() == {"status": "ok", "error": ""}
    assert client.post(f"{API}/igstories/challenge", json={"code": "12ab"}).status_code == 422
    assert client.get(f"{API}/igstories/user/77", params={"username": "Nicht gültig!"}).status_code == 400
    assert client.get(f"{API}/igstories/user/77").status_code == 422


def test_http_igstories_off(client):
    d = client.get(f"{API}/igstories/status").json()   # der Test-Server läuft ohne IGSTORIES_URL
    assert d == {"status": "aus", "error": "IGSTORIES_URL fehlt", "configured": False}
    assert client.get(f"{API}/igstories/tray").json() == {"enabled": False, "at": 0, "items": []}
    assert client.post(f"{API}/igstories/story/1/like", json={"on": True}).status_code == 409
