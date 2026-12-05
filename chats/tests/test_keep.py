"""Gesicherte Chats (keep.py): sichern, lesen, suchen, löschen; „Chat löschen“ blendet aus, bis Neues kommt."""
import time



API = "/api/v1"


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
