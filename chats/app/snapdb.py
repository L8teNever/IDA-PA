"""Snap-Bilder aus Beeper Desktops eigener Datenbank. Beeper gibt Snaps zum einmal Ansehen („viewLimitedMedia“) über seine API
ohne Anhang heraus – obwohl Beeper Desktop das Bild hat und anzeigt. In seiner index.db (Tabelle mx_room_messages, Spalte
message → attachments) steht die mxc://-Adresse aber drin, und die lädt die API ganz normal (assets/serve).

Ist BEEPER_SSH gesetzt (ssh://Benutzer:Passwort@Host:Port des Windows-Rechners mit Beeper Desktop), fragt fetch_messages für
Snapchat-Bilder/-Videos ohne Anhang hier nach: per SSH läuft dort snapdb.ps1 (nur lesend, nur Windows-Bordmittel) und liefert
die Anhänge. Gefundenes wird gemerkt; nicht Gefundenes 60 s lang nicht erneut gefragt."""
import asyncio
import json
import logging
import time
from pathlib import Path
from urllib.parse import unquote, urlsplit

from .config import get_settings

log = logging.getLogger("chats.snapdb")

SCRIPT = Path(__file__).with_name("snapdb.ps1")
REMOTE = "ida-snapdb.ps1"        # liegt im Home-Ordner des Windows-Benutzers
MISS_S = 60.0
_hit: dict[str, list] = {}       # Nachrichten-ID → Anhänge (bleibt)
_miss: dict[str, float] = {}     # Nachrichten-ID → wann zuletzt ohne Ergebnis
_lock = asyncio.Lock()
_ready: dict[str, str] = {}      # Ziel → Fassung des hochgeladenen Skripts


def target() -> dict | None:
    raw = get_settings().beeper_ssh.strip()
    if not raw:
        return None
    u = urlsplit(raw if "://" in raw else f"ssh://{raw}")
    if not u.hostname or not u.username:
        return None
    return {"host": u.hostname, "port": u.port or 22, "username": unquote(u.username), "password": unquote(u.password or "")}


def wants(m: dict) -> bool:
    """Snapchat-Bild/-Video, für das die API keinen Anhang liefert."""
    return ("snapchat" in (m.get("accountID") or "") and (m.get("type") or "").upper() in ("IMAGE", "VIDEO")
            and not m.get("attachments") and not m.get("isDeleted") and str(m.get("id") or "").isdigit())


def parse(out: str) -> dict[str, list]:
    got: dict[str, list] = {}
    for line in out.splitlines():
        mid, _, js = line.strip().partition("\t")
        if not mid.isdigit() or not js:
            continue
        try:
            att = json.loads(js)
        except ValueError:
            continue
        att = [a for a in att if isinstance(a, dict) and str(a.get("srcURL") or a.get("id") or "").startswith(("mxc://", "localmxc://"))] if isinstance(att, list) else []
        if att:
            got[mid] = att
    return got


async def lookup(ids: list[str]) -> dict[str, list]:
    t = target()
    if not t or not ids:
        return {}
    import asyncssh   # erst hier: ohne BEEPER_SSH wird es nie gebraucht
    key = f"{t['username']}@{t['host']}:{t['port']}"
    async with asyncssh.connect(t["host"], port=t["port"], username=t["username"], password=t["password"], known_hosts=None,
                                connect_timeout=8) as conn:
        body = SCRIPT.read_text(encoding="utf-8")
        if _ready.get(key) != body:   # Skript einmal pro Fassung hochladen
            async with conn.start_sftp_client() as sftp:
                async with sftp.open(REMOTE, "w") as f:
                    await f.write(body)
            _ready[key] = body
        r = await conn.run(f"powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File {REMOTE} -ids {','.join(ids)}",
                           timeout=30, check=False)
    return parse(str(r.stdout or ""))


async def fill(items: list[dict]) -> None:
    """Setzt bei Snaps ohne Anhang die Anhänge aus Beepers Datenbank ein (wenn BEEPER_SSH gesetzt ist)."""
    todo = [m for m in items if isinstance(m, dict) and wants(m)]
    if not todo or not target():
        return
    now = time.monotonic()
    ask = [str(m["id"]) for m in todo if str(m["id"]) not in _hit and now - _miss.get(str(m["id"]), -1e9) > MISS_S]
    if ask:
        async with _lock:
            ask = [i for i in ask if i not in _hit and now - _miss.get(i, -1e9) > MISS_S]   # inzwischen erledigt?
            if ask:
                try:
                    got = await asyncio.wait_for(lookup(ask[:100]), 45)
                except Exception as e:  # noqa: BLE001 – ohne Bild weiter, nie das Laden blockieren
                    log.warning("Snap-Bilder aus Beeper Desktop: %s", e)
                    got = {}
                for i in ask:
                    if i in got:
                        _hit[i] = got[i]
                        _miss.pop(i, None)
                    else:
                        _miss[i] = time.monotonic()
                while len(_hit) > 5000:
                    _hit.pop(next(iter(_hit)))
    for m in todo:
        m["_is_snap"] = True
        if (att := _hit.get(str(m["id"]))):
            m["attachments"] = att
