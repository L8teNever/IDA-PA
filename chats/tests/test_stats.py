"""Tests für Chat-Statistiken (Rust-Engine, Automatisch für alle Chats, Snap-Ausschluss, Cache-First, Kept, Übersicht)."""
import json
import time

import pytest

API = "/api/v1"


def _clear_stats_state():
    from app import keep, stats, store

    with store._lock:
        d = stats._db()
        d.execute("DELETE FROM chat_msgs")
        d.execute("DELETE FROM chat_stats_sync")
        d.execute("DELETE FROM chat_stats_cache")
        d.commit()
        kd = keep._db()
        kd.execute("DELETE FROM kept WHERE id='k1'")
        kd.execute("DELETE FROM kept_msgs WHERE chat='k1'")
        kd.execute("DELETE FROM keep_sync WHERE chat='k1'")
        kd.commit()
    stats._known_units.clear()
    stats._bg_pending.clear()


def test_stats_rust_compute_turns_starters_and_slow_fallback(client):
    from app import stats, stats_rs

    assert stats_rs.backend_name() in ("cdylib", "worker")

    # Chat A: normale Antworten (< 6h) + Gesprächsanfänge (>= 6h)
    # 10:00 them (Starter 1: them)
    # 10:02 me (reply_mine = 120s)
    # 10:03 me (gleicher Zug, startet keinen neuen Turn)
    # 10:08 them (reply_other = 360s ab 10:02!)
    # 18:00 me (> 6h Pause -> Starter 2: me; zählt nicht als Antwort auf 10:08)
    # 18:10 them (reply_other = 600s)
    t0 = 1_700_000_000.0
    rows = [
        ("cA", "1", t0, "2026-11-12T10:00:00Z", 0, "u2", "Luka", ""),
        ("cA", "2", t0 + 120, "2026-11-12T10:02:00Z", 1, "me", "me", ""),
        ("cA", "3", t0 + 180, "2026-11-12T10:03:00Z", 1, "me", "me", ""),
        ("cA", "4", t0 + 480, "2026-11-12T10:08:00Z", 0, "u2", "Luka", ""),
        ("cA", "5", t0 + 8 * 3600, "2026-11-12T18:00:00Z", 1, "me", "me", ""),
        ("cA", "6", t0 + 8 * 3600 + 600, "2026-11-12T18:10:00Z", 0, "u2", "Luka", ""),
    ]
    out = stats.compute(rows, ["cA"])
    assert out["supported"] is True
    assert out["total"] == 6 and out["mine"] == 3 and out["other"] == 3
    assert out["mine_pct"] == 50.0 and out["other_pct"] == 50.0
    assert out["reply_mine"] == {"avg_s": 120, "median_s": 120, "n": 1, "slow": False}
    assert out["reply_other"] == {"avg_s": 480, "median_s": 480, "n": 2, "slow": False}
    assert out["starters"] == {
        "mine": 1, "other": 1, "total": 2, "mine_pct": 50.0, "other_pct": 50.0, "gap_hours": 6,
    }
    assert out["by_chat"][0]["reply_mine"] == out["reply_mine"]
    assert out["by_chat"][0]["reply_other"] == out["reply_other"]

    # Explizite Antwort nach 8 Stunden (innerhalb 48h) zählt direkt dank reply_to
    rows_exp = [
        ("cE", "10", t0, "2026-11-12T10:00:00Z", 0, "u2", "Luka", ""),
        ("cE", "11", t0 + 8 * 3600, "2026-11-12T18:00:00Z", 1, "me", "me", "10"),
    ]
    out_exp = stats.compute(rows_exp, ["cE"])
    assert out_exp["reply_mine"] == {"avg_s": 8 * 3600, "median_s": 8 * 3600, "n": 1, "slow": False}

    # Sehr langsamer Chat (alle Antworten 10 Std., kein explizites reply_to): Fallback greift (< 48h)
    rows_slow = [
        ("cS", "20", t0, "2026-11-12T10:00:00Z", 0, "u2", "Luka", ""),
        ("cS", "21", t0 + 10 * 3600, "2026-11-12T20:00:00Z", 1, "me", "me", ""),
    ]
    out_slow = stats.compute(rows_slow, ["cS"])
    assert out_slow["reply_mine"] == {"avg_s": 10 * 3600, "median_s": 10 * 3600, "n": 1, "slow": True}


