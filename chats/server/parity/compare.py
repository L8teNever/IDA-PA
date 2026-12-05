"""Vergleichslauf Python <-> Rust (Plan 6.2) für den Lese-Teil der Kern-API (Phase 2a).

Startet einen Ersatz-Server für Beeper (MCP + REST, deterministisch, reicher als der in tests/conftest.py), dann den Python-Dienst (uvicorn)
und den Rust-Dienst nebeneinander gegen DENSELBEN Ersatz-Server, jeweils mit eigener Kopie derselben Start-Datenbank. Danach geht dieselbe
Anfragenliste an beide; verglichen werden Statuscode, JSON (Zeitstempel und zufällige Kennungen maskiert) bzw. Körper und wichtige Header.

Aufruf (aus chats/):  CHATS_RS_BIN=server/target/release/ida-chats /data/projects/.venv-chats/bin/python server/parity/compare.py [-v]
Ausgabe: eine Zeile je Anfrage „gleich“/„abweichend“, bei Abweichungen der Unterschied; Rückgabewert 1, wenn etwas abweicht.
Nichts geht an echte Dienste: BEEPER_MCP_URL zeigt auf den Ersatz-Server, IDA_URL/WHATSAPP_URL/IGSTORIES_URL/BEEPER_SSH sind leer, GOOGLE_API_URL tot.
"""
import base64
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlparse

import httpx

HERE = Path(__file__).resolve().parent
CHATS = HERE.parent.parent
sys.path.insert(0, str(CHATS))
VERBOSE = "-v" in sys.argv
PY = os.environ.get("CHATS_PYTHON", "/data/projects/.venv-chats/bin/python")
RS = os.environ.get("CHATS_RS_BIN") or str(CHATS / "server" / "target" / "release" / "ida-chats")
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAH5H4tQAAAABJRU5ErkJggg==")

LIST_TEXT = """# Chats

Found 4+ chats (showing 4)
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

## Nils (chatID: 9)
Chat on Beeper (Matrix) (matrix) with me. It has 2 unread messages.
**Type**: single
**Last Activity**: 2026-11-12T09:00:00.000Z

## Kanal (chatID: 12)
Chat on whatsapp.49 in me.
**Type**: group
**Last Activity**: 2026-11-11T09:00:00.000Z
"""

def m(i, text, ts, mine=False, **kw):
    return {"id": str(i), "timestamp": ts, "senderID": "@me:x" if mine else "@luka:x", "senderName": "me" if mine else "Luka", "type": "TEXT", "text": text,
            "isSender": mine, "isDeleted": False, "sortKey": str(100 + i), **kw}

