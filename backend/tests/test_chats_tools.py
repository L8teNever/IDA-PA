"""chats_*-Tools: Ida liest und schreibt über IDA Chats – gegen einen kleinen Ersatz-Dienst (zusammengeführter Chat WhatsApp + Snapchat)."""
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

import pytest

from .conftest import chat

MERGES = {"items": [{"id": "w1", "name": "", "avatar": "", "send": "",
                     "chats": [{"id": "w1", "title": "| Luka", "network": "whatsapp.4917"}, {"id": "s1", "title": "Luka", "network": "snapchat.l8tenever"}]}]}
VOICE_SRC = "file:///C:/Users/Docker/AppData/Roaming/BeeperTexts/media/x/voice1"


def said(ev: list[dict]) -> str:
    return "".join(e.get("text", "") for e in ev)


def result(ev: list[dict]) -> dict:
    """Die JSON-Antwort des Tools aus der Ausgabe des Test-Modells."""
    out = said(ev)
    return json.loads(out[out.index("{"):out.rindex("}") + 1])


class FakeChats:
    def __init__(self):
        self.requests: list[dict] = []
        self.pending = 1   # so oft antwortet /transcript erst mit pending
        outer = self

        class H(BaseHTTPRequestHandler):
            def _json(self, obj, code=200):
                raw = json.dumps(obj).encode()
                self.send_response(code)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def _handle(self):
                n = int(self.headers.get("content-length", 0) or 0)
                body = json.loads(self.rfile.read(n)) if n else None
                u = urlparse(self.path)
                q = {k: v[0] for k, v in parse_qs(u.query).items()}
                outer.requests.append({"method": self.command, "path": u.path, "query": q, "body": body})
                p = u.path.removeprefix("/api/v1")
                if p == "/merges":
                    return self._json(MERGES)
                if p == "/names":
                    return self._json({"names": {"w1": "Luka Meier"}})
                if p == "/chats":
                    return self._json({"items": [
                        {"id": "s1", "title": "Luka", "network": "snapchat.l8tenever", "type": "single", "at": "2026-11-29T21:00:00.000Z", "unread": 2,
                         "last": {"text": "Bin da", "mine": False}},
                        {"id": "w1", "title": "| Luka", "network": "whatsapp.4917", "type": "single", "at": "2026-11-29T20:00:00.000Z", "unread": 0},
                        {"id": "57", "title": "Jasmin", "network": "whatsapp.4917", "type": "single", "at": "2026-11-29T19:00:00.000Z", "unread": 0,
                         "last": {"text": "Morgen?", "mine": True}}]})
                if p == "/chats/w1/messages":   # Zusammenführung: Teil-Chats gemischt, nicht nach Zeit sortiert
                    return self._json({"more": True, "oldest": "CUR", "items": [
                        {"id": "s1~9", "chat": "s1", "mid": "9", "at": "2026-11-29T21:00:00.000Z", "mine": False, "sender": "@snapchat_123abc:beeper.local", "text": "Bin da", "files": []},
                        {"id": "w1~5", "chat": "w1", "mid": "5", "at": "2026-11-29T20:00:00.000Z", "mine": True, "sender": "l8tenever", "text": "Kommst du?",
                         "files": [], "reactions": [{"key": "👍", "n": 1}]},
                        {"id": "s1~8", "chat": "s1", "mid": "8", "at": "2026-11-29T20:30:00.000Z", "mine": False, "sender": "Luka", "type": "VOICE", "text": "",
                         "files": [{"kind": "audio", "src": VOICE_SRC, "mime": "audio/ogg", "duration": 12}]}]})
                if p == "/chats/57/messages":
                    return self._json({"more": False, "items": [{"id": "1", "at": "2026-11-29T19:00:00.000Z", "mine": True, "sender": "l8tenever", "text": "Morgen?"}]})
                if p == "/chats/57/about":
                    return self._json({"chats": [{"id": "57", "network": "WhatsApp", "title": "Jasmin", "type": "single"}]})
                if p == "/chats/g9/about":
                    return self._json({"chats": [{"id": "g9", "network": "WhatsApp", "title": "Klasse 2T", "type": "group"}]})
                if p == "/chats/g9/messages":
                    return self._json({"more": False, "items": [{"id": "1", "at": "2026-11-29T19:00:00.000Z", "mine": False, "sender": "@whatsapp_4917612345678:beeper.local", "text": "Hi"},
                                                                {"id": "2", "at": "2026-11-29T19:01:00.000Z", "mine": False, "sender": "Mia", "text": "Jo"}]})
                if p == "/chats/w1/search":
                    return self._json({"items": [{"id": "5", "chat": "w1", "at": "2026-11-29T20:00:00.000Z", "mine": True, "text": "Kommst du?"}]})
                if p == "/transcript":
                    if outer.pending > 0:
                        outer.pending -= 1
                        return self._json({"text": "", "pending": True})
                    return self._json({"text": "Ich bin in zehn Minuten da", "words": [[0, 0.3, "Ich"]]})
                if p.endswith("/send") and self.command == "POST":
                    return self._json({"ok": True, "id": "77"})
                if p.startswith("/bookmarks/") and self.command in ("PUT", "DELETE"):
                    return self._json({"ok": True})
                return self._json({"detail": "Chat nicht gefunden"}, 404)

            do_GET = do_POST = do_PUT = do_DELETE = _handle

            def log_message(self, *a):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


