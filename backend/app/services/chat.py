"""Live chat with an agent: streams the answer and stores everything in the database.

The answer runs as a background task on the server: it goes on (and is saved) when the browser switches
the page, closes the app or loses the connection. The browser only follows it (follow) and can come back
later – a reopened chat replays what was written so far and keeps streaming.

Events (NDJSON lines to the browser):
  {"chat": {...}}  first, with the chat id (new chats get one here)
  {"text": "…"}    answer text (streamed)
  {"tool": {id, server, name, input}} / {"tool_result": {id, error, content}}
  {"sys": "…"}     info line (e.g. switched account because of the limit)
  {"approval": {id, tool, input}} / {"approval_done": {id, decision}}   code threads: a request waits for the user
  {"context": {used, window}}  how full Claude's context is (code threads show it); {"compact": {pre_tokens, trigger}} it was summarised
  {"done": {"ok", "error"?, "message_id", "ctx"?}}

Code threads (kind="code") are chats of a code project: the main agent works in the project folder with real
tools (services/code), with the same memory and internal tools as every chat.
"""
import asyncio
import logging
import time
from collections.abc import AsyncIterator
from contextlib import aclosing
from pathlib import Path

from sqlalchemy import select

from ..config import get_settings
from ..db import session_scope, utcnow
from ..models import Account, Agent, Chat, ChatMessage, CodeProject, Skill
from . import code as code_area
from . import files as file_svc
from . import autoroute, chat_queue, context_links, providers, runs
from .code import approvals, git, github
from .claude import runner
from .claude.models import stronger
from .errors import Invalid, NotFound
from .mcp import identity

log = logging.getLogger("ida.chat")
FORK = "fork:"  # session_id of a branched thread before its first answer: "fork:<session of the original>"
KEEP_FINISHED = 120  # seconds a finished run stays followable (a browser that comes back just then still gets "done")


def chat_dict(c: Chat) -> dict:
    return {"id": c.id, "agent_id": c.agent_id, "title": c.title, "model": c.model, "account_id": c.account_id,
            "kind": c.kind, "project_id": c.project_id, "permission_mode": c.permission_mode,
            "context": bool(c.context or c.context_event or c.context_board),   # Kontext-Chat (aus einem Kontext-Link): die Seite zeigt Hinweis und Live-Knopf
            "created_at": c.created_at.isoformat(), "updated_at": c.updated_at.isoformat()}


PERMISSION_MODES = ("ask", "edits", "full")


def _transcript(msgs: list[ChatMessage]) -> str:
    lines = []
    for m in msgs:
        names = [f["name"] for f in (m.meta or {}).get("files") or []]
        if m.role in ("user", "assistant") and (m.text or names):
            note = f" [Anhang: {', '.join(names)}]" if names else ""
            lines.append(f"{'Nutzer' if m.role == 'user' else 'Assistent'}: {m.text}{note}")
    return "\n".join(lines)[-12000:]


# chat id -> set when the user presses stop; the running answer ends and what was written so far is kept
_stops: dict[str, asyncio.Event] = {}


def stop(chat_id: str) -> bool:
    ev = _stops.get(chat_id)
    if ev:
        ev.set()
    approvals.cancel_chat(chat_id)  # a request that waits for the user would keep the run alive
    return bool(ev)


async def _until(source: AsyncIterator[dict], stopped: asyncio.Event) -> AsyncIterator[dict]:
    """Passes the run's events on until the stop button is pressed; then the run is closed (stops the CLI)."""
    async with aclosing(source) as events:
        halt = asyncio.ensure_future(stopped.wait())
        try:
            while True:
                nxt = asyncio.ensure_future(events.__anext__())
                await asyncio.wait({nxt, halt}, return_when=asyncio.FIRST_COMPLETED)
                if not nxt.done():
                    nxt.cancel()
                    try:
                        await nxt
                    except (asyncio.CancelledError, StopAsyncIteration):
                        pass
                    return
                try:
                    yield nxt.result()
                except StopAsyncIteration:
                    return
        finally:
            halt.cancel()


