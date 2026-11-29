"""Smart Boards: Thema + Modell eingeben, Ida befüllt das Board, „Neu laden“ aktualisiert es.

Bedienen dürfen die Wiki-Oberfläche und IDA-Agents (board_*-Tools); externe MCP-Clients nicht.
Board-Chat (/boards/<id>/chat): ein dauerhafter Chat mit Ida in IDA, der das Board in seinem aktuellen Stand kennt –
das Wiki reicht nur durch (IDA legt ihn über POST /api/v1/kontext/board/<id> an und holt das Board bei jeder Antwort frisch).
"""
import json
import mimetypes
import re
import shutil
from pathlib import Path
from urllib.parse import quote

import httpx
from fastapi import APIRouter, Depends, File, UploadFile
from fastapi.responses import FileResponse, StreamingResponse
from pydantic import BaseModel, Field
from sqlalchemy import select

from ..auth import Caller, caller
from ..config import get_settings
from ..db import session_scope
from ..errors import Forbidden, Invalid, NotFound
from ..models import Board
from ..services import boards as svc

router = APIRouter(prefix="/api/v1/boards", tags=["boards"])


class BoardIn(BaseModel):
    title: str = Field("", max_length=120)
    prompt: str = Field("", max_length=4000)
    model: str | None = Field(None, max_length=80)


class BoardPatch(BaseModel):
    content: str | None = Field(None, max_length=200_000)   # von Hand geändert (z. B. Aufgabe abgehakt)
    title: str | None = Field(None, max_length=120)
    prompt: str | None = Field(None, max_length=4000)
    model: str | None = Field(None, max_length=80)


class ChatIn(BaseModel):
    text: str = Field(..., min_length=1, max_length=20_000)
    model: str | None = Field(None, max_length=80)


def _user(c: Caller) -> None:
    if c.kind not in ("user", "ida"):
        raise Forbidden("Nur für die Wiki-Oberfläche und Ida verfügbar.")


def _dir(board_id: str) -> Path:
    return get_settings().files_dir / "boards" / board_id


def _files(board_id: str) -> list[dict]:
    d = _dir(board_id)
    if not d.is_dir():
        return []
    out = []
    for f in sorted(d.iterdir(), key=lambda x: x.stat().st_mtime):
        mime = mimetypes.guess_type(f.name)[0] or "application/octet-stream"
        out.append({"name": f.name, "size": f.stat().st_size, "mime": mime, "image": mime.startswith("image/") and mime != "image/svg+xml",
                    "url": f"/api/v1/boards/{board_id}/files/{quote(f.name)}"})
    return out


def _safe_name(name: str, d: Path) -> str:
    base = re.sub(r"[^\w .()+\-]", "_", Path(name or "datei").name).strip(" .") or "datei"
    base = base[:100]
    stem, suf = Path(base).stem, Path(base).suffix
    n, out = 1, base
    while (d / out).exists():
        n += 1
        out = f"{stem} ({n}){suf}"
    return out


def _ser(b: Board, full: bool = True) -> dict:
    d = {"id": b.id, "title": b.title, "prompt": b.prompt, "model": b.model, "status": b.status, "error": b.error,
         "last_run_at": b.last_run_at.isoformat() if b.last_run_at else None, "run_count": b.run_count,
         "created_at": b.created_at.isoformat(), "preview": " ".join(b.content.split())[:140]}
    if full:
        d["content"] = b.content
        d["files"] = _files(b.id)
    return d


@router.get("")
async def list_boards(c: Caller = Depends(caller)):
    _user(c)
    async with session_scope() as db:
        rows = (await db.scalars(select(Board).order_by(Board.created_at.desc()))).all()
    return {"boards": [_ser(b, full=False) for b in rows], "connected": bool(get_settings().ida_chat_url)}


@router.get("/models")
async def models(c: Caller = Depends(caller)):
    _user(c)
    base = get_settings().ida_chat_url.rstrip("/")
    if not base:
        return {"models": [], "model_names": {}, "default_model": None}
    try:
        async with httpx.AsyncClient(base_url=base, timeout=10) as cl:
            r = await cl.get("/api/v1/bootstrap")
        r.raise_for_status()
        d = r.json()
    except (httpx.HTTPError, ValueError) as e:
        raise Invalid("Ida ist gerade nicht erreichbar") from e
    return {k: d.get(k) for k in ("models", "model_names", "default_model")}


