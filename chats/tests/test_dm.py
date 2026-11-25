"""Gruppeninfo → Mitglied: Einzelchat über das Verzeichnis aller Chats finden (gleiches Konto bevorzugt)."""
import asyncio

import pytest
from fastapi import HTTPException

from app import api


class R:
    def __init__(self, d, code=200):
        self.status_code, self._d = code, d

    def json(self):
        return self._d


def test_dm_of(monkeypatch):
    pages = {None: {"items": [
        {"type": "group", "localChatID": "10", "accountID": "whatsapp.1", "participants": {"items": [{"id": "@a"}, {"id": "@b"}]}},
        {"type": "single", "localChatID": "11", "accountID": "whatsapp.1", "participants": {"items": [{"id": "@me", "isSelf": True}, {"id": "@a"}]}},
    ], "hasMore": True, "oldestCursor": "c1"},
        "c1": {"items": [{"type": "single", "localChatID": "12", "accountID": "signal.1", "participants": {"items": [{"id": "@b"}]}}], "hasMore": False}}

    async def fake(path, **kw):
        if path == "/v1/chats":
            return R(pages[kw.get("cursor")])
        return R({"accountID": "whatsapp.1"})
    monkeypatch.setattr(api, "rest_get", fake)
    api._dm_index = None
    assert asyncio.run(api.dm_of("10", "@a")) == {"id": "11"}
    assert asyncio.run(api.dm_of("10", "@b")) == {"id": "12"}   # anderes Konto: besser als nichts
    with pytest.raises(HTTPException):
        asyncio.run(api.dm_of("10", "@z"))