def test_stats_auto_enabled_merged_and_split(client, monkeypatch):
    from app import api, stats, store

    _clear_stats_state()

    async def empty_fetch(chat_id, cursor, direction, with_snaps=True):
        return {"items": [], "hasMore": False, "oldestCursor": ""}

    monkeypatch.setattr(api, "fetch_messages", empty_fetch)

    grp = store.merge([
        {"id": "m_wa", "title": "Anna", "network": "whatsapp"},
        {"id": "m_ig", "title": "Anna", "network": "instagram"},
    ])
    try:
        # Ida und WebUntis bleiben ausgeschlossen, normale und zusammengeführte Chats sind automatisch aktiv
        assert client.get(f"{API}/chats/ida/stats").json() == {"supported": False}
        assert client.get(f"{API}/chats/untis:Mueller/stats").json() == {"supported": False}

        # System-, gelöschte Nachrichten und Snaps werden gefiltert; nur echte Nachrichten zählen
        stats.record_messages("m_wa", [
            {"id": "w1", "at": "2026-11-10T10:00:00Z", "mine": False, "sender_id": "u1", "sender": "Anna", "reply_to": "", "sys": False, "deleted": False, "type": "TEXT", "text": "Hey"},
            {"id": "w2", "at": "2026-11-10T10:01:00Z", "mine": True, "sender_id": "me", "sender": "me", "reply_to": "", "sys": True, "deleted": False, "type": "NOTICE", "text": "Streak"},
            {"id": "w3", "at": "2026-11-10T10:02:00Z", "mine": True, "sender_id": "me", "sender": "me", "reply_to": "", "sys": False, "deleted": True, "type": "TEXT", "text": "weg"},
            {"id": "w4", "at": "2026-11-10T10:03:00Z", "mine": False, "sender_id": "u1", "sender": "Anna", "reply_to": "", "sys": False, "deleted": False, "snap": True, "type": "IMAGE", "text": "", "files": []},
        ])
        stats.record_messages("m_ig", [
            {"id": "i1", "at": "2026-11-10T10:05:00Z", "mine": True, "sender_id": "me", "sender": "me", "reply_to": "", "sys": False, "deleted": False, "type": "TEXT", "text": "Hi!"},
            {"id": "i2", "at": "2026-11-10T10:07:00Z", "mine": False, "sender_id": "u1", "sender": "Anna", "reply_to": "", "sys": False, "deleted": False, "type": "TEXT", "text": "Wie gehts"},
        ])

        r = client.get(f"{API}/chats/{grp}/stats")
        assert r.status_code == 200
        d = r.json()
        assert d["supported"] is True and d["enabled"] is True
        assert d["total"] == 3 and d["mine"] == 1 and d["other"] == 2
        assert d["reply_mine"] is None           # w1 (WA 10:00) -> i1 (IG 10:05) zählt nicht: Antwortzeiten nur innerhalb derselben App
        assert d["reply_other"]["avg_s"] == 120  # i1 (IG 10:05) -> i2 (IG 10:07)
        by = {x["chat"]: x for x in d["by_chat"]}
        assert by["m_wa"]["total"] == 1 and by["m_ig"]["total"] == 2
        assert by["m_ig"]["reply_mine"] is None
        assert by["m_ig"]["reply_other"]["avg_s"] == 120

        # Herausnehmen von m_wa: Gruppe löst sich auf, m_wa zeigt nur noch seine eigene Nachricht
        store.split(grp, "m_wa")
        d_single = client.get(f"{API}/chats/m_wa/stats").json()
        assert d_single["total"] == 1 and d_single["mine"] == 0 and d_single["other"] == 1
        assert len(d_single["by_chat"]) == 1
    finally:
        store.split(grp)
        _clear_stats_state()


