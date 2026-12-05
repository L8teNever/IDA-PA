"""Tests für Chat-Statistiken (Rust-Engine, Automatisch für alle Chats, Snap-Ausschluss, Cache-First, Kept, Übersicht)."""
import time


from ._db import store

API = "/api/v1"


def _clear_stats_state():
    """Statistik-Tabellen und den gesicherten Chat k1 in der chats.db leeren."""
    with store._lock:
        d = store.db()
        for q in ("DELETE FROM chat_msgs", "DELETE FROM chat_stats_sync", "DELETE FROM chat_stats_cache", "DELETE FROM kept WHERE id='k1'",
                  "DELETE FROM kept_msgs WHERE chat='k1'", "DELETE FROM keep_sync WHERE chat='k1'"):
            d.execute(q)
        d.commit()


def _cache_row(cid):
    with store._lock:
        return store.db().execute("SELECT dirty, computed_at, known_at_ts, length(raw) FROM chat_stats_cache WHERE chat=?", (cid,)).fetchone()


# ---------------- Über HTTP + Ersatz-Beeper ----------------
def _wait_done(client, cid, params=None):
    deadline = time.time() + 5
    while True:
        st = client.get(f"{API}/chats/{cid}/stats", params=params or {}).json()
        if (not st["sync"]["syncing"] and st["sync"]["complete"]) or time.time() > deadline:
            return st
        time.sleep(0.03)


def _n_fetch(fake, cid):
    name = "rest_messages" if cid == "1" else f"rest_messages_{cid}"
    return sum(1 for n, _ in fake.calls if n == name)


def test_http_stats_snaps_zaehlen_nicht(client, fake):
    _clear_stats_state()
    snap = {"id": "s_snap_file", "timestamp": "2026-11-12T10:03:00Z", "senderID": "@me:x", "senderName": "me", "isSender": True, "type": "IMAGE",
            "text": "", "attachments": [{"fileName": "SNAP-123.jpg", "mimeType": "image/jpeg"}], "accountID": "snapchat"}
    items = [
        {"id": "s_real2", "timestamp": "2026-11-12T10:05:00Z", "senderID": "@luka:x", "senderName": "Luka", "isSender": False, "type": "TEXT", "text": "Jo bin da", "accountID": "snapchat"},
        snap,
        {"id": "s_notice", "timestamp": "2026-11-12T10:02:00Z", "senderID": "@luka:x", "senderName": "Luka", "isSender": False, "type": "NOTICE", "text": "You started a Snapstreak!", "accountID": "snapchat"},
        {"id": "s_real1", "timestamp": "2026-11-12T10:00:00Z", "senderID": "@me:x", "senderName": "me", "isSender": True, "type": "TEXT", "text": "Kommst du?", "accountID": "snapchat"},
    ]
    fake.chat_msgs["sc1"] = {"items": items, "hasMore": False, "oldestCursor": ""}
    try:
        assert client.get(f"{API}/chats/sc1/stats", params={"sync": "1"}).status_code == 200
        st = _wait_done(client, "sc1")
        assert st["sync"]["complete"] is True
        assert st["total"] == 2 and st["mine"] == 1 and st["other"] == 1
        assert st["reply_other"]["avg_s"] == 300
        row = _cache_row("sc1")
        assert row is not None and row[0] == 0 and row[3] > 0

        # neuer Snap kommt beim Lesen des Verlaufs dazu -> kein dirty, nur known_at_ts rückt vor
        new_snap = {**snap, "id": "s_new_snap", "timestamp": "2026-11-12T10:10:00Z", "isSender": False, "senderID": "@luka:x", "senderName": "Luka"}
        fake.chat_msgs["sc1"] = {"items": [new_snap, *items], "hasMore": False, "oldestCursor": ""}
        assert client.get(f"{API}/chats/sc1/messages").status_code == 200
        after = _cache_row("sc1")
        assert after[0] == 0 and after[1] == row[1]
        assert after[2] >= 1794478200.0 - 0.001  # 2026-11-12T10:10:00Z

        # Snap hochladen (SNAP-*.jpg ohne Text) -> kein dirty
        r = client.post(f"{API}/chats/sc1/upload", data={"text": ""}, files={"file": ("SNAP-999.jpg", b"abc", "image/jpeg")})
        assert r.status_code == 200
        assert _cache_row("sc1")[0] == 0

        # Abfrage bis zum bekannten Stand kommt aus dem Cache, ohne Beeper zu fragen
        n = _n_fetch(fake, "sc1")
        assert client.get(f"{API}/chats/sc1/stats", params={"sync": "1", "at": "2026-11-12T10:10:00Z"}).json()["total"] == 2
        assert _n_fetch(fake, "sc1") == n

        # echtes Foto -> dirty
        r = client.post(f"{API}/chats/sc1/upload", data={"text": ""}, files={"file": ("urlaub.jpg", b"abc", "image/jpeg")})
        assert r.status_code == 200
        assert _cache_row("sc1")[0] == 1
    finally:
        fake.chat_msgs.pop("sc1", None)
        _clear_stats_state()


def test_http_stats_sync(client, fake):
    _clear_stats_state()
    try:
        n = _n_fetch(fake, "1")
        r = client.post(f"{API}/chats/1/stats/sync")
        assert r.status_code == 200
        d = r.json()
        assert d["enabled"] is True and "sync" in d
        st = _wait_done(client, "1")
        assert st["sync"]["complete"] is True and st["total"] == 2
        assert _n_fetch(fake, "1") > n
        # erneut erzwingen: fragt Beeper wieder, auch wenn gerade erst abgeglichen
        n = _n_fetch(fake, "1")
        assert client.post(f"{API}/chats/1/stats/sync").status_code == 200
        _wait_done(client, "1")
        assert _n_fetch(fake, "1") > n
        assert client.post(f"{API}/chats/ida/stats/sync").json() == {"supported": False}
        assert client.post(f"{API}/chats/untis:x/stats/sync").json() == {"supported": False}
    finally:
        _clear_stats_state()
