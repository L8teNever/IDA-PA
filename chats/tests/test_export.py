"""Anonymer Export: ganzer Verlauf über mehrere Seiten, Decknamen statt Namen, Antworten als #Nummer."""
import time
from datetime import datetime, timezone

import pytest

from app import api, export

API = "/api/v1"

PAGES = {
    "": {"items": [
        {"id": "m3", "timestamp": "2026-11-12T10:40:00Z", "senderID": "@luka:x", "senderName": "Luka Berger", "type": "TEXT",
         "text": "Ja Simon, ruf mich an: +49 151 2345678 oder luka@mail.de, https://www.youtube.com/watch?v=abc", "isSender": False,
         "linkedMessageID": "m1", "reactions": [{"reactionKey": "👍", "participantID": "@me:x", "isSender": True}]},
        {"id": "m2", "timestamp": "2026-11-12T10:39:00Z", "senderID": "@luka:x", "senderName": "Luka Berger", "type": "VOICE", "text": "", "isSender": False,
         "attachments": [{"srcURL": "mxc://x/v2", "mimeType": "audio/ogg", "isVoiceNote": True, "duration": 75, "transcription": {"transcription": "Hey Luka hier"}}]},
        {"id": "r1", "timestamp": "2026-11-12T10:39:30Z", "type": "REACTION", "text": "👍", "senderID": "@luka:x"},
        {"id": "s1", "timestamp": "2026-11-12T10:39:10Z", "type": "NOTICE", "text": "Luka Berger left the chat", "senderID": "@luka:x"}],
        "hasMore": True, "oldestCursor": "c1"},
    "c1": {"items": [
        {"id": "m1", "timestamp": "2026-11-10T08:00:00Z", "senderID": "@me:x", "senderName": "Simon Muster", "type": "TEXT", "text": "Treffen morgen?", "isSender": True,
         "isDeleted": False, "attachments": [{"srcURL": "file:///C:/Users/Simon/AppData/Roaming/BeeperTexts/media/a/b.jpg", "mimeType": "image/jpeg", "fileName": "IMG_Simon.jpg"}]},
        {"id": "m0", "timestamp": "2026-11-09T08:00:00Z", "senderID": "@luka:x", "senderName": "Luka Berger", "type": "TEXT", "text": "", "isDeleted": True,
         "linkedMessageID": "uralt"}],
        "hasMore": True, "oldestCursor": "c1"},   # gleicher Cursor noch einmal: muss trotzdem aufhören
}


def run_export(client, monkeypatch, **body):
    calls = []

    async def fake_fetch(chat_id, cursor, direction):
        calls.append(cursor)
        return PAGES[cursor if cursor in PAGES else "c1"]

    async def fake_meta(cid):
        return {"type": "single", "accountID": "whatsapp.4915199999", "title": "Luka Berger",
                "participants": {"items": [{"id": "@me:x", "fullName": "Simon Muster", "isSelf": True}, {"id": "@luka:x", "fullName": "Luka Berger", "username": "lukab"}]}}
    monkeypatch.setattr(api, "fetch_messages", fake_fetch)
    monkeypatch.setattr(export, "chat_meta", fake_meta)
    r = client.post(f"{API}/export", json={"chats": ["1"], **body})
    assert r.status_code == 200, r.text
    jid = r.json()["id"]
    for _ in range(100):
        st = client.get(f"{API}/export/{jid}").json()
        if st["state"] != "running":
            break
        time.sleep(0.05)
    assert st["state"] == "done", st
    f = client.get(f"{API}/export/{jid}/file")
    assert f.status_code == 200 and "attachment" in f.headers["content-disposition"]
    return f, calls


@pytest.mark.python_only
def test_export_text_anonym(client, monkeypatch):
    f, calls = run_export(client, monkeypatch)
    t = f.text
    assert calls == ["", "c1"]   # zwei Seiten, dann Schluss (Cursor wiederholt sich)
    for leak in ("Luka", "Simon", "Muster", "Berger", "lukab", "151", "luka@mail.de", "youtube.com/watch", "4915199999", "C:/Users", "IMG_", "@luka:x", "mxc://"):
        assert leak not in t, leak
    assert "WhatsApp" in t and "4 Nachrichten" in t
    lines = [l for l in t.splitlines() if l.startswith("#")]
    assert lines[0].endswith("User 2 ↩ (auf eine ältere Nachricht): [gelöscht]")
    assert "User 1: [Bild] Treffen morgen?" in lines[1]
    assert "User 2: [Sprachnachricht 1:15] „Hey User 2 hier“" in lines[2]
    assert "User 2 ↩ #2 (User 1: „[Bild] Treffen morgen?“): Ja User 1, ruf mich an: [Nummer] oder [E-Mail], [Link: youtube.com]" in lines[3]
    assert "Reaktionen: 👍 User 1" in t
    assert "left the chat" not in t


@pytest.mark.python_only
def test_export_json_und_ich(client, monkeypatch):
    days = (datetime.now(timezone.utc) - datetime(2026, 11, 10, 8, tzinfo=timezone.utc)).days + 1   # Grenze zwischen m0 und m1
    f, _ = run_export(client, monkeypatch, format="json", me=True, days=days)
    d = f.json()
    ms = d["chats"][0]["messages"]
    assert [m["n"] for m in ms] == [1, 2, 3]   # m0 (09.11.) fällt raus, m1 (10.11.) bleibt
    assert ms[0]["from"] == "Ich" and ms[2]["reply_to"] == 1 and ms[2]["from"] == "User 1"
    assert "Simon" not in f.text and "Luka" not in f.text