MSGS = {
    "1": {"items": [
        m(9, "", "2026-11-12T10:40:00Z", type="VOICE", linkedMessageID="8", attachments=[{"srcURL": "mxc://x/voice?encryptedFileInfoJSON=abc", "type": "audio", "mimeType": "audio/ogg", "isVoiceNote": True, "duration": 12, "transcription": {"transcription": " Hallo Mama "}}],
          reactions=[{"reactionKey": "👍", "isSender": True}, {"reactionKey": "👍"}]),
        m(8, "Hi &quot;du&quot; <b>fett</b><br>zweite Zeile <a href=\"https://a.de/x\">Link</a>", "2026-11-12T10:38:00Z", mine=True, attachments=[{"srcURL": "mxc://x/img", "type": "img", "mimeType": "image/jpeg", "size": {"width": 480, "height": 480}}],
          seen={"@me:x": "2026-11-12T10:38:01Z", "@luka:x": "2026-11-12T10:39:30Z", "@anna:x": "2026-11-12T10:39:45Z"}, links=[{"url": "https://www.example.com/a/", "title": "Beispiel", "img": "mxc://x/img"}, {"url": "https://example.com/a", "title": "Beispiel", "img": "mxc://x/img"}]),
        m(7, "weg", "2026-11-12T10:30:00Z", isDeleted=True),
        m(6, "Snap", "2026-11-12T10:20:00Z", type="NOTICE"),
        m(5, "", "2026-11-12T10:10:00Z", type="IMAGE", attachments=[{"srcURL": "mxc://x/img2", "fileName": "SNAP-1.jpg", "mimeType": "image/jpeg"}], isUnread=True),
        m(4, "Mit <img data-mx-emoticon src=\"mxc://x/emo\" alt=\":Katze:\"> Emoji", "2026-11-12T10:00:00Z", editedTimestamp="2026-11-12T10:05:00Z"),
        m(3, "Wer kommt?", "2026-11-12T09:50:00Z", **{"isHidden": False}, type=""),
    ], "hasMore": True, "oldestCursor": "8", "newestCursor": "9"},
    "2": {"items": [m(1, "Hallo Gruppe", "2026-11-12T10:35:40Z", mentions=["@me:x"])], "hasMore": False},
    "11": {"items": [m(2, "Instagram Hallo", "2026-07-29T01:41:24Z")], "hasMore": False},
    "12": {"items": [m(5, "Kanalpost", "2026-11-29T19:49:41Z", senderID="@whatsappbot:beeper.local", senderName="@whatsappbot:beeper.local")], "hasMore": False},
}
REST_CHATS = {
    "1": {"id": "1", "type": "single", "title": "Luka", "accountID": "snapchat", "imgURL": None, "lastActivity": "2026-11-12T10:38:01Z", "unreadCount": 0, "isPinned": True,
          "preview": {"id": "9", "chatID": "1", "text": "", "type": "VOICE", "timestamp": "2026-11-12T10:40:00Z", "isSender": False}, "capabilities": {"edit": 0, "reply": 2},
          "participants": {"items": [{"id": "@me:x", "isSelf": True, "imgURL": "file:///C:/Users/x/me.png"}, {"id": "@luka:x", "fullName": "Luka", "imgURL": "file:///C:/Users/x/luka.png", "phoneNumber": "+49 1"}], "total": 2}},
    "2": {"id": "2", "type": "group", "title": "Maurice", "accountID": "matrix", "unreadCount": 4, "isMuted": True, "lastActivity": "2026-11-12T10:35:40Z", "capabilities": {"edit": 2, "editMaxAge": 900, "editMaxCount": 5},
          "preview": {"id": "1", "chatID": "2", "text": "Hallo <b>Gruppe</b>", "timestamp": "2026-11-12T10:35:40Z", "senderName": "Luka Meier"},
          "description": "Eine <b>Gruppe</b> &amp; mehr", "participants": {"items": [{"id": "@a:x", "fullName": "Anna", "imgURL": None}, {"id": "@b:x", "fullName": "Bob", "imgURL": "file:///C:/Users/x/luka.png", "isAdmin": True}], "total": 40}},
    "7": {"id": "7", "type": "group", "imgURL": "C:\\Users\\x\\grp.png", "title": "Klasse", "accountID": "whatsapp.49", "participants": {"items": [
        {"id": "@luka:x", "fullName": "Luka", "imgURL": "file:///C:/Users/x/luka.png"}, {"id": "@me:x", "isSelf": True, "imgURL": None}, {"id": "@zoe:x", "fullName": "Zoe Äh", "imgURL": None}]}},
    "9": {"id": "!m:x", "localChatID": "9", "accountID": "matrix", "title": "Nils", "type": "single", "merge": {"chatIDs": ["!ig:x", "!wa:x", "!weg:x"]},
          "preview": {"id": "50", "chatID": "!wa:x", "text": "Ja", "timestamp": "2026-11-18T16:16:17Z", "isSender": False}},
    "!ig:x": {"id": "!ig:x", "localChatID": "11", "accountID": "instagramgo.1", "title": "Nils", "type": "single", "lastActivity": "2026-07-29T01:41:24Z", "unreadCount": 0},
    "!wa:x": {"id": "!wa:x", "localChatID": "12x", "accountID": "whatsapp.49", "title": "Nils Primel", "type": "single", "lastActivity": "2026-11-18T16:16:17Z", "unreadCount": 2},
    "12": {"id": "12", "type": "group", "title": "Kanal", "accountID": "whatsapp.49", "isReadOnly": True, "capabilities": {"reaction": 2}, "participants": {"items": [{"id": "@me:x", "isSelf": True}], "total": 1}},
}
LIST_ITEMS = [REST_CHATS[k] for k in ("1", "2", "9", "12")]
SEARCH = {"items": [m(7, "Montag 8 bis 16 Uhr", "2026-11-10T09:00:00Z", senderName="Chef")], "hasMore": True, "oldestCursor": "c1"}
PIN_NOTICE = {"items": [{"id": "70", "type": "NOTICE", "text": "Pinned a message", "linkedMessageID": "3", "timestamp": "2026-12-01T10:00:00Z", "senderName": "Luka"}]}


