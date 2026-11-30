"""WhatsApp-Communities. Beeper liefert über seine API nur die einzelnen Gruppen einer Community, nicht die Community selbst. In Beeper
Desktops Datenbank steht sie aber als Matrix-Space mit ihren Gruppen (m.space.child) – snapdb.spaces() liest das per BEEPER_SSH.

GET /communities → {"items": [{"id": "comm:…", "title", "chats": [{"id", "title"}], "announce"}]}. Die App fasst damit die Gruppen
einer Community in der Liste zu einer Zeile zusammen; Antippen zeigt die Gruppen, eine Gruppe antippen öffnet sie. „announce“ ist die
Ankündigungsgruppe (heißt wie die Community) und liefert das Bild. Höchstens alle 10 Minuten neu gelesen; der letzte Stand liegt in
kv „communities“, damit die Liste auch ohne Windows-VM (oder nach einem Neustart) gleich da ist.

Nicht dazu gehören die Spaces, die Beeper selbst je Konto anlegt („WhatsApp (+49…)“, alle Chats des Kontos) und „Direct Messages“."""
import asyncio
import hashlib
import json
import logging
import re
import time
from urllib.parse import quote

from fastapi import APIRouter

from . import api, push, snapdb

log = logging.getLogger("chats.communities")
router = APIRouter(prefix="/api/v1")

TTL = 600
MAX_ROOMS = 60   # mehr Gruppen hat eine echte Community kaum – so groß sind nur Beepers Konto-Spaces
ACCOUNT_SPACE = re.compile(r"^.+ \(.+\)$")   # „WhatsApp (+4917…)“, „Instagram (Simon)“
_cache: tuple[float, list[dict]] | None = None
_lock = asyncio.Lock()
_bg: set[asyncio.Task] = set()


def _cid(space: str) -> str:
    return "comm:" + hashlib.sha1(space.encode()).hexdigest()[:12]


def saved() -> list[dict]:
    try:
        v = json.loads(push._kv("communities") or "[]")
        return v if isinstance(v, list) else []
    except ValueError:
        return []


async def _local_ids(rooms: list[str]) -> dict[str, dict]:
    """Matrix-Raum-ID → {"id": lokale Chat-ID, "title"} (erst aus Beepers Chatliste, sonst einzeln nachgefragt)."""
    out: dict[str, dict] = {}
    try:
        for c in await api.rest_chats():
            if c.get("id") in rooms and c.get("localChatID"):
                out[c["id"]] = {"id": str(c["localChatID"]), "title": (c.get("title") or "").strip()}
    except Exception as e:  # noqa: BLE001
        log.info("Chatliste für Communities nicht lesbar: %s", e)
    sem = asyncio.Semaphore(6)

    async def one(room: str):
        async with sem:
            try:
                r = await api.rest_get(f"/v1/chats/{quote(room, safe='')}")
                d = r.json() if r.status_code == 200 else {}
            except Exception:  # noqa: BLE001
                return
            if isinstance(d, dict) and d.get("localChatID"):
                out[room] = {"id": str(d["localChatID"]), "title": (d.get("title") or "").strip()}
    await asyncio.gather(*(one(r) for r in rooms if r not in out))
    return out


async def build() -> list[dict]:
    sp = await snapdb.spaces()
    if not sp:
        return []
    sp = {k: v for k, v in sp.items() if 1 < len(v["rooms"]) <= MAX_ROOMS and not ACCOUNT_SPACE.match(v["title"]) and v["title"] != "Direct Messages"}
    ids = await _local_ids(sorted({r for v in sp.values() for r in v["rooms"]}))
    items = []
    for sid, v in sp.items():
        chats = [ids[r] for r in v["rooms"] if r in ids]
        if len(chats) < 2:
            continue
        title = v["title"] or chats[0]["title"]
        ann = next((c["id"] for c in chats if c["title"] == title), "")
        items.append({"id": _cid(sid), "title": title, "chats": chats, "announce": ann})
    items.sort(key=lambda x: x["title"].lower())
    return items


async def communities(force: bool = False) -> list[dict]:
    global _cache
    if not force and _cache and time.monotonic() - _cache[0] < TTL:
        return _cache[1]
    async with _lock:
        if not force and _cache and time.monotonic() - _cache[0] < TTL:
            return _cache[1]
        try:
            items = await build()
        except Exception as e:  # noqa: BLE001 – lieber der letzte Stand als gar nichts
            log.warning("Communities nicht gebaut: %s", e)
            items = []
        if items:
            push._kv_set("communities", json.dumps(items, ensure_ascii=False))
        else:
            items = saved()   # Windows-VM gerade nicht erreichbar: letzter Stand
        _cache = (time.monotonic(), items)
        return items


@router.get("/communities")
async def list_communities():
    if _cache is None:   # erster Aufruf nach dem Start: sofort den gemerkten Stand, frisch im Hintergrund
        items = saved()
        if items:
            t = asyncio.get_running_loop().create_task(communities())
            _bg.add(t)
            t.add_done_callback(_bg.discard)
            return {"items": items}
    return {"items": await communities()}
