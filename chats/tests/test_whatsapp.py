"""WhatsApp-Status und „online“ (whatsapp.py): Zuordnung Beeper-Chat → WhatsApp-Kennung, Ring/online in der Liste, Gesehen, Anmeldung."""
import asyncio
import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from app import api, bus, push, store, whatsapp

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


def test_ids_of():
    assert whatsapp.ids_of(_chat("1", f"@whatsapp_lid-{LID}:beeper.local")) == ([LID, PN], f"{LID}@lid")
    assert whatsapp.ids_of(_chat("1", f"@whatsapp_{PN}:beeper.local")) == ([PN], f"{PN}@s.whatsapp.net")
    assert whatsapp.ids_of(_chat("1", "@instagramgo_5:beeper.local")) == ([], "")
    assert whatsapp.ids_of(_chat("1", f"@whatsapp_lid-{LID}:beeper.local", typ="group")) == ([], "")


@pytest.fixture
def wa(client, monkeypatch):   # nur Python (biegt Innereien um); Gegenstück für beide Server: wa_http
    fake = FakeWa()
    s = whatsapp.get_settings()
    monkeypatch.setattr(s, "whatsapp_url", fake.url)
    monkeypatch.setattr(s, "whatsapp_token", "geheim")

    async def rest():
        return [{**c, "id": c["localChatID"]} for c in [_chat("48256", f"@whatsapp_lid-{LID}:beeper.local"), _chat("7", "@snap:beeper.local")]]
    monkeypatch.setattr(api, "rest_chats_safe", rest)

    async def no_find(num):
        fake.finds.append(num)
        return None
    fake.finds = []
    monkeypatch.setattr(whatsapp, "find_chat", no_find)
    whatsapp._extra.clear()
    whatsapp._miss.clear()
    whatsapp._state.update(map={}, jids=[], map_at=0.0, statuses=[], presence={}, last_pres=None, watch="", delivered={"since": 0, "items": {}}, last_dlv=None)
    whatsapp._typing.update(seq=None, items={}, ttl=25, last={})
    whatsapp._typing_note.update(last={}, sent={}, shown={})
    with store._lock:
        whatsapp._db().execute("DELETE FROM wa_seen")
        store.db().commit()
    yield fake
    whatsapp._state.update(map={}, jids=[], map_at=0.0, statuses=[], presence={}, last_pres=None, watch="", delivered={"since": 0, "items": {}}, last_dlv=None)


@pytest.mark.python_only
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


@pytest.mark.python_only
def test_status_of_old_chat_is_found(client, wa, monkeypatch):
    """Status von jemandem, dessen Chat nicht unter den neuesten 200 ist: Chat wird über Beeper gesucht und bekommt den Ring."""
    async def find(num):
        wa.finds.append(num)
        return ("26180", ["999", "4915750482679"]) if num == "999" else None
    monkeypatch.setattr(whatsapp, "find_chat", find)
    asyncio.run(whatsapp.sync())
    assert wa.finds == ["999"]
    assert whatsapp.apply_list([{"id": "26180"}])[0]["wa"]["n"] == 1
    assert [x["id"] for x in client.get(f"{API}/chats/26180/whatsapp").json()["items"]] == ["3EB0BB"]
    whatsapp._state["map_at"] = 0.0          # neu gebaute Zuordnung behält den gefundenen Chat, ohne erneut zu suchen
    asyncio.run(whatsapp.sync())
    assert wa.finds == ["999"] and "26180" in whatsapp._state["map"]


@pytest.mark.python_only
def test_unknown_status_searched_once(client, wa):
    asyncio.run(whatsapp.sync())
    asyncio.run(whatsapp.sync())
    assert wa.finds == ["999"]


@pytest.mark.python_only
def test_status_and_qr(client, wa):
    d = client.get(f"{API}/whatsapp/status").json()
    assert d["state"] == "qr" and d["qr"] is True and "2@abc" not in json.dumps(d)   # der QR-Text selbst geht nur als Bild raus
    r = client.get(f"{API}/whatsapp/qr.svg")
    assert r.status_code == 200 and r.headers["content-type"].startswith("image/svg")
    assert client.post(f"{API}/whatsapp/login").json()["ok"]


