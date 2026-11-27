"""Snap-Bilder aus Beeper Desktops Datenbank: nur Snapchat-Bilder/-Videos ohne Anhang, Ergebnis wird gemerkt."""
import asyncio
import json

from app import snapdb

SNAP = {"id": "89752", "accountID": "snapchat.me", "type": "IMAGE"}
ATT = [{"id": "mxc://local.beeper.com/x", "srcURL": "mxc://local.beeper.com/x", "type": "img", "mimeType": "image/jpeg"}]


def test_wants_and_parse():
    assert snapdb.wants(SNAP)
    assert not snapdb.wants({**SNAP, "attachments": ATT}) and not snapdb.wants({**SNAP, "accountID": "whatsapp.1"})
    assert not snapdb.wants({**SNAP, "type": "TEXT"}) and not snapdb.wants({**SNAP, "id": "abc"})
    out = f"89752\t{json.dumps(ATT)}\n1\t[]\nkaputt\n2\t[{{\"srcURL\": \"file:///C:/x\"}}]\r\n"
    assert snapdb.parse(out) == {"89752": ATT}


def test_fill(monkeypatch):
    monkeypatch.setattr(snapdb.get_settings(), "beeper_ssh", "ssh://Docker:pw@10.7.0.1:2222")
    assert snapdb.target() == {"host": "10.7.0.1", "port": 2222, "username": "Docker", "password": "pw"}
    snapdb._hit.clear(); snapdb._miss.clear()
    calls = []

    async def fake(ids):
        calls.append(list(ids))
        return {"89752": ATT}
    monkeypatch.setattr(snapdb, "lookup", fake)
    a, b = dict(SNAP), {**SNAP, "id": "5"}
    asyncio.run(snapdb.fill([a, b, {"id": "7", "type": "TEXT"}]))
    assert a["attachments"] == ATT and "attachments" not in b and calls == [["89752", "5"]]
    asyncio.run(snapdb.fill([dict(SNAP), {**SNAP, "id": "5"}]))   # gemerkt bzw. 60 s Pause: keine zweite Abfrage
    assert len(calls) == 1


def test_off(monkeypatch):
    monkeypatch.setattr(snapdb.get_settings(), "beeper_ssh", "")
    m = dict(SNAP)
    asyncio.run(snapdb.fill([m]))
    assert "attachments" not in m


def test_receipts_parse_and_apply():
    out = "R:@snapchat_mia:beeper.local\t1795804468571\nR:@l8tenever:beeper.com\t1795805759693\nkaputt\nR:@x\tabc\n"
    rec = snapdb.parse_receipts(out)
    assert rec == {"@snapchat_mia:beeper.local": 1795804468571, "@l8tenever:beeper.com": 1795805759693}
    rec["@snapchatbot:beeper.local"] = 1795809999999
    me = "@l8tenever:beeper.com"
    before = {"id": "1", "isSender": True, "senderID": me, "timestamp": "2026-11-27T18:20:47.891Z", "seen": {me: "2026-11-27T18:20:53Z"}}
    after = {"id": "2", "isSender": True, "senderID": me, "timestamp": "2026-11-27T18:38:12.920Z", "seen": {me: "x"}}
    theirs = {"id": "3", "isSender": False, "senderID": "@snapchat_mia:beeper.local", "timestamp": "2026-11-27T18:00:00Z"}
    snapdb.apply([after, theirs, before], rec)
    assert before["seen"]["@snapchat_mia:beeper.local"] == "2026-11-27T18:34:28.571Z"   # vor ihrer Lesebestätigung geschickt
    assert set(after["seen"]) == {me} and "seen" not in theirs                         # danach geschickt: noch nicht gesehen
    assert "@snapchatbot:beeper.local" not in before["seen"]
    from app.api import seen_by
    assert [x["id"] for x in seen_by(before, {me}, {"@snapchat_mia:beeper.local": "Mia"})] == ["@snapchat_mia:beeper.local"]


def test_receipts_cached(monkeypatch):
    monkeypatch.setattr(snapdb.get_settings(), "beeper_ssh", "ssh://Docker:pw@10.7.0.1:2222")
    snapdb._rcpt.clear()
    calls = []

    async def fake(room):
        calls.append(room)
        return {"@a:beeper.local": 5}
    monkeypatch.setattr(snapdb, "lookup_receipts", fake)
    room = "!8qCIZfOTROWHjyrHrIWK:beeper.local"

    async def go():
        assert await snapdb.receipts(room) == {"@a:beeper.local": 5}
        assert await snapdb.receipts(room) == {"@a:beeper.local": 5}   # gemerkt
        assert await snapdb.receipts("kein raum; DROP") == {}
    asyncio.run(go())
    assert calls == [room]
