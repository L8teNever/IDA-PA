"""WhatsApp-Status und Online-Status (docs/WHATSAPP.md): Der Dienst „whatsapp“ (WHATSAPP_URL, Rust) hängt als verknüpftes Gerät an deinem
WhatsApp und liefert die Status deiner Kontakte und wer gerade online ist. Hier wird das den Chats zugeordnet:

- Ring ums Profilbild (Chatliste und Kopf), solange jemand einen Status hat – grün = neu, grau = alles gesehen. Antippen zeigt ihn.
  „Gesehen“ merkt sich nur IDA Chats; WhatsApp und die Person erfahren davon nichts.
- „online“ bzw. „zuletzt online …“ neben dem Namen.
- „schreibt …“ / „nimmt Audio auf …“ in der Chatliste und als Tipp-Blase unten im offenen Chat (nur Einzelchats). Kommt per Long-Poll
  (GET /typing?wait=…) ohne Verzögerung vom Dienst und als Ereignis „typing“ an die offenen Apps.
- Anmeldung per QR-Code in den Einstellungen (Konten & Dienste → WhatsApp).

Zuordnung: Beeper nennt WhatsApp-Kontakte „@whatsapp_lid-<LID>:beeper.local“ (oder „@whatsapp_<Nummer>:…“) und gibt die Telefonnummer mit.
Der Dienst kennt beide Kennungen; gesucht wird über LID und Nummer."""
import asyncio
import logging
import re
import time

from urllib.parse import quote

import httpx
from fastapi import APIRouter, HTTPException, Request
from pydantic import BaseModel, Field

from . import api, bus, store
from .config import get_settings

log = logging.getLogger("ida.chats.whatsapp")
router = APIRouter(prefix="/api/v1")

SYNC_S = 30.0          # so oft holt IDA Chats Status und Online-Status beim Dienst
PRESENCE_S = 3.0       # solange die App offen ist: Online-Status alle paar Sekunden lokal abfragen (~3 ms, kein WhatsApp-Verkehr)
MAP_S = 300.0          # so oft wird die Zuordnung Chat → WhatsApp-Kennung neu gebaut
WA_ID = re.compile(r"^@whatsapp_(lid-)?(\d{5,20}):")
MISS_S = 3600.0        # Status ohne passenden Chat: so lange nicht erneut bei Beeper suchen
FIND_MAX = 5           # höchstens so viele Suchen pro Abgleich
TYPING_ERR_S = 5.0    # Dienst hakt: so lange warten, bevor „schreibt …“ wieder abgefragt wird
TYPING_OLD_S = 300.0  # Dienst kennt /typing noch nicht (altes Image): so lange nicht erneut fragen
_typing: dict = {"seq": None, "items": {}, "ttl": 25, "last": {}}
_state: dict = {"map": {}, "jids": [], "map_at": 0.0, "statuses": [], "presence": {}, "last_pres": None, "watch": "", "info": {}}
# Chats außerhalb der neuesten 200, die erst über einen Status gefunden wurden ({Chat-ID: [Kennungen]}), und erfolglose Suchen
_extra: dict[str, list[str]] = {}
_extra_info: dict[str, dict] = {}   # Name und Netzwerk dieser Chats (für die Liste „Status“, die sie auch zeigt, wenn sie nicht geladen sind)
_miss: dict[str, float] = {}


def enabled() -> bool:
    return bool(get_settings().whatsapp_url)


def _client() -> httpx.AsyncClient:
    s = get_settings()
    h = {"authorization": f"Bearer {s.whatsapp_token}"} if s.whatsapp_token else {}
    return httpx.AsyncClient(base_url=s.whatsapp_url.rstrip("/"), timeout=20, headers=h)


def _db():
    d = store.db()
    d.execute("CREATE TABLE IF NOT EXISTS wa_seen (id TEXT PRIMARY KEY, ts REAL NOT NULL)")
    return d


def _seen_ids() -> set[str]:
    with store._lock:
        return {r[0] for r in _db().execute("SELECT id FROM wa_seen").fetchall()}