@pytest.mark.python_only
def test_off_without_url(client, monkeypatch):
    monkeypatch.setattr(whatsapp.get_settings(), "whatsapp_url", "")
    assert client.get(f"{API}/whatsapp/status").json()["state"] == "aus"
    assert client.get(f"{API}/chats/1/whatsapp").json() == {"items": [], "presence": None}
    assert whatsapp.apply_list([{"id": "1"}]) == [{"id": "1"}]


@pytest.mark.python_only
def test_status_list(client, wa):
    """Liste „Status“: nur Chats mit aktuellem Status, neue (ungesehene) oben; gesehen rutscht nach unten."""
    asyncio.run(whatsapp.sync())
    d = client.get(f"{API}/whatsapp/chats").json()["items"]
    ids = [x["id"] for x in d]
    assert "48256" in ids and "7" not in ids
    x = next(i for i in d if i["id"] == "48256")
    assert x["n"] == 1 and x["seen"] is False and x["at"] > 0
    client.post(f"{API}/whatsapp/seen", json={"ids": ["3EB0AA"]})
    x = next(i for i in client.get(f"{API}/whatsapp/chats").json()["items"] if i["id"] == "48256")
    assert x["seen"] is True
    whatsapp._state["statuses"] = []          # Status abgelaufen → Chat fällt raus
    assert client.get(f"{API}/whatsapp/chats").json()["items"] == []


@pytest.mark.python_only
def test_presence_live_sse(client, wa):
    """Ändert sich der Online-Status, geht sofort ein „presence“-Ereignis an offene Fenster raus."""
    q = bus.subscribe()
    try:
        asyncio.run(whatsapp.sync())
        assert q.empty()   # erster Stand setzt nur die Basis, kein leeres Update
        asyncio.run(whatsapp.sync_presence())
        assert q.empty()   # unverändert → nichts senden
        wa.presence[LID] = {"online": False, "last_seen": 1796220000, "at": int(time.time()) + 1}
        asyncio.run(whatsapp.sync_presence())
        evt = q.get_nowait()
        assert evt == {"type": "presence", "items": {"48256": {"online": False, "last_seen": 1796220000}}}
        wa.presence[LID] = {"online": True, "last_seen": None, "at": int(time.time()) + 2}
        asyncio.run(whatsapp.sync_presence())
        evt = q.get_nowait()
        assert evt == {"type": "presence", "items": {"48256": {"online": True, "last_seen": None}}}
    finally:
        bus.unsubscribe(q)


@pytest.mark.python_only
def test_snapshot_refreshes_presence(client, wa, monkeypatch):
    """Auch eine aus dem Speicher gelieferte Chatliste (snapshot) bekommt den aktuellen Online-Status."""
    asyncio.run(whatsapp.sync())
    monkeypatch.setattr(api, "SNAP_MAX_AGE", 60.0)
    monkeypatch.setitem(api._snap, "t", time.monotonic())
    monkeypatch.setitem(api._snap, "clean", True)
    monkeypatch.setitem(api._snap, "out", {"items": [{"id": "48256", "wa": {"n": 0, "seen": True, "online": False, "last_seen": 1}}], "next": None})
    hit = api.snapshot()
    assert hit["items"][0]["wa"]["online"] is True
    wa.presence[LID] = {"online": False, "last_seen": 1796220123, "at": int(time.time()) + 5}
    asyncio.run(whatsapp.sync_presence())
    hit2 = api.snapshot()
    assert hit2["items"][0]["wa"]["online"] is False
    assert hit2["items"][0]["wa"]["last_seen"] == 1796220123