class _Live:
    """A running answer: every event is kept, so any number of browsers can follow it – also from the start."""

    def __init__(self) -> None:
        self.events: list[dict] = []
        self.done = False
        self.cond = asyncio.Condition()
        self.started = utcnow()  # shown as "läuft seit …" when a browser follows it later

    async def push(self, ev: dict) -> None:
        async with self.cond:
            self.events.append(ev)
            self.cond.notify_all()

    async def finish(self) -> None:
        async with self.cond:
            self.done = True
            self.cond.notify_all()

    async def follow(self, after: int = 0) -> AsyncIterator[dict]:
        i = max(0, after)
        while True:
            async with self.cond:
                while i >= len(self.events) and not self.done:
                    await self.cond.wait()
                new, finished = self.events[i:], self.done
            for ev in new:
                yield ev
            i += len(new)
            if finished and i >= len(self.events):
                return


_live: dict[str, _Live] = {}
_tasks: set[asyncio.Task] = set()  # keeps the background runs referenced


_starting: dict[str, object] = {}  # chat id -> finished run; the next message from the queue is being started


def _busy(chat_id: str) -> bool:
    live = _live.get(chat_id)
    return bool(live and not live.done)


def running(chat_id: str) -> bool:
    return chat_id in _starting or _busy(chat_id)


def running_count() -> int:
    return sum(1 for c in {*_live, *_starting} if running(c))


def running_since(chat_id: str):
    live = _live.get(chat_id)
    return live.started if live and not live.done else utcnow() if chat_id in _starting else None


async def push(chat_id: str, ev: dict) -> None:
    """An extra event into the running answer (e.g. an approval request), seen by every browser that follows it."""
    live = _live.get(chat_id)
    if live and not live.done:
        await live.push(ev)


def follow(chat_id: str, after: int = 0) -> AsyncIterator[dict] | None:
    """The events of the chat's current (or just finished) answer; None = nothing running."""
    if chat_id in _starting:
        return _follow_next(chat_id, after)
    live = _live.get(chat_id)
    return live.follow(after) if live else None


async def _follow_next(chat_id: str, after: int) -> AsyncIterator[dict]:
    """The next queued message is just being started: wait for its run and follow that one."""
    old = _starting.get(chat_id)
    while chat_id in _starting:
        await asyncio.sleep(0.1)
    live = _live.get(chat_id)
    if not live or live is old:
        yield {"done": {"ok": False, "error": "Die nächste Nachricht aus der Warteschlange konnte nicht starten"}}
        return
    async for ev in live.follow(after):
        yield ev


async def _run_queued(chat_id: str, item: dict) -> None:
    """Starts the next message from the chat's queue (the user may long be gone)."""
    try:
        await start_chat(chat_id=chat_id, agent_id=None, text=item.get("text") or "", model=item.get("model"),
                         account_id=item.get("account_id"), skill_id=None, effort=item.get("effort"),
                         advisor=item.get("advisor"), file_ids=item.get("files") or [], _queued=True)
    except Exception as e:  # noqa: BLE001 – the message must not get lost
        log.warning("queued message for %s did not start: %s", chat_id, e)
        await chat_queue.put_back(chat_id, item, str(e) or e.__class__.__name__)
    finally:
        _starting.pop(chat_id, None)


