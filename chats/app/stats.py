"""Chat-Statistiken (Antwortzeiten, Nachrichtenanteil, Gesprächsanfänge) – automatisch für alle Chats, berechnet in Rust.

- Läuft automatisch für alle Chats (außer `ida` und `untis:*`).
- Jeder Chat wird einmalig vollständig erfasst und sein Ergebnis samt komprimierter Rohdaten in `chat_stats_cache` abgelegt.
  Erneutes Öffnen der Profilseite oder der Gesamt-Statistiken liest direkt aus dem Cache, ohne Beeper erneut abzufragen oder neu zu rechnen.
- Aktualisiert wird ein Chat erst wieder, wenn eine echte Nachricht gesendet oder empfangen wurde (Snaps – `is_snap` / `SNAP-…` /
  `NOTICE` – zählen weder in die Statistik noch gelten sie als neue Nachricht).
- Nutzt direkt `kept_msgs` (keep.py), sofern der Chat gesichert ist oder `auto_keep` aktiv ist, sodass Verläufe nicht doppelt
  gespeichert oder doppelt abgerufen werden.
"""
import asyncio
import json
import logging
import time

from fastapi import APIRouter
from pydantic import BaseModel

from . import api, history, keep, org, push, stats_rs, store
from .config import get_settings

log = logging.getLogger("ida.chats.stats")
router = APIRouter(prefix="/api/v1")

CONVO_GAP_S = 6 * 3600    # Pause ab 6 Stunden ohne Nachricht = neues Gespräch
MAX_REPLY_S = 48 * 3600   # Obergrenze für sehr langsame Antworten / explizite Zitate
SYNC_STALE_S = 60         # Schutzfrist beim Hintergrund-Abgleich ohne neue Aktivität
OVERVIEW_SYNC_TTL_S = 30  # Gesamt-Statistik während des Erstabgleichs höchstens so oft neu rechnen
DISCOVER_TTL_S = 300      # Beeper-/v1/chats-Entdeckung für alle Chats höchstens alle 5 Min.
STATS_SCHEMA_V = "3"      # Erhöhen = alle Statistik-Daten beim nächsten Start einmal komplett neu aufbauen

_sync_sem = asyncio.Semaphore(2)
_bg_sem = asyncio.Semaphore(1)
_jobs: dict[str, dict] = {}        # subchat_id -> {task, pages, error, done}
_bg_pending: list[str] = []        # Chat-Einheiten für einmaligen Hintergrund-Abgleich
_bg_task: asyncio.Task | None = None
_last_discover: float = 0.0
_known_units: set[str] = set()
_schema_db_id: int = 0


def _db():
    global _schema_db_id
    d = store.db()
    if _schema_db_id == id(d):
        return d
    d.execute("""CREATE TABLE IF NOT EXISTS chat_msgs (
        chat TEXT NOT NULL,
        id TEXT NOT NULL,
        ts REAL NOT NULL,
        at TEXT DEFAULT '',
        mine INTEGER NOT NULL,
        sender_id TEXT DEFAULT '',
        sender TEXT DEFAULT '',
        reply_to TEXT DEFAULT '',
        sys INTEGER DEFAULT 0,
        deleted INTEGER DEFAULT 0,
        snap INTEGER DEFAULT 0,
        PRIMARY KEY (chat, id)
    )""")
    d.execute("CREATE INDEX IF NOT EXISTS chat_msgs_ts ON chat_msgs (chat, ts)")
    d.execute("""CREATE TABLE IF NOT EXISTS chat_stats_sync (
        chat TEXT PRIMARY KEY,
        complete INTEGER DEFAULT 0,
        oldest_cursor TEXT DEFAULT '',
        oldest_ts REAL DEFAULT 0,
        newest_ts REAL DEFAULT 0,
        synced_at REAL DEFAULT 0,
        pages INTEGER DEFAULT 0
    )""")
    d.execute("""CREATE TABLE IF NOT EXISTS chat_stats_cache (
        chat TEXT PRIMARY KEY,
        data TEXT NOT NULL,
        raw BLOB DEFAULT X'',
        last_at TEXT DEFAULT '',
        last_ts REAL DEFAULT 0,
        known_at_ts REAL DEFAULT 0,
        members TEXT DEFAULT '',
        dirty INTEGER DEFAULT 0,
        computed_at REAL DEFAULT 0
    )""")
    d.execute("CREATE TABLE IF NOT EXISTS chat_stats_meta (k TEXT PRIMARY KEY, v TEXT)")

    cols_msgs = {r[1] for r in d.execute("PRAGMA table_info(chat_msgs)").fetchall()}
    migrated = False
    if "snap" not in cols_msgs:
        d.execute("ALTER TABLE chat_msgs ADD COLUMN snap INTEGER DEFAULT 0")
        # Altbestand ohne snap-Flag einmalig sauber verwerfen, damit Snaps nie mitzählen (kept_msgs bleibt unberührt)
        d.execute("DELETE FROM chat_msgs")
        d.execute("DELETE FROM chat_stats_sync")
        d.execute("DELETE FROM chat_stats_cache")
        migrated = True

    cols_cache = {r[1] for r in d.execute("PRAGMA table_info(chat_stats_cache)").fetchall()}
    if "raw" not in cols_cache:
        d.execute("ALTER TABLE chat_stats_cache ADD COLUMN raw BLOB DEFAULT X''")
        d.execute("DELETE FROM chat_stats_cache")
        migrated = True

    ver = d.execute("SELECT v FROM chat_stats_meta WHERE k='schema_v'").fetchone()
    if not ver or ver[0] != STATS_SCHEMA_V:
        if not migrated:
            # Einmaliger Komplett-Neuaufbau: alte Rohdaten, Abgleich-Stand und Ergebnisse verwerfen,
            # damit nichts aus früheren Rechenständen falsche Werte liefert (kept_msgs bleibt unberührt).
            d.execute("DELETE FROM chat_msgs")
            d.execute("DELETE FROM chat_stats_sync")
            d.execute("DELETE FROM chat_stats_cache")
        d.execute("INSERT OR REPLACE INTO chat_stats_meta (k, v) VALUES ('schema_v', ?)", (STATS_SCHEMA_V,))
    d.commit()
    _schema_db_id = id(d)
    return d