@pytest.mark.python_only
def test_stats_snaps_excluded_and_do_not_trigger_recompute(client, fake, monkeypatch):
    from app import api, snapdb, stats, store

    _clear_stats_state()

    sc_items = [
        {"id": "s_real2", "timestamp": "2026-11-12T10:05:00Z", "senderID": "@luka:x", "senderName": "Luka", "isSender": False, "type": "TEXT", "text": "Jo bin da", "accountID": "snapchat"},
        {"id": "9001", "timestamp": "2026-11-12T10:04:00Z", "senderID": "@luka:x", "senderName": "Luka", "isSender": False, "type": "IMAGE", "text": "", "attachments": [], "accountID": "snapchat"},
        {"id": "s_snap_file", "timestamp": "2026-11-12T10:03:00Z", "senderID": "@me:x", "senderName": "me", "isSender": True, "type": "IMAGE", "text": "", "attachments": [{"fileName": "SNAP-123.jpg", "mimeType": "image/jpeg"}], "accountID": "snapchat"},
        {"id": "s_notice", "timestamp": "2026-11-12T10:02:00Z", "senderID": "@luka:x", "senderName": "Luka", "isSender": False, "type": "NOTICE", "text": "You started a Snapstreak!", "accountID": "snapchat"},
        {"id": "s_snap_filled", "timestamp": "2026-11-12T10:01:00Z", "senderID": "@luka:x", "senderName": "Luka", "isSender": False, "type": "IMAGE", "text": "", "attachments": [{"srcURL": "mxc://x/viewonce", "fileName": "viewonce.jpg"}], "_is_snap": True, "accountID": "snapchat"},
        {"id": "s_real1", "timestamp": "2026-11-12T10:00:00Z", "senderID": "@me:x", "senderName": "me", "isSender": True, "type": "TEXT", "text": "Kommst du?", "accountID": "snapchat"},
    ]

    # snapdb.wants muss View-Once-Snaps erkennen, api.is_snap erkennt alle 4 Snap/Notice-Typen
    assert snapdb.wants(sc_items[1]) is True
    assert api.is_snap(sc_items[1]) is True
    assert api.is_snap(sc_items[2]) is True
    assert api.is_snap(sc_items[3]) is True
    assert api.is_snap(sc_items[4]) is True
    assert api.is_snap(sc_items[0]) is False
    assert api.is_snap(sc_items[5]) is False

    orig_fetch = api.fetch_messages

    async def sc_fetch(chat_id, cursor, direction, with_snaps=True):
        if chat_id == "sc1":
            return {"items": sc_items if not cursor else [], "hasMore": False, "oldestCursor": ""}
        return await orig_fetch(chat_id, cursor, direction, with_snaps=with_snaps)

    monkeypatch.setattr(api, "fetch_messages", sc_fetch)

    # Einmaliger Sync von sc1 (Snapchat-Chat)
    r = client.get(f"{API}/chats/sc1/stats", params={"sync": "1"})
    assert r.status_code == 200
    deadline = time.time() + 4
    while time.time() < deadline:
        st = client.get(f"{API}/chats/sc1/stats").json()
        if not st["sync"]["syncing"] and st["sync"]["complete"]:
            break
        time.sleep(0.03)

    assert st["sync"]["complete"] is True
    # Nur s_real1 (10:00 me) und s_real2 (10:05 Luka) dürfen zählen -> total=2, reply_other=300s!
    assert st["total"] == 2
    assert st["mine"] == 1 and st["other"] == 1
    assert st["reply_other"]["avg_s"] == 300

    with store._lock:
        c_row = stats._db().execute(
            "SELECT dirty, computed_at, known_at_ts, length(raw) FROM chat_stats_cache WHERE chat='sc1'",
        ).fetchone()
    assert c_row is not None
    assert c_row[0] == 0 and c_row[3] > 0
    computed_at_before = c_row[1]

    # Ein neuer Snap trifft ein (per record_messages und per SNAP-* Upload ohne Text) -> KEIN dirty, KEINE Neuberechnung!
    stats.record_messages("sc1", [
        {"id": "s_new_snap", "at": "2026-11-12T10:10:00Z", "mine": False, "sender_id": "@luka:x", "sender": "Luka", "type": "IMAGE", "text": "", "files": [], "snap": True},
    ])
    with store._lock:
        c_after_rec = stats._db().execute(
            "SELECT dirty, computed_at, known_at_ts FROM chat_stats_cache WHERE chat='sc1'",
        ).fetchone()
    assert c_after_rec[0] == 0
    assert c_after_rec[1] == computed_at_before
    assert c_after_rec[2] >= stats._ts("2026-11-12T10:10:00Z") - 0.001

    # Hochladen eines Snaps (SNAP-*.jpg ohne Text) löst ebenfalls kein dirty aus; ein echtes Foto schon
    res_snap_up = client.post(
        f"{API}/chats/sc1/upload",
        data={"text": ""},
        files={"file": ("SNAP-999.jpg", b"abc", "image/jpeg")},
    )
    assert res_snap_up.status_code == 200
    with store._lock:
        assert stats._db().execute("SELECT dirty FROM chat_stats_cache WHERE chat='sc1'").fetchone()[0] == 0

    # Abfrage mit at=10:10:00Z liest direkt aus dem Cache ohne Beeper aufzurufen
    fetch_calls = []

    async def fail_if_called(chat_id, cursor, direction, with_snaps=True):
        fetch_calls.append(chat_id)
        return {"items": [], "hasMore": False, "oldestCursor": ""}

    monkeypatch.setattr(api, "fetch_messages", fail_if_called)
    cached = client.get(f"{API}/chats/sc1/stats", params={"sync": "1", "at": "2026-11-12T10:10:00Z"}).json()
    assert cached["total"] == 2
    assert fetch_calls == []

    # Echtes Foto (ohne SNAP-Präfix) markiert als echte Aktivität dirty
    res_photo_up = client.post(
        f"{API}/chats/sc1/upload",
        data={"text": ""},
        files={"file": ("urlaub.jpg", b"abc", "image/jpeg")},
    )
    assert res_photo_up.status_code == 200
    with store._lock:
        assert stats._db().execute("SELECT dirty FROM chat_stats_cache WHERE chat='sc1'").fetchone()[0] == 1

    _clear_stats_state()


