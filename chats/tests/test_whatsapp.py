"""WhatsApp-Status und „online“ (Rust: whatsapp.rs): Zuordnung Beeper-Chat → WhatsApp-Kennung, Ring/online in der Liste, Gesehen, Anmeldung."""
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from ._db import store

API = "/api/v1"
LID, PN = "188686687809777", "4917652206200"


class FakeWa:
    def __init__(self):
        self.watch: list[str] = []
        self.auth = ""
        self.statuses = [{"id": "3EB0AA", "ids": [LID, PN], "name": "Lena", "at": int(time.time()) - 600, "kind": "image", "text": "Hi", "file": "3EB0AA.jpg"},
                         {"id": "3EB0BB", "ids": ["999"], "name": "X", "at": int(time.time()) - 60, "kind": "text", "text": "andere", "file": ""}]
        self.presence = {LID: {"online": True, "last_seen": None, "at": int(time.time())}}
        self.delivered = {"since": 1796200000, "items": {}}
        self.typing: dict = {}
        self.typing_seq = 0
        self.typing_paths: list[str] = []
        self.history: list[dict] = []
        self.first = None
        self.hist_paths: list[str] = []
        self.hold = 0.0   # Long-Poll: so lange hält /typing?wait=<aktueller Stand> die Antwort zurück
        self.logins: list[str] = []
        outer = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def reply(self, code, body, ctype="application/json"):
                b = body if isinstance(body, bytes) else json.dumps(body).encode()
                self.send_response(code)
                self.send_header("content-type", ctype)
                self.send_header("content-length", str(len(b)))
                self.end_headers()
                self.wfile.write(b)

            def do_GET(self):
                outer.auth = self.headers.get("authorization", "")
                if self.path == "/statuses":
                    return self.reply(200, {"items": outer.statuses})
                if self.path.startswith("/typing"):
                    outer.typing_paths.append(self.path)
                    if self.path.startswith("/typing?wait="):   # Long-Poll wie der echte Dienst: kurz warten, bis sich etwas ändert
                        end = time.time() + outer.hold
                        while time.time() < end and self.path == f"/typing?wait={outer.typing_seq}":
                            time.sleep(0.05)
                    return self.reply(200, {"seq": outer.typing_seq, "ttl": 25, "items": outer.typing})
                if self.path.startswith("/presence/history"):
                    outer.hist_paths.append(self.path)
                    return self.reply(200, {"items": outer.history, "first": outer.first})
                if self.path == "/presence":
                    return self.reply(200, {"items": outer.presence, "delivered": outer.delivered})
                if self.path == "/status":
                    return self.reply(200, {"state": "qr", "qr": "2@abc", "qr_expires": 99, "me": "", "error": "", "statuses": 2, "watching": 1})
                if self.path == "/qr.svg":
                    return self.reply(200, b"<svg/>", "image/svg+xml")
                if self.path == "/media/3EB0AA.jpg":
                    return self.reply(200, b"\xff\xd8jpeg", "image/jpeg")
                self.reply(404, {})

            def do_PUT(self):
                n = int(self.headers.get("content-length") or 0)
                outer.watch = json.loads(self.rfile.read(n))["jids"]
                self.reply(200, {"ok": True})

            def do_POST(self):
                outer.logins.append(self.path)
                self.reply(200, {"ok": True})

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.srv.server_port}"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()


def _chat(cid, pid, phone="+49 176 52206200", typ="single"):
    return {"id": f"!{cid}:beeper.local", "localChatID": cid, "type": typ,
            "participants": {"items": [{"id": pid, "phoneNumber": phone, "isSelf": False}, {"id": "@me:beeper.com", "isSelf": True}]}}


# ---------------- Über HTTP ----------------
from tests.conftest import BusTap  # noqa: E402

WA_LIST = [_chat("1", f"@whatsapp_lid-{LID}:beeper.local"), _chat("7", "@snap:beeper.local")]


@pytest.fixture
def wa_http(client, fake, monkeypatch):
    """Ersatz-WhatsApp-Dienst; Beepers Chatliste (REST) liefert Chat 1 als WhatsApp-Einzelchat. Eigener Server mit
    WHATSAPP_URL (seine Takte gleichen selbst ab)."""
    f = FakeWa()
    fake.chat_list = WA_LIST
    with store._lock:
        store.db().execute("DELETE FROM wa_seen")
        store.db().commit()
    try:
        from tests.conftest import rust_with_env   # eigener Server mit WHATSAPP_URL (seine Takte gleichen selbst ab)
        with rust_with_env(client, whatsapp_url=f.url, whatsapp_token="geheim"):
            yield f
    finally:
        fake.chat_list = None


