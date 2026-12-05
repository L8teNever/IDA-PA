"""Plan 6.3: echte Datenbank (nur Kopien). Rust startet auf einer Kopie einer echten chats.db, danach öffnet Python dieselbe Datei
wieder. Verglichen werden: Antworten von Python auf der unberührten Kopie, von Rust und von Python nach Rust; dazu, was Rust in
der Datei geändert hat (Tabellen, Zeilen, Schema).

Aufruf (aus chats/):  CHATS_RS_BIN=server/target/debug/ida-chats /data/projects/.venv-chats/bin/python server/parity/realdb.py <chats.db> [-v]
Die Datei selbst wird nie geöffnet, nur kopiert.
"""
import hashlib
import json
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

import httpx

sys.path.insert(0, str(Path(__file__).parent))
from compare import A, Fake, show, start  # noqa: E402

VERBOSE = "-v" in sys.argv


def fingerprint(db: Path) -> dict:
    """{Tabelle: (Zeilen, Prüfsumme)} und das Schema."""
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    out = {}
    for (n,) in c.execute("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"):
        rows = sorted(repr(r) for r in c.execute(f'SELECT * FROM "{n}"'))
        out[n] = (len(rows), hashlib.sha256("\n".join(rows).encode()).hexdigest()[:16])
    schema = {n: s for n, s in c.execute("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL")}
    uv = c.execute("PRAGMA user_version").fetchone()[0]
    c.close()
    return {"tables": out, "schema": schema, "user_version": uv}


def requests_for(db: Path) -> list[tuple[str, str, dict]]:
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    one = lambda q: (c.execute(q).fetchone() or [None])[0]   # noqa: E731
    kept = one("SELECT id FROM kept ORDER BY rowid DESC LIMIT 1")
    stat = one("SELECT chat FROM chat_stats_sync ORDER BY rowid DESC LIMIT 1")
    merged = one("SELECT grp FROM merges LIMIT 1")
    c.close()
    R = [("GET", A + p, {}) for p in ("/health", "/ui", "/org", "/names", "/drafts", "/stickers", "/bookmarks", "/merges", "/pins", "/mutes", "/autoread",
                                       "/prefs", "/scheduled", "/stats/enabled", "/stats/overview", "/kept", "/igstories/tray", "/whatsapp/chats", "/codes",
                                       "/merges/dead", "/fcm", "/chats")]
    if kept:
        from urllib.parse import quote
        R += [("GET", f"{A}/chats/kept:{quote(kept, safe='')}/{x}", {}) for x in ("messages", "about", "pins")]
    if stat:
        R.append(("GET", f"{A}/chats/{stat}/stats", {}))
    if merged:
        R.append(("GET", f"{A}/chats/{merged}/messages", {}))
    return R


def run(kind: str, data_dir: Path, fake, reqs) -> list:
    proc, base = start(kind, data_dir, fake)
    import time
    time.sleep(3)   # erster Abgleich im Hintergrund (übernimmt u. a. Beeper-Sammelchats): sonst Wettlauf mit den ersten Anfragen
    try:
        with httpx.Client(base_url=base, timeout=60) as cl:
            out = []
            for m, p, kw in reqs:
                try:
                    out.append(show(cl.request(m, p, **kw)))
                except httpx.HTTPError as e:
                    out.append({"fehler": repr(e)})
            return out
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()


def main():
    src = Path([a for a in sys.argv[1:] if not a.startswith("-")][0])
    work = Path(tempfile.mkdtemp(prefix="chats-realdb-"))
    dirs = {k: work / k for k in ("py", "rs")}
    for d in dirs.values():
        d.mkdir()
        shutil.copy(src, d / "chats.db")
    before = fingerprint(dirs["rs"] / "chats.db")
    reqs = requests_for(dirs["rs"] / "chats.db")
    fake = Fake()
    res_py = run("py", dirs["py"], fake, reqs)
    res_rs = run("rs", dirs["rs"], fake, reqs)
    after = fingerprint(dirs["rs"] / "chats.db")
    after_py = fingerprint(dirs["py"] / "chats.db")
    res_py2 = run("py", dirs["rs"], fake, reqs)   # Python auf der Datei, die Rust benutzt hat
    res_pyb = run("py", dirs["py"], fake, reqs)   # zum Vergleich: Python ein zweites Mal auf seiner eigenen Datei

    print("Datei nach Rust:")
    changed = 0
    for n in sorted(set(before["tables"]) | set(after["tables"])):
        b, a = before["tables"].get(n), after["tables"].get(n)
        if b != a:
            changed += 1
            same = "wie Python" if after_py["tables"].get(n) == a else f"Python: {after_py['tables'].get(n)}"
            print(f"  geändert   {n}: {b} -> {a} ({same})")
    for n in sorted(set(before["schema"]) | set(after["schema"])):
        if before["schema"].get(n) != after["schema"].get(n):
            print(f"  Schema     {n}: {before['schema'].get(n)!r} -> {after['schema'].get(n)!r}")
    for n in ("kv", "chat_stats_cache"):
        rows = {}
        for k in ("py", "rs"):
            c = sqlite3.connect(f"file:{dirs[k] / 'chats.db'}?mode=ro", uri=True)
            rows[k] = {r[0]: r[1:] for r in c.execute(f'SELECT * FROM "{n}"')}
            c.close()
        for key in sorted(set(rows["py"]) | set(rows["rs"])):
            a, b = rows["py"].get(key), rows["rs"].get(key)
            if a != b:
                try:
                    ja, jb = json.loads(a[0]), json.loads(b[0])
                except (TypeError, ValueError, IndexError):
                    ja = jb = None
                if ja is not None and ja == jb:
                    cols = [i + 2 for i, (x, y) in enumerate(zip(a[1:], b[1:])) if x != y]
                    what = "Inhalt gleich (nur Reihenfolge/Schreibweise)" + (f", weitere Spalten verschieden: {cols} " + "; ".join(f"py {str(a[i-1])[:70]!s} rs {str(b[i-1])[:70]!s}" for i in cols) if cols else "")
                elif isinstance(ja, dict) and isinstance(jb, dict):
                    what = "abweichende Schlüssel: " + ", ".join(f"{k}: {ja.get(k)!r:.60} / {jb.get(k)!r:.60}" for k in sorted(set(ja) | set(jb)) if ja.get(k) != jb.get(k))
                else:
                    what = f"py {str(a)[:150]} | rs {str(b)[:150]}"
                print(f"  {n}[{key}]: {what}")
    print(f"  user_version {before['user_version']} -> {after['user_version']}; {changed} Tabellen geändert")

    diff = 0
    for (m, p, _), a, b, c, d in zip(reqs, res_py, res_rs, res_py2, res_pyb):
        same = a == b and c == d
        diff += not same
        print(("gleich     " if same else "ABWEICHEND ") + f"{m} {p}")
        if not same or VERBOSE:
            for k, v in (("py", a), ("rs", b), ("py nach rs", c), ("py nach py", d)):
                print(f"    {k}: {json.dumps(v, ensure_ascii=False)[:1200]}")
    print(f"\n{len(reqs)} Anfragen, {diff} abweichend")
    shutil.rmtree(work, ignore_errors=True)
    return 1 if diff else 0


if __name__ == "__main__":
    sys.exit(main())
