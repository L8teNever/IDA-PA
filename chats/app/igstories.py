"""Instagram-Storys (docs/IGSTORIES.md): die Instagram-Liste in IDA Chats – wie der Status bei WhatsApp. Wer gerade eine Story hat,
steht dort (und hat einen Ring ums Profilbild), die Storys landen aber NICHT im Chat. Im Betrachter: liken, antworten (echte
Story-Antwort) und Speichern – das legt die Story in den Chat mit der Person, nur hier in IDA Chats (ig_saved).

Den Kontakt zu Instagram hält der Dienst „igstories“ (IGSTORIES_URL): er merkt sich die Story-Leiste, holt die Storys einer Person
beim Antippen und liefert sie samt Bild/Video. Hier werden sie gesichert (chats.db, Dateien als igstory:<pk>.jpg/.mp4).
Früher gab es einen Story-Modus pro Chat (ig_watch) – den gibt es nicht mehr, die Tabelle bleibt nur liegen."""
import asyncio
import json
import logging
import time
from datetime import datetime, timezone

import httpx
from fastapi import APIRouter, HTTPException
from pydantic import BaseModel, Field

from . import api, bus, store
from .config import get_settings

log = logging.getLogger("ida.chats.igstories")
router = APIRouter(prefix="/api/v1")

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
    d.execute("CREATE TABLE IF NOT EXISTS ig_viewed (pk TEXT PRIMARY KEY, ts REAL NOT NULL)")   # hier angesehene Storys, gilt auf allen Geräten
    # gespeicherte Storys (Knopf im Story-Betrachter): erscheinen im Chat mit der Person, nur hier in IDA Chats
    d.execute("CREATE TABLE IF NOT EXISTS ig_saved (pk TEXT PRIMARY KEY, chat TEXT NOT NULL, ts REAL NOT NULL)")
    return d


def _iso(ts: float) -> str:
    return datetime.fromtimestamp(ts, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")


def enabled() -> bool:
    return bool(get_settings().igstories_url)


def _list_id(chat: str) -> str:
    return store.group_of(chat) or chat


# ---------------- Gespeicherte Storys im Verlauf ----------------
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
                      "caption": (s.get("caption") or "")[:500], "tags": s.get("tags"), "expires": _iso(float(s.get("expires_at") or 0)) if s.get("expires_at") else ""}}


def _mark_saved(m: dict, sv: dict[str, str]) -> dict:
    if m["story"]["pk"] in sv:
        m["story"]["saved"] = True
    return m


def _saved_rows(chat: str, lo: str = "", hi: str = "") -> list[tuple]:
    q = "SELECT s.pk, s.at, s.got, s.state, s.data FROM ig_saved v JOIN ig_stories s ON s.pk = v.pk WHERE v.chat=?"
    args = [chat]
    if lo:
        q += " AND s.at >= ?"
        args.append(lo)
    if hi:
        q += " AND s.at <= ?"
        args.append(hi)
    with store._lock:
        return _db().execute(q + " ORDER BY s.at", args).fetchall()


def saved_pks(pks: list[str]) -> dict[str, str]:
    if not pks:
        return {}
    with store._lock:
        return dict(_db().execute(f"SELECT pk, chat FROM ig_saved WHERE pk IN ({','.join('?' * len(pks))})", pks).fetchall())


def inject(chat_id: str, page: dict, first: bool) -> dict:
    """Gespeicherte Storys (Instagram-Liste → Speichern) in eine Seite des Verlaufs mischen (Kopie – gemerkte Seiten bleiben
    unverändert). Nur was zeitlich in diese Seite gehört: neueste Seite = ab ihrer ältesten Nachricht, letzte Seite = alles davor auch."""
    try:
        if not _saved_rows(chat_id):
            return page
    except Exception:  # noqa: BLE001 – der Verlauf darf daran nie scheitern
        return page
    items = page.get("items") or []
    ats = [m.get("at") or "" for m in items if m.get("at")]
    lo = "" if not page.get("more") else (min(ats) if ats else "")
    hi = "" if first else (max(ats) if ats else "")
    if page.get("more") and not ats:
        return page
    rows = _saved_rows(chat_id, lo, hi)
    if not rows:
        return page
    sender = next((m.get("sender_id") for m in items if not m.get("mine") and m.get("sender_id")), "")
    have = {m.get("id") for m in items}
    extra = [as_message(r, sender, 1e18) for r in rows if f"{PREFIX}{r[0]}" not in have]
    for m in extra:
        m["story"]["saved"] = True
    if not extra:
        return page
    return {**page, "items": sorted([*items, *extra], key=lambda m: m.get("at") or "")}


