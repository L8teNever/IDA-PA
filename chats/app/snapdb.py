"""Snap-Bilder aus Beeper Desktops eigener Datenbank. Beeper gibt Snaps zum einmal Ansehen („viewLimitedMedia“) über seine API
ohne Anhang heraus – obwohl Beeper Desktop das Bild hat und anzeigt. In seiner index.db (Tabelle mx_room_messages, Spalte
message → attachments) steht die mxc://-Adresse aber drin, und die lädt die API ganz normal (assets/serve).

Ist BEEPER_SSH gesetzt (ssh://Benutzer:Passwort@Host:Port des Windows-Rechners mit Beeper Desktop), fragt fetch_messages für
Snapchat-Bilder/-Videos ohne Anhang hier nach: per SSH läuft dort snapdb.ps1 (nur lesend, nur Windows-Bordmittel) und liefert
die Anhänge. Gefundenes wird gemerkt; nicht Gefundenes 60 s lang nicht erneut gefragt.

Lesebestätigungen: Bei Snapchat gibt Beepers API in „seen“ nur meine eigene heraus – ob die andere Person meinen Snap (oder
meine Nachricht) geöffnet hat, steht aber in index.db (mx_read_receipts). receipts() liest die eines Raums (gemerkt RECEIPT_S,
danach im Hintergrund frisch), apply() trägt sie bei meinen Nachrichten in „seen“ ein, was bis zu dem Zeitpunkt da war."""
import asyncio
import json
import logging
import re
import time
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import unquote, urlsplit

from .config import get_settings

log = logging.getLogger("chats.snapdb")

SCRIPT = Path(__file__).with_name("snapdb.ps1")
REMOTE = "ida-snapdb.ps1"        # liegt im Home-Ordner des Windows-Benutzers
MISS_S = 60.0
RECEIPT_S = 20.0                 # so lange gelten gelesene Lesebestätigungen eines Raums als frisch
ROOM = re.compile(r"^![A-Za-z0-9._=-]{1,120}:[A-Za-z0-9.-]{1,80}$")   # wie in snapdb.ps1
_rcpt: dict[str, tuple[float, dict[str, int]]] = {}   # Raum → (wann gelesen, {Nutzer-ID: Zeitpunkt in ms})
_rcpt_busy: dict[str, asyncio.Task] = {}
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


def parse_receipts(out: str) -> dict[str, int]:
    got: dict[str, int] = {}
    for line in out.splitlines():
        uid, _, ts = line.strip().partition("\t")
        if uid.startswith("R:@") and ts.isdigit():
            got[uid[2:]] = int(ts)
    return got


async def lookup(ids: list[str]) -> dict[str, list]:
    return parse(await run(f"-ids {','.join(ids)}")) if ids else {}


async def lookup_receipts(room: str) -> dict[str, int]:
    return parse_receipts(await run(f"-room {room}")) if ROOM.match(room) else {}


async def run(args: str) -> str:
    t = target()
    if not t:
        return ""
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
        r = await conn.run(f"powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File {REMOTE} {args}",
                           timeout=30, check=False)
    return str(r.stdout or "")


def parse_spaces(out: str) -> dict[str, dict]:
    """„S:Space-ID|Name<TAB>Raum-ID“ → {Space-ID: {"title", "rooms": [Raum-IDs]}}."""
    res: dict[str, dict] = {}
    for line in out.splitlines():
        head, _, room = line.partition("\t")
        if not head.startswith("S:") or not ROOM.match(room.strip()):
            continue
        sid, _, title = head[2:].partition("|")
        if not ROOM.match(sid):
            continue
        sp = res.setdefault(sid, {"title": title.strip(), "rooms": []})
        if room.strip() not in sp["rooms"]:
            sp["rooms"].append(room.strip())
    return res


async def spaces() -> dict[str, dict]:
    """WhatsApp-Communities aus Beepers Datenbank (communities.py); {} ohne BEEPER_SSH oder bei Fehlern."""
    if not target():
        return {}
    try:
        return parse_spaces(await run("-spaces 1"))
    except Exception as e:  # noqa: BLE001 – Windows-VM aus, SSH weg …
        log.info("Communities nicht lesbar: %s", e)
        return {}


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


# ---------------- Umfragen (WhatsApp/Signal) ----------------
# Beepers API liefert von einer Umfrage nur die Frage. In index.db (message → extra.poll) stehen Antworten, wie viele man wählen darf
# und die Stimmen: responses = {Antwort-ID: [Nutzer-IDs]}. Die Antwort-IDs nie selbst ausrechnen, sondern über answers[].id zuordnen.
POLL_S = 20.0                    # so lange gelten gelesene Stimmen als frisch (sie ändern sich, ohne dass eine neue Nachricht kommt)
_poll: dict[str, tuple[float, dict | None]] = {}   # Nachrichten-ID → (wann gelesen, Umfrage oder None)
_poll_busy: dict[frozenset, asyncio.Task] = {}


def parse_polls(out: str) -> dict[str, dict]:
    got: dict[str, dict] = {}
    for line in out.splitlines():
        head, _, js = line.strip().partition("\t")
        if not head.startswith("P:") or not head[2:].isdigit() or not js:
            continue
        try:
            p = json.loads(js)
        except ValueError:
            continue
        if isinstance(p, dict) and isinstance(p.get("answers"), list):
            got[head[2:]] = p
    return got


async def _load_polls(ids: list[str]) -> None:
    try:
        got = parse_polls(await asyncio.wait_for(run(f"-polls {','.join(ids)}"), 45))
    except Exception as e:  # noqa: BLE001 – ohne Ergebnisse weiter (Karte mit „In WhatsApp öffnen“)
        log.warning("Umfragen aus Beeper Desktop: %s", e)
        return
    now = time.monotonic()
    for i in ids:
        _poll[i] = (now, got.get(i))
    while len(_poll) > 3000:
        _poll.pop(next(iter(_poll)))


