"""Gesicherte Chats (Chat-Info → „Chat sichern“ & automatische Sicherung): der ganze Verlauf eines Chats samt Bildern, Videos und
Sprachnachrichten liegt in chats.db (Volume chats-data). Verbindet man ein Konto neu (z. B. Signal nach Nummernwechsel), kennt Beeper
die alten Chats nicht mehr – die Sicherung bleibt aber als eigener Chat „kept:<Chat-ID>“ in der Liste stehen (nur lesen), bis man
sie selbst löscht (mit Nachfrage).

Auch die Chat-Statistiken (stats.py) lesen direkt aus `kept_msgs`, sodass Nachrichten nicht doppelt gespeichert und nicht doppelt
abgerufen werden. Lange Verläufe laufen inkrementell im Hintergrund: Bereits gesicherte Nachrichten werden beim Aktualisieren übersprungen
und fehlende ältere Seiten ab dem gespeicherten Cursor fortgesetzt.

Dazu „Chat löschen“ (POST /chats/{id}/hide): Beeper kann Chats über seine Schnittstelle nicht löschen. Der Chat wird darum in
Beeper archiviert und hier ausgeblendet, bis eine neue Nachricht kommt (wie Löschen bei WhatsApp)."""
import asyncio
import json
import logging
import sqlite3
import time
from urllib.parse import quote

from fastapi import APIRouter, HTTPException, Response
from pydantic import BaseModel

from . import api, export, history, push, store

log = logging.getLogger("ida.chats.keep")
router = APIRouter(prefix="/api/v1")

PREFIX = "kept:"
PAGE = 150                             # Nachrichten pro Seite beim Lesen einer Sicherung
MAX_MEDIA_TOTAL = 1024 * 1024 * 1024   # höchstens 1 GB Dateien je Chat
MEDIA_KINDS = ("image", "video", "audio", "file")
SYNC_STALE_S = 60                      # ab wann ein bereits fertiger Chat beim Öffnen kurz nach neuen Nachrichten schaut
_jobs: dict[str, dict] = {}
_sync_sem = asyncio.Semaphore(2)
_auto_sem = asyncio.Semaphore(1)
_auto_task: asyncio.Task | None = None
_auto_pending: list[str] = []
_auto_changed: set[str] = set()
_schema_ready = False


def _db():
    global _schema_ready
    d = store.db()
    d.execute("CREATE TABLE IF NOT EXISTS kept (id TEXT PRIMARY KEY, title TEXT, network TEXT, type TEXT, about TEXT DEFAULT '{}',"
              " saved REAL, n INTEGER DEFAULT 0, files INTEGER DEFAULT 0, bytes INTEGER DEFAULT 0, last TEXT DEFAULT '', at TEXT DEFAULT '')")
    d.execute("CREATE TABLE IF NOT EXISTS kept_msgs (chat TEXT, id TEXT, at TEXT, data TEXT, sub TEXT DEFAULT '', PRIMARY KEY (chat, id))")
    d.execute("CREATE INDEX IF NOT EXISTS kept_msgs_at ON kept_msgs (chat, at)")
    d.execute("""CREATE TABLE IF NOT EXISTS keep_sync (
        chat TEXT PRIMARY KEY,
        complete INTEGER DEFAULT 0,
        oldest_cursor TEXT DEFAULT '',
        oldest_ts REAL DEFAULT 0,
        newest_ts REAL DEFAULT 0,
        synced_at REAL DEFAULT 0,
        pages INTEGER DEFAULT 0
    )""")
    d.execute("CREATE TABLE IF NOT EXISTS kept_skip (chat TEXT PRIMARY KEY, at REAL)")
    if not _schema_ready:
        cols = {r[1] for r in d.execute("PRAGMA table_info(kept_msgs)").fetchall()}
        if "sub" not in cols:
            d.execute("ALTER TABLE kept_msgs ADD COLUMN sub TEXT DEFAULT ''")
            d.commit()
        # Altbestand ohne sub einmalig anhand der zusammengesetzten ID („sub|mid“) nachziehen
        if d.execute("SELECT 1 FROM kept_msgs WHERE sub='' LIMIT 1").fetchone():
            d.execute("UPDATE kept_msgs SET sub = CASE WHEN instr(id, '|') > 0 THEN substr(id, 1, instr(id, '|') - 1) ELSE chat END WHERE sub=''")
            d.commit()
        d.execute("CREATE INDEX IF NOT EXISTS kept_msgs_sub ON kept_msgs (sub, at)")
        _schema_ready = True
    return d

