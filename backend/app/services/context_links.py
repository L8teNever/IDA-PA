"""Kontext-Links: Ida legt einen Link /k/<token> an (z. B. für einen Termin), dahinter liegt ein Chat, der alles zum Thema weiß.

- Erstellen (kontext_link_* Tools oder API): Titel, Kontext-Text, optional ein Termin im IDA Kalender, Ablauf (Standard 30 Tage, „nie“ oder ein Datum).
- Öffnen (POST /api/v1/kontext/<token>/open): beim ersten Mal entsteht ein Chat mit Ida, der Text wird auf den Chat kopiert (Chat.context);
  danach führt der Link immer in denselben Chat (ist der gelöscht, entsteht ein neuer). Abgelaufen: der Link öffnet nichts mehr – der Chat
  selbst bleibt samt Kontext nutzbar.
- Jede Antwort im Chat (chat.py → runs.prepare extra) und ein Live-Gespräch daraus (voice_bridge.start, kontext=<Chat-ID>) bekommen
  chat_extra(): den Kontext und – bei einem Termin – dessen aktuellen Stand aus dem Kalender (verschobene Termine stimmen so immer).
Siehe docs/KONTEXT-LINKS.md.
"""
import logging
import re
import secrets
from datetime import date, datetime, time, timedelta, timezone
from zoneinfo import ZoneInfo

from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from ..config import get_settings
from ..db import utcnow
from ..models import Agent, Chat, ChatMessage, ContextLink
from .errors import Invalid, NotFound

log = logging.getLogger(__name__)

DEFAULT_DAYS = 30
MAX_CONTEXT = 8000   # geht in jeden Prompt dieses Chats
MAX_BOARD = 16000    # so viel vom Board geht in jeden Prompt eines Board-Chats
NEVER = ("nie", "never", "niemals", "kein", "keins", "unbegrenzt", "dauerhaft")


def _aware(t: datetime | None) -> datetime | None:
    return t if t is None or t.tzinfo else t.replace(tzinfo=timezone.utc)   # SQLite liefert Zeiten ohne Zone


def expired(link: ContextLink) -> bool:
    exp = _aware(link.expires_at)
    return bool(exp and exp <= utcnow())


def parse_expiry(v, now: datetime | None = None) -> datetime | None:
    """"" / None → 30 Tage ab jetzt, „nie“ → läuft nie ab, „JJJJ-MM-TT“ → am Ende dieses Tages (Simons Zeitzone), „90“/„90 tage“ → in 90 Tagen."""
    now = now or utcnow()
    s = str(v if v is not None else "").strip().lower()
    if not s:
        return now + timedelta(days=DEFAULT_DAYS)
    if s in NEVER:
        return None
    if m := re.fullmatch(r"(\d{1,4})\s*(tage?|d)?", s):
        n = int(m.group(1))
        if not 1 <= n <= 3650:
            raise Invalid("ablauf: 1 bis 3650 Tage")
        return now + timedelta(days=n)
    try:
        d = date.fromisoformat(s[:10])
    except ValueError as e:
        raise Invalid("ablauf: leer (30 Tage), „nie“, Anzahl Tage oder ein Datum JJJJ-MM-TT") from e
    end = datetime.combine(d, time(23, 59), ZoneInfo(get_settings().timezone)).astimezone(timezone.utc)
    if end <= now:
        raise Invalid("ablauf liegt in der Vergangenheit")
    return end


def url_of(link: ContextLink) -> str:
    return f"{get_settings().ida_public_url.rstrip('/')}/k/{link.token}"


def info(link: ContextLink) -> dict:
    exp = _aware(link.expires_at)
    return {"id": link.id, "titel": link.title, "url": url_of(link), "pfad": f"/k/{link.token}", "token": link.token,
            "termin": link.event_id, "chat_id": link.chat_id, "ablauf": exp.isoformat() if exp else None, "abgelaufen": expired(link),
            "geoeffnet": link.uses, "zuletzt": _aware(link.opened_at).isoformat() if link.opened_at else None,
            "erstellt": _aware(link.created_at).isoformat(), "von": link.created_by, "kontext": link.context}


