"""Der echte Chats-Dienst (TestClient) gegen einen Beeper-MCP-Ersatz."""
import base64
import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

CHATS = """# Chats

Found 2+ chats (showing 2)
Next page (older): cursor='abc', direction='before'

## Luka (chatID: 1)
Chat on snapchat with Luka, me.
**Type**: single
**Last Activity**: 2026-11-12T10:38:01.465Z

## Maurice (chatID: 2)
Chat on Beeper (Matrix) (matrix) with me. It has 4 unread messages.
**Type**: group
**Last Activity**: 2026-11-12T10:35:40.548Z
This chat is muted.
"""
MSGS = {"items": [
    {"id": "9", "timestamp": "2026-11-12T10:40:00Z", "senderID": "@luka:x", "senderName": "Luka", "type": "VOICE", "text": "", "isSender": False, "linkedMessageID": "8",
     "attachments": [{"srcURL": "mxc://x/voice?encryptedFileInfoJSON=abc", "type": "audio", "mimeType": "audio/ogg", "isVoiceNote": True, "duration": 12, "transcription": {"transcription": " Hallo Mama "}}],
     "reactions": [{"reactionKey": "👍", "isSender": True}, {"reactionKey": "👍"}]},
    {"id": "8", "timestamp": "2026-11-12T10:38:00Z", "senderID": "@me:x", "senderName": "me", "type": "TEXT", "text": "Hi", "isSender": True,
     "seen": {"@me:x": "2026-11-12T10:38:01Z", "@luka:x": "2026-11-12T10:39:30Z", "@anna:x": "2026-11-12T10:39:45Z"},
     "attachments": [{"srcURL": "mxc://x/img", "type": "img", "mimeType": "image/jpeg"}]}], "hasMore": True, "oldestCursor": "8", "newestCursor": "9"}
PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAH5H4tQAAAABJRU5ErkJggg=="


