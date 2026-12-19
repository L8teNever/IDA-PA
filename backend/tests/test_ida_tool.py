"""ida-tool: Skripte in Code-Threads rufen IDA-Tools; ändernde Tools fragen den Nutzer, außer im Modus full."""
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


def handle(client, token, body):
    r = client.post(f"/mcp/code/{token}", json=body)
    return r.status_code, r.json() if r.status_code == 200 else {}


def test_only_code_threads_get_in(client):
    assert handle(client, "falsch", {"op": "list"})[0] == 404
    token = identity.issue(Identity(agent_id="ida", is_main=True, chat_id="c1"))
    assert handle(client, token, {"op": "list"})[0] == 404


def test_list_schema_and_call(client):
    token = issue()
    text = handle(client, token, {"op": "list", "arg": "code_"})[1]["text"]
    assert "code_commit" in text and "code_approve" not in text
    sch = json.loads(handle(client, token, {"op": "schema", "arg": "code_commit"})[1]["text"])
    assert sch["name"] == "code_commit"
    assert "error" in handle(client, token, {"op": "call", "tool": "code_approve", "args": {}})[1]
    assert "error" in handle(client, token, {"op": "call", "tool": "google:gibt_es_nicht", "args": {}})[1]
    out = handle(client, token, {"op": "call", "tool": "reminder_list", "args": {}})[1]
    assert "text" in out, out


def test_changing_tool_asks_unless_full(client, monkeypatch):
    asked = []

    async def ask(chat_id, tool, tool_input):
        asked.append(tool)
        return {"behavior": "deny", "message": "nein"}

    monkeypatch.setattr(ida_gateway.approvals, "ask", ask)
    body = {"op": "call", "tool": "memory_save", "args": {"text": "x"}}
    assert "abgelehnt" in handle(client, issue(mode="ask"), body)[1]["error"]
    assert asked == ["mcp__ida__memory_save"]
    handle(client, issue(mode="full"), body)
    assert asked == ["mcp__ida__memory_save"]  # full: keine Frage mehr


def test_client_needs_the_run_url(monkeypatch, capsys):
    monkeypatch.delenv("IDA_TOOL_URL", raising=False)
    assert ida_tool.main(["--list"]) == 2
    assert "Code-Threads" in capsys.readouterr().err