def viewed_pks() -> set[str]:
    with store._lock:
        return {r[0] for r in _db().execute("SELECT pk FROM ig_viewed").fetchall()}


def _live(username: str) -> list[tuple]:
    """Laufende Storys einer Person (online und nicht abgelaufen), älteste zuerst."""
    now = time.time()
    with store._lock:
        rows = _db().execute("SELECT pk, at, got, state, data FROM ig_stories WHERE username=? AND state='live' ORDER BY at", (username,)).fetchall()
    return [r for r in rows if float(json.loads(r[4]).get("expires_at") or 0) > now]



# ---------------- Abgleich mit dem Dienst igstories ----------------
async def _client() -> httpx.AsyncClient:
    return httpx.AsyncClient(base_url=get_settings().igstories_url.rstrip("/"), timeout=30)


async def push_watch(force: bool = False) -> None:
    """Dem Dienst sagen: Story-Leiste merken, niemanden einzeln beobachten (Storys holt er erst beim Antippen)."""
    global _watch_sent
    if _watch_sent == "tray" and not force:
        return
    async with await _client() as c:
        r = await c.put("/api/v1/watch", json={"users": [], "tray": True})
        r.raise_for_status()
    _watch_sent = "tray"


def _meta(k: str, default: str = "") -> str:
    with store._lock:
        r = _db().execute("SELECT v FROM ig_meta WHERE k=?", (k,)).fetchone()
    return r[0] if r else default


def _set_meta(k: str, v: str) -> None:
    with store._lock:
        d = _db()
        d.execute("INSERT OR REPLACE INTO ig_meta (k, v) VALUES (?, ?)", (k, v))
        d.commit()


_sync_lock: asyncio.Lock | None = None


async def sync() -> list[dict]:
    """Neue/geänderte Storys holen, Dateien sichern. Gibt die neu angekommenen zurück. Nie zweimal gleichzeitig
    (Abgleich alle 60 s und Antippen in der Instagram-Liste)."""
    global _sync_lock
    if _sync_lock is None:
        _sync_lock = asyncio.Lock()
    async with _sync_lock:
        return await _sync()


async def _sync() -> list[dict]:
    since = int(_meta("seq", "0") or 0)
    fresh: list[dict] = []
    async with await _client() as c:
        r = await c.get("/api/v1/stories", params={"since": since})
        r.raise_for_status()
        d = r.json()
        top = int(d.get("seq") or since)
        for s in d.get("items") or []:
            pk = str(s.get("pk") or "")
            if not pk.isdigit():
                continue
            missing = False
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
                        elif m.status_code >= 500:
                            missing = True
                    except httpx.HTTPError as e:
                        log.info("Story-Datei %s: %s", src, e)
                        missing = True
            if missing:   # nicht ohne Bild/Video merken: beim nächsten Abgleich nochmal ab hier
                top = min(top, int(s.get("seq") or top) - 1)
                continue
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
        _set_meta("seq", str(max(since, top)))
    return fresh


async def announce(stories: list[dict]) -> None:
    """Neue/geänderte Storys: Instagram-Liste neu laden; gespeicherte, deren Zustand sich ändert (gelöscht/abgelaufen), im Chat nachziehen.
    Keine Benachrichtigung und nichts ungelesen – Storys landen nicht von selbst im Chat."""
    if not stories:
        return
    bus.publish({"type": "igtray"})
    changed = [str(s.get("pk")) for s in stories if s.get("_changed")]
    for chat in sorted(set(saved_pks(changed).values())):
        bus.publish({"type": "chat", "id": _list_id(chat), "msgs": True})


async def loop() -> None:
    while True:
        try:
            if enabled():
                await push_watch()
                await announce(await sync())
        except asyncio.CancelledError:
            raise
        except Exception as e:  # noqa: BLE001 – der Abgleich darf nie sterben
            log.info("Instagram-Storys: %s", e)
        await asyncio.sleep(SYNC_S)