def test_export_unbekannt(client):
    assert client.get(f"{API}/export/nix").status_code == 404
    assert client.post(f"{API}/export", json={"chats": []}).status_code == 422


# ---------------- dieselben Fälle über HTTP + Ersatz-Beeper (laufen auch gegen den Rust-Server) ----------------
META = {"type": "single", "accountID": "whatsapp.4915199999", "title": "Luka Berger",
        "participants": {"items": [{"id": "@me:x", "fullName": "Simon Muster", "isSelf": True}, {"id": "@luka:x", "fullName": "Luka Berger", "username": "lukab"}]}}


def http_export(client, fake, **body):
    fake.chat_msgs["ex1"] = {"pages": PAGES, "else": "c1"}
    fake.chat_meta["ex1"] = META
    n0 = len(fake.calls)
    try:
        r = client.post(f"{API}/export", json={"chats": ["ex1"], **body})
        assert r.status_code == 200, r.text
        v = r.json()
        assert v["state"] == "running" and v["chats"] == 1 and v["total"] is None and v["size"] == 0
        jid = v["id"]
        for _ in range(100):
            st = client.get(f"{API}/export/{jid}").json()
            if st["state"] != "running":
                break
            time.sleep(0.05)
        assert st["state"] == "done", st
        assert st["size"] > 0 and st["name"].startswith("chats-anonym-")
        f = client.get(f"{API}/export/{jid}/file")
        assert f.status_code == 200 and "attachment" in f.headers["content-disposition"] and f.headers["cache-control"] == "no-store"
        assert "inline" in client.get(f"{API}/export/{jid}/file", params={"inline": "1"}).headers["content-disposition"]
        cursors = [a.get("cursor", "") for n, a in fake.calls[n0:] if n == "rest_messages_ex1"]
        return f, cursors
    finally:
        fake.chat_msgs.pop("ex1", None)
        fake.chat_meta.pop("ex1", None)


def test_http_export_text_anonym(client, fake):
    f, cursors = http_export(client, fake)
    t = f.text
    assert f.headers["content-type"].startswith("text/plain")
    assert cursors == ["", "c1"]   # zwei Seiten, dann Schluss (Cursor wiederholt sich)
    for leak in ("Luka", "Simon", "Muster", "Berger", "lukab", "151", "luka@mail.de", "youtube.com/watch", "4915199999", "C:/Users", "IMG_", "@luka:x", "mxc://"):
        assert leak not in t, leak
    assert "WhatsApp" in t and "4 Nachrichten" in t
    assert "(09.11.2026 – 12.11.2026)" in t
    lines = [l for l in t.splitlines() if l.startswith("#")]
    assert lines[0] == "#1 [09.11.2026 09:00] User 2 ↩ (auf eine ältere Nachricht): [gelöscht]"
    assert lines[1] == "#2 [10.11.2026 09:00] User 1: [Bild] Treffen morgen?"
    assert lines[2] == "#3 [12.11.2026 11:39] User 2: [Sprachnachricht 1:15] „Hey User 2 hier“"
    assert lines[3] == ("#4 [12.11.2026 11:40] User 2 ↩ #2 (User 1: „[Bild] Treffen morgen?“): Ja User 1, ruf mich an: [Nummer] oder [E-Mail], "
                        "[Link: youtube.com]")
    assert "    Reaktionen: 👍 User 1" in t.splitlines()
    assert "left the chat" not in t


def test_http_export_json_und_ich(client, fake):
    days = (datetime.now(timezone.utc) - datetime(2026, 11, 10, 8, tzinfo=timezone.utc)).days + 1   # Grenze zwischen m0 und m1
    f, _ = http_export(client, fake, format="json", me=True, days=days)
    assert f.headers["content-type"].startswith("application/json")
    d = f.json()
    assert d["days"] == days and "note" in d
    c = d["chats"][0]
    assert (c["chat"], c["app"], c["type"]) == ("Chat 1", "WhatsApp", "Einzelchat")
    ms = c["messages"]
    assert [m["n"] for m in ms] == [1, 2, 3]   # m0 (09.11.) fällt raus, m1 (10.11.) bleibt
    assert ms[0]["from"] == "Ich" and ms[2]["reply_to"] == 1 and ms[2]["from"] == "User 1"
    assert ms[0]["files"] == [{"kind": "image"}]
    assert ms[1]["files"] == [{"kind": "audio", "seconds": 75, "transcript": "Hey User 1 hier"}]
    assert ms[2]["reactions"] == [{"key": "👍", "from": "Ich"}] and ms[2]["reply_old"] is False
    assert "Simon" not in f.text and "Luka" not in f.text
    assert f.text.startswith('{\n "created": ')   # json.dumps(indent=1)


def test_http_export_pruefen(client):
    assert client.post(f"{API}/export", json={"chats": ["x"], "format": "pdf"}).status_code == 422
    assert client.post(f"{API}/export", json={"chats": ["x"], "days": -1}).status_code == 422
    assert client.post(f"{API}/export", json={"chats": ["x"] * 51}).status_code == 422
    assert client.post(f"{API}/export", json={}).status_code == 422
    assert client.get(f"{API}/export/nix/file").status_code == 404