_ts = history.ts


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


def is_kept(cid: str, members: list[str] | None = None) -> bool:
    ids = list(dict.fromkeys([cid, *(members or [])]))
    if not ids:
        return False
    ph = ",".join("?" * len(ids))
    with store._lock:
        d = _db()
        return bool(d.execute(f"SELECT 1 FROM kept WHERE id IN ({ph}) LIMIT 1", ids).fetchone())


def is_skipped(cid: str, members: list[str] | None = None) -> bool:
    ids = list(dict.fromkeys([cid, *(members or [])]))
    if not ids:
        return False
    ph = ",".join("?" * len(ids))
    with store._lock:
        return bool(_db().execute(f"SELECT 1 FROM kept_skip WHERE chat IN ({ph}) LIMIT 1", ids).fetchone())


def unskip(cid: str, members: list[str] | None = None) -> None:
    ids = list(dict.fromkeys([cid, *(members or [])]))
    if not ids:
        return
    with store._lock:
        d = _db()
        d.executemany("DELETE FROM kept_skip WHERE chat=?", [(i,) for i in ids])
        d.commit()


def sync_state(members: list[str], extra_ids: list[str] | None = None) -> dict:
    if not members:
        return {"complete": True, "syncing": False, "pages": 0, "error": ""}
    with store._lock:
        d = _db()
        rows = {
            r[0]: {"complete": bool(r[1]), "oldest_cursor": r[2] or "", "synced_at": r[3] or 0.0, "pages": r[4] or 0}
            for r in d.execute(
                f"SELECT chat, complete, oldest_cursor, synced_at, pages FROM keep_sync "
                f"WHERE chat IN ({','.join('?' * len(members))})",
                members,
            ).fetchall()
        }
    check_jobs = list(dict.fromkeys([*members, *(extra_ids or [])]))
    complete = all(rows.get(m, {}).get("complete", False) for m in members)
    syncing = any((j := _jobs.get(x)) and j.get("state") in ("running", "files") for x in check_jobs)
    pages = sum(rows.get(m, {}).get("pages", 0) for m in members)
    for x in check_jobs:
        if (j := _jobs.get(x)) and j.get("state") in ("running", "files"):
            pages = max(pages, int(j.get("pages") or 0))
    error = next((_jobs[x]["error"] for x in check_jobs if (_jobs.get(x) or {}).get("error")), "")
    return {"complete": complete, "syncing": syncing, "pages": pages, "error": error}


def _preserve_deleted(d: sqlite3.Connection, cid: str, items: list[dict]) -> list[dict]:
    """Gelöschte Nachrichten überschreiben keine bereits gesicherten Inhalte in kept_msgs."""
    del_ids = [f"{m['chat']}|{m['id']}" for m in items if m.get("deleted") and m.get("id")]
    if not del_ids:
        return items
    old_map: dict[str, dict] = {}
    for i in range(0, len(del_ids), 400):
        part = del_ids[i:i + 400]
        for kid, raw in d.execute(f"SELECT id, data FROM kept_msgs WHERE chat=? AND id IN ({','.join('?' * len(part))})", [cid, *part]).fetchall():
            try:
                old_map[kid] = json.loads(raw)
            except ValueError:
                pass
    if not old_map:
        return items
    out = []
    for m in items:
        kid = f"{m['chat']}|{m['id']}"
        old = old_map.get(kid)
        if m.get("deleted") and old and (not old.get("deleted") or old.get("was")):
            if not m.get("was"):
                was = old.get("was") if old.get("deleted") else {"text": old.get("text") or "", "files": old.get("files") or []}
                if was and (was.get("text") or was.get("files")):
                    m = {**m, "was": was}
        out.append(m)
    return out


def _cleanup_stats_dup(d: sqlite3.Connection, sub: str) -> None:
    """Doppelte Statistik-Zeilen in chat_msgs entfernen, sobald die Sicherung den Teil-Chat komplett hält."""
    try:
        d.execute("DELETE FROM chat_msgs WHERE chat=?", (sub,))
        d.execute("DELETE FROM chat_stats_sync WHERE chat=?", (sub,))
    except sqlite3.OperationalError:
        pass


