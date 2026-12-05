"""Vergleich Python ↔ Rust für store.py: dieselbe Liste von Aufrufen läuft gegen Pythons `app.store` und gegen den Rust-Store (tests/roundtrip.rs).

  ops.py dump <ops.json>                                      schreibt die Liste der Aufrufe
  ops.py run <data_dir> <ops.json> <von> <bis> <out.json>     führt Aufruf <von> bis <bis> gegen Python aus (DATA_DIR = <data_dir>)
  ops.py verify <data_dir>                                    prüft die Datenbankdatei (integrity_check, Tabellen)

Platzhalter in den Angaben: {"b64": "…"} = Bytes, "$now_iso" = jetzt als ISO-Zeit (UTC, mit Z), "$<name>" = Ergebnis eines früheren
Aufrufs mit "as": "<name>" (wird in <out.json> unter "vars" weitergegeben)."""
import base64
import json
import os
import sqlite3
import sys
from datetime import datetime, timezone

LONG = "x" * 41000


def b64(data: bytes) -> dict:
    return {"b64": base64.b64encode(data).decode()}


def ops_list() -> list[dict]:
    o: list[dict] = []

    def op(fn, *args, **kw):
        d = {"fn": fn, "args": list(args)}
        for k in ("as", "drop", "keys_only", "mask"):
            if k in kw:
                d[k] = kw.pop(k)
        if kw:
            d["kw"] = kw
        o.append(d)

    # --- Daten anderer Module: Python legt deren Tabellen beim Start an, Rust gleich beim Öffnen; keiner darf sie anfassen
    op("sql", "INSERT INTO chat_msgs (chat, id, ts, mine, snap) VALUES ('s1', 'a', 1.5, 1, 0)")
    op("sql", "INSERT INTO chat_stats_cache (chat, data) VALUES ('s1', '{}')")
    op("sql", "INSERT INTO kept_msgs (chat, id, at, data, sub) VALUES ('k1', 'sub|1', '', '{}', 'sub')")
    op("sql", "INSERT INTO push_subs (endpoint, p256dh, auth, at) VALUES ('https://e', 'p', 'a', 1.0)")

    # --- Nachrichten merken, Bearbeitungen, Ausblenden
    op("remember", "c1", [{"id": "1", "at": "2026-11-12T10:00:00Z", "text": "Hallo"},
                          {"id": 2, "at": "2026-11-12T10:01:00Z", "text": "", "files": [{"kind": "audio", "src": "mxc://x/a?enc=1", "words": [[0, 1, "hi"]], "name": "ä.ogg"}]},
                          {"id": "3", "text": "Drei"}, {"id": "", "text": "ohne id"}, {"id": "4"}, {"id": "5", "text": None, "files": []}])
    op("recall", "c1", ["1", "2", "3", "4", "5", "gone"])
    op("remember", "c1", [{"id": "1", "at": "2026-11-12T10:00:00Z", "text": "Hallo Welt"}])
    op("remember", "c1", [{"id": "1", "text": "Hallo Welt 2"}, {"id": "3", "text": "Drei"}])
    op("remember", "c1", [{"id": "1", "text": "Hallo Welt 2"}])
    op("remember", "c1", [{"id": "1", "text": "Hallo Welt"}])   # zurück zur älteren Fassung: neue Fassung im Verlauf
    op("history", "c1", ["1", "2", "3", "nix"])
    op("recall", "c1", ["1", "2", "3"])
    op("hide", "c1", "2")
    op("hide", "c1", "new")
    op("recall", "c1", ["1", "2", "new"])
    op("remember", "c1", [{"id": "2", "text": "wieder da"}])
    op("recall", "c1", ["2"])
    op("recall", "c1", [])
    op("history", "c1", [])

    # --- Sprachnachrichten als Text
    op("tkey", "mxc://x/a?enc=1")
    op("tkey", "y" * 400)
    op("save_transcript", "mxc://x/a?enc=1", "  Text eins  ", "beeper")
    op("save_transcript", "mxc://x/a?other", "Text zwei (ignoriert)", "whisper", "de")
    op("save_transcript", "mxc://x/b", "", "beeper")
    op("save_transcript", "mxc://x/b", "jetzt da", "cloud", "en", False, [[0, 0.5, "jetzt"], [0.5, 0.4, "da"], ["x", 1, "kaputt"], [1, 2, "  "], [-1, 2, "neg"], "123", {"a": 1}, [1.005, 2.675, " ok "]])
    op("save_transcript", "mxc://x/b", "neu erzwungen", "cloud", "en", True, [[0, 1, "neu"]])
    op("save_transcript", "mxc://x/c", "z" * 21000, "beeper")
    op("save_transcript", "mxc://x/d", "ohne Wörter", "beeper", "", False, "kein Liste")
    op("transcripts", ["mxc://x/a?foo", "mxc://x/b", "mxc://x/c", "", "mxc://x/none"], drop=[])
    op("transcript_words", ["mxc://x/a", "mxc://x/b", "mxc://x/d"])
    op("count_transcripts")
    op("clean_words", [[1, 2, "a"], [3, 1, "b"], [True, 5, 7], [None, 1, "x"]])
    op("clean_words", "nope")
    op("sync_transcripts", [{"files": [{"kind": "audio", "src": "mxc://x/b?z=1"}, {"kind": "audio", "src": "mxc://x/new", "transcript": "von Beeper"}, {"kind": "image", "src": "mxc://x/i"}, {"kind": "audio"}]}, {"files": []}, {"id": 1}])
    op("sync_transcripts", [])
    op("transcripts", ["mxc://x/new"])
    op("sync_transcripts", [{"files": [{"kind": "audio", "src": "mxc://x/new"}]}])

    # --- Dateien mit Hash-Dedup
    op("save_file", "mxc://f/1?k=1", b64(b"gleicher Inhalt"), "image/jpeg")
    op("save_file", "mxc://f/2", b64(b"gleicher Inhalt"), "image/jpeg")   # vor dem Index: keine Suche nach Gleichem
    op("save_file", "mxc://f/leer", b64(b""), "image/jpeg")
    op("has_file", "mxc://f/1?anderer=schluessel")
    op("has_file", "mxc://f/leer")
    op("load_file", "mxc://f/2")
    op("load_file", "mxc://f/nix")
    op("index_files")
    op("save_file", "mxc://f/3", b64(b"gleicher Inhalt"), "image/png")   # jetzt: nur ein Verweis
    op("save_file", "mxc://f/4", b64(b"anderer Inhalt"), "")
    op("load_file", "mxc://f/3")
    op("load_file", "mxc://f/4")
    op("sql", "INSERT INTO files (src, data, ct, at) VALUES (?,?,?,?)", ["alt/1", b64(b"alter gleicher"), "x/y", 1.0])
    op("sql", "INSERT INTO files (src, data, ct, at) VALUES (?,?,?,?)", ["alt/2", b64(b"alter gleicher"), "x/y", 2.0])
    op("sql", "INSERT INTO files (src, data, ct, at) VALUES (?,?,?,?)", ["alt/3", b64(b"gleicher Inhalt"), "x/y", 3.0])
    op("sql", "INSERT INTO files (src, data, ct, at) VALUES (?,?,?,?)", ["alt/4", b64(b""), "x/y", 4.0])
    op("dedupe_files", 3)
    op("dedupe_files", 3)
    op("dedupe_files", 100)
    op("dedupe_files", 100)
    op("query", "SELECT src, length(data), h != '', ref FROM files ORDER BY src")
    op("query", "SELECT src, h FROM files_hash ORDER BY src")
    op("query", "SELECT k, v FROM kv WHERE k='files_dedupe'")
    op("load_file", "alt/2")
    op("load_file", "alt/3")
    op("drop_files", ["mxc://f/1", "mxc://f/nix"])   # f/1 hält die Daten für f/2 und f/3 und f/alt/3: ein Erbe übernimmt
    op("load_file", "mxc://f/2")
    op("load_file", "mxc://f/3")
    op("load_file", "alt/3")
    op("drop_files", [])
    op("query", "SELECT src, length(data), ref FROM files ORDER BY src")
    op("query", "SELECT src FROM files_hash ORDER BY src")

    # --- Sticker
    op("add_sticker", b64(b"\x89PNG sticker"), "image/png", "mxc://s/1")
    op("add_sticker", b64(b"zweiter"), "image/webp")
    op("add_sticker", b64(b"\x89PNG sticker"), "image/png", "ignoriert")
    op("stickers")
    op("sticker_id", b64(b"zweiter"))
    op("sticker", "4e1eb3ac0b72cbbd9ed78078bd1e8cd8")
    op("has_sticker", "nix")
    op("sql", "DELETE FROM stickers WHERE id='x'")
    op("del_sticker", "nix")

    # --- eigene Namen und Profilbilder
    op("set_chat_name", "c1", "  Mein    Name\t! ")
    op("set_chat_name", "c2", "n" * 150)
    op("set_chat_name", "c3", "   ")
    op("chat_names")
    op("chat_name", "c1")
    op("chat_name", "nix")
    op("set_chat_name", "c2", "")
    op("chat_names")
    op("set_chat_avatar", "c1", b64(b"\x89PNG avatar"), "image/png")
    op("chat_avatars", keys_only=True)
    op("chat_avatar", "c1")
    op("chat_avatar", "c2")
    op("set_chat_avatar", "c1", None)
    op("chat_avatars")
    op("set_chat_avatar", "c9", b64(b""), "image/png")
    op("chat_avatars")

    # --- Zusammenführungen
    op("sql", "INSERT INTO chat_names (chat, name) VALUES ('b', 'Name von b')")
    op("merge", [{"id": "a", "title": "A", "network": "whatsapp"}, {"id": "b", "title": "B", "network": "signal"}])
    op("metas")
    op("groups")
    op("group_of", "b")
    op("group_of", "zz")
    op("set_meta", "a", name="Gruppe", send="b")
    op("set_meta", "a", avatar="b")
    op("set_meta", "a")
    op("set_meta", "neu", name="Nur Meta")
    op("metas")
    op("merge", [{"id": "c", "title": "C", "network": "x"}, {"id": "a", "title": "", "network": "whatsapp2"}])
    op("groups")
    op("metas")
    op("merge", [{"id": "d"}, {"id": "e", "title": "E"}])
    op("groups")
    op("merge", [{"id": "e"}, {"id": "a"}])
    op("groups")
    op("metas")
    op("sql", "INSERT INTO chat_vis (chat, mode) VALUES ('c', 'show')")
    op("sql", "INSERT INTO autoread (chat, mode) VALUES ('c', 'all')")
    op("sql", "INSERT INTO mutes (chat, until) VALUES ('c', 12345.5)")
    op("sql", "INSERT INTO label_chats (label, chat, title, network) VALUES ('l1', 'c', 'T', 'N')")
    op("save_ui_settings", {"pv": {"on": True, "chats": {"c": 1, "x": 0}}, "bg": {"chats": {"c": "avatar", "x": "none"}, "dims": {"c": 10}, "poss": {"c": "top"}, "follow": {"c": 1}, "infos": {"c": 1}, "info_dims": {"c": 5}, "blurs": {"c": 3}}})
    op("replace_member", "c", [{"id": "f", "title": "F", "network": "n"}, {"id": "a", "title": "taken"}, {"id": "g"}])
    op("groups")
    op("metas")
    op("split", "c", "c")
    op("groups")
    op("split", "nix")
    op("split", "e", "nix")
    op("merge", [{"id": "p"}, {"id": "q"}, {"id": "r"}])
    op("split", "p", "q")
    op("split", "p", "p")
    op("groups")
    op("split", "q")
    op("groups")
    op("merge", [{"id": "m1", "title": "M1"}, {"id": "m2"}, {"id": "m3"}])
    op("replace_dead", [{"old": "m1", "new": {"id": "n1", "title": "N1", "network": "z"}}])
    op("groups")
    op("replace_dead", [{"old": "n1", "new": None}, {"old": "m2", "new": {"id": "m3"}}, {"old": "", "new": None}, {"old": "unbekannt"}])
    op("groups")
    op("query", "SELECT chat, mode FROM chat_vis ORDER BY chat")
    op("query", "SELECT chat, mode FROM autoread ORDER BY chat")
    op("query", "SELECT chat, until FROM mutes ORDER BY chat")
    op("query", "SELECT label, chat FROM label_chats ORDER BY chat")
    op("query", "SELECT chat, name FROM chat_names ORDER BY chat")
    op("query", "SELECT grp, name, avatar, send FROM merge_meta ORDER BY grp")
    op("merge", [{"id": "x1"}, {"id": "x2"}, {"id": "x3"}])
    op("sql", "INSERT INTO chat_vis (chat, mode) VALUES ('x1', 'new')")
    op("sql", "INSERT INTO chat_names (chat, name) VALUES ('x1', 'Name x1')")
    op("sql", "INSERT INTO label_chats (label, chat, title, network) VALUES ('l2', 'x1', 'T', 'N')")
    op("save_ui_settings", {"pv": {"chats": {"x1": 1}}, "bg": {"chats": {"x1": "avatar"}, "dims": {"x1": 7}, "follow": {"x1": 1}}})
    op("replace_dead", [{"old": "x1", "new": {"id": "y9", "title": "Y"}}, {"old": "x3", "new": None, "grp": "x1"}, {"old": "x2", "new": None, "grp": "falsch"}])
    op("groups")
    op("ui_settings")
    op("query", "SELECT chat, mode FROM chat_vis ORDER BY chat")
    op("query", "SELECT label, chat FROM label_chats ORDER BY chat")
    op("query", "SELECT chat, name FROM chat_names ORDER BY chat")

    # --- Entwürfe
    op("save_drafts", {"c1": {"t": "Entwurf", "at": 1000}, "c2": {"t": "zwei", "at": 2000.5}, "": {"t": "x"}, "c3": {"t": "a" * 9000, "at": "3000"}})
    op("save_drafts", {"c1": {"t": "älter", "at": 500}, "c2": {"t": "", "at": 3000}})
    op("save_drafts", {"c1": {"t": "gleich alt", "at": 1000}, "old": {"t": "", "at": 1}, "c4": {"t": None}})
    op("drafts")
    op("save_drafts", {"c5": "kein dict"})
    op("save_drafts", {"c5": {"t": "x", "at": "abc"}})
    op("drafts")

    # --- gemerkte Nachrichten
    op("save_bookmark", "c1", "m1", {"id": "m1", "at": "2026-11-12T10:00:00Z", "text": "Hallo", "links": [1]}, None, drop=["saved"])
    op("save_bookmark", "c1", "m1", None, "  Notiz  ", drop=["saved"])
    op("save_bookmark", "c1", "m2", {"id": "m2", "at": "2026-11-13T10:00:00Z", "text": "ä" * 3}, "n" * 2100, drop=["saved"])
    op("save_bookmark", "c2", "m3", {"id": "m3", "text": LONG, "links": [1, 2], "at": "2026-11-11T00:00:00Z"}, None, drop=["saved"])
    op("save_bookmark", "c2", "m4", {"id": "m4", "text": "kein at"}, "", drop=["saved"])
    op("save_bookmark", "c2", "m4", "kein dict", "nur Notiz", drop=["saved"])
    op("bookmarks", drop=["saved"])
    op("bookmarks", None, False, drop=["saved"])
    op("bookmarks", ["c2"], True, drop=["saved"])
    op("bookmarks", [], True)
    op("del_bookmark", "c1", "m2")
    op("del_bookmark", "c1", "nix")
    op("bookmarks", ["c1", "c2"], False, drop=["saved"])

    # --- von Agenten gesendet
    op("note_agent_send", "c1", "  Hallo   Welt ", "  Ida  ", "routine:7", **{"as": "k1", "mask": True})
    op("note_agent_send", "c1", "Zweite", "Ida", **{"as": "k2", "mask": True})
    op("note_agent_send", "c1", "Dritte", "x" * 100, "s" * 100, **{"as": "k3", "mask": True})
    op("agent_sent", "$k1", drop=["sent", "key"])
    op("agent_sent", "nix")
    op("bind_agent_sent", "$k2", "mid-2")
    op("bind_agent_sent", "$k2", "mid-2")
    op("bind_agent_sent", "$k2", "andere")
    op("bind_agent_sent", "$k1", "mid-2")
    op("bind_agent_sent", "", "x")
    op("bind_agent_sent", "unbekannt", "x")
    op("agent_sent", "$k2", drop=["sent", "key"])
    op("agent_bound", "c1")
    op("agent_bound", "nix")
    op("mark_agent_sent", "c1", [{"id": "mid-2", "mine": True, "text": "Zweite", "at": "$now_iso"},
                                 {"id": "mid-1", "mine": True, "text": "Hallo Welt", "at": "$now_iso"},
                                 {"id": "mid-9", "mine": True, "text": "Hallo Welt", "at": "$now_iso"},
                                 {"id": "mid-7", "mine": True, "text": "Dritte", "at": "2020-01-01T00:00:00Z"},
                                 {"id": "mid-8", "mine": False, "text": "Dritte", "at": "$now_iso"}], drop=["at"])
    op("agent_bound", "c1")
    op("mark_agent_sent", "c1", [{"id": "mid-1", "mine": True}], )
    op("mark_agent_sent", "", [{"id": "mid-1", "mine": True}])
    op("mark_agent_sent", "c1", [{"id": "mid-1", "mine": False}])
    op("agent_sent", "$k1", drop=["sent", "key"])

    # --- gelöschte Chats
    op("hide_chat", "h1", "2026-01-01T00:00:00Z")
    op("hide_chat", "h2", "")
    op("hide_chat", "h3", "2026-05-01T00:00:00Z")
    op("drop_hidden", [{"id": "h1", "at": "2026-01-01T00:00:00Z"}, {"id": "h2", "at": "2027-01-01T00:00:00Z"}, {"id": "z", "at": ""}, {"id": "h3", "at": "2026-06-01T00:00:00Z"}, {"id": "q", "merged": [{"id": "h3"}]}])
    op("query", "SELECT chat FROM hidden_chats ORDER BY chat")
    op("drop_hidden", [{"id": "h1"}])
    op("drop_hidden", [])

    # --- Oberfläche und Hintergrundbilder
    op("ui_settings")
    op("save_ui_settings", {"pv": {"on": 1, "secs": "99999", "media": 0, "chats": {"a": 1, "": 1, "b": None, "c": 0}, "unbekannt": 1}, "bg": {"all": "img:" + "a" * 32, "chats": {"a": "avatar", "b": "none", "c": "img:xyz", "d": "img:" + "b" * 32}, "dim": -100, "blur": 200, "pos": "left top", "poss": {"a": "top", "b": "mitte"}, "info": 1, "info_dim": "", "dims": {"a": 5, "b": None, "c": "x"}}})
    op("save_ui_settings", {"bg": {"all": "none", "info_dim": 50, "pos": "nirgends"}})
    op("save_ui_settings", {})
    op("save_ui_settings", {"pv": "kein dict", "bg": [1]})
    op("sql", "INSERT OR REPLACE INTO kv (k, v) VALUES ('ui_settings', 'kein json')")
    op("ui_settings")
    op("save_ui_settings", {"pv": {"on": True}})
    op("sql", "INSERT OR REPLACE INTO kv (k, v) VALUES ('ui_settings', '[1,2]')")
    op("ui_settings")
    op("save_bg_image", b64(b"bild eins"), "image/jpeg", **{"as": "bg1"})
    op("load_bg_image", "$bg1")
    op("load_bg_image", "nix")
    op("sql", "UPDATE bgs SET at = 1.0")
    op("save_bg_image", b64(b"bild zwei"), "image/png", **{"as": "bg2"})
    op("save_ui_settings", {"bg": {"all": "img:$bg2"}})   # "$bg2" wird im Text ersetzt
    op("query", "SELECT count(*) FROM bgs")
    op("save_ui_settings", {"bg": {"all": ""}})
    op("query", "SELECT count(*) FROM bgs")
    op("query", "SELECT count(*) FROM chat_msgs")
    op("query", "SELECT count(*) FROM chat_stats_cache")
    op("query", "SELECT v FROM chat_stats_meta WHERE k='schema_v'")
    op("query", "SELECT chat, id, sub FROM kept_msgs")
    op("query", "SELECT endpoint FROM push_subs")
    return o


