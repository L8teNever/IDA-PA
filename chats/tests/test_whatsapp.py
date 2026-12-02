"""WhatsApp-Status und „online“ (whatsapp.py): Zuordnung Beeper-Chat → WhatsApp-Kennung, Ring/online in der Liste, Gesehen, Anmeldung."""
import asyncio
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from app import api, store, whatsapp

API = "/api/v1"
LID, PN = "188686687809777", "4917652206200"


class FakeWa:
    def __init__(self):
        self.watch: list[str] = []
        self.auth = ""
        self.statuses = [{"id": "3EB0AA", "ids": [LID, PN], "name": "Lena", "at": int(time.time()) - 600, "kind": "image", "text": "Hi", "file": "3EB0AA.jpg"},
                         {"id": "3EB0BB", "ids": ["999"], "name": "X", "at": int(time.time()) - 60, "kind": "text", "text": "andere", "file": ""}]
        self.presence = {LID: {"online": True, "last_seen": None, "at": int(time.time())}}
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
                if self.path == "/presence":
                    return self.reply(200, {"items": outer.presence})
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
                self.reply(200, {"ok": True})

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.srv.server_port}"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()


def _chat(cid, pid, phone="+49 176 52206200", typ="single"):
    return {"id": f"!{cid}:beeper.local", "localChatID": cid, "type": typ,
            "participants": {"items": [{"id": pid, "phoneNumber": phone, "isSelf": False}, {"id": "@me:beeper.com", "isSelf": True}]}}


def test_ids_of():
    assert whatsapp.ids_of(_chat("1", f"@whatsapp_lid-{LID}:beeper.local")) == ([LID, PN], f"{LID}@lid")
    assert whatsapp.ids_of(_chat("1", f"@whatsapp_{PN}:beeper.local")) == ([PN], f"{PN}@s.whatsapp.net")
    assert whatsapp.ids_of(_chat("1", "@instagramgo_5:beeper.local")) == ([], "")
    assert whatsapp.ids_of(_chat("1", f"@whatsapp_lid-{LID}:beeper.local", typ="group")) == ([], "")


@pytest.fixture
def wa(client, monkeypatch):
    fake = FakeWa()
    s = whatsapp.get_settings()
    monkeypatch.setattr(s, "whatsapp_url", fake.url)
    monkeypatch.setattr(s, "whatsapp_token", "geheim")

    async def rest():
        return [{**c, "id": c["localChatID"]} for c in [_chat("48256", f"@whatsapp_lid-{LID}:beeper.local"), _chat("7", "@snap:beeper.local")]]
    monkeypatch.setattr(api, "rest_chats_safe", rest)
    whatsapp._state.update(map={}, jids=[], map_at=0.0, statuses=[], presence={}, watch="")
    with store._lock:
        whatsapp._db().execute("DELETE FROM wa_seen")
        store.db().commit()
    yield fake
    whatsapp._state.update(map={}, jids=[], map_at=0.0, statuses=[], presence={}, watch="")


def test_sync_ring_online_seen(client, wa):
    asyncio.run(whatsapp.sync())
    assert wa.watch == [f"{LID}@lid"]
    assert wa.auth == "Bearer geheim"
    items = whatsapp.apply_list([{"id": "48256"}, {"id": "7"}])
    assert items[0]["wa"] == {"n": 1, "seen": False, "online": True, "last_seen": None}
    assert "wa" not in items[1]

    d = client.get(f"{API}/chats/48256/whatsapp").json()
    assert d["presence"]["online"] is True
    assert [x["id"] for x in d["items"]] == ["3EB0AA"]
    assert d["items"][0]["url"] == f"{API}/whatsapp/media/3EB0AA.jpg"

    r = client.get(d["items"][0]["url"])
    assert r.status_code == 200 and r.content.startswith(b"\xff\xd8")
    assert client.get(f"{API}/whatsapp/media/..%2Fx.jpg").status_code == 404

    assert client.post(f"{API}/whatsapp/seen", json={"ids": ["3EB0AA"]}).json()["ok"]
    assert whatsapp.apply_list([{"id": "48256"}])[0]["wa"]["seen"] is True


def test_status_and_qr(client, wa):
    d = client.get(f"{API}/whatsapp/status").json()
    assert d["state"] == "qr" and d["qr"] is True and "2@abc" not in json.dumps(d)   # der QR-Text selbst geht nur als Bild raus
    r = client.get(f"{API}/whatsapp/qr.svg")
    assert r.status_code == 200 and r.headers["content-type"].startswith("image/svg")
    assert client.post(f"{API}/whatsapp/login").json()["ok"]


def test_off_without_url(client, monkeypatch):
    monkeypatch.setattr(whatsapp.get_settings(), "whatsapp_url", "")
    assert client.get(f"{API}/whatsapp/status").json()["state"] == "aus"
    assert client.get(f"{API}/chats/1/whatsapp").json() == {"items": [], "presence": None}
    assert whatsapp.apply_list([{"id": "1"}]) == [{"id": "1"}]