def _update_kept_header(d: sqlite3.Connection, cid: str, *, title: str = "", net: str = "", typ: str = "",
                        about_json: str | None = None, files_n: int | None = None, total_bytes: int | None = None,
                        create_missing: bool = True) -> None:
    cur = d.execute("SELECT title, network, type, about, files, bytes FROM kept WHERE id=?", (cid,)).fetchone()
    if not cur and not create_missing:
        return
    n_row = d.execute("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", (cid,)).fetchone()
    n = int(n_row[0] or 0) if n_row else 0
    last_row = d.execute("SELECT at, data FROM kept_msgs WHERE chat=? ORDER BY at DESC LIMIT 1", (cid,)).fetchone()
    last_at, last_txt = "", ""
    if last_row:
        last_at = last_row[0] or ""
        try:
            lm = json.loads(last_row[1] or "{}")
            last_txt = (lm.get("text") or ("📎 Datei" if lm.get("files") else ""))[:200]
        except ValueError:
            pass
    use_title = title or (cur[0] if cur else "") or "Chat"
    use_net = net or (cur[1] if cur else "")
    use_typ = typ or (cur[2] if cur else "") or "single"
    use_about = about_json if about_json is not None else (cur[3] if cur else "{}")
    use_files = files_n if files_n is not None else (int(cur[4] or 0) if cur else 0)
    use_bytes = total_bytes if total_bytes is not None else (int(cur[5] or 0) if cur else 0)
    d.execute(
        "INSERT OR REPLACE INTO kept (id, title, network, type, about, saved, n, files, bytes, last, at) VALUES (?,?,?,?,?,?,?,?,?,?,?)",
        (cid, use_title, use_net, use_typ, use_about, time.time(), n, use_files, use_bytes, last_txt, last_at),
    )


def _save_sync_row(d: sqlite3.Connection, sub: str, *, complete: bool, oldest_cursor: str, pages: int) -> None:
    # ISO-Zeiten sortieren als Text richtig – SQLite liefert Min/Max direkt, statt jedes Mal alle Zeilen in Python zu lesen
    lo, hi = d.execute("SELECT MIN(at), MAX(at) FROM kept_msgs WHERE sub=? AND at != ''", (sub,)).fetchone()
    oldest_ts, newest_ts = _ts(lo), _ts(hi)
    d.execute(
        """INSERT INTO keep_sync (chat, complete, oldest_cursor, oldest_ts, newest_ts, synced_at, pages)
           VALUES (?,?,?,?,?,?,?)
           ON CONFLICT (chat) DO UPDATE SET
             complete=excluded.complete, oldest_cursor=excluded.oldest_cursor,
             oldest_ts=excluded.oldest_ts, newest_ts=excluded.newest_ts,
             synced_at=excluded.synced_at, pages=excluded.pages""",
        (sub, 1 if complete else 0, oldest_cursor, oldest_ts, newest_ts, time.time(), pages),
    )


def record_messages(chat_id: str, items: list[dict]) -> bool:
    """Gesehene Nachrichten direkt in kept_msgs sichern, wenn der Chat gesichert ist oder auto_keep aktiv ist.
    Gibt True zurück, wenn kept_msgs übernommen hat (kein zweites Speichern in chat_msgs nötig)."""
    if not chat_id or chat_id == "ida" or chat_id.startswith(("untis:", "kept:")) or not items:
        return False
    target = store.group_of(chat_id) or chat_id
    auto = bool(push.prefs().get("auto_keep", False))
    already = is_kept(target, [chat_id])
    if not already and (not auto or is_skipped(target, [chat_id])):
        return False
    clean_items = [{**m, "chat": chat_id} for m in items if m.get("id") and m.get("at") and not m.get("typing")]
    if not clean_items:
        return True
    changed = False
    changed_real = False
    max_snap_ts = 0.0
    with store._lock:
        d = _db()
        clean_items = _preserve_deleted(d, target, clean_items)
        kids = [f"{chat_id}|{m['id']}" for m in clean_items]
        old_rows: dict[str, str] = {}
        for i in range(0, len(kids), 400):
            part = kids[i:i + 400]
            for kid, raw in d.execute(f"SELECT id, data FROM kept_msgs WHERE chat=? AND id IN ({','.join('?' * len(part))})", [target, *part]).fetchall():
                old_rows[kid] = raw
        to_write = []
        for m in clean_items:
            kid = f"{chat_id}|{m['id']}"
            raw = json.dumps(m, ensure_ascii=False)
            if old_rows.get(kid) != raw:
                to_write.append((target, kid, m.get("at") or "", raw, chat_id))
                if not m.get("sys") and not m.get("deleted") and not history.is_shaped_snap(m):
                    changed_real = True
                else:
                    max_snap_ts = max(max_snap_ts, _ts(m.get("at")))
        if to_write:
            changed = True
            d.executemany(
                "INSERT OR REPLACE INTO kept_msgs (chat, id, at, data, sub) VALUES (?,?,?,?,?)",
                to_write,
            )
            if already:
                _update_kept_header(d, target, create_missing=False)
            d.commit()
    if changed:
        try:
            from . import stats
            if changed_real:
                stats.mark_dirty(chat_id)
            elif max_snap_ts > 0:
                stats.touch_known_at(chat_id, max_snap_ts)
        except Exception:  # noqa: BLE001
            pass
    return True


