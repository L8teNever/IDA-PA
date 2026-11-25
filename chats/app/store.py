"""Merkzettel für Nachrichten (SQLite in DATA_DIR): Was der Dienst einmal gesehen hat, bleibt hier liegen. Löscht jemand eine
Nachricht später, zeigt die Seite trotzdem, was drinstand. Außerdem: was du "für mich" gelöscht hast, bleibt ausgeblendet."""
import json
import logging
import sqlite3
import threading
import time

from .config import get_settings

log = logging.getLogger("chats.store")
_db: sqlite3.Connection | None = None
_lock = threading.Lock()


def db() -> sqlite3.Connection:
    global _db
    if _db is None:
        d = get_settings().data_dir
        try:
            d.mkdir(parents=True, exist_ok=True)
            _db = sqlite3.connect(d / "chats.db", check_same_thread=False)
        except (OSError, sqlite3.Error) as e:   # kein Volume: läuft weiter, merkt sich aber nur bis zum Neustart
            log.warning("Kein Speicher unter %s (%s) – Nachrichten nur im Arbeitsspeicher", d, e)
            _db = sqlite3.connect(":memory:", check_same_thread=False)
        _db.execute("CREATE TABLE IF NOT EXISTS msgs (chat TEXT, id TEXT, at TEXT, text TEXT, files TEXT, hidden INTEGER DEFAULT 0, PRIMARY KEY (chat, id))")
        # Frühere Fassungen bearbeiteter Nachrichten (älteste zuerst)
        _db.execute("CREATE TABLE IF NOT EXISTS edits (chat TEXT, id TEXT, n INTEGER, text TEXT, PRIMARY KEY (chat, id, n))")
        # Sprachnachrichten als Text (Beeper oder lokales Whisper): einmal umgewandelt, bleibt der Text hier im Volume liegen
        _db.execute("CREATE TABLE IF NOT EXISTS transcripts (src TEXT PRIMARY KEY, text TEXT NOT NULL, engine TEXT DEFAULT '', lang TEXT DEFAULT '', at REAL)")
        _db.commit()
    return _db


def remember(chat: str, items: list[dict]) -> None:
    rows = [(chat, str(m["id"]), m.get("at") or "", m.get("text") or "", json.dumps(m.get("files") or [], ensure_ascii=False))
            for m in items if m.get("id") and (m.get("text") or m.get("files"))]
    if rows:
        with _lock:
            # Hat sich der Text einer gemerkten Nachricht geändert (Bearbeitung), wandert die alte Fassung in den Verlauf
            old = {i: t for i, t in db().execute(f"SELECT id, text FROM msgs WHERE chat=? AND id IN ({','.join('?' * len(rows))})", [chat, *[r[1] for r in rows]])}
            for _, i, _, t, _ in rows:
                if old.get(i) and t and old[i] != t:
                    n = db().execute("SELECT COALESCE(MAX(n), 0) FROM edits WHERE chat=? AND id=?", (chat, i)).fetchone()[0]
                    last = db().execute("SELECT text FROM edits WHERE chat=? AND id=? AND n=?", (chat, i, n)).fetchone()
                    if not last or last[0] != old[i]:
                        db().execute("INSERT INTO edits (chat, id, n, text) VALUES (?,?,?,?)", (chat, i, n + 1, old[i]))
            db().executemany("INSERT INTO msgs (chat, id, at, text, files) VALUES (?,?,?,?,?) "
                             "ON CONFLICT (chat, id) DO UPDATE SET text=excluded.text, files=excluded.files", rows)
            db().commit()


def recall(chat: str, ids: list[str]) -> dict[str, dict]:
    """{Nachrichten-ID: {text, files, hidden}} für alles, was zu diesen IDs gemerkt ist."""
    if not ids:
        return {}
    with _lock:
        cur = db().execute(f"SELECT id, text, files, hidden FROM msgs WHERE chat=? AND id IN ({','.join('?' * len(ids))})", [chat, *map(str, ids)])
        return {i: {"text": t, "files": json.loads(f or "[]"), "hidden": bool(h)} for i, t, f, h in cur}


