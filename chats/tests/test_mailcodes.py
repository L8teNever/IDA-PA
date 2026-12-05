"""Codes aus Mails: Erkennung in Betreff/Vorschau, sonst in der ganzen Mail; eigene und alte Mails zählen nicht."""
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer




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
    from ._db import store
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
