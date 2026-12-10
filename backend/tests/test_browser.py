"""Browser der Agenten: Ablauf gegen eine Attrappe von Cloudflare (DevTools-Protokoll), Brücke zur Sandbox, Rechte."""
import asyncio
import base64
import json
import os
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest
import pytest_asyncio
import websockets

LOOK = {"url": "https://p5173.sandbox.test/", "titel": "App", "text": "Hallo", "text_gesamt": 5, "sichtbar": '[1] Knopf "Los"', "ausserhalb": "",
        "weitere": 0, "fenster": [1280, 800], "gescrollt": 0, "hoehe": 800, "videos": 0}


class Cloudflare:
    """Antwortet auf CDP-Befehle wie der Browser, merkt sich alles."""

    def __init__(self):
        self.calls, self.paths, self.auth = [], [], []
        self.reject = 0
        self.broken = False   # Kitesurf kommt mit der Seite nicht zurecht
        self.fulfilled = asyncio.Event()

    def names(self):
        return [m for m, _ in self.calls]

    def process(self, conn, request):
        self.paths.append(request.path)
        self.auth.append(request.headers.get("authorization"))
        return conn.respond(self.reject, "nein") if self.reject else None

    async def handle(self, ws):
        fast = "kitesurf" in ws.request.path
        async for raw in ws:
            m = json.loads(raw)
            name, p = m["method"], m["params"]
            self.calls.append((name, p))
            out = {}
            if name == "Target.setAutoAttach":
                await self.event(ws, "Target.attachedToTarget", {"sessionId": "S1", "targetInfo": {"targetId": "T1", "type": "page"}, "waitingForDebugger": False})
                await ws.send(json.dumps({"method": "Ohne.params"}))
            elif name == "Page.navigate" and "sandbox.test" in p["url"]:
                await self.event(ws, "Fetch.requestPaused", {"requestId": "R1", "request": {"url": p["url"] + "?a=1", "method": "POST", "postData": "x", "headers": {
                    "Origin": "https://p5173.sandbox.test", "signature": "geheim"}}}, "S1")
            elif name == "Fetch.fulfillRequest":
                self.fulfilled.set()
            elif name == "Page.captureScreenshot":
                out = {"data": base64.b64encode(b"bild").decode()}
            elif name == "Runtime.evaluate":
                out = {"result": {"type": "object", "value": self.evaluate(p["expression"])}}
                if self.broken and fast and "__ida.look" in p["expression"]:
                    out = {"exceptionDetails": {"text": "kaputt"}}
            await ws.send(json.dumps({"id": m["id"], "result": out}))

    def evaluate(self, code):
        if code == "document.readyState":
            return "complete"
        if "__ida.look(" in code:
            return LOOK
        if "__ida.point(" in code:
            return {"x": 50, "y": 60, "gesperrt": code.endswith("(9)"), "verdeckt": ""}
        return "markiert" if "__ida.field(" in code else None

    @staticmethod
    async def event(ws, method, params, session=None):
        await ws.send(json.dumps({"method": method, "params": params, **({"sessionId": session} if session else {})}))


@pytest_asyncio.fixture
async def cf(server, monkeypatch):
    from app.config import get_settings
    from app.services.browser import session
    fake, s = Cloudflare(), get_settings()
    async with websockets.serve(fake.handle, "127.0.0.1", 0, process_request=fake.process) as srv:
        port = srv.sockets[0].getsockname()[1]
        for k, v in {"browser_run_url": f"ws://127.0.0.1:{port}/{{account}}", "cloudflare_api_token": "cf-token", "cloudflare_browser_token": "",
                     "cloudflare_ai_token": "falsch", "cloudflare_account_id": "konto", "sandbox_url": "http://sandbox", "sandbox_secret": "s"}.items():
            monkeypatch.setattr(s, k, v)
        yield fake
        await session.stop()


def me(**kw):
    from app.services.mcp.identity import Identity
    return Identity(**{"agent_id": "ida", "is_main": True, "chat_id": "c1", "interactive": True, **kw})