# ---------------- Zuordnung Chat → WhatsApp-Kennungen ----------------
def ids_of(chat: dict) -> tuple[list[str], str]:
    """WhatsApp-Kennungen (LID und/oder Nummer, nur Ziffern) des Gegenübers in einem Beeper-Einzelchat und die JID fürs Abo
    des Online-Status (LID, wenn Beeper sie nennt – so meldet WhatsApp heute –, sonst die Nummer)."""
    if chat.get("type") != "single":
        return [], ""
    for p in (chat.get("participants") or {}).get("items") or []:
        if not isinstance(p, dict) or p.get("isSelf"):
            continue
        m = WA_ID.match(str(p.get("id") or ""))
        if not m:
            continue
        ids = [m[2]]
        num = re.sub(r"\D", "", str(p.get("phoneNumber") or ""))
        if num and num not in ids:
            ids.append(num)
        return ids, f"{m[2]}@lid" if m[1] else f"{m[2]}@s.whatsapp.net"
    return [], ""


async def build_map() -> dict[str, list[str]]:
    """{Listen-ID: [Kennungen]} für die neuesten 200 Chats (zusammengeführte Chats auch unter ihrer Gruppen-ID); merkt sich die Abo-JIDs."""
    out: dict[str, list[str]] = {}
    jids: set[str] = set()
    for c in await api.rest_chats_safe():
        ids, jid = ids_of(c)
        if not ids:
            continue
        jids.add(jid)
        _add(out, str(c["id"]), ids)
    _state["jids"] = sorted(jids)
    for cid, ids in _extra.items():
        _add(out, cid, ids)
    return out


def _add(m: dict[str, list[str]], cid: str, ids: list[str]) -> None:
    for key in {cid, store.group_of(cid) or cid}:
        lst = m.setdefault(key, [])
        lst += [i for i in ids if i not in lst]


async def find_chat(num: str) -> tuple[str, list[str]] | None:
    """WhatsApp-Einzelchat zu einer Kennung über Beepers Teilnehmersuche (findet die Nummer); geprüft über die Teilnehmer des Chats."""
    text = await api.call(api.beeper().text, "search_chats", {"query": num, "scope": "participants", "type": "single", "limit": 10})
    items, _ = api.parse_chats(text)
    for c in items:
        if not c["network"].startswith("whatsapp"):
            continue
        r = await api.rest_get(f"/v1/chats/{quote(c['id'], safe='')}")
        if r.status_code != 200:
            continue
        ids, _ = ids_of(r.json())
        if num in ids:
            _extra_info[c["id"]] = {"title": c.get("title") or "", "network": c.get("network") or ""}
            return c["id"], ids
    return None


async def resolve_missing() -> None:
    """Status von Leuten, deren Chat nicht unter den neuesten 200 ist (z. B. lange nicht geschrieben): Chat suchen und merken."""
    known = {i for ids in _state["map"].values() for i in ids}
    now = time.monotonic()
    tries = 0
    for st in _state["statuses"]:
        ids = [str(i) for i in st.get("ids") or []]
        if not ids or known & set(ids):
            continue
        for num in ids:
            if tries >= FIND_MAX:
                return
            if now - _miss.get(num, -MISS_S) < MISS_S:
                continue
            tries += 1
            try:
                hit = await find_chat(num)
            except Exception as e:  # noqa: BLE001 – Beeper hakt: später nochmal
                log.info("WhatsApp-Chat suchen: %s", e)
                hit = None
            if not hit:
                _miss[num] = now
                continue
            cid, found = hit
            _extra[cid] = found
            _add(_state["map"], cid, found)
            known |= set(found)
            break


# ---------------- Abgleich ----------------
def _publish_presence() -> None:
    """Änderungen im Online-Status direkt an alle offenen Apps schicken, ohne Beeper oder die ganze Liste neu zu laden."""
    cur = {cid: (p["online"], p["last_seen"]) for cid, ids in _state["map"].items() if (p := _presence_for(ids))}
    prev = _state.get("last_pres")
    _state["last_pres"] = cur
    if prev is None or not bus.count():
        return
    diff = {cid: {"online": v[0], "last_seen": v[1]} for cid, v in cur.items() if prev.get(cid) != v}
    for cid in prev:
        if cid not in cur:
            diff[cid] = {"online": False, "last_seen": None}
    if diff:
        bus.publish({"type": "presence", "items": diff})