@pytest.mark.python_only
def test_stats_once_cache_update_only_on_real_activity_kept_and_overview(client, fake, monkeypatch):
    from app import api, keep, stats, store

    _clear_stats_state()
    orig_msgs = fake.msgs
    try:
        # Chat 1 einmalig synchronisieren -> direkt aktiv ohne Opt-in
        r = client.get(f"{API}/chats/1/stats", params={"sync": "1"})
        assert r.status_code == 200
        deadline = time.time() + 4
        while time.time() < deadline:
            st = client.get(f"{API}/chats/1/stats").json()
            if not st["sync"]["syncing"] and st["sync"]["complete"]:
                break
            time.sleep(0.03)
        assert st["sync"]["complete"] is True and st["sync"]["syncing"] is False and not st["sync"]["error"]
        assert st["enabled"] is True and st["total"] == 2
        assert st["reply_other"]["avg_s"] == 120

        # Zweites Öffnen mit unverändertem Zeitstempel liest direkt aus chat_stats_cache ohne Beeper-Abfrage
        fetch_calls = []
        orig_fetch = api.fetch_messages

        async def tracked_fetch(chat_id, cursor, direction, with_snaps=True):
            fetch_calls.append(chat_id)
            return await orig_fetch(chat_id, cursor, direction, with_snaps=with_snaps)

        monkeypatch.setattr(api, "fetch_messages", tracked_fetch)
        cached = client.get(f"{API}/chats/1/stats", params={"sync": "1", "at": st["last_at"]}).json()
        assert cached["total"] == st["total"]
        assert fetch_calls == []

        # Echte neue Nachricht kommt rein -> Cache wird erweitert
        new_msg = {
            "id": "10",
            "timestamp": "2026-11-12T10:42:00Z",
            "senderName": "me",
            "isSender": True,
            "type": "TEXT",
            "text": "Alles klar!",
        }
        fake.msgs = {**orig_msgs, "items": [new_msg, *orig_msgs["items"]]}
        stats.on_chat_activity("1", "2026-11-12T10:42:00Z")
        client.get(f"{API}/chats/1/stats", params={"sync": "1", "at": "2026-11-12T10:42:00Z"})
        deadline = time.time() + 4
        while time.time() < deadline:
            st2 = client.get(f"{API}/chats/1/stats", params={"sync": "0"}).json()
            if not st2["sync"]["syncing"] and st2["total"] > st["total"]:
                break
            time.sleep(0.03)
        assert st2["total"] == st["total"] + 1
        assert fetch_calls and all(c == "1" for c in fetch_calls)
        before = len(fetch_calls)
        assert client.get(f"{API}/chats/1/stats", params={"sync": "1", "at": "2026-11-12T10:42:00Z"}).json()["total"] == st2["total"]
        assert len(fetch_calls) == before

        # Gesicherter Chat (kept:) berechnet Statistiken automatisch direkt aus kept_msgs (ohne Snaps)
        with store._lock:
            kd = keep._db()
            kd.execute(
                "INSERT OR REPLACE INTO kept (id, title, network, type, saved, n, bytes) VALUES (?,?,?,?,?,?,?)",
                ("k1", "Gesichert", "whatsapp", "single", time.time(), 3, 0),
            )
            kd.executemany(
                "INSERT OR REPLACE INTO kept_msgs (chat, id, at, data, sub) VALUES (?,?,?,?,?)",
                [
                    ("k1", "k1|km1", "2026-11-12T09:00:00Z", json.dumps({"id": "km1", "chat": "k1", "at": "2026-11-12T09:00:00Z", "mine": False, "sender": "Lea", "type": "TEXT", "text": "Moin"}), "k1"),
                    ("k1", "k1|km_snap", "2026-11-12T09:02:00Z", json.dumps({"id": "km_snap", "chat": "k1", "at": "2026-11-12T09:02:00Z", "mine": False, "sender": "Lea", "type": "IMAGE", "text": "", "files": [], "snap": True}), "k1"),
                    ("k1", "k1|km2", "2026-11-12T09:04:00Z", json.dumps({"id": "km2", "chat": "k1", "at": "2026-11-12T09:04:00Z", "mine": True, "sender": "me", "type": "TEXT", "text": "Hey"}), "k1"),
                ],
            )
            kd.commit()
        dk = client.get(f"{API}/chats/kept:k1/stats").json()
        assert dk["supported"] is True and dk["enabled"] is True and dk["total"] == 2
        assert dk["reply_mine"]["avg_s"] == 240
        assert dk["sync"]["complete"] is True

        # Gesamt-Übersicht in Einstellungen fasst alle Chats in Rust zusammen und nutzt den __overview__-Cache
        ov = client.get(f"{API}/stats/overview").json()
        assert ov["chats"] >= 2
        assert ov["total"] >= st2["total"] + 2
        ids_in_ov = {x["id"] for x in ov["chat_list"]}
        assert "1" in ids_in_ov and "k1" in ids_in_ov
        assert ov["reply_mine"] is not None

        ov2 = client.get(f"{API}/stats/overview").json()
        assert ov2["total"] == ov["total"]
        assert ov2["chats"] == ov["chats"]
    finally:
        fake.msgs = orig_msgs
        client.delete(f"{API}/kept/kept:k1")
        _clear_stats_state()


