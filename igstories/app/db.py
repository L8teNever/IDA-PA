"""Gespeicherte Storys (igstories.db im Volume): bleiben auch, wenn sie gelöscht werden oder ablaufen – dann mit Zustand.
Jede Änderung bekommt eine fortlaufende Nummer (seq); IDA Chats holt nur, was seit seiner letzten Nummer neu ist."""
import json
import sqlite3
import threading
import time
from pathlib import Path

_lock = threading.RLock()
_db: sqlite3.Connection | None = None
_path: str = ""


def init(path: str) -> None:
    global _db, _path
    with _lock:
        if _db is not None and _path == path:
            return
        if path != ":memory:":
            Path(path).parent.mkdir(parents=True, exist_ok=True)
        _db = sqlite3.connect(path, check_same_thread=False)
        _path = path
        _db.execute("CREATE TABLE IF NOT EXISTS stories (pk TEXT PRIMARY KEY, user_pk TEXT, username TEXT, data TEXT, state TEXT,"
                    " taken_at INTEGER, expires_at INTEGER, seq INTEGER)")
        _db.execute("CREATE INDEX IF NOT EXISTS stories_seq ON stories (seq)")
        _db.execute("CREATE INDEX IF NOT EXISTS stories_user ON stories (user_pk, state)")
        _db.execute("CREATE TABLE IF NOT EXISTS users (username TEXT PRIMARY KEY, pk TEXT, full_name TEXT, latest INTEGER DEFAULT 0)")
        _db.execute("CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT)")
        _db.commit()


def _d() -> sqlite3.Connection:
    if _db is None:
        raise RuntimeError("db.init fehlt")
    return _db


def _next_seq(d: sqlite3.Connection) -> int:
    r = d.execute("SELECT v FROM meta WHERE k='seq'").fetchone()
    n = int(r[0]) + 1 if r else 1
    d.execute("INSERT OR REPLACE INTO meta (k, v) VALUES ('seq', ?)", (str(n),))
    return n


def get_meta(k: str, default: str = "") -> str:
    with _lock:
        r = _d().execute("SELECT v FROM meta WHERE k=?", (k,)).fetchone()
    return r[0] if r else default


def set_meta(k: str, v: str) -> None:
    with _lock:
        _d().execute("INSERT OR REPLACE INTO meta (k, v) VALUES (?, ?)", (k, v))
        _d().commit()


# ---------------- Nutzer (aus der Story-Leiste) ----------------
def put_user(username: str, pk: str, full_name: str = "") -> None:
    with _lock:
        _d().execute("INSERT INTO users (username, pk, full_name) VALUES (?,?,?) ON CONFLICT (username) DO UPDATE SET pk=excluded.pk,"
                     " full_name=CASE WHEN excluded.full_name != '' THEN excluded.full_name ELSE users.full_name END", (username, pk, full_name))
        _d().commit()


def users(names: list[str]) -> dict[str, dict]:
    if not names:
        return {}
    with _lock:
        rows = _d().execute(f"SELECT username, pk, full_name, latest FROM users WHERE username IN ({','.join('?' * len(names))})", names).fetchall()
    return {r[0]: {"pk": r[1], "full_name": r[2], "latest": int(r[3] or 0)} for r in rows}


def newest_taken(pk: str) -> int:
    """Zeitpunkt der neuesten Story, die von dieser Person wirklich gespeichert ist (0 = keine)."""
    with _lock:
        r = _d().execute("SELECT MAX(taken_at) FROM stories WHERE user_pk=?", (pk,)).fetchone()
    return int((r and r[0]) or 0)


def set_latest(username: str, latest: int) -> None:
    with _lock:
        _d().execute("UPDATE users SET latest=? WHERE username=?", (latest, username))
        _d().commit()