async def sync_presence() -> None:
    """Nur den Online-Status beim lokalen Dienst holen (~3 ms) und Änderungen sofort an die App melden."""
    if not _state["map"]:
        return
    async with _client() as c:
        r = await c.get("/presence")
        r.raise_for_status()
        _state["presence"] = r.json().get("items") or {}
    _publish_presence()


async def sync() -> None:
    now = time.monotonic()
    if now - _state["map_at"] > MAP_S or not _state["map"]:
        _state["map"] = await build_map()
        _state["map_at"] = now
    async with _client() as c:
        jids = _state["jids"]
        sig = ",".join(jids)
        if sig != _state["watch"]:
            (await c.put("/watch", json={"jids": jids})).raise_for_status()
            _state["watch"] = sig
        r = await c.get("/statuses")
        r.raise_for_status()
        _state["statuses"] = r.json().get("items") or []
        await resolve_missing()
        r = await c.get("/presence")
        r.raise_for_status()
        _state["presence"] = r.json().get("items") or {}
    _publish_presence()


async def loop() -> None:
    last_full = 0.0
    while True:
        try:
            if enabled():
                now = time.monotonic()
                if now - last_full >= SYNC_S or not _state["map"]:
                    await sync()
                    last_full = time.monotonic()
                elif bus.count():
                    await sync_presence()
        except asyncio.CancelledError:
            raise
        except Exception as e:  # noqa: BLE001 – der Abgleich darf nie sterben
            log.info("WhatsApp: %s", e)
        open_before = bool(bus.count())
        end = time.monotonic() + (PRESENCE_S if open_before else SYNC_S)
        while time.monotonic() < end and bool(bus.count()) == open_before:
            await asyncio.sleep(min(1.5, max(0.05, end - time.monotonic())))


def _statuses_for(ids: list[str]) -> list[dict]:
    want = set(ids)
    cut = time.time() - 24 * 3600
    return sorted((s for s in _state["statuses"] if want & set(s.get("ids") or []) and float(s.get("at") or 0) > cut),
                  key=lambda s: s.get("at") or 0)


def _presence_for(ids: list[str]) -> dict | None:
    best = None
    for i in ids:
        p = _state["presence"].get(i)
        if p and (best is None or (p.get("at") or 0) > (best.get("at") or 0)):
            best = p
    if not best:
        return None
    return {"online": bool(best.get("online")), "last_seen": best.get("last_seen")}


def _typing_for(ids: list[str]) -> dict | None:
    """Neueste Meldung „schreibt“/„nimmt auf“ zu den Kennungen einer Person, solange sie nicht verfallen ist."""
    cut = time.time() - float(_typing.get("ttl") or 25)
    best = None
    for i in ids:
        t = _typing["items"].get(i)
        if t and float(t.get("at") or 0) >= cut and (best is None or t["at"] > best["at"]):
            best = t
    return {"state": best["state"], "at": best["at"]} if best else None


def _publish_typing() -> None:
    """Wer gerade schreibt, als Ereignis „typing“ an die offenen Apps: {Chat-ID: {state, at} oder None (aufgehört)}."""
    cur = {cid: t for cid, ids in _state["map"].items() if (t := _typing_for(ids))}
    prev = _typing["last"]
    _typing["last"] = cur
    diff: dict = {cid: t for cid, t in cur.items() if prev.get(cid) != t}
    diff.update({cid: None for cid in prev if cid not in cur})
    if diff and bus.count():
        bus.publish({"type": "typing", "ttl": _typing["ttl"], "items": diff})


