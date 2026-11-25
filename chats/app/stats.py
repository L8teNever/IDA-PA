"""Chat-Statistiken (Antwortzeiten, Nachrichtenanteil, Gesprächsanfänge) – dauerhaft in chats.db gespeichert.

Jede geladene Seite von Beeper (chat öffnen, hochscrollen, Hintergrund-Abgleich) schreibt leichte Nachrichten-Metadaten (Zeit, Absender,
Antwort-Bezug) in `chat_msgs`. Öffnet man die Profilseite eines Chats, liefert der Dienst sofort den gespeicherten Stand und lädt
bei Bedarf fehlende ältere Seiten im Hintergrund nach, bis der gesamte Verlauf einmal erfasst ist (`chat_stats_sync.complete = 1`).
Danach reichen kurze Nachzügler-Abrufe ab dem neuesten Stand, bis bekannte Nachrichten erreicht sind.

Da pro einzelnem Chat (`chat_id`) gespeichert wird, funktionieren zusammengeführte Chats sofort über alle Apps hinweg – und ändern sich
Gruppen (Zusammenführen, Herausnehmen, toten Chat ersetzen), passen die Statistiken automatisch zum aktuellen Verbund.
"""
import asyncio
import json
import logging
import statistics
import time
from datetime import datetime

from fastapi import APIRouter, HTTPException

from . import api, store

log = logging.getLogger("ida.chats.stats")
router = APIRouter(prefix="/api/v1")

CONVO_GAP_S = 6 * 3600    # Pause ab 6 Stunden ohne Nachricht = neues Gespräch (Gesprächsanfang)
MAX_REPLY_S = 48 * 3600   # Obergrenze für sehr langsame Antworten (Fallback, falls es keine < 6 Std. gibt, sowie explizite Zitate)
SYNC_MAX_PAGES = 2000     # Schutz vor endlosen Seiten je Teil-Chat
SYNC_SAVE_EVERY = 5       # alle N Seiten in chats.db sichern, damit Abbrüche/Neustarts den Fortschritt behalten
SYNC_STALE_S = 60         # ab wann ein bereits fertiger Chat beim Öffnen der Profilseite kurz nach neuen Nachrichten schaut

_sync_sem = asyncio.Semaphore(2)
_jobs: dict[str, dict] = {}   # subchat_id -> {task, pages, error}


def _db():
    d = store.db()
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
    return d


def _ts(iso: str | None) -> float:
    if not iso:
        return 0.0
    try:
        return datetime.fromisoformat(str(iso).replace("Z", "+00:00")).timestamp()
    except ValueError:
        return 0.0


def _upsert_rows(rows: list[tuple]) -> None:
    if not rows:
        return
    with store._lock:
        d = _db()
        d.executemany(
            """INSERT INTO chat_msgs (chat, id, ts, at, mine, sender_id, sender, reply_to, sys, deleted)
               VALUES (?,?,?,?,?,?,?,?,?,?)
               ON CONFLICT (chat, id) DO UPDATE SET
                 ts=excluded.ts, at=excluded.at, mine=excluded.mine, sender_id=excluded.sender_id,
                 sender=excluded.sender, reply_to=excluded.reply_to, sys=excluded.sys, deleted=excluded.deleted""",
            rows,
        )
        d.commit()


def record_messages(chat_id: str, items: list[dict]) -> None:
    """Geformte Nachrichten (aus api.shape_messages) leichtgewichtig für Statistiken merken."""
    if not chat_id or chat_id == "ida" or chat_id.startswith(("untis:", "kept:")) or not items:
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
        ))
    _upsert_rows(rows)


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
        ))
    return rows


def _summarize(vals: list[float], slow: bool = False) -> dict | None:
    if not vals:
        return None
    return {
        "avg_s": round(sum(vals) / len(vals)),
        "median_s": round(statistics.median(vals)),
        "n": len(vals),
        "slow": slow,
    }