class FakeBeeper:
    def __init__(self):
        self.calls: list[tuple[str, dict]] = []
        self.served: list[str] = []
        self.rest: list[tuple] = []
        self.pinned: set[str] = {"2"}
        self.chats = CHATS
        self.msgs = MSGS
        # weitere Chats: id -> Antwort von /v1/chats/{id}/messages (erste Seite, danach leer) oder {"pages": {cursor: Seite}, "else": cursor}
        self.chat_msgs: dict[str, dict] = {}
        self.chat_meta: dict[str, dict] = {}  # weitere Chats: id -> Antwort von /v1/chats/{id}
        self.chat_list: list[dict] | None = None  # gesetzt: Antwort von /v1/chats (eine Seite) statt der fünf Standard-Chats
        self.chat_search: list[dict] | None = None  # gesetzt: /v1/chats/search findet daraus die Chats, deren Titel query enthält
        outer = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_GET(self):   # REST-API von Beeper Desktop (Profilbilder)
                from urllib.parse import parse_qs, urlparse
                u = urlparse(self.path)
                if self.headers.get("authorization") != "Bearer tok":
                    self.send_response(401); self.end_headers(); return
                cm = u.path.removeprefix("/v1/chats/").removesuffix("/messages")
                if u.path.endswith("/messages") and cm in outer.chat_msgs:
                    q = {k: v[0] for k, v in parse_qs(u.query).items()}
                    outer.calls.append(("rest_messages_" + cm, q))
                    e, cur = outer.chat_msgs[cm], q.get("cursor") or ""
                    if "pages" in e:
                        page = e["pages"].get(cur) or e["pages"][e["else"]]
                    else:
                        page = e if not cur else {"items": [], "hasMore": False}
                    out, ct = json.dumps(page).encode(), "application/json"
                elif u.path == "/v1/chats/search" and outer.chat_search is not None:
                    q = (parse_qs(u.query).get("query") or [""])[0].lower()
                    outer.calls.append(("chat_search", q))
                    out = json.dumps({"items": [c for c in outer.chat_search if q and q in c.get("title", "").lower()], "hasMore": False}).encode()
                    ct = "application/json"
                elif u.path.removeprefix("/v1/chats/") in outer.chat_meta:
                    out, ct = json.dumps(outer.chat_meta[u.path.removeprefix("/v1/chats/")]).encode(), "application/json"
                elif u.path == "/v1/chats/1/messages":
                    outer.calls.append(("rest_messages", {k: v[0] for k, v in parse_qs(u.query).items()}))
                    out, ct = json.dumps(outer.msgs).encode(), "application/json"
                elif u.path == "/v1/chats" and outer.chat_list is not None:
                    out, ct = json.dumps({"items": outer.chat_list, "hasMore": False}).encode(), "application/json"
                elif u.path == "/v1/chats":
                    out, ct = json.dumps({"items": [{"id": i, "title": f"Chat {i}", "accountID": "whatsapp", "type": "single", "lastActivity": "2026-11-12T10:00:00Z",
                                                     "unreadCount": 2, "isMuted": False, "isPinned": i in outer.pinned} for i in ("1", "2", "3", "4", "5")]}).encode(), "application/json"
                elif u.path == "/v1/chats/7":
                    out = json.dumps({"id": "7", "type": "group", "imgURL": "C:\\Users\\x\\grp.png", "participants": {"items": [
                        {"id": "@luka:x", "fullName": "Luka", "imgURL": "file:///C:/Users/x/luka.png"}, {"id": "@me:x", "isSelf": True, "imgURL": None}]}}).encode()
                    ct = "application/json"
                elif u.path == "/v1/chats/1":
                    out = json.dumps({"id": "1", "type": "single", "imgURL": None, "participants": {"items": [
                        {"id": "@me:x", "isSelf": True, "imgURL": "file:///C:/Users/x/me.png"}, {"id": "@luka:x", "imgURL": "file:///C:/Users/x/luka.png"}]}}).encode()
                    ct = "application/json"
                elif u.path == "/v1/assets/serve" and (parse_qs(u.query)["url"][0] in ("file:///C:/Users/x/grp.png", "file:///C:/Users/x/luka.png")
                                                       or "/BeeperTexts/media/" in parse_qs(u.query)["url"][0]):
                    outer.served.append(parse_qs(u.query)["url"][0])
                    out, ct = base64.b64decode(PNG), "application/octet-stream"
                else:
                    self.send_response(404); self.end_headers(); return
                self.send_response(200); self.send_header("content-type", ct); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

            def do_PATCH(self):
                body = json.loads(self.rfile.read(int(self.headers["content-length"])))
                outer.rest.append(("PATCH", self.path, body))
                cid = self.path.rsplit("/", 1)[1]
                (outer.pinned.add if body.get("isPinned") else outer.pinned.discard)(cid)
                out = b'{"id": "x"}'
                self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

            def do_PUT(self):
                body = json.loads(self.rfile.read(int(self.headers["content-length"])))
                outer.rest.append(("PUT", self.path, body))
                out = b'{"id": "9"}'
                self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

            def do_DELETE(self):
                outer.rest.append(("DELETE", self.path, None))
                out = b'{"success": true}'
                self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

            def do_POST(self):
                if self.path == "/v1/assets/upload":
                    raw = self.rfile.read(int(self.headers["content-length"]))
                    outer.rest.append(("UPLOAD", self.path, {"size": len(raw), "ct": self.headers["content-type"].split(";")[0], "raw": raw}))
                    out = b'{"uploadID": "up1", "fileName": "x"}'
                    self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)
                    return
                if self.path.startswith("/v1/"):
                    body = json.loads(self.rfile.read(int(self.headers["content-length"])))
                    outer.rest.append(("POST", self.path, body))
                    out = b'{"success": true, "pendingMessageID": "p7"}'
                    self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)
                    return
                return self.mcp()

            def mcp(self):
                if self.headers.get("authorization") != "Bearer tok":
                    self.send_response(401); self.end_headers(); return
                body = json.loads(self.rfile.read(int(self.headers["content-length"])))
                m, rid = body["method"], body.get("id")
                res: dict = {}
                if m == "initialize":
                    res = {"protocolVersion": "2025-03-26", "capabilities": {}}
                elif m == "tools/call":
                    n, a = body["params"]["name"], body["params"]["arguments"]
                    outer.calls.append((n, a))
                    if n == "search_chats":
                        res = {"content": [{"type": "text", "text": outer.chats}]}
                    elif n == "list_messages":
                        res = {"content": [{"type": "text", "text": json.dumps(outer.msgs)}]}
                    elif n == "get_attachment_image" and "voice" in a["srcURL"]:
                        res = {"content": [{"type": "audio", "data": base64.b64encode(bytes(range(200))).decode(), "mimeType": "audio/ogg"}]}
                    elif n == "get_attachment_image" and "page" in a["srcURL"]:
                        res = {"content": [{"type": "resource", "data": base64.b64encode(b"<script>x</script>").decode(), "mimeType": "text/html"}]}
                    elif n == "get_attachment_image":
                        res = {"content": [{"type": "image", "data": PNG, "mimeType": "image/png"}]}
                    elif n == "transcribe_voice_message":
                        res = {"content": [{"type": "text", "text": "Hallo Welt"}]}
                    else:
                        res = {"content": [{"type": "text", "text": "Sent message 99"}]}
                if rid is None:
                    self.send_response(202); self.end_headers(); return
                out = json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}).encode()
                self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("mcp-session-id", "s1")
                self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.srv.server_port}/mcp"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def last(self, name):
        return next(a for n, a in reversed(self.calls) if n == name)