def history(chat: str, ids: list[str]) -> dict[str, list[str]]:
    """{Nachrichten-ID: [frühere Fassungen, älteste zuerst]} für bearbeitete Nachrichten."""
    out: dict[str, list[str]] = {}
    if not ids:
        return out
    with _lock:
        for i, t in db().execute(f"SELECT id, text FROM edits WHERE chat=? AND id IN ({','.join('?' * len(ids))}) ORDER BY id, n", [chat, *map(str, ids)]):
            out.setdefault(i, []).append(t)
    return out


def hide(chat: str, msg_id: str) -> None:
    with _lock:
        db().execute("INSERT INTO msgs (chat, id, at, text, files, hidden) VALUES (?,?,'','','[]',1) "
                     "ON CONFLICT (chat, id) DO UPDATE SET hidden=1, text='', files='[]'", (chat, str(msg_id)))
        db().commit()


# ---------------- Sprachnachrichten als Text ----------------
MAX_TRANSCRIPT = 20000


def tkey(src: str) -> str:
    """Schlüssel einer Sprachnachricht: ihre Adresse ohne die Verschlüsselungsangaben nach dem „?“ (die Datei bleibt dieselbe)."""
    return str(src).split("?", 1)[0][:300]


def transcripts(srcs: list[str]) -> dict[str, str]:
    """{Schlüssel: Text} für alles, was zu diesen Sprachnachrichten schon gespeichert ist. Ein leerer Text heißt: umgewandelt, aber nichts erkannt."""
    keys = list({tkey(s) for s in srcs if s})
    out: dict[str, str] = {}
    with _lock:
        for i in range(0, len(keys), 400):   # SQLite verträgt nur begrenzt viele Platzhalter
            part = keys[i:i + 400]
            out.update(db().execute(f"SELECT src, text FROM transcripts WHERE src IN ({','.join('?' * len(part))})", part).fetchall())
    return out


def save_transcript(src: str, text: str, engine: str, lang: str = "", force: bool = False) -> None:
    """Text sichern. Ein vorhandener Text bleibt; nur ein leerer wird ersetzt (z. B. wenn Beeper den Text später nachliefert).
    force (neu umwandeln): der neue Text ersetzt immer."""
    with _lock:
        db().execute("INSERT INTO transcripts (src, text, engine, lang, at) VALUES (?,?,?,?,?) ON CONFLICT (src) DO UPDATE SET "
                     "text=excluded.text, engine=excluded.engine, lang=excluded.lang, at=excluded.at" + ("" if force else " WHERE transcripts.text = ''"),
                     (tkey(src), (text or "").strip()[:MAX_TRANSCRIPT], engine, lang, time.time()))
        db().commit()


def count_transcripts() -> int:
    with _lock:
        return db().execute("SELECT COUNT(*) FROM transcripts").fetchone()[0]


def sync_transcripts(items: list[dict]) -> None:
    """Sprachnachrichten in geladenen Nachrichten: den gespeicherten Text einsetzen. Bringt Beeper selbst einen mit und er ist noch nicht gesichert,
    wird er jetzt gesichert – Beeper schaltet die Umwandlung bald ab, danach wäre er sonst weg."""
    files = [f for m in items for f in m.get("files") or [] if f.get("kind") == "audio" and f.get("src")]
    if not files:
        return
    got = transcripts([f["src"] for f in files])
    for f in files:
        saved = got.get(tkey(f["src"]))
        if saved:
            f["transcript"] = saved
        elif f.get("transcript"):
            save_transcript(f["src"], f["transcript"], "beeper")


# ---------------- Snaps von anderen als Datei ----------------
# Beeper liefert einen Snap nur mit Bild, nachdem er in Beeper Desktop geöffnet wurde (SNAP-….jpg), und löscht die Datei später wieder.
# Darum sichert der Dienst sie gleich beim ersten Sehen hier (Volume chats-data); danach bleibt der Snap in der App sichtbar.
MAX_SNAP_FILE = 25 * 1024 * 1024


def _files() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS files (src TEXT PRIMARY KEY, data BLOB NOT NULL, ct TEXT DEFAULT '', at REAL)")
    return d


def has_file(src: str) -> bool:
    with _lock:
        return _files().execute("SELECT 1 FROM files WHERE src=?", (tkey(src),)).fetchone() is not None