class Fake:
    def __init__(self):
        outer = self
        self.calls = []

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def send(self, code, obj=None, raw=None, ct="application/json"):
                out = raw if raw is not None else json.dumps(obj).encode()
                self.send_response(code); self.send_header("content-type", ct); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

            def do_GET(self):
                u = urlparse(self.path)
                q = {k: v for k, v in parse_qs(u.query).items()}
                if self.headers.get("authorization") != "Bearer tok":
                    return self.send(401, {})
                p = unquote(u.path)
                if p == "/v1/chats":
                    return self.send(200, {"items": LIST_ITEMS, "hasMore": False})
                if p == "/v1/accounts":
                    return self.send(200, [{"accountID": "whatsapp.49"}, {"accountID": "snapchat"}])
                if p == "/v1/messages/search":
                    if q.get("query") == ["pinned"]:
                        return self.send(200, PIN_NOTICE)
                    return self.send(200, SEARCH)
                if p == "/v1/assets/serve":
                    return self.send(200, raw=PNG, ct="application/octet-stream")
                mm = re.fullmatch(r"/v1/chats/([^/]+)/messages/([^/]+)", p)
                if mm:
                    for x in MSGS.get(mm[1], {"items": []})["items"]:
                        if x["id"] == mm[2]:
                            return self.send(200, x)
                    return self.send(404, {})
                mm = re.fullmatch(r"/v1/chats/([^/]+)/messages", p)
                if mm:
                    return self.send(200, MSGS[mm[1]]) if mm[1] in MSGS else self.send(404, {})
                mm = re.fullmatch(r"/v1/chats/([^/]+)", p)
                if mm:
                    return self.send(200, REST_CHATS[mm[1]]) if mm[1] in REST_CHATS else self.send(404, {})
                self.send(404, {})

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers["content-length"])))
                if self.headers.get("authorization") != "Bearer tok":
                    return self.send(401, {})
                mth, rid = body["method"], body.get("id")
                res = {}
                if mth == "initialize":
                    res = {"protocolVersion": "2025-03-26", "capabilities": {}}
                elif mth == "tools/call":
                    n, a = body["params"]["name"], body["params"]["arguments"]
                    if n == "search_chats":
                        res = {"content": [{"type": "text", "text": LIST_TEXT}]}
                    elif n == "list_messages":
                        res = {"content": [{"type": "text", "text": json.dumps(MSGS.get(a["chatID"], {"items": []}))}]}
                    elif n == "get_attachment_image" and "voice" in a["srcURL"]:
                        res = {"content": [{"type": "audio", "data": base64.b64encode(bytes(range(200))).decode(), "mimeType": "audio/ogg"}]}
                    elif n == "get_attachment_image" and "page" in a["srcURL"]:
                        res = {"content": [{"type": "resource", "data": base64.b64encode(b"<script>x</script>").decode(), "mimeType": "text/html"}]}
                    elif n == "get_attachment_image":
                        res = {"content": [{"type": "image", "data": base64.b64encode(PNG).decode(), "mimeType": "image/png"}]}
                    else:
                        res = {"content": [{"type": "text", "text": "ok"}]}
                if rid is None:
                    self.send_response(202); self.end_headers(); return
                out = json.dumps({"jsonrpc": "2.0", "id": rid, "result": res}).encode()
                self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("mcp-session-id", "s1")
                self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.srv.server_port}/mcp"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def start(kind, data_dir, fake):
    port = free_port()
    env = {**os.environ, "BEEPER_MCP_URL": fake.url, "BEEPER_MCP_TOKEN": "tok", "WHISPER_URL": "", "LIVE_POLL_S": "3600", "LIVE_WS": "0", "ARCHIVE_POLL_S": "0", "CACHE_POLL_S": "0",
           "IDA_URL": "", "IGSTORIES_URL": "", "WHATSAPP_URL": "", "BEEPER_SSH": "", "GOOGLE_API_URL": "http://127.0.0.1:9", "DATA_DIR": str(data_dir),
           "FRONTEND_DIR": str(CHATS.parent / "frontend"), "SNAP_OPEN": "0", "PYTHONWARNINGS": "ignore"}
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


