"""Gesicherte Chats (keep.py): sichern, lesen, suchen, löschen; „Chat löschen“ blendet aus, bis Neues kommt."""
import asyncio
import time

import pytest

from app import api, export, keep, store

API = "/api/v1"


def test_sichern_lesen_loeschen(client, monkeypatch):
    raw = [{"id": str(i), "timestamp": f"2026-11-{10 + i:02d}T10:00:00Z", "senderID": "@a:x", "senderName": "Anna", "type": "TEXT",
            "text": f"Nachricht {i}" + (" Arbeitszeiten" if i == 2 else "")} for i in range(1, 4)]
    raw.append({"id": "4", "timestamp": "2026-11-14T10:00:00Z", "senderID": "@a:x", "senderName": "Anna", "type": "IMAGE",
                "attachments": [{"type": "img", "srcURL": "mxc://x/bild", "mimeType": "image/jpeg", "fileName": "b.jpg"}]})
    async def meta(cid):
        return {"title": "Anna", "accountID": "signal", "type": "single"}
    async def fetch(cid, cursor, direction, with_snaps=True):
        return {"items": list(reversed(raw)), "hasMore": False, "oldestCursor": ""}
    async def about(cid):
        return {"chats": [{"id": cid, "title": "Anna", "people": []}]}
    async def media(src, mime):
        return b"JPEGDATA", "image/jpeg"
    async def info(cid):
        return {"img": ""}
    monkeypatch.setattr(export, "chat_meta", meta)
    monkeypatch.setattr(api, "fetch_messages", fetch)
    monkeypatch.setattr(api, "about", about)
    monkeypatch.setattr(api, "fetch_media", media)
    monkeypatch.setattr(api, "chat_info", info)

    job = {"state": "running", "msgs": 0}
    asyncio.run(keep._save("77", job))
    assert job["state"] == "done" and job["msgs"] == 4
    d = client.get(f"{API}/chats/kept:77/messages").json()
    assert [m["text"] for m in d["items"]][:3] == ["Nachricht 1", "Nachricht 2 Arbeitszeiten", "Nachricht 3"] and not d["more"]
    assert all(m["kept"] for m in d["items"])
    src = next(f["src"] for m in d["items"] for f in m["files"])
    assert store.load_file(src) == (b"JPEGDATA", "image/jpeg")   # Bild geht danach ohne Beeper
    assert client.get(f"{API}/chats/kept:77/about").json()["chats"][0]["title"] == "Anna"
    hits = client.get(f"{API}/chats/kept:77/search", params={"q": "arbeitszeit"}).json()["items"]
    assert [h["text"] for h in hits] == ["Nachricht 2 Arbeitszeiten"]
    lst = keep.kept_list()
    assert lst[0]["id"] == "kept:77" and lst[0]["title"] == "Anna" and lst[0]["n"] == 4
    assert client.delete(f"{API}/kept/kept:77").json()["ok"]
    assert keep.kept_list() == [] and store.load_file(src) is None
    assert client.get(f"{API}/chats/kept:77/messages").json()["items"] == []


def test_chat_loeschen_blendet_aus():
    store.hide_chat("5", "2026-11-20T10:00:00Z")
    items = [{"id": "5", "at": "2026-11-20T10:00:00Z"}, {"id": "6", "at": "2026-11-21T10:00:00Z"}]
    assert [c["id"] for c in store.drop_hidden(items)] == ["6"]
    # neue Nachricht: wieder da, und der Eintrag ist weg
    assert [c["id"] for c in store.drop_hidden([{"id": "5", "at": "2026-11-22T10:00:00Z"}])] == ["5"]
    assert [c["id"] for c in store.drop_hidden([{"id": "5", "at": "2026-11-19T10:00:00Z"}])] == ["5"]


@pytest.mark.python_only
def test_chat_loeschen_api_zusammengefuehrt(client, monkeypatch):
    calls = []
    async def rest(method, path, body=None):
        calls.append(path)
        return {}
    monkeypatch.setattr(api, "rest_call", rest)
    monkeypatch.setattr(api, "group_members", lambda cid: ["a1", "b2"] if cid == "g1" else [])
    assert client.post(f"{API}/chats/g1/hide", json={}).json()["ok"]
    assert sorted(calls) == ["/v1/chats/a1/archive", "/v1/chats/b2/archive"]
    # ohne Zeit: ab jetzt – ältere Chats bleiben weg, eine neue Nachricht holt sie zurück
    assert store.drop_hidden([{"id": "a1", "at": "2026-01-01T00:00:00Z"}, {"id": "b2", "at": "2999-01-01T00:00:00Z"}]) == [{"id": "b2", "at": "2999-01-01T00:00:00Z"}]
    assert client.post(f"{API}/chats/kept:1/hide", json={}).status_code == 400