@router.post("")
async def create(body: BoardIn, c: Caller = Depends(caller)):
    _user(c)
    prompt = body.prompt.strip()
    if not prompt:
        raise Invalid("Bitte ein Thema oder einen Prompt eingeben.")
    title = body.title.strip() or " ".join(prompt.split())[:60]
    async with session_scope(write=True) as db:
        b = Board(title=title, prompt=prompt, model=(body.model or None))
        db.add(b)
        await db.flush()
        out = _ser(b)
    await svc.start(out["id"])
    out["status"] = "running"
    return out


@router.get("/{board_id}")
async def get_board(board_id: str, c: Caller = Depends(caller)):
    _user(c)
    async with session_scope() as db:
        b = await db.get(Board, board_id)
        if not b:
            raise NotFound("Board nicht gefunden")
        return _ser(b)


@router.patch("/{board_id}")
async def update(board_id: str, body: BoardPatch, c: Caller = Depends(caller)):
    _user(c)
    async with session_scope(write=True) as db:
        b = await db.get(Board, board_id)
        if not b:
            raise NotFound("Board nicht gefunden")
        if body.content is not None:
            b.content = body.content
        if body.title is not None and body.title.strip():
            b.title = body.title.strip()
        if body.prompt is not None:
            if not body.prompt.strip():
                raise Invalid("Der Prompt darf nicht leer sein.")
            b.prompt = body.prompt.strip()
        if "model" in body.model_fields_set:
            b.model = body.model or None
        return _ser(b)


@router.post("/{board_id}/refresh")
async def refresh(board_id: str, c: Caller = Depends(caller)):
    _user(c)
    async with session_scope() as db:
        if not await db.get(Board, board_id):
            raise NotFound("Board nicht gefunden")
    started = await svc.start(board_id)
    return {"ok": True, "started": started}


@router.delete("/{board_id}")
async def delete(board_id: str, c: Caller = Depends(caller)):
    _user(c)
    t = svc._tasks.pop(board_id, None)
    if t:
        t.cancel()
    async with session_scope(write=True) as db:
        b = await db.get(Board, board_id)
        if not b:
            raise NotFound("Board nicht gefunden")
        await db.delete(b)
    shutil.rmtree(_dir(board_id), ignore_errors=True)
    return {"ok": True}


@router.post("/{board_id}/files")
async def upload(board_id: str, file: UploadFile = File(...), c: Caller = Depends(caller)):
    """Bild oder Datei auf das Board legen (für dich; Ida bekommt beim Neu laden die Namen mitgeteilt)."""
    _user(c)
    async with session_scope() as db:
        if not await db.get(Board, board_id):
            raise NotFound("Board nicht gefunden")
    data = await file.read()
    if len(data) > get_settings().wiki_max_file_mb * 1024 * 1024:
        raise Invalid(f"Die Datei ist zu groß (höchstens {get_settings().wiki_max_file_mb} MB)")
    if not data:
        raise Invalid("Die Datei ist leer")
    d = _dir(board_id)
    d.mkdir(parents=True, exist_ok=True)
    (d / _safe_name(file.filename or "datei", d)).write_bytes(data)
    return {"files": _files(board_id)}


def _file(board_id: str, name: str) -> Path:
    f = _dir(board_id) / Path(name).name
    if not f.is_file():
        raise NotFound("Datei nicht gefunden")
    return f


@router.get("/{board_id}/files/{name}")
async def download(board_id: str, name: str, c: Caller = Depends(caller)):
    _user(c)
    f = _file(board_id, name)
    mime = mimetypes.guess_type(f.name)[0] or "application/octet-stream"
    inline = mime.startswith("image/") and mime != "image/svg+xml" or mime == "application/pdf"
    return FileResponse(f, media_type=mime if inline else "application/octet-stream",
                        headers={"Content-Disposition": f"{'inline' if inline else 'attachment'}; filename*=UTF-8''{quote(f.name)}",
                                 "X-Content-Type-Options": "nosniff", "Cache-Control": "private, max-age=3600"})


@router.delete("/{board_id}/files/{name}")
async def remove_file(board_id: str, name: str, c: Caller = Depends(caller)):
    _user(c)
    _file(board_id, name).unlink()
    return {"files": _files(board_id)}


# ---------------- Board-Chat: dauerhafter Chat mit Ida, der das Board kennt (läuft in IDA, das Wiki reicht durch) ----------------

def _ida() -> str:
    base = get_settings().ida_chat_url.rstrip("/")
    if not base:
        raise Invalid("Die Verbindung zu Ida (IDA_CHAT_URL) ist nicht eingerichtet.")
    return base