@pytest.mark.python_only
def test_delivered_live_sse(client, wa):
    """Zustellbestätigung („angekommen“): in der Liste als wa_dlv, im Chat-Info und sofort live an offene Fenster."""
    q = bus.subscribe()
    try:
        asyncio.run(whatsapp.sync())
        assert q.empty()
        assert whatsapp.apply_list([{"id": "48256"}])[0]["wa_dlv"] == {"at": None, "since": 1796200000}
        wa.delivered["items"] = {PN: 1796220000}   # Bestätigung kam unter der Nummer, der Chat kennt beide Kennungen
        asyncio.run(whatsapp.sync_presence())
        assert q.get_nowait() == {"type": "delivered", "items": {"48256": {"at": 1796220000, "since": 1796200000}}}
        asyncio.run(whatsapp.sync_presence())
        assert q.empty()   # unverändert → nichts senden
        assert whatsapp.apply_list([{"id": "48256"}, {"id": "7"}])[1].get("wa_dlv") is None
        assert client.get(f"{API}/chats/48256/whatsapp").json()["delivered"]["at"] == 1796220000
    finally:
        bus.unsubscribe(q)


@pytest.mark.python_only
def test_typing_live_sse(client, wa):
    """„schreibt …“ / „nimmt Audio auf …“ geht als Ereignis „typing“ an offene Fenster; erst ohne, dann mit Long-Poll-Stand."""
    asyncio.run(whatsapp.sync())
    q = bus.subscribe()
    try:
        asyncio.run(whatsapp.sync_typing())
        assert q.empty()                                 # niemand schreibt
        assert wa.typing_paths[-1] == "/typing"           # erster Abruf ohne Warten
        now = int(time.time())
        wa.typing, wa.typing_seq = {PN: {"state": "typing", "at": now}}, 1   # Kennung über die Nummer reicht
        asyncio.run(whatsapp.sync_typing())
        assert wa.typing_paths[-1] == "/typing?wait=0"
        assert q.get_nowait() == {"type": "typing", "ttl": 25, "items": {"48256": {"state": "typing", "at": now}}}
        assert client.get(f"{API}/chats/48256/whatsapp").json()["typing"] == {"state": "typing", "at": now}
        asyncio.run(whatsapp.sync_typing())
        assert q.empty()                                 # unverändert → nichts senden
        wa.typing, wa.typing_seq = {LID: {"state": "audio", "at": now + 1}}, 2
        asyncio.run(whatsapp.sync_typing())
        assert q.get_nowait()["items"] == {"48256": {"state": "audio", "at": now + 1}}
        wa.typing, wa.typing_seq = {}, 3                 # aufgehört
        asyncio.run(whatsapp.sync_typing())
        assert q.get_nowait()["items"] == {"48256": None}
        wa.typing, wa.typing_seq = {LID: {"state": "typing", "at": now - 60}}, 4   # verfallen (älter als ttl)
        asyncio.run(whatsapp.sync_typing())
        assert q.empty()
    finally:
        bus.unsubscribe(q)


@pytest.mark.python_only
def test_typing_push(client, wa, monkeypatch):
    """Meldung aufs Handy, sobald jemand anfängt zu schreiben bzw. aufnimmt – nicht bei jedem Long-Poll erneut, nicht stumm,
    und wieder weggenommen, wenn keine Nachricht hinterherkommt."""
    sent, gone = [], []

    async def fake_send(p):
        sent.append(p)
        return 1

    async def fake_dismiss(key):
        gone.append(key)
    monkeypatch.setattr(push, "has_subs", lambda: True)
    monkeypatch.setattr(push, "send", fake_send)
    monkeypatch.setattr(push, "dismiss", fake_dismiss)
    monkeypatch.setattr(push, "mutes", lambda: {})
    asyncio.run(whatsapp.sync())
    now = int(time.time())

    def step(items, seq):
        wa.typing, wa.typing_seq = items, seq
        asyncio.run(whatsapp.sync_typing())

    step({LID: {"state": "typing", "at": now}}, 1)
    assert [(p["chat"], p["body"]) for p in sent] == [("48256", "schreibt …")]
    step({LID: {"state": "typing", "at": now + 1}}, 2)          # tippt weiter → keine zweite Meldung
    step({LID: {"state": "audio", "at": now + 2}}, 3)           # nimmt jetzt auf → neue Meldung
    assert [p["body"] for p in sent] == ["schreibt …", "🎤 nimmt Audio auf …"]
    step({}, 4)                                                 # aufgehört ohne Nachricht → wegnehmen
    assert gone == ["48256"]
    step({LID: {"state": "typing", "at": now + 3}}, 5)          # gleich wieder: Sperre (60 s) – keine neue Meldung
    assert len(sent) == 2
    push.new_note("48256")                                      # echte Nachricht ersetzt die Meldung → nicht wegnehmen
    step({}, 6)
    assert gone == ["48256"]
    monkeypatch.setattr(push, "prefs", lambda: {"wa_typing_push": False})
    whatsapp._typing_note.update(sent={})
    step({LID: {"state": "typing", "at": now + 4}}, 7)          # ausgeschaltet → still
    assert len(sent) == 2