_ts = history.ts


def _members_for(chat_id: str) -> list[str]:
    if not chat_id or chat_id == "ida" or chat_id.startswith("untis:"):
        return []
    if chat_id.startswith("kept:"):
        orig = chat_id[len("kept:"):]
        with store._lock:
            kd = keep._db()
            subs = [r[0] for r in kd.execute("SELECT DISTINCT sub FROM kept_msgs WHERE chat=? AND sub!=''", (orig,)).fetchall()]
        return list(dict.fromkeys([orig, *subs]))
    return [m for m in (api.group_members(chat_id) or [chat_id]) if m != "ida" and not m.startswith(("untis:", "kept:"))]


def is_enabled(chat_id: str, members: list[str] | None = None) -> bool:
    """Automatisch für alle unterstützten Chats aktiviert (nur `ida` und `untis:*` ausgenommen)."""
    return bool(chat_id) and chat_id != "ida" and not chat_id.startswith("untis:")


def mark_dirty(chat_id: str) -> None:
    if not chat_id:
        return
    orig = chat_id[len("kept:"):] if chat_id.startswith("kept:") else chat_id
    grp = store.group_of(orig) or orig
    keys = list(dict.fromkeys([chat_id, orig, grp, f"kept:{orig}", "__overview__"]))
    ph = ",".join("?" * len(keys))
    with store._lock:
        d = _db()
        d.execute(f"UPDATE chat_stats_cache SET dirty=1 WHERE chat IN ({ph})", keys)
        d.commit()


def touch_known_at(chat_id: str, ts: float) -> None:
    """Aktualisiert known_at_ts im Cache ohne dirty zu setzen (z. B. wenn nur ein Snap ankam)."""
    if not chat_id or ts <= 0:
        return
    orig = chat_id[len("kept:"):] if chat_id.startswith("kept:") else chat_id
    grp = store.group_of(orig) or orig
    keys = list(dict.fromkeys([chat_id, orig, grp, f"kept:{orig}"]))
    ph = ",".join("?" * len(keys))
    with store._lock:
        d = _db()
        d.execute(f"UPDATE chat_stats_cache SET known_at_ts=MAX(known_at_ts, ?) WHERE chat IN ({ph})", [ts, *keys])
        d.commit()


def invalidate_overview() -> None:
    with store._lock:
        d = _db()
        d.execute("UPDATE chat_stats_cache SET dirty=1 WHERE chat='__overview__'")
        d.commit()


def on_chat_activity(chat_id: str, at: str = "") -> None:
    if not is_enabled(chat_id):
        return
    mark_dirty(chat_id)


def _upsert_rows(rows: list[tuple]) -> None:
    if not rows:
        return
    with store._lock:
        d = _db()
        d.executemany(
            """INSERT INTO chat_msgs (chat, id, ts, at, mine, sender_id, sender, reply_to, sys, deleted, snap)
               VALUES (?,?,?,?,?,?,?,?,?,?,?)
               ON CONFLICT (chat, id) DO UPDATE SET
                 ts=excluded.ts, at=excluded.at, mine=excluded.mine, sender_id=excluded.sender_id,
                 sender=excluded.sender, reply_to=excluded.reply_to, sys=excluded.sys, deleted=excluded.deleted,
                 snap=excluded.snap""",
            rows,
        )
        d.commit()


