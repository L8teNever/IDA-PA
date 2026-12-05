"""Instagram-Storys (igstories.py): Instagram-Liste, gespeicherte Storys im Verlauf, Abgleich mit dem Dienst igstories."""
import asyncio
import json
import time

import httpx
import pytest

from app import api, igstories, store

API = "/api/v1"


@pytest.fixture(autouse=True)
def clean_tables(client):   # nach dem Start des Servers: sonst öffnet store.db() eine andere chats.db (CHATS_RS_BIN)
    with store._lock:
        d = igstories._db()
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


def _patch_service(monkeypatch, handler):
    async def client():
        return httpx.AsyncClient(base_url="http://igstories:8000", transport=httpx.MockTransport(handler))
    monkeypatch.setattr(igstories, "_client", client)
    monkeypatch.setattr(igstories, "enabled", lambda: True)
    monkeypatch.setattr(igstories, "_watch_sent", None)


def _save(pk, chat, user="melwiesel80"):
    with store._lock:
        d = igstories._db()
        d.execute("INSERT OR REPLACE INTO ig_saved (pk, chat, ts) VALUES (?, ?, 1)", (pk, chat))
        d.commit()


@pytest.mark.python_only
def test_sync_keeps_stories_out_of_chat(client, monkeypatch):
    """Abgleich: Storys und Dateien werden gesichert, landen aber nicht von selbst im Chat; dem Dienst geht „Leiste merken, niemand
    einzeln“; neue Storys melden sich nur als igtray (keine Benachrichtigung, nichts ungelesen)."""
    handler, calls = _fake_service([_story("101", 1794481200), _story("102", 1794481800, close=True, kind="video")], 2)
    _patch_service(monkeypatch, handler)
    events = []
    monkeypatch.setattr(igstories.bus, "publish", events.append)

    monkeypatch.setattr(igstories.api, "list_dirty", lambda: None)
    asyncio.run(igstories.push_watch())
    assert ("PUT", "/api/v1/watch", "") in calls
    fresh = asyncio.run(igstories.sync())
    asyncio.run(igstories.announce(fresh))
    assert [s["pk"] for s in fresh] == ["101", "102"] and events == [{"type": "igtray"}]
    assert store.load_file("igstory:101.jpg") == (b"JPG", "image/jpeg") and store.load_file("igstory:102.mp4") == (b"MP4", "video/mp4")
    page = {"items": [], "more": False}
    assert igstories.inject("1", page, True) is page   # nicht gespeichert: nicht im Chat

    # Gespeichert: im Verlauf als Nachricht von Meli, Video komplett mit Vorschaubild; gelöscht bleibt sie mit Zustand
    _save("101", "1")
    _save("102", "1")
    st = [m for m in client.get(f"{API}/chats/1/messages").json()["items"] if m.get("story")]
    assert [m["id"] for m in st] == ["igs:101", "igs:102"] and not any(m["mine"] or m["unseen"] for m in st) and st[0]["story"]["saved"]
    assert st[1]["files"][0]["kind"] == "video" and st[1]["files"][0]["poster"] == "igstory:102.jpg" and st[1]["story"]["close"]
    assert client.get(f"{API}/media", params={"src": "igstory:101.jpg"}).content == b"JPG"
    handler2, _ = _fake_service([{**_story("101", 1794481200), "state": "deleted"}], 3)
    _patch_service(monkeypatch, handler2)
    events.clear()
    asyncio.run(igstories.announce(asyncio.run(igstories.sync())))
    assert {"type": "chat", "id": "1", "msgs": True} in events   # gespeicherte Story geändert: Chat nachziehen
    st = [m for m in client.get(f"{API}/chats/1/messages").json()["items"] if m.get("story")]
    assert {m["id"]: m["story"]["state"] for m in st} == {"igs:101": "deleted", "igs:102": "live"}