async def start_chat(*, chat_id: str | None, agent_id: str | None, text: str, model: str | None, account_id: str | None,
                     skill_id: str | None, effort: str | None = None, file_ids: list[str] | None = None,
                     project_id: str | None = None, permission_mode: str | None = None, _queued: bool = False,
                     advisor: str | None = None,
                     shown: str | None = None, extra_meta: dict | None = None) -> dict:
    """Saves the message and starts the answer in the background; returns the chat (follow it with follow()).
    project_id: a new thread of this code project; permission_mode: rights of a code thread (ask | edits | full).
    shown: what the chat shows instead of text (the model still gets text); extra_meta: goes into the message (e.g. from_agent)."""
    if chat_id and chat_id in _starting and not _queued:
        raise Invalid("Hier läuft noch eine Antwort – warte kurz oder stoppe sie")
    state, order, prompt, skill_id, attachments, info = await _prepare(chat_id=chat_id, agent_id=agent_id, text=text, model=model,
                                                                       account_id=account_id, skill_id=skill_id, file_ids=file_ids or [],
                                                                       project_id=project_id, permission_mode=permission_mode,
                                                                       shown=shown, extra_meta=extra_meta)
    live = _live[state["chat_id"]] = _Live()
    stopped = _stops[state["chat_id"]] = asyncio.Event()

    async def drive():
        try:
            async for ev in _answer(state, order, prompt, skill_id, effort or (state["route"] or {}).get("effort"), stopped, attachments,
                                      advisor=advisor):
                await live.push(ev)
        except Exception as e:  # noqa: BLE001 – the browser must always get an end
            log.exception("chat answer %s failed", state["chat_id"])
            await live.push({"done": {"ok": False, "error": f"Fehler: {str(e)[:300] or e.__class__.__name__}"}})
        finally:
            approvals.cancel_chat(state["chat_id"])
            nxt = None
            try:  # waits something in the queue? then it goes out next (also when nobody looks)
                nxt = await chat_queue.take(state["chat_id"], user_stopped=stopped.is_set())
            except Exception:
                log.exception("queue of %s", state["chat_id"])
            if nxt:
                _starting[state["chat_id"]] = live  # browsers that come back now wait for the next run
            await live.finish()
            if _stops.get(state["chat_id"]) is stopped:
                del _stops[state["chat_id"]]
            try:
                from . import wiki_sync
                wiki_sync.enqueue_chat(state["chat_id"])
            except Exception:
                pass
            if nxt:
                _keep(asyncio.create_task(_run_queued(state["chat_id"], nxt)))
            asyncio.get_running_loop().call_later(KEEP_FINISHED, lambda: _live.pop(state["chat_id"], None) if _live.get(state["chat_id"]) is live else None)

    _keep(asyncio.create_task(drive()))
    return info


def _keep(task: asyncio.Task) -> None:
    _tasks.add(task)
    task.add_done_callback(_tasks.discard)


async def stream_chat(*, chat_id: str | None, agent_id: str | None, text: str, model: str | None,
                      account_id: str | None, skill_id: str | None, effort: str | None = None,
                      file_ids: list[str] | None = None, project_id: str | None = None,
                      permission_mode: str | None = None, shown: str | None = None, extra_meta: dict | None = None,
                      advisor: str | None = None) -> AsyncIterator[dict]:
    """Start + follow: {"chat": …} first, then the answer's events. Leaving early does not stop the answer."""
    info = await start_chat(chat_id=chat_id, agent_id=agent_id, text=text, model=model, account_id=account_id,
                            skill_id=skill_id, effort=effort, file_ids=file_ids, project_id=project_id, permission_mode=permission_mode,
                            shown=shown, extra_meta=extra_meta, advisor=advisor)
    yield {"chat": info}
    async for ev in follow(info["id"]):
        yield ev