def _adopt_sub(d: sqlite3.Connection, cid: str, sub: str) -> None:
    """Wurde ein Chat früher einzeln gesichert und ist jetzt Teil einer Gruppe, bestehende Nachrichten übernehmen."""
    if not d.execute("SELECT 1 FROM kept_msgs WHERE sub=? AND chat!=? LIMIT 1", (sub, cid)).fetchone():
        return
    d.execute(
        "INSERT OR IGNORE INTO kept_msgs (chat, id, at, data, sub) SELECT ?, id, at, data, sub FROM kept_msgs WHERE sub=? AND chat!=?",
        (cid, sub, cid),
    )


async def _fetch_incremental(cid: str, sub: str, job: dict, meta_hint: dict) -> list[dict]:
    """Fehlende Nachrichten eines Teil-Chats inkrementell abrufen (erst Neues bis Überlappung, dann ältere Seiten ab Cursor)."""
    with store._lock:
        d = _db()
        _adopt_sub(d, cid, sub)
        d.commit()
        st = d.execute("SELECT complete, oldest_cursor, pages FROM keep_sync WHERE chat=?", (sub,)).fetchone()
        known = {
            mid.split("|", 1)[1] if "|" in mid else mid
            for (mid,) in d.execute("SELECT id FROM kept_msgs WHERE chat=? AND sub=?", (cid, sub)).fetchall()
        }
    was_complete = bool(st and st[0]) and bool(known)
    saved_cursor = (st[1] or "") if (st and was_complete is False) else ""
    pages = int(st[2] or 0) if (st and known) else 0
    job["pages"] = pages

    buf: list[dict] = []
    fetched: list[dict] = []

    def flush(complete: bool, cursor: str) -> None:
        with store._lock:
            d = _db()
            if buf:
                safe_buf = _preserve_deleted(d, cid, buf)
                d.executemany(
                    "INSERT OR REPLACE INTO kept_msgs (chat, id, at, data, sub) VALUES (?,?,?,?,?)",
                    [(cid, f"{sub}|{m['id']}", m.get("at") or "", json.dumps(m, ensure_ascii=False), sub) for m in safe_buf],
                )
                buf.clear()
            _save_sync_row(d, sub, complete=complete, oldest_cursor=cursor, pages=pages)
            _update_kept_header(
                d, cid,
                title=meta_hint.get("title", ""),
                net=meta_hint.get("net", ""),
                typ=meta_hint.get("typ", ""),
                about_json=meta_hint.get("about_json"),
                create_missing=True,
            )
            if complete:
                _cleanup_stats_dup(d, sub)
            d.commit()
        job["msgs"] = int(job.get("msgs_base", 0)) + len(fetched)

    def take(raw: list[dict], seen: set[str]) -> list[str]:
        out = []
        for m in api.shape_messages({"items": raw}, "")["items"]:
            mid = m.get("id")
            if not mid or m.get("typing") or mid in seen:
                continue
            seen.add(mid)
            m["chat"] = sub
            out.append(m)
        buf.extend(out)
        fetched.extend(out)
        job["msgs"] = int(job.get("msgs_base", 0)) + len(fetched)
        return [m["id"] for m in out]

    def flush_at(complete: bool, cursor: str, n_pages: int) -> None:
        nonlocal pages
        pages = n_pages
        flush(complete, cursor)

    await history.sync_pages(lambda cur: api.fetch_messages(sub, cur, "before"), known=known, was_complete=was_complete,
                             saved_cursor=saved_cursor, pages=pages, job=job, take=take, flush=flush_at)
    return fetched