async def sync_typing(wait: bool = True) -> None:
    """Einmal beim Dienst nachfragen; mit wait wartet der Dienst, bis sich etwas ändert (höchstens ~25 s)."""
    seq = _typing["seq"]
    q = f"?wait={seq}" if wait and seq is not None else ""
    async with _client() as c:
        r = await c.get(f"/typing{q}", timeout=40)
        r.raise_for_status()
        d = r.json()
    _typing.update(seq=d.get("seq"), items=d.get("items") or {}, ttl=d.get("ttl") or 25)
    _publish_typing()


async def typing_loop() -> None:
    """Nur solange eine App offen ist: „schreibt …“ live mitlesen (Long-Poll, kein WhatsApp-Verkehr)."""
    while True:
        pause = 1.0
        try:
            if enabled() and bus.count() and _state["map"]:
                await sync_typing()
                pause = 0.0
            elif _typing["last"]:   # alle Apps zu: vergessen, damit beim Öffnen nichts Altes stehen bleibt
                _typing.update(seq=None, items={}, last={})
        except asyncio.CancelledError:
            raise
        except httpx.HTTPStatusError as e:
            pause = TYPING_OLD_S if e.response.status_code == 404 else TYPING_ERR_S
        except Exception as e:  # noqa: BLE001 – darf nie sterben
            log.info("WhatsApp „schreibt“: %s", e)
            pause = TYPING_ERR_S
        if pause:
            await asyncio.sleep(pause)


def apply_list(items: list[dict]) -> list[dict]:
    """Ring („wa“: Anzahl, alles gesehen?) und Online-Status („online“/„last_seen“) an die Chats der Liste hängen."""
    if not enabled() or not _state["map"]:
        return items
    try:
        seen = _seen_ids() if _state["statuses"] else set()
        for c in items:
            ids = _state["map"].get(str(c.get("id") or ""))
            if not ids:
                continue
            st = _statuses_for(ids)
            pr = _presence_for(ids)
            if st or pr:
                c["wa"] = {"n": len(st), "seen": all(s["id"] in seen for s in st), **(pr or {})}
            else:
                c.pop("wa", None)
    except Exception as e:  # noqa: BLE001 – die Liste darf daran nie scheitern
        log.warning("WhatsApp-Liste: %s", e)
    return items


# ---------------- API für die Oberfläche ----------------
def _media_url(name: str) -> str:
    return f"/api/v1/whatsapp/media/{name}"


@router.get("/chats/{chat_id}/whatsapp")
async def chat_info(chat_id: str):
    """Status (zum Ansehen) und Online-Status eines Chats; frisch beim Dienst nachgefragt."""
    if not enabled():
        return {"items": [], "presence": None}
    ids = _state["map"].get(chat_id)
    if not ids:
        _state["map"] = await build_map()
        _state["map_at"] = time.monotonic()
        ids = _state["map"].get(chat_id) or []
    if not ids and chat_id.isdigit():   # älterer Einzelchat außerhalb der neuesten 200: Kennungen direkt aus seinen Teilnehmern
        try:
            r = await api.rest_get(f"/v1/chats/{quote(chat_id, safe='')}")
            ids = ids_of(r.json())[0] if r.status_code == 200 else []
            if ids:
                _extra_info[chat_id] = {"title": str(r.json().get("title") or ""), "network": "whatsapp"}
        except HTTPException:
            ids = []
        if ids:
            _extra[chat_id] = ids
            _add(_state["map"], chat_id, ids)
    if not ids:
        return {"items": [], "presence": None, "typing": None}
    try:
        async with _client() as c:
            r = await c.get("/presence")
            if r.status_code == 200:
                _state["presence"] = r.json().get("items") or {}
                _publish_presence()
    except httpx.HTTPError:
        pass
    seen = _seen_ids()
    items = [{"id": s["id"], "at": s["at"], "kind": s["kind"], "text": s.get("text") or "", "name": s.get("name") or "",
              "url": _media_url(s["file"]) if s.get("file") else "", "seen": s["id"] in seen} for s in _statuses_for(ids)]
    return {"items": items, "presence": _presence_for(ids), "typing": _typing_for(ids)}