def record_messages(chat_id: str, items: list[dict]) -> None:
    """Geformte Nachrichten für Statistiken & Sicherung merken (ohne Doppelung; Snaps zählen nicht als Aktivität)."""
    if not chat_id or chat_id == "ida" or chat_id.startswith(("untis:", "kept:")) or not items:
        return
    if keep.record_messages(chat_id, items):
        return
    rows = []
    for m in items:
        mid = m.get("id")
        ts = _ts(m.get("at"))
        if not mid or ts <= 0:
            continue
        rows.append((
            chat_id,
            str(mid),
            ts,
            str(m.get("at") or "")[:40],
            1 if m.get("mine") else 0,
            str(m.get("sender_id") or "")[:200],
            str(m.get("sender") or "")[:120],
            str(m.get("reply_to") or "")[:300],
            1 if m.get("sys") else 0,
            1 if m.get("deleted") else 0,
            1 if history.is_shaped_snap(m) else 0,
        ))
    if not rows:
        return
    mids = [r[1] for r in rows]
    existing: dict[str, tuple] = {}
    with store._lock:
        d = _db()
        for i in range(0, len(mids), 400):
            part = mids[i:i + 400]
            for r in d.execute(
                f"SELECT id, ts, mine, reply_to, sys, deleted, snap FROM chat_msgs WHERE chat=? AND id IN ({','.join('?' * len(part))})",
                [chat_id, *part],
            ).fetchall():
                existing[r[0]] = (r[1], r[2], r[3], r[4], r[5], r[6])
    changed = [r for r in rows if existing.get(r[1]) != (r[2], r[4], r[7], r[8], r[9], r[10])]
    if not changed:
        return
    _upsert_rows(changed)
    changed_real = [r for r in changed if r[8] == 0 and r[9] == 0 and r[10] == 0]
    if changed_real:
        mark_dirty(chat_id)
    else:
        touch_known_at(chat_id, max(r[2] for r in changed))


def _raw_to_rows(chat_id: str, raw_items: list[dict]) -> list[tuple]:
    rows = []
    for m in raw_items:
        if not isinstance(m, dict) or (m.get("type") or "").upper() == "REACTION":
            continue
        mid = m.get("id")
        at = m.get("timestamp") or ""
        ts = _ts(at)
        if not mid or ts <= 0:
            continue
        rows.append((
            chat_id,
            str(mid),
            ts,
            str(at)[:40],
            1 if m.get("isSender") else 0,
            str(m.get("senderID") or "")[:200],
            str(m.get("senderName") or "")[:120],
            str(m.get("linkedMessageID") or "")[:300],
            1 if api.is_system(m) else 0,
            1 if m.get("isDeleted") else 0,
            1 if api.is_snap(m) else 0,
        ))
    return rows


def compute(rows: list[tuple], members: list[str]) -> dict:
    """Statistiken aus chronologischen Zeilen `(chat, id, ts, at, mine, sender_id, sender, reply_to)` in Rust berechnen."""
    out, _ = stats_rs.compute(members=members, msg_rows=rows)
    return out


def _compute_for_members(members: list[str]) -> tuple[dict, bytes]:
    """Lädt Rohzeilen aus `kept_msgs` + `chat_msgs` und lässt Rust filtern, sortieren und berechnen."""
    if not members:
        return stats_rs.compute(members=[], kept_rows=[], msg_rows=[])
    ph = ",".join("?" * len(members))
    with store._lock:
        kd = keep._db()
        kept_raw = kd.execute(
            f"SELECT data, CASE WHEN sub != '' THEN sub ELSE chat END FROM kept_msgs "
            f"WHERE sub IN ({ph}) OR chat IN ({ph})",
            [*members, *members],
        ).fetchall()
        d = _db()
        legacy_rows = d.execute(
            f"SELECT chat, id, ts, at, mine, sender_id, sender, reply_to FROM chat_msgs "
            f"WHERE sys=0 AND deleted=0 AND snap=0 AND chat IN ({ph})",
            members,
        ).fetchall()
    return stats_rs.compute(members=members, kept_rows=kept_raw, msg_rows=legacy_rows)


async def _acompute(members: list[str]) -> tuple[dict, bytes]:
    """Wie _compute_for_members, aber in einem eigenen Thread – große Verläufe blockieren so nicht den Server."""
    return await asyncio.to_thread(_compute_for_members, members)


def _newest_db_ts(members: list[str]) -> float:
    if not members:
        return 0.0
    ph = ",".join("?" * len(members))
    with store._lock:
        kd = keep._db()
        k_at = kd.execute(
            f"SELECT MAX(at) FROM kept_msgs WHERE sub IN ({ph}) OR (sub='' AND chat IN ({ph}))",
            [*members, *members],
        ).fetchone()[0]
        d = _db()
        c_ts = d.execute(
            f"SELECT MAX(ts) FROM chat_msgs WHERE chat IN ({ph})",
            members,
        ).fetchone()[0]
        ks_ts = kd.execute(f"SELECT MAX(newest_ts) FROM keep_sync WHERE chat IN ({ph})", members).fetchone()[0]
        cs_ts = d.execute(f"SELECT MAX(newest_ts) FROM chat_stats_sync WHERE chat IN ({ph})", members).fetchone()[0]
    return max(_ts(k_at), float(c_ts or 0.0), float(ks_ts or 0.0), float(cs_ts or 0.0))