def test_history_sync_pages_overlap_and_stale_cursor():
    """Gemeinsames Nachladen (history.py): stoppt bei Überlappung; ungültiger gemerkter Cursor → weiter ab Schritt 1."""
    import asyncio
    from app import history

    pages = {"": (["5", "4"], "c1", True), "c1": (["3", "2"], "c2", True), "c2": (["1"], "", False), "alt": ([], "", False)}
    calls: list[str] = []

    async def fetch(cur):
        calls.append(cur)
        ids, nxt, more = pages[cur]
        return {"items": [{"id": i, "type": "TEXT"} for i in ids], "oldestCursor": nxt, "hasMore": more}

    def run(known, was_complete, saved):
        got, flushes, job = [], [], {}
        def take(raw, seen):
            new = [m["id"] for m in raw if m["id"] not in seen]
            seen.update(new)
            got.extend(new)
            return new
        asyncio.run(history.sync_pages(fetch, known=known, was_complete=was_complete, saved_cursor=saved, pages=0,
                                       job=job, take=take, flush=lambda c, cur, n: flushes.append((c, cur, n)), pause=0))
        return got, flushes[-1]

    calls.clear()
    got, last = run({"3", "2", "1"}, True, "")
    assert got == ["5", "4", "3", "2"] and last == (True, "", 2) and calls == ["", "c1"]   # Überlappung: fertig
    calls.clear()
    got, last = run({"5", "4"}, False, "alt")
    assert calls == ["", "alt", "c1", "c2"] and got == ["5", "4", "3", "2", "1"] and last[0] is True