def _collect_media_srcs(items: list[dict]) -> list[tuple[str, str]]:
    srcs = [(f.get("src"), f.get("mime") or "") for m in items for f in m.get("files") or [] if f.get("kind") in MEDIA_KINDS and f.get("src")]
    srcs += [(f.get("poster"), "image/jpeg") for m in items for f in m.get("files") or [] if f.get("poster")]
    seen: set[str] = set()
    uniq: list[tuple[str, str]] = []
    for s, mime in srcs:
        k = store.tkey(s)
        if k and k not in seen:
            seen.add(k)
            uniq.append((s, mime))
    return uniq


async def _save(cid: str, job: dict) -> None:
    sem = _auto_sem if job.get("auto") else _sync_sem
    try:
        async with sem:
            meta = await export.chat_meta(cid)
            members = [m for m in (api.group_members(cid) or [cid]) if m != "ida" and not m.startswith(("untis:", "kept:"))]
            if not members:
                job.update(state="done", msgs=0)
                return
            title, net = meta.get("title") or "", meta.get("accountID") or meta.get("network") or ""
            if (g := store.groups().get(cid)):   # zusammengeführt: eigener Name, sonst die Namen der Chats dahinter
                title = (store.metas().get(cid) or {}).get("name") or title or " + ".join(dict.fromkeys(m["title"] for m in g if m["title"]))
                net = "|".join(dict.fromkeys(m["network"] for m in g if m["network"]))
            else:
                title = store.chat_name(cid) or title
            try:
                about = await api.about(cid)
            except HTTPException:
                about = {"chats": []}
            typ = "group" if meta.get("type") == "group" or any(x.get("group") for x in about.get("chats") or []) else "single"
            meta_hint = {"title": title, "net": net, "typ": typ, "about_json": json.dumps(about, ensure_ascii=False)}

            all_fetched: list[dict] = []
            with store._lock:
                job["msgs_base"] = int(_db().execute("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", (cid,)).fetchone()[0] or 0)
            errors: list[str] = []
            for sub in members:
                try:
                    got = await _fetch_incremental(cid, sub, job, meta_hint)
                    all_fetched.extend(got)
                except HTTPException as e:
                    msg = "Chat nicht mehr in Beeper" if e.status_code == 404 else str(e.detail)
                    errors.append(msg)
                    log.info("Sichern %s (%s): %s", cid, sub, msg)
            if errors and len(errors) == len(members):
                raise HTTPException(502, errors[0])
            if errors:
                job["error"] = errors[0]

            # Dateien sichern (auch die eigenen): danach gehen sie ohne Beeper
            with store._lock:
                d = _db()
                prev_row = d.execute("SELECT files, bytes FROM kept WHERE id=?", (cid,)).fetchone()
                prev_files = int(prev_row[0] or 0) if prev_row else 0
                prev_bytes = int(prev_row[1] or 0) if prev_row else 0
                scan_items = all_fetched
                if job.get("manual"):
                    # Manuelles Sichern prüft alle gespeicherten Nachrichten auf evtl. fehlende Dateien
                    scan_items = []
                    for (raw,) in d.execute("SELECT data FROM kept_msgs WHERE chat=?", (cid,)).fetchall():
                        try:
                            scan_items.append(json.loads(raw))
                        except ValueError:
                            pass
                total_msgs = int(d.execute("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", (cid,)).fetchone()[0] or 0)

            srcs = _collect_media_srcs(scan_items)
            job.update(state="files", msgs=total_msgs, files_total=len(srcs), files_done=0)
            total = prev_bytes
            added_bytes = 0
            added_files = 0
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
                    added_bytes += len(data)
                    added_files += 1
                except Exception as e:  # noqa: BLE001 – eine Datei, die nicht geht, hält die Sicherung nicht auf
                    job["skipped"] = job.get("skipped", 0) + 1
                    log.info("Datei für Sicherung %s nicht geholt: %s", cid, getattr(e, "detail", e))

            if job.get("manual") or not store.has_file(f"kept-av:{cid}"):
                try:   # Profilbild
                    info = await api.chat_info(cid if len(members) == 1 else members[0])
                    got = await api.avatar_bytes(info["img"]) if info.get("img") else None
                    if got:
                        store.save_file(f"kept-av:{cid}", got[0], got[1])
                except Exception:  # noqa: BLE001
                    pass

            final_files = max(prev_files + added_files, len(srcs) - job.get("skipped", 0))
            final_bytes = prev_bytes + added_bytes
            with store._lock:
                d = _db()
                _update_kept_header(d, cid, **meta_hint, files_n=final_files, total_bytes=final_bytes, create_missing=True)
                n = int(d.execute("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", (cid,)).fetchone()[0] or 0)
                d.commit()
            job.update(state="done", msgs=n)
            log.info("Chat %s gesichert: %d Nachrichten, %d neue Dateien (%d Bytes)", cid, n, added_files, added_bytes)
            try:
                from . import stats
                if all_fetched:
                    has_real = any(
                        not m.get("sys") and not m.get("deleted") and not history.is_shaped_snap(m)
                        for m in all_fetched
                    )
                    if has_real:
                        stats.mark_dirty(cid)
                    else:
                        max_ts = max((_ts(m.get("at")) for m in all_fetched), default=0.0)
                        if max_ts > 0:
                            stats.touch_known_at(cid, max_ts)
                await stats.refresh_if_complete(cid)
            except Exception:  # noqa: BLE001
                pass
    except Exception as e:  # noqa: BLE001
        log.warning("Chat %s sichern fehlgeschlagen: %s", cid, getattr(e, "detail", e))
        job.update(state="error", error=str(getattr(e, "detail", e))[:300])