# ---------------- Anfragen ----------------
A = "/api/v1"
BM1 = {"msg": {"id": "7", "at": "2026-11-10T09:00:00Z", "text": "Montag 8 bis 16 Uhr"}, "note": "Arbeitszeiten"}
FOTO = {"msg": {"id": "8", "at": "2026-11-11T09:00:00Z", "text": "", "files": [{"kind": "image", "src": "mxc://x", "name": "plan.jpg"}], "pending": True}, "note": "Schichtplan"}


def requests_list(stid):
    R = []
    g = lambda p, **kw: R.append(("GET", A + p, kw))   # noqa: E731
    # Seite, Zustand
    g("/health"); g("/ui"); g("/org"); g("/names"); g("/drafts"); g("/stickers"); g("/avatars"); g("/bookmarks"); g("/merges"); g("/pins"); g("/communities")
    # Liste
    g("/chats"); g("/chats", params={"q": "lu"}); g("/chats", params={"unread": "true"}); g("/chats", params={"unread": "banane"}); g("/chats", params={"inbox": "archive", "cursor": "abc"}); g("/chats", params={"inbox": "x"})
    # Nachrichten
    for cid in ("1", "2", "11", "12", "9", "nix"):
        g(f"/chats/{cid}/messages")
    g("/chats/1/messages", params={"cursor": "8", "direction": "before"}); g("/chats/1/messages", params={"cursor": "8", "direction": "after"}); g("/chats/1/messages", params={"cursor": "8"})
    g("/chats/1/pins"); g("/chats/a%20b/pins"); g("/chats/2/pins")
    g("/chats/1/search", params={"q": "Montag"}); g("/chats/1/search", params={"media": "image,video"}); g("/chats/1/search", params={"start": "2026-11-10T00:00:00Z", "end": "2026-11-11T00:00:00Z"})
    g("/chats/1/search", params={"start": "kaputt"}); g("/chats/1/search"); g("/chats/1/search", params={"q": "x", "only": "zzz"}); g("/chats/1/search", params={"q": "Montag", "cursor": "abc"})
    g("/chats/1/search", params={"bm": "1"}); g("/chats/1/search", params={"q": "arbeitszeiten", "bm": "1"}); g("/chats/1/search", params={"q": "Schichtplan"})
    g("/chats/1/about"); g("/chats/2/about"); g("/chats/nix/about"); g("/chats/1/bookmarks"); g("/chats/2/bookmarks")
    # Medien
    g("/media", params={"src": "mxc://x/img", "mime": "image/png"}); g("/media", params={"src": "mxc://x/voice?encryptedFileInfoJSON=abc", "mime": "audio/ogg"}); g("/image", params={"src": "mxc://x/img"})
    for rng in ("bytes=10-19", "bytes=-5", "bytes=500-600", "bytes=100-", "bytes=-", "bytes=0-0", "items=1-2", "bytes=5-2"):
        g("/media", params={"src": "mxc://x/voice?encryptedFileInfoJSON=abc"}, headers={"range": rng})
    g("/media", params={"src": "mxc://x/page"}); g("/media", params={"src": "http://böse"}); g("/media"); g("/media", params={"src": "file:///C:/Users/x/AppData/Roaming/BeeperTexts/media/a/b"})
    g("/media", params={"src": "file:///C:/Users/x/AppData/Roaming/BeeperTexts/media/../x"}); g("/media", params={"src": "ida:x"}); g("/media", params={"src": "igstory:12.jpg"})
    g("/video", params={"url": "https://example.com/x"}); g("/video")
    g("/link", params={"url": "http://127.0.0.1:1/"}); g("/link", params={"url": "ftp://x"}); g("/link/img", params={"u": "http://127.0.0.1:1/x.png"}); g("/link")
    g("/stickers/check", params={"src": "mxc://x/other", "mime": "image/png"}); g("/stickers/check", params={"src": "javascript:alert(1)"}); g("/stickers/0123456789abcdef0123456789abcdef"); g("/stickers/xyz")
    g("/avatar/1"); g("/avatar/7"); g("/avatar/7", params={"user": "@luka:x"}); g("/avatar/7", params={"user": "@me:x"}); g("/avatar/2"); g("/avatar/nix"); g("/avatar/a%20b"); g("/avatar/9")
    g("/bg/image/not-hex"); g("/bg/image/" + "0" * 32)
    # Zusammenführen und Ordnung
    g("/merges/dead"); g("/merges/suggestions"); g("/merges/abc")
    # Zustandsänderungen (gleiche Reihenfolge in beiden)
    R.append(("PUT", f"{A}/bookmarks/1/7", {"json": BM1})); R.append(("PUT", f"{A}/bookmarks/1/8", {"json": FOTO})); R.append(("PUT", f"{A}/bookmarks/1/9", {"json": {}}))
    R.append(("PUT", f"{A}/bookmarks/1/a%20b", {"json": {"note": "x"}})); R.append(("PUT", f"{A}/bookmarks/1/7", {"json": {"note": "x" * 2001}}))
    g("/bookmarks"); g("/chats/1/bookmarks"); g("/chats/1/search", params={"bm": "1"}); g("/chats/1/search", params={"q": "Schichtplan"})
    R.append(("DELETE", f"{A}/bookmarks/1/8", {}))
    g("/bookmarks")
    R.append(("POST", f"{A}/drafts", {"json": {"items": {"a": {"t": "Hallo", "at": 1.7e12}, "b": {"t": "Hi", "at": 1.7e12 + 1}}}})); R.append(("POST", f"{A}/drafts", {"json": {"items": {"a": 3}}})); g("/drafts")
    R.append(("PUT", f"{A}/ui", {"json": {"pv": {"on": True, "btn": True, "secs": 10, "chats": {"c1": 1}}, "bg": {"all": "color:#fff", "dim": -200, "blur": 20, "pos": "top"}}})); g("/ui"); R.append(("PUT", f"{A}/ui", {"json": {"pv": 3}}))
    R.append(("POST", f"{A}/merges", {"json": {"chats": [{"id": "1", "title": "Luka", "network": "snapchat"}, {"id": "11", "title": "Luka IG", "network": "instagram"}]}}))
    R.append(("POST", f"{A}/merges", {"json": {"chats": [{"id": "1"}]}})); g("/merges"); g("/chats/1/messages"); g("/chats/11/messages"); g("/chats/1/pins"); g("/chats/1/about"); g("/chats"); g("/merges/dead")
    R.append(("PATCH", f"{A}/merges/1", {"json": {"name": " Gruppe ", "avatar": "11", "send": "1"}})); R.append(("PATCH", f"{A}/merges/1", {"json": {"avatar": "zzz"}})); R.append(("PATCH", f"{A}/merges/nix", {"json": {}})); g("/merges")
    R.append(("DELETE", f"{A}/merges/1", {"params": {"chat": "11"}})); g("/merges")
    R.append(("POST", f"{A}/merges/replace", {"json": {"ops": [{"grp": "1", "old": "11"}]}}))
    R.append(("PUT", f"{A}/chats/1/name", {"json": {"name": "  Mein   Luka "}})); g("/names"); R.append(("PUT", f"{A}/chats/1/name", {"json": {"name": "x" * 101}}))
    R.append(("PUT", f"{A}/chats/1/vis", {"json": {"mode": "hidden", "title": "Luka", "network": "snapchat"}})); R.append(("PUT", f"{A}/chats/1/vis", {"json": {"mode": "bla"}}))
    R.append(("PUT", f"{A}/nets/snapchat/vis", {"json": {"mode": "new"}})); R.append(("PUT", f"{A}/nets/Snap/vis", {"json": {"mode": "new"}}))
    R.append(("POST", f"{A}/labels", {"json": {"name": " Tages mutter "}})); R.append(("POST", f"{A}/labels", {"json": {"name": "tages MUTTER"}})); R.append(("POST", f"{A}/labels", {"json": {"name": ""}}))
    g("/org")
    R.append(("POST", f"{A}/merges/suggestions/dismiss", {"json": {"chats": ["a", "b"]}})); R.append(("POST", f"{A}/merges/suggestions/dismiss", {"json": {"chats": ["a"]}}))
    R.append(("POST", f"{A}/chats/alive", {"json": {"ids": ["1", "ida", "untis:x", "nix", "1"]}})); R.append(("POST", f"{A}/chats/alive", {"json": {"ids": []}})); R.append(("POST", f"{A}/chats/alive", {"json": {"ids": [1]}}))
    R.append(("POST", f"{A}/clientlog", {"json": {"what": "voice", "info": {"a": 1}}})); R.append(("POST", f"{A}/clientlog", {"json": {"info": {}}}))
    # Methoden und Pfade
    for mth, p in (("POST", "/chats"), ("PUT", "/chats/1/messages"), ("GET", "/merges/replace"), ("DELETE", "/stickers/check"), ("POST", "/stickers/check"), ("DELETE", "/stickers/xyz"),
                   ("GET", "/chats/"), ("GET", "/nichts"), ("POST", "/nichts"), ("HEAD", "/health"), ("HEAD", "/chats"), ("PATCH", "/merges/dead"), ("OPTIONS", "/chats"),
                   ("PUT", "/avatar/ida"), ("PUT", "/avatar/a%20b")):
        R.append((mth, A + p, {}))
    # Phase 3 bis 5: jede übrige GET-Route einmal (so, wie die Dienste hier eingerichtet sind – meist „aus“)
    g("/chats/ida/messages"); g("/chats/ida/about"); g("/ida/file", params={"id": "x"}); g("/ida/file")
    g("/untis"); g("/untis/schools", params={"q": "Winnenden"}); g("/untis/chats"); g("/untis/teachers"); g("/chats/untis:abc/messages"); g("/chats/untis:abc/about")
    g("/avatar/untis:abc"); g("/untis/file", params={"id": "1"})
    g("/kept"); g("/kept/1/job"); g("/chats/kept:1/messages"); g("/chats/kept:1/about"); g("/chats/kept:1/pins"); g("/avatar/kept:1")
    g("/igstories/status"); g("/igstories/tray"); g("/igstories/avatar/22"); g("/igstories/user/22", params={"username": "mel"}); g("/igstories/user/22")
    g("/chats/1/whatsapp"); g("/chats/1/whatsapp/online", params={"from": "1", "to": "2"}); g("/whatsapp/chats"); g("/whatsapp/media/3EB0AA.jpg"); g("/whatsapp/status"); g("/whatsapp/qr.svg")
    g("/birthdays"); g("/chats/1/dm"); g("/chats/2/dm")
    g("/stats/enabled"); g("/stats/overview"); g("/chats/1/stats"); g("/scheduled")
    g("/transcript", params={"src": "mxc://x/voice?encryptedFileInfoJSON=abc"}); g("/transcript"); g("/stt/cloud"); g("/stt/local")
    g("/codes"); g("/push"); g("/prefs"); g("/fcm"); g("/fcm/client"); g("/mutes"); g("/autoread"); g("/export/x"); g("/export/x/file")
    return R


