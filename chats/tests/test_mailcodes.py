"""Codes aus Mails: Erkennung in Betreff/Vorschau, sonst in der ganzen Mail; eigene und alte Mails zählen nicht."""
import asyncio
import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import httpx
import pytest

from app import bus, mailcodes


def test_find_and_html():
    assert mailcodes.find("Dein Bestätigungscode: 482913") == "482913"
    assert mailcodes.find("123 456 ist dein Code") == "123 456"
    assert mailcodes.find("Rechnung Nr. 2026 vom Mai") == ""
    assert "Code: 7788" in mailcodes.html_text("<style>.a{color:#123456}</style><p>Code: 7788</p>")


@pytest.mark.python_only
def test_check(monkeypatch):
    monkeypatch.setattr(mailcodes.get_settings(), "mail_url", "http://mail")
    mailcodes._codes.clear(); mailcodes._seen.clear()
    now = int(time.time() * 1000)
    items = [
        {"id": "a", "subject": "Dein Anmeldecode", "snippet": "Hallo &amp; willkommen", "from": ["Epic Games"], "date": now - 5000},
        {"id": "b", "subject": "Code 111222", "snippet": "", "from": ["Ich"], "date": now},
        {"id": "c", "subject": "Code 333444", "snippet": "", "from": ["Alt"], "date": now - 600000},
        {"id": "d", "subject": "Hallo", "snippet": "Treffen um 1500", "from": ["Max"], "date": now},
    ]

    def handler(req: httpx.Request):
        if req.url.path == "/api/v1/threads":
            return httpx.Response(200, json={"items": items})
        if req.url.path == "/api/v1/threads/a":
            return httpx.Response(200, json={"messages": [{"subject": "Dein Anmeldecode", "text": "", "html": "<p>Dein Code lautet:</p><b>905 117</b>"}]})
        return httpx.Response(404)

    q = bus.subscribe()
    try:
        asyncio.run(_run(handler))
        assert [x["code"] for x in mailcodes.current()] == ["905 117"]
        assert q.get_nowait()["type"] == "mailcode"
    finally:
        bus.unsubscribe(q)


async def _run(handler):
    async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as c:
        await mailcodes.check(c)


@pytest.mark.python_only
def test_from_chats():
    mailcodes._codes.clear()
    now = time.time()
    iso = lambda t: time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(t))
    q = bus.subscribe()
    try:
        mailcodes.from_chats([
            {"id": "sms1", "title": "Amazon", "last": {"text": "Dein Amazon-Code: 554433", "mine": False, "at": iso(now - 10)}},
            {"id": "wa1", "title": "Max", "last": {"text": "Code 112233", "mine": True, "at": iso(now)}},
            {"id": "wa2", "title": "Alt", "last": {"text": "PIN 9876", "mine": False, "at": iso(now - 900)}},
        ])
        assert [(x["chat"], x["code"]) for x in mailcodes.current()] == [("sms1", "554433")]
        assert q.get_nowait()["type"] == "code"
        mailcodes.from_chats([{"id": "sms1", "title": "Amazon", "last": {"text": "Dein Amazon-Code: 554433", "at": iso(now - 10)}}])
        assert q.empty()   # schon gemeldet
    finally:
        bus.unsubscribe(q)


@pytest.mark.skipif(not os.environ.get("CHATS_RS_BIN"), reason="Python: test_check prüft dasselbe direkt (der Loop fragt erst nach 15 s)")
def test_http_mailcodes_rust(client):
    """Rust: Server mit MAIL_URL auf einen Ersatz-Mail-Dienst starten; die erste Runde läuft sofort, GET /codes zeigt den Code."""
    from tests.conftest import rust_with_env

    now = int(time.time() * 1000)
    items = [
        {"id": "a", "subject": "Dein Anmeldecode", "snippet": "Hallo &amp; willkommen", "from": ["Epic Games"], "date": now - 5000},
        {"id": "b", "subject": "Code 111222", "snippet": "", "from": ["Ich"], "date": now},
        {"id": "c", "subject": "Code 333444", "snippet": "", "from": ["Alt"], "date": now - 600000},
        {"id": "d", "subject": "Hallo", "snippet": "Treffen um 1500", "from": ["Max"], "date": now},
    ]
    seen = []

    class H(BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_GET(self):
            seen.append(self.path)
            if self.path.startswith("/api/v1/threads?"):
                out = json.dumps({"items": items}).encode()
            elif self.path == "/api/v1/threads/a":
                out = json.dumps({"messages": [{"subject": "Dein Anmeldecode", "text": "", "html": "<p>Dein Code lautet:</p><b>905 117</b>"}]}).encode()
            else:
                self.send_response(404); self.end_headers(); return
            self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers()
            self.wfile.write(out)

    srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    from app import store
    with store._lock:
        store.db().execute("INSERT OR REPLACE INTO kv (k, v) VALUES ('pref_mail_codes', '1')")
        store.db().commit()
    try:
        with rust_with_env(client, mail_url=f"http://127.0.0.1:{srv.server_port}"):
            got = []
            for _ in range(100):
                got = client.get("/api/v1/codes").json()["items"]
                if got:
                    break
                time.sleep(0.05)
            assert [(x["id"], x["code"], x["from"]) for x in got] == [("a", "905 117", "Epic Games")]
            assert any("q=after%3A" in p for p in seen) and "/api/v1/threads/a" in seen
    finally:
        with store._lock:
            store.db().execute("DELETE FROM kv WHERE k='pref_mail_codes'")
            store.db().commit()
        srv.shutdown()
