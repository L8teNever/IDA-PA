"""Gesicherte Chats (Chat-Info → „Chat sichern“): der ganze Verlauf eines Chats samt Bildern, Videos und Sprachnachrichten liegt
dann in chats.db (Volume chats-data). Verbindet man ein Konto neu (z. B. Signal nach Nummernwechsel), kennt Beeper die alten
Chats nicht mehr – die Sicherung bleibt aber als eigener Chat „kept:<Chat-ID>“ in der Liste stehen (nur lesen), bis man sie
selbst löscht (mit Nachfrage).

Ein langer Verlauf braucht viele Seiten bei Beeper (Minuten) – darum läuft das Sichern als Auftrag im Hintergrund:
POST /kept/{id} startet, GET /kept/{id}/job zeigt den Fortschritt. Nochmal sichern ergänzt Neues, Altes bleibt.

Dazu „Chat löschen“ (POST /chats/{id}/hide): Beeper kann Chats über seine Schnittstelle nicht löschen. Der Chat wird darum in
Beeper archiviert und hier ausgeblendet, bis eine neue Nachricht kommt (wie Löschen bei WhatsApp)."""
import asyncio
import json
import logging
import time
from urllib.parse import quote

from fastapi import APIRouter, HTTPException, Response
from pydantic import BaseModel

from . import api, export, store

log = logging.getLogger("ida.chats.keep")
router = APIRouter(prefix="/api/v1")

PREFIX = "kept:"
PAGE = 150                          # Nachrichten pro Seite beim Lesen einer Sicherung
MAX_MEDIA_TOTAL = 1024 * 1024 * 1024   # höchstens 1 GB Dateien je Chat
MEDIA_KINDS = ("image", "video", "audio", "file")
_jobs: dict[str, dict] = {}


def _db():
    d = store.db()
    d.execute("CREATE TABLE IF NOT EXISTS kept (id TEXT PRIMARY KEY, title TEXT, network TEXT, type TEXT, about TEXT DEFAULT '{}',"
              " saved REAL, n INTEGER DEFAULT 0, files INTEGER DEFAULT 0, bytes INTEGER DEFAULT 0, last TEXT DEFAULT '', at TEXT DEFAULT '')")
    d.execute("CREATE TABLE IF NOT EXISTS kept_msgs (chat TEXT, id TEXT, at TEXT, data TEXT, PRIMARY KEY (chat, id))")
    d.execute("CREATE INDEX IF NOT EXISTS kept_msgs_at ON kept_msgs (chat, at)")
    return d


def _key(key: str) -> str:
    api.check_ids(key)
    return key


def _row(r) -> dict:
    cid, title, net, typ, _, saved, n, files, size, last, at = r
    return {"id": PREFIX + cid, "orig": cid, "title": title or "Chat", "network": net or "", "type": typ or "single", "kept": True,
            "saved": saved, "n": n, "files": files, "bytes": size, "last": {"text": last} if last else None, "at": at or "", "unread": 0, "av": PREFIX + cid}


def kept_list() -> list[dict]:
    with store._lock:
        rows = _db().execute("SELECT id, title, network, type, about, saved, n, files, bytes, last, at FROM kept ORDER BY at DESC").fetchall()
    return [_row(r) for r in rows]


def _job_view(cid: str) -> dict:
    j = _jobs.get(cid)
    return {k: v for k, v in j.items() if not k.startswith("_")} if j else {"state": "none"}