def _sync_state(chat_id: str, members: list[str]) -> dict:
    if not members:
        return {"complete": True, "syncing": False, "pages": 0, "error": ""}
    k_state = keep.sync_state(members, extra_ids=[chat_id])
    use_keep = (bool(push.prefs().get("auto_keep", False)) and not keep.is_skipped(chat_id, members)) or keep.is_kept(chat_id, members)
    with store._lock:
        d = _db()
        rows = {
            r[0]: {"complete": bool(r[1]), "oldest_cursor": r[2] or "", "synced_at": r[3] or 0.0, "pages": r[4] or 0}
            for r in d.execute(
                f"SELECT chat, complete, oldest_cursor, synced_at, pages FROM chat_stats_sync "
                f"WHERE chat IN ({','.join('?' * len(members))})",
                members,
            ).fetchall()
        }
    s_complete = all(rows.get(m, {}).get("complete", False) for m in members)
    s_syncing = any(m in _jobs and not _jobs[m].get("done") and not _jobs[m]["task"].done() for m in members)
    s_pages = sum(max(rows.get(m, {}).get("pages", 0), _jobs.get(m, {}).get("pages", 0)) for m in members)
    s_error = next((_jobs[m]["error"] for m in members if _jobs.get(m, {}).get("error")), "")

    if k_state["syncing"] or (use_keep and not s_syncing):
        return {
            "complete": k_state["complete"] or s_complete,
            "syncing": k_state["syncing"] or s_syncing,
            "pages": max(k_state["pages"], s_pages),
            "error": k_state["error"] or s_error,
        }
    return {
        "complete": k_state["complete"] or s_complete,
        "syncing": s_syncing or k_state["syncing"],
        "pages": max(s_pages, k_state["pages"]),
        "error": s_error or k_state["error"],
    }


def _cache_get(key: str) -> dict | None:
    with store._lock:
        r = _db().execute(
            "SELECT data, raw, last_at, last_ts, known_at_ts, members, dirty, computed_at FROM chat_stats_cache WHERE chat=?",
            (key,),
        ).fetchone()
    if not r:
        return None
    try:
        data = json.loads(r[0])
    except ValueError:
        return None
    if not isinstance(data, dict):
        return None
    return {
        "data": data,
        "raw": bytes(r[1] or b""),
        "last_at": r[2] or "",
        "last_ts": float(r[3] or 0.0),
        "known_at_ts": float(r[4] or 0.0),
        "members": r[5] or "",
        "dirty": bool(r[6]),
        "computed_at": float(r[7] or 0.0),
    }


def _cache_put(
    key: str,
    data: dict,
    *,
    raw_blob: bytes = b"",
    last_at: str,
    last_ts: float,
    known_at_ts: float,
    members: str,
    dirty: bool = False,
) -> None:
    raw_json = json.dumps(data, ensure_ascii=False)
    with store._lock:
        d = _db()
        d.execute(
            """INSERT INTO chat_stats_cache (chat, data, raw, last_at, last_ts, known_at_ts, members, dirty, computed_at)
               VALUES (?,?,?,?,?,?,?,?,?)
               ON CONFLICT (chat) DO UPDATE SET
                 data=excluded.data, raw=excluded.raw, last_at=excluded.last_at, last_ts=excluded.last_ts,
                 known_at_ts=MAX(chat_stats_cache.known_at_ts, excluded.known_at_ts),
                 members=excluded.members, dirty=excluded.dirty, computed_at=excluded.computed_at""",
            (key, raw_json, raw_blob, last_at[:40], last_ts, known_at_ts, members, 1 if dirty else 0, time.time()),
        )
        d.commit()


async def refresh_if_complete(cid: str) -> None:
    """Nach Abschluss eines Hintergrund-Abgleichs den gespeicherten Cache sofort aktualisieren (nur falls nötig)."""
    if not cid or cid == "ida" or cid.startswith(("untis:", "kept:")):
        return
    target = store.group_of(cid) or cid
    members = _members_for(target)
    if not members:
        return
    st = _sync_state(target, members)
    if not st["complete"] or st["syncing"]:
        return
    members_sig = ",".join(sorted(members))
    cached = _cache_get(target)
    newest_db = _newest_db_ts(members)
    if cached and not cached["dirty"] and cached["members"] == members_sig and cached["raw"]:
        if newest_db > cached["known_at_ts"] + 0.001:
            touch_known_at(target, newest_db)
        return
    out, raw_blob = await _acompute(members)
    last_at = out.get("last_at") or ""
    last_ts = _ts(last_at)
    known_at = max(last_ts, newest_db)
    _cache_put(
        target,
        out,
        raw_blob=raw_blob,
        last_at=last_at,
        last_ts=last_ts,
        known_at_ts=known_at,
        members=members_sig,
        dirty=False,
    )
    invalidate_overview()


def _save_sync(cid: str, *, complete: bool, oldest_cursor: str, pages: int) -> None:
    with store._lock:
        d = _db()
        mm = d.execute("SELECT MIN(ts), MAX(ts) FROM chat_msgs WHERE chat=?", (cid,)).fetchone()
        d.execute(
            """INSERT INTO chat_stats_sync (chat, complete, oldest_cursor, oldest_ts, newest_ts, synced_at, pages)
               VALUES (?,?,?,?,?,?,?)
               ON CONFLICT (chat) DO UPDATE SET
                 complete=excluded.complete, oldest_cursor=excluded.oldest_cursor,
                 oldest_ts=excluded.oldest_ts, newest_ts=excluded.newest_ts,
                 synced_at=excluded.synced_at, pages=excluded.pages""",
            (cid, 1 if complete else 0, oldest_cursor, mm[0] or 0.0, mm[1] or 0.0, time.time(), pages),
        )
        d.commit()


