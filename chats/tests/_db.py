"""Direkter Blick in die chats.db des Rust-Servers, den die Tests starten (DATA_DIR aus conftest). Nur Lesen/Schreiben von Tabellen –
so wie ein zweiter Prozess auf dieselbe Datei zugreift. Kein Nachbau von Server-Logik."""
import json
import os
import sqlite3
import threading
import time
from pathlib import Path
from types import SimpleNamespace


class _Store:
    _lock = threading.Lock()
    _db: sqlite3.Connection | None = None

    def data_dir(self) -> Path:
        return Path(os.environ["DATA_DIR"])

    def get_settings(self):
        return SimpleNamespace(data_dir=self.data_dir())

    def db(self) -> sqlite3.Connection:
        if self._db is None:
            self._db = sqlite3.connect(self.data_dir() / "chats.db", check_same_thread=False, timeout=10)
        return self._db

    @staticmethod
    def tkey(src: str) -> str:
        return str(src).split("?", 1)[0][:300]

    def transcripts(self, srcs: list[str]) -> dict[str, str]:
        keys = list({self.tkey(s) for s in srcs if s})
        if not keys:
            return {}
        with self._lock:
            return dict(self.db().execute(f"SELECT src, text FROM transcripts WHERE src IN ({','.join('?' * len(keys))})", keys).fetchall())

    def transcript_words(self, srcs: list[str]) -> dict[str, list]:
        keys = list({self.tkey(s) for s in srcs if s})
        if not keys:
            return {}
        with self._lock:
            rows = self.db().execute(f"SELECT src, words FROM transcripts WHERE src IN ({','.join('?' * len(keys))})", keys).fetchall()
        return {k: json.loads(w) for k, w in rows if w}

    def save_transcript(self, src: str, text: str, engine: str, lang: str = "", force: bool = False, words: list | None = None) -> None:
        with self._lock:
            self.db().execute(
                "INSERT INTO transcripts (src, text, engine, lang, at, words) VALUES (?,?,?,?,?,?) ON CONFLICT (src) DO UPDATE SET "
                "text=excluded.text, engine=excluded.engine, lang=excluded.lang, at=excluded.at, words=excluded.words" + ("" if force else " WHERE transcripts.text = ''"),
                (self.tkey(src), (text or "").strip(), engine, lang, time.time(), json.dumps(words, ensure_ascii=False, separators=(",", ":")) if words else ""))
            self.db().commit()

    def load_file(self, src: str) -> tuple[bytes, str] | None:
        with self._lock:
            d = self.db()
            r = d.execute("SELECT data, ct, ref FROM files WHERE src=?", (self.tkey(src),)).fetchone()
            if r and r[2]:   # gleiche Datei liegt schon einmal da
                k = d.execute("SELECT data FROM files WHERE src=?", (r[2],)).fetchone()
                r = (k[0], r[1], "") if k else None
        return (bytes(r[0]), r[1] or "application/octet-stream") if r else None


class _Kv:
    """Tabelle kv (z. B. ida_chat, ida_seen)."""

    def _kv(self, k: str) -> str:
        with store._lock:
            r = store.db().execute("SELECT v FROM kv WHERE k=?", (k,)).fetchone()
        return r[0] if r else ""

    def _kv_set(self, k: str, v: str) -> None:
        with store._lock:
            if v:
                store.db().execute("INSERT OR REPLACE INTO kv (k, v) VALUES (?, ?)", (k, v))
            else:
                store.db().execute("DELETE FROM kv WHERE k=?", (k,))
            store.db().commit()


store = _Store()
push = _Kv()