def load_file(src: str) -> tuple[bytes, str] | None:
    with _lock:
        r = _files().execute("SELECT data, ct FROM files WHERE src=?", (tkey(src),)).fetchone()
    return (bytes(r[0]), r[1] or "application/octet-stream") if r else None


def save_file(src: str, data: bytes, ct: str) -> None:
    if not data or len(data) > MAX_SNAP_FILE:
        return
    with _lock:
        _files().execute("INSERT OR IGNORE INTO files (src, data, ct, at) VALUES (?,?,?,?)", (tkey(src), data, ct, time.time()))
        db().commit()


# ---------------- Sticker-Favoriten ----------------
# Lange auf einen Sticker drücken → „Zu Favoriten“. Die Datei selbst wird hier gesichert (Volume chats-data), damit der Favorit bleibt,
# auch wenn Beeper die Nachricht oder Datei später nicht mehr hat. Gleiche Datei = gleiche ID (SHA-256), doppelt geht also nicht.
MAX_STICKER = 2 * 1024 * 1024


def _stickers() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS stickers (id TEXT PRIMARY KEY, data BLOB NOT NULL, ct TEXT NOT NULL, src TEXT DEFAULT '', at REAL)")
    return d


def stickers() -> list[dict]:
    """Alle Favoriten, zuletzt hinzugefügte zuerst (ohne die Datei)."""
    with _lock:
        return [{"id": i, "ct": c, "src": s} for i, c, s in _stickers().execute("SELECT id, ct, src FROM stickers ORDER BY at DESC")]


def sticker(sid: str) -> tuple[bytes, str] | None:
    with _lock:
        r = _stickers().execute("SELECT data, ct FROM stickers WHERE id=?", (sid,)).fetchone()
    return (bytes(r[0]), r[1]) if r else None


def add_sticker(data: bytes, ct: str, src: str = "") -> str:
    import hashlib
    sid = hashlib.sha256(data).hexdigest()[:32]
    with _lock:
        _stickers().execute("INSERT INTO stickers (id, data, ct, src, at) VALUES (?,?,?,?,?) ON CONFLICT (id) DO UPDATE SET at=excluded.at",
                            (sid, data, ct, src, time.time()))
        db().commit()
    return sid


def del_sticker(sid: str) -> None:
    with _lock:
        _stickers().execute("DELETE FROM stickers WHERE id=?", (sid,))
        db().commit()


# ---------------- Zusammengeführte Chats (nur in IDA Chats; Beeper bleibt unberührt) ----------------
def _merges() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS merges (chat TEXT PRIMARY KEY, grp TEXT, title TEXT, network TEXT, pos INTEGER)")
    # Einstellungen einer Gruppe: eigener Name, Chat fürs Profilbild, Chat, über den standardmäßig gesendet wird
    d.execute("CREATE TABLE IF NOT EXISTS merge_meta (grp TEXT PRIMARY KEY, name TEXT DEFAULT '', avatar TEXT DEFAULT '', send TEXT DEFAULT '')")
    return d


def metas() -> dict[str, dict]:
    with _lock:
        rows = _merges().execute("SELECT grp, name, avatar, send FROM merge_meta").fetchall()
    return {g: {"name": n or "", "avatar": a or "", "send": s or ""} for g, n, a, s in rows}


def set_meta(grp: str, **kw) -> None:
    keys = [k for k in ("name", "avatar", "send") if kw.get(k) is not None]
    if not keys:
        return
    with _lock:
        d = _merges()
        d.execute("INSERT INTO merge_meta (grp) VALUES (?) ON CONFLICT (grp) DO NOTHING", (grp,))
        d.execute(f"UPDATE merge_meta SET {', '.join(k + '=?' for k in keys)} WHERE grp=?", [kw[k] for k in keys] + [grp])
        d.commit()


def groups() -> dict[str, list[dict]]:
    """{Gruppen-ID (= erster Chat): [{id, title, network}, …]}"""
    with _lock:
        rows = _merges().execute("SELECT grp, chat, title, network FROM merges ORDER BY grp, pos").fetchall()
    out: dict[str, list[dict]] = {}
    for g, c, t, n in rows:
        out.setdefault(g, []).append({"id": c, "title": t or "", "network": n or ""})
    return {g: m for g, m in out.items() if len(m) > 1}


