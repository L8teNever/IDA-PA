"""Instagram-Storys im Chat (docs/IGSTORIES.md): Für einzelne Instagram-Chats eingeschaltet, erscheint jede neue Story der Person
als Nachricht von ihr im Chat (nur hier in IDA Chats – Beeper und Instagram bleiben unberührt), mit „📖 Story von …“, grün bei
„Enge Freunde“. Wird sie gelöscht oder läuft sie ab, bleibt sie sichtbar und sagt das.

Den Kontakt zu Instagram hält der Dienst „igstories“ (IGSTORIES_URL): er bekommt die Liste der beobachteten Benutzernamen und
liefert neue/geänderte Storys samt Bild/Video. Hier werden sie gesichert (chats.db, Dateien als igstory:<pk>.jpg/.mp4), in den
Verlauf gemischt und – je Person einstellbar – still, als neu (ungelesen) oder neu mit Push gemeldet.

Pro Chat (bei zusammengeführten Chats pro Instagram-Chat darin) gilt ein Modus: off (Standard) | still | neu | push."""
import asyncio
import json
import logging
import time
from datetime import datetime, timezone

import httpx
from fastapi import APIRouter, HTTPException
from pydantic import BaseModel, Field

from . import api, bus, push, store
from .config import get_settings

log = logging.getLogger("ida.chats.igstories")
router = APIRouter(prefix="/api/v1")

MODES = ("off", "still", "neu", "push")
SYNC_S = 60.0   # so oft fragt IDA Chats den Dienst nach Neuem (der Dienst selbst fragt Instagram viel seltener)
PREFIX = "igs:"
_watch_sent: str | None = None


def _db():
    d = store.db()
    d.execute("CREATE TABLE IF NOT EXISTS ig_watch (chat TEXT PRIMARY KEY, username TEXT NOT NULL, mode TEXT NOT NULL, since REAL DEFAULT 0)")
    d.execute("CREATE TABLE IF NOT EXISTS ig_stories (pk TEXT PRIMARY KEY, username TEXT NOT NULL, at TEXT NOT NULL, got REAL NOT NULL,"
              " state TEXT NOT NULL, data TEXT NOT NULL)")
    d.execute("CREATE INDEX IF NOT EXISTS ig_stories_user ON ig_stories (username, at)")
    d.execute("CREATE TABLE IF NOT EXISTS ig_seen (chat TEXT PRIMARY KEY, ts REAL NOT NULL)")
    d.execute("CREATE TABLE IF NOT EXISTS ig_meta (k TEXT PRIMARY KEY, v TEXT)")
    d.execute("CREATE TABLE IF NOT EXISTS ig_likes (pk TEXT PRIMARY KEY, ts REAL NOT NULL)")   # von dir gelikte Storys
    return d