@pytest.fixture
def chats(client, monkeypatch):
    from app.config import get_settings
    from app.services.mcp import chats_tools
    fake = FakeChats()
    monkeypatch.setattr(get_settings(), "chats_url", fake.url)
    chats_tools._ctx["at"] = 0.0
    chats_tools._nets.clear()
    chats_tools._voice.clear()
    yield fake
    fake.server.shutdown()


def test_liste_fasst_zusammengefuehrte_chats_zusammen(client, chats):
    r = result(chat(client, text='TOOL chats_liste {"suche": "luka"}'))
    assert r["anzahl"] == 2
    luka, jasmin = r["chats"]
    assert luka["chat"] == "w1" and luka["name"] == "Luka Meier" and luka["ungelesen"] == 2   # eigener Name, Snapchat-Zeile gehört zur Gruppe
    assert [x["app"] for x in luka["zusammengefuehrt"]] == ["WhatsApp", "Snapchat"] and "app" not in luka
    assert luka["letzte"] == {"von": "Luka Meier", "text": "Bin da"} and luka["zuletzt"] == "2026-11-29 22:00"   # Berliner Zeit
    assert jasmin["app"] == "WhatsApp" and jasmin["letzte"]["von"] == "Simon"
    assert next(x for x in chats.requests if x["path"] == "/api/v1/chats")["query"]["q"] == "luka"


def test_lesen_zeigt_app_je_nachricht_sortiert_und_ohne_gelesen(client, chats):
    r = result(chat(client, text='TOOL chats_lesen {"chat": "w1"}'))
    rows = r["nachrichten"]
    assert [m["id"] for m in rows] == ["w1~5", "s1~8", "s1~9"]   # nach Zeit
    assert [m["app"] for m in rows] == ["WhatsApp", "Snapchat", "Snapchat"]
    assert rows[0]["von"] == "Simon" and rows[0]["reaktionen"] == ["👍"] and rows[0]["zeit"] == "2026-11-29 21:00"
    assert rows[2]["von"] == "Luka Meier"   # rohe Beeper-ID im Einzelchat → Name der Person
    assert rows[1]["anhaenge"] == [{"art": "Sprachnachricht/Audio", "dauer_s": 12, "ohne_text": True}]
    assert "file:///" not in json.dumps(r)   # Ida bekommt keine Pfade
    assert r["weiter"] == "CUR" and len(r["zusammengefuehrt"]) == 2
    assert not any(x["path"].endswith("/read") for x in chats.requests)   # Lesen schickt keine Lesebestätigung
    nur = result(chat(client, text='TOOL chats_lesen {"chat": "w1", "app": "whatsapp"}'))
    assert [m["id"] for m in nur["nachrichten"]] == ["w1~5"]
    einzeln = result(chat(client, text='TOOL chats_lesen {"chat": "57"}'))
    assert einzeln["app"] == "WhatsApp" and "app" not in einzeln["nachrichten"][0] and einzeln["name"] == "Jasmin"
    gruppe = result(chat(client, text='TOOL chats_lesen {"chat": "g9"}'))
    assert gruppe["name"] == "Klasse 2T" and [m["von"] for m in gruppe["nachrichten"]] == ["+4917612345678", "Mia"]   # in Gruppen nicht der Gruppenname


