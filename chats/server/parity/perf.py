"""Plan 6.4: kurzer Leistungsvergleich Python ↔ Rust gegen dieselben Ersatz-Server wie compare.py.
Misst je Server: Speicher im Leerlauf (RSS nach dem Start), Antwortzeiten (Median, p95) für /api/v1/chats und
/api/v1/chats/1/messages bei 200 Anfragen nacheinander, dazu 400 Anfragen mit 8 gleichzeitig.

Aufruf (aus chats/):  CHATS_RS_BIN=server/target/release/ida-chats /data/projects/.venv-chats/bin/python server/parity/perf.py
"""
import concurrent.futures
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import httpx

sys.path.insert(0, str(Path(__file__).parent))
from compare import A, Fake, seed, start  # noqa: E402


def rss_mb(pid: int) -> float:
    """RSS des Prozesses und aller Kinder (uvicorn startet keine, sicher ist sicher)."""
    total = 0
    pids = [pid]
    try:
        out = subprocess.run(["pgrep", "-P", str(pid)], capture_output=True, text=True).stdout.split()
        pids += [int(x) for x in out]
    except OSError:
        pass
    for p in pids:
        try:
            for line in open(f"/proc/{p}/status"):
                if line.startswith("VmRSS:"):
                    total += int(line.split()[1])
        except OSError:
            pass
    return total / 1024


def measure(base: str, path: str, n: int = 200) -> tuple[float, float]:
    with httpx.Client(base_url=base, timeout=30) as c:
        for _ in range(10):
            c.get(path)
        ts = []
        for _ in range(n):
            t = time.perf_counter()
            r = c.get(path)
            ts.append((time.perf_counter() - t) * 1000)
            assert r.status_code == 200, r.text
    ts.sort()
    return statistics.median(ts), ts[int(len(ts) * 0.95) - 1]


def parallel(base: str, path: str, n: int = 400, workers: int = 8) -> float:
    with httpx.Client(base_url=base, timeout=30, limits=httpx.Limits(max_connections=workers)) as c:
        t = time.perf_counter()
        with concurrent.futures.ThreadPoolExecutor(workers) as ex:
            list(ex.map(lambda _: c.get(path).status_code, range(n)))
        return n / (time.perf_counter() - t)


def main():
    fake = Fake()
    work = Path(tempfile.mkdtemp(prefix="chats-perf-"))
    seed_dir, _ = seed(fake, work)
    rows = []
    try:
        for kind in ("py", "rs"):
            d = work / kind
            shutil.copytree(seed_dir, d, ignore=shutil.ignore_patterns("*.log"))
            proc, base = start(kind, d, fake)
            try:
                time.sleep(3)
                idle = rss_mb(proc.pid)
                chats = measure(base, f"{A}/chats")
                msgs = measure(base, f"{A}/chats/1/messages")
                rps = parallel(base, f"{A}/chats/1/messages")
                busy = rss_mb(proc.pid)
                rows.append((kind, idle, busy, chats, msgs, rps))
            finally:
                proc.terminate()
                proc.wait(timeout=10)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print("| Server | RAM Leerlauf | RAM danach | /chats Median / p95 | /chats/1/messages Median / p95 | messages, 8 gleichzeitig |")
    print("|---|---|---|---|---|---|")
    for kind, idle, busy, c, m, rps in rows:
        print(f"| {'Python' if kind == 'py' else 'Rust'} | {idle:.0f} MB | {busy:.0f} MB | {c[0]:.1f} / {c[1]:.1f} ms | {m[0]:.1f} / {m[1]:.1f} ms | {rps:.0f} Anfragen/s |")


if __name__ == "__main__":
    main()