def test_veralteter_rust_build_wird_erkannt(tmp_path, monkeypatch, caplog):
    """Ein Build in rust/target, der älter als der Rust-Code ist, darf nicht still mit alter Logik rechnen."""
    import os
    from app import stats_rs

    (tmp_path / "src").mkdir()
    src = tmp_path / "src" / "lib.rs"; src.write_text("fn main() {}")
    out = tmp_path / "target" / "release"; out.mkdir(parents=True)
    alt = out / "ida_stats_worker"; alt.write_text("x")
    os.utime(alt, (1_000, 1_000)); os.utime(src, (2_000, 2_000))
    fertig = tmp_path / "ida_stats_worker"; fertig.write_text("x"); os.utime(fertig, (1_000, 1_000))   # Docker: liegt außerhalb von target
    monkeypatch.setattr(stats_rs, "_RUST_DIR", tmp_path)

    monkeypatch.setattr(stats_rs, "_cargo_bin", lambda: "/usr/bin/cargo")
    assert stats_rs._fresh(alt) is False          # mit cargo: neu bauen
    assert stats_rs._fresh(fertig) is True
    monkeypatch.setattr(stats_rs, "_cargo_bin", lambda: None)
    with caplog.at_level("WARNING", logger="ida.chats.stats.rs"):
        assert stats_rs._fresh(alt) is True       # ohne cargo: weiter nutzbar, aber laut
    assert any("älter als rust/src" in r.getMessage() for r in caplog.records)
    os.utime(alt, (3_000, 3_000))
    assert stats_rs._fresh(alt) is True


# ---------------- Gegenstücke nur über HTTP + Ersatz-Beeper (laufen auch gegen den Rust-Server) ----------------
def _wait_done(client, cid, params=None):
    deadline = time.time() + 5
    while True:
        st = client.get(f"{API}/chats/{cid}/stats", params=params or {}).json()
        if (not st["sync"]["syncing"] and st["sync"]["complete"]) or time.time() > deadline:
            return st
        time.sleep(0.03)


def _cache_row(cid):
    from app import stats, store

    with store._lock:
        return stats._db().execute("SELECT dirty, computed_at, known_at_ts, length(raw) FROM chat_stats_cache WHERE chat=?", (cid,)).fetchone()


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


