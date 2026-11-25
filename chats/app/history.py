"""Gemeinsame Bausteine für Sicherung (keep.py) und Statistik (stats.py): Verlauf seitenweise nachladen, Zeiten lesen, Snaps erkennen."""
import asyncio
from collections.abc import Awaitable, Callable
from datetime import datetime

MAX_PAGES = 2000   # Schutz vor endlosen Seiten je Teil-Chat
SAVE_EVERY = 5     # alle N Seiten zwischenspeichern, damit Abbrüche/Neustarts den Fortschritt behalten


def ts(iso: str | None) -> float:
    """ISO-Zeit (auch mit „Z“) als Unix-Zeit; 0 wenn leer oder unlesbar."""
    if not iso:
        return 0.0
    try:
        return datetime.fromisoformat(str(iso).replace("Z", "+00:00")).timestamp()
    except ValueError:
        return 0.0


def is_shaped_snap(m: dict) -> bool:
    """Snap/Hinweis an einer geformten Nachricht (api.message / kept_msgs) – zählt nicht in Statistiken und nicht als Aktivität."""
    if not isinstance(m, dict):
        return False
    if m.get("snap"):
        return True
    t = (m.get("type") or "").upper()
    if t == "NOTICE":
        return True
    if t not in ("IMAGE", "VIDEO") or (m.get("text") or "").strip():
        return False
    return all((f.get("name") or "").upper().startswith("SNAP-") for f in m.get("files") or [] if isinstance(f, dict))


def _raw(resp: dict) -> list[dict]:
    return [m for m in resp.get("items") or [] if isinstance(m, dict) and (m.get("type") or "").upper() != "REACTION"]


async def sync_pages(
    fetch: Callable[[str], Awaitable[dict]],
    *,
    known: set[str],
    was_complete: bool,
    saved_cursor: str,
    pages: int,
    job: dict,
    take: Callable[[list[dict], set[str]], list[str]],
    flush: Callable[[bool, str, int], None],
    pause: float = 0.02,
) -> None:
    """Fehlende Nachrichten eines Teil-Chats nachladen.

    1. Vom neuesten Stand zurück, bis bekannte Nachrichten überlappen oder Beeper keine älteren mehr hat.
    2. Ist der Chat noch nicht komplett: ab dem gemerkten Cursor (sonst ab dort, wo Schritt 1 aufhörte) weiter zurück.

    `take(raw, seen)` übernimmt die neuen Nachrichten einer Seite in den Puffer des Aufrufers und gibt ihre IDs zurück
    (`seen` = in diesem Lauf schon gesehen). `flush(complete, cursor, pages)` speichert Puffer und Stand."""
    seen: set[str] = set()

    async def page(cur: str) -> tuple[list[dict], str, bool]:
        nonlocal pages
        resp = await fetch(cur)
        pages += 1
        job["pages"] = pages
        nxt = resp.get("oldestCursor") or ""
        return _raw(resp), nxt, bool(resp.get("hasMore")) and bool(nxt) and nxt != cur

    # Schritt 1
    cur, top_nxt, reached_end, overlapped = "", "", False, False
    while pages < MAX_PAGES:
        raw, nxt, has_more = await page(cur)
        new_ids = take(raw, seen)
        top_nxt = nxt
        if not new_ids or not has_more:
            reached_end = not has_more
            break
        if known and all(i in known for i in new_ids):
            overlapped = True
            break
        cur = nxt
        if pages % SAVE_EVERY == 0:
            flush(was_complete, saved_cursor, pages)
        await asyncio.sleep(pause)
    if reached_end or (was_complete and overlapped):
        flush(True, "", pages)
        return

    # Schritt 2
    cur = saved_cursor or top_nxt
    retried = False
    while cur and pages < MAX_PAGES:
        raw, nxt, has_more = await page(cur)
        if not raw and saved_cursor and cur == saved_cursor and not retried:
            # Gemerkter Cursor gilt nicht mehr (z. B. nach Beeper-Neustart): dort weitermachen, wo Schritt 1 aufhörte
            retried = True
            cur = top_nxt if top_nxt != cur else ""
            continue
        new_ids = take(raw, seen)
        if not new_ids or not has_more:
            flush(not has_more, "" if not has_more else cur, pages)
            return
        cur = nxt
        if pages % SAVE_EVERY == 0:
            flush(False, cur, pages)
        await asyncio.sleep(pause)
    flush(False, cur, pages)