def _iso(ts: float) -> str:
    return datetime.fromtimestamp(ts, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")


def enabled() -> bool:
    return bool(get_settings().igstories_url)


# ---------------- Einstellungen pro Chat ----------------
def watches() -> dict[str, dict]:
    """{chat: {username, mode, since}} – nur eingeschaltete."""
    with store._lock:
        rows = _db().execute("SELECT chat, username, mode, since FROM ig_watch WHERE mode != 'off'").fetchall()
    return {c: {"username": u, "mode": m, "since": float(s or 0)} for c, u, m, s in rows}


def set_watch(chat: str, username: str, mode: str) -> None:
    now = time.time()
    with store._lock:
        d = _db()
        if mode == "off":
            d.execute("DELETE FROM ig_watch WHERE chat=?", (chat,))
        else:
            d.execute("INSERT INTO ig_watch (chat, username, mode, since) VALUES (?,?,?,?) ON CONFLICT (chat) DO UPDATE SET"
                      " username=excluded.username, mode=excluded.mode", (chat, username.lower(), mode, now))
            # Was schon vor dem Einschalten lief, zählt nicht als neu
            d.execute("INSERT OR IGNORE INTO ig_seen (chat, ts) VALUES (?, ?)", (chat, now))
        d.commit()


def _mode_list_id(chat: str) -> str:
    return store.group_of(chat) or chat


# ---------------- Storys im Verlauf ----------------
def _rows(username: str, lo: str = "", hi: str = "") -> list[tuple]:
    q, args = "SELECT pk, at, got, state, data FROM ig_stories WHERE username=?", [username]
    if lo:
        q += " AND at >= ?"
        args.append(lo)
    if hi:
        q += " AND at <= ?"
        args.append(hi)
    with store._lock:
        return _db().execute(q + " ORDER BY at", args).fetchall()


def _liked(pk: str) -> bool:
    with store._lock:
        return bool(_db().execute("SELECT 1 FROM ig_likes WHERE pk=?", (pk,)).fetchone())


def as_message(row: tuple, sender_id: str, seen_ts: float) -> dict:
    pk, at, got, state, raw = row
    s = json.loads(raw)
    img, vid = f"igstory:{pk}.jpg", f"igstory:{pk}.mp4"
    name = s.get("full_name") or s.get("username") or "Instagram"
    w, h = s.get("w") or None, s.get("h") or None
    if s.get("kind") == "video" and s.get("has_vid"):
        files = [{"src": vid, "kind": "video", "mime": "video/mp4", "name": f"story-{pk}.mp4", "size": 0, "duration": s.get("duration") or 0,
                  "w": w, "h": h, "transcript": "", "sticker": False, "gif": False, "poster": img if s.get("has_img") else None}]
    else:
        files = [{"src": img, "kind": "image", "mime": "image/jpeg", "name": f"story-{pk}.jpg", "size": 0, "duration": 0,
                  "w": w, "h": h, "transcript": "", "sticker": False, "gif": False, "poster": None}]
    return {"read_by": [], "sender_id": sender_id, "id": f"{PREFIX}{pk}", "at": at, "mine": False, "unseen": got > seen_ts,
            "sender": name, "type": "VIDEO" if files[0]["kind"] == "video" else "IMAGE", "sys": False, "poll": False, "text": "",
            "deleted": False, "edited": False, "reply_to": None, "reactions": [], "mentions": [], "at_me": False, "files": files, "links": [],
            "story": {"user": s.get("username") or "", "name": name, "pk": pk, "close": bool(s.get("close")), "state": state, "liked": _liked(pk),
                      "caption": (s.get("caption") or "")[:500], "expires": _iso(float(s.get("expires_at") or 0)) if s.get("expires_at") else ""}}


def _seen(chats: list[str]) -> dict[str, float]:
    if not chats:
        return {}
    with store._lock:
        return {c: float(t) for c, t in _db().execute(f"SELECT chat, ts FROM ig_seen WHERE chat IN ({','.join('?' * len(chats))})", chats)}


def inject(chat_id: str, page: dict, first: bool) -> dict:
    """Storys der Person in eine Seite des Verlaufs mischen (Kopie – gemerkte Seiten bleiben unverändert).
    Nur was zeitlich in diese Seite gehört: neueste Seite = ab ihrer ältesten Nachricht, letzte Seite = alles davor auch."""
    w = watches().get(chat_id)
    if not w:
        return page
    items = page.get("items") or []
    ats = [m.get("at") or "" for m in items if m.get("at")]
    lo = "" if not page.get("more") else (min(ats) if ats else "")
    hi = "" if first else (max(ats) if ats else "")
    if page.get("more") and not ats:
        return page
    rows = _rows(w["username"], lo, hi)
    if not rows:
        return page
    sender = next((m.get("sender_id") for m in items if not m.get("mine") and m.get("sender_id")), "")
    seen = _seen([chat_id]).get(chat_id, w["since"])
    have = {m.get("id") for m in items}
    extra = [as_message(r, sender, seen) for r in rows if f"{PREFIX}{r[0]}" not in have]
    if not extra:
        return page
    return {**page, "items": sorted([*items, *extra], key=lambda m: m.get("at") or "")}


# ---------------- Chatliste: neue Storys als ungelesen (Modus neu/push) ----------------
def unread_map() -> dict[str, tuple[int, str]]:
    """{Listen-ID (Gruppe oder Chat): (Anzahl neuer Storys, Zeit der neuesten)} – nur Modus neu/push."""
    ws = {c: w for c, w in watches().items() if w["mode"] in ("neu", "push")}
    if not ws:
        return {}
    seen = _seen(list(ws))
    counts: dict[str, tuple[int, str]] = {}
    with store._lock:   # store._lock ist nicht wiedereintrittsfähig: group_of erst danach
        d = _db()
        for chat, w in ws.items():
            r = d.execute("SELECT COUNT(*), MAX(at) FROM ig_stories WHERE username=? AND got > ?", (w["username"], seen.get(chat, w["since"]))).fetchone()
            if r and r[0]:
                counts[chat] = (int(r[0]), r[1] or "")
    out: dict[str, tuple[int, str]] = {}
    for chat, (n, at) in counts.items():
        lid = _mode_list_id(chat)
        n0, a0 = out.get(lid, (0, ""))
        out[lid] = (n0 + n, max(a0, at))
    return out


def _live(username: str) -> list[tuple]:
    """Laufende Storys einer Person (online und nicht abgelaufen), älteste zuerst."""
    now = time.time()
    with store._lock:
        rows = _db().execute("SELECT pk, at, got, state, data FROM ig_stories WHERE username=? AND state='live' ORDER BY at", (username,)).fetchall()
    return [r for r in rows if float(json.loads(r[4]).get("expires_at") or 0) > now]


def ring_map() -> dict[str, dict]:
    """{Listen-ID: {pks, close}} – wer gerade Storys online hat (jeder Modus außer aus): Ring ums Profilbild in der Chatliste."""
    out: dict[str, dict] = {}
    for chat, w in watches().items():
        rows = _live(w["username"])
        if not rows:
            continue
        r = out.setdefault(_mode_list_id(chat), {"pks": [], "close": False})
        r["pks"] += [x[0] for x in rows]
        r["close"] = r["close"] or any(json.loads(x[4]).get("close") for x in rows)
    return out


def apply_list(items: list[dict]) -> list[dict]:
    try:
        um, rings = unread_map(), ring_map()
    except Exception as e:  # noqa: BLE001 – die Liste darf daran nie scheitern
        log.warning("Story-Zähler: %s", e)
        return items
    if not um and not rings:
        return items
    for c in items:
        ring = rings.get(str(c.get("id") or ""))
        if ring:
            c["ig"] = ring
        hit = um.get(str(c.get("id") or ""))
        if not hit:
            continue
        n, at = hit
        c["unread"] = int(c.get("unread") or 0) + n
        c["stories"] = n
        if at > (c.get("at") or ""):
            c["at"] = at
            c["last"] = {"text": "📖 Story", "mine": False, "sender": "", "at": at, "kind": "Story"}
    return items


def mark_seen(chats: list[str]) -> bool:
    ws = watches()
    ids = [c for c in chats if c in ws]
    if not ids:
        return False
    now = time.time()
    with store._lock:
        d = _db()
        d.executemany("INSERT OR REPLACE INTO ig_seen (chat, ts) VALUES (?, ?)", [(c, now) for c in ids])
        d.commit()
    return True


# ---------------- Abgleich mit dem Dienst igstories ----------------
async def _client() -> httpx.AsyncClient:
    return httpx.AsyncClient(base_url=get_settings().igstories_url.rstrip("/"), timeout=30)


async def push_watch(force: bool = False) -> None:
    global _watch_sent
    users = sorted({w["username"] for w in watches().values()})
    sig = json.dumps(users)
    if sig == _watch_sent and not force:
        return
    async with await _client() as c:
        r = await c.put("/api/v1/watch", json={"users": users})
        r.raise_for_status()
    _watch_sent = sig


def _meta(k: str, default: str = "") -> str:
    with store._lock:
        r = _db().execute("SELECT v FROM ig_meta WHERE k=?", (k,)).fetchone()
    return r[0] if r else default


def _set_meta(k: str, v: str) -> None:
    with store._lock:
        d = _db()
        d.execute("INSERT OR REPLACE INTO ig_meta (k, v) VALUES (?, ?)", (k, v))
        d.commit()


async def sync() -> list[dict]:
    """Neue/geänderte Storys holen, Dateien sichern. Gibt die neu angekommenen zurück."""
    since = int(_meta("seq", "0") or 0)
    fresh: list[dict] = []
    async with await _client() as c:
        r = await c.get("/api/v1/stories", params={"since": since})
        r.raise_for_status()
        d = r.json()
        for s in d.get("items") or []:
            pk = str(s.get("pk") or "")
            if not pk.isdigit():
                continue
            with store._lock:
                old = _db().execute("SELECT state FROM ig_stories WHERE pk=?", (pk,)).fetchone()
            if not old:
                for kind, ext, ct, flag in (("image", "jpg", "image/jpeg", "has_img"), ("video", "mp4", "video/mp4", "has_vid")):
                    src = f"igstory:{pk}.{ext}"
                    if not s.get(flag) or store.has_file(src):
                        continue
                    try:
                        m = await c.get(f"/api/v1/media/{pk}/{kind}", timeout=120)
                        if m.status_code == 200:
                            store.save_file(src, m.content, ct)
                    except httpx.HTTPError as e:
                        log.info("Story-Datei %s: %s", src, e)
            at = _iso(float(s.get("taken_at") or 0))
            with store._lock:
                db = _db()
                if old:
                    db.execute("UPDATE ig_stories SET state=?, data=? WHERE pk=?", (s.get("state") or "live", json.dumps(s, ensure_ascii=False), pk))
                else:
                    db.execute("INSERT INTO ig_stories (pk, username, at, got, state, data) VALUES (?,?,?,?,?,?)",
                               (pk, str(s.get("username") or "").lower(), at, time.time(), s.get("state") or "live", json.dumps(s, ensure_ascii=False)))
                db.commit()
            if not old and (s.get("state") or "live") == "live":
                fresh.append({**s, "at": at})
            elif old and old[0] != s.get("state"):
                fresh.append({**s, "at": at, "_changed": True})
        _set_meta("seq", str(int(d.get("seq") or since)))
    return fresh


async def announce(stories: list[dict]) -> None:
    """Neue Storys melden: je nach Modus still (nur Verlauf neu laden), neu (ungelesen) oder neu mit Push."""
    if not stories:
        return
    ws = watches()
    by_user: dict[str, list[dict]] = {}
    for s in stories:
        by_user.setdefault(str(s.get("username") or "").lower(), []).append(s)
    um = unread_map()
    m = push.mutes()
    api.list_dirty()
    api._pins = api._chats_cache = None
    for chat, w in ws.items():
        got = by_user.get(w["username"])
        if not got:
            continue
        lid = _mode_list_id(chat)
        new = [s for s in got if not s.get("_changed")]
        n, at = um.get(lid, (0, max(s["at"] for s in got)))
        name = got[-1].get("full_name") or w["username"]
        bus.publish({"type": "chat", "id": lid, "title": name, "new": bool(new) and w["mode"] != "still", "unread": n, "at": at, "story": True, "msgs": True})
        if new and w["mode"] == "push" and not push.muted(chat, m):
            close = any(s.get("close") for s in new)
            body = ("💚 Neue Story (Enge Freunde)" if close else "📖 Neue Story") if len(new) == 1 else f"📖 {len(new)} neue Storys"
            push.new_note(lid)
            try:
                await push.send({"chat": lid, "from": chat, "title": name[:80], "body": body, "unread": n or len(new), "at": new[-1]["at"],
                                 "av": (store.metas().get(lid, {}).get("avatar") if lid != chat else "") or chat})
            except Exception as e:  # noqa: BLE001
                log.warning("Push für Story %s: %s", chat, e)


async def loop() -> None:
    while True:
        try:
            if enabled():
                await push_watch()
                if watches():
                    await announce(await sync())
        except asyncio.CancelledError:
            raise
        except Exception as e:  # noqa: BLE001 – der Abgleich darf nie sterben
            log.info("Instagram-Storys: %s", e)
        await asyncio.sleep(SYNC_S)


# ---------------- Auf eine Story antworten ----------------
def is_story_id(mid: str | None) -> bool:
    return bool(mid) and str(mid).startswith(PREFIX)


def _live_story(chat: str, pk: str, why: str) -> dict:
    """Story prüfen: gehört zur Person dieses Chats und ist noch online. Gibt ihre Daten zurück."""
    if not pk.isdigit():
        raise HTTPException(400, "Ungültige Story")
    if not enabled():
        raise HTTPException(409, "Instagram-Storys sind nicht eingerichtet")
    w = watches().get(chat)
    with store._lock:
        row = _db().execute("SELECT username, state, data FROM ig_stories WHERE pk=?", (pk,)).fetchone()
    if not row or not w or row[0] != w["username"]:
        raise HTTPException(404, "Story gehört nicht zu diesem Chat")
    s = json.loads(row[2])
    if row[1] != "live" or float(s.get("expires_at") or 0) <= time.time():
        raise HTTPException(409, f"Die Story ist nicht mehr online – {why}")
    if not str(s.get("user_pk") or "").isdigit():
        raise HTTPException(409, "Zu dieser Story fehlt die Person")
    return s


async def _service_post(path: str, body: dict, what: str) -> dict:
    try:
        async with await _client() as c:
            r = await c.post(path, json=body, timeout=120)
    except httpx.HTTPError as e:
        raise HTTPException(502, f"Instagram-Dienst nicht erreichbar: {e}") from e
    if r.status_code != 200:
        detail = "Ging nicht"
        try:
            detail = r.json().get("detail") or detail
        except ValueError:
            pass
        raise HTTPException(502, f"{what}: {detail}")
    return r.json()


async def like(chat: str, pk: str, on: bool) -> bool:
    """Story liken oder das Like zurücknehmen – kommt bei Instagram als echtes Story-Herz an."""
    s = _live_story(chat, pk, "liken geht nicht mehr")
    await _service_post("/api/v1/like", {"pk": pk, "user_pk": str(s["user_pk"]), "on": on}, "Story-Like")
    with store._lock:
        d = _db()
        if on:
            d.execute("INSERT OR REPLACE INTO ig_likes (pk, ts) VALUES (?, ?)", (pk, time.time()))
        else:
            d.execute("DELETE FROM ig_likes WHERE pk=?", (pk,))
        d.commit()
    return on


async def reply(chat: str, mid: str, text: str) -> None:
    """Antwort auf eine Story im Chat mit der Person: geht über den Dienst als echte Story-Antwort an Instagram
    (dort steht sie mit der Story darüber). Beeper bekommt sie dann wie jede Instagram-Nachricht über die Brücke."""
    pk = mid[len(PREFIX):]
    s = _live_story(chat, pk, "darauf kann man nicht mehr antworten")
    await _service_post("/api/v1/reply", {"pk": pk, "user_pk": str(s["user_pk"]), "text": text[:2000],
                                          "kind": "video" if s.get("kind") == "video" else "image"}, "Story-Antwort")


# ---------------- Schnittstelle für die Chat-Info ----------------
def _ig_user(info: dict) -> str:
    if "instagram" not in (info.get("network") or "").lower() or (info.get("type") or "single") == "group":
        return ""
    return next((p["username"] for p in info.get("people") or [] if not p.get("self") and p.get("username")), "")


async def _status() -> dict:
    if not enabled():
        return {"status": "aus", "error": "IGSTORIES_URL fehlt", "configured": False}
    try:
        async with await _client() as c:
            r = await c.get("/api/v1/status", timeout=5)
            r.raise_for_status()
            return r.json()
    except (httpx.HTTPError, ValueError) as e:
        return {"status": "nicht erreichbar", "error": str(e)[:200], "configured": False}


@router.get("/chats/{chat_id}/igstories/live")
async def live(chat_id: str):
    """Laufende Storys für den Story-Betrachter (Ring in der Chatliste antippen), älteste zuerst."""
    api.check_ids(chat_id)
    ws = watches()
    items = []
    for c in api.group_members(chat_id) or [chat_id]:
        w = ws.get(c)
        if w:
            items += [{**as_message(r, "", 0), "chat": c} for r in _live(w["username"])]
    return {"items": sorted(items, key=lambda m: m["at"])}


class LikeIn(BaseModel):
    chat: str = Field("", max_length=300)   # Unter-Chat bei zusammengeführten Chats
    on: bool = True


@router.post("/chats/{chat_id}/igstories/{pk}/like")
async def put_like(chat_id: str, pk: str, body: LikeIn):
    api.check_ids(chat_id)
    sub = body.chat or chat_id
    if sub != chat_id and sub not in api.group_members(chat_id):
        raise HTTPException(400, "Chat gehört nicht dazu")
    liked = await like(sub, pk, body.on)
    bus.publish({"type": "chat", "id": _mode_list_id(sub), "msgs": True})
    return {"ok": True, "liked": liked}


@router.get("/chats/{chat_id}/igstories")
async def get_chat(chat_id: str):
    """Instagram-Chats hinter diesem Chat (bei Zusammenführungen mehrere) mit ihrem Story-Modus."""
    api.check_ids(chat_id)
    ids = [c for c in (api.group_members(chat_id) or [chat_id]) if c != "ida" and not c.startswith(("untis:", "kept:"))]
    infos = await asyncio.gather(*(api.about_one(c) for c in ids), return_exceptions=True)
    ws = {**watches()}
    items = []
    for c, info in zip(ids, infos):
        if not isinstance(info, dict) or not (user := _ig_user(info)):
            continue
        items.append({"chat": c, "title": info.get("title") or user, "username": user, "mode": (ws.get(c) or {}).get("mode", "off")})
    return {"items": items, "status": await _status() if items else None}


class ModeIn(BaseModel):
    chat: str = Field("", max_length=300)
    mode: str = Field(pattern=r"^(off|still|neu|push)$")


@router.put("/chats/{chat_id}/igstories")
async def put_chat(chat_id: str, body: ModeIn):
    api.check_ids(chat_id)
    sub = body.chat or chat_id
    if sub not in (api.group_members(chat_id) or [chat_id]):
        raise HTTPException(400, "Chat gehört nicht dazu")
    info = await api.about_one(sub)
    user = _ig_user(info)
    if not user:
        raise HTTPException(400, "Kein Instagram-Einzelchat")
    set_watch(sub, user, body.mode)
    if enabled():
        try:
            await push_watch()
        except httpx.HTTPError as e:
            log.info("Beobachtungsliste: %s", e)
    api.list_dirty()
    bus.publish({"type": "chat", "id": _mode_list_id(sub), "msgs": True})
    return {"ok": True, "chat": sub, "username": user, "mode": body.mode}


class CodeIn(BaseModel):
    code: str = Field(min_length=4, max_length=12, pattern=r"^\d+$")


@router.post("/igstories/challenge")
async def challenge(body: CodeIn):
    """Bestätigungscode von Instagram (Mail/SMS) an den Dienst weitergeben."""
    if not enabled():
        raise HTTPException(409, "Instagram-Storys sind nicht eingerichtet")
    async with await _client() as c:
        r = await c.post("/api/v1/challenge", json={"code": body.code})
    if r.status_code != 200:
        raise HTTPException(r.status_code, (r.json() or {}).get("detail", "Ging nicht") if r.headers.get("content-type", "").startswith("application/json") else "Ging nicht")
    return {"ok": True}


@router.get("/igstories/status")
async def status():
    return await _status()


class LoginIn(BaseModel):
    sessionid: str = Field("", max_length=400)
    username: str = Field("", max_length=100)
    password: str = Field("", max_length=200)


class VpnIn(BaseModel):
    conf: str = Field(min_length=20, max_length=20000)


async def _forward(method: str, path: str, body: dict | None = None) -> dict:
    """An den Dienst durchreichen; Fehlertexte (z. B. „Kein Internet über den Tunnel“) kommen 1:1 an. Den Inhalt (Profil mit
    privatem Schlüssel, Sitzungs-Cookie) nie loggen oder speichern – er geht nur an den Dienst."""
    if not enabled():
        raise HTTPException(409, "Instagram-Storys sind nicht eingerichtet")
    try:
        async with await _client() as c:
            r = await c.request(method, path, json=body, timeout=60)
    except httpx.HTTPError as e:
        raise HTTPException(502, f"Instagram-Dienst nicht erreichbar: {e.__class__.__name__}") from None
    try:
        data = r.json()
    except ValueError:
        data = {}
    if r.status_code != 200:
        raise HTTPException(r.status_code if r.status_code in (400, 404, 409) else 502, data.get("detail") or "Ging nicht")
    return data


@router.post("/igstories/login")
async def login(body: LoginIn):
    """Von Hand neu anmelden (Einstellungen → Instagram). Von selbst meldet sich der Dienst nie neu an."""
    return await _forward("POST", "/api/v1/login", {"sessionid": body.sessionid.strip(), "username": body.username.strip(), "password": body.password})


@router.put("/igstories/vpn")
async def put_vpn(body: VpnIn):
    """WireGuard-Profil nach Hause: Instagram sieht dann deine Heim-IP statt der des Servers."""
    return await _forward("PUT", "/api/v1/vpn", {"conf": body.conf})


@router.delete("/igstories/vpn")
async def del_vpn():
    return await _forward("DELETE", "/api/v1/vpn")