def test_gleiche_dateien_nur_einmal(client):
    """Gleiche Dateien liegen nur einmal in chats.db; Löschen der Daten-Zeile reicht die Daten weiter; Altbestand wird nachgezogen."""
    store.index_files()
    store.save_file("mxc://x/a", b"GLEICH", "image/jpeg")
    store.save_file("mxc://x/b?enc=1", b"GLEICH", "image/png")
    store.save_file("mxc://x/c", b"ANDERS", "image/jpeg")
    d = store.db()
    assert d.execute("SELECT length(data), ref FROM files WHERE src='mxc://x/b'").fetchone() == (0, "mxc://x/a")
    assert store.load_file("mxc://x/b") == (b"GLEICH", "image/png") and store.load_file("mxc://x/c") == (b"ANDERS", "image/jpeg")
    store.drop_files(["mxc://x/a"])
    assert store.load_file("mxc://x/a") is None and store.load_file("mxc://x/b") == (b"GLEICH", "image/png")
    # Altbestand (vor dieser Fassung gesichert, ohne h): wird im Hintergrund zusammengelegt
    for s in ("old:1", "old:2", "old:3"):
        d.execute("INSERT INTO files (src, data, ct, at) VALUES (?,?,?,0)", (s, b"ALT", "audio/ogg"))
    d.commit()
    while store.dedupe_files(2):
        pass
    assert d.execute("SELECT count(*) FROM files WHERE src LIKE 'old:%' AND length(data) > 0").fetchone()[0] == 1
    assert [store.load_file(s) for s in ("old:1", "old:2", "old:3")] == [(b"ALT", "audio/ogg")] * 3
    store.drop_files(["old:1", "old:2"])
    assert store.load_file("old:3") == (b"ALT", "audio/ogg")


def test_sichern_ueber_beeper(client, fake):
    """Sichern über den Ersatz-Beeper (läuft auch gegen den Rust-Server): Job im Hintergrund, danach liest die Sicherung ohne Beeper."""
    live = [m["id"] for m in client.get(f"{API}/chats/1/messages").json()["items"] if not m.get("typing")]
    assert live
    assert client.post(f"{API}/kept/1").json()["state"] in ("running", "files", "done")
    for _ in range(200):
        j = client.get(f"{API}/kept/1/job").json()
        if j["state"] in ("done", "error"):
            break
        time.sleep(0.05)
    assert j["state"] == "done", j
    kept = client.get(f"{API}/chats/kept:1/messages").json()
    ids = [m["id"] for m in kept["items"]]
    assert set(live) <= set(ids) and all(m["kept"] and m["chat"] == "1" for m in kept["items"])
    assert j["kept"]["id"] == "kept:1" and j["kept"]["n"] == len(ids) and j["kept"]["type"] == "single"
    assert client.get(f"{API}/chats/kept:1/about").json()["kept"]
    lst = client.get(f"{API}/kept").json()
    assert [k["id"] for k in lst["items"]] == ["kept:1"] and lst["items"][0]["gone"] is False and lst["jobs"]["1"]["state"] == "done"
    assert client.post(f"{API}/kept/kept:1").status_code == 400
    assert client.delete(f"{API}/kept/1").json()["ok"]
    assert client.get(f"{API}/kept").json()["items"] == [] and client.get(f"{API}/chats/kept:1/messages").json()["items"] == []
    assert client.get(f"{API}/kept/1/job").json() == {"state": "none", "kept": None}


def test_chat_loeschen_ueber_beeper(client, fake):
    """„Chat löschen“ archiviert in Beeper (läuft auch gegen den Rust-Server); eigene Chats lassen sich so nicht löschen."""
    n = len(fake.rest)
    assert client.post(f"{API}/chats/1/hide", json={"at": "2000-01-01T00:00:00Z"}).json()["ok"]   # alt: der Chat kommt gleich wieder
    assert ("POST", "/v1/chats/1/archive", {"archived": True}) in fake.rest[n:]
    assert client.post(f"{API}/chats/kept:1/hide", json={}).status_code == 400
    assert client.post(f"{API}/chats/1/hide", json={"at": 5}).status_code == 422