@router.get("/whatsapp/chats")
async def status_chats():
    """Liste „Status“: alle Chats, deren Person gerade einen WhatsApp-Status hat (auch ältere außerhalb der neuesten 200),
    mit Anzahl, „alles gesehen?“ und Zeit des neuesten Status. Läuft der Status ab, fällt der Chat von selbst raus."""
    if not enabled() or not _state["map"] or not _state["statuses"]:
        return {"items": []}
    seen = _seen_ids()
    out = []
    for cid, ids in _state["map"].items():
        st = _statuses_for(ids)
        if not st:
            continue
        out.append({"id": cid, "n": len(st), "seen": all(s["id"] in seen for s in st), "at": max(float(s.get("at") or 0) for s in st),
                    **_extra_info.get(cid, {})})
    out.sort(key=lambda x: (x["seen"], -x["at"]))
    return {"items": out}


class SeenIn(BaseModel):
    ids: list[str] = Field(default_factory=list, max_length=200)


@router.post("/whatsapp/seen")
async def mark_seen(body: SeenIn):
    now = time.time()
    with store._lock:
        d = _db()
        d.executemany("INSERT OR IGNORE INTO wa_seen (id, ts) VALUES (?, ?)", [(i[:120], now) for i in body.ids if i])
        d.execute("DELETE FROM wa_seen WHERE ts < ?", (now - 3 * 86400,))
        d.commit()
    return {"ok": True}


MEDIA_NAME = re.compile(r"^[A-Za-z0-9]{1,64}\.(jpg|mp4)$")


@router.get("/whatsapp/media/{name}")
async def media(request: Request, name: str):
    if not enabled() or not MEDIA_NAME.match(name):
        raise HTTPException(404, "Nicht gefunden")
    async with _client() as c:
        r = await c.get(f"/media/{name}")
    if r.status_code != 200:
        raise HTTPException(404, "Status nicht mehr da")
    return api.bytes_response(request, r.content, "video/mp4" if name.endswith(".mp4") else "image/jpeg")


@router.get("/whatsapp/status")
async def status():
    """Anmeldestand für die Einstellungen: state (start | qr | verbinde | verbunden | getrennt | abgemeldet | qr_abgelaufen), me, qr (da?)."""
    if not enabled():
        return {"configured": False, "state": "aus"}
    try:
        async with _client() as c:
            r = await c.get("/status")
        if r.status_code == 401:
            return {"configured": True, "state": "fehler", "error": "WHATSAPP_TOKEN passt nicht"}
        d = r.json()
    except (httpx.HTTPError, ValueError):
        return {"configured": True, "state": "fehler", "error": "Dienst whatsapp nicht erreichbar"}
    return {"configured": True, "state": d.get("state"), "me": d.get("me") or "", "error": d.get("error") or "",
            "qr": bool(d.get("qr")), "qr_expires": d.get("qr_expires"), "statuses": d.get("statuses"), "watching": d.get("watching")}


@router.get("/whatsapp/qr.svg")
async def qr():
    if not enabled():
        raise HTTPException(404, "aus")
    async with _client() as c:
        r = await c.get("/qr.svg")
    if r.status_code != 200:
        raise HTTPException(404, "Gerade kein QR-Code")
    from fastapi.responses import Response
    return Response(r.content, media_type="image/svg+xml", headers={"cache-control": "no-store", "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'"})


@router.post("/whatsapp/login")
async def login():
    if not enabled():
        raise HTTPException(400, "WHATSAPP_URL fehlt")
    async with _client() as c:
        r = await c.post("/login")
    if r.status_code == 409:
        raise HTTPException(409, "Schon angemeldet")
    r.raise_for_status()
    return {"ok": True}


@router.post("/whatsapp/logout")
async def logout():
    if not enabled():
        raise HTTPException(400, "WHATSAPP_URL fehlt")
    async with _client() as c:
        (await c.post("/logout")).raise_for_status()
    _state.update(statuses=[], presence={})
    _publish_presence()
    _state["last_pres"] = None
    return {"ok": True}