def test_online_spans():
    """Online-Zeiten: Wechsel → Abschnitte, Marke down beendet „online“ und gilt bis up als nicht mitverfolgt, Zeitraum wird zugeschnitten."""
    D = 86400
    frm, to = 10 * D, 11 * D
    items = [{"t": frm - 100, "ids": [LID], "on": True}, {"t": frm + 50, "on": False},   # lief schon vor dem Zeitraum
             {"t": frm + 1000, "on": True}, {"t": frm + 1000 + 30, "on": True}, {"t": frm + 1100, "on": False},
             {"t": frm + 2000, "on": True}, {"t": frm + 2100, "down": True},            # Neustart mitten im Online
             {"t": frm + 2500, "up": True}, {"t": frm + 3000, "on": True}]               # bis jetzt online
    d = whatsapp.online_spans(items, 0, frm, to)
    assert d["online"] == [[frm, frm + 50], [frm + 1000, frm + 1100], [frm + 2000, frm + 2100], [frm + 3000, to]]
    assert d["untracked"] == [[frm + 2100, frm + 2500]]
    assert d["total"] == 50 + 100 + 100 + (to - frm - 3000)
    # Aufzeichnung beginnt erst im Zeitraum: davor unbekannt
    d = whatsapp.online_spans([{"t": frm + 500, "down": True}, {"t": frm + 600, "up": True}], frm, frm, to)
    assert d["online"] == [] and d["untracked"] == [[frm, frm + 600]]
    # gar nichts aufgezeichnet
    assert whatsapp.online_spans([], None, frm, to)["untracked"] == [[frm, to]]


@pytest.mark.python_only
def test_online_history_endpoint(client, wa):
    now = int(time.time())
    wa.first = now - 3 * 86400
    wa.history = [{"t": now - 600, "on": True}, {"t": now - 300, "on": False}]
    d = client.get(f"{API}/chats/48256/whatsapp/online", params={"from": now - 3600, "to": now + 999}).json()
    assert d["online"] == [[now - 600, now - 300]] and d["total"] == 300 and d["untracked"] == []
    assert d["to"] <= time.time() and f"ids={LID}%2C{PN}" in wa.hist_paths[-1]
    assert client.get(f"{API}/chats/48256/whatsapp/online", params={"from": now, "to": now - 10}).status_code == 400
    assert client.get(f"{API}/chats/7/whatsapp/online", params={"from": now - 60, "to": now}).status_code == 404


# ---------------- Über HTTP: gegen Python und Rust (CHATS_RS_BIN) ----------------
import os  # noqa: E402

from tests.conftest import BusTap  # noqa: E402

RUST = bool(os.environ.get("CHATS_RS_BIN"))
WA_LIST = [_chat("1", f"@whatsapp_lid-{LID}:beeper.local"), _chat("7", "@snap:beeper.local")]


