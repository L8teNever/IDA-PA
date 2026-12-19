"""Server-Seite von ida-tool (services/code/ida_tool.py): /mcp/code/<token> – Tools der IDA und der Connectors für Skripte im Code-Thread.

Der Schlüssel ist der des Laufs (nur Code-Threads, endet mit dem Lauf). Es gelten dieselben Rechte wie bei direkten Aufrufen:
Hub-Tools nach _allowed, Connector-Tools nur die, die dem Agenten freigegeben sind. Tools, die etwas ändern, fragen den Nutzer
(außer im Modus „full“). Zugangsdaten der Connectors bleiben auf dem Server."""
import json
import re

from sqlalchemy import select

from ...db import session_scope
from ...models import AgentConnector, Connector
from ..mcp import client, hub
from ..mcp.identity import Identity
from . import approvals

HUB = "ida"
READ_RE = re.compile(r"(^|_)(liste|list|lesen|read|get|suchen|search|status|details|info|verlauf|zustand|zustaende|logbuch|events|ansehen|stats|brief|conflicts|free_time|logs|uebersicht)($|_)")
MAX_OUT = 200_000


def _read_only(name: str) -> bool:
    return bool(READ_RE.search(name.lower()))


async def _connectors(me: Identity) -> dict[str, tuple[Connector, set[str]]]:
    """Connector-id -> (Connector, freigegebene Tools) dieses Agenten."""
    out = {}
    async with session_scope() as db:
        rows = (await db.execute(select(AgentConnector, Connector).join(Connector, Connector.id == AgentConnector.connector_id)
                                 .where(AgentConnector.agent_id == me.agent_id, Connector.enabled.is_(True)))).all()
        for ac, c in rows:
            enabled = set(c.enabled_tools)
            granted = {t for t in (ac.tools if ac.tools is not None else enabled) if t in enabled}
            out[c.id] = (c, granted)
    return out


def _split(name: str) -> tuple[str, str]:
    server, sep, tool = name.partition(":")
    return (server, tool) if sep else (HUB, name)


async def _hub_defs(me: Identity, token: str) -> list[dict]:
    r = await hub.handle(token, {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    return r["result"]["tools"] if r else []


async def handle(token: str, body: dict) -> dict:
    me = hub.get(token)
    if not me or not me.code or not me.chat_id:
        return {"error": "Kein Code-Thread"}
    op = body.get("op")
    if op in ("list", "schema"):
        arg = str(body.get("arg") or "").strip()
        conns = await _connectors(me)
        defs = [(HUB, t["name"], t.get("description", ""), t.get("inputSchema")) for t in await _hub_defs(me, token) if t["name"] != "code_approve"]
        for cid, (c, granted) in conns.items():
            try:
                for t in await client.tool_defs(c):
                    if not c.tools or t["name"] in granted:
                        defs.append((cid, t["name"], t.get("description", ""), t.get("inputSchema")))
            except Exception as e:  # noqa: BLE001 – ein kaputter Server soll die Liste nicht verhindern
                defs.append((cid, "?", f"Tools nicht abrufbar: {str(e)[:100]}", None))
        label = lambda s, n: n if s == HUB else f"{s}:{n}"  # noqa: E731
        if op == "schema":
            hit = next((d for d in defs if label(d[0], d[1]) == arg), None)
            if not hit:
                return {"error": f"Tool „{arg}“ gibt es nicht (ida-tool --list)"}
            return {"text": json.dumps({"name": label(hit[0], hit[1]), "description": hit[2], "parameters": hit[3]}, ensure_ascii=False, indent=1)}
        lines = [f"{label(s, n)} – {(d or '').strip().splitlines()[0][:110] if (d or '').strip() else ''}" for s, n, d, _ in defs
                 if not arg or arg.lower() in f"{label(s, n)} {d}".lower()]
        return {"text": "\n".join(lines) or "keine Treffer"}
    if op != "call":
        return {"error": "Unbekannte Aktion"}
    server, tool = _split(str(body.get("tool") or ""))
    args = body.get("args") if isinstance(body.get("args"), dict) else {}
    if not tool or tool in ("code_approve",):
        return {"error": "Tool nicht erlaubt"}
    conns = await _connectors(me) if server != HUB else {}
    if server != HUB and (server not in conns or (conns[server][0].tools and tool not in conns[server][1])):
        return {"error": f"Tool „{server}:{tool}“ ist diesem Agenten nicht freigegeben"}
    if me.mode != "full" and not _read_only(tool):  # ändernde Tools gehen sonst am Freigabe-Dialog vorbei
        shown = f"mcp__{HUB if server == HUB else server}__{tool}"
        if (await approvals.ask(me.chat_id, shown, args)).get("behavior") != "allow":
            return {"error": "Der Nutzer hat das abgelehnt."}
    if server == HUB:
        r = await hub.handle(token, {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}})
        res = r["result"] if r and "result" in r else {"isError": True, "content": [{"type": "text", "text": (r or {}).get("error", {}).get("message", "Fehler")}]}
        text = "\n".join(c.get("text", "") for c in res.get("content", []) if c.get("type") == "text") or "(ohne Text)"
        return {"error": text[:2000]} if res.get("isError") else {"text": text[:MAX_OUT]}
    try:
        return {"text": (await client.call_tool(conns[server][0], tool, args))[:MAX_OUT]}
    except Exception as e:  # noqa: BLE001
        return {"error": str(e)[:500] or e.__class__.__name__}