async def rpc(who, name, **args):
    from app.services.mcp import hub, identity
    token = identity.issue(who)
    r = (await hub.handle(token, {"id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}))["result"]
    return r["isError"], json.loads(r["content"][0]["text"]), r["content"][1:]


@pytest.mark.asyncio
async def test_open_look_and_act(cf):
    err, out, images = await rpc(me(), "browser_oeffnen", url="example.com")
    assert not err and out["text"] == "Hallo" and out["modus"] == "schnell"
    assert images == [{"type": "image", "data": base64.b64encode(b"bild").decode(), "mimeType": "image/jpeg"}]
    assert cf.paths == ["/konto?browser=kitesurf"] and cf.auth == ["Bearer cf-token"]  # nicht der Workers-AI-Token
    assert ("Page.navigate", {"url": "https://example.com"}) in cf.calls

    err, out, images = await rpc(me(), "browser_aktion", aktionen=[
        {"art": "klick", "element": 1}, {"art": "tippen", "element": 2, "text": "Grüße", "enter": True}, {"art": "klick", "element": 9}, {"art": "taste", "taste": "a"}])
    assert not err and not images and out["erledigt"] == ["1. klick", "2. tippen"] and "gesperrt" in out["angehalten"]
    pressed = [p for m, p in cf.calls if m == "Input.dispatchMouseEvent" and p["type"] == "mousePressed"]
    assert [(p["x"], p["y"]) for p in pressed] == [(50, 60)]
    assert ("Input.insertText", {"text": "Grüße"}) in cf.calls
    assert [p["key"] for m, p in cf.calls if m == "Input.dispatchKeyEvent"] == ["Enter", "Enter"]

    err, out, _ = await rpc(me(), "browser_ansehen", abstand_s="bald")
    assert err and "Ungültige Angabe" in out["error"]

    # ein anderer Chat hat seinen eigenen Browser, also hier keinen
    err, out, _ = await rpc(me(chat_id="c2"), "browser_ansehen")
    assert err and "browser_oeffnen" in out["error"]
    assert (await rpc(me(), "browser_schliessen"))[1]["war_offen"] and "Browser.close" in cf.names()
    assert (await rpc(me(), "browser_ansehen"))[0]


@pytest.mark.asyncio
async def test_falls_back_to_chromium(cf):
    cf.broken = True
    err, out, _ = await rpc(me(), "browser_oeffnen", url="https://example.com")
    assert not err and out["modus"] == "voll" and "wechsel" in out
    assert cf.paths[0].endswith("browser=kitesurf") and "keep_alive" in cf.paths[1]


@pytest.mark.asyncio
async def test_localhost_is_the_sandbox_of_the_thread(cf, monkeypatch):
    from app.services.code import sandbox
    seen = []

    async def http(*a):
        seen.append(a)
        return {"status": 200, "headers": [["Content-Type", "text/html"], ["Set-Cookie", "a=1; Domain=localhost"]],
                "body": base64.b64encode(b"fetch('http://localhost:8000/api')").decode()}
    monkeypatch.setattr(sandbox, "http", http)
    err, out, _ = await rpc(me(code=True), "browser_oeffnen", url="http://localhost:5173/")
    assert not err and out["url"] == "http://localhost:5173/"
    await asyncio.wait_for(cf.fulfilled.wait(), 5)
    assert seen == [("c1", 5173, "POST", "/?a=1", {"Origin": "http://localhost:5173"}, b"x")]
    done = next(p for m, p in cf.calls if m == "Fetch.fulfillRequest")
    assert base64.b64decode(done["body"]) == b"fetch('https://p8000.sandbox.test/api')"
    assert {"name": "Set-Cookie", "value": "a=1; Domain=sandbox.test"} in done["responseHeaders"]

    err, out, _ = await rpc(me(chat_id="c3"), "browser_oeffnen", url="http://localhost:5173/")  # normaler Chat: keine Sandbox
    assert err and "Code-Threads" in out["error"]


@pytest.mark.asyncio
@pytest.mark.parametrize("url", ["file:///etc/passwd", "javascript:alert(1)", "https://a:b@example.com", "", "http://[kaputt"])
async def test_bad_addresses(cf, url):
    assert (await rpc(me(), "browser_oeffnen", url=url))[0] and not cf.paths


@pytest.mark.asyncio
@pytest.mark.parametrize("code,text", [(401, "Browser Rendering"), (429, "Kontingent")])
async def test_cloudflare_refuses(cf, code, text):
    cf.reject = code
    err, out, _ = await rpc(me(), "browser_oeffnen", url="https://example.com")
    assert err and text in out["error"]


@pytest.mark.asyncio
async def test_who_gets_the_tools(cf, monkeypatch):
    from fnmatch import fnmatch

    from app.config import Settings, get_settings
    from app.services.mcp import hub
    assert any(n == "browser_aktion" for _, n, _, _ in hub._spec(["ida"]))
    assert any(fnmatch("browser_aktion", p) for p in Settings.model_fields["voice_deny_tools"].default.split(","))
    monkeypatch.setattr(get_settings(), "cloudflare_api_token", "")
    assert not any(n.startswith("browser_") for _, n, _, _ in hub._spec(["ida"]))
    assert (await rpc(me(), "browser_oeffnen", url="https://example.com"))[0]


def test_bridge_script_keeps_bytes():
    """Das Skript, das in der Sandbox läuft: Binärdaten, Kopfzeilen und ein großer Inhalt in mehreren Argumenten."""
    import subprocess

    from app.sandbox.main import HTTP
    got = {}

    class H(BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_POST(self):
            got.update(host=self.headers["host"], body=self.rfile.read(int(self.headers["content-length"])))
            self.send_response(201)
            self.send_header("x-test", "ja")
            self.end_headers()
            self.wfile.write(bytes(range(256)))

    srv = HTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    port, data = srv.server_address[1], base64.b64encode(os.urandom(150_000)).decode()

    def run(p):
        req = json.dumps({"port": p, "method": "POST", "path": "/", "headers": {}})
        return json.loads(subprocess.run([sys.executable, "-I", "-c", HTTP, req, data[:100_000], data[100_000:]], capture_output=True, check=True).stdout)
    out = run(port)
    srv.shutdown()
    srv.server_close()
    assert out["status"] == 201 and ["x-test", "ja"] in out["headers"] and base64.b64decode(out["body"]) == bytes(range(256))
    assert got == {"host": f"localhost:{port}", "body": base64.b64decode(data)}
    assert "läuft in der Sandbox nichts" in run(port)["fehler"]


@pytest.mark.parametrize("headers,kind,method,expected", [
    ({"Origin": "https://evil.example"}, "Fetch", "GET", True), ({"origin": "null"}, "XHR", "GET", True),
    ({"Referer": "https://evil.example/"}, "Script", "GET", True), ({"Origin": "https://p1.sandbox.test.evil.example"}, "Fetch", "GET", True),
    ({"Origin": "https://evil.example"}, "Document", "POST", True), ({"Referer": "https://login.example/"}, "Document", "GET", False),
    ({"Origin": "https://p5173.sandbox.test", "Referer": "https://p5173.sandbox.test/x"}, "Fetch", "POST", False), ({}, "Document", "GET", False)])
def test_foreign_pages(server, headers, kind, method, expected):
    from app.services.browser.session import foreign
    assert foreign({"headers": headers, "method": method}, kind) is expected


@pytest.mark.asyncio
async def test_foreign_request_never_gets_to_the_sandbox(cf, monkeypatch):
    from app.services.browser.session import Browser
    from app.services.code import sandbox
    sent, hits = [], []

    async def http(*a):
        hits.append(a)
    monkeypatch.setattr(sandbox, "http", http)

    class Cdp:
        async def call(self, method, params, session):
            sent.append((method, params["responseCode"]))
    b = Browser("voll", "desktop", "c1")
    b.cdp = Cdp()
    await b._from_sandbox({"requestId": "R", "resourceType": "Fetch", "request": {"url": "https://p5173.sandbox.test/src", "headers": {"Origin": "https://evil.example"}}}, "S")
    assert sent == [("Fetch.fulfillRequest", 502)] and not hits


@pytest.fixture
def zero_trust(monkeypatch, cf, tmp_path):
    """Attrappe von Cloudflare Access: zwei Apps, eine davon wird für IDA freigegeben."""
    import httpx

    from app.config import get_settings
    from app.services.browser import access
    apps = [{"id": "a1", "type": "self_hosted", "domain": "docs.example", "self_hosted_domains": ["docs.example", "x.example/pfad"], "policies": [{"precedence": 1, "decision": "allow", "include": []}]},
            {"id": "a2", "type": "self_hosted", "domain": "geheim.example", "policies": []}]
    posts = []

    def handler(r):
        if r.url.host.endswith(".example"):
            ok = r.headers["cf-access-client-secret"] == "secret" and r.url.host == "docs.example"
            return httpx.Response(200, headers={"set-cookie": "CF_Authorization=jwt; Path=/"} if ok else {})
        if r.method == "POST":
            body = json.loads(r.content)
            posts.append((r.url.path.split("/access")[1], body))
            if r.url.path.endswith("/policies"):
                apps[0]["policies"].append(body)
            return httpx.Response(200, json={"success": True, "result": {"id": "t1", "client_id": "cid", "client_secret": "secret"}})
        return httpx.Response(200, json={"success": True, "result": apps if r.url.path.endswith("/apps") else [{"id": "t1"}]})
    monkeypatch.setattr(get_settings(), "data_dir", tmp_path)
    monkeypatch.setattr(access, "_transport", httpx.MockTransport(handler))
    monkeypatch.setattr(access, "_hosts", (0.0, frozenset()))
    access.posts = posts
    return access


@pytest.mark.asyncio
async def test_signs_in_to_own_pages(cf, zero_trust):
    assert await zero_trust.hosts() == frozenset()
    await zero_trust.setup(["docs.example", "gibtsnicht.example"])
    await zero_trust.setup(["docs.example"])  # nochmal: nichts doppelt
    assert [p for p, _ in zero_trust.posts] == ["/service_tokens", "/apps/a1/policies"] and zero_trust.posts[1][1]["precedence"] == 2
    assert zero_trust._file().stat().st_mode & 0o777 == 0o600
    assert await zero_trust.hosts() == {"docs.example"}

    assert not (await rpc(me(), "browser_oeffnen", url="https://docs.example/a"))[0]
    cookie = next(p for m, p in cf.calls if m == "Network.setCookie")
    assert cookie["value"] == "jwt" and cookie["url"] == "https://docs.example/" and cookie["sameSite"] == "Strict"
    assert "secret" not in json.dumps(cf.calls)  # das Token kommt nie in den Browser
    cf.calls.clear()
    await rpc(me(chat_id="c8"), "browser_oeffnen", url="https://geheim.example")
    await rpc(me(chat_id="c9", agent_id="lea", is_main=False), "browser_oeffnen", url="https://docs.example")
    assert "Network.setCookie" not in cf.names()
    err, out, _ = await rpc(me(chat_id=None, interactive=False), "browser_oeffnen", url="https://docs.example", aendern=True)
    assert err and "dabei" in out["error"]


@pytest.mark.asyncio
@pytest.mark.parametrize("method,origin,write,expected", [
    ("GET", "https://docs.example", False, "Fetch.continueRequest"), ("POST", "https://docs.example", False, "Fetch.fulfillRequest"),
    ("POST", "https://docs.example", True, "Fetch.continueRequest"), ("POST", "https://evil.example", True, "Fetch.fulfillRequest"),
    ("GET", "https://evil.example", False, "Fetch.fulfillRequest")])
async def test_own_pages_are_read_only(server, method, origin, write, expected):
    from app.services.browser.session import Browser
    sent = []

    class Cdp:
        async def call(self, name, params, session):
            sent.append(name)
    b = Browser("voll", "desktop", None, frozenset({"docs.example"}))
    b.cdp, b.write = Cdp(), write
    await b._to_own({"requestId": "R", "resourceType": "Fetch", "request": {"url": "https://docs.example/api", "method": method, "headers": {"Origin": origin}}}, "S")
    assert sent == [expected]
