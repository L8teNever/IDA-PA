"""Rust-Anbindung für Chat-Statistiken (libida_stats.so via ctypes, Fallback auf den statischen Rust-Worker)."""
import ctypes
import json
import logging
import os
import shutil
import struct
import subprocess
import threading
from pathlib import Path

log = logging.getLogger("ida.chats.stats.rs")

_RUST_DIR = Path(__file__).resolve().parents[1] / "rust"
_LIB_LOCK = threading.Lock()
_LIB = None
_WORKER_LOCK = threading.Lock()
_WORKER: subprocess.Popen | None = None
_BACKEND_KIND = ""  # "cdylib" | "worker"


def _src_mtime() -> float:
    return max((f.stat().st_mtime for f in (_RUST_DIR / "src").rglob("*.rs")), default=0.0)


def _fresh(p: Path) -> bool:
    """Ein lokaler Build in rust/target, der älter ist als der Rust-Code, rechnet mit alter Logik (still falsche Statistik/Tests).
    Mit cargo wird er dann neu gebaut; ohne cargo bleibt er nutzbar, aber mit Warnung. Fertige Dateien außerhalb von target (Docker) gelten immer."""
    if _RUST_DIR / "target" not in p.parents or p.stat().st_mtime >= _src_mtime():
        return True
    if _cargo_bin():
        log.info("Rust-Statistik: %s ist älter als rust/src, baue neu", p.name)
        return False
    log.warning("Rust-Statistik: %s ist älter als rust/src und cargo fehlt – rechnet evtl. mit alter Logik", p.name)
    return True


def _find_cdylib(stale: bool = False) -> Path | None:
    env = os.environ.get("IDA_STATS_LIB", "").strip()
    cands = [
        *([] if not env else [Path(env)]),
        _RUST_DIR / "libida_stats.so",
        _RUST_DIR / "target" / "release" / "libida_stats.so",
    ]
    for p in cands:
        if p.is_file() and (stale or _fresh(p)):
            return p
    return None


def _find_worker(stale: bool = False) -> Path | None:
    env = os.environ.get("IDA_STATS_WORKER", "").strip()
    cands = [
        *([] if not env else [Path(env)]),
        _RUST_DIR / "ida_stats_worker",
        _RUST_DIR / "target" / "x86_64-unknown-linux-musl" / "release" / "ida_stats_worker",
        _RUST_DIR / "target" / "release" / "ida_stats_worker",
    ]
    for p in cands:
        if p.is_file() and (stale or _fresh(p)):
            return p
    return None


def _cargo_bin() -> str | None:
    return shutil.which("cargo") or (str(Path.home() / ".cargo" / "bin" / "cargo") if (Path.home() / ".cargo" / "bin" / "cargo").is_file() else None)


def _try_build_cdylib() -> Path | None:
    cargo = _cargo_bin()
    cc = shutil.which("cc") or shutil.which("gcc") or shutil.which("clang")
    if not cargo or not cc or not (_RUST_DIR / "Cargo.toml").is_file():
        return None
    try:
        subprocess.run([cargo, "build", "--release", "--lib"], cwd=_RUST_DIR, check=True, capture_output=True, timeout=120)
    except Exception as e:  # noqa: BLE001
        log.debug("Rust cdylib build übersprungen: %s", e)
        return None
    return _find_cdylib()


def _try_build_worker() -> Path | None:
    cargo = _cargo_bin()
    if not cargo or not (_RUST_DIR / "Cargo.toml").is_file():
        return None
    env = dict(os.environ)
    # Falls kein System-cc vorhanden ist, nutzt musl-Target rust-lld direkt
    lld_dir = next(Path.home().glob(".rustup/toolchains/*/lib/rustlib/*/bin"), None)
    if lld_dir and (lld_dir / "rust-lld").is_file():
        env["PATH"] = f"{lld_dir}:{env.get('PATH', '')}"
        env["RUSTFLAGS"] = "-C linker=rust-lld -C linker-flavor=ld.lld"
        cmd = [cargo, "build", "--release", "--target", "x86_64-unknown-linux-musl", "--bin", "ida_stats_worker"]
    else:
        cmd = [cargo, "build", "--release", "--bin", "ida_stats_worker"]
    try:
        subprocess.run(cmd, cwd=_RUST_DIR, env=env, check=True, capture_output=True, timeout=120)
    except Exception as e:  # noqa: BLE001
        log.warning("Rust worker build fehlgeschlagen: %s", e)
        return None
    return _find_worker()


def _load_cdylib():
    global _LIB, _BACKEND_KIND
    if _LIB is not None:
        return _LIB
    p = _find_cdylib() or _try_build_cdylib() or _find_cdylib(stale=True)   # Neubau gescheitert: lieber alt als gar nicht
    if not p:
        return None
    lib = ctypes.CDLL(str(p))
    lib.ida_stats_compute.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    lib.ida_stats_compute.restype = ctypes.c_void_p
    lib.ida_stats_overview.argtypes = [ctypes.c_void_p, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)]
    lib.ida_stats_overview.restype = ctypes.c_void_p
    lib.ida_stats_free.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
    lib.ida_stats_free.restype = None
    _LIB = lib
    _BACKEND_KIND = "cdylib"
    return _LIB