async def _save(cid: str, job: dict) -> None:
    try:
        meta = await export.chat_meta(cid)
        members = api.group_members(cid) or [cid]
        title, net = meta.get("title") or "", meta.get("accountID") or meta.get("network") or ""
        if (g := store.groups().get(cid)):   # zusammengeführt: eigener Name, sonst die Namen der Chats dahinter
            title = (store.metas().get(cid) or {}).get("name") or title or " + ".join(dict.fromkeys(m["title"] for m in g if m["title"]))
            net = "|".join(dict.fromkeys(m["network"] for m in g if m["network"]))
        try:
            about = await api.about(cid)
        except HTTPException:
            about = {"chats": []}
        typ = "group" if meta.get("type") == "group" or any(x.get("group") for x in about.get("chats") or []) else "single"
        items: list[dict] = []
        for sub in members:
            raw = await export.all_messages(sub, "", job)
            shaped = api.shape_messages({"items": raw}, "")["items"]
            for m in shaped:
                m["chat"] = sub
            items += shaped
        items = [m for m in items if m.get("id") and not m.get("typing")]
        items.sort(key=lambda m: m.get("at") or "")
        job.update(state="files", msgs=len(items))
        # Dateien sichern (auch die eigenen): danach gehen sie ohne Beeper
        total = 0
        srcs = [(f.get("src"), f.get("mime") or "") for m in items for f in m.get("files") or [] if f.get("kind") in MEDIA_KINDS and f.get("src")]
        srcs += [(f.get("poster"), "image/jpeg") for m in items for f in m.get("files") or [] if f.get("poster")]
        job["files_total"] = len(srcs)
        for src, mime in srcs:
            job["files_done"] = job.get("files_done", 0) + 1
            if total > MAX_MEDIA_TOTAL:
                job["skipped"] = job.get("skipped", 0) + 1
                continue
            try:
                if store.has_file(src):
                    continue
                data, ct = await api.fetch_media(src, mime)
                store.save_file(src, data, ct)
                total += len(data)
            except Exception as e:  # noqa: BLE001 – eine Datei, die nicht geht, hält die Sicherung nicht auf
                job["skipped"] = job.get("skipped", 0) + 1
                log.info("Datei für Sicherung %s nicht geholt: %s", cid, getattr(e, "detail", e))
        try:   # Profilbild
            info = await api.chat_info(cid if len(members) == 1 else members[0])
            got = await api.avatar_bytes(info["img"]) if info.get("img") else None
            if got:
                store.save_file(f"kept-av:{cid}", got[0], got[1])
        except Exception:  # noqa: BLE001
            pass
        last = items[-1] if items else {}
        with store._lock:
            d = _db()
            d.executemany("INSERT OR REPLACE INTO kept_msgs (chat, id, at, data) VALUES (?,?,?,?)",
                          [(cid, f"{m['chat']}|{m['id']}", m.get("at") or "", json.dumps(m, ensure_ascii=False)) for m in items])
            n = d.execute("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", (cid,)).fetchone()[0]
            d.execute("INSERT OR REPLACE INTO kept (id, title, network, type, about, saved, n, files, bytes, last, at) VALUES (?,?,?,?,?,?,?,?,?,?,?)",
                      (cid, title or "Chat", net, typ, json.dumps(about, ensure_ascii=False), time.time(), n,
                       len(srcs) - job.get("skipped", 0), total, (last.get("text") or ("📎 Datei" if last.get("files") else ""))[:200], last.get("at") or ""))
            d.commit()
        job.update(state="done", msgs=n)
        log.info("Chat %s gesichert: %d Nachrichten, %d Dateien (%d Bytes)", cid, n, len(srcs), total)
    except Exception as e:  # noqa: BLE001
        log.warning("Chat %s sichern fehlgeschlagen: %s", cid, getattr(e, "detail", e))
        job.update(state="error", error=str(getattr(e, "detail", e))[:300])


async def _alive(cid: str) -> bool:
    members = api.group_members(cid) or [cid]
    return any(await asyncio.gather(*(api.chat_alive(m) for m in members)))


@router.get("/kept")
async def list_kept():
    """Alle Sicherungen; gone = Beeper kennt den Chat nicht mehr (dann steht die Sicherung in der Chatliste)."""
    items = kept_list()
    alive = await asyncio.gather(*(_alive(c["orig"]) for c in items))
    for c, ok in zip(items, alive):
        c["gone"] = not ok
    return {"items": items, "jobs": {cid: _job_view(cid) for cid in _jobs}}


@router.post("/kept/{chat_id}")
async def start(chat_id: str):
    cid = _key(chat_id)
    if cid.startswith(PREFIX) or cid == "ida" or cid.startswith("untis:"):
        raise HTTPException(400, "Dieser Chat lässt sich nicht sichern")
    j = _jobs.get(cid)
    if j and j["state"] in ("running", "files"):
        return _job_view(cid)
    job = {"state": "running", "msgs": 0, "started": time.time()}
    _jobs[cid] = job
    job["_task"] = asyncio.create_task(_save(cid, job))
    return _job_view(cid)


@router.get("/kept/{chat_id}/job")
async def job(chat_id: str):
    cid = _key(chat_id)
    v = _job_view(cid)
    with store._lock:
        r = _db().execute("SELECT id, title, network, type, about, saved, n, files, bytes, last, at FROM kept WHERE id=?", (cid,)).fetchone()
    v["kept"] = _row(r) if r else None
    return v


@router.delete("/kept/{chat_id}")
async def delete(chat_id: str):
    cid = _key(chat_id.removeprefix(PREFIX))
    with store._lock:
        d = _db()
        rows = d.execute("SELECT data FROM kept_msgs WHERE chat=?", (cid,)).fetchall()
        srcs = set()
        for (raw,) in rows:
            try:
                m = json.loads(raw)
            except ValueError:
                continue
            for f in m.get("files") or []:
                srcs.update(x for x in (f.get("src"), f.get("poster")) if x)
        d.execute("DELETE FROM kept_msgs WHERE chat=?", (cid,))
        d.execute("DELETE FROM kept WHERE id=?", (cid,))
        d.commit()
    # Dateien nur wegwerfen, wenn sie keine andere Sicherung braucht; gesicherte Snaps (SNAP-…) bleiben für den Chat selbst
    keep = set()
    with store._lock:
        for (raw,) in _db().execute("SELECT data FROM kept_msgs").fetchall():
            for f in (json.loads(raw).get("files") or []):
                keep.update(x for x in (f.get("src"), f.get("poster")) if x)
    store.drop_files([s for s in srcs - keep if "SNAP-" not in s.upper()] + [f"kept-av:{cid}"])
    _jobs.pop(cid, None)
    api.bus.publish({"type": "list"})
    return {"ok": True}


