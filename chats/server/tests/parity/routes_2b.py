"""Routenvergleich Python <-> Rust für die schreibenden Routen aus Phase 2b (Senden, Lesen, Hochladen, Reagieren, Bearbeiten, Weiterleiten,
Archivieren, Anpinnen, Korrektur). Für tests/routes_py.rs.

Jeder Dienst bekommt seinen EIGENEN Ersatz-Server für Beeper (`FakeBeeper` aus chats/tests/conftest.py) und für IDA/T5 (unten), dazu je ein
eigenes leeres DATA_DIR. Dieselbe Anfragenliste geht an beide. Verglichen werden je Anfrage:
  - Statuscode und Antwort (JSON bzw. Text),
  - was der Dienst dabei nach außen geschickt hat (Beeper REST außer GET, MCP-Werkzeuge außer den lesenden, Anfragen an IDA/T5),
  - die Ereignisse im Ereignisstrom (/stream), die die Anfrage auslöst.
Aufruf: python -I routes_2b.py <Pfad zum Rust-Binary> [-v]. Rückgabewert 1, wenn etwas abweicht. Nichts geht an echte Dienste.
"""
import hashlib
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import httpx

HERE = Path(__file__).resolve().parent
CHATS = HERE.parent.parent.parent
sys.path.insert(0, str(CHATS))
from tests.conftest import MSGS, FakeBeeper  # noqa: E402

RS = sys.argv[1]
VERBOSE = "-v" in sys.argv
PY = sys.executable
A = "/api/v1"
PNG = bytes.fromhex("89504e470d0a1a0a0000000d4948445200000001000000010806000000")


class FakeAi:
    """Ersatz für IDA (Korrektur-Einstellungen, Haiku, Stil, Antwort) und den T5-Dienst `korrektur`; merkt sich jede Anfrage."""

    def __init__(self, settings: dict | None = None):
        self.calls: list = []
        self.settings = settings or {}
        outer = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def reply(self, code, obj=None, raw=None):
                out = raw if raw is not None else json.dumps(obj).encode()
                self.send_response(code); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

            def do_GET(self):
                if self.path == "/api/v1/korrektur/settings":
                    outer.calls.append(("GET", self.path, None))
                    return self.reply(200, outer.settings)
                self.reply(404, {"detail": "Not Found"})

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers.get("content-length") or 0)) or b"null")
                outer.calls.append(("POST", self.path, body))
                t = (body or {}).get("text", "") if isinstance(body, dict) else ""
                if self.path == "/api/v1/korrigieren":   # T5
                    if "kaputt" in t:
                        return self.reply(500, {"detail": "x"})
                    new = t.replace("eknn", "kenn").replace("ghet", "geht")
                    return self.reply(200, {"changed": new != t, "text": new, "parts": [{"t": new, "neu": new != t}]})
                if self.path == "/api/v1/korrektur/haiku":
                    if "fehler" in t:
                        return self.reply(500, {"detail": "x"})
                    if "umbau" in t:
                        return self.reply(200, {"ok": True, "text": "Etwas ganz anderes als vorher, wirklich"})
                    return self.reply(200, {"ok": True, "text": " " + t.replace("ghet", "geht").replace("eknn", "kenn") + " "})
                if self.path == "/api/v1/korrektur/stil":
                    if t == "leer":
                        return self.reply(200, {"ok": False})
                    return self.reply(200, {"ok": True, "text": f"  Förmlich: {t} ({body.get('stil')}) "})
                if self.path == "/api/v1/korrektur/antwort":
                    if body.get("entwurf") == "leer":
                        return self.reply(200, {"ok": True, "vorschlaege": ["", "  "]})
                    return self.reply(200, {"ok": True, "vorschlaege": [" a ", "", 5, "b", "c", "d"]})
                self.reply(404, {"detail": "Not Found"})

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.srv.server_port}"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def start(kind, data_dir, fake, ai, ida, extra=None):
    port = free_port()
    env = {**os.environ, "BEEPER_MCP_URL": fake.url, "BEEPER_MCP_TOKEN": "tok", "WHISPER_URL": "", "LIVE_POLL_S": "3600", "LIVE_WS": "0", "ARCHIVE_POLL_S": "0",
           "CACHE_POLL_S": "0", "PUSH_POLL_S": "0", "IDA_URL": ai.url if ida else "", "KORREKTUR_URL": ai.url, "IGSTORIES_URL": "", "WHATSAPP_URL": "", "BEEPER_SSH": "",
           "MAIL_URL": "", "GOOGLE_API_URL": "http://127.0.0.1:9", "DATA_DIR": str(data_dir), "FRONTEND_DIR": str(CHATS.parent / "frontend"), "SNAP_OPEN": "1",
           "BEEPER_PARK_CHAT": "", "PYTHONWARNINGS": "ignore", **(extra or {})}
    log = open(Path(data_dir) / f"{kind}.log", "wb")
    if kind == "py":
        cmd = [PY, "-m", "uvicorn", "app.main:create_app", "--factory", "--host", "127.0.0.1", "--port", str(port), "--log-level", "warning"]
        proc = subprocess.Popen(cmd, cwd=CHATS, env=env, stdout=log, stderr=subprocess.STDOUT)
    else:
        proc = subprocess.Popen([RS, "--host", "127.0.0.1", "--port", str(port)], env=env, stdout=log, stderr=subprocess.STDOUT)
    base = f"http://127.0.0.1:{port}"
    for _ in range(300):
        try:
            if httpx.get(f"{base}/api/v1/health", timeout=1).status_code == 200:
                return proc, base
        except httpx.HTTPError:
            time.sleep(0.1)
    raise RuntimeError(f"{kind} startet nicht, Protokoll: {data_dir}/{kind}.log")