MASK = re.compile(r"^\d{13}(\.\d+)?$")


def norm(v, key=""):
    if isinstance(v, dict):
        return {k: norm(x, k) for k, x in v.items()}
    if isinstance(v, list):
        return [norm(x, key) for x in v]
    if key in ("saved",) and isinstance(v, (int, float)):
        return "<zeit>"
    if key == "key" and isinstance(v, str) and re.fullmatch(r"B[A-Za-z0-9_-]{86}", v):
        return "<vapid>"   # Push-Schlüssel: beim ersten Aufruf zufällig erzeugt (jede Seite hat ihre eigene Datenbank-Kopie)
    if key == "created" and isinstance(v, str):
        return "<id>"
    if key == "id" and isinstance(v, str) and re.fullmatch(r"[0-9a-f]{12}", v):
        return "<id>"   # Kennung einer Liste (zufällig)
    return v


KEEP = ("content-type", "cache-control", "content-disposition", "content-range", "accept-ranges", "x-content-type-options", "content-security-policy", "allow", "location")


def show(r):
    h = {k: r.headers[k] for k in KEEP if k in r.headers}
    ct = r.headers.get("content-type", "")
    if ct.startswith("application/json"):
        try:
            body = norm(r.json())
        except ValueError:
            body = r.text
    elif ct.startswith(("text/", "image/svg")):
        body = r.text
    else:
        body = "sha1:" + __import__("hashlib").sha1(r.content).hexdigest()[:12] + f" ({len(r.content)} Bytes)"
    return {"status": r.status_code, "headers": h, "body": body}