# ---------------- Auf eine Story antworten ----------------
def is_story_id(mid: str | None) -> bool:
    return bool(mid) and str(mid).startswith(PREFIX)


def _live_story(chat: str | None, pk: str, why: str) -> dict:
    """Story prüfen: gehört zur Person dieses Chats (chat=None: aus der Instagram-Liste, ohne Chat) und ist noch online."""
    if not pk.isdigit():
        raise HTTPException(400, "Ungültige Story")
    if not enabled():
        raise HTTPException(409, "Instagram-Storys sind nicht eingerichtet")
    with store._lock:
        row = _db().execute("SELECT username, state, data FROM ig_stories WHERE pk=?", (pk,)).fetchone()
    if not row:
        raise HTTPException(404, "Story unbekannt")
    if chat is not None and saved_pks([pk]).get(pk) != chat:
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


async def like(chat: str | None, pk: str, on: bool) -> bool:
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


async def reply(chat: str | None, mid: str, text: str) -> None:
    """Antwort auf eine Story im Chat mit der Person: geht über den Dienst als echte Story-Antwort an Instagram
    (dort steht sie mit der Story darüber). Beeper bekommt sie dann wie jede Instagram-Nachricht über die Brücke."""
    pk = mid[len(PREFIX):]
    s = _live_story(chat, pk, "darauf kann man nicht mehr antworten")
    await _service_post("/api/v1/reply", {"pk": pk, "user_pk": str(s["user_pk"]), "text": text[:2000],
                                          "kind": "video" if s.get("kind") == "video" else "image"}, "Story-Antwort")


# ---------------- Schnittstelle (gespeicherte Storys im Chat, Einstellungen → Instagram) ----------------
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


class LikeIn(BaseModel):
    chat: str = Field("", max_length=300)   # Unter-Chat bei zusammengeführten Chats
    on: bool = True


@router.post("/chats/{chat_id}/igstories/{pk}/like")
async def put_like(chat_id: str, pk: str, body: LikeIn):
    """Gespeicherte Story im Chat liken (solange sie online ist)."""
    api.check_ids(chat_id)
    sub = body.chat or chat_id
    if sub != chat_id and sub not in api.group_members(chat_id):
        raise HTTPException(400, "Chat gehört nicht dazu")
    liked = await like(sub, pk, body.on)
    bus.publish({"type": "chat", "id": _list_id(sub), "msgs": True})
    return {"ok": True, "liked": liked}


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


# ---------------- Instagram-Liste: alle, die gerade Storys haben (wie der Status-Bereich bei WhatsApp) ----------------
# Die Storys landen dabei NICHT im Chat. Ganz vorne stehen die Personen mit Modus „Neu mit Push“. Speichern legt eine Story in den
# Chat mit der Person (nur hier in IDA Chats, ig_saved).
USER_RE = r"^[a-z0-9._]{1,40}$"
_ig_index: tuple[float, dict[str, str]] | None = None


async def chat_index(fresh: bool = False) -> dict[str, str]:
    """Instagram-Benutzername → Einzelchat in Beeper (aus der ganzen Chatliste, 5 Minuten gemerkt)."""
    global _ig_index
    if _ig_index and time.monotonic() - _ig_index[0] < (30 if fresh else 300):
        return _ig_index[1]
    idx: dict[str, str] = {}
    cur = None
    for _ in range(25):
        r = await api.rest_get("/v1/chats", limit=200, **({"cursor": cur, "direction": "before"} if cur else {}))
        if r.status_code != 200:
            break
        d = r.json()
        for c in d.get("items") or []:
            if not isinstance(c, dict) or c.get("type") != "single" or "instagram" not in str(c.get("accountID") or c.get("network") or "").lower():
                continue
            for p in (c.get("participants") or {}).get("items") or []:
                if isinstance(p, dict) and not p.get("isSelf") and p.get("username"):
                    idx.setdefault(str(p["username"]).lower().lstrip("@"), str(c.get("localChatID") or c.get("id")))
        cur = d.get("oldestCursor")
        if not d.get("hasMore") or not d.get("items") or not cur:
            break
    _ig_index = (time.monotonic(), idx)
    return idx


async def _chat_for(username: str) -> str:
    try:
        return (await chat_index()).get(username, "")
    except Exception as e:  # noqa: BLE001
        log.info("Instagram-Chats: %s", e)
        return ""