def now_iso() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")


def subst(x, vars_: dict):
    """Platzhalter ersetzen: Bytes, $now_iso, $name (ganzer Wert oder als Teil eines Textes)."""
    if isinstance(x, dict):
        if set(x) == {"b64"}:
            return base64.b64decode(x["b64"])
        return {k: subst(v, vars_) for k, v in x.items()}
    if isinstance(x, list):
        return [subst(v, vars_) for v in x]
    if isinstance(x, str):
        if x == "$now_iso":
            return now_iso()
        if x.startswith("$") and x[1:] in vars_:
            return vars_[x[1:]]
        for k, v in vars_.items():
            if "$" + k in x and isinstance(v, str):
                x = x.replace("$" + k, v)
        return x
    return x


def norm(x):
    """Ergebnis in eine JSON-Form bringen, die Rust genauso erzeugt."""
    if isinstance(x, (bytes, bytearray)):
        return {"b64": base64.b64encode(bytes(x)).decode()}
    if isinstance(x, (set, frozenset)):
        return sorted(norm(v) for v in x)
    if isinstance(x, tuple):
        return [norm(v) for v in x]
    if isinstance(x, list):
        return [norm(v) for v in x]
    if isinstance(x, dict):
        return {str(k): norm(v) for k, v in x.items()}
    return x