@pytest.mark.python_only
def test_sync_retries_missing_files(client, monkeypatch):
    """Bricht die Übergabe eines Bildes ab, wird die Story nicht leer gemerkt, sondern beim nächsten Abgleich nachgeholt."""
    ok, _ = _fake_service([{**_story("901", 1794481200), "seq": 1}, {**_story("902", 1794481300), "seq": 2}], 2)
    down = {"/api/v1/media/901/image"}

    def handler(req):
        if req.url.path in down:
            raise httpx.ReadTimeout("weg", request=req)
        return ok(req)
    _patch_service(monkeypatch, handler)
    assert [s["pk"] for s in asyncio.run(igstories._sync())] == ["902"] and igstories._meta("seq") == "0"
    down.clear()
    assert [s["pk"] for s in asyncio.run(igstories._sync())] == ["901"] and igstories._meta("seq") == "2"
    assert store.has_file("igstory:901.jpg")


def test_inject_paging():
    with store._lock:
        d = igstories._db()
        for pk, at in (("1", "2026-11-01T10:00:00Z"), ("2", "2026-11-05T10:00:00Z"), ("3", "2026-11-09T10:00:00Z")):
            d.execute("INSERT INTO ig_stories (pk, username, at, got, state, data) VALUES (?,?,?,?,?,?)",
                      (pk, "melwiesel80", at, 1.0, "live", json.dumps(_story(pk, 1))))
        d.commit()
    for pk in ("1", "2", "3"):
        _save(pk, "5")
    newest = {"items": [{"id": "a", "at": "2026-11-04T00:00:00Z"}, {"id": "b", "at": "2026-11-08T00:00:00Z"}], "more": True}
    got = igstories.inject("5", newest, True)
    assert [m["id"] for m in got["items"]] == ["a", "igs:2", "b", "igs:3"] and len(newest["items"]) == 2   # Kopie, Seite bleibt
    last = {"items": [{"id": "z", "at": "2026-11-03T00:00:00Z"}], "more": False}
    assert [m["id"] for m in igstories.inject("5", last, False)["items"]] == ["igs:1", "z"]
    assert igstories.inject("6", newest, True) is newest   # nichts gespeichert


@pytest.mark.python_only
def test_reply_to_story_goes_to_instagram(client, monkeypatch):
    """Antwort auf eine gespeicherte, laufende Story im Chat: über den Dienst als Story-Antwort, nicht über Beeper;
    abgelaufen/nicht gespeichert/anderer Chat/Datei → Fehler."""
    import time as _t
    now = int(_t.time())
    sent = []

    def handler(req: httpx.Request):
        if req.url.path == "/api/v1/reply":
            sent.append(json.loads(req.content))
            return httpx.Response(200, json={"ok": True})
        if req.url.path == "/api/v1/stories":
            return httpx.Response(200, json={"items": [{**_story("201", now - 600, kind="video"), "user_pk": "77"},
                                                        {**_story("202", now - 90000), "user_pk": "77"},
                                                        {**_story("203", now - 600), "user_pk": "77", "username": "anna"}], "seq": 3})
        return httpx.Response(200, content=b"JPG")
    _patch_service(monkeypatch, handler)
    asyncio.run(igstories.sync())
    _save("201", "1")
    _save("202", "1")

    async def beeper_must_not(*a, **k):
        raise AssertionError("darf nicht über Beeper gehen")
    monkeypatch.setattr(api, "call", beeper_must_not)

    r = client.post(f"{API}/chats/1/send", json={"text": " schön! ", "reply_to": "igs:201"})
    assert r.status_code == 200 and r.json()["info"] == "Story-Antwort"
    assert sent == [{"pk": "201", "user_pk": "77", "text": "schön!", "kind": "video"}]
    assert client.post(f"{API}/chats/1/send", json={"text": "hi", "reply_to": "igs:202"}).status_code == 409   # abgelaufen
    assert client.post(f"{API}/chats/1/send", json={"text": "hi", "reply_to": "igs:203"}).status_code == 404   # nicht gespeichert
    assert client.post(f"{API}/chats/2/send", json={"text": "hi", "reply_to": "igs:201"}).status_code == 404   # anderer Chat
    r = client.post(f"{API}/chats/1/upload", data={"reply_to": "igs:201"}, files={"file": ("a.jpg", b"JPG", "image/jpeg")})
    assert r.status_code == 400 and len(sent) == 1