class FakeWhisper:
    """Ersatz für den Dienst whisper: nimmt rohes Audio, antwortet {text, language}; `status` stellt 503 (Modell lädt) o. Ä. nach."""

    def __init__(self):
        self.calls: list[dict] = []
        self.status = 200
        self.text = "Hallo aus Whisper"
        self.delay = 0.0
        outer = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def reply(self, code, obj):
                out = json.dumps(obj).encode()
                self.send_response(code); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

            def do_GET(self):
                self.reply(200, {"ok": True, "status": "bereit", "error": "", "model": "large-v3-turbo"})

            def do_POST(self):
                raw = self.rfile.read(int(self.headers["content-length"]))
                outer.calls.append({"path": self.path, "size": len(raw), "ct": self.headers["content-type"]})
                time.sleep(outer.delay)
                if outer.status != 200:
                    return self.reply(outer.status, {"detail": "Modell lädt"})
                self.reply(200, {"text": outer.text, "language": "de", "duration": 1.0, "took": 0.1})

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.srv.server_port}"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()


@pytest.fixture(scope="session")
def fake():
    return FakeBeeper()


@pytest.fixture(scope="session")
def whisper():
    return FakeWhisper()


def pytest_configure(config):
    config.addinivalue_line("markers", "python_only: greift auf Python-Interna zu (monkeypatch auf app.*, store.* …) und läuft nicht gegen den Rust-Server (CHATS_RS_BIN)")


_RS_BASE: list[str] = []   # Adresse des laufenden Rust-Servers (für die Fixture fresh_list)


def _start_rust(env: dict):
    """Das Rust-Binary mit `env` starten (freier Port) und auf `health` warten. Liefert (Prozess, Adresse, Protokolldatei)."""
    import socket
    import subprocess
    import tempfile

    import httpx
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    log = tempfile.NamedTemporaryFile(prefix="chats-rs-", suffix=".log", delete=False)
    proc = subprocess.Popen([os.environ["CHATS_RS_BIN"], "--host", "127.0.0.1", "--port", str(port)], env=env, stdout=log, stderr=subprocess.STDOUT)
    base = f"http://127.0.0.1:{port}"
    for _ in range(300):
        if proc.poll() is not None:
            raise RuntimeError(f"Rust-Server beendet (Code {proc.returncode}), Protokoll: {log.name}")
        try:
            if httpx.get(f"{base}/api/v1/health", timeout=1).status_code == 200:
                return proc, base
        except httpx.HTTPError:
            time.sleep(0.1)
    _stop_rust(proc)
    raise RuntimeError(f"Rust-Server antwortet nicht, Protokoll: {log.name}")


def _stop_rust(proc) -> None:
    import subprocess
    proc.terminate()
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()


def rust_with_env(client, **extra):
    """Für Tests, die in Python Einstellungen umbiegen (monkeypatch auf get_settings()): gegen den Rust-Server einen zweiten Prozess mit
    denselben Variablen plus `extra` (gleiche chats.db) starten und `client` für die Dauer darauf zeigen lassen. Kontextmanager."""
    import contextlib

    @contextlib.contextmanager
    def cm():
        proc, base = _start_rust({**os.environ, **{k.upper(): v for k, v in extra.items()}})
        old, old_rs = client.base_url, list(_RS_BASE)
        client.base_url = base
        _RS_BASE[:] = [base]
        try:
            yield
        finally:
            client.base_url = old
            _RS_BASE[:] = old_rs
            _stop_rust(proc)
    return cm()


