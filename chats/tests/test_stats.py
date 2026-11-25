"""Tests für Chat-Statistiken (Antwortzeiten, Nachrichtenanteil, Gesprächsanfänge, Zusammenführungen, Sync)."""
import time

API = "/api/v1"


def test_stats_compute_turns_starters_and_slow_fallback(client):
    from app import stats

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
    # reply_other: 360s (10:02 -> 10:08) und 600s (18:00 -> 18:10) -> avg 480, median 480
    assert out["reply_other"] == {"avg_s": 480, "median_s": 480, "n": 2, "slow": False}
    assert out["starters"] == {
        "mine": 1, "other": 1, "total": 2, "mine_pct": 50.0, "other_pct": 50.0, "gap_hours": 6,
    }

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


def test_stats_recording_merged_and_split(client):
    from app import stats, store

    # System- und gelöschte Nachrichten werden beim Berechnen gefiltert
    stats.record_messages("m_wa", [
        {"id": "w1", "at": "2026-11-10T10:00:00Z", "mine": False, "sender_id": "u1", "sender": "Anna", "reply_to": "", "sys": False, "deleted": False},
        {"id": "w2", "at": "2026-11-10T10:01:00Z", "mine": True, "sender_id": "me", "sender": "me", "reply_to": "", "sys": True, "deleted": False},
        {"id": "w3", "at": "2026-11-10T10:02:00Z", "mine": True, "sender_id": "me", "sender": "me", "reply_to": "", "sys": False, "deleted": True},
    ])
    stats.record_messages("m_ig", [
        {"id": "i1", "at": "2026-11-10T10:05:00Z", "mine": True, "sender_id": "me", "sender": "me", "reply_to": "", "sys": False, "deleted": False},
        {"id": "i2", "at": "2026-11-10T10:07:00Z", "mine": False, "sender_id": "u1", "sender": "Anna", "reply_to": "", "sys": False, "deleted": False},
    ])

    # Zusammengeführter Chat über WhatsApp + Instagram: App-übergreifende Antwortzeit (10:00 WA -> 10:05 IG = 300s)!
    grp = store.merge([{"id": "m_wa", "title": "Anna", "network": "whatsapp"}, {"id": "m_ig", "title": "Anna", "network": "instagram"}])
    try:
        r = client.get(f"{API}/chats/{grp}/stats")
        assert r.status_code == 200
        d = r.json()
        assert d["supported"] is True
        assert d["total"] == 3 and d["mine"] == 1 and d["other"] == 2
        assert d["reply_mine"]["avg_s"] == 300   # w1 (WA 10:00) -> i1 (IG 10:05)
        assert d["reply_other"]["avg_s"] == 120  # i1 (IG 10:05) -> i2 (IG 10:07)
        by = {x["chat"]: x for x in d["by_chat"]}
        assert by["m_wa"]["total"] == 1 and by["m_ig"]["total"] == 2

        # Herausnehmen von m_wa: Gruppe löst sich auf, m_wa zeigt nur noch seine eigene Nachricht
        store.split(grp, "m_wa")
        d_single = client.get(f"{API}/chats/m_wa/stats").json()
        assert d_single["total"] == 1 and d_single["mine"] == 0 and d_single["other"] == 1
        assert len(d_single["by_chat"]) == 1
    finally:
        store.split(grp)


def test_stats_sync_kept_and_unsupported(client, fake):
    from app import keep, store

    # Ida und WebUntis liefern supported=False
    assert client.get(f"{API}/chats/ida/stats").json() == {"supported": False}
    assert client.get(f"{API}/chats/untis:Mueller/stats").json() == {"supported": False}

    # Normales Nachrichten-Laden schreibt automatisch in chat_msgs mit
    assert client.get(f"{API}/chats/1/messages").status_code == 200
    d = client.get(f"{API}/chats/1/stats").json()
    assert d["supported"] is True
    assert d["total"] >= 2   # aus FakeBeeper MSGS (id 8 & 9: 10:38 me -> 10:40 Luka = 120s)
    assert d["reply_other"]["avg_s"] == 120

    # Sync im Hintergrund läuft trotz endlos gleichem oldestCursor sauber in eine Endbedingung
    r = client.post(f"{API}/chats/1/stats/sync")
    assert r.status_code == 200
    deadline = time.time() + 4
    while time.time() < deadline:
        st = client.get(f"{API}/chats/1/stats").json()
        if not st["sync"]["syncing"]:
            break
        time.sleep(0.05)
    assert st["sync"]["syncing"] is False and not st["sync"]["error"]

    # Gesicherter Chat (kept:) berechnet Statistiken direkt aus kept_msgs
    with store._lock:
        kd = keep._db()
        kd.execute(
            "INSERT OR REPLACE INTO kept (id, title, network, type, saved, n, bytes) VALUES (?,?,?,?,?,?,?)",
            ("k1", "Gesichert", "whatsapp", "single", time.time(), 2, 0),
        )
        kd.executemany(
            "INSERT OR REPLACE INTO kept_msgs (chat, id, at, data) VALUES (?,?,?,?)",
            [
                ("k1", "km1", "2026-11-12T09:00:00Z", '{"id":"km1","chat":"k1","at":"2026-11-12T09:00:00Z","mine":false,"sender":"Lea"}'),
                ("k1", "km2", "2026-11-12T09:04:00Z", '{"id":"km2","chat":"k1","at":"2026-11-12T09:04:00Z","mine":true,"sender":"me"}'),
            ],
        )
        kd.commit()
    dk = client.get(f"{API}/chats/kept:k1/stats").json()
    assert dk["supported"] is True and dk["total"] == 2
    assert dk["reply_mine"]["avg_s"] == 240
    assert dk["sync"]["complete"] is True
