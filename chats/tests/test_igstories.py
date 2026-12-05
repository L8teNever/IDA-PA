"""Instagram-Storys (igstories.py): Instagram-Liste, gespeicherte Storys im Verlauf, Abgleich mit dem Dienst igstories."""
import asyncio
import json
import time

import httpx
import pytest

from app import api, igstories, store

API = "/api/v1"


@pytest.fixture(autouse=True)
def clean_tables():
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