def seed(d: Path):
    """Start-Datenbank: Snaps nur per Knopf als gesehen (push.prefs, Route aus Phase 4)."""
    db = sqlite3.connect(d / "chats.db")
    db.execute("CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT)")
    db.execute("INSERT OR REPLACE INTO kv (k, v) VALUES ('pref_snap_seen', 'button')")
    db.commit()
    db.close()


class Events:
    """Liest den Ereignisstrom eines Dienstes mit (ein Faden), damit man nach jeder Anfrage sieht, was veröffentlicht wurde."""

    def __init__(self, base):
        self.items: list = []
        self.ok = threading.Event()

        def run():
            try:
                with httpx.stream("GET", f"{base}{A}/stream", timeout=None) as r:
                    self.ok.set()
                    for line in r.iter_lines():
                        if line.startswith("data: "):
                            self.items.append(json.loads(line[6:]))
            except Exception:  # noqa: BLE001 – Dienst beendet
                pass
        threading.Thread(target=run, daemon=True).start()
        self.ok.wait(10)


READING_TOOLS = {"list_messages", "search_chats", "get_attachment_image", "rest_messages", "search_messages", "get_chat"}


def multipart(raw: bytes) -> list:
    """Mehrteiligen Körper vergleichbar machen: (Name, Dateiname, Typ, Prüfsumme) je Teil, sortiert (Grenze und Reihenfolge sind egal)."""
    first = raw.split(b"\r\n", 1)[0]
    out = []
    for part in raw.split(first)[1:]:
        if part.startswith(b"--"):
            continue
        head, _, body = part.strip(b"\r\n").partition(b"\r\n\r\n")
        h = head.decode("utf-8", "replace")
        name = re.search(r'name="([^"]*)"', h)
        fn = re.search(r'filename="([^"]*)"', h)
        ct = re.search(r"(?im)^content-type:\s*(.+)$", h)
        out.append((name and name[1], fn and fn[1], ct and ct[1].strip(), hashlib.sha1(body.rstrip(b"\r\n")).hexdigest()[:10] if fn else body.decode("utf-8", "replace")))
    return sorted(out, key=lambda x: str(x))