async def _sync_member(cid: str, job: dict) -> None:
    try:
        sem = _bg_sem if job.get("bg") else _sync_sem
        async with sem:
            with store._lock:
                d = _db()
                st = d.execute("SELECT complete, oldest_cursor, pages FROM chat_stats_sync WHERE chat=?", (cid,)).fetchone()
                known = {r[0] for r in d.execute("SELECT id FROM chat_msgs WHERE chat=?", (cid,)).fetchall()}
            was_complete = bool(st and st[0]) and bool(known)
            saved_cursor = (st[1] or "") if st else ""
            pages = int(st[2] or 0) if st else 0
            job["pages"] = pages

            buf: list[tuple] = []
            buf_has_real = False

            def take(raw: list[dict], seen: set[str]) -> list[str]:
                nonlocal buf_has_real
                new_rows = [r for r in _raw_to_rows(cid, raw) if r[1] not in seen]
                for r in new_rows:
                    seen.add(r[1])
                    if r[1] not in known and r[8] == 0 and r[9] == 0 and r[10] == 0:
                        buf_has_real = True
                buf.extend(new_rows)
                return [r[1] for r in new_rows]

            def flush(complete: bool, cursor: str, n_pages: int) -> None:
                nonlocal buf_has_real
                if buf:
                    max_ts = max(r[2] for r in buf)
                    _upsert_rows(buf)
                    buf.clear()
                    if buf_has_real:
                        mark_dirty(cid)
                    else:
                        touch_known_at(cid, max_ts)
                    buf_has_real = False
                _save_sync(cid, complete=complete, oldest_cursor=cursor, pages=n_pages)

            await history.sync_pages(lambda cur: api.fetch_messages(cid, cur, "before", with_snaps=False), known=known,
                                     was_complete=was_complete, saved_cursor=saved_cursor, pages=pages, job=job,
                                     take=take, flush=flush, pause=0.03 if job.get("bg") else 0.01)
    except asyncio.CancelledError:
        return
    except Exception as e:  # noqa: BLE001
        detail = getattr(e, "detail", None)
        status = getattr(e, "status_code", None)
        job["error"] = "Chat nicht mehr in Beeper" if status == 404 else (str(detail) if detail else str(e)[:200])
        log.info("Statistik-Abgleich %s: %s", cid, job["error"])
    finally:
        job["done"] = True
        try:
            await refresh_if_complete(cid)
        except Exception as e:  # noqa: BLE001
            log.info("Statistik-Cache %s: %s", cid, e)


def _start_sync(members: list[str], force: bool = False, bypass_stale: bool = False, bg: bool = False) -> None:
    now = time.time()
    with store._lock:
        d = _db()
        states = {
            r[0]: (bool(r[1]), float(r[2] or 0.0))
            for r in d.execute(
                f"SELECT chat, complete, synced_at FROM chat_stats_sync WHERE chat IN ({','.join('?' * len(members))})",
                members,
            ).fetchall()
        }
    for cid in members:
        if cid == "ida" or cid.startswith(("untis:", "kept:")):
            continue
        cur_job = _jobs.get(cid)
        if cur_job and not cur_job.get("done") and not cur_job["task"].done():
            continue
        complete, synced_at = states.get(cid, (False, 0.0))
        if not force and not bypass_stale and complete and (now - synced_at) < SYNC_STALE_S:
            continue
        job = {"pages": 0, "error": "", "done": False, "bg": bg}
        job["task"] = asyncio.create_task(_sync_member(cid, job))
        _jobs[cid] = job


def _needs_initial_sync(target: str, members: list[str]) -> bool:
    if not members:
        return False
    st = _sync_state(target, members)
    if st["syncing"]:
        return False
    if not st["complete"]:
        return True
    cached = _cache_get(target)
    # Nur fehlende Ergebnisse vorberechnen. „dirty“ (neue Nachricht) rechnet erst beim Öffnen neu – sonst liefe bei jedem
    # aktiven Chat ständig eine komplette Neuberechnung im Hintergrund.
    return not cached or not cached["raw"]


async def _bg_worker() -> None:
    while _bg_pending:
        uid = _bg_pending.pop(0)
        if not uid or uid == "ida" or uid.startswith(("untis:", "kept:")):
            continue
        members = _members_for(uid)
        if not members or not _needs_initial_sync(uid, members):
            continue
        st = _sync_state(uid, members)
        if not st["complete"]:
            if (push.prefs().get("auto_keep", False) and not keep.is_skipped(uid, members)) or keep.is_kept(uid, members):
                keep.start_sync(uid, force=False, auto=True)
            else:
                _start_sync(members, force=False, bg=True)
            # Warten bis diese Einheit fertig ist, bevor der nächste Chat startet (schont Beeper & CPU)
            for m in members:
                j = _jobs.get(m)
                if j and not j.get("done") and j.get("task"):
                    try:
                        await j["task"]
                    except Exception:  # noqa: BLE001
                        pass
        else:
            await refresh_if_complete(uid)
        await asyncio.sleep(0.1)


