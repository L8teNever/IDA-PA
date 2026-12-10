import datetime as dt



def k(name, tel=(), geb=None, tage=(), spitz=(), mails=()):
    return {"name": name, "telefonnummern": list(tel), "emails": list(mails), "spitznamen": list(spitz),
            **({"geburtstag": geb} if geb else {}), "besondere_tage": list(tage)}


def chat(cid, title, phone="", name="", email=""):
    return {"id": cid, "title": title, "people": [{"name": name or title, "phone": phone, "email": email}]}


T = dt.date(2026, 12, 5)


# ---------------- Über HTTP: gegen Python und Rust (CHATS_RS_BIN) ----------------
import json  # noqa: E402
import threading  # noqa: E402
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer  # noqa: E402

import pytest  # noqa: E402


class FakeGoogle:
    """Ersatz für den Dienst google: POST /api/v1/tools/google_kontakte_besondere_tage → {"ergebnis": [...]}."""

    def __init__(self, contacts):
        self.contacts, self.calls = contacts, []
        outer = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_POST(self):
                self.rfile.read(int(self.headers.get("content-length") or 0))
                outer.calls.append((self.path, self.headers.get("authorization")))
                out = json.dumps({"ergebnis": outer.contacts}).encode()
                self.send_response(200); self.send_header("content-type", "application/json"); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)

        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.srv.server_port}"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()


@pytest.fixture
def google(client, fake, monkeypatch):
    g = FakeGoogle([
        k("Oma", ["07361 55555"], {"tag": 5, "monat": 12, "jahr": 1950}),
        k("Lena Maier", geb={"tag": 1, "monat": 3}),
        k("Onkel Klaus", geb={"tag": 10, "monat": 12}),
    ])
    fake.chat_list = [
        {"id": "!a:beeper.local", "localChatID": "wa2", "type": "single", "title": "Oma Erna", "participants": {"items": [
            {"id": "@me:x", "isSelf": True, "phoneNumber": "+49736155555"}, {"id": "@oma:x", "fullName": "Erna", "phoneNumber": "+49 7361 55555"}]}},
        {"id": "ig1", "type": "single", "title": " lena maier ", "participants": {"items": [{"id": "@lena:x", "fullName": "Lena"}]}},
        {"id": "grp", "type": "group", "title": "Oma", "participants": {"items": []}},
    ]
    try:
        from tests.conftest import rust_with_env
        with rust_with_env(client, google_api_url=g.url, google_api_token="gt"):
            yield g
    finally:
        fake.chat_list = None


def test_http_birthdays(client, google):
    r = client.get("/api/v1/birthdays")
    assert r.status_code == 200, r.text
    d = r.json()
    assert d["on"] is True and len(d["today"]) == 10
    by = {x["name"]: x for x in d["items"]}
    assert set(by) == {"Oma", "Lena Maier"}
    assert by["Oma"]["chats"] == ["wa2"] and by["Oma"]["days"][0]["art"] == "Geburtstag" and by["Oma"]["days"][0]["year"] == 1950
    assert by["Lena Maier"]["chats"] == ["ig1"]
    assert [x["days"][0]["in_days"] for x in d["items"]] == sorted(x["days"][0]["in_days"] for x in d["items"])
    by_all = {x["name"]: x for x in d["all"]}
    assert set(by_all) == {"Oma", "Lena Maier", "Onkel Klaus"} and by_all["Onkel Klaus"]["chats"] == []
    assert google.calls[-1] == ("/api/v1/tools/google_kontakte_besondere_tage", "Bearer gt")
    n = len(google.calls)
    assert client.get("/api/v1/birthdays").json() == d and len(google.calls) == n   # Kontakte gemerkt


def test_http_birthdays_off(client, monkeypatch):
    from tests.conftest import rust_with_env
    with rust_with_env(client, google_api_url=""):
        d = client.get("/api/v1/birthdays").json()
    assert d["on"] is False and d["items"] == [] and d["all"] == [] and len(d["today"]) == 10