def compute(rows: list[tuple], members: list[str]) -> dict:
    """Statistiken aus chronologisch sortierten Nachrichten `(chat, id, ts, at, mine, sender_id, sender, reply_to)` berechnen."""
    total = len(rows)
    mine_count = sum(1 for r in rows if r[4])
    other_count = total - mine_count
    mine_pct = round(mine_count / total * 100, 1) if total else 0.0
    other_pct = round(100.0 - mine_pct, 1) if total else 0.0

    by_id = {(r[0], r[1]): r for r in rows}

    starters_mine = 0
    starters_other = 0
    prev_ts: float | None = None

    turn_side: int | None = None
    turn_start = 0.0
    turn_last = 0.0
    deltas_mine: list[float] = []
    deltas_other: list[float] = []
    slow_mine: list[float] = []
    slow_other: list[float] = []

    counts: dict[str, list[int]] = {c: [0, 0] for c in members}   # chat -> [mine, other]

    for r in rows:
        chat, _mid, ts, _at, mine, _sid, _sender, reply_to = r
        pair = counts.setdefault(chat, [0, 0])
        if mine:
            pair[0] += 1
        else:
            pair[1] += 1

        # Gesprächsanfang: erste Nachricht überhaupt oder nach >= 6 Stunden Funkstille
        if prev_ts is None or (ts - prev_ts) >= CONVO_GAP_S:
            if mine:
                starters_mine += 1
            else:
                starters_other += 1
        prev_ts = ts

        # Explizite Antwort auf eine Nachricht der Gegenseite
        explicit_dt: float | None = None
        if reply_to:
            q = by_id.get((chat, reply_to))
            if q and q[4] != mine and 0 <= ts - q[2] <= MAX_REPLY_S:
                explicit_dt = ts - q[2]

        if turn_side is None:
            turn_side, turn_start, turn_last = mine, ts, ts
        elif mine == turn_side:
            if ts - turn_last >= CONVO_GAP_S:
                turn_start = ts
            turn_last = ts
        else:
            dt = ts - turn_start
            gap_since_last = ts - turn_last
            if gap_since_last < CONVO_GAP_S and 0 <= dt <= 12 * 3600:
                (deltas_mine if mine else deltas_other).append(dt)
            elif explicit_dt is not None:
                (deltas_mine if mine else deltas_other).append(explicit_dt)
            elif 0 <= dt <= MAX_REPLY_S:
                (slow_mine if mine else slow_other).append(dt)
            turn_side, turn_start, turn_last = mine, ts, ts

    use_mine = deltas_mine or slow_mine
    use_other = deltas_other or slow_other

    s_total = starters_mine + starters_other
    s_mine_pct = round(starters_mine / s_total * 100, 1) if s_total else 0.0
    s_other_pct = round(100.0 - s_mine_pct, 1) if s_total else 0.0

    by_chat = []
    for c in members:
        mn, on = counts.get(c, [0, 0])
        ct = mn + on
        cmp = round(mn / ct * 100, 1) if ct else 0.0
        by_chat.append({
            "chat": c,
            "total": ct,
            "mine": mn,
            "other": on,
            "mine_pct": cmp,
            "other_pct": round(100.0 - cmp, 1) if ct else 0.0,
            "share_pct": round(ct / total * 100, 1) if total else 0.0,
        })

    return {
        "supported": True,
        "total": total,
        "mine": mine_count,
        "other": other_count,
        "mine_pct": mine_pct,
        "other_pct": other_pct,
        "reply_mine": _summarize(use_mine, slow=not deltas_mine and bool(slow_mine)),
        "reply_other": _summarize(use_other, slow=not deltas_other and bool(slow_other)),
        "starters": {
            "mine": starters_mine,
            "other": starters_other,
            "total": s_total,
            "mine_pct": s_mine_pct,
            "other_pct": s_other_pct,
            "gap_hours": CONVO_GAP_S // 3600,
        },
        "first_at": rows[0][3] if rows else "",
        "last_at": rows[-1][3] if rows else "",
        "by_chat": by_chat,
    }