def _synced(client):
    """Abgleich mit dem Dienst: der Server gleicht nach dem Start von selbst ab (warten)."""
    for _ in range(100):
        if client.get(f"{API}/whatsapp/chats").json()["items"]:
            return
        time.sleep(0.1)
    raise AssertionError("kein Abgleich")


def _wait(tap, kind, timeout=10.0):
    """Ereignis abwarten: der Server holt Online-Status/„schreibt“ von selbst (offene App → alle 3 s bzw. Long-Poll)."""
    return tap.get(kind, timeout)


def _list_item(client, cid):
    return next(c for c in client.get(f"{API}/chats").json()["items"] if c["id"] == cid)


def test_http_ring_online_seen(client, fake, wa_http):
    _synced(client)
    assert wa_http.watch == [f"{LID}@lid"] and wa_http.auth == "Bearer geheim"
    want = ("search_chats", {"query": "999", "scope": "participants", "type": "single", "limit": 10})   # Status ohne Chat: gesucht
    for _ in range(50):
        if want in fake.calls:
            break
        time.sleep(0.1)
    assert want in fake.calls
    it = _list_item(client, "1")
    assert it["wa"] == {"n": 1, "seen": False, "online": True, "last_seen": None}
    assert it["wa_dlv"] == {"at": None, "since": 1796200000}
    assert "wa" not in _list_item(client, "2")

    d = client.get(f"{API}/chats/1/whatsapp").json()
    assert d["presence"] == {"online": True, "last_seen": None} and d["typing"] is None and d["delivered"] == {"at": None, "since": 1796200000}
    assert d["items"] == [{"id": "3EB0AA", "at": wa_http.statuses[0]["at"], "kind": "image", "text": "Hi", "name": "Lena", "url": f"{API}/whatsapp/media/3EB0AA.jpg", "seen": False}]
    r = client.get(d["items"][0]["url"])
    assert r.status_code == 200 and r.content.startswith(b"\xff\xd8") and r.headers["content-type"].startswith("image/jpeg")
    assert client.get(f"{API}/whatsapp/media/..%2Fx.jpg").status_code == 404
    assert client.get(f"{API}/whatsapp/media/weg.jpg").status_code == 404
    assert client.get(f"{API}/chats/7/whatsapp").json() == {"items": [], "presence": None, "typing": None, "delivered": None, "typed": None}

    x = client.get(f"{API}/whatsapp/chats").json()["items"]
    assert [i["id"] for i in x] == ["1"] and x[0]["n"] == 1 and x[0]["seen"] is False and x[0]["at"] == wa_http.statuses[0]["at"]
    assert client.post(f"{API}/whatsapp/seen", json={"ids": ["3EB0AA", ""]}).json() == {"ok": True}
    assert client.post(f"{API}/whatsapp/seen", json={"ids": "x"}).status_code == 422
    assert client.get(f"{API}/whatsapp/chats").json()["items"][0]["seen"] is True
    assert _list_item(client, "1")["wa"]["seen"] is True
    assert client.get(f"{API}/chats/1/whatsapp").json()["items"][0]["seen"] is True


def test_http_presence_delivered_typing_live(client, wa_http):
    _synced(client)
    tap = BusTap(client)
    try:
        wa_http.presence[LID] = {"online": False, "last_seen": 1796220000, "at": int(time.time()) + 1}
        evt = _wait(tap, "presence")
        assert evt == {"type": "presence", "items": {"1": {"online": False, "last_seen": 1796220000}}}
        wa_http.delivered["items"] = {PN: 1796220000}   # Bestätigung kam unter der Nummer
        evt = _wait(tap, "delivered")
        assert evt == {"type": "delivered", "items": {"1": {"at": 1796220000, "since": 1796200000}}}
        assert _list_item(client, "1")["wa"]["online"] is False

        wa_http.hold = 1.5
        now = int(time.time())
        wa_http.typing, wa_http.typing_seq = {PN: {"state": "typing", "at": now}}, 1
        evt = _wait(tap, "typing")
        assert evt == {"type": "typing", "ttl": 25, "items": {"1": {"state": "typing", "at": now}}}
        assert client.get(f"{API}/chats/1/whatsapp").json()["typing"] == {"state": "typing", "at": now}
        wa_http.typing, wa_http.typing_seq = {}, 2   # aufgehört
        assert _wait(tap, "typing")["items"] == {"1": None}
        assert any(p.startswith("/typing?wait=") for p in wa_http.typing_paths)
    finally:
        tap.close()