def _clean_context(text: str) -> str:
    text = str(text or "").strip()
    if not text:
        raise Invalid("kontext fehlt: was soll Ida in diesem Chat wissen?")
    return text[:MAX_CONTEXT]


async def create(db: AsyncSession, *, title: str, context: str, event_id: str | None = None, expires=None, by: str = "user") -> ContextLink:
    title = " ".join(str(title or "").split())[:120]
    if not title:
        raise Invalid("titel fehlt")
    link = ContextLink(token=secrets.token_urlsafe(18)[:24], title=title, context=_clean_context(context),
                       event_id=(str(event_id).strip()[:64] or None) if event_id else None, expires_at=parse_expiry(expires), created_by=by[:32])
    db.add(link)
    await db.flush()
    return link


async def get(db: AsyncSession, link_id: str) -> ContextLink:
    link = await db.get(ContextLink, link_id) or await db.scalar(select(ContextLink).where(ContextLink.token == link_id))
    if not link:
        raise NotFound("Kontext-Link nicht gefunden")
    return link


async def all_links(db: AsyncSession) -> list[ContextLink]:
    return list((await db.scalars(select(ContextLink).order_by(ContextLink.created_at.desc()))).all())


async def update(db: AsyncSession, link_id: str, data: dict) -> ContextLink:
    link = await get(db, link_id)
    if data.get("titel") is not None:
        link.title = " ".join(str(data["titel"]).split())[:120] or link.title
    if data.get("kontext") is not None:
        link.context = _clean_context(data["kontext"])
    if "termin" in data and data["termin"] is not None:
        link.event_id = str(data["termin"]).strip()[:64] or None
    if "ablauf" in data and data["ablauf"] is not None:
        link.expires_at = parse_expiry(data["ablauf"])
    if link.chat_id and (chat := await db.get(Chat, link.chat_id)):   # der Chat dahinter weiß das ab der nächsten Antwort
        chat.context, chat.context_event = link.context, link.event_id
    await db.flush()
    return link


async def delete(db: AsyncSession, link_id: str) -> ContextLink:
    link = await get(db, link_id)
    await db.delete(link)   # der Chat bleibt (samt Kontext)
    await db.flush()
    return link


async def open_link(db: AsyncSession, token: str, main_agent: Agent) -> tuple[ContextLink, Chat]:
    """Link geöffnet: der Chat dazu (beim ersten Mal neu angelegt). Zweimal schnell hintereinander = derselbe Chat."""
    link = await db.scalar(select(ContextLink).where(ContextLink.token == token).with_for_update())
    if not link:
        raise NotFound("Diesen Link gibt es nicht (mehr)")
    chat = await db.get(Chat, link.chat_id) if link.chat_id else None
    if expired(link):
        raise Invalid("abgelaufen" + (f":{chat.id}" if chat else ""))
    if not chat:
        chat = Chat(agent_id=main_agent.id, title=link.title[:120], model=main_agent.model or get_settings().default_model,
                    context=link.context, context_event=link.event_id)
        db.add(chat)
        await db.flush()
        db.add(ChatMessage(chat_id=chat.id, role="system", text=f"Kontext: {link.title}", at=utcnow()))
        link.chat_id = chat.id
    link.uses += 1
    link.opened_at = utcnow()
    await db.flush()
    return link, chat


async def board_chat(db: AsyncSession, board_id: str, title: str, main_agent: Agent) -> Chat:
    """Der Chat zu einem Smart Board (Chat-Knopf im Wiki): immer derselbe, ist er gelöscht, entsteht ein neuer."""
    board_id = str(board_id or "").strip()[:32]
    if not re.fullmatch(r"[\w-]{1,32}", board_id):
        raise Invalid("Ungültige Board-ID")
    chat = await db.scalar(select(Chat).where(Chat.context_board == board_id).order_by(Chat.created_at.desc()).limit(1))
    if not chat:
        name = f"Board: {' '.join(str(title or '').split()) or board_id}"[:120]
        chat = Chat(agent_id=main_agent.id, title=name, model=main_agent.model or get_settings().default_model, context_board=board_id)
        db.add(chat)
        await db.flush()
        db.add(ChatMessage(chat_id=chat.id, role="system", text=f"Chat zum Smart Board „{title}“", at=utcnow()))
        await db.flush()
    return chat