async def _prepare(*, chat_id, agent_id, text, model, account_id, skill_id, file_ids, project_id=None, permission_mode=None,
                   shown=None, extra_meta=None):
    s = get_settings()
    text = (text or "").strip()
    if chat_id and _busy(chat_id):
        raise Invalid("Hier läuft noch eine Antwort – warte kurz oder stoppe sie")
    if not text and not skill_id and not file_ids:
        raise Invalid("Nachricht fehlt")
    if permission_mode and permission_mode not in PERMISSION_MODES:
        raise Invalid("Unbekannte Rechte-Stufe")
    async with session_scope() as db:
        project = None
        if chat_id:
            chat = await db.get(Chat, chat_id)
            if not chat:
                raise NotFound("Chat nicht gefunden")
            agent = await db.get(Agent, chat.agent_id)
            if chat.project_id:
                project = await db.get(CodeProject, chat.project_id)
                if not project:
                    raise NotFound("Projekt nicht gefunden")
        elif project_id:  # new thread of a code project: always the main agent (no agent choice in the code area)
            project = await db.get(CodeProject, project_id)
            if not project:
                raise NotFound("Projekt nicht gefunden")
            agent = await runs.main_agent(db)
            chat = Chat(agent_id=agent.id, title=(text or "Neuer Thread")[:60], model=model or agent.model or s.default_model,
                        kind="code", project_id=project.id, permission_mode=permission_mode or "ask")
            db.add(chat)
            await db.flush()
        else:
            agent = await db.get(Agent, agent_id) if agent_id else await runs.main_agent(db)
            if not agent:
                raise NotFound("Agent nicht gefunden")
            chat = Chat(agent_id=agent.id, title=(text or "Neuer Chat")[:60], model=model or agent.model or s.default_model)
            db.add(chat)
            await db.flush()  # the chat needs its id for the files
        code = None
        if project:
            code = await _code_run(db, project, chat, permission_mode, model)
        if model:
            if not autoroute.is_auto(model):
                providers.check_model(model)
            chat.model = model
        history = list((await db.scalars(select(ChatMessage).where(ChatMessage.chat_id == chat.id).order_by(ChatMessage.at))).all()) if chat_id else []
        route = None
        if autoroute.is_auto(chat.model):  # "Auto": pick model + strength for this message
            last = next(((m.meta or {})["route"]["model"] for m in reversed(history) if m.role == "assistant" and (m.meta or {}).get("route")), None)
            # mit shown: nur das bewerten, was im Chat steht (z. B. Stellas Frage) – nicht die Anleitung drumherum
            route = await autoroute.route(db, shown or text, code_thread=bool(code), files=len(file_ids), last_model=last)
            account_id = None  # the account must fit the chosen model, not what the menu showed
        run_model = route["model"] if route else chat.model
        acc = await runs.account_or_first(db, account_id or chat.account_id or agent.account_id, run_model)
        chat.account_id = acc.id
        skill = await db.get(Skill, skill_id) if skill_id else None
        if skill_id and not (skill and skill.enabled):
            raise Invalid(f"Skill /{skill_id} gibt es nicht oder er ist aus")
        fs = await file_svc.take(db, file_ids, chat.id)
        if not code and any(f.kind == "file" for f in fs):
            raise Invalid("Diese Datei kann das Modell hier nicht lesen – beliebige Dateien gehen nur in Code-Threads")
        if fs and not chat_id and not text:
            chat.title = fs[0].name[:60]
        meta = {**({"skill": skill_id} if skill_id else {}), **({"files": [file_svc.info(f) for f in fs]} if fs else {}), **(extra_meta or {})}
        if code:  # Stand des Projekts vor dieser Nachricht: Ziel fürs Zurückspulen
            try:
                meta["cp"] = await git.snapshot(code["path"])
            except Exception:
                log.warning("Checkpoint fehlgeschlagen", exc_info=True)
        db.add(ChatMessage(chat_id=chat.id, role="user", text=shown if shown is not None else text, meta=meta))
        chat.updated_at = utcnow()
        await db.flush()
        info = chat_dict(chat)
        session = chat.session_id if chat.session_account == acc.id else None
        fork = bool(session and session.startswith(FORK))  # branched thread: its first answer forks the original's session
        state = {"chat_id": chat.id, "agent_id": agent.id, "model": run_model, "session": session[len(FORK):] if fork else session, "fork": fork,
                 "history": _transcript(history), "code": code, "route": route, "extra": "" if code else await context_links.chat_extra(chat)}
        order = [acc] + ([a for a in await providers.accounts_for(db, run_model) if a.id != acc.id] if agent.fallback else [])
    # text files go into the message itself; pictures and PDFs go to the model as they are
    prompt = text
    for f in fs:
        if f.kind == "text":
            prompt += f"\n\n<datei name=\"{f.name}\">\n{file_svc.as_text(f)}\n</datei>"
        elif f.kind == "file":  # any other format: it lies in the project, Claude opens it with its tools
            rel = file_svc.place_in_project(f, Path(code["path"]))
            prompt += (f"\n\n<anhang name=\"{f.name}\" pfad=\"{rel}\" bytes=\"{f.size}\">Angehängte Datei im Projektordner "
                       "(nicht im Git) – bei Bedarf mit deinen Werkzeugen öffnen.</anhang>")
    if fs and not text:
        prompt = ("(Siehe Anhang.)" + prompt) if not skill_id else prompt.strip()
    attachments = [{"kind": f.kind, "mime": f.mime, "path": str(file_svc.path(f)), "name": f.name} for f in fs if f.kind in ("image", "pdf")]
    return state, order, prompt.strip(), skill_id, attachments, info