@pytest.mark.python_only
def test_like_story(client, monkeypatch):
    """Herz auf eine gespeicherte Story im Chat: über den Dienst an Instagram, gemerkt als story.liked; zurücknehmen geht auch."""
    import time as _t
    now = int(_t.time())
    likes = []

    def handler(req: httpx.Request):
        if req.url.path == "/api/v1/like":
            likes.append(json.loads(req.content))
            return httpx.Response(200, json={"ok": True})
        if req.url.path == "/api/v1/stories":
            return httpx.Response(200, json={"items": [{**_story("401", now - 600), "user_pk": "77"}, {**_story("402", now - 90000), "user_pk": "77"}], "seq": 2})
        return httpx.Response(200, content=b"JPG")
    _patch_service(monkeypatch, handler)
    asyncio.run(igstories.sync())
    _save("401", "1")
    _save("402", "1")

    def liked():
        return next(m for m in igstories.inject("1", {"items": [], "more": False}, True)["items"] if m["id"] == "igs:401")["story"]["liked"]
    assert client.post(f"{API}/chats/1/igstories/401/like", json={"on": True}).json() == {"ok": True, "liked": True}
    assert likes == [{"pk": "401", "user_pk": "77", "on": True}] and liked() is True
    assert client.post(f"{API}/chats/1/igstories/401/like", json={"on": False}).json()["liked"] is False and not liked()
    assert client.post(f"{API}/chats/1/igstories/402/like", json={"on": True}).status_code == 409   # abgelaufen
    assert client.post(f"{API}/chats/2/igstories/401/like", json={"on": True}).status_code == 404   # fremder Chat
    assert client.get(f"{API}/chats/1/igstories").status_code in (404, 405)   # Story-Modus pro Chat gibt es nicht mehr
    assert len(likes) == 2


@pytest.mark.python_only
def test_merged_paging_keeps_old_stories_below_edge(monkeypatch):
    """Zusammengeführt: Storys älter als die Grenze bleiben nicht oben stehen (sonst landet Weitergeblättertes mitten im Verlauf)."""
    def msg(i, at):
        return {"id": str(i), "sk": str(i), "at": at, "text": "x"}
    raw = {"A": {"items": [msg(10, "2026-11-23T10:00:00Z"), msg(11, "2026-11-30T10:00:00Z")], "more": True, "oldest": "10"},
           "B": {"items": [msg(20, "2026-11-29T10:00:00Z"), msg(21, "2026-12-02T10:00:00Z")], "more": True, "oldest": "20"}}
    story = {"id": "igs:1", "at": "2026-11-22T10:00:00Z", "text": ""}   # älter als die abgeschnittene Nachricht 10 von A
    late = {"id": "igs:2", "at": "2026-11-28T10:00:00Z", "text": ""}    # nach der letzten abgeschnittenen, vor der Grenze: bleibt

    async def fetch(c, cur, direction, with_snaps=True):
        return raw[c]

    async def receipts(c, d):
        return d
    monkeypatch.setattr(api, "fetch_messages", fetch)
    monkeypatch.setattr(api, "add_receipts", receipts)
    monkeypatch.setattr(api, "shape_messages", lambda d, c: {**d, "items": [dict(m) for m in d["items"]]})

    async def no_fail(c, items):
        return None
    monkeypatch.setattr(api, "mark_failed_edits", no_fail)
    monkeypatch.setattr(igstories, "inject", lambda c, p, first: {**p, "items": [*p["items"], dict(story), dict(late)]} if c == "A" else p)
    d = asyncio.run(api.group_messages(["A", "B"], ""))
    ids = [m["id"] for m in d["items"]]
    assert "A~igs:1" not in ids and "A~10" not in ids   # beide kommen mit der nächsten Seite von A
    assert "A~igs:2" in ids and ids[0] == "A~igs:2"


