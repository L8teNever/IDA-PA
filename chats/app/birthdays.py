"""Geburtstage und besondere Tage aus Google Kontakte (Dienst "google", Tool google_kontakte_besondere_tage).

Zuordnung Kontakt → Chat (nur Einzelchats aus Beeper):
1. Telefonnummer (WhatsApp, SMS, Signal …) – ganze Nummer, sonst die letzten 9 Ziffern, wenn das eindeutig ist
2. E-Mail
3. Name: Chatname oder Name des Gegenübers gleich dem Kontaktnamen bzw. Spitznamen – nur, wenn kein anderer Kontakt so heißt
Zusammengeführte Chats ordnet die Seite selbst zu (ein Treffer in einem Chat der Gruppe gilt für die Gruppe).
Kontakte 6 Stunden gemerkt, die Chatliste 10 Minuten. „Heute“ gilt in Europe/Berlin.
"""
from __future__ import annotations

import asyncio
import datetime as dt
import logging
import re
import time
from zoneinfo import ZoneInfo

import httpx
from fastapi import APIRouter

from . import api
from .config import get_settings

log = logging.getLogger("chats.birthdays")
router = APIRouter(prefix="/api/v1")
TZ = ZoneInfo("Europe/Berlin")
TOOL = "google_kontakte_besondere_tage"
CONTACTS_TTL, RETRY_TTL, CHATS_TTL = 6 * 3600, 600, 600

_contacts: tuple[float, list[dict]] | None = None
_chats: tuple[float, list[dict]] | None = None
_lock = asyncio.Lock()


def enabled() -> bool:
    return bool(get_settings().google_api_url)


def phone_key(p: str) -> str:
    """+49 176 1234567, 0049…, 0176… → 491761234567"""
    d = re.sub(r"\D", "", p or "")
    if (p or "").strip().startswith("+"):
        pass
    elif d.startswith("00"):
        d = d[2:]
    elif d.startswith("0"):
        d = "49" + d[1:]
    return "49" + d[3:] if d.startswith("490") else d   # +49 0157 … (Null nach der Landesvorwahl)


def name_key(n: str) -> str:
    return " ".join(re.sub(r"[^\w]+", " ", (n or "").casefold()).split())


def next_date(month: int, day: int, today: dt.date) -> dt.date:
    """Nächstes Vorkommen ab heute (heute zählt); 29.02. in Jahren ohne Schalttag am 28.02."""
    for y in (today.year, today.year + 1):
        try:
            d = dt.date(y, month, day)
        except ValueError:
            d = dt.date(y, month, 28) if month == 2 and day == 29 else None
        if d and d >= today:
            return d
    raise ValueError("Ungültiges Datum")


def _day(x: dict, art: str, today: dt.date) -> dict | None:
    try:
        nd = next_date(int(x["monat"]), int(x["tag"]), today)
    except (KeyError, TypeError, ValueError):
        return None
    # 1604/1904 = „ohne Jahr“ aus manchen Exporten; ein Jahr der letzten 5 ist meist das Jahr des Eintragens, nicht der Geburt
    year = x.get("jahr") if isinstance(x.get("jahr"), int) and 1910 <= x["jahr"] <= today.year - 5 else None
    return {"art": art, "day": int(x["tag"]), "month": int(x["monat"]), **({"year": year} if year else {}),
            "date": nd.isoformat(), "in_days": (nd - today).days, **({"years": nd.year - year} if year else {})}