def test_name_ohne_sortierzeichen(client, chats):
    from app.services.mcp import chats_tools
    import asyncio
    import time
    assert chats_tools._clean("| Luka") == "Luka" and chats_tools._clean("! Luca") == "Luca"
    chats_tools._ctx.update(at=time.monotonic(), names={})   # ohne eigenen Namen: der sauberste Name der Teil-Chats
    assert asyncio.run(chats_tools._title("w1", {"chats": [{"title": "| Luka"}, {"title": "zero_lugge"}]})) == "Luka"


def test_sprachnachricht_ueber_ida_chats_umwandeln(client, chats):
    chat(client, text='TOOL chats_lesen {"chat": "w1"}')
    r = result(chat(client, text='TOOL chats_sprachnachricht {"chat": "w1", "nachricht": "s1~8"}'))
    assert r == {"nachricht": "s1~8", "fertig": True, "text": "Ich bin in zehn Minuten da"}
    asks = [x for x in chats.requests if x["path"] == "/api/v1/transcript"]
    assert len(asks) == 2   # erst pending, dann noch einmal gefragt
    assert asks[0]["query"] == {"src": VOICE_SRC, "mime": "audio/ogg", "chat": "s1"}   # Teil-Chat: dort wird der Text gesichert und gemeldet
    out = said(chat(client, text='TOOL chats_sprachnachricht {"chat": "w1", "nachricht": "w1~404"}'))
    assert "Keine Sprachnachricht" in out


def test_senden_nur_mit_bestaetigung_und_ueber_die_richtige_app(client, chats):
    r = result(chat(client, text='TOOL chats_senden {"chat": "w1", "text": "Bin gleich da"}'))
    assert r["BESTAETIGUNG_NOETIG"] is True
    assert r["wuerde_senden"]["app"] == "Snapchat" and r["wuerde_senden"]["chat"] == "s1"   # Luka schrieb zuletzt über Snapchat
    assert not any(x["path"].endswith("/send") for x in chats.requests)
    r = result(chat(client, text='TOOL chats_senden {"chat": "w1", "text": "Bin gleich da", "app": "whatsapp", "bestaetigt": true}'))
    assert r["ok"] is True and r["gesendet"]["app"] == "WhatsApp"
    sent = [x for x in chats.requests if x["path"].endswith("/send")]
    assert sent[-1]["path"] == "/api/v1/chats/w1/send" and {k: v for k, v in sent[-1]["body"].items() if k != "src"} == {"text": "Bin gleich da", "want_id": True, "by": "Ida"}   # in IDA Chats „Gesendet von Ida“
    assert sent[-1]["body"]["src"].startswith("chat:")   # Herkunft: IDA Chats bietet „Zum Chat mit Ida“ an
    assert "Gesendet von Ida" in r["markiert"]
    assert r["nachricht"] == "w1~77" and "send_id" not in r   # echte ID wie bei chats_lesen, kein eigener Link je Sendung
    r = result(chat(client, text='TOOL chats_senden {"chat": "w1", "text": "Jo", "antwort_auf": "s1~9", "bestaetigt": true, "als_agent": false}'))
    sent = [x for x in chats.requests if x["path"].endswith("/send")]
    assert sent[-1]["path"] == "/api/v1/chats/s1/send" and sent[-1]["body"] == {"text": "Jo", "want_id": True, "reply_to": "9"}   # wie Simons eigene
    out = said(chat(client, text='TOOL chats_senden {"chat": "w1", "text": "x", "app": "signal", "bestaetigt": true}'))
    assert "kein signal" in out.lower()