@router.get("/chats/" + PREFIX + "{key}/messages")
async def messages(key: str, cursor: str = "", direction: str = "before"):
    cid = _key(key)
    with store._lock:
        if direction == "after" and cursor:
            rows = []
        elif cursor:
            rows = _db().execute("SELECT data FROM kept_msgs WHERE chat=? AND at < ? ORDER BY at DESC LIMIT ?", (cid, cursor, PAGE + 1)).fetchall()
        else:
            rows = _db().execute("SELECT data FROM kept_msgs WHERE chat=? ORDER BY at DESC LIMIT ?", (cid, PAGE + 1)).fetchall()
    more = len(rows) > PAGE
    items = [json.loads(r[0]) for r in rows[:PAGE]]
    items.reverse()
    for m in items:
        m["kept"] = True
    return {"items": items, "more": more, "oldest": items[0]["at"] if more and items else None, "newest": None}


def search(cid: str, q: str, kinds: list[str], start: str, end: str, limit: int = 40) -> list[dict]:
    """Suche in einer Sicherung (Text, Medienart, Zeitraum), neueste zuerst."""
    ql = q.strip().lower()
    with store._lock:
        rows = _db().execute("SELECT data FROM kept_msgs WHERE chat=? AND at >= ? AND (? = '' OR at <= ?) ORDER BY at DESC",
                             (cid, start or "", end or "", end or "")).fetchall()
    hits = []
    for (raw,) in rows:
        m = json.loads(raw)
        fs = m.get("files") or []
        if ql and ql not in (m.get("text") or "").lower() and not any(ql in (f.get("name") or "").lower() for f in fs):
            continue
        if kinds and not (("image" in kinds and any(f.get("kind") == "image" for f in fs))
                          or ("video" in kinds and any(f.get("kind") == "video" for f in fs))
                          or ("file" in kinds and any(f.get("kind") not in ("image", "video") for f in fs))
                          or ("link" in kinds and (m.get("links") or "http" in (m.get("text") or "")))):
            continue
        hits.append({**m, "chat": PREFIX + cid, "kept": True})
        if len(hits) >= limit:
            break
    return hits


@router.post("/chats/" + PREFIX + "{key}/read")
async def read(key: str):
    _key(key)
    return {"ok": True}


@router.get("/chats/" + PREFIX + "{key}/about")
async def about(key: str):
    cid = _key(key)
    with store._lock:
        r = _db().execute("SELECT about FROM kept WHERE id=?", (cid,)).fetchone()
    if not r:
        raise HTTPException(404, "Keine Sicherung")
    d = json.loads(r[0] or "{}")
    return {"chats": d.get("chats") or [], "kept": True}


@router.get("/chats/" + PREFIX + "{key}/pins")
async def pins(key: str):
    return {"items": []}


@router.get("/avatar/" + PREFIX + "{key}")
async def avatar(key: str):
    got = store.load_file(f"kept-av:{_key(key)}")
    if not got:
        return Response(status_code=404, headers={"cache-control": "private, max-age=3600"})
    return Response(got[0], media_type=got[1], headers={"cache-control": "private, max-age=86400", "x-content-type-options": "nosniff"})


# ---------------- Chat löschen (in der App ausblenden + in Beeper archivieren) ----------------
class Hide(BaseModel):
    at: str = ""


@router.post("/chats/{chat_id}/hide")
async def hide(chat_id: str, body: Hide):
    """Beeper kann keine Chats löschen: archivieren und hier ausblenden, bis etwas Neueres als `at` kommt."""
    cid = _key(chat_id)
    if cid.startswith(PREFIX) or cid == "ida" or cid.startswith("untis:"):
        raise HTTPException(400, "Dieser Chat lässt sich so nicht löschen")
    at = body.at[:40] or time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime())   # ohne Zeit: ab jetzt, sonst bliebe er für immer weg
    members = api.group_members(cid) or [cid]
    for c in dict.fromkeys([cid, *members]):   # zusammengeführt: die Liste vom Dienst kennt nur die Chats dahinter
        store.hide_chat(c, at)
    for c in members:
        try:
            await api.rest_call("POST", f"/v1/chats/{quote(c, safe='')}/archive", {"archived": True})
        except HTTPException as e:
            log.info("Chat %s archivieren beim Löschen ging nicht: %s", c, e.detail)
    api.list_dirty()
    api.bus.publish({"type": "list"})
    return {"ok": True}