def group_of(chat: str) -> str | None:
    with _lock:
        r = _merges().execute("SELECT grp FROM merges WHERE chat=?", (chat,)).fetchone()
    return r[0] if r else None


def merge(chats: list[dict]) -> str:
    """Chats (und ihre bisherigen Gruppen) zu einer Gruppe zusammenlegen. Die Gruppe heißt nach dem ersten Chat."""
    with _lock:
        d = _merges()
        members: list[dict] = []
        for c in chats:
            g = d.execute("SELECT grp FROM merges WHERE chat=?", (c["id"],)).fetchone()
            olds = [{"id": i, "title": t, "network": n} for i, t, n in
                    d.execute("SELECT chat, title, network FROM merges WHERE grp=? ORDER BY pos", (g[0],))] if g else [c]
            for o in olds:
                if o["id"] == c["id"]:
                    o = {**o, **{k: v for k, v in c.items() if v}}
                if o["id"] not in {m["id"] for m in members}:
                    members.append(o)
        grp = members[0]["id"]
        olds = {g for (g,) in d.execute(f"SELECT DISTINCT grp FROM merges WHERE chat IN ({','.join('?' * len(members))})", [m["id"] for m in members])}
        if grp not in olds and olds:   # Einstellungen einer bisherigen Gruppe mitnehmen
            old = sorted(olds)[0]
            d.execute("INSERT OR REPLACE INTO merge_meta (grp, name, avatar, send) SELECT ?, name, avatar, send FROM merge_meta WHERE grp=?", (grp, old))
        d.executemany("INSERT INTO merges (chat, grp, title, network, pos) VALUES (?,?,?,?,?) ON CONFLICT (chat) DO UPDATE SET "
                      "grp=excluded.grp, title=excluded.title, network=excluded.network, pos=excluded.pos",
                      [(m["id"], grp, m.get("title") or "", m.get("network") or "", i) for i, m in enumerate(members)])
        d.commit()
    return grp


def replace_member(old: str, new: list[dict]) -> None:
    """Einen Chat einer Gruppe durch andere ersetzen, an seiner Stelle (Beeper-Sammelchat → die Chats dahinter). Die Gruppe behält ihre ID.
    Chats, die schon in einer anderen Gruppe sind, bleiben dort."""
    with _lock:
        d = _merges()
        r = d.execute("SELECT grp, pos FROM merges WHERE chat=?", (old,)).fetchone()
        if not r:
            return
        grp, pos = r
        taken = {c for (c,) in d.execute(f"SELECT chat FROM merges WHERE chat IN ({','.join('?' * len(new))})", [n["id"] for n in new])} if new else set()
        new = [n for n in new if n["id"] not in taken]
        rows = [c for (c,) in d.execute("SELECT chat FROM merges WHERE grp=? ORDER BY pos", (grp,))]
        d.execute("DELETE FROM merges WHERE chat=?", (old,))
        d.executemany("INSERT INTO merges (chat, grp, title, network, pos) VALUES (?,?,?,?,?)",
                      [(n["id"], grp, n.get("title") or "", n.get("network") or "", 0) for n in new])
        order = [c for c in rows if c != old]
        i = rows.index(old) if old in rows else len(order)
        order[i:i] = [n["id"] for n in new]
        d.executemany("UPDATE merges SET pos=? WHERE chat=?", [(k, c) for k, c in enumerate(order)])
        # war der alte Chat Profilbild oder Standard zum Senden: Profilbild vom ersten neuen, Senden zurück auf automatisch
        d.execute("UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN ? ELSE avatar END, send=CASE WHEN send=? THEN '' ELSE send END WHERE grp=?",
                  (old, new[0]["id"] if new else "", old, grp))
        if d.execute("SELECT COUNT(*) FROM merges WHERE grp=?", (grp,)).fetchone()[0] < 2:
            d.execute("DELETE FROM merges WHERE grp=?", (grp,))
            d.execute("DELETE FROM merge_meta WHERE grp=?", (grp,))
        d.commit()


