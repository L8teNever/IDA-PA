"""ida-tool: Skripte in Code-Threads rufen IDA-Tools; ändernde Tools fragen den Nutzer, außer im Modus full."""
import asyncio
import json

import pytest

from app.services.code import ida_gateway, ida_tool
from app.services.mcp import identity
from app.services.mcp.identity import Identity


def issue(**kw):
    return identity.issue(Identity(**{"agent_id": "ida", "is_main": False, "chat_id": "c1", "code": True, "mode": "full", **kw}))


def test_read_only_names():
    for n in ("google_mails_suchen", "kontext_links_liste", "chat_read", "server_status", "calendar_events", "homeassistant_zustand_lesen"):
        assert ida_gateway._read_only(n), n
    for n in ("google_mail_senden", "homeassistant_ausschalten", "memory_save", "server_aktion", "calendar_event_delete"):
        assert not ida_gateway._read_only(n), n


@pytest.mark.asyncio
async def test_only_code_threads_get_in():
    assert (await ida_gateway.handle("falsch", {"op": "list"}))["error"] == "Kein Code-Thread"
    token = identity.issue(Identity(agent_id="ida", is_main=True, chat_id="c1"))
    assert (await ida_gateway.handle(token, {"op": "list"}))["error"] == "Kein Code-Thread"


@pytest.mark.asyncio
async def test_list_schema_and_call(client):
    token = issue()
    text = (await ida_gateway.handle(token, {"op": "list", "arg": "code_"}))["text"]
    assert "code_commit" in text and "code_approve" not in text
    sch = json.loads((await ida_gateway.handle(token, {"op": "schema", "arg": "code_commit"}))["text"])
    assert sch["name"] == "code_commit"
    assert "error" in await ida_gateway.handle(token, {"op": "call", "tool": "code_approve", "args": {}})
    assert "error" in await ida_gateway.handle(token, {"op": "call", "tool": "google:gibt_es_nicht", "args": {}})
    out = await ida_gateway.handle(token, {"op": "call", "tool": "reminder_list", "args": {}})
    assert "text" in out, out


@pytest.mark.asyncio
async def test_changing_tool_asks_unless_full(client, monkeypatch):
    asked = []

    async def ask(chat_id, tool, tool_input):
        asked.append(tool)
        return {"behavior": "deny", "message": "nein"}

    monkeypatch.setattr(ida_gateway.approvals, "ask", ask)
    body = {"op": "call", "tool": "memory_save", "args": {"text": "x"}}
    assert "abgelehnt" in (await ida_gateway.handle(issue(mode="ask"), body))["error"]
    assert asked == ["mcp__ida__memory_save"]
    await ida_gateway.handle(issue(mode="full"), body)
    assert asked == ["mcp__ida__memory_save"]  # full: keine Frage mehr


def test_client_needs_the_run_url(monkeypatch, capsys):
    monkeypatch.delenv("IDA_TOOL_URL", raising=False)
    assert ida_tool.main(["--list"]) == 2
    assert "Code-Threads" in capsys.readouterr().err