def match(contacts: list[dict], chats: list[dict], today: dt.date) -> list[dict]:
    """Kontakte mit Tagen → [{name, chats: [Chat-IDs], days: [{art, day, month, year?, date, in_days, years?}]}] (nur zugeordnete)."""
    by_phone: dict[str, set[int]] = {}
    by_tail: dict[str, set[int]] = {}
    by_mail: dict[str, set[int]] = {}
    by_name: dict[str, set[int]] = {}
    for i, k in enumerate(contacts):
        for p in k.get("telefonnummern") or []:
            if len(pk := phone_key(p)) >= 6:
                by_phone.setdefault(pk, set()).add(i)
                by_tail.setdefault(pk[-9:], set()).add(i)
        for m in k.get("emails") or []:
            if m:
                by_mail.setdefault(m.strip().casefold(), set()).add(i)
        for n in {name_key(k.get("name", "")), *(name_key(s) for s in k.get("spitznamen") or [])}:
            if n:
                by_name.setdefault(n, set()).add(i)
    sig = [(repr(k.get("geburtstag")), repr(k.get("besondere_tage"))) for k in contacts]

    def one(s: set[int] | None) -> int | None:
        """Nur eindeutige Treffer – doppelt angelegte Kontakte mit denselben Tagen zählen als einer."""
        return min(s) if s and len({sig[i] for i in s}) == 1 else None

    hits: dict[int, list[str]] = {}
    for c in chats:
        found = None
        for p in c["people"]:
            pk = phone_key(p.get("phone", ""))
            if len(pk) >= 6:
                found = one(by_phone.get(pk)) if pk in by_phone else one(by_tail.get(pk[-9:]))
            if found is None and p.get("email"):
                found = one(by_mail.get(p["email"].strip().casefold()))
            if found is not None:
                break
        if found is None:
            for n in [c.get("title", ""), *(p.get("name", "") for p in c["people"])]:
                if (nk := name_key(n)) and (found := one(by_name.get(nk))) is not None:
                    break
        if found is not None:
            hits.setdefault(found, []).append(c["id"])
    out = []
    for i, ids in hits.items():
        k = contacts[i]
        days = [d for d in [_day(k["geburtstag"], "Geburtstag", today) if k.get("geburtstag") else None,
                            *(_day(t, t.get("art") or "Besonderer Tag", today) for t in k.get("besondere_tage") or [])] if d]
        if days:
            out.append({"name": k.get("name") or k.get("vorname") or "", "chats": ids, "days": sorted(days, key=lambda d: d["in_days"])})
    return sorted(out, key=lambda x: x["days"][0]["in_days"])


async def load_contacts() -> list[dict]:
    global _contacts
    if _contacts and time.monotonic() < _contacts[0]:
        return _contacts[1]
    s = get_settings()
    try:
        async with httpx.AsyncClient(timeout=60, headers={"authorization": f"Bearer {s.google_api_token}"} if s.google_api_token else {}) as h:
            r = await h.post(f"{s.google_api_url.rstrip('/')}/api/v1/tools/{TOOL}", json={})
            r.raise_for_status()
            got = r.json().get("ergebnis")
        got = [got] if isinstance(got, dict) else got if isinstance(got, list) else []
        _contacts = (time.monotonic() + CONTACTS_TTL, [x for x in got if isinstance(x, dict)])
    except (httpx.HTTPError, ValueError) as e:
        log.info("Google-Kontakte nicht lesbar: %s", e)
        _contacts = (time.monotonic() + RETRY_TTL, _contacts[1] if _contacts else [])
    return _contacts[1]


async def load_chats() -> list[dict]:
    """Alle Einzelchats mit Gegenüber (Name, Nummer, E-Mail) – ein Durchlauf durch Beepers Chatliste."""
    global _chats
    if _chats and time.monotonic() - _chats[0] < CHATS_TTL:
        return _chats[1]
    out, cur = [], None
    for _ in range(25):
        r = await api.rest_get("/v1/chats", limit=200, **({"cursor": cur, "direction": "before"} if cur else {}))
        if r.status_code != 200:
            break
        d = r.json()
        for c in d.get("items") or []:
            if isinstance(c, dict) and c.get("type") == "single":
                ppl = [{"name": (p.get("fullName") or "").strip(), "phone": p.get("phoneNumber") or "", "email": p.get("email") or ""}
                       for p in (c.get("participants") or {}).get("items") or [] if isinstance(p, dict) and not p.get("isSelf")]
                out.append({"id": str(c.get("localChatID") or c.get("id")), "title": (c.get("title") or "").strip(), "people": ppl})
        cur = d.get("oldestCursor")
        if not d.get("hasMore") or not d.get("items") or not cur:
            break
    if out:
        _chats = (time.monotonic(), out)
    return out if out else (_chats[1] if _chats else [])


@router.get("/birthdays")
async def birthdays():
    """Geburtstage und besondere Tage der Kontakte, denen ein Chat zugeordnet ist – das nächste zuerst."""
    today = dt.datetime.now(TZ).date()
    if not enabled():
        return {"on": False, "today": today.isoformat(), "items": []}
    async with _lock:
        contacts = await load_contacts()
        chats = await load_chats() if contacts else []
    return {"on": True, "today": today.isoformat(), "items": match(contacts, chats, today)}
