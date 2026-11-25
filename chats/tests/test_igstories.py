"""Instagram-Storys im Chat (igstories.py): Modus pro Chat, Storys im Verlauf, ungelesen, Abgleich mit dem Dienst igstories."""
import asyncio
import json

import httpx
import pytest

from app import api, igstories, store

API = "/api/v1"


@pytest.fixture(autouse=True)
def clean_tables():
    with store._lock:
        d = igstories._db()
        for t in ("ig_watch", "ig_stories", "ig_seen", "ig_meta"):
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


def test_mode_api_and_sync_into_chat(client, monkeypatch):
    async def about_one(cid):
        return _info(cid)
    monkeypatch.setattr(api, "about_one", about_one)
    handler, calls = _fake_service([_story("101", 1794481200), _story("102", 1794481800, close=True, kind="video")], 2)
    _patch_service(monkeypatch, handler)

    d = client.get(f"{API}/chats/1/igstories").json()
    assert d["items"] == [{"chat": "1", "title": "Meli", "username": "melwiesel80", "mode": "off"}] and d["status"]["status"] == "ok"
    assert client.put(f"{API}/chats/1/igstories", json={"chat": "1", "mode": "push"}).json()["mode"] == "push"
    assert ("PUT", "/api/v1/watch", "") in calls
    assert client.put(f"{API}/chats/1/igstories", json={"chat": "9", "mode": "neu"}).status_code == 400   # gehört nicht dazu

    fresh = asyncio.run(igstories.sync())
    assert [s["pk"] for s in fresh] == ["101", "102"]
    assert store.load_file("igstory:101.jpg") == (b"JPG", "image/jpeg") and store.load_file("igstory:102.mp4") == (b"MP4", "video/mp4")

    # Im Verlauf: als Nachricht von Meli, mit Story-Angaben; Video komplett mit Vorschaubild
    msgs = client.get(f"{API}/chats/1/messages").json()["items"]
    st = [m for m in msgs if m.get("story")]
    assert [m["id"] for m in st] == ["igs:101", "igs:102"] and not any(m["mine"] for m in st)
    assert st[1]["files"][0]["kind"] == "video" and st[1]["files"][0]["src"] == "igstory:102.mp4" and st[1]["files"][0]["poster"] == "igstory:102.jpg"
    assert st[1]["story"]["close"] and st[0]["story"]["state"] == "live" and st[0]["story"]["user"] == "melwiesel80"
    assert client.get(f"{API}/media", params={"src": "igstory:101.jpg"}).content == b"JPG"

    # Gelöscht: bleibt im Verlauf, mit Zustand
    handler2, _ = _fake_service([{**_story("101", 1794481200), "state": "deleted"}], 3)
    _patch_service(monkeypatch, handler2)
    changed = asyncio.run(igstories.sync())
    assert changed and changed[0]["_changed"]
    st = [m for m in client.get(f"{API}/chats/1/messages").json()["items"] if m.get("story")]
    assert {m["id"]: m["story"]["state"] for m in st} == {"igs:101": "deleted", "igs:102": "live"}


def test_unread_overlay_and_read(client, monkeypatch):
    igstories.set_watch("1", "melwiesel80", "neu")
    igstories.set_watch("2", "anna", "still")
    with store._lock:
        d = igstories._db()
        d.execute("UPDATE ig_seen SET ts=0")
        for pk, user in (("201", "melwiesel80"), ("202", "melwiesel80"), ("203", "anna")):
            d.execute("INSERT INTO ig_stories (pk, username, at, got, state, data) VALUES (?,?,?,?,?,?)",
                      (pk, user, "2026-11-25T18:00:00.000Z", 10.0, "live", json.dumps({**_story(pk, 1794240000), "username": user})))
        d.commit()
    items = igstories.apply_list([{"id": "1", "unread": 1, "at": "2026-11-12T10:00:00Z", "last": None}, {"id": "2", "unread": 0, "at": "2026-11-12T10:00:00Z"}])
    assert items[0]["unread"] == 3 and items[0]["stories"] == 2 and items[0]["last"]["text"] == "📖 Story" and items[0]["at"] == "2026-11-25T18:00:00.000Z"
    assert items[1]["unread"] == 0   # still: zählt nicht als neu
    igstories.mark_seen(["1"])
    assert igstories.unread_map() == {}


def test_inject_paging():
    igstories.set_watch("5", "melwiesel80", "still")
    with store._lock:
        d = igstories._db()
        for pk, at in (("1", "2026-11-01T10:00:00Z"), ("2", "2026-11-05T10:00:00Z"), ("3", "2026-11-09T10:00:00Z")):
            d.execute("INSERT INTO ig_stories (pk, username, at, got, state, data) VALUES (?,?,?,?,?,?)",
                      (pk, "melwiesel80", at, 1.0, "live", json.dumps(_story(pk, 1))))
        d.commit()
    newest = {"items": [{"id": "a", "at": "2026-11-04T00:00:00Z"}, {"id": "b", "at": "2026-11-08T00:00:00Z"}], "more": True}
    got = igstories.inject("5", newest, True)
    assert [m["id"] for m in got["items"]] == ["a", "igs:2", "b", "igs:3"] and len(newest["items"]) == 2   # Kopie, Seite bleibt
    last = {"items": [{"id": "z", "at": "2026-11-03T00:00:00Z"}], "more": False}
    assert [m["id"] for m in igstories.inject("5", last, False)["items"]] == ["igs:1", "z"]
    assert igstories.inject("6", newest, True) is newest   # nicht eingeschaltet