async def _board_chat(board_id: str) -> dict:
    async with session_scope() as db:
        b = await db.get(Board, board_id)
        if not b:
            raise NotFound("Board nicht gefunden")
        title = b.title
    try:
        async with httpx.AsyncClient(base_url=_ida(), timeout=15) as cl:
            r = await cl.post(f"/api/v1/kontext/board/{board_id}", json={"title": title})
        r.raise_for_status()
        return r.json()
    except (httpx.HTTPError, ValueError) as e:
        raise Invalid("Ida ist gerade nicht erreichbar") from e


def _msg(m: dict) -> dict | None:
    if m.get("role") == "system":
        return {"role": "system", "text": m.get("text") or "", "at": m.get("at")}
    if m.get("role") not in ("user", "assistant"):
        return None
    parts = m.get("parts") or []
    tools = [p.get("name") for p in parts if isinstance(p, dict) and p.get("t") == "tool" and p.get("name")]
    return {"id": m.get("id"), "role": m["role"], "text": m.get("text") or "", "tools": tools[:20], "at": m.get("at"),
            "voice": bool((m.get("meta") or {}).get("voice"))}


@router.get("/{board_id}/chat")
async def chat_get(board_id: str, c: Caller = Depends(caller)):
    """Chat zum Board (beim ersten Mal in IDA angelegt) mit Verlauf, Modell und Links zu IDA (öffnen, live sprechen)."""
    _user(c)
    info = await _board_chat(board_id)
    try:
        async with httpx.AsyncClient(base_url=_ida(), timeout=15) as cl:
            r = await cl.get(f"/api/v1/chats/{info['chat_id']}")
        r.raise_for_status()
        chat = r.json()
    except (httpx.HTTPError, ValueError) as e:
        raise Invalid("Ida ist gerade nicht erreichbar") from e
    msgs = [x for x in (_msg(m) for m in chat.get("messages") or []) if x]
    return {"chat_id": info["chat_id"], "model": chat.get("model") or info.get("model"), "running": bool(chat.get("running")),
            "url": info.get("url"), "live_url": info.get("live_url"), "messages": msgs[-200:]}


def _relay(method: str, path: str, body: dict | None = None) -> StreamingResponse:
    """NDJSON von IDA 1:1 durchreichen (Antwort wird geschrieben, Werkzeuge, fertig)."""
    async def lines():
        try:
            async with httpx.AsyncClient(base_url=_ida(), timeout=httpx.Timeout(connect=10, read=900, write=60, pool=10)) as cl:
                async with cl.stream(method, path, json=body) as r:
                    if r.status_code >= 400:
                        detail = (await r.aread()).decode("utf-8", "replace")
                        try:
                            detail = json.loads(detail).get("detail") or detail
                        except (ValueError, AttributeError):
                            pass
                        yield (json.dumps({"done": {"ok": False, "error": str(detail)[:400]}}, ensure_ascii=False) + "\n").encode()
                        return
                    async for chunk in r.aiter_raw():
                        yield chunk
        except httpx.HTTPError:
            yield b'{"done": {"ok": false, "error": "Ida ist gerade nicht erreichbar"}}\n'

    return StreamingResponse(lines(), media_type="application/x-ndjson", headers={"cache-control": "no-cache", "x-accel-buffering": "no"})


@router.post("/{board_id}/chat")
async def chat_send(board_id: str, body: ChatIn, c: Caller = Depends(caller)):
    """Nachricht an Ida im Board-Chat; die Antwort kommt als NDJSON wie in IDA. model wechselt das Modell des Chats."""
    _user(c)
    info = await _board_chat(board_id)
    return _relay("POST", "/api/v1/chat", {"chat_id": info["chat_id"], "text": body.text.strip(), "model": body.model or None})


@router.get("/{board_id}/chat/live")
async def chat_live(board_id: str, after: int = 0, c: Caller = Depends(caller)):
    """Einer laufenden Antwort wieder folgen (Seite neu geöffnet, Handy war im Standby)."""
    _user(c)
    info = await _board_chat(board_id)
    return _relay("GET", f"/api/v1/chats/{info['chat_id']}/live?after={max(0, after)}")


@router.post("/{board_id}/chat/stop")
async def chat_stop(board_id: str, c: Caller = Depends(caller)):
    _user(c)
    info = await _board_chat(board_id)
    try:
        async with httpx.AsyncClient(base_url=_ida(), timeout=10) as cl:
            r = await cl.post(f"/api/v1/chats/{info['chat_id']}/stop")
        return r.json()
    except (httpx.HTTPError, ValueError) as e:
        raise Invalid("Ida ist gerade nicht erreichbar") from e