def outgoing(fake, ai, mark):
    """Was seit `mark` nach außen ging (ohne lesende Abrufe)."""
    rest = []
    for m, p, b in fake.rest[mark[0]:]:
        if m == "UPLOAD":
            rest.append([m, p, b["ct"], multipart(b["raw"])])
        else:
            rest.append([m, p, b])
    mcp = [[n, a] for n, a in fake.calls[mark[1]:] if n not in READING_TOOLS]
    ais = [[m, p, b] for m, p, b in ai.calls[mark[2]:] if m != "GET"]
    return {"rest": rest, "mcp": mcp, "ai": ais}


def show(r):
    ct = r.headers.get("content-type", "")
    try:
        body = r.json() if ct.startswith("application/json") else r.text
    except ValueError:
        body = r.text
    return {"status": r.status_code, "ct": ct, "body": body}


def phase(name, ida_settings, reqs, results, extra=None):
    """Ein Dienst-Paar starten, die Anfragen schicken, vergleichen. `ida_settings` = None: ohne IDA_URL."""
    work = Path(tempfile.mkdtemp(prefix=f"routes-2b-{name}-"))
    side = {}
    try:
        for k in ("py", "rs"):
            d = work / k
            d.mkdir()
            seed(d)
            fake, ai = FakeBeeper(), FakeAi(ida_settings)
            proc, base = start(k, d, fake, ai, ida_settings is not None, extra)
            side[k] = {"fake": fake, "ai": ai, "proc": proc, "cl": httpx.Client(base_url=base, timeout=60), "ev": Events(base)}
        time.sleep(0.5)   # Ereignisstrom angemeldet, erste Runde des Abgleichs (App „offen“) gelaufen
        for s in side.values():
            s["ev"].items.clear()
        for item in reqs:
            if item[0] == "do":   # an beiden Ersatz-Servern etwas umstellen
                for s in side.values():
                    item[1](s["fake"])
                continue
            if item[0] == "wait":   # Hintergrundarbeit abwarten und vergleichen, was dabei nach außen ging
                marks = {k: (len(s["fake"].rest), len(s["fake"].calls), len(s["ai"].calls), len(s["ev"].items)) for k, s in side.items()}
                time.sleep(item[1])
                out = {k: {"out": outgoing(s["fake"], s["ai"], marks[k]), "events": s["ev"].items[marks[k][3]:]} for k, s in side.items()}
                results.append((f"[{name}] warten {item[1]} s", out))
                continue
            method, path, kw = item
            out = {}
            for k, s in side.items():
                mark = (len(s["fake"].rest), len(s["fake"].calls), len(s["ai"].calls), len(s["ev"].items))
                r = s["cl"].request(method, A + path, **kw)
                time.sleep(0.15)   # Ereignisse und Hintergrund-Aufgaben, die sofort laufen
                out[k] = {"resp": show(r), "out": outgoing(s["fake"], s["ai"], mark), "events": s["ev"].items[mark[3]:]}
            label = f"[{name}] {method} {path}" + (f" {json.dumps(kw.get('json'), ensure_ascii=False)[:80]}" if "json" in kw else "") + (f" {kw.get('params')}" if kw.get("params") else "")
            results.append((label, out))
    finally:
        for s in side.values():
            s["proc"].terminate()
        for s in side.values():
            try:
                s["proc"].wait(timeout=10)
            except subprocess.TimeoutExpired:
                s["proc"].kill()
        if not os.environ.get("KEEP_WORK"):
            shutil.rmtree(work, ignore_errors=True)
        else:
            print("Arbeitsordner:", work)


def snapchat(fake):
    """Chat 1 wird ein Snapchat-Chat mit ungeöffnetem Snap (Bild vom Gegenüber, ungelesen)."""
    items = [dict(m, accountID="snapchat") for m in MSGS["items"]]
    items.insert(0, {"id": "10", "timestamp": "2026-11-12T10:41:00Z", "senderID": "@luka:x", "type": "IMAGE", "text": "", "isSender": False, "isUnread": True,
                     "accountID": "snapchat", "attachments": [{"fileName": "SNAP-1.jpg"}]})
    fake.msgs = {**MSGS, "items": items}


