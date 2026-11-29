"""Kontext-Links (/k/<token>) für die Oberfläche: Liste in den Einstellungen, Öffnen von der Seite /k/<token> aus (siehe services/context_links.py)."""
from fastapi import APIRouter
from fastapi.responses import JSONResponse
from pydantic import BaseModel, Field

from ..config import get_settings
from ..services import context_links as svc
from ..services.errors import Invalid
from ..services.runs import main_agent
from .deps import DB

router = APIRouter(prefix="/api/v1/kontext", tags=["kontext"])


class LinkUpdate(BaseModel):
    titel: str | None = Field(None, max_length=120)
    kontext: str | None = Field(None, max_length=svc.MAX_CONTEXT)
    ablauf: str | None = Field(None, max_length=40)   # "" = 30 Tage ab jetzt, „nie“, Tage oder JJJJ-MM-TT


class BoardChat(BaseModel):
    title: str = Field("", max_length=120)


@router.post("/board/{board_id}")
async def board_chat(board_id: str, body: BoardChat, db: DB):
    """Das Wiki holt sich den Chat zu einem Smart Board (anlegen beim ersten Mal): → {chat_id, model}."""
    chat = await svc.board_chat(db, board_id, body.title, await main_agent(db))
    base = get_settings().ida_public_url.rstrip("/")
    return {"chat_id": chat.id, "model": chat.model, "title": chat.title,
            "url": f"{base}/chat/{chat.id}" if base else None, "live_url": f"{base}/live?k={chat.id}" if base else None}


@router.get("")
async def list_links(db: DB):
    return {"links": [svc.info(x) for x in await svc.all_links(db)]}


@router.post("/{token}/open")
async def open_link(token: str, db: DB):
    """Die Seite /k/<token> ruft das einmal auf (kein GET mit Nebenwirkung): → {chat_id}. Abgelaufen: 410 mit dem Chat, falls es einen gibt."""
    try:
        link, chat = await svc.open_link(db, token[:40], await main_agent(db))
    except Invalid as e:
        msg = str(e)
        if msg.startswith("abgelaufen"):
            return JSONResponse({"detail": "Dieser Link ist abgelaufen", "chat_id": msg.split(":", 1)[1] if ":" in msg else None}, status_code=410)
        raise
    return {"chat_id": chat.id, "titel": link.title}


@router.patch("/{link_id}")
async def update_link(link_id: str, body: LinkUpdate, db: DB):
    return svc.info(await svc.update(db, link_id, body.model_dump()))


@router.delete("/{link_id}")
async def delete_link(link_id: str, db: DB):
    await svc.delete(db, link_id)
    return {"ok": True}