def test_http_beeper_sammelchat_schreibt_nur_einmal(client, fake, wa_http):
    """Beeper führt einen Sammelchat zusätzlich zu den Chats dahinter: „schreibt …“ gilt nur für den echten WhatsApp-Chat."""
    top = {**_chat("9066", f"@whatsapp_lid-{LID}:beeper.local"), "accountID": "hungryserv", "title": "Lena", "lastActivity": "2026-12-10T10:00:00Z"}
    wa = {**_chat("9062", f"@whatsapp_lid-{LID}:beeper.local"), "accountID": "whatsapp.49", "title": "! Lena"}
    ig = {**_chat("9061", "@instagramgo_5:beeper.local"), "accountID": "instagramgo.1", "title": "lena"}
    fake.chat_list = [top]
    fake.chat_meta.update({"9066": {**top, "merge": {"chatIDs": ["9062", "9061"]}}, "9062": wa, "9061": ig})
    try:
        from tests.conftest import rust_with_env
        with rust_with_env(client, whatsapp_url=wa_http.url, whatsapp_token="geheim"):   # frisch gestartet: kennt nur diese Liste
            _synced(client)
            assert client.get(f"{API}/chats/9062/whatsapp").json()["presence"]["online"] is True   # wie beim Öffnen des Chats
            tap = BusTap(client)
            try:
                now = int(time.time())
                wa_http.typing, wa_http.typing_seq = {PN: {"state": "typing", "at": now}}, 1
                assert _wait(tap, "typing")["items"] == {"9062": {"state": "typing", "at": now}}
            finally:
                tap.close()
    finally:
        for k in ("9066", "9062", "9061"):
            fake.chat_meta.pop(k, None)


def test_http_online_history(client, wa_http):
    now = int(time.time())
    wa_http.first = now - 3 * 86400
    wa_http.history = [{"t": now - 600, "on": True}, {"t": now - 300, "on": False}]
    d = client.get(f"{API}/chats/1/whatsapp/online", params={"from": now - 3600, "to": now + 999}).json()
    assert d["online"] == [[now - 600, now - 300]] and d["total"] == 300 and d["untracked"] == [] and d["first"] == now - 3 * 86400
    assert d["from"] == now - 3600 and d["to"] <= time.time() and f"ids={LID}%2C{PN}" in wa_http.hist_paths[-1]
    assert client.get(f"{API}/chats/1/whatsapp/online", params={"from": now, "to": now - 10}).status_code == 400
    assert client.get(f"{API}/chats/7/whatsapp/online", params={"from": now - 60, "to": now}).status_code == 404
    assert client.get(f"{API}/chats/1/whatsapp/online", params={"from": "x", "to": now}).status_code == 422


def test_http_status_qr_login_logout(client, wa_http):
    d = client.get(f"{API}/whatsapp/status").json()
    assert d == {"configured": True, "state": "qr", "me": "", "error": "", "qr": True, "qr_expires": 99, "statuses": 2, "watching": 1}
    r = client.get(f"{API}/whatsapp/qr.svg")
    assert r.status_code == 200 and r.headers["content-type"].startswith("image/svg") and r.headers["cache-control"] == "no-store"
    assert client.post(f"{API}/whatsapp/login").json() == {"ok": True}
    _synced(client)
    assert client.post(f"{API}/whatsapp/logout").json() == {"ok": True}
    assert wa_http.logins == ["/login", "/logout"]
    assert client.get(f"{API}/whatsapp/chats").json() == {"items": []}   # Status weg


def test_http_whatsapp_off(client):
    """Der Server der Tests läuft ohne WHATSAPP_URL."""
    assert client.get(f"{API}/whatsapp/status").json() == {"configured": False, "state": "aus"}
    assert client.get(f"{API}/chats/1/whatsapp").json() == {"items": [], "presence": None}
    assert client.get(f"{API}/whatsapp/chats").json() == {"items": []}
    assert client.post(f"{API}/whatsapp/login").status_code == 400
    assert client.get(f"{API}/whatsapp/qr.svg").status_code == 404
    assert "wa" not in _list_item(client, "1")
