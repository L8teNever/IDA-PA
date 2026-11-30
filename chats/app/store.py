"""Merkzettel für Nachrichten (SQLite in DATA_DIR): Was der Dienst einmal gesehen hat, bleibt hier liegen. Löscht jemand eine
Nachricht später, zeigt die Seite trotzdem, was drinstand. Außerdem: was du "für mich" gelöscht hast, bleibt ausgeblendet."""
import hashlib
import json
import logging
import re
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
        # Wörter mit Zeitpunkten (JSON [[Start s, Ende s, "Wort"], …], von Cloudflare): hebt beim Abspielen das gesprochene Wort hervor; leer = keine
        if "words" not in {r[1] for r in _db.execute("PRAGMA table_info(transcripts)")}:
            _db.execute("ALTER TABLE transcripts ADD COLUMN words TEXT DEFAULT ''")
        _db.commit()
    return _db


def remember(chat: str, items: list[dict]) -> None:
    rows = [(chat, str(m["id"]), m.get("at") or "", m.get("text") or "",   # Wort-Zeitpunkte nicht doppelt merken: die stehen schon in transcripts
             json.dumps([{k: v for k, v in f.items() if k != "words"} if isinstance(f, dict) else f for f in m.get("files") or []], ensure_ascii=False))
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


MAX_WORDS = 5000


def clean_words(words: object) -> list[list]:
    """[[Start s, Ende s, "Wort"], …] prüfen und kürzen; alles andere fällt raus."""
    out: list[list] = []
    for w in words[:MAX_WORDS] if isinstance(words, list) else []:
        try:
            a, b, t = float(w[0]), float(w[1]), str(w[2]).strip()[:80]
        except (TypeError, ValueError, IndexError, KeyError):
            continue
        if t and a >= 0:
            out.append([round(a, 2), round(max(a, b), 2), t])
    return out


def save_transcript(src: str, text: str, engine: str, lang: str = "", force: bool = False, words: list | None = None) -> None:
    """Text sichern (mit den Wort-Zeitpunkten, wenn es welche gibt). Ein vorhandener Text bleibt; nur ein leerer wird ersetzt (z. B. wenn Beeper
    den Text später nachliefert). force (neu umwandeln): der neue Text ersetzt immer – Text und Wörter immer zusammen, damit sie zueinander passen."""
    w = clean_words(words)
    with _lock:
        db().execute("INSERT INTO transcripts (src, text, engine, lang, at, words) VALUES (?,?,?,?,?,?) ON CONFLICT (src) DO UPDATE SET "
                     "text=excluded.text, engine=excluded.engine, lang=excluded.lang, at=excluded.at, words=excluded.words" + ("" if force else " WHERE transcripts.text = ''"),
                     (tkey(src), (text or "").strip()[:MAX_TRANSCRIPT], engine, lang, time.time(), json.dumps(w, ensure_ascii=False, separators=(",", ":")) if w else ""))
        db().commit()


def transcript_words(srcs: list[str]) -> dict[str, list]:
    """{Schlüssel: Wörter mit Zeitpunkten} – nur für Sprachnachrichten, zu denen es welche gibt."""
    keys = list({tkey(s) for s in srcs if s})
    out: dict[str, list] = {}
    with _lock:
        for i in range(0, len(keys), 400):
            part = keys[i:i + 400]
            for k, w in db().execute(f"SELECT src, words FROM transcripts WHERE words != '' AND src IN ({','.join('?' * len(part))})", part):
                try:
                    out[k] = json.loads(w)
                except ValueError:
                    pass
    return out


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
    words = transcript_words([f["src"] for f in files])
    for f in files:
        saved = got.get(tkey(f["src"]))
        if saved:
            f["transcript"] = saved
            if (w := words.get(tkey(f["src"]))):
                f["words"] = w   # die Seite hebt damit beim Abspielen das gesprochene Wort hervor
        elif f.get("transcript"):
            save_transcript(f["src"], f["transcript"], "beeper")


# ---------------- Snaps von anderen als Datei ----------------
# Beeper liefert einen Snap nur mit Bild, nachdem er in Beeper Desktop geöffnet wurde (SNAP-….jpg), und löscht die Datei später wieder.
# Darum sichert der Dienst sie gleich beim ersten Sehen hier (Volume chats-data); danach bleibt der Snap in der App sichtbar.
MAX_SNAP_FILE = 25 * 1024 * 1024


# Gleiche Dateien nur einmal (verlustfrei Platz sparen): h = SHA-256 des Inhalts. Die erste Zeile mit einem Inhalt hält die Daten
# (ref = ''), jede weitere gleiche Datei (weitergeleitet, mehrfach gesichert) hat leere Daten und ref = src dieser Zeile.
# Altbestand ohne h rechnet compact.py nach und nach im Hintergrund nach.
_files_ready: sqlite3.Connection | None = None   # Verbindung, für die Tabelle und Spalten schon geprüft sind


def _files() -> sqlite3.Connection:
    global _files_ready
    d = db()
    if _files_ready is not d:
        d.execute("CREATE TABLE IF NOT EXISTS files (src TEXT PRIMARY KEY, data BLOB NOT NULL, ct TEXT DEFAULT '', at REAL)")
        cols = {r[1] for r in d.execute("PRAGMA table_info(files)")}
        if "h" not in cols:
            d.execute("ALTER TABLE files ADD COLUMN h TEXT DEFAULT ''")
        if "ref" not in cols:
            d.execute("ALTER TABLE files ADD COLUMN ref TEXT DEFAULT ''")
        d.commit()
        _files_ready = d
    return d


# h und ref stehen in der Zeile hinter den Dateidaten: ohne Index müsste jede Suche danach alle Dateien (GB) durchlesen. Den Index baut
# compact.py einmal im Hintergrund (liest dabei einmal alles); bis dahin wird nur gespeichert, nicht nach Gleichem gesucht.
_files_indexed: sqlite3.Connection | None = None


def index_files() -> None:
    global _files_indexed
    with _lock:
        d = _files()
        d.execute("CREATE INDEX IF NOT EXISTS files_h ON files (h) WHERE h != ''")
        d.execute("CREATE INDEX IF NOT EXISTS files_ref ON files (ref) WHERE ref != ''")
        # Prüfsummen des Altbestands stehen hier statt in files.h: eine Zeile in files zu ändern schreibt die ganze Datei neu (Videos!)
        d.execute("CREATE TABLE IF NOT EXISTS files_hash (src TEXT PRIMARY KEY, h TEXT NOT NULL)")
        d.execute("CREATE INDEX IF NOT EXISTS files_hash_h ON files_hash (h)")
        d.commit()
        _files_indexed = d


def has_file(src: str) -> bool:
    with _lock:
        return _files().execute("SELECT 1 FROM files WHERE src=?", (tkey(src),)).fetchone() is not None


def load_file(src: str) -> tuple[bytes, str] | None:
    with _lock:
        d = _files()
        r = d.execute("SELECT data, ct, ref FROM files WHERE src=?", (tkey(src),)).fetchone()
        if r and r[2]:   # gleiche Datei liegt schon einmal da
            k = d.execute("SELECT data FROM files WHERE src=?", (r[2],)).fetchone()
            r = (k[0], r[1], "") if k else None
    return (bytes(r[0]), r[1] or "application/octet-stream") if r else None


def _keeper(d: sqlite3.Connection, h: str, src: str) -> str:
    if _files_indexed is not d:
        return ""
    r = d.execute("SELECT src FROM files WHERE h=? AND ref='' AND src!=? LIMIT 1", (h, src)).fetchone()
    if r:
        return r[0]
    r = d.execute("SELECT x.src FROM files_hash x JOIN files f ON f.src = x.src WHERE x.h=? AND x.src!=? LIMIT 1", (h, src)).fetchone()
    return r[0] if r else ""


def save_file(src: str, data: bytes, ct: str) -> None:
    if not data or len(data) > MAX_SNAP_FILE:
        return
    h = hashlib.sha256(data).hexdigest()
    with _lock:
        d = _files()
        k = _keeper(d, h, tkey(src))
        d.execute("INSERT OR IGNORE INTO files (src, data, ct, at, h, ref) VALUES (?,?,?,?,?,?)",
                  (tkey(src), b"" if k else data, ct, time.time(), h, k))
        d.commit()


_reader: tuple[str, sqlite3.Connection] | None = None   # eigene Verbindung nur zum Lesen: dedupe_files liest Dateien ohne das Schloss


def _read_conn() -> sqlite3.Connection | None:
    global _reader
    path = str(get_settings().data_dir / "chats.db")
    if _reader is None or _reader[0] != path:
        try:
            _reader = (path, sqlite3.connect(f"file:{path}?mode=ro", uri=True, check_same_thread=False, timeout=30))
        except sqlite3.Error:
            return None
    return _reader[1]


def dedupe_files(batch: int = 40) -> int:
    """Altbestand: die nächsten batch Dateien (nach rowid, Stand in kv „files_dedupe“) prüfen; gleiche Dateien verlieren ihre Kopie.
    Gibt die Zahl geprüfter zurück (0 = fertig). Lesen und Rechnen laufen über eine eigene Verbindung ohne das Schloss – der Dienst
    wartet nur auf das kurze Schreiben (vorher hielt jedes Video die ganze App auf)."""
    with _lock:
        d = _files()
        if _files_indexed is not d:
            return 0
        d.execute("CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT)")
        r = d.execute("SELECT v FROM kv WHERE k='files_dedupe'").fetchone()
        last = int(r[0]) if r and str(r[0]).isdigit() else 0
        rows = d.execute("SELECT rowid, src FROM files WHERE rowid > ? ORDER BY rowid LIMIT ?", (last, batch)).fetchall()
    rd = _read_conn()
    if rd is None or rd is d:   # ohne eigene Verbindung (z. B. Speicher nur im RAM): mit dem Schloss lesen
        rd = None
    hashes: dict[int, str] = {}
    for rowid, _src in rows:
        last = rowid
        if rd is not None:
            r = rd.execute("SELECT data, h, ref FROM files WHERE rowid=?", (rowid,)).fetchone()
        else:
            with _lock:
                r = d.execute("SELECT data, h, ref FROM files WHERE rowid=?", (rowid,)).fetchone()
        if not r or r[1] or r[2]:
            continue
        data = bytes(r[0])
        hashes[rowid] = hashlib.sha256(data).hexdigest() if data else "leer"
    with _lock:
        d = _files()
        for rowid, src in rows:
            h = hashes.get(rowid)
            if not h or not d.execute("SELECT 1 FROM files WHERE rowid=? AND src=?", (rowid, src)).fetchone():   # inzwischen gelöscht
                continue
            k = _keeper(d, h, src) if h != "leer" else ""
            if k:   # Kopie: Daten weg (das ist billig), zeigt auf die Zeile mit den Daten
                d.execute("UPDATE files SET data=?, h=?, ref=? WHERE rowid=?", (b"", h, k, rowid))
            else:   # einzig: nur die Prüfsumme merken, die Zeile selbst bleibt unangetastet
                d.execute("INSERT OR REPLACE INTO files_hash (src, h) VALUES (?, ?)", (src, h))
        if rows:
            d.execute("INSERT OR REPLACE INTO kv (k, v) VALUES ('files_dedupe', ?)", (str(last),))
        d.commit()
    return len(rows)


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


def sticker_id(data: bytes) -> str:
    import hashlib
    return hashlib.sha256(data).hexdigest()[:32]


def has_sticker(sid: str) -> bool:
    with _lock:
        return bool(_stickers().execute("SELECT 1 FROM stickers WHERE id=?", (sid,)).fetchone())


def add_sticker(data: bytes, ct: str, src: str = "") -> str:
    sid = sticker_id(data)
    with _lock:
        _stickers().execute("INSERT INTO stickers (id, data, ct, src, at) VALUES (?,?,?,?,?) ON CONFLICT (id) DO UPDATE SET at=excluded.at",
                            (sid, data, ct, src, time.time()))
        db().commit()
    return sid


def del_sticker(sid: str) -> None:
    with _lock:
        _stickers().execute("DELETE FROM stickers WHERE id=?", (sid,))
        db().commit()


# ---------------- Eigene Namen pro Chat (nur in IDA Chats; Beeper bleibt unberührt) ----------------
def _names() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS chat_names (chat TEXT PRIMARY KEY, name TEXT NOT NULL)")
    return d


def chat_names() -> dict[str, str]:
    with _lock:
        return {c: n for c, n in _names().execute("SELECT chat, name FROM chat_names") if n}


def chat_name(chat: str) -> str:
    with _lock:
        r = _names().execute("SELECT name FROM chat_names WHERE chat=?", (chat,)).fetchone()
    return r[0] if r and r[0] else ""


def set_chat_name(chat: str, name: str) -> str:
    val = re.sub(r"\s+", " ", name or "").strip()[:100]
    with _lock:
        d = _names()
        if val:
            d.execute("INSERT OR REPLACE INTO chat_names (chat, name) VALUES (?, ?)", (chat, val))
        else:
            d.execute("DELETE FROM chat_names WHERE chat=?", (chat,))
        d.commit()
    return val


# ---------------- Eigene Profilbilder pro Chat (Person, Gruppe oder zusammengeführter Chat; nur in IDA Chats) ----------------
def _avatars() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS chat_avatars (chat TEXT PRIMARY KEY, mime TEXT NOT NULL, data BLOB NOT NULL, v INTEGER NOT NULL)")
    return d


def chat_avatars() -> dict[str, int]:
    """Chat → Version (für die Bild-Adresse, damit ein neues Bild sofort statt aus dem Cache kommt)."""
    with _lock:
        return {c: v for c, v in _avatars().execute("SELECT chat, v FROM chat_avatars")}


def chat_avatar(chat: str) -> tuple[bytes, str] | None:
    with _lock:
        r = _avatars().execute("SELECT data, mime FROM chat_avatars WHERE chat=?", (chat,)).fetchone()
    return (bytes(r[0]), r[1]) if r else None


def set_chat_avatar(chat: str, data: bytes | None, mime: str = "") -> None:
    import time
    with _lock:
        d = _avatars()
        if data:
            d.execute("INSERT OR REPLACE INTO chat_avatars (chat, mime, data, v) VALUES (?,?,?,?)", (chat, mime, data, int(time.time())))
        else:
            d.execute("DELETE FROM chat_avatars WHERE chat=?", (chat,))
        d.commit()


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
        _names()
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
        cur_name = d.execute("SELECT name FROM merge_meta WHERE grp=?", (grp,)).fetchone()
        if not (cur_name and cur_name[0]):
            cnames = dict(d.execute(f"SELECT chat, name FROM chat_names WHERE chat IN ({','.join('?' * len(members))})", [m["id"] for m in members]).fetchall())
            inherited = next((cnames[m["id"]] for m in members if cnames.get(m["id"])), "")
            if inherited:
                d.execute("INSERT INTO merge_meta (grp, name) VALUES (?, ?) ON CONFLICT (grp) DO UPDATE SET name=excluded.name WHERE merge_meta.name=''", (grp, inherited))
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


def split(grp: str, chat: str | None = None) -> str | None:
    """Ganze Gruppe auflösen oder nur einen Chat herausnehmen. Gibt die ID der Gruppe danach zurück (None = aufgelöst).
    Die Gruppe heißt nach ihrem ersten Chat: wird genau der herausgenommen, heißt sie danach nach dem nächsten –
    sonst hätten der wieder einzelne Chat und die Gruppe dieselbe ID."""
    with _lock:
        d = _merges()
        rows = [c for (c,) in d.execute("SELECT chat FROM merges WHERE grp=? ORDER BY pos", (grp,))]
        if chat and chat in rows and len(rows) > 2:
            d.execute("DELETE FROM merges WHERE grp=? AND chat=?", (grp, chat))
            d.execute("UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN '' ELSE avatar END, send=CASE WHEN send=? THEN '' ELSE send END WHERE grp=?", (chat, chat, grp))
            if chat == grp:
                new = next(c for c in rows if c != chat)
                d.execute("UPDATE merges SET grp=? WHERE grp=?", (new, grp))
                d.execute("DELETE FROM merge_meta WHERE grp=?", (new,))
                d.execute("UPDATE merge_meta SET grp=? WHERE grp=?", (new, grp))
                grp = new
            d.commit()
            return grp
        if chat and chat not in rows:
            return grp if len(rows) > 1 else None
        d.execute("DELETE FROM merges WHERE grp=?", (grp,))   # alles aufheben – oder es bliebe nur ein Chat übrig
        d.execute("DELETE FROM merge_meta WHERE grp=?", (grp,))
        d.commit()
        return None


def _migrate_chat(d: sqlite3.Connection, old: str, new: str) -> None:
    """Einstellungen eines Chats (Startseite, Auto-Read, Stumm, Eigener Name, Listen) auf seinen Nachfolger übertragen."""
    if not old or not new or old == new:
        return
    tables = {r[0] for r in d.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    for tbl, cols in (("chat_vis", ("mode",)), ("autoread", ("mode",)), ("mutes", ("until",)), ("chat_names", ("name",))):
        if tbl in tables:
            row = d.execute(f"SELECT {', '.join(cols)} FROM {tbl} WHERE chat=?", (old,)).fetchone()
            if row:
                d.execute(f"INSERT OR IGNORE INTO {tbl} (chat, {', '.join(cols)}) VALUES ({','.join('?' * (1 + len(cols)))})", (new, *row))
                d.execute(f"DELETE FROM {tbl} WHERE chat=?", (old,))
    if "label_chats" in tables:
        d.execute("INSERT OR IGNORE INTO label_chats (label, chat, title, network) SELECT label, ?, title, network FROM label_chats WHERE chat=?", (new, old))
        d.execute("DELETE FROM label_chats WHERE chat=?", (old,))


def _migrate_ui_chat(d: sqlite3.Connection, pairs: list[tuple[str, str | None]]) -> bool:
    """Privat-Modus- und Hintergrund-Einstellungen pro Chat in ui_settings umschreiben oder bereinigen."""
    if not pairs:
        return False
    tables = {r[0] for r in d.execute("SELECT name FROM sqlite_master WHERE type='table'")}
    if "kv" not in tables:
        return False
    r = d.execute("SELECT v FROM kv WHERE k='ui_settings'").fetchone()
    if not r:
        return False
    try:
        ui = _ui_norm(json.loads(r[0] or "{}"))
    except ValueError:
        return False
    changed = False
    maps = [ui["pv"]["chats"], *(ui["bg"][k] for k in ("chats", "dims", "blurs", "poss", "follow", "infos", "info_dims"))]
    for old, new in pairs:
        for mp in maps:
            if old in mp:
                val = mp.pop(old)
                if new and new not in mp:
                    mp[new] = val
                changed = True
    if changed:
        ui["rev"] = int(ui.get("rev") or 0) + 1
        d.execute("INSERT INTO kv (k, v) VALUES ('ui_settings', ?) ON CONFLICT (k) DO UPDATE SET v=excluded.v",
                  (json.dumps(ui, ensure_ascii=False),))
    return changed


def replace_dead(ops: list[dict]) -> dict:
    """Tote Chats in Zusammenführungen ersetzen oder entfernen. Zieht Gruppen-ID, Metadaten, Chat- und UI-Einstellungen nach."""
    touched: list[str] = []
    ui_pairs: list[tuple[str, str | None]] = []
    with _lock:
        d = _merges()
        renamed: dict[str, str] = {}
        for op in ops:
            old = str(op.get("old") or "").strip()
            if not old:
                continue
            row = d.execute("SELECT grp FROM merges WHERE chat=?", (old,)).fetchone()
            if not row:
                continue
            grp = row[0]
            want_grp = str(op.get("grp") or "").strip()
            if want_grp and renamed.get(want_grp, want_grp) != grp:
                continue
            new = op.get("new")
            nid = str(new.get("id") or "").strip() if isinstance(new, dict) and new.get("id") else ""
            if nid:
                taken = d.execute("SELECT grp FROM merges WHERE chat=?", (nid,)).fetchone()
                if taken and taken[0] != grp:
                    nid = ""   # steckt schon in einer anderen Gruppe: toten nur sauber rausnehmen
            touched.append(old)
            if nid:
                touched.append(nid)
            same_grp = bool(nid and d.execute("SELECT 1 FROM merges WHERE grp=? AND chat=?", (grp, nid)).fetchone())
            if nid and not same_grp:
                d.execute("UPDATE merges SET chat=?, title=?, network=? WHERE grp=? AND chat=?",
                          (nid, (new.get("title") or "")[:300], (new.get("network") or "")[:100], grp, old))
                d.execute("UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN ? ELSE avatar END, "
                          "send=CASE WHEN send=? THEN ? ELSE send END WHERE grp=?", (old, nid, old, nid, grp))
            else:
                d.execute("DELETE FROM merges WHERE grp=? AND chat=?", (grp, old))
                d.execute("UPDATE merge_meta SET avatar=CASE WHEN avatar=? THEN ? ELSE avatar END, "
                          "send=CASE WHEN send=? THEN ? ELSE send END WHERE grp=?",
                          (old, nid if same_grp else "", old, nid if same_grp else "", grp))
            rem = [c for (c,) in d.execute("SELECT chat FROM merges WHERE grp=? ORDER BY pos", (grp,))]
            d.executemany("UPDATE merges SET pos=? WHERE grp=? AND chat=?", [(i, grp, c) for i, c in enumerate(rem)])
            if len(rem) < 2:
                if len(rem) == 1 and old == grp:
                    surv = rem[0]
                    _migrate_chat(d, old, surv)
                    ui_pairs.append((old, surv))
                    touched.append(surv)
                else:
                    ui_pairs.append((old, nid or None))
                d.execute("DELETE FROM merges WHERE grp=?", (grp,))
                d.execute("DELETE FROM merge_meta WHERE grp=?", (grp,))
            elif old == grp:
                new_grp = nid if (nid and not same_grp and nid in rem) else rem[0]
                if new_grp != grp:
                    d.execute("UPDATE merges SET grp=? WHERE grp=?", (new_grp, grp))
                    d.execute("DELETE FROM merge_meta WHERE grp=?", (new_grp,))
                    d.execute("UPDATE merge_meta SET grp=? WHERE grp=?", (new_grp, grp))
                    _migrate_chat(d, grp, new_grp)
                    ui_pairs.append((grp, new_grp))
                    renamed[grp] = new_grp
                    touched.append(new_grp)
                else:
                    ui_pairs.append((old, nid or None))
            else:
                ui_pairs.append((old, nid or None))
        ui_changed = _migrate_ui_chat(d, ui_pairs)
        d.commit()
    return {"touched": list(dict.fromkeys(touched)), "ui": ui_changed}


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
    keys = {tkey(s) for s in srcs}
    with _lock:
        d = _files()
        for k in keys:   # hält die Zeile die Daten für andere gleiche Dateien, übernimmt sie eine davon
            heirs = [r[0] for r in d.execute("SELECT src FROM files WHERE ref=?", (k,)) if r[0] not in keys]
            if heirs:
                d.execute("UPDATE files SET data=(SELECT data FROM files WHERE src=?), ref='' WHERE src=?", (k, heirs[0]))
                d.execute("UPDATE files SET ref=? WHERE ref=? AND src!=?", (heirs[0], k, heirs[0]))
        d.executemany("DELETE FROM files WHERE src=?", [(k,) for k in keys])
        if _files_indexed is d:
            d.executemany("DELETE FROM files_hash WHERE src=?", [(k,) for k in keys])
        d.commit()


# ---------------- Von Agenten gesendet (Routinen, Ida): beim Empfänger ganz normal, in der App als „Gesendet von …“ ----------------
AGENT_MATCH_S = 600   # so weit darf Beepers Zeitstempel vom Senden abweichen (Senden über Netzwerke dauert manchmal)
AGENT_KEEP_S = 2 * 86400   # nie zugeordnete Einträge (Senden fehlgeschlagen) fliegen nach 2 Tagen raus


_agent_db: sqlite3.Connection | None = None   # Tabelle für diese Verbindung schon angelegt/erweitert


def _agent() -> sqlite3.Connection:
    global _agent_db
    d = db()
    if _agent_db is not d:
        d.execute("CREATE TABLE IF NOT EXISTS agent_sent (n INTEGER PRIMARY KEY AUTOINCREMENT, chat TEXT, text TEXT, sent REAL, by TEXT, id TEXT DEFAULT '')")
        cols = {r[1] for r in d.execute("PRAGMA table_info(agent_sent)")}
        if "key" not in cols:   # eigene ID je Sendung (seit 30.11.2026); ältere Einträge behalten ''
            d.execute("ALTER TABLE agent_sent ADD COLUMN key TEXT DEFAULT ''")
        if "src" not in cols:   # Herkunft „routine:<id>“, „reminder:<id>“, „chat:<id>“ (seit 30.11.2026)
            d.execute("ALTER TABLE agent_sent ADD COLUMN src TEXT DEFAULT ''")
        d.execute("CREATE INDEX IF NOT EXISTS agent_sent_key ON agent_sent (key)")
        d.commit()
        _agent_db = d
    return d


def _norm(t: str) -> str:
    return re.sub(r"\s+", " ", str(t or "")).strip()


def note_agent_send(chat: str, text: str, by: str, src: str = "") -> str:
    """Merkt sich vor dem Senden: in diesem Chat schickt gleich der Agent `by` diesen Text. Gibt einen internen Schlüssel der Sendung zurück
    (`s…`, nur zum Binden, nicht nach außen). Beeper liefert beim Senden keine endgültige ID: api.send bindet die
    Sendung gleich danach an die echte Nachricht (bind_agent_sent), mark_agent_sent ordnet beim Laden über Text und Zeit zu,
    falls das nicht geklappt hat."""
    import secrets
    key = "s" + secrets.token_hex(8)
    with _lock:
        d = _agent()
        d.execute("DELETE FROM agent_sent WHERE id='' AND sent < ?", (time.time() - AGENT_KEEP_S,))
        d.execute("INSERT INTO agent_sent (chat, text, sent, by, key, src) VALUES (?,?,?,?,?,?)", (chat, _norm(text), time.time(), by.strip()[:60], key, src[:80]))
        d.commit()
    return key


def bind_agent_sent(key: str, mid: str) -> bool:
    """Sendung `key` gehört zur Beeper-Nachricht `mid`. Nur einmal und nur, wenn die Nachricht noch keiner anderen Sendung gehört."""
    if not key or not mid:
        return False
    with _lock:
        d = _agent()
        row = d.execute("SELECT chat, id FROM agent_sent WHERE key=?", (key,)).fetchone()
        if not row or row[1]:
            return bool(row and row[1] == mid)
        if d.execute("SELECT 1 FROM agent_sent WHERE chat=? AND id=?", (row[0], mid)).fetchone():
            return False
        d.execute("UPDATE agent_sent SET id=? WHERE key=?", (mid, key))
        d.commit()
    return True


def agent_sent(key: str) -> dict | None:
    """Eine Sendung über ihre eigene ID: Chat, echte Nachrichten-ID (leer, solange noch nicht zugeordnet), Agent, Zeit."""
    with _lock:
        row = _agent().execute("SELECT chat, id, by, sent, text FROM agent_sent WHERE key=?", (key,)).fetchone()
    return {"key": key, "chat": row[0], "id": row[1], "by": row[2], "sent": row[3], "text": row[4]} if row else None


def agent_bound(chat: str) -> set[str]:
    """Nachrichten-IDs in diesem Chat, die schon einer Sendung gehören."""
    with _lock:
        return {r[0] for r in _agent().execute("SELECT id FROM agent_sent WHERE chat=? AND id!=''", (chat,))}


def _ts(at: str) -> float | None:
    from datetime import datetime
    try:
        return datetime.fromisoformat(str(at).replace("Z", "+00:00")).timestamp()
    except ValueError:
        return None


def mark_agent_sent(chat: str, items: list[dict]) -> None:
    """Eigene Nachrichten, die ein Agent geschickt hat, bekommen „by“ (Name des Agenten). Einmal zugeordnet, gilt die echte ID."""
    if not chat or not any(m.get("mine") for m in items):
        return
    with _lock:
        rows = _agent().execute("SELECT n, text, sent, by, id, src FROM agent_sent WHERE chat=?", (chat,)).fetchall()
    if not rows:
        return
    by_id = {r[4]: (r[3], r[5] or "") for r in rows if r[4]}
    open_ = [list(r) for r in rows if not r[4]]
    done: list[tuple[str, int]] = []
    for m in items:
        if not m.get("mine") or not m.get("id"):
            continue
        mid = str(m["id"])
        if mid in by_id:
            m["by"], src = by_id[mid]
            if src:
                m["by_src"] = src   # Herkunft: die Seite bietet „Zur Routine“ / „Zur Aufgabe“ / „Zum Chat“ an
            continue
        t, at = _norm(m.get("text") or ""), _ts(m.get("at") or "")
        if not t or at is None:
            continue
        hit = min((r for r in open_ if r[1] == t and abs(at - r[2]) <= AGENT_MATCH_S), key=lambda r: abs(at - r[2]), default=None)
        if hit:
            m["by"] = hit[3]
            if hit[5]:
                m["by_src"] = hit[5]
            by_id[mid] = (hit[3], hit[5] or "")
            open_.remove(hit)
            done.append((mid, hit[0]))
    if done:
        with _lock:
            d = _agent()
            d.executemany("UPDATE agent_sent SET id=? WHERE n=?", done)
            d.commit()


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


# ---------------- Oberfläche (Privat-Modus & Hintergrund): auf allen Geräten synchron ----------------
MAX_BG_IMAGE = 10 * 1024 * 1024
_BG_POS = {"center", "top", "bottom", "left", "right", "left top", "right top", "left bottom", "right bottom"}


def _kv() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT)")
    return d


def _bgs() -> sqlite3.Connection:
    d = db()
    d.execute("CREATE TABLE IF NOT EXISTS bgs (id TEXT PRIMARY KEY, data BLOB NOT NULL, ct TEXT NOT NULL, at REAL)")
    return d


def save_bg_image(data: bytes, ct: str) -> str:
    import hashlib
    bid = hashlib.sha256(data).hexdigest()[:32]
    with _lock:
        _bgs().execute("INSERT INTO bgs (id, data, ct, at) VALUES (?,?,?,?) ON CONFLICT (id) DO UPDATE SET at=excluded.at",
                       (bid, data, ct, time.time()))
        db().commit()
    return bid


def load_bg_image(bid: str) -> tuple[bytes, str] | None:
    with _lock:
        r = _bgs().execute("SELECT data, ct FROM bgs WHERE id=?", (bid,)).fetchone()
    return (bytes(r[0]), r[1]) if r else None


def _clamp_int(v, lo: int, hi: int, default: int) -> int:
    try:
        return max(lo, min(hi, int(v)))
    except (ValueError, TypeError):
        return default


def _bg_ref(v, allow_none: bool = False) -> str:
    if isinstance(v, str):
        if v == "avatar" or (allow_none and v == "none"):
            return v
        if re.fullmatch(r"img:[0-9a-f]{32}", v):
            return v
    return ""


def _ui_default() -> dict:
    return {
        "rev": 0,
        "pv": {"on": False, "media": True, "names": False, "secs": 5, "start": False, "btn": False, "chats": {}},
        "bg": {"all": "", "chats": {}, "dim": 40, "dims": {}, "blur": -1, "blurs": {}, "pos": "center", "poss": {},
               "follow": {}, "info": False, "infos": {}, "info_dim": None, "info_dims": {}},
    }


def _ui_norm(raw: dict | None) -> dict:
    out = _ui_default()
    if not isinstance(raw, dict):
        return out
    out["rev"] = max(0, _clamp_int(raw.get("rev", 0), 0, 10**9, 0))
    rpv = raw.get("pv")
    if isinstance(rpv, dict):
        pv = out["pv"]
        for k in ("on", "media", "names", "start", "btn"):
            if k in rpv:
                pv[k] = bool(rpv[k])
        if "secs" in rpv:
            pv["secs"] = _clamp_int(rpv["secs"], 0, 3600, 5)
        if isinstance(rpv.get("chats"), dict):
            pv["chats"] = {str(k)[:300]: (1 if v else 0) for k, v in rpv["chats"].items() if k and v is not None}
    rbg = raw.get("bg")
    if isinstance(rbg, dict):
        bg = out["bg"]
        if "all" in rbg:
            bg["all"] = _bg_ref(rbg["all"], allow_none=False)
        if isinstance(rbg.get("chats"), dict):
            bg["chats"] = {str(k)[:300]: ref for k, v in rbg["chats"].items() if k and (ref := _bg_ref(v, allow_none=True))}
        if "dim" in rbg:
            bg["dim"] = _clamp_int(rbg["dim"], -60, 80, 40)
        if isinstance(rbg.get("dims"), dict):
            bg["dims"] = {str(k)[:300]: _clamp_int(v, -60, 80, 40) for k, v in rbg["dims"].items() if k and v is not None}
        if "blur" in rbg:
            bg["blur"] = _clamp_int(rbg["blur"], -1, 80, -1)
        if isinstance(rbg.get("blurs"), dict):
            bg["blurs"] = {str(k)[:300]: _clamp_int(v, -1, 80, -1) for k, v in rbg["blurs"].items() if k and v is not None}
        if rbg.get("pos") in _BG_POS:
            bg["pos"] = rbg["pos"]
        if isinstance(rbg.get("poss"), dict):
            bg["poss"] = {str(k)[:300]: v for k, v in rbg["poss"].items() if k and v in _BG_POS}
        if isinstance(rbg.get("follow"), dict):
            bg["follow"] = {str(k)[:300]: 1 for k, v in rbg["follow"].items() if k and v}
        if "info" in rbg:
            bg["info"] = bool(rbg["info"])
        if isinstance(rbg.get("infos"), dict):
            bg["infos"] = {str(k)[:300]: (1 if v else 0) for k, v in rbg["infos"].items() if k and v is not None}
        if "info_dim" in rbg:
            v = rbg["info_dim"]
            bg["info_dim"] = None if v is None or v == "" else _clamp_int(v, -60, 80, 40)
        if isinstance(rbg.get("info_dims"), dict):
            bg["info_dims"] = {str(k)[:300]: _clamp_int(v, -60, 80, 40) for k, v in rbg["info_dims"].items() if k and v is not None}
    return out


def ui_settings() -> dict:
    with _lock:
        r = _kv().execute("SELECT v FROM kv WHERE k='ui_settings'").fetchone()
    if not r:
        return _ui_default()
    try:
        return _ui_norm(json.loads(r[0] or "{}"))
    except ValueError:
        return _ui_default()


def save_ui_settings(patch: dict) -> dict:
    with _lock:
        d = _kv()
        r = d.execute("SELECT v FROM kv WHERE k='ui_settings'").fetchone()
        try:
            cur = _ui_norm(json.loads(r[0] or "{}") if r else None)
        except ValueError:
            cur = _ui_default()
        if isinstance(patch.get("pv"), dict):
            cur = _ui_norm({**cur, "pv": {**cur["pv"], **patch["pv"]}})
        if isinstance(patch.get("bg"), dict):
            cur = _ui_norm({**cur, "bg": {**cur["bg"], **patch["bg"]}})
        cur["rev"] = int(cur.get("rev") or 0) + 1
        d.execute("INSERT INTO kv (k, v) VALUES ('ui_settings', ?) ON CONFLICT (k) DO UPDATE SET v=excluded.v",
                  (json.dumps(cur, ensure_ascii=False),))
        used = {v[4:] for v in [cur["bg"]["all"], *cur["bg"]["chats"].values()] if isinstance(v, str) and v.startswith("img:")}
        bgs = _bgs()
        cutoff = time.time() - 300
        if used:
            bgs.execute(f"DELETE FROM bgs WHERE at < ? AND id NOT IN ({','.join('?' * len(used))})", [cutoff, *used])
        else:
            bgs.execute("DELETE FROM bgs WHERE at < ?", (cutoff,))
        d.commit()
        return cur