@pytest.mark.python_only
def test_login_and_vpn_forwarded(client, monkeypatch):
    """Einstellungen → Instagram: Anmelden und VPN-Profil gehen an den Dienst, dessen Fehlertexte kommen 1:1 an."""
    seen = []

    def handler(req):
        seen.append((req.method, req.url.path, json.loads(req.content) if req.content else None))
        if req.url.path == "/api/v1/vpn" and req.method == "PUT":
            return httpx.Response(400, json={"detail": "Kein Internet über den Tunnel"})
        if req.url.path == "/api/v1/vpn":
            return httpx.Response(200, json={"configured": False})
        return httpx.Response(200, json={"ok": True})
    _patch_service(monkeypatch, handler)
    assert client.post(f"{API}/igstories/login", json={"sessionid": " abc "}).json() == {"ok": True}
    r = client.put(f"{API}/igstories/vpn", json={"conf": "[Interface]\nPrivateKey = x\n" * 2})
    assert r.status_code == 400 and r.json()["detail"] == "Kein Internet über den Tunnel"
    assert client.delete(f"{API}/igstories/vpn").json() == {"configured": False}
    assert seen[0] == ("POST", "/api/v1/login", {"sessionid": "abc", "username": "", "password": ""}) and seen[2][:2] == ("DELETE", "/api/v1/vpn")


@pytest.mark.python_only
def test_instagram_list_view_like_and_save(client, monkeypatch):
    """Instagram-Liste: alle mit Storys (ungesehene zuerst), Antippen holt die Storys einer fremden Person, die NICHT im Chat
    landen; Liken ohne Chat; Speichern legt die Story in den Chat mit der Person (nur hier)."""
    import time as _t
    now = int(_t.time())
    seq = {"n": 1, "items": [{**_story("501", now - 600), "user_pk": "77"}]}
    calls, likes = [], []

    def handler(req: httpx.Request):
        calls.append((req.method, req.url.path))
        p = req.url.path
        if p == "/api/v1/tray":
            return httpx.Response(200, json={"on": True, "at": now, "items": [
                {"username": "fremd", "pk": "22", "full_name": "Fremd", "latest": now - 10, "close": False, "seen": False, "has_pic": True},
                {"username": "melwiesel80", "pk": "77", "full_name": "Meli", "latest": now - 600, "close": False, "seen": True, "has_pic": False}]})
        if p == "/api/v1/user/22":
            seq["n"] = 2
            seq["items"] = [{**_story("601", now - 10), "username": "fremd", "full_name": "Fremd", "user_pk": "22"}]
            return httpx.Response(200, json={"cached": False, "new": 1})
        if p == "/api/v1/stories":
            return httpx.Response(200, json={"items": seq["items"], "seq": seq["n"]})
        if p == "/api/v1/like":
            likes.append(json.loads(req.content))
            return httpx.Response(200, json={"ok": True})
        if p.startswith("/api/v1/avatar/"):
            return httpx.Response(200, content=b"AV")
        return httpx.Response(200, content=b"JPG")
    _patch_service(monkeypatch, handler)

    async def index(fresh=False):
        return {"fremd": "55", "melwiesel80": "1"}
    monkeypatch.setattr(igstories, "chat_index", index)
    asyncio.run(igstories.sync())

    d = client.get(f"{API}/igstories/tray").json()
    assert [x["username"] for x in d["items"]] == ["fremd", "melwiesel80"]   # ungesehene zuerst
    fremd, meli = d["items"]
    assert meli["chat"] == "1" and meli["list_id"] == "1" and meli["pks"] == ["501"] and meli["seen_ig"]
    assert fremd["chat"] == "55" and fremd["pks"] == [] and fremd["av"] == "/api/v1/igstories/avatar/22" and "mode" not in fremd
    assert client.get(f"{API}/igstories/avatar/22").content == b"AV"

    # Antippen: der Dienst holt die Storys, sie kommen in den Betrachter – aber nicht in den Chat 55
    v = client.get(f"{API}/igstories/user/22", params={"username": "fremd"}).json()
    assert [m["id"] for m in v["items"]] == ["igs:601"] and v["chat"] == "55" and ("POST", "/api/v1/user/22") in calls
    assert igstories.inject("55", {"items": [], "more": False}, True)["items"] == []
    assert igstories.inject("1", {"items": [], "more": False}, True)["items"] == []   # schon gemerkte Storys auch nicht
    # Schon vorgeladen (latest aus der Leiste nicht neuer als das Gemerkte): sofort, ohne den Dienst zu fragen
    n = calls.count(("POST", "/api/v1/user/22"))
    taken = json.loads(igstories._live("fremd")[0][4])["taken_at"]
    assert [m["id"] for m in client.get(f"{API}/igstories/user/22", params={"username": "fremd", "latest": taken}).json()["items"]] == ["igs:601"]
    assert calls.count(("POST", "/api/v1/user/22")) == n
    client.get(f"{API}/igstories/user/22", params={"username": "fremd", "latest": taken + 1})   # Neueres in der Leiste: doch fragen
    assert calls.count(("POST", "/api/v1/user/22")) == n + 1

    # Liken ohne Chat
    assert client.post(f"{API}/igstories/story/601/like", json={"on": True}).json()["liked"] is True
    assert likes == [{"pk": "601", "user_pk": "22", "on": True}]

    # Speichern: landet im Chat 55, als gespeichert markiert; zurücknehmen nimmt sie raus
    r = client.post(f"{API}/igstories/story/601/save", json={"on": True}).json()
    assert r["saved"] and r["chat"] == "55"
    page = igstories.inject("55", {"items": [], "more": False}, True)["items"]
    assert [m["id"] for m in page] == ["igs:601"] and page[0]["story"]["saved"]
    assert client.get(f"{API}/igstories/user/22", params={"username": "fremd"}).json()["items"][0]["story"]["saved"]
    assert client.post(f"{API}/igstories/story/601/save", json={"on": False}).json()["saved"] is False
    assert igstories.inject("55", {"items": [], "more": False}, True)["items"] == []

    # Ohne Chat mit der Person: klare Meldung
    async def none(fresh=False):
        return {}
    monkeypatch.setattr(igstories, "chat_index", none)
    assert client.post(f"{API}/igstories/story/601/save", json={"on": True}).status_code == 409