def test_nur_mitlesen_wird_nie_zum_antworten_gewaehlt(client, chats, monkeypatch):
    g = {**MERGES["items"][0], "noreply": ["s1"]}   # Snapchat nur mitlesen
    monkeypatch.setitem(MERGES, "items", [g])
    r = result(chat(client, text='TOOL chats_senden {"chat": "w1", "text": "Bin gleich da"}'))
    assert r["wuerde_senden"]["app"] == "WhatsApp" and r["wuerde_senden"]["chat"] == "w1"   # obwohl Luka zuletzt über Snapchat schrieb
    out = said(chat(client, text='TOOL chats_senden {"chat": "w1", "text": "x", "app": "snapchat", "bestaetigt": true}'))
    assert "nur mitgelesen" in out
    out = said(chat(client, text='TOOL chats_senden {"chat": "w1", "text": "x", "antwort_auf": "s1~9", "bestaetigt": true}'))
    assert "nur mitgelesen" in out
    assert not any(x["path"].endswith("/send") for x in chats.requests)


def test_ohne_chats_dienst_keine_tools_und_senden_nur_im_gespraech_oder_in_routinen(client, chats):
    from app.config import get_settings
    from app.services.mcp import chats_tools, hub
    from app.services.mcp.identity import Identity
    spec = {n: who for who, n, _, _ in hub._spec(["ida"])}
    assert spec["chats_lesen"] == hub.MAIN and spec["chats_senden"] == chats_tools.SEND
    ok = lambda **kw: hub._allowed(chats_tools.SEND, "chats_senden", Identity(**kw))  # noqa: E731
    assert ok(agent_id="ida", is_main=True, interactive=True)        # Ida im Gespräch mit Simon
    assert ok(agent_id="lena", is_main=False)                         # Routine/geplante Aufgabe eines Agenten
    me = Identity(agent_id="lena", is_main=False, source="routine:r1", chat_id="c1")
    assert chats_tools._source(me) == "routine:r1" and chats_tools._source(Identity(agent_id="ida", is_main=True, chat_id="c1")) == "chat:c1"
    assert chats_tools._source(Identity(agent_id="ida", is_main=True, chat_id="c1", code=True)) == ""
    assert not ok(agent_id="lena", is_main=False, interactive=True)   # Sub-Agent im Chat: nein
    assert not ok(agent_id="ida", is_main=True, interactive=True, code=True, chat_id="c")   # Code-Thread: nein
    get_settings().chats_url = ""
    assert not any(n.startswith("chats_") for _, n, _, _ in hub._spec(["ida"]))


def test_zeigen_und_merken(client, chats, monkeypatch):
    from app.config import get_settings
    monkeypatch.setattr(get_settings(), "chats_public_url", "https://chats.example.com")
    chat(client, text='TOOL chats_lesen {"chat": "w1"}')
    r = result(chat(client, text='TOOL chats_zeigen {"chat": "w1", "nachricht": "s1~8", "titel": "Wann er kommt"}'))
    v = r["verweis"]
    assert v["chat"] == "s1" and v["ansicht"] == "w1" and v["nachricht"] == "8" and v["app"] == "Snapchat" and v["von"] == "Luka"
    assert v["anhang"] == "Sprachnachricht/Audio" and v["titel"] == "Wann er kommt" and v["link"] == "https://chats.example.com/chat/s1?m=8"
    r = result(chat(client, text='TOOL chats_zeigen {"chat": "w1", "nachricht": "w1~5"}'))
    assert r["verweis"]["von"] == "Simon" and r["verweis"]["text"] == "Kommst du?" and r["verweis"]["app"] == "WhatsApp"
    r = result(chat(client, text='TOOL chats_merken {"chat": "w1", "nachricht": "w1~5", "notiz": "Treffen"}'))
    assert r["ok"] is True and r["gemerkt"]["notiz"] == "Treffen"
    put = next(x for x in chats.requests if x["method"] == "PUT")
    assert put["path"] == "/api/v1/bookmarks/w1/5" and put["body"]["note"] == "Treffen"
    assert put["body"]["msg"]["id"] == "5" and put["body"]["msg"]["text"] == "Kommst du?" and "chat" not in put["body"]["msg"]   # Kopie wie im Einzelchat
    chat(client, text='TOOL chats_merken {"chat": "w1", "nachricht": "w1~5", "entfernen": true}')
    assert any(x["method"] == "DELETE" and x["path"] == "/api/v1/bookmarks/w1/5" for x in chats.requests)
    assert "kenne ich nicht" in said(chat(client, text='TOOL chats_zeigen {"chat": "w1", "nachricht": "w1~999"}'))