def seed(fake, workdir):
    """Start-Datenbank: Python legt alle Tabellen an und bekommt ein paar Einträge."""
    d = workdir / "seed"
    d.mkdir()
    proc, base = start("py", d, fake)
    try:
        c = httpx.Client(base_url=base, timeout=20)
        c.put(f"{A}/bookmarks/2/1", json={"msg": {"id": "1", "at": "2026-11-12T10:35:40Z", "text": "Hallo Gruppe"}, "note": "alt"})
        c.get(f"{A}/chats/1/messages"); c.get(f"{A}/chats/2/messages")   # merkt die Nachrichten (Merkzettel)
        c.put(f"{A}/stickers", json={}) if False else None
        r = c.post(f"{A}/stickers", json={"src": "mxc://x/img", "mime": "image/png"})
        c.put(f"{A}/chats/2/name", json={"name": "Maurice privat"})
        c.post(f"{A}/labels", json={"name": "Schule"})
        c.put(f"{A}/bg/image", files={"file": ("bg.png", PNG, "image/png")})
        c.put(f"{A}/avatar/2", files={"file": ("a.png", PNG, "image/png")})
        return d, r.json().get("id")
    finally:
        proc.terminate()
        proc.wait(timeout=10)
        # Einstellungen, die sonst Routen späterer Phasen setzen (push.py): Snaps still, lokale Pins, ein ausgeblendeter Chat, eine Stummschaltung
        import sqlite3
        db = sqlite3.connect(d / "chats.db")
        db.execute("CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT)")
        db.execute("CREATE TABLE IF NOT EXISTS hidden_chats (chat TEXT PRIMARY KEY, at TEXT DEFAULT '', saved REAL)")
        db.execute("CREATE TABLE IF NOT EXISTS mutes (chat TEXT PRIMARY KEY, until REAL)")
        db.execute("INSERT OR REPLACE INTO kv (k, v) VALUES ('pref_snaps_quiet', '1')")
        db.execute("INSERT OR REPLACE INTO kv (k, v) VALUES ('local_pins', '[\"ida\"]')")
        db.execute("INSERT OR REPLACE INTO hidden_chats (chat, at, saved) VALUES ('12', '2026-12-31T00:00:00Z', 1.0)")
        db.execute("INSERT OR REPLACE INTO mutes (chat, until) VALUES ('2', 0)")
        db.commit()
        db.close()


