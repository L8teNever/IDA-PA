"""Bearbeiten: Echo der Brücke kurz nach dem Senden zählt nicht, Bearbeitungen in Netzwerken ohne Bearbeiten sind „nicht gesendet“."""
import asyncio

import pytest


def test_echo_der_bruecke_ist_keine_bearbeitung():
    from app import api
    m = {"timestamp": "2026-11-25T11:30:42.663Z", "editedTimestamp": "2026-11-25T11:30:42.748Z"}
    assert api.real_edit(m) is False
    assert api.real_edit({**m, "editedTimestamp": "2026-11-25T11:41:04.167Z"}) is True
    assert api.real_edit({"timestamp": "2026-11-25T11:30:42Z"}) is False


def test_faehigkeit_bearbeiten():
    from app import api
    assert api.caps_edit(None) is None
    assert api.caps_edit({"reply": 2, "delete": 2}) is False   # Snapchat: kein „edit“
    assert api.caps_edit({"edit": 2}) is True
    assert api.caps_edit({"edit": 0}) is False


def test_bearbeitung_ohne_faehigkeit_ist_fehlgeschlagen(monkeypatch):
    from app import api

    async def snap(_cid):
        return {"reply": 2}
    monkeypatch.setattr(api, "chat_caps", snap)
    items = [{"mine": True, "edited": True, "deleted": False}, {"mine": False, "edited": True, "deleted": False}, {"mine": True, "edited": False, "deleted": False}]
    asyncio.run(api.mark_failed_edits("c1", items))
    assert [m.get("edit_failed", False) for m in items] == [True, False, False]

    async def wa(_cid):
        return {"edit": 2}
    monkeypatch.setattr(api, "chat_caps", wa)
    items = [{"mine": True, "edited": True, "deleted": False}]
    asyncio.run(api.mark_failed_edits("c2", items))
    assert "edit_failed" not in items[0]


@pytest.mark.python_only
def test_bearbeiten_wird_abgelehnt_wenn_das_netzwerk_es_nicht_kann(client, monkeypatch):
    from app import api

    async def snap(_cid):
        return {"reply": 2}
    monkeypatch.setattr(api, "chat_caps", snap)
    r = client.put("/api/v1/chats/c1/messages/m1", json={"text": "neu"})
    assert r.status_code == 400 and "bearbeiten" in r.json()["detail"]


def test_geloeschte_letzte_nachricht_schiebt_den_chat_nicht_nach_oben(monkeypatch):
    """Nach dem Löschen meldet Beeper noch die gelöschte Nachricht als neueste: der Chat bekommt Zeit und Vorschau der Nachricht davor."""
    from app import api

    async def msgs(_cid, _cur, _dir):
        return {"items": [{"id": "9", "timestamp": "2026-11-25T12:45:47Z", "type": "STICKER", "isSender": True},
                          {"id": "8", "timestamp": "2026-11-24T17:30:54Z", "type": "TEXT", "text": "Hahah", "isSender": True}]}
    monkeypatch.setattr(api, "fetch_messages", msgs)
    api._gone.clear(); api._gone_fix.clear()
    api.mark_gone("c1", "9")
    items = [{"id": "c1", "type": "group", "at": "2026-11-25T12:45:47Z", "last": {"text": ""}},
             {"id": "c2", "type": "single", "at": "2026-11-25T12:30:00Z", "last": {"text": "x"}}]
    prev = {"c1": {"id": "9", "timestamp": "2026-11-25T12:45:47Z"}, "c2": {"id": "1"}}
    out = asyncio.run(api.skip_deleted(items, prev))
    assert [c["id"] for c in out] == ["c2", "c1"]
    assert out[1]["at"] == "2026-11-24T17:30:54Z" and out[1]["last"]["text"] == "Hahah"
