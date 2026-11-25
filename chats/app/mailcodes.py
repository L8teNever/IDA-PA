"""Codes aus Mails (Einstellungen → Bestätigungscodes → „Codes aus Mails“): eingeschaltet fragt der Dienst immer (auch wenn die App zu ist)
alle 15 s den Dienst "mail" (MAIL_URL, intern) nach Posteingangs-Mails der letzten 3 Minuten und sucht darin mit derselben Regel wie
im Chat (smartcopy.CODE_AFTER/CODE_BEFORE) nach einem Bestätigungscode. Erst Betreff + Vorschau; steht dort nur das Stichwort
(„Dein Code“), wird die Mail einmal ganz gelesen. Gefundenes geht als {"type": "mailcode"} an die offenen Fenster und steht auf der
Startseite als Code-Karte. Nichts wird gespeichert, keine KI.

Dasselbe für Beeper-Chats (SMS, WhatsApp, …), immer an: live.check() baut auch bei geschlossener App regelmäßig die Chatliste
und gibt sie an from_chats(); steht in der letzten Nachricht eines Chats ein Code, wird er 3 Minuten gemerkt und als
{"type": "code"} gemeldet. GET /codes liefert beides, damit die Karte beim Öffnen der App sofort da ist."""
import asyncio
import html
import logging
import re
import time
from datetime import datetime

import httpx
from fastapi import APIRouter

from . import bus, push
from .config import get_settings
from .smartcopy import CODE_AFTER, CODE_BEFORE, KEY

log = logging.getLogger("chats.mailcodes")
router = APIRouter(prefix="/api/v1", tags=["mailcodes"])

WINDOW_S = 180    # wie lange ein Code gilt (wie CODE_MS in der Oberfläche)
POLL_S = 15
KEY_RE = re.compile(rf"\b{KEY}\b", re.I)
_codes: dict[str, dict] = {}   # Mail: Thread-ID → {"id", "code", "from", "subject", "at"}; Chat: „chat:ID|Code“ → {"chat", "code", "from", "at"}
_seen: dict[str, None] = {}    # „Thread-ID:Datum“ schon geprüft


def find(text: str) -> str:
    m = CODE_AFTER.search(text) or CODE_BEFORE.search(text)
    return m.group(1).strip() if m else ""


def html_text(h: str) -> str:
    h = re.sub(r"(?is)<(style|script|head)\b.*?</\1>", " ", h)
    h = re.sub(r"(?i)<br\s*/?>|</(p|div|tr|td|h\d|li)>", "\n", h)
    return html.unescape(re.sub(r"<[^>]+>", " ", h))


def on() -> bool:
    return bool(get_settings().mail_url) and push.prefs()["mail_codes"]


def current() -> list[dict]:
    now = time.time() * 1000
    for k in [k for k, x in _codes.items() if now - x["at"] > WINDOW_S * 1000]:
        del _codes[k]
    return sorted(_codes.values(), key=lambda x: x["at"], reverse=True)


def _ms(ts: str) -> float:
    try:
        return datetime.fromisoformat(ts.replace("Z", "+00:00")).timestamp() * 1000
    except (ValueError, AttributeError):
        return 0


def from_chats(items: list[dict]) -> None:
    """Letzte Nachricht jedes Chats (wie in der Liste) nach einem Code durchsuchen – eigene Nachrichten zählen nicht."""
    now = time.time() * 1000
    for c in items:
        last = c.get("last") if isinstance(c.get("last"), dict) else {}
        if not last.get("text") or last.get("mine"):
            continue
        at = _ms(last.get("at") or c.get("at") or "")
        if not at or now - at > WINDOW_S * 1000 or not (code := find(last["text"])):
            continue
        key = f"chat:{c['id']}|{code}"
        if key not in _codes:
            _codes[key] = x = {"chat": c["id"], "code": code, "from": c.get("title", ""), "at": int(at)}
            bus.publish({"type": "code", **x})


async def check(client: httpx.AsyncClient) -> None:
    base = get_settings().mail_url.rstrip("/")
    now = time.time()
    r = await client.get(f"{base}/api/v1/threads", params={"label": "INBOX", "q": f"after:{int(now - WINDOW_S)}"})
    r.raise_for_status()
    for t in r.json().get("items", []):
        at = (t.get("date") or 0) / 1000
        frm = (t.get("from") or [""])[-1]
        key = f"{t.get('id')}:{t.get('date')}"
        if not t.get("id") or now - at > WINDOW_S or frm == "Ich" or key in _seen:
            continue
        _seen[key] = None
        if len(_seen) > 500:
            _seen.pop(next(iter(_seen)))
        head = html.unescape(f"{t.get('subject', '')}\n{t.get('snippet', '')}")
        code = find(head)
        if not code and KEY_RE.search(head):   # Stichwort da, Code steht weiter unten in der Mail
            full = await client.get(f"{base}/api/v1/threads/{t['id']}")
            msgs = (full.json().get("messages") or []) if full.is_success else []
            if msgs:
                m = msgs[-1]
                body = re.sub(r"\s+", " ", m.get("text") or html_text(m.get("html") or ""))   # Mails setzen den Code gern in eine eigene Zeile
                code = find(f"{m.get('subject', '')}\n{body[:6000]}")
        if code:
            x = {"id": t["id"], "code": code, "from": frm, "subject": t.get("subject", ""), "at": int(at * 1000)}
            _codes[t["id"]] = x
            bus.publish({"type": "mailcode", **x})


async def loop() -> None:
    async with httpx.AsyncClient(timeout=20) as client:
        while True:
            wait = POLL_S
            if on():   # immer, auch wenn die App zu ist: beim Öffnen ist der Code dann schon da
                try:
                    await check(client)
                except Exception as e:  # noqa: BLE001 – darf nie sterben (Mail nicht angemeldet, Dienst weg …)
                    log.warning("Codes aus Mails: %s", e)
                    wait = 60
            await asyncio.sleep(wait)


@router.get("/codes")
async def codes():
    """Aktuelle Codes der letzten 3 Minuten: aus Chats immer, aus Mails nur wenn eingeschaltet."""
    mail = on()
    return {"items": [x for x in current() if "chat" in x or mail]}