def main():
    fake = Fake()
    work = Path(tempfile.mkdtemp(prefix="chats-compare-"))
    seed_dir, sticker_id = seed(fake, work)
    dirs = {}
    for k in ("py", "rs"):
        dirs[k] = work / k
        shutil.copytree(seed_dir, dirs[k], ignore=shutil.ignore_patterns("*.log"))
    procs, bases = {}, {}
    try:
        for k in ("py", "rs"):
            procs[k], bases[k] = start(k, dirs[k], fake)
        cl = {k: httpx.Client(base_url=bases[k], timeout=30, follow_redirects=False) for k in bases}
        reqs = requests_list(sticker_id)
        reqs += [("GET", f"{A}/stickers/{sticker_id}", {}), ("GET", f"{A}/stickers/check", {"params": {"src": "mxc://x/other", "mime": "image/png"}}), ("DELETE", f"{A}/stickers/{sticker_id}", {})]
        # Stream: nur der Anfang
        diff = 0
        for method, path, kw in reqs:
            out = {}
            for k in ("py", "rs"):
                try:
                    out[k] = show(cl[k].request(method, path, **kw))
                except httpx.HTTPError as e:
                    out[k] = {"fehler": repr(e)}
            same = out["py"] == out["rs"]
            diff += not same
            label = f"{method} {path}" + (f" {kw.get('params')}" if kw.get("params") else "") + (f" {kw.get('headers')}" if kw.get("headers") else "")
            print(("gleich     " if same else "ABWEICHEND ") + label)
            if not same or VERBOSE:
                for k in ("py", "rs"):
                    print(f"    {k}: {json.dumps(out[k], ensure_ascii=False)[:1500]}")
        # SSE
        for k in ("py", "rs"):
            with cl[k].stream("GET", f"{A}/stream") as r:
                first = next(r.iter_raw())
                print(f"SSE {k}: {r.status_code} {dict((h, r.headers.get(h)) for h in ('content-type', 'cache-control', 'x-accel-buffering'))} {first!r}")
        print(f"\n{len(reqs)} Anfragen, {diff} abweichend")
        return 1 if diff else 0
    finally:
        for p in procs.values():
            p.terminate()
        for p in procs.values():
            try:
                p.wait(timeout=10)
            except subprocess.TimeoutExpired:
                p.kill()
        if not os.environ.get("KEEP_WORK"):
            shutil.rmtree(work, ignore_errors=True)
        else:
            print("Arbeitsordner:", work)


if __name__ == "__main__":
    sys.exit(main())