def _ensure_worker() -> subprocess.Popen:
    global _WORKER, _BACKEND_KIND
    if _WORKER is not None and _WORKER.poll() is None:
        return _WORKER
    p = _find_worker() or _try_build_worker() or _find_worker(stale=True)
    if not p:
        raise RuntimeError("Weder libida_stats.so noch ida_stats_worker verfügbar")
    _WORKER = subprocess.Popen([str(p)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    _BACKEND_KIND = "worker"
    return _WORKER


def backend_name() -> str:
    """Gibt 'cdylib' oder 'worker' zurück (initialisiert die Rust-Engine falls nötig)."""
    with _LIB_LOCK:
        if _load_cdylib() is not None:
            return "cdylib"
    with _WORKER_LOCK:
        _ensure_worker()
        return "worker"


def _call_rust(op: int, payload: bytes) -> bytes:
    with _LIB_LOCK:
        lib = _load_cdylib()
    if lib is not None:
        fn = lib.ida_stats_compute if op == 1 else lib.ida_stats_overview
        buf = (ctypes.c_ubyte * len(payload)).from_buffer_copy(payload)
        out_len = ctypes.c_size_t(0)
        ptr = fn(ctypes.cast(buf, ctypes.c_void_p), len(payload), ctypes.byref(out_len))
        if not ptr:
            raise RuntimeError(f"Rust ida_stats op={op} fehlgeschlagen")
        try:
            return ctypes.string_at(ptr, out_len.value)
        finally:
            lib.ida_stats_free(ptr, out_len.value)

    with _WORKER_LOCK:
        for attempt in range(2):
            w = _ensure_worker()
            assert w.stdin is not None and w.stdout is not None
            try:
                w.stdin.write(struct.pack("<BI", op, len(payload)))
                w.stdin.write(payload)
                w.stdin.flush()
                hdr = _read_exact(w.stdout, 5)
                ok, n = struct.unpack("<BI", hdr)
                out = _read_exact(w.stdout, n) if n else b""
                if not ok:
                    raise RuntimeError(f"Rust worker op={op} lieferte Fehler")
                return out
            except (BrokenPipeError, EOFError, OSError):
                _close_worker()
                if attempt == 1:
                    raise
    raise RuntimeError("Rust worker nicht erreichbar")


def _read_exact(stream, n: int) -> bytes:
    chunks = []
    rem = n
    while rem > 0:
        b = stream.read(rem)
        if not b:
            raise EOFError("Rust worker beendet")
        chunks.append(b)
        rem -= len(b)
    return b"".join(chunks)


def _close_worker() -> None:
    global _WORKER
    if _WORKER is not None:
        try:
            _WORKER.kill()
            _WORKER.wait(timeout=1)
        except Exception:  # noqa: BLE001
            pass
        _WORKER = None


def _pack_bytes(buf: bytearray, b: bytes) -> None:
    buf.extend(struct.pack("<I", len(b)))
    buf.extend(b)


def _pack_str(buf: bytearray, s: str) -> None:
    _pack_bytes(buf, (s or "").encode("utf-8"))


def compute(
    members: list[str],
    kept_rows: list[tuple[str, str]] | None = None,
    msg_rows: list[tuple] | None = None,
) -> tuple[dict, bytes]:
    """Berechnet Chat-Statistiken komplett in Rust. Gibt `(stats_dict, raw_blob)` zurück."""
    kept = kept_rows or []
    msgs = msg_rows or []
    buf = bytearray()
    buf.extend(struct.pack("<I", len(members)))
    for m in members:
        _pack_str(buf, m)
    buf.extend(struct.pack("<II", len(kept), len(msgs)))
    for raw_json, sub in kept:
        _pack_str(buf, sub or "")
        jb = raw_json.encode("utf-8") if isinstance(raw_json, str) else bytes(raw_json)
        _pack_bytes(buf, jb)
    for r in msgs:
        # (chat, id, ts, at, mine, _sid, _sender, reply_to)
        _pack_str(buf, str(r[0] or ""))
        _pack_str(buf, str(r[1] or ""))
        buf.extend(struct.pack("<d", float(r[2] or 0.0)))
        _pack_str(buf, str(r[3] or ""))
        buf.append(1 if r[4] else 0)
        _pack_str(buf, str(r[7] or ""))

    res = _call_rust(1, bytes(buf))
    jlen = struct.unpack_from("<I", res, 0)[0]
    stats_json = res[4:4 + jlen].decode("utf-8")
    raw_blob = res[4 + jlen:]
    return json.loads(stats_json), raw_blob


def overview(units: list[dict]) -> dict:
    """Aggregiert vorberechnete Chat-Blobs in Rust zu einer Gesamt-Übersicht.
    Jedes Element in `units`: `{id, title, network, sub_nets: dict[sub_id, net_key], raw: bytes}`."""
    buf = bytearray()
    buf.extend(struct.pack("<I", len(units)))
    for u in units:
        _pack_str(buf, str(u["id"]))
        _pack_str(buf, str(u.get("title") or ""))
        _pack_str(buf, str(u.get("network") or ""))
        sn = u.get("sub_nets") or {}
        buf.extend(struct.pack("<I", len(sn)))
        for sid, nk in sn.items():
            _pack_str(buf, str(sid))
            _pack_str(buf, str(nk))
        _pack_bytes(buf, bytes(u["raw"]))
    res = _call_rust(2, bytes(buf))
    return json.loads(res.decode("utf-8"))