def _load_rows(members: list[str]) -> list[tuple]:
    if not members:
        return []
    with store._lock:
        d = _db()
        return d.execute(
            f"SELECT chat, id, ts, at, mine, sender_id, sender, reply_to FROM chat_msgs "
            f"WHERE sys=0 AND deleted=0 AND chat IN ({','.join('?' * len(members))}) "
            f"ORDER BY ts ASC, chat ASC, id ASC",
            members,
        ).fetchall()


def _sync_state(members: list[str]) -> dict:
    if not members:
        return {"complete": True, "syncing": False, "pages": 0, "error": ""}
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
    complete = all(rows.get(m, {}).get("complete", False) for m in members)
    syncing = any(m in _jobs and not _jobs[m]["task"].done() for m in members)
    pages = sum(max(rows.get(m, {}).get("pages", 0), _jobs.get(m, {}).get("pages", 0)) for m in members)
    error = next((_jobs[m]["error"] for m in members if _jobs.get(m, {}).get("error")), "")
    return {"complete": complete, "syncing": syncing, "pages": pages, "error": error}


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
        async with _sync_sem:
            with store._lock:
                d = _db()
                st = d.execute("SELECT complete, oldest_cursor, pages FROM chat_stats_sync WHERE chat=?", (cid,)).fetchone()
                known = {r[0] for r in d.execute("SELECT id FROM chat_msgs WHERE chat=?", (cid,)).fetchall()}
            was_complete = bool(st and st[0])
            saved_cursor = (st[1] or "") if st else ""
            pages = int(st[2] or 0) if st else 0
            job["pages"] = pages

            seen_in_run: set[str] = set()
            buf: list[tuple] = []

            def flush(complete: bool, cursor: str) -> None:
                if buf:
                    _upsert_rows(buf)
                    buf.clear()
                _save_sync(cid, complete=complete, oldest_cursor=cursor, pages=pages)

            # Schritt 1: Vom neuesten Stand aus nachholen, bis wir bekannte Nachrichten überlappen oder am Ende sind
            cur = ""
            top_nxt = ""
            reached_end = False
            overlapped = False
            while pages < SYNC_MAX_PAGES:
                d = await api.fetch_messages(cid, cur, "before", with_snaps=False)
                pages += 1
                job["pages"] = pages
                raw = [m for m in d.get("items") or [] if isinstance(m, dict) and (m.get("type") or "").upper() != "REACTION"]
                rows = _raw_to_rows(cid, raw)
                new_rows = [r for r in rows if r[1] not in seen_in_run]
                for r in new_rows:
                    seen_in_run.add(r[1])
                buf.extend(new_rows)

                nxt = d.get("oldestCursor") or ""
                top_nxt = nxt
                has_more = bool(d.get("hasMore")) and bool(nxt) and nxt != cur
                if not new_rows or not has_more:
                    reached_end = not has_more
                    break
                if known and all(r[1] in known for r in new_rows):
                    overlapped = True
                    break
                cur = nxt
                if pages % SYNC_SAVE_EVERY == 0:
                    flush(was_complete, saved_cursor)
                await asyncio.sleep(0.02)

            if was_complete and (overlapped or reached_end):
                flush(True, "")
                return

            if reached_end:
                flush(True, "")
                return

            # Schritt 2: Noch nicht komplett -> ab gespeichertem Cursor (oder dort, wo Schritt 1 aufhörte) weiter zurückgehen
            cur = saved_cursor or top_nxt
            retried_top = False
            while cur and pages < SYNC_MAX_PAGES:
                d = await api.fetch_messages(cid, cur, "before", with_snaps=False)
                pages += 1
                job["pages"] = pages
                raw = [m for m in d.get("items") or [] if isinstance(m, dict) and (m.get("type") or "").upper() != "REACTION"]
                if not raw and cur == saved_cursor and saved_cursor and not retried_top:
                    # Gespeicherter Cursor abgelaufen/ungültig: einmal sauber von oben starten
                    retried_top = True
                    saved_cursor = ""
                    cur = ""
                    seen_in_run.clear()
                    continue
                rows = _raw_to_rows(cid, raw)
                new_rows = [r for r in rows if r[1] not in seen_in_run]
                for r in new_rows:
                    seen_in_run.add(r[1])
                buf.extend(new_rows)

                nxt = d.get("oldestCursor") or ""
                has_more = bool(d.get("hasMore")) and bool(nxt) and nxt != cur
                if not new_rows or not has_more:
                    flush(not has_more, "" if not has_more else cur)
                    return
                cur = nxt
                if pages % SYNC_SAVE_EVERY == 0:
                    flush(False, cur)
                await asyncio.sleep(0.02)

            flush(False, cur)
    except HTTPException as e:
        job["error"] = "Chat nicht mehr in Beeper" if e.status_code == 404 else str(e.detail)
        log.info("Statistik-Abgleich %s: %s", cid, job["error"])
    except Exception as e:  # noqa: BLE001
        job["error"] = str(e)[:200]
        log.warning("Statistik-Abgleich %s fehlgeschlagen: %s", cid, e)