def with_merge(fake):
    """Chat 9 wird ein Beeper-Sammelchat (Feld „merge“): !a (ungelesen, lokal 11), !b (gelesen), !weg (Beeper kennt ihn nicht mehr).
    Der Ersatz-Server aus conftest bleibt, nur sein Handler bekommt diese drei Chats dazu."""
    from urllib.parse import unquote, urlparse
    base = fake.srv.RequestHandlerClass
    extra = {"/v1/chats/9": {"id": "!m:x", "localChatID": "9", "merge": {"chatIDs": ["!a:x", "!b:x", "!weg:x", 5]}},
             "/v1/chats/!a:x": {"id": "!a:x", "localChatID": "11", "unreadCount": 2},
             "/v1/chats/!b:x": {"id": "!b:x", "unreadCount": 0}}

    class H(base):
        def do_GET(self):
            p = unquote(urlparse(self.path).path)
            if p in extra or p == "/v1/chats/!weg:x":
                out = json.dumps(extra.get(p, {})).encode()
                self.send_response(200 if p in extra else 404); self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)
                return
            return super().do_GET()
    fake.srv.RequestHandlerClass = H


def normal(fake):
    fake.msgs = MSGS


def main():
    results = []
    long = "x" * 8001
    webm = ("a.webm", b"webmdata", "audio/webm;codecs=opus")
    reqs_a = [
        # Senden
        ("POST", "/chats/1/send", {"json": {"text": " Hallo ", "reply_to": "9"}}),
        ("POST", "/chats/1/send", {"json": {"text": "   "}}),
        ("POST", "/chats/1/send", {"json": {}}),
        ("POST", "/chats/1/send", {"json": {"text": ""}}),
        ("POST", "/chats/1/send", {"json": {"text": long}}),
        ("POST", "/chats/1/send", {"json": {"text": "Hi", "by": "Lena", "src": "x:<script>"}}),
        ("POST", "/chats/1/send", {"json": {"text": "Hi", "by": "y" * 61}}),
        ("POST", "/chats/1/send", {"json": {"text": "Hi", "want_id": "kaputt"}}),
        ("POST", "/chats/1/send", {"json": {"text": "Hi @Anna und @Bob und @Annabell", "mentions": [{"id": "@anna:x.de", "name": "Anna"}, {"id": "kein", "name": "Bob"}]}}),
        ("POST", "/chats/a%20b/send", {"json": {"text": "Hi @Anna", "mentions": [{"id": "@anna:x.de", "name": "Anna"}]}}),
        ("POST", "/chats/1/send", {"json": {"text": "@Anna [x](y)", "mentions": [{"id": "@anna:x.de", "name": " Anna "}], "reply_to": "8"}}),
        ("POST", "/chats/1/send", {"json": {"text": "Hi", "mentions": [{"id": "@a:x", "name": "n" * 121}]}}),
        ("POST", "/chats/1/send", {"json": {"text": "Hi", "want_id": True}}),
        ("POST", "/chats/1/send", {"json": {"text": "Hi", "by": "Lena", "src": "routine:248c237becab"}}),
        ("POST", "/chats/2/send", {"json": {"text": "Hallo Gruppe", "reply_to": None}}),
        # Reagieren
        ("POST", "/chats/1/messages/9/react", {"json": {"key": "❤️"}}),
        ("POST", "/chats/1/messages/9/react", {"json": {}}),
        ("POST", "/chats/1/messages/9/react", {"json": {"key": "x" * 65}}),
        ("POST", "/chats/1/messages/a%2Fb/react", {"json": {"key": "x"}}),
        ("POST", "/chats/a%20b/messages/9/react", {"json": {"key": "x"}}),
        ("DELETE", "/chats/1/messages/9/react", {"params": {"key": "❤️"}}),
        ("DELETE", "/chats/1/messages/9/react", {}),
        ("DELETE", "/chats/1/messages/9/react", {"params": {"key": "x" * 65}}),
        # Löschen und Bearbeiten
        ("DELETE", "/chats/1/messages/9", {}),
        ("DELETE", "/chats/1/messages/8", {"params": {"everyone": "true"}}),
        ("DELETE", "/chats/1/messages/8", {"params": {"everyone": "banane"}}),
        ("GET", "/chats/1/messages", {}),
        ("PUT", "/chats/1/messages/9", {"json": {"text": " Neu "}}),
        ("PUT", "/chats/1/messages/9", {"json": {"text": "  "}}),
        ("PUT", "/chats/1/messages/9", {"json": {"text": ""}}),
        ("PUT", "/chats/7/messages/x%20y", {"json": {"text": "a"}}),
        ("PUT", "/chats/7/messages/1", {"json": {"text": "a"}}),
        # Weiterleiten
        ("POST", "/chats/2/forward", {"json": {"text": "Hallo"}}),
        ("POST", "/chats/2/forward", {"json": {"text": "Schau", "files": [{"src": "file:///C:/Users/Docker/AppData/Roaming/BeeperTexts/media/local.beeper.com/abc", "mime": "image/png", "name": "", "kind": "image"}]}}),
        ("POST", "/chats/2/forward", {"json": {"files": [{"src": "mxc://x/voice?encryptedFileInfoJSON=abc", "mime": "audio/ogg", "name": "a/b.ogg", "kind": "audio", "duration": 3}, {"src": "mxc://x/img", "sticker": "yes"}]}}),
        ("POST", "/chats/2/forward", {"json": {"files": [{"src": "file:///C:/Windows/win.ini"}]}}),
        ("POST", "/chats/2/forward", {"json": {}}),
        ("POST", "/chats/2/forward", {"json": {"files": [{}]}}),
        ("POST", "/chats/2/forward", {"json": {"files": [{"src": "mxc://x/img"}] * 11}}),
        ("POST", "/chats/untis:abc/forward", {"json": {"text": "Hallo"}}),
        ("POST", "/chats/ida/forward", {"json": {"text": "Hallo"}}),
        # Hochladen
        ("POST", "/chats/1/upload", {"files": {"file": ("foto.jpg", b"\xff\xd8\xffdata", "image/jpeg")}, "data": {"text": "Schau", "reply_to": "8"}}),
        ("POST", "/chats/1/upload", {"files": {"file": webm}, "data": {"voice": "true", "duration": "4.2"}}),
        ("POST", "/chats/1/upload", {"files": {"file": ("a.ogg", b"OggSdata", "audio/ogg;codecs=opus")}, "data": {"voice": "true", "duration": "5"}}),
        ("POST", "/chats/1/upload", {"files": {"file": ("x", b"", "text/plain")}}),
        ("POST", "/chats/1/upload", {"data": {"text": "ohne Datei"}}),
        ("POST", "/chats/1/upload", {"files": {"file": ("s.png", PNG, "image/png")}, "data": {"sticker": "1", "reply_to": "igs:5"}}),
        ("POST", "/chats/1/upload", {"files": {"file": ("s.png", PNG, "image/png")}, "data": {"sticker": "1"}}),
        ("POST", "/chats/1/upload", {"files": {"file": ("SNAP-a/b\x01.jpg", PNG, "image/jpeg")}, "data": {"duration": "abc"}}),
        ("POST", "/chats/1/upload", {"files": {"file": ("SNAP-1.jpg", PNG, "")}, "data": {"duration": "99999"}}),
        ("POST", "/chats/a%20b/upload", {"files": {"file": ("x.pdf", b"%PDF", "application/pdf")}}),
        # Archivieren, Anpinnen
        ("POST", "/chats/1/archive", {"json": {"archived": False}}),
        ("POST", "/chats/1/archive", {"json": {}}),
        ("POST", "/chats/1/archive", {}),
        ("POST", "/chats/1/archive", {"json": {"archived": "nö"}}),
        ("POST", "/chats/a%20b/archive", {"json": {}}),
        ("GET", "/pins", {}),
        ("POST", "/chats/3/pin", {"json": {"pinned": True}}),
        ("POST", "/chats/1/pin", {"json": {"pinned": 1}}),
        ("POST", "/chats/4/pin", {"json": {"pinned": True}}),
        ("POST", "/chats/2/pin", {"json": {"pinned": False}}),
        ("POST", "/chats/ida/pin", {"json": {"pinned": True}}),
        ("POST", "/chats/untis:abc/pin", {"json": {"pinned": True}}),
        ("POST", "/chats/ida/pin", {"json": {"pinned": False}}),
        ("POST", "/chats/1/pin", {"json": {}}),
        ("GET", "/pins", {}),
        # Gelesen, ungelesen
        ("POST", "/chats/1/read", {}),
        ("POST", "/chats/1/read", {"json": {"snaps": True, "at": "2026-11-12T10:40:00Z"}}),
        ("POST", "/chats/1/read", {"json": None}),
        ("POST", "/chats/1/read", {"json": {"at": "x" * 61}}),
        ("POST", "/chats/7/read", {"json": {"at": "2026-12-01T00:00:00Z"}}),
        ("POST", "/chats/1/unread", {}),
        ("POST", "/chats/1/unread", {"json": {"message_id": "9"}}),
        ("POST", "/chats/1/unread", {"json": {"message_id": "a b"}}),
        ("POST", "/chats/1/unread", {"json": {"message_id": ""}}),
        # Zusammengeführt: alle Chats der Gruppe
        ("POST", "/merges", {"json": {"chats": [{"id": "1", "title": "Luka", "network": "whatsapp"}, {"id": "2", "title": "Maurice", "network": "matrix"}]}}),
        ("POST", "/chats/1/read", {}),
        ("POST", "/chats/1/archive", {"json": {"archived": True}}),
        ("POST", "/chats/1/unread", {}),
        ("DELETE", "/merges/1", {}),
        # Beeper-Sammelchat: gelesen werden nur die Chats dahinter, die noch Ungelesenes haben (`test_beeper_sammelchat_ueber_die_chats_dahinter_lesen`)
        ("do", with_merge),
        ("POST", "/chats/9/read", {}),
        # ein Chat der Gruppe geht nicht (WebUntis nicht verbunden): die anderen werden trotzdem gelesen, danach der Fehler
        ("POST", "/merges", {"json": {"chats": [{"id": "1", "title": "Luka", "network": "whatsapp"}, {"id": "untis:abc", "title": "Frau A", "network": "untis"}]}}),
        ("GET", "/merges", {}),
        ("POST", "/chats/1/read", {}),
        ("POST", "/chats/1/archive", {"json": {}}),
        ("DELETE", "/merges/1", {}),
        # Snapchat: ungeöffneter Snap, „nur per Knopf“ – ohne Knopf bleibt der Chat ungelesen, mit Knopf öffnet Beeper Desktop ihn
        ("do", snapchat),
        ("POST", "/chats/1/read", {}),
        ("POST", "/chats/1/read", {"json": {"snaps": True}}),
        ("wait", 5.5),
        ("do", normal),
        # Korrektur ohne IDA: nur T5
        ("POST", "/korrektur", {"json": {"text": "eknn ich dich"}}),
        ("POST", "/korrektur", {"json": {"text": "hast du morgen Zeit"}}),
        ("POST", "/korrektur", {"json": {"text": "ich habe morgen Zeit"}}),
        ("POST", "/korrektur", {"json": {"text": "wie ghet es dir"}}),
        ("POST", "/korrektur", {"json": {"text": "kaputt hier"}}),
        ("POST", "/korrektur", {"json": {"text": "kaputt hier oder"}}),
        ("POST", "/korrektur", {"json": {"text": "   "}}),
        ("POST", "/korrektur", {"json": {"text": long}}),
        ("POST", "/korrektur", {"json": {"text": "a", "context": [{"who": "x"}] * 21}}),
        ("POST", "/korrektur/stil", {"json": {"text": "hallo", "stil": "formell"}}),
        ("POST", "/korrektur/stil", {"json": {"text": "hallo"}}),
        ("POST", "/korrektur/antwort", {"json": {}}),
        ("POST", "/korrektur/antwort", {"json": {"wuensche": ["a"] * 13}}),
    ]
    phase("ohne-ida", None, reqs_a, results)
    # Live-Abgleich bei offener App: eine neue ungelesene Nachricht in Chat 2 wird gemeldet (`test_live_meldet_geaenderten_chat`)
    more = lambda f: setattr(f, "chats", f.chats.replace("It has 4 unread", "It has 5 unread"))   # noqa: E731
    phase("live", None, [("wait", 1.5), ("do", more), ("wait", 2.5)], results, {"LIVE_POLL_S": "0.5"})
    ctx = [{"who": "Anna", "text": "Hallo"}, {"who": "Ich", "text": "  "}, {"who": "Anna", "text": "Kommst du?"}, {"text": "Nur Text"}]
    reqs_b = [
        ("POST", "/korrektur", {"json": {"text": "wie ghet es dir", "context": ctx}}),
        ("POST", "/korrektur", {"json": {"text": "Ich habe eknn Zeit"}}),
        ("POST", "/korrektur", {"json": {"text": "Das ist ein umbau Satz mit xqzt"}}),
        ("POST", "/korrektur", {"json": {"text": "fehler xqzt kommst du"}}),
        ("POST", "/korrektur", {"json": {"text": "Hi wie geht's"}}),
        ("POST", "/korrektur", {"json": {"text": "hast du morgen Zeit"}}),
        ("POST", "/korrektur/stil", {"json": {"text": "hallo du", "stil": "formell", "name": "Anna", "context": ctx, "wunsch": "netter"}}),
        ("POST", "/korrektur/stil", {"json": {"text": "leer", "stil": "x"}}),
        ("POST", "/korrektur/stil", {"json": {"text": "  ", "stil": "x"}}),
        ("POST", "/korrektur/stil", {"json": {"text": "a", "stil": "x" * 21}}),
        ("POST", "/korrektur/antwort", {"json": {"name": "Anna", "me": "Ich", "context": ctx, "entwurf": "ja", "wuensche": ["kürzer"],
                                                  "runden": [{"wunsch": "x", "gewaehlt": "y", "vorschlaege": ["a", "b"]}, {}]}}),
        ("POST", "/korrektur/antwort", {"json": {"entwurf": "leer"}}),
        ("POST", "/korrektur/antwort", {"json": {"runden": [{"vorschlaege": ["a", "b", "c", "d"]}]}}),
    ]
    phase("haiku", {"engine": "haiku", "kontext_n": 2, "unbekannt": 1}, reqs_b, results)
    phase("t5-ohne-vorfilter", {"engine": "t5", "vorfilter": False, "kontext": False}, reqs_b[:6], results)
    phase("aus", {"engine": "aus"}, reqs_b[:2], results)
    phase("kontext-0", {"engine": "haiku", "vorfilter": 0, "kontext_n": 0}, reqs_b[:1], results)

    bad = 0
    for label, out in results:
        same = out["py"] == out["rs"]
        bad += not same
        print(("gleich     " if same else "ABWEICHEND ") + label)
        if not same or VERBOSE:
            for k in ("py", "rs"):
                print(f"    {k}: {json.dumps(out[k], ensure_ascii=False)[:2500]}")
    print(f"\n{len(results)} Vergleiche, {bad} abweichend")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