@pytest.mark.python_only
def test_viewed_on_all_devices(client, monkeypatch):
    """Am Handy angesehen: der Server merkt es und liefert es in der Instagram-Liste mit."""
    now = int(time.time())
    base, _ = _fake_service([_story("301", now - 600), _story("302", now - 300)], 2)

    def handler(req):
        if req.url.path == "/api/v1/tray":
            return httpx.Response(200, json={"at": now, "items": [{"pk": "7", "username": "melwiesel80", "latest": now - 300}]})
        return base(req)
    _patch_service(monkeypatch, handler)

    async def no_chats(fresh=False):
        return {}
    monkeypatch.setattr(igstories, "chat_index", no_chats)
    asyncio.run(igstories.sync())
    for _ in range(2):   # zweites Mal: nichts Neues
        assert client.post(f"{API}/igstories/viewed", json={"pks": ["301", "wa:x"]}).status_code == 200
    it = client.get(f"{API}/igstories/tray").json()["items"][0]
    assert it["pks"] == ["301", "302"] and it["viewed"] == ["301"]


# ---------------- Über HTTP mit einem Ersatz-Dienst igstories: gegen Python und Rust (CHATS_RS_BIN) ----------------
import os  # noqa: E402
import threading  # noqa: E402
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer  # noqa: E402

RUST = bool(os.environ.get("CHATS_RS_BIN"))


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
        if RUST:
            from tests.conftest import rust_with_env
            with rust_with_env(client, igstories_url=f.url):
                yield f
            return
        from app.config import get_settings
        monkeypatch.setattr(get_settings(), "igstories_url", f.url)
        monkeypatch.setattr(igstories, "_watch_sent", None)
        monkeypatch.setattr(igstories, "_ig_index", None)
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


@pytest.mark.skipif(not RUST, reason="nur im Rust-Server")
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
    if RUST:
        d = client.get(f"{API}/igstories/status").json()   # der Rust-Test-Server läuft ohne IGSTORIES_URL
    else:
        d = client.get(f"{API}/igstories/status").json()
    assert d == {"status": "aus", "error": "IGSTORIES_URL fehlt", "configured": False}
    assert client.get(f"{API}/igstories/tray").json() == {"enabled": False, "at": 0, "items": []}
    assert client.post(f"{API}/igstories/story/1/like", json={"on": True}).status_code == 409