async def polls(ids: list[str], wait: float = 4.0) -> dict[str, dict]:
    """Umfragen aus Beepers Datenbank. Wie receipts(): Gemerktes sofort (Veraltetes im Hintergrund frisch), beim ersten Mal
    höchstens `wait` Sekunden warten – sonst kommen die Ergebnisse beim nächsten Laden."""
    ids = [i for i in dict.fromkeys(str(x) for x in ids) if i.isdigit()][:200]
    if not ids or not target():
        return {}
    now = time.monotonic()
    stale = [i for i in ids if now - _poll.get(i, (-1e9, None))[0] > POLL_S]
    if stale:
        key = frozenset(stale)
        task = _poll_busy.get(key)
        if not task or task.done():
            task = _poll_busy[key] = asyncio.create_task(_load_polls(stale))
            task.add_done_callback(lambda _t, k=key: _poll_busy.pop(k, None) if _poll_busy.get(k) is _t else None)
        if any(i not in _poll for i in stale):   # noch nie gelesen: kurz warten
            try:
                await asyncio.wait_for(asyncio.shield(task), wait)
            except (asyncio.TimeoutError, Exception):  # noqa: BLE001
                pass
    return {i: p for i in ids if (p := _poll.get(i, (0.0, None))[1])}


def shape_poll(p: dict, people: dict[str, dict]) -> dict:
    """Für die Seite: Frage, Antworten mit Stimmen und Namen; „Du“ für die eigene Stimme. people = chat_info()["people"]."""
    resp = p.get("responses") if isinstance(p.get("responses"), dict) else {}
    def who(u: str) -> tuple[str, bool]:
        q = people.get(u) or {}
        mine = bool(q.get("self")) or (not q and not u.endswith(":beeper.local"))   # eigenes Konto: @…:beeper.com
        return ("Du" if mine else q.get("name") or "Jemand"), mine
    opts, voters = [], set()
    for a in p.get("answers") or []:
        if not isinstance(a, dict):
            continue
        us = [u for u in resp.get(str(a.get("id") or ""), []) if isinstance(u, str)]
        names = [who(u) for u in us]
        voters.update(us)
        opts.append({"t": str(a.get("text") or "")[:300], "n": len(us), "me": any(m for _, m in names),
                     "who": [n for n, m in sorted(names, key=lambda x: not x[1])][:50]})
    return {"q": str(p.get("question") or "")[:2000], "max": int(p.get("maxSelections") or 1), "final": bool(p.get("isFinal")),
            "opts": opts[:20], "total": len(voters)}


async def _load_receipts(room: str) -> None:
    try:
        got = await asyncio.wait_for(lookup_receipts(room), 45)
    except Exception as e:  # noqa: BLE001 – ohne Lesebestätigung weiter
        log.warning("Lesebestätigungen aus Beeper Desktop: %s", e)
        got = _rcpt.get(room, (0.0, {}))[1]
    _rcpt[room] = (time.monotonic(), got)
    while len(_rcpt) > 500:
        _rcpt.pop(next(iter(_rcpt)))


async def receipts(room: str, wait: float = 4.0) -> dict[str, int]:
    """Lesebestätigungen eines Raums aus Beepers Datenbank. Gemerkte sofort (veraltete werden im Hintergrund erneuert); beim ersten
    Mal höchstens `wait` Sekunden warten, damit das Laden des Chats nie hängt – sonst kommen sie mit dem nächsten Abruf."""
    if not room or not ROOM.match(room) or not target():
        return {}
    hit = _rcpt.get(room)
    if hit and time.monotonic() - hit[0] < RECEIPT_S:
        return hit[1]
    task = _rcpt_busy.get(room)
    if not task or task.done():
        task = _rcpt_busy[room] = asyncio.create_task(_load_receipts(room))
        task.add_done_callback(lambda _t, r=room: _rcpt_busy.pop(r, None) if _rcpt_busy.get(r) is _t else None)
    if hit:
        return hit[1]
    try:
        await asyncio.wait_for(asyncio.shield(task), wait)
    except (asyncio.TimeoutError, Exception):  # noqa: BLE001
        pass
    return _rcpt.get(room, (0.0, {}))[1]


def _ms(at: object) -> int | None:
    if not isinstance(at, str) or not at:
        return None
    try:
        return int(datetime.fromisoformat(at.replace("Z", "+00:00")).timestamp() * 1000)
    except ValueError:
        return None


def apply(items: list[dict], rec: dict[str, int]) -> None:
    """Trägt bei meinen Nachrichten die Lesebestätigungen der anderen in „seen“ ein (Beepers Format {Nutzer-ID: Zeitpunkt}):
    wer bis zu einem Zeitpunkt gelesen hat, hat alles bis dahin gesehen. Bots der Brücke (z. B. @snapchatbot) zählen nicht."""
    if not rec:
        return
    me = {m.get("senderID") for m in items if isinstance(m, dict) and m.get("isSender") and m.get("senderID")}
    others = {u: ts for u, ts in rec.items() if u not in me and not u.split(":")[0].endswith("bot")}
    if not others:
        return
    for m in items:
        if not isinstance(m, dict) or not m.get("isSender") or (sent := _ms(m.get("timestamp"))) is None:
            continue
        seen = dict(m["seen"]) if isinstance(m.get("seen"), dict) else {}
        for u, ts in others.items():
            if ts >= sent and not seen.get(u):
                seen[u] = datetime.fromtimestamp(ts / 1000, timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")
        if seen:
            m["seen"] = seen