def split(grp: str, chat: str | None = None) -> None:
    """Ganze Gruppe auflösen oder nur einen Chat herausnehmen."""
    with _lock:
        d = _merges()
        if chat and chat != grp:
            d.execute("DELETE FROM merges WHERE grp=? AND chat=?", (grp, chat))
        else:
            d.execute("DELETE FROM merges WHERE grp=?", (grp,))
        if d.execute("SELECT COUNT(*) FROM merges WHERE grp=?", (grp,)).fetchone()[0] < 2:
            d.execute("DELETE FROM merges WHERE grp=?", (grp,))
            d.execute("DELETE FROM merge_meta WHERE grp=?", (grp,))
        elif chat:   # herausgenommener Chat war Profilbild/Standard: zurück auf automatisch
            d.execute("UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN '' ELSE avatar END, send=CASE WHEN send=? THEN '' ELSE send END WHERE grp=?", (chat, chat, grp))
        d.commit()


# ---------------- Entwürfe ----------------
# Was im Eingabefeld steht und noch nicht gesendet ist. Die App schickt Entwürfe nur gesammelt, wenn man einen Chat verlässt oder die App
# in den Hintergrund geht – nicht beim Tippen. Ein leerer Text bleibt kurz als „gelöscht“ stehen, damit ein anderes Gerät seinen älteren Entwurf
# nicht wieder hochlädt. Neuer Zeitstempel gewinnt.
MAX_DRAFT = 8000
DRAFT_TOMB_DAYS = 30


def _drafts() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS drafts (chat TEXT PRIMARY KEY, text TEXT NOT NULL, at REAL NOT NULL)")
    return d


def drafts() -> dict[str, dict]:
    """{Chat: {t, at}} – auch gelöschte (t leer), damit Geräte ihren alten Stand verwerfen."""
    with _lock:
        return {c: {"t": t, "at": a} for c, t, a in _drafts().execute("SELECT chat, text, at FROM drafts")}


def save_drafts(items: dict[str, dict]) -> dict[str, dict]:
    """Nur übernehmen, was neuer ist als der gespeicherte Stand. Gibt den Stand danach zurück."""
    rows = [(str(c)[:300], str(v.get("t") or "")[:MAX_DRAFT], float(v.get("at") or 0)) for c, v in items.items() if c]
    with _lock:
        d = _drafts()
        if rows:
            d.executemany("INSERT INTO drafts (chat, text, at) VALUES (?,?,?) ON CONFLICT (chat) DO UPDATE SET text=excluded.text, at=excluded.at "
                          "WHERE excluded.at > drafts.at", rows)
        d.execute("DELETE FROM drafts WHERE text='' AND at < ?", ((time.time() - DRAFT_TOMB_DAYS * 86400) * 1000,))
        d.commit()
        return {c: {"t": t, "at": a} for c, t, a in d.execute("SELECT chat, text, at FROM drafts")}


# ---------------- Gemerkte Nachrichten (Lesezeichen) ----------------
# Pro Nachricht (echter Chat + echte ID) eine Kopie der Nachricht, damit die Liste ohne Beeper-Abfrage zeichnet, und eine eigene Notiz,
# über die die Suche die Nachricht auch findet („Arbeitszeiten“). Nur hier in IDA Chats, Beeper weiß davon nichts.
MAX_NOTE = 2000
MAX_BM_MSG = 40000


def _bm() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS bookmarks (chat TEXT, id TEXT, at TEXT DEFAULT '', saved REAL, note TEXT DEFAULT '', msg TEXT DEFAULT '{}', PRIMARY KEY (chat, id))")
    return d


def _bm_row(r) -> dict:
    chat, mid, at, saved, note, msg = r
    try:
        m = json.loads(msg or "{}")
    except ValueError:
        m = {}
    return {"chat": chat, "id": mid, "at": at, "saved": saved, "note": note or "", "msg": m if isinstance(m, dict) else {}}