async def _code_run(db, project: CodeProject, chat: Chat, permission_mode: str | None, model: str | None) -> dict:
    """What a code thread's run needs: the project folder, its rights and the GitHub identity for git."""
    from .code import projects
    await code_area.require(db)
    if project.status != "ready":
        raise Invalid("Das Projekt wird noch geklont" if project.status == "cloning" else f"Das Projekt ist nicht bereit: {project.status_text}")
    if permission_mode:
        chat.permission_mode = permission_mode
    if providers.of_model(model or chat.model) not in ("claude", "antigravity"):
        raise Invalid("Im Code-Bereich laufen nur Claude- und Antigravity-Modelle")
    path = projects.path_of(project)
    try:
        branch = (await git.run(path, "rev-parse", "--abbrev-ref", "HEAD")).strip()
    except Invalid:
        branch = project.default_branch
    project.updated_at = utcnow()
    return {"path": path, "mode": chat.permission_mode, "name": project.name, "repo_url": project.repo_url, "branch": branch,
            "server_stacks": projects.stacks_of(project), "devices": list(project.devices or []), "context": project.context or "",
            "env": git.auth_env(await github.account(db))}


async def _answer(state: dict, order: list[Account], text: str, skill_id: str | None, effort: str | None,
                  stopped: asyncio.Event, attachments: list[dict] | None = None, advisor: str | None = None) -> AsyncIterator[dict]:
    prompt_text = text or "(Wende den Skill auf das bisherige Gespräch bzw. deine letzte Antwort an.)"
    if advisor and not stronger(advisor, state["model"]):  # auch bei „Auto“ und Nachrichten aus der Warteschlange
        advisor = None
    t0 = time.monotonic()  # how long the answer took (shown under it)
    parts: list[dict] = []
    tools: dict[str, dict] = {}
    result: dict = {"ok": False, "result": "Keine Antwort"}
    used: Account | None = None
    ctx: dict | None = None  # context fill of the last call: {"used", "window"}
    compacted: list[dict] = []  # Claude summarised its context during this answer
    route = state.get("route")
    if route:  # shown under the answer right away
        yield {"route": route}
    for i, acc in enumerate(order):
        resume = state["session"] if i == 0 else None
        prompt = prompt_text
        if not resume and state["history"]:  # new session (or other account): carry the conversation over
            prompt = f"Bisheriger Gesprächsverlauf (setze das Gespräch nahtlos fort):\n{state['history']}\n\nNeue Nachricht des Nutzers:\n{prompt_text}"
        async with session_scope() as db:
            agent = await db.get(Agent, state["agent_id"])
            skill = await db.get(Skill, skill_id) if skill_id else None
            p = await runs.prepare(db, agent, prompt, model=state["model"], account=acc, interactive=True, forced_skill=skill,
                                   session_id=resume, fork=bool(resume and state.get("fork")), persist=True, effort=effort, code=state.get("code"), chat_id=state["chat_id"],
                                   extra=state.get("extra") or "",
                                   advisor=advisor if getattr(acc, "provider", "claude") == "claude" else None)
        p.spec.attachments = list(attachments or [])
        if state.get("code"):  # tools the user allowed for good in this thread
            p.spec.allow += approvals.always(state["chat_id"])
        used, streamed = acc, False
        try:
            async for ev in _until(runner.stream(p.spec), stopped):
                t = ev["type"]
                if t == "text":
                    streamed = True
                    if parts and parts[-1]["t"] == "text":
                        parts[-1]["text"] += ev["text"]
                    else:
                        parts.append({"t": "text", "text": ev["text"]})
                    yield {"text": ev["text"]}
                elif t == "tool":
                    streamed = True
                    part = {"t": "tool", "id": ev["id"], "server": ev["server"], "name": ev["name"], "input": ev["input"]}
                    tools[ev["id"]] = part
                    parts.append(part)
                    yield {"tool": {k: part[k] for k in ("id", "server", "name", "input")}}
                elif t == "tool_result":
                    if ev["id"] in tools:
                        tools[ev["id"]].update(out=ev["content"][:2000], error=ev["error"])
                    yield {"tool_result": {"id": ev["id"], "error": ev["error"], "content": ev["content"][:2000]}}
                elif t == "context":
                    ctx = {"used": ev["used"], "window": (ctx or {}).get("window") or ev["window"],
                           **({"limit": runner.compact_at()} if state.get("code") and runner.compact_at() and getattr(acc, "provider", "claude") == "claude" else {})}
                    yield {"context": ctx}
                elif t == "compact":
                    compacted.append({"pre_tokens": ev.get("pre_tokens"), "trigger": ev.get("trigger")})
                    yield {"compact": compacted[-1]}
                elif t == "done":
                    result = ev
                    if ctx and ev.get("window"):
                        ctx["window"] = ev["window"]
        finally:
            identity.revoke(p.token)
        if stopped.is_set():
            result = {"ok": False, "result": "Von dir gestoppt", "stopped": True}
            break
        limit = not result["ok"] and bool(runner.LIMIT_RE.search(result["result"]))
        if result["ok"] or streamed or not limit or i == len(order) - 1:
            break
        yield {"sys": f"{acc.name} ist am Limit – weiter mit {order[i + 1].name}"}

    answer = "".join(p["text"] for p in parts if p["t"] == "text").strip()
    ms = int((time.monotonic() - t0) * 1000)
    async with session_scope() as db:
        chat = await db.get(Chat, state["chat_id"])
        meta = {"model": state["model"], "account": used.name if used else None, "ms": ms, **({"route": route} if route else {}),
                **({"advisor": advisor} if advisor else {}), **({"models": result["models"]} if result.get("models") else {}),
                **({"ctx": ctx} if ctx else {}), **({"compacted": compacted} if compacted else {})}
        if result.get("stopped"):
            meta["stopped"] = True
            chat.session_id = None  # the cut-off turn is not in Claude's session – the next message carries the history
        elif not result["ok"]:
            meta["error"] = result["result"][:800]
        msg = ChatMessage(chat_id=chat.id, role="assistant", text=answer or ("" if not result["ok"] else result["result"]), parts=parts, meta=meta)
        db.add(msg)
        if result["ok"] and result.get("session_id") and used:
            chat.session_id, chat.session_account = result["session_id"], used.id
        if used:
            chat.account_id = used.id
        chat.updated_at = utcnow()
        await db.flush()
        mid = msg.id
    yield {"done": {"ok": result["ok"], "message_id": mid, "ms": ms, "model": state["model"], "account": used.name if used else None,
                    **({"models": result["models"]} if result.get("models") else {}), **({"ctx": ctx} if ctx else {}), **({"advisor": advisor} if advisor else {}), **({"stopped": True} if result.get("stopped") else {} if result["ok"] else {"error": result["result"][:800]})}}
