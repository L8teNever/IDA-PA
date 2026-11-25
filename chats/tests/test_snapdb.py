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