def auto_schedule(chat_ids: list[str]) -> None:
    """Plant noch nicht vollständig erfasste Chats einmalig für den sanften Hintergrund-Abgleich ein."""
    global _bg_task
    targets = list(dict.fromkeys(
        store.group_of(x) or x
        for x in chat_ids
        if x and x != "ida" and not x.startswith(("untis:", "kept:"))
    ))
    _known_units.update(targets)
    if not targets:
        return
    with store._lock:
        d = _db()
        done_sync = {r[0] for r in d.execute("SELECT chat FROM chat_stats_sync WHERE complete=1").fetchall()}
        done_cache = {r[0] for r in d.execute("SELECT chat FROM chat_stats_cache WHERE length(raw) > 0").fetchall()}
        k_done = {r[0] for r in keep._db().execute("SELECT chat FROM keep_sync WHERE complete=1").fetchall()}
    all_done = done_sync | k_done
    for t in targets:
        members = _members_for(t)
        if not members:
            continue
        if all(m in all_done for m in members) and t in done_cache:
            continue
        if t not in _bg_pending:
            _bg_pending.append(t)
    if _bg_pending and (_bg_task is None or _bg_task.done()):
        _bg_task = asyncio.create_task(_bg_worker())


async def startup_loop() -> None:
    """Einmaliger sanfter Hintergrund-Abgleich aller noch nicht erfassten Chats nach Serverstart."""
    if get_settings().archive_poll_s <= 0:
        return
    try:
        await asyncio.sleep(5)
        extra = await _discover_chats(force=True)
        units = _all_known_units(extra)
        auto_schedule([u for u, _ in units])
    except asyncio.CancelledError:
        return
    except Exception as e:  # noqa: BLE001
        log.warning("Statistik-Erstscan: %s", e)


async def _kept_stats(orig_id: str) -> dict:
    return await asyncio.to_thread(_kept_stats_sync, orig_id)


def _kept_stats_sync(orig_id: str) -> dict:
    cache_key = f"kept:{orig_id}"
    cached = _cache_get(cache_key)
    sync_info = {"complete": True, "syncing": False, "pages": 0, "error": ""}
    if cached and not cached["dirty"] and cached["raw"]:
        return {**cached["data"], "enabled": True, "sync": sync_info}
    with store._lock:
        raw_rows = keep._db().execute(
            "SELECT data, CASE WHEN sub != '' THEN sub ELSE chat END FROM kept_msgs WHERE chat=?",
            (orig_id,),
        ).fetchall()
    # Mitglieder-Reihenfolge aus den tatsächlich vorhandenen Teil-Chats bestimmen
    mems: list[str] = []
    for raw_json, sub in raw_rows:
        s = sub or orig_id
        if s not in mems:
            mems.append(s)
    out, raw_blob = stats_rs.compute(members=mems or [orig_id], kept_rows=raw_rows)
    last_at = out.get("last_at") or ""
    last_ts = _ts(last_at)
    _cache_put(
        cache_key,
        out,
        raw_blob=raw_blob,
        last_at=last_at,
        last_ts=last_ts,
        known_at_ts=last_ts,
        members=",".join(sorted(mems or [orig_id])),
        dirty=False,
    )
    out["enabled"] = True
    out["sync"] = sync_info
    return out


def _meta_map() -> dict[str, dict]:
    """Lokale Metadaten (Titel, Netzwerk) aus Cache/DB ohne Netzwerkabfragen."""
    out: dict[str, dict] = {}
    snap = (api._snap.get("out") or {}).get("items") or []
    for c in snap:
        cid = str(c.get("id") or "")
        if cid:
            out[cid] = {"title": c.get("title") or "Chat", "network": c.get("network") or ""}
        for m in c.get("merged") or []:
            mid = str(m.get("id") or "")
            if mid:
                out.setdefault(mid, {"title": m.get("title") or c.get("title") or "Chat", "network": m.get("network") or c.get("network") or ""})
    for k in keep.kept_list():
        orig = k.get("orig") or ""
        if orig:
            out.setdefault(orig, {"title": k.get("title") or "Chat", "network": k.get("network") or ""})
    metas = store.metas()
    names = store.chat_names()
    for gid, mems in store.groups().items():
        gname = (metas.get(gid) or {}).get("name") or ""
        first_t = next((m.get("title") for m in mems if m.get("title")), "")
        nets = "|".join(dict.fromkeys(m.get("network") for m in mems if m.get("network")))
        out[gid] = {"title": gname or first_t or "Chat", "network": nets}
        for m in mems:
            mid = m.get("id") or ""
            if mid:
                out[mid] = {"title": names.get(mid) or m.get("title") or gname or "Chat", "network": m.get("network") or ""}
    for cid, cname in names.items():
        if cname and cid not in store.groups():
            cur = out.get(cid) or {"title": "Chat", "network": ""}
            out[cid] = {**cur, "title": cname}
    return out


