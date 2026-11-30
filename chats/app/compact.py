"""Platz sparen in chats.db, verlustfrei: Bilder, Videos und Sprachnachrichten sind schon komprimiert, ein Packer bringt dort nichts.
Was wirklich Platz frisst, sind gleiche Dateien, die mehrfach gesichert sind (weitergeleitet, in mehreren Chats). store.save_file legt
neue Dateien darum nur einmal ab; hier wird der Altbestand nach und nach im Hintergrund nachgezogen (store.dedupe_files).

Gelöschte Daten lassen nur Lücken in der Datei. Einmal nachts (3–5 Uhr) wird die Datenbank darum mit VACUUM neu geschrieben und dabei
auf auto_vacuum=INCREMENTAL umgestellt; danach gibt incremental_vacuum frei gewordenen Platz in kleinen Schritten zurück, ohne
den Dienst lange aufzuhalten."""
import asyncio
import logging
import time
from datetime import datetime
from zoneinfo import ZoneInfo

from . import store

log = logging.getLogger("ida.chats.compact")

BATCH = 10                      # Dateien je Durchgang (höchstens 10 × 25 MB lesen, dann ist das Schloss wieder frei)
PAUSE_S = 0.5                   # Pause zwischen zwei Durchgängen: der Server ist sonst schon gut beschäftigt
VACUUM_MIN = 100 * 1024 * 1024  # erst ab so viel freiem Platz in der Datei lohnt das Neuschreiben
STEP_PAGES = 2000               # incremental_vacuum: Seiten je Schritt
TZ = ZoneInfo("Europe/Berlin")


def _free_bytes() -> int:
    with store._lock:
        d = store.db()
        return int(d.execute("PRAGMA freelist_count").fetchone()[0]) * int(d.execute("PRAGMA page_size").fetchone()[0])


def _vacuum() -> None:
    with store._lock:
        d = store.db()
        d.commit()
        t = time.monotonic()
        d.execute("PRAGMA auto_vacuum=INCREMENTAL")   # gilt erst nach dem VACUUM
        d.execute("VACUUM")
        log.info("chats.db neu geschrieben (VACUUM) in %.0f s", time.monotonic() - t)


def _incremental() -> int:
    with store._lock:
        d = store.db()
        if int(d.execute("PRAGMA auto_vacuum").fetchone()[0]) != 2:
            return -1
        d.execute(f"PRAGMA incremental_vacuum({STEP_PAGES})")
        d.commit()
        return int(d.execute("PRAGMA freelist_count").fetchone()[0])


async def loop() -> None:
    await asyncio.sleep(30)   # erst nach dem Start, wenn alles läuft
    done = 0
    try:
        t = time.monotonic()
        await asyncio.to_thread(store.index_files)   # beim ersten Mal: liest einmal alle Dateien
        if time.monotonic() - t > 5:
            log.info("Index für gleiche Dateien angelegt in %.0f s", time.monotonic() - t)
        while (n := await asyncio.to_thread(store.dedupe_files, BATCH)):
            done += n
            await asyncio.sleep(PAUSE_S)
        if done:
            log.info("Gleiche Dateien zusammengelegt: %d Dateien geprüft", done)
    except Exception as e:  # noqa: BLE001 – Platz sparen darf den Dienst nie stören
        log.warning("Dateien zusammenlegen: %s", e)
    while True:
        try:
            free = await asyncio.to_thread(_free_bytes)
            if free >= VACUUM_MIN:
                left = await asyncio.to_thread(_incremental)
                if left < 0 and 3 <= datetime.now(TZ).hour < 5:
                    log.info("chats.db: %.0f MB frei in der Datei, schreibe sie neu", free / 1e6)
                    await asyncio.to_thread(_vacuum)
                while left > 0:   # schon umgestellt: in kleinen Schritten zurückgeben
                    await asyncio.sleep(PAUSE_S)
                    left = await asyncio.to_thread(_incremental)
        except Exception as e:  # noqa: BLE001
            log.warning("chats.db verkleinern: %s", e)
        await asyncio.sleep(1800)