def test_http_stats_cache_kept_und_uebersicht(client, fake):
    from app import keep, store

    _clear_stats_state()
    orig_msgs = fake.msgs
    try:
        assert client.get(f"{API}/chats/1/stats", params={"sync": "1"}).status_code == 200
        st = _wait_done(client, "1")
        assert st["sync"]["complete"] is True and not st["sync"]["error"]
        assert st["enabled"] is True and st["total"] == 2
        assert st["reply_other"]["avg_s"] == 120

        n = _n_fetch(fake, "1")
        assert client.get(f"{API}/chats/1/stats", params={"sync": "1", "at": st["last_at"]}).json()["total"] == st["total"]
        assert _n_fetch(fake, "1") == n

        # neue Nachricht mit neuerem Zeitstempel -> Abgleich, Ergebnis wächst
        new_msg = {"id": "10", "timestamp": "2026-11-12T10:42:00Z", "senderName": "me", "isSender": True, "type": "TEXT", "text": "Alles klar!"}
        fake.msgs = {**orig_msgs, "items": [new_msg, *orig_msgs["items"]]}
        client.get(f"{API}/chats/1/stats", params={"sync": "1", "at": "2026-11-12T10:42:00Z"})
        deadline = time.time() + 5
        while time.time() < deadline:
            st2 = client.get(f"{API}/chats/1/stats").json()
            if not st2["sync"]["syncing"] and st2["total"] > st["total"]:
                break
            time.sleep(0.03)
        assert st2["total"] == st["total"] + 1
        assert _n_fetch(fake, "1") > n
        n = _n_fetch(fake, "1")
        assert client.get(f"{API}/chats/1/stats", params={"sync": "1", "at": "2026-11-12T10:42:00Z"}).json()["total"] == st2["total"]
        assert _n_fetch(fake, "1") == n

        with store._lock:
            kd = keep._db()
            kd.execute("INSERT OR REPLACE INTO kept (id, title, network, type, saved, n, bytes) VALUES (?,?,?,?,?,?,?)",
                       ("k1", "Gesichert", "whatsapp", "single", time.time(), 3, 0))
            kd.executemany("INSERT OR REPLACE INTO kept_msgs (chat, id, at, data, sub) VALUES (?,?,?,?,?)", [
                ("k1", "k1|km1", "2026-11-12T09:00:00Z", json.dumps({"id": "km1", "chat": "k1", "at": "2026-11-12T09:00:00Z", "mine": False, "sender": "Lea", "type": "TEXT", "text": "Moin"}), "k1"),
                ("k1", "k1|km_snap", "2026-11-12T09:02:00Z", json.dumps({"id": "km_snap", "chat": "k1", "at": "2026-11-12T09:02:00Z", "mine": False, "sender": "Lea", "type": "IMAGE", "text": "", "files": [], "snap": True}), "k1"),
                ("k1", "k1|km2", "2026-11-12T09:04:00Z", json.dumps({"id": "km2", "chat": "k1", "at": "2026-11-12T09:04:00Z", "mine": True, "sender": "me", "type": "TEXT", "text": "Hey"}), "k1"),
            ])
            kd.commit()
        dk = client.get(f"{API}/chats/kept:k1/stats").json()
        assert dk["supported"] is True and dk["enabled"] is True and dk["total"] == 2
        assert dk["reply_mine"]["avg_s"] == 240
        assert dk["sync"]["complete"] is True

        ov = client.get(f"{API}/stats/overview").json()
        assert ov["chats"] >= 2 and ov["total"] >= st2["total"] + 2
        ids_in_ov = {x["id"] for x in ov["chat_list"]}
        assert "1" in ids_in_ov and "k1" in ids_in_ov
        assert ov["reply_mine"] is not None
        ov2 = client.get(f"{API}/stats/overview").json()
        assert (ov2["total"], ov2["chats"]) == (ov["total"], ov["chats"])
        assert "1" in client.get(f"{API}/stats/enabled").json()["items"]
        assert client.get(f"{API}/chats/ida/stats").json() == {"supported": False}
        assert client.put(f"{API}/chats/untis:x/stats/enabled", json={"enabled": True}).json() == {"supported": False}
    finally:
        fake.msgs = orig_msgs
        client.delete(f"{API}/kept/kept:k1")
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