def _all_known_units(extra_ids: list[str] | None = None) -> list[tuple[str, list[str]]]:
    """Alle bekannten Chat-Einheiten (Gruppen + Einzelchats + gesicherte Chats)."""
    groups = store.groups()
    cands: list[str] = list(_known_units)
    for c in ((api._snap.get("out") or {}).get("items") or []):
        cid = str(c.get("id") or "")
        if cid:
            cands.append(cid)
    for gid in groups:
        cands.append(gid)
    for k in keep.kept_list():
        orig = k.get("orig") or ""
        if orig:
            cands.append(orig)
    with store._lock:
        d = _db()
        for (cid,) in d.execute("SELECT DISTINCT chat FROM chat_msgs").fetchall():
            cands.append(cid)
        for (cid,) in d.execute("SELECT chat FROM chat_stats_sync").fetchall():
            cands.append(cid)
        for (cid,) in d.execute("SELECT chat FROM chat_stats_cache WHERE chat!='__overview__'").fetchall():
            cands.append(cid[len("kept:"):] if cid.startswith("kept:") else cid)
        for (cid,) in keep._db().execute("SELECT DISTINCT sub FROM kept_msgs WHERE sub!=''").fetchall():
            cands.append(cid)
    if extra_ids:
        cands.extend(extra_ids)

    units: list[tuple[str, list[str]]] = []
    seen: set[str] = set()
    for raw_id in cands:
        if not raw_id or raw_id == "ida" or raw_id.startswith(("untis:", "kept:")):
            continue
        grp = store.group_of(raw_id) or raw_id
        if grp in seen:
            continue
        seen.add(grp)
        mems = _members_for(grp)
        if mems:
            units.append((grp, mems))
    return units


async def _discover_chats(force: bool = False) -> list[str]:
    global _last_discover
    now = time.time()
    if not force and (now - _last_discover) < DISCOVER_TTL_S:
        return []
    _last_discover = now
    chats = await api.rest_chats_safe()
    ids = [str(c["id"]) for c in chats if c.get("id") and c["id"] != "ida" and not str(c["id"]).startswith(("untis:", "kept:"))]
    _known_units.update(ids)
    return ids


class EnableBody(BaseModel):
    enabled: bool


@router.get("/stats/enabled")
async def list_enabled():
    """Kompatibilitäts-Endpunkt: liefert alle bekannten Chat-IDs (Statistiken sind automatisch für alle an)."""
    return {"items": [u for u, _ in _all_known_units()]}


@router.put("/chats/{chat_id}/stats/enabled")
async def chat_stats_enable(chat_id: str, body: EnableBody):
    """Kompatibilitäts-Endpunkt: Statistiken laufen automatisch für alle Chats."""
    api.check_ids(chat_id)
    if chat_id == "ida" or chat_id.startswith("untis:"):
        return {"supported": False}
    return await chat_stats(chat_id, sync=True)