async def _svc_get(path: str) -> dict:
    async with await _client() as c:
        r = await c.get(path, timeout=10)
        r.raise_for_status()
        return r.json()


@router.get("/igstories/tray")
async def tray():
    """Wer gerade Storys hat (die Story-Leiste wie in der Instagram-App, vom Dienst gemerkt): neue (noch nicht angesehen) zuerst,
    dann die neuesten. pks = schon geholte, laufende Storys der Person, viewed = davon in IDA Chats angesehen; known = die neueste davon (ist latest neuer, fehlt eine)."""
    svc: dict = {}
    if enabled():
        try:
            svc = await _svc_get("/api/v1/tray")
        except (httpx.HTTPError, ValueError) as e:
            log.info("Story-Leiste: %s", e)
    items: dict[str, dict] = {}
    viewed = viewed_pks()
    for t in svc.get("items") or []:
        u = str(t.get("username") or "").lower()
        if not u or not str(t.get("pk") or "").isdigit():
            continue
        rows = _live(u)
        data = [json.loads(r[4]) for r in rows]
        items[u] = {"user_pk": str(t["pk"]), "username": u, "name": t.get("full_name") or u, "latest": int(t.get("latest") or 0),
                    "close": bool(t.get("close")) or any(x.get("close") for x in data), "seen_ig": bool(t.get("seen")),
                    "av": f"/api/v1/igstories/avatar/{t['pk']}" if t.get("has_pic") else "",
                    "pks": [r[0] for r in rows], "viewed": [r[0] for r in rows if r[0] in viewed], "known": max((int(x.get("taken_at") or 0) for x in data), default=0)}
    idx: dict[str, str] = {}
    if items:
        try:
            idx = await chat_index()
        except Exception as e:  # noqa: BLE001
            log.info("Instagram-Chats: %s", e)
    for u, it in items.items():
        chat = idx.get(u, "")
        it["chat"], it["list_id"] = chat, _list_id(chat) if chat else ""
    out = sorted(items.values(), key=lambda x: (x["seen_ig"], -x["latest"]))
    return {"enabled": enabled(), "at": int(svc.get("at") or 0), "items": out}


class ViewedIn(BaseModel):
    pks: list[str] = Field(default_factory=list, max_length=1000)


@router.post("/igstories/viewed")
async def mark_viewed(body: ViewedIn):
    """Storys als angesehen merken – auf allen Geräten. Instagram und die Person erfahren davon nichts."""
    pks = {p for p in body.pks if p.isdigit() and len(p) <= 30}
    new = sorted(pks - viewed_pks())
    if new:
        now = time.time()
        with store._lock:
            d = _db()
            d.executemany("INSERT OR IGNORE INTO ig_viewed (pk, ts) VALUES (?, ?)", [(p, now) for p in new])
            d.execute("DELETE FROM ig_viewed WHERE ts < ?", (now - 3 * 86400,))   # Storys laufen nach 24 Std. ab
            d.commit()
    return {"ok": True}


@router.get("/igstories/avatar/{pk}")
async def avatar(pk: str):
    from fastapi.responses import Response
    if not pk.isdigit() or len(pk) > 30 or not enabled():
        raise HTTPException(404, "Kein Profilbild")
    try:
        async with await _client() as c:
            r = await c.get(f"/api/v1/avatar/{pk}", timeout=15)
    except httpx.HTTPError as e:
        raise HTTPException(502, "Instagram-Dienst nicht erreichbar") from e
    if r.status_code != 200:
        raise HTTPException(404, "Kein Profilbild")
    return Response(r.content, media_type="image/jpeg", headers={"Cache-Control": "private, max-age=86400"})