# ---------------- Storys ----------------
def known(pks: list[str]) -> set[str]:
    if not pks:
        return set()
    with _lock:
        return {r[0] for r in _d().execute(f"SELECT pk FROM stories WHERE pk IN ({','.join('?' * len(pks))})", pks).fetchall()}


def add(s: dict) -> bool:
    """Neue Story merken (Zustand live). False, wenn sie schon bekannt ist."""
    with _lock:
        d = _d()
        if d.execute("SELECT 1 FROM stories WHERE pk=?", (s["pk"],)).fetchone():
            return False
        d.execute("INSERT INTO stories (pk, user_pk, username, data, state, taken_at, expires_at, seq) VALUES (?,?,?,?,?,?,?,?)",
                  (s["pk"], s["user_pk"], s["username"], json.dumps(s, ensure_ascii=False), "live", s["taken_at"], s["expires_at"], _next_seq(d)))
        d.commit()
        return True


def set_tags(pk: str, tags: list[dict]) -> None:
    """Markierte Personen nachtragen (Markieren geht auch noch nach dem Posten). Nur bei Änderung eine neue Nummer."""
    with _lock:
        d = _d()
        r = d.execute("SELECT data FROM stories WHERE pk=?", (pk,)).fetchone()
        s = json.loads(r[0]) if r else None
        if s is None or s.get("tags") == tags:
            return
        d.execute("UPDATE stories SET data=?, seq=? WHERE pk=?", (json.dumps({**s, "tags": tags}, ensure_ascii=False), _next_seq(d), pk))
        d.commit()


def live_of(user_pks: list[str]) -> dict[str, list[str]]:
    """Gespeicherte, noch laufende Storys je Nutzer-pk."""
    if not user_pks:
        return {}
    out: dict[str, list[str]] = {}
    with _lock:
        for upk, pk in _d().execute(f"SELECT user_pk, pk FROM stories WHERE state='live' AND user_pk IN ({','.join('?' * len(user_pks))})", user_pks):
            out.setdefault(upk, []).append(pk)
    return out


def live_users() -> list[str]:
    with _lock:
        return [r[0] for r in _d().execute("SELECT DISTINCT user_pk FROM stories WHERE state='live' AND user_pk != ''")]


def set_state(pk: str, state: str) -> None:
    with _lock:
        d = _d()
        d.execute("UPDATE stories SET state=?, seq=? WHERE pk=? AND state != ?", (state, _next_seq(d), pk, state))
        d.commit()


def gone(pk: str, now: float | None = None) -> str:
    """Story fehlt in einer erfolgreichen Antwort: vor Ablauf = gelöscht, danach = abgelaufen."""
    now = time.time() if now is None else now
    with _lock:
        r = _d().execute("SELECT expires_at FROM stories WHERE pk=?", (pk,)).fetchone()
    state = "expired" if not r or now >= int(r[0] or 0) else "deleted"
    set_state(pk, state)
    return state


def expire_old(now: float | None = None) -> int:
    """Abgelaufene Storys ohne Anfrage an Instagram auf „abgelaufen“ setzen."""
    now = time.time() if now is None else now
    with _lock:
        pks = [r[0] for r in _d().execute("SELECT pk FROM stories WHERE state='live' AND expires_at > 0 AND expires_at <= ?", (int(now),))]
    for pk in pks:
        set_state(pk, "expired")
    return len(pks)


def changes(since: int, limit: int = 500) -> tuple[list[dict], int]:
    with _lock:
        rows = _d().execute("SELECT data, state, seq FROM stories WHERE seq > ? ORDER BY seq LIMIT ?", (since, limit)).fetchall()
        top = int(get_meta("seq", "0") or 0)
    out = []
    for data, state, seq in rows:
        try:
            s = json.loads(data)
        except ValueError:
            continue
        s.pop("img_url", None)
        s.pop("vid_url", None)
        out.append({**s, "state": state, "seq": int(seq)})
    return out, (int(rows[-1][2]) if rows and len(rows) == limit else top)