def _event_text(ev: dict) -> str:
    keys = (("title", "Titel"), ("start", "Beginn"), ("end", "Ende"), ("all_day", "Ganztägig"), ("location", "Ort"), ("description", "Beschreibung"),
            ("url", "Link"), ("calendar_name", "Kalender"))
    rows = [f"{name}: {ev[k]}" for k, name in keys if ev.get(k) not in (None, "", False)]
    return "\n".join(rows)


async def chat_extra(chat: Chat | None) -> str:
    """Block für den System-Prompt eines Kontext-Chats (leer bei normalen Chats)."""
    if not chat or not (chat.context or chat.context_event or chat.context_board):
        return ""
    if chat.context_board:
        return await _board_extra(chat)
    out = f"--- KONTEXT DIESES CHATS („{chat.title}“) ---\nDieser Chat gehört zu einem Kontext-Link. Beantworte Fragen zuerst mit diesem Wissen; " \
          "fragt Simon nach mehr, suchst du wie sonst auch mit deinen Tools weiter.\n"
    if chat.context_event:
        from . import kalender_client as kc
        try:
            ev = (await kc.request("GET", f"/api/v1/events/{chat.context_event}", by="ida", timeout=6))["event"]
            out += f"\nTermin – aktueller Stand aus dem IDA Kalender (gilt vor dem Text unten):\n{_event_text(ev)}\n"
        except NotFound:
            out += "\nDer zugehörige Termin ist im Kalender nicht mehr zu finden (gelöscht?).\n"
        except Exception as e:  # noqa: BLE001 – ohne Kalender geht es mit dem gespeicherten Text weiter
            log.warning("Kontext-Termin %s nicht lesbar: %s", chat.context_event, e)
    if chat.context:
        out += f"\nInfos (Stand beim Erstellen des Links):\n{chat.context}\n"
    return out + "--- ENDE KONTEXT ---\n"


async def _board_extra(chat: Chat) -> str:
    """Board-Chat (Chat-Knopf auf einem Smart Board im Wiki): das Board in seinem aktuellen Stand, frisch aus dem Wiki."""
    from . import wiki_client as wc
    head = (f"--- KONTEXT DIESES CHATS: SMART BOARD (id {chat.context_board}) ---\nSimon schreibt dir aus seinem Smart Board im Wiki. "
            "Beantworte Fragen zuerst mit dem Board; fragt er nach mehr, suchst du wie sonst mit deinen Tools weiter. Das Board selbst änderst du "
            f"mit board_aendern (id {chat.context_board}, z. B. Abschnitt ergänzen oder Haken setzen) oder lässt es mit board_aktualisieren neu befüllen – "
            "nur wenn Simon das will.\n")
    try:
        b = await wc.request("GET", f"/api/v1/boards/{chat.context_board}", by="user", timeout=8)
    except NotFound:
        return head + "\nDas Board gibt es nicht mehr (gelöscht).\n--- ENDE KONTEXT ---\n"
    except Exception as e:  # noqa: BLE001 – ohne Wiki geht der Chat trotzdem
        log.warning("Board %s nicht lesbar: %s", chat.context_board, e)
        return head + "\nDas Board ist gerade nicht erreichbar (Wiki offline).\n--- ENDE KONTEXT ---\n"
    content = str(b.get("content") or "").strip()
    if len(content) > MAX_BOARD:
        content = content[:MAX_BOARD] + f"\n[… gekürzt, das Board hat {len(b['content'])} Zeichen – den Rest liest du mit board_lesen]"
    files = ", ".join(f.get("name", "") for f in (b.get("files") or [])[:30])
    return (head + f"\nTitel: {b.get('title')}\nAuftrag des Boards: {b.get('prompt')}\nZuletzt aktualisiert: {b.get('last_run_at') or 'noch nie'}\n"
            + (f"Dateien auf dem Board: {files}\n" if files else "")
            + f"\nInhalt:\n{content or '(noch leer)'}\n--- ENDE KONTEXT ---\n")