def drop_keys(x, keys):
    if isinstance(x, dict):
        return {k: drop_keys(v, keys) for k, v in x.items() if k not in keys}
    if isinstance(x, list):
        return [drop_keys(v, keys) for v in x]
    return x


def run(data_dir: str, ops_file: str, lo: int, hi: int, out_file: str) -> None:
    os.environ["DATA_DIR"] = data_dir
    sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", ".."))
    from app import igstories, keep, org, push, schedule, stats, store, whatsapp
    from app.config import get_settings
    get_settings.cache_clear()
    # wie im laufenden Dienst: die Tabellen der anderen Module gibt es (Python legt sie beim ersten Gebrauch an)
    org._db(); org._nope_db(); push._db(); keep._db(); igstories._db(); whatsapp._db(); schedule._tbl(); stats._db()
    ops = json.load(open(ops_file))
    vars_path = os.path.join(data_dir, "vars.json")
    vars_ = json.load(open(vars_path)) if os.path.exists(vars_path) else {}
    res = []
    for i in range(lo, min(hi, len(ops))):
        o = ops[i]
        args = subst(o.get("args", []), vars_)
        kw = subst(o.get("kw", {}), vars_)
        r: dict = {}
        try:
            if o["fn"] == "sql":
                with store._lock:
                    d = store.db()
                    d.execute(args[0], args[1] if len(args) > 1 else [])
                    d.commit()
                out = None
            elif o["fn"] == "query":
                with store._lock:
                    out = [list(row) for row in store.db().execute(args[0], args[1] if len(args) > 1 else []).fetchall()]
            else:
                out = getattr(store, o["fn"])(*args, **kw)
                if o["fn"] in ("sync_transcripts", "mark_agent_sent"):
                    out = args[-1]   # arbeitet an den übergebenen Nachrichten
            if "as" in o:
                vars_[o["as"]] = out
            out = norm(out)
            if o.get("keys_only"):
                out = sorted(out)
            if o.get("drop"):
                out = drop_keys(out, set(o["drop"]))
            r = {"i": i, "fn": o["fn"], "mask": bool(o.get("mask")), "r": None if o.get("mask") else out}
        except Exception as e:   # noqa: BLE001
            r = {"i": i, "fn": o["fn"], "mask": False, "err": type(e).__name__}
        res.append(r)
    json.dump(vars_, open(vars_path, "w"))
    json.dump(res, open(out_file, "w"), ensure_ascii=False)