def bookmarks(chats: list[str] | None = None, full: bool = True) -> list[dict]:
    """Gemerkte Nachrichten, neueste Nachricht zuerst; chats: nur diese Chats. full=False: ohne Nachrichtenkopie (für die Liste am Gerät)."""
    q = "SELECT chat, id, at, saved, note, " + ("msg" if full else "'{}'") + " FROM bookmarks"
    args: list = []
    if chats is not None:
        if not chats:
            return []
        q += f" WHERE chat IN ({','.join('?' * len(chats))})"
        args = list(chats)
    with _lock:
        rows = _bm().execute(q + " ORDER BY at DESC, saved DESC", args).fetchall()
    out = [_bm_row(r) for r in rows]
    if not full:
        for x in out:
            x.pop("msg", None)
    return out


def save_bookmark(chat: str, mid: str, msg: dict | None, note: str | None) -> dict:
    """Merken oder Notiz ändern. msg=None lässt die gespeicherte Kopie, note=None die Notiz stehen."""
    raw = json.dumps(msg, ensure_ascii=False) if isinstance(msg, dict) else None
    if raw is not None and len(raw) > MAX_BM_MSG:   # z. B. sehr langer Text: Kopie kürzen statt ablehnen
        m = dict(msg)
        m["text"] = str(m.get("text") or "")[:8000]
        m.pop("links", None)
        raw = json.dumps(m, ensure_ascii=False)[:MAX_BM_MSG]
        try:
            json.loads(raw)
        except ValueError:
            raw = json.dumps({"id": mid, "text": m["text"][:4000], "at": m.get("at") or ""}, ensure_ascii=False)
    at = str((msg or {}).get("at") or "")[:40] if isinstance(msg, dict) else None
    note_v = None if note is None else str(note).strip()[:MAX_NOTE]
    with _lock:
        d = _bm()
        d.execute("INSERT INTO bookmarks (chat, id, at, saved, note, msg) VALUES (?,?,?,?,?,?) ON CONFLICT (chat, id) DO UPDATE SET "
                  "at = COALESCE(?, bookmarks.at), note = COALESCE(?, bookmarks.note), msg = COALESCE(?, bookmarks.msg)",
                  (chat, mid, at or "", time.time() * 1000, note_v or "", raw or "{}", at, note_v, raw))
        d.commit()
        r = d.execute("SELECT chat, id, at, saved, note, msg FROM bookmarks WHERE chat=? AND id=?", (chat, mid)).fetchone()
    return _bm_row(r)


def del_bookmark(chat: str, mid: str) -> None:
    with _lock:
        d = _bm()
        d.execute("DELETE FROM bookmarks WHERE chat=? AND id=?", (chat, mid))
        d.commit()


def drop_files(srcs: list[str]) -> None:
    """Gesicherte Dateien wegwerfen (z. B. beim Löschen einer Chat-Sicherung)."""
    if not srcs:
        return
    with _lock:
        _files().executemany("DELETE FROM files WHERE src=?", [(tkey(s),) for s in srcs])
        db().commit()


# ---------------- Gelöschte Chats (keep.py): in der App ausgeblendet, bis etwas Neueres kommt ----------------
def _hidden() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS hidden_chats (chat TEXT PRIMARY KEY, at TEXT DEFAULT '', saved REAL)")
    return d


def hide_chat(chat: str, at: str) -> None:
    with _lock:
        _hidden().execute("INSERT OR REPLACE INTO hidden_chats (chat, at, saved) VALUES (?,?,?)", (chat, at, time.time()))
        db().commit()


def drop_hidden(items: list[dict]) -> list[dict]:
    """Chats ohne Gelöschte. Kommt nach dem Löschen eine neue Nachricht (at neuer), ist der Chat wieder da und der Eintrag weg."""
    with _lock:
        hid = dict(_hidden().execute("SELECT chat, at FROM hidden_chats").fetchall())
    if not hid:
        return items
    out, back = [], []
    for c in items:
        ids = [c.get("id"), *[m.get("id") for m in c.get("merged") or []]]
        cut = next((hid[i] for i in ids if i in hid), None)
        if cut is None:
            out.append(c)
        elif cut and (c.get("at") or "") > cut:
            out.append(c)
            back += [i for i in ids if i in hid]
    if back:
        with _lock:
            _hidden().executemany("DELETE FROM hidden_chats WHERE chat=?", [(i,) for i in back])
            db().commit()
    return out