def start_sync(cid: str, *, force: bool = False, manual: bool = False, auto: bool = False, bypass_stale: bool = False) -> dict:
    """Sicherung/Abgleich für einen Chat (oder eine Zusammenführung) starten, sofern nicht schon aktuell oder aktiv."""
    if not cid or cid.startswith(PREFIX) or cid == "ida" or cid.startswith("untis:"):
        return {"state": "none"}
    members = [m for m in (api.group_members(cid) or [cid]) if m != "ida" and not m.startswith(("untis:", "kept:"))]
    if not members:
        return {"state": "none"}
    j = _jobs.get(cid)
    if j and j.get("state") in ("running", "files"):
        return _job_view(cid)
    if any((mj := _jobs.get(m)) and mj.get("state") in ("running", "files") for m in members):
        return _job_view(cid)
    if not force and not bypass_stale:
        now = time.time()
        with store._lock:
            d = _db()
            has_kept = bool(d.execute("SELECT 1 FROM kept WHERE id=?", (cid,)).fetchone())
            states = {
                r[0]: (bool(r[1]), float(r[2] or 0.0))
                for r in d.execute(
                    f"SELECT chat, complete, synced_at FROM keep_sync WHERE chat IN ({','.join('?' * len(members))})",
                    members,
                ).fetchall()
            }
        if has_kept and all(states.get(m, (False, 0.0))[0] and (now - states.get(m, (False, 0.0))[1]) < SYNC_STALE_S for m in members):
            return _job_view(cid)
    job = {"state": "running", "msgs": 0, "pages": 0, "started": time.time(), "manual": manual, "auto": auto}
    _jobs[cid] = job
    job["_task"] = asyncio.create_task(_save(cid, job))
    return _job_view(cid)