def verify(data_dir: str) -> None:
    c = sqlite3.connect(os.path.join(data_dir, "chats.db"))
    ok = c.execute("PRAGMA integrity_check").fetchone()[0]
    assert ok == "ok", ok
    print(json.dumps({"integrity": ok, "tables": sorted(r[0] for r in c.execute("SELECT name FROM sqlite_master WHERE type='table'"))}))


def python_schema(data_dir: str) -> None:
    """Legt alle Tabellen so an, wie Python es tut (jedes Modul ruft sein `_db()`), und gibt Tabellen mit Spalten aus."""
    os.environ["DATA_DIR"] = data_dir
    sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "..", ".."))
    from app import igstories, keep, org, push, schedule, stats, store, whatsapp
    from app.config import get_settings
    get_settings.cache_clear()
    store._files()
    store.index_files()
    store._stickers(); store._names(); store._avatars(); store._merges(); store._drafts(); store._bm(); store._agent(); store._hidden(); store._kv(); store._bgs()
    org._db(); org._nope_db(); push._db(); keep._db(); igstories._db(); whatsapp._db(); schedule._tbl(); stats._db()
    c = store.db()
    c.commit()
    out = {}
    for name, sql in c.execute("SELECT name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name"):
        cols = [list(r[1:]) for r in c.execute(f"PRAGMA table_info({name})")] if sql and sql.startswith("CREATE TABLE") else None
        out[name] = {"sql": " ".join((sql or "").split()), "cols": cols}
    json.dump(out, sys.stdout, ensure_ascii=False)


if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "dump":
        json.dump(ops_list(), open(sys.argv[2], "w"), ensure_ascii=False)
    elif cmd == "run":
        run(sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5]), sys.argv[6])
    elif cmd == "verify":
        verify(sys.argv[2])
    elif cmd == "schema":
        python_schema(sys.argv[2])