@pytest.fixture
def wa_http(client, fake, monkeypatch):
    """Ersatz-WhatsApp-Dienst; Beepers Chatliste (REST) liefert Chat 1 als WhatsApp-Einzelchat. Rust: eigener Server mit
    WHATSAPP_URL (seine Takte gleichen selbst ab); Python: die Takte laufen im Test nicht, sync() wird von Hand gerufen."""
    f = FakeWa()
    fake.chat_list = WA_LIST
    with store._lock:
        store.db().execute("DELETE FROM wa_seen")
        store.db().commit()
    try:
        if RUST:
            from tests.conftest import rust_with_env
            with rust_with_env(client, whatsapp_url=f.url, whatsapp_token="geheim"):
                yield f
            return
        st = whatsapp.get_settings()
        monkeypatch.setattr(st, "whatsapp_url", f.url)
        monkeypatch.setattr(st, "whatsapp_token", "geheim")

        async def rest():
            return [{**c, "id": c["localChatID"]} for c in WA_LIST]
        monkeypatch.setattr(api, "rest_chats_safe", rest)
        whatsapp._extra.clear()
        whatsapp._miss.clear()
        whatsapp._state.update(map={}, jids=[], map_at=0.0, statuses=[], presence={}, last_pres=None, watch="", delivered={"since": 0, "items": {}}, last_dlv=None)
        whatsapp._typing.update(seq=None, items={}, ttl=25, last={})
        whatsapp._typing_note.update(last={}, sent={}, shown={})
        yield f
        whatsapp._state.update(map={}, jids=[], map_at=0.0, statuses=[], presence={}, last_pres=None, watch="", delivered={"since": 0, "items": {}}, last_dlv=None)
    finally:
        fake.chat_list = None


def _synced(client):
    """Abgleich mit dem Dienst: Rust gleicht nach dem Start von selbst ab (warten), Python von Hand."""
    if not RUST:
        asyncio.run(whatsapp.sync())
        return
    for _ in range(100):
        if client.get(f"{API}/whatsapp/chats").json()["items"]:
            return
        time.sleep(0.1)
    raise AssertionError("kein Abgleich")


def _wait(tap, kind, step=None, timeout=10.0):
    """Ereignis abwarten: Rust holt Online-Status/„schreibt“ von selbst (offene App → alle 3 s bzw. Long-Poll), Python von Hand."""
    if not RUST and step:
        asyncio.run(step())
    return tap.get(kind, timeout if RUST else 1.0)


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
    assert client.get(f"{API}/chats/7/whatsapp").json() == {"items": [], "presence": None, "typing": None, "delivered": None}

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
        evt = _wait(tap, "presence", lambda: whatsapp.sync_presence())
        assert evt == {"type": "presence", "items": {"1": {"online": False, "last_seen": 1796220000}}}
        wa_http.delivered["items"] = {PN: 1796220000}   # Bestätigung kam unter der Nummer
        evt = _wait(tap, "delivered", lambda: whatsapp.sync_presence())
        assert evt == {"type": "delivered", "items": {"1": {"at": 1796220000, "since": 1796200000}}}
        assert _list_item(client, "1")["wa"]["online"] is False

        wa_http.hold = 1.5
        if not RUST:
            asyncio.run(whatsapp.sync_typing())   # erster Abruf ohne Warten
        now = int(time.time())
        wa_http.typing, wa_http.typing_seq = {PN: {"state": "typing", "at": now}}, 1
        evt = _wait(tap, "typing", lambda: whatsapp.sync_typing())
        assert evt == {"type": "typing", "ttl": 25, "items": {"1": {"state": "typing", "at": now}}}
        assert client.get(f"{API}/chats/1/whatsapp").json()["typing"] == {"state": "typing", "at": now}
        wa_http.typing, wa_http.typing_seq = {}, 2   # aufgehört
        assert _wait(tap, "typing", lambda: whatsapp.sync_typing())["items"] == {"1": None}
        assert any(p.startswith("/typing?wait=") for p in wa_http.typing_paths)
    finally:
        tap.close()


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
    if not RUST:
        assert not whatsapp.get_settings().whatsapp_url
    assert client.get(f"{API}/whatsapp/status").json() == {"configured": False, "state": "aus"}
    assert client.get(f"{API}/chats/1/whatsapp").json() == {"items": [], "presence": None}
    assert client.get(f"{API}/whatsapp/chats").json() == {"items": []}
    assert client.post(f"{API}/whatsapp/login").status_code == 400
    assert client.get(f"{API}/whatsapp/qr.svg").status_code == 404
    assert "wa" not in _list_item(client, "1")