def _rust_client(fake, whisper):
    """CHATS_RS_BIN gesetzt: statt TestClient(create_app()) das Rust-Binary starten (eigenes Temp-DATA_DIR, gleiche Umgebungsvariablen,
    freier Port) und einen httpx.Client mit gleicher Schnittstelle (get/post/put/delete/patch, .json(), .status_code) zurückgeben."""
    import tempfile

    import httpx
    # wie die Fixture ohne CHATS_RS_BIN: dieselben Variablen im Prozess der Tests (Tests, die `store.*` oder `get_settings()` direkt ansehen,
    # lesen so dieselbe chats.db wie der Server) und im Kindprozess
    os.environ.update({"BEEPER_MCP_URL": fake.url, "BEEPER_MCP_TOKEN": "tok", "WHISPER_URL": whisper.url, "LIVE_POLL_S": "0.2", "ARCHIVE_POLL_S": "0", "CACHE_POLL_S": "0", "IDA_URL": "", "DATA_DIR": tempfile.mkdtemp(),
                       "FRONTEND_DIR": os.path.join(os.path.dirname(__file__), "..", "..", "frontend")})
    from app.config import get_settings
    get_settings.cache_clear()
    proc, base = _start_rust(dict(os.environ))
    _RS_BASE[:] = [base]
    try:
        with httpx.Client(base_url=base, follow_redirects=True, timeout=30) as c:   # wie der TestClient: Weiterleitungen folgen
            yield c
    finally:
        _RS_BASE.clear()
        _stop_rust(proc)


@pytest.fixture(scope="session")
def client(fake, whisper):
    if os.environ.get("CHATS_RS_BIN"):
        yield from _rust_client(fake, whisper)
        return
    os.environ.update({"BEEPER_MCP_URL": fake.url, "BEEPER_MCP_TOKEN": "tok", "WHISPER_URL": whisper.url, "LIVE_POLL_S": "0.2", "ARCHIVE_POLL_S": "0", "CACHE_POLL_S": "0", "IDA_URL": "", "DATA_DIR": __import__("tempfile").mkdtemp(),
                       "FRONTEND_DIR": os.path.join(os.path.dirname(__file__), "..", "..", "frontend")})
    from fastapi.testclient import TestClient

    from app.config import get_settings
    get_settings.cache_clear()
    from app.main import create_app
    with TestClient(create_app()) as c:
        yield c


@pytest.fixture(autouse=True)
def fresh_list():
    """Jeder Test fragt die Chatliste frisch ab – nicht den Stand, den der Hintergrund-Abgleich gemerkt hat."""
    if os.environ.get("CHATS_RS_BIN"):   # Rust-Server: eigener Prozess. Jede ändernde Anfrage unter /api/ macht die gemerkte Liste ungültig
        import httpx   # (fresh_list in main.py); `chats/alive` ohne Chats ändert sonst nichts – ein ganz normaler Weg, keine Testhintertür.
        def dirty():
            if _RS_BASE:
                httpx.post(f"{_RS_BASE[0]}/api/v1/chats/alive", json={"ids": []}, timeout=10)
        dirty()
        yield
        dirty()
        return
    from app import api
    api.list_dirty()
    yield
    api.list_dirty()


class BusTap:
    """Ereignisse des Dienstes mitlesen: in Python über bus.subscribe, gegen den Rust-Server über den Live-Kanal /api/v1/stream (SSE)."""

    def __init__(self, client):
        self.client, self.q, self.events, self._stop = client, None, [], False
        if os.environ.get("CHATS_RS_BIN"):
            import httpx
            ready = threading.Event()

            def read():
                with httpx.Client(base_url=str(client.base_url), timeout=None) as c, c.stream("GET", "/api/v1/stream") as r:
                    ready.set()
                    for line in r.iter_lines():
                        if self._stop:
                            return
                        if line.startswith("data:"):
                            try:
                                self.events.append(json.loads(line[5:].strip()))
                            except ValueError:
                                pass
            threading.Thread(target=read, daemon=True).start()
            ready.wait(5)
            time.sleep(0.2)
        else:
            from app import bus
            self.q = bus.subscribe()

    def get(self, kind: str, timeout: float = 5.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if self.q is not None:
                try:
                    e = self.q.get_nowait()
                    if e.get("type") == kind:
                        return e
                    continue
                except Exception:
                    pass
            else:
                for e in self.events:
                    if e.get("type") == kind:
                        self.events.remove(e)
                        return e
            time.sleep(0.1)
        return None

    def close(self):
        self._stop = True
        if self.q is not None:
            from app import bus
            bus.unsubscribe(self.q)