@router.get("/igstories/user/{user_pk}")
async def user_stories(user_pk: str, username: str, latest: int = 0):
    """Laufende Storys einer Person für den Betrachter (Instagram-Liste oder Ring antippen). Der Dienst holt sie bei Instagram
    (wie das Antippen in der App, ohne „gesehen“) – höchstens alle 5 Minuten pro Person, dazwischen kommt das Gemerkte.
    latest = neueste Story laut Leiste: hat der Dienst sie schon vorgeladen, kommt alles sofort, ohne Anfrage an den Dienst."""
    import re
    u = username.lower().lstrip("@")
    if not user_pk.isdigit() or len(user_pk) > 30 or not re.match(USER_RE, u):
        raise HTTPException(400, "Ungültig")
    if not enabled():
        raise HTTPException(409, "Instagram-Storys sind nicht eingerichtet")
    rows = _live(u)
    known = max((int(json.loads(r[4]).get("taken_at") or 0) for r in rows), default=0)
    if rows and latest and known >= latest:   # schon vorgeladen (Runde im Dienst) und nichts Neueres in der Leiste: sofort zeigen
        return await _user_out(u, rows)
    try:
        async with await _client() as c:
            r = await c.post(f"/api/v1/user/{user_pk}", timeout=120)
        if r.status_code != 200:
            detail = "Ging nicht"
            try:
                detail = r.json().get("detail") or detail
            except ValueError:
                pass
            if not rows:
                raise HTTPException(502, f"Storys: {detail}")
        else:
            await announce(await sync())
    except httpx.HTTPError as e:
        if not rows:
            raise HTTPException(502, f"Instagram-Dienst nicht erreichbar: {e.__class__.__name__}") from None
    return await _user_out(u, _live(u))


async def _user_out(u: str, rows: list) -> dict:
    chat = await _chat_for(u)
    sv = saved_pks([r[0] for r in rows])
    return {"chat": chat, "items": [{**_mark_saved(as_message(r, "", 0), sv), "chat": chat} for r in rows]}


class StoryLikeIn(BaseModel):
    on: bool = True


class StoryReplyIn(BaseModel):
    text: str = Field(min_length=1, max_length=2000)


class SaveIn(BaseModel):
    on: bool = True
    chat: str = Field("", max_length=300)


@router.post("/igstories/story/{pk}/like")
async def story_like(pk: str, body: StoryLikeIn):
    """Story aus der Instagram-Liste liken (ohne Chat)."""
    return {"ok": True, "liked": await like(None, pk, body.on)}


@router.post("/igstories/story/{pk}/reply")
async def story_reply(pk: str, body: StoryReplyIn):
    """Auf eine Story aus der Instagram-Liste antworten – geht als echte Story-Antwort an Instagram."""
    await reply(None, f"{PREFIX}{pk}", body.text.strip())
    return {"ok": True}


@router.post("/igstories/story/{pk}/save")
async def story_save(pk: str, body: SaveIn):
    """Story speichern: erscheint im Chat mit der Person (nur hier in IDA Chats), auch nach Ablauf. on=false nimmt sie wieder raus."""
    if not pk.isdigit() or len(pk) > 30:
        raise HTTPException(400, "Ungültige Story")
    with store._lock:
        row = _db().execute("SELECT username FROM ig_stories WHERE pk=?", (pk,)).fetchone()
    if not row:
        raise HTTPException(404, "Story unbekannt")
    if not body.on:
        with store._lock:
            d = _db()
            old = d.execute("SELECT chat FROM ig_saved WHERE pk=?", (pk,)).fetchone()
            d.execute("DELETE FROM ig_saved WHERE pk=?", (pk,))
            d.commit()
        if old:
            bus.publish({"type": "chat", "id": _list_id(old[0]), "msgs": True})
        return {"ok": True, "saved": False, "chat": old[0] if old else ""}
    chat = body.chat if body.chat and api.check_ids(body.chat) is None else ""
    chat = chat or await _chat_for(row[0])
    if not chat:
        try:
            chat = (await chat_index(fresh=True)).get(row[0], "")
        except Exception:  # noqa: BLE001
            chat = ""
    if not chat:
        raise HTTPException(409, f"Kein Instagram-Chat mit @{row[0]} – Speichern geht erst, wenn es einen Chat mit der Person gibt")
    with store._lock:
        d = _db()
        d.execute("INSERT OR REPLACE INTO ig_saved (pk, chat, ts) VALUES (?, ?, ?)", (pk, chat, time.time()))
        d.commit()
    for k in [k for k in api._older if k[0] == chat]:   # gemerkte ältere Seiten: Story neu einmischen
        api._older.pop(k, None)
    bus.publish({"type": "chat", "id": _list_id(chat), "msgs": True})
    return {"ok": True, "saved": True, "chat": chat, "list_id": _list_id(chat)}