def _start_sync(members: list[str], force: bool = False) -> None:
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
        if cur_job and not cur_job["task"].done():
            continue
        complete, synced_at = states.get(cid, (False, 0.0))
        if not force and complete and (now - synced_at) < SYNC_STALE_S:
            continue
        job = {"pages": 0, "error": ""}
        job["task"] = asyncio.create_task(_sync_member(cid, job))
        _jobs[cid] = job


def _kept_stats(orig_id: str) -> dict:
    from . import keep
    with store._lock:
        raw_rows = keep._db().execute("SELECT data FROM kept_msgs WHERE chat=? ORDER BY at ASC", (orig_id,)).fetchall()
    parsed: list[tuple] = []
    members: list[str] = []
    for (raw,) in raw_rows:
        try:
            m = json.loads(raw)
        except ValueError:
            continue
        if not isinstance(m, dict) or m.get("sys") or m.get("deleted"):
            continue
        ts = _ts(m.get("at"))
        mid = str(m.get("id") or "")
        if ts <= 0 or not mid:
            continue
        sub = str(m.get("chat") or orig_id)
        if sub not in members:
            members.append(sub)
        parsed.append((
            sub,
            mid,
            ts,
            str(m.get("at") or ""),
            1 if m.get("mine") else 0,
            str(m.get("sender_id") or ""),
            str(m.get("sender") or ""),
            str(m.get("reply_to") or ""),
        ))
    parsed.sort(key=lambda r: (r[2], r[0], r[1]))
    out = compute(parsed, members or [orig_id])
    out["sync"] = {"complete": True, "syncing": False, "pages": 0, "error": ""}
    return out


@router.get("/chats/{chat_id}/stats")
async def chat_stats(chat_id: str, sync: bool = False):
    """Gespeicherte Chat-Statistiken (Antwortzeit, Anteil, Gesprächsanfänge). sync=1 stößt fehlende Historie im Hintergrund an."""
    api.check_ids(chat_id)
    if chat_id == "ida" or chat_id.startswith("untis:"):
        return {"supported": False}
    if chat_id.startswith("kept:"):
        return _kept_stats(chat_id[len("kept:"):])
    members = [m for m in (api.group_members(chat_id) or [chat_id]) if m != "ida" and not m.startswith(("untis:", "kept:"))]
    if not members:
        return {"supported": False}
    if sync:
        _start_sync(members, force=False)
    rows = _load_rows(members)
    out = compute(rows, members)
    out["sync"] = _sync_state(members)
    return out


@router.post("/chats/{chat_id}/stats/sync")
async def chat_stats_sync(chat_id: str):
    """Kompletten Verlauf eines Chats (oder aller Chats einer Zusammenführung) für die Statistiken nachladen."""
    api.check_ids(chat_id)
    if chat_id == "ida" or chat_id.startswith("untis:"):
        return {"supported": False}
    if chat_id.startswith("kept:"):
        return _kept_stats(chat_id[len("kept:"):])
    members = [m for m in (api.group_members(chat_id) or [chat_id]) if m != "ida" and not m.startswith(("untis:", "kept:"))]
    if not members:
        return {"supported": False}
    _start_sync(members, force=True)
    rows = _load_rows(members)
    out = compute(rows, members)
    out["sync"] = _sync_state(members)
    return out