@router.get("/stats/overview")
async def stats_overview(sync: bool = False):
    """Gesamt-Statistiken über alle Chats – in Rust aggregiert und in chats.db zwischengespeichert."""
    extra: list[str] = []
    if sync or get_settings().archive_poll_s > 0:
        extra = await _discover_chats(force=sync)
        if extra:
            auto_schedule(extra)

    units = _all_known_units(extra)
    if sync or get_settings().archive_poll_s > 0:
        auto_schedule([u for u, _ in units])

    if not units:
        return {
            "chats": 0,
            "total_chats": 0,
            "enabled": [],
            "syncing": False,
            "total": 0,
            "mine": 0,
            "other": 0,
            "mine_pct": 0.0,
            "other_pct": 0.0,
            "reply_mine": None,
            "reply_other": None,
            "starters": {"mine": 0, "other": 0, "total": 0, "mine_pct": 0.0, "other_pct": 0.0, "gap_hours": CONVO_GAP_S // 3600},
            "by_network": [],
            "chat_list": [],
            "first_at": "",
            "last_at": "",
        }

    unit_sig = ",".join(sorted(f"{u}:{','.join(sorted(mems))}" for u, mems in units))
    bg_running = bool(_bg_pending) or (_bg_task is not None and not _bg_task.done())
    syncing = bg_running or any(_sync_state(u, mems)["syncing"] for u, mems in units)

    cached_ov = _cache_get("__overview__")
    if cached_ov and not cached_ov["dirty"] and cached_ov["members"] == unit_sig and not syncing:
        return {**cached_ov["data"], "enabled": [u for u, _ in units], "total_chats": len(units), "syncing": False}
    # Während des (evtl. stundenlangen) Erstabgleichs nicht bei jeder Abfrage alles neu rechnen
    if cached_ov and syncing and not sync and time.time() - cached_ov["computed_at"] < OVERVIEW_SYNC_TTL_S:
        return {**cached_ov["data"], "enabled": [u for u, _ in units], "total_chats": len(units), "syncing": True}

    meta = _meta_map()
    with store._lock:
        d = _db()
        cache_rows = {
            r[0]: (bytes(r[1] or b""), bool(r[2]), r[3] or "")
            for r in d.execute("SELECT chat, raw, dirty, members FROM chat_stats_cache WHERE chat!='__overview__'").fetchall()
        }

    rust_units: list[dict] = []
    for uid, mems in units:
        m_sig = ",".join(sorted(mems))
        hit = cache_rows.get(uid) or cache_rows.get(f"kept:{uid}")
        raw_blob = b""
        if hit and not hit[1] and hit[0] and (hit[2] == m_sig or f"kept:{uid}" in cache_rows):
            raw_blob = hit[0]
        else:
            out, raw_blob = await _acompute(mems)
            if out.get("total", 0) > 0:
                st_u = _sync_state(uid, mems)
                if st_u["complete"] and not st_u["syncing"]:
                    last_at = out.get("last_at") or ""
                    last_ts = _ts(last_at)
                    _cache_put(
                        uid,
                        out,
                        raw_blob=raw_blob,
                        last_at=last_at,
                        last_ts=last_ts,
                        known_at_ts=max(last_ts, _newest_db_ts(mems)),
                        members=m_sig,
                        dirty=False,
                    )
            else:
                raw_blob = b""
        if not raw_blob:
            continue
        uinfo = meta.get(uid) or {}
        sub_nets = {
            sub: org.net_key((meta.get(sub) or {}).get("network") or uinfo.get("network") or "") or "chat"
            for sub in mems
        }
        rust_units.append({
            "id": uid,
            "title": uinfo.get("title") or "Chat",
            "network": uinfo.get("network") or "",
            "sub_nets": sub_nets,
            "raw": raw_blob,
        })

    out = await asyncio.to_thread(stats_rs.overview, rust_units)
    # Während des Abgleichs als „dirty“ merken: dann gilt das Ergebnis nur OVERVIEW_SYNC_TTL_S lang
    _cache_put(
        "__overview__",
        out,
        raw_blob=b"",
        last_at=out.get("last_at") or "",
        last_ts=_ts(out.get("last_at")),
        known_at_ts=_ts(out.get("last_at")),
        members=unit_sig,
        dirty=syncing,
    )
    return {**out, "enabled": [u for u, _ in units], "total_chats": len(units), "syncing": syncing}


@router.get("/chats/{chat_id}/stats")
async def chat_stats(chat_id: str, sync: bool = False, at: str = ""):
    """Gespeicherte Chat-Statistiken (Antwortzeit, Anteil, Gesprächsanfänge) – automatisch für alle Chats."""
    api.check_ids(chat_id)
    if chat_id == "ida" or chat_id.startswith("untis:"):
        return {"supported": False}
    if chat_id.startswith("kept:"):
        return await _kept_stats(chat_id[len("kept:"):])
    members = _members_for(chat_id)
    if not members:
        return {"supported": False}

    cache_key = store.group_of(chat_id) or chat_id
    members_sig = ",".join(sorted(members))
    st_sync = _sync_state(chat_id, members)
    at_ts = _ts(at)

    cached = _cache_get(cache_key)
    if (
        cached
        and not cached["dirty"]
        and cached["members"] == members_sig
        and cached["raw"]
        and st_sync["complete"]
        and not st_sync["syncing"]
        and (at_ts <= 0 or at_ts <= cached["known_at_ts"] + 0.001)
    ):
        return {**cached["data"], "enabled": True, "sync": st_sync}

    newest_db = _newest_db_ts(members)
    if sync and (not st_sync["complete"] or at_ts > newest_db + 0.001):
        bypass = at_ts > newest_db + 0.001
        if (push.prefs().get("auto_keep", False) and not keep.is_skipped(chat_id, members)) or keep.is_kept(chat_id, members):
            keep.start_sync(chat_id, force=False, bypass_stale=bypass)
        else:
            _start_sync(members, force=False, bypass_stale=bypass)
        st_sync = _sync_state(chat_id, members)

    # Falls nicht dirty und Cache gültig (z. B. nur at > known_at_ts während Sync läuft), Cache direkt zurückgeben
    if cached and not cached["dirty"] and cached["members"] == members_sig and cached["raw"] and st_sync["syncing"]:
        return {**cached["data"], "enabled": True, "sync": st_sync}

    out, raw_blob = await _acompute(members)
    last_at = out.get("last_at") or ""
    last_ts = _ts(last_at)
    known_at = max(newest_db, last_ts, at_ts if (st_sync["complete"] and not st_sync["syncing"]) else 0.0)
    if st_sync["complete"] and not st_sync["syncing"]:
        _cache_put(
            cache_key,
            out,
            raw_blob=raw_blob,
            last_at=last_at,
            last_ts=last_ts,
            known_at_ts=known_at,
            members=members_sig,
            dirty=False,
        )
        invalidate_overview()
    out["enabled"] = True
    out["sync"] = st_sync
    return out


@router.post("/chats/{chat_id}/stats/sync")
async def chat_stats_sync(chat_id: str):
    """Kompletten Verlauf eines Chats (oder einer Zusammenführung) für Sicherung & Statistiken nachladen."""
    api.check_ids(chat_id)
    if chat_id == "ida" or chat_id.startswith("untis:"):
        return {"supported": False}
    if chat_id.startswith("kept:"):
        mark_dirty(chat_id)
        return await _kept_stats(chat_id[len("kept:"):])
    members = _members_for(chat_id)
    if not members:
        return {"supported": False}
    mark_dirty(chat_id)
    if push.prefs().get("auto_keep", False) or keep.is_kept(chat_id, members):
        keep.unskip(chat_id, members)
        keep.start_sync(chat_id, force=True)
    else:
        _start_sync(members, force=True)
    out, _ = await _acompute(members)
    out["enabled"] = True
    out["sync"] = _sync_state(chat_id, members)
    return out