async def _auto_worker() -> None:
    while _auto_pending:
        if not push.prefs().get("auto_keep", False):
            _auto_pending.clear()
            _auto_changed.clear()
            return
        cid = _auto_pending.pop(0)
        is_changed = cid in _auto_changed
        _auto_changed.discard(cid)
        if not cid or cid == "ida" or cid.startswith(("untis:", "kept:")):
            continue
        members = [m for m in (api.group_members(cid) or [cid]) if m != "ida" and not m.startswith(("untis:", "kept:"))]
        if not members or is_skipped(cid, members):
            continue
        j = _jobs.get(cid)
        if j and j.get("state") in ("running", "files"):
            continue
        if any((mj := _jobs.get(m)) and mj.get("state") in ("running", "files") for m in members):
            continue
        if not is_changed:
            now = time.time()
            with store._lock:
                d = _db()
                has_kept = bool(d.execute("SELECT 1 FROM kept WHERE id=?", (cid,)).fetchone())
                states = {
                    r[0]: (bool(r[1]), float(r[2] or 0.0))
                    for r in d.execute(
                        f"SELECT chat, complete, synced_at FROM keep_sync WHERE chat IN ({','.join('?' * len(members))})",
                        members,
                    ).fetchall()
                }
            if has_kept and all(states.get(m, (False, 0.0))[0] and (now - states.get(m, (False, 0.0))[1]) < SYNC_STALE_S for m in members):
                continue
        job = {"state": "running", "msgs": 0, "pages": 0, "started": time.time(), "manual": False, "auto": True}
        _jobs[cid] = job
        await _save(cid, job)
        await asyncio.sleep(0.2)


def auto_schedule(changed: list[str], all_top: list[str]) -> None:
    """Aktive Chats im Hintergrund automatisch sichern (geänderte zuerst, danach fehlende von der Startseite)."""
    global _auto_task
    if not push.prefs().get("auto_keep", False):
        return
    targets_changed = list(dict.fromkeys(store.group_of(x) or x for x in changed if x and x != "ida" and not x.startswith(("untis:", "kept:"))))
    targets_all = list(dict.fromkeys(store.group_of(x) or x for x in all_top if x and x != "ida" and not x.startswith(("untis:", "kept:"))))
    for t in targets_changed:
        _auto_changed.add(t)
        if t not in _auto_pending:
            _auto_pending.insert(0, t)
    for t in targets_all:
        if t not in _auto_pending:
            _auto_pending.append(t)
    if _auto_pending and (_auto_task is None or _auto_task.done()):
        _auto_task = asyncio.create_task(_auto_worker())


async def _alive(cid: str, live_ids: set[str]) -> bool:
    members = api.group_members(cid) or [cid]
    if any(m in live_ids for m in members):
        return True
    return any(await asyncio.gather(*(api.chat_alive(m) for m in members)))


@router.get("/kept")
async def list_kept():
    """Alle Sicherungen; gone = Beeper kennt den Chat nicht mehr (dann steht die Sicherung in der Chatliste)."""
    items = kept_list()
    snap_items = ((api._snap.get("out") or {}).get("items")) or []
    live_ids = {str(c.get("id")) for c in snap_items if c.get("id")}
    alive = await asyncio.gather(*(_alive(c["orig"], live_ids) for c in items))
    for c, ok in zip(items, alive):
        c["gone"] = not ok
    return {"items": items, "jobs": {cid: _job_view(cid) for cid in _jobs}}


@router.post("/kept/{chat_id}")
async def start(chat_id: str):
    cid = _key(chat_id)
    if cid.startswith(PREFIX) or cid == "ida" or cid.startswith("untis:"):
        raise HTTPException(400, "Dieser Chat lässt sich nicht sichern")
    members = [m for m in (api.group_members(cid) or [cid]) if m != "ida" and not m.startswith(("untis:", "kept:"))]
    unskip(cid, members)
    return start_sync(cid, force=True, manual=True)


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
    members = [m for m in (api.group_members(cid) or [cid]) if m != "ida" and not m.startswith(("untis:", "kept:"))]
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
        d.executemany("DELETE FROM keep_sync WHERE chat=?", [(m,) for m in dict.fromkeys([cid, *members])])
        d.executemany("INSERT OR REPLACE INTO kept_skip (chat, at) VALUES (?,?)", [(m, time.time()) for m in dict.fromkeys([cid, *members])])
        d.commit()
    # Dateien nur wegwerfen, wenn sie keine andere Sicherung braucht; gesicherte Snaps (SNAP-…) bleiben für den Chat selbst
    keep = set()
    with store._lock:
        for (raw,) in _db().execute("SELECT data FROM kept_msgs").fetchall():
            for f in (json.loads(raw).get("files") or []):
                keep.update(x for x in (f.get("src"), f.get("poster")) if x)
    store.drop_files([s for s in srcs - keep if "SNAP-" not in s.upper()] + [f"kept-av:{cid}"])
    _jobs.pop(cid, None)
    try:
        from . import stats
        stats.mark_dirty(cid)
    except Exception:  # noqa: BLE001
        pass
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
