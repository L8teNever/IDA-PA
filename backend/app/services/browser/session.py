"""Ein Browser je Chat oder Code-Thread. Er läuft bei Cloudflare (Browser Run), nicht auf dem Server – interne Adressen erreicht er also nicht.

schnell = Kitesurf: für KI gebaut, kostenlos (Beta), ohne Video und WebGL.
voll    = Chromium: kann alles, zählt aber auf die Browserzeit des Cloudflare-Kontos (Workers Free: 10 Minuten am Tag). Schließt deshalb früher.

localhost im Code-Thread meint die Sandbox des Threads. Der Browser ruft dafür https://p<Port>.sandbox.test auf (den Namen gibt es nicht
im Internet), IDA fängt diese Anfragen ab und holt die Antwort in der Sandbox. So wird nichts öffentlich. WebSockets gehen darüber nicht.

Simons Seiten hinter Cloudflare Access (access.py): Der Browser ist dort angemeldet, darf aber nur lesen, bis write gesetzt ist. Auch diese
Anfragen gehen durch IDA: Änderungen und Aufrufe von fremden Webseiten werden abgewiesen.
"""
import asyncio
import base64
import json
import logging
import re
import time
from collections import deque
from contextlib import suppress
from pathlib import Path
from urllib.parse import urlsplit

from ...config import get_settings
from ..code import sandbox
from ..errors import Invalid
from . import access
from .cdp import Cdp, CdpError, Gone, Slow

log = logging.getLogger("ida.browser")
API = "wss://api.cloudflare.com/client/v4/accounts/{account}/browser-run/devtools/browser"
FAST, FULL = "schnell", "voll"
IDLE_S = {FAST: 600, FULL: 120}
DEVICES = {"desktop": (1280, 800, False), "handy": (412, 915, True)}
PAGE_JS = (Path(__file__).parent / "page.js").read_text(encoding="utf8")
MAX_SHOT_HEIGHT = 6000

LOCAL = re.compile(r"https?://(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(?::(\d{1,5}))?(?![\w.:-])", re.I)
BOX = re.compile(r"https?://p(\d{1,5})\.sandbox\.test(?::\d+)?(?![\w.-])", re.I)
BOX_PATTERN = "https://*.sandbox.test/*"
_TEXTUAL = re.compile(r"text/|javascript|json|xml", re.I)
_DROP = ("host", "connection", "content-length", "accept-encoding", "upgrade-insecure-requests", "signature", "signature-agent", "signature-input")


def to_box(text: str) -> str:
    return LOCAL.sub(lambda m: f"https://p{m[1] or 80}.sandbox.test", text)


def shared_cookie(value: str) -> str:
    """Cookies auf localhost gelten für alle Ports, im Browser sind das hier aber verschiedene Namen (p5173, p8000)."""
    value = re.sub(r";\s*domain=[^;]*", "", value, flags=re.I)
    return value if value.startswith("__Host-") else value + "; Domain=sandbox.test"


def foreign(req: dict, kind: str, own: frozenset[str] = frozenset()) -> bool:
    """Kommt die Anfrage an die Sandbox (oder an Simons Seiten: own) von einer fremden Webseite? Dann könnte die sonst Daten lesen oder etwas auslösen.
    Ein Link oder eine Weiterleitung dorthin (Document, GET) ist in Ordnung, das Ergebnis sieht die fremde Seite nicht."""
    if kind == "Document" and req.get("method", "GET") == "GET":
        return False
    h = {k.lower(): str(v) for k, v in (req.get("headers") or {}).items()}
    return any(h.get(k) and not (host_of(h[k]) in own if own else BOX.match(h[k])) for k in ("origin", "referer"))


def host_of(url: str) -> str:
    try:
        return (urlsplit(url).hostname or "").lower()
    except ValueError:
        return ""


def from_box(text: str) -> str:
    return BOX.sub(lambda m: f"http://localhost:{m[1]}", text)


class Browser:
    def __init__(self, mode: str, device: str, thread: str | None, own: frozenset[str] = frozenset()):
        self.own, self.write = own, False  # Simons Seiten, an denen sich der Browser anmeldet; write: dort auch ändern
        self.signed: set[str] = set()
        self.blocked: set[str] = set()  # von IDA gesperrte Anfragen, deren 403 kein Fehler der Seite ist
        self.mode, self.device, self.thread = mode, device, thread  # thread: Code-Thread, dessen Sandbox localhost ist
        self.cdp: Cdp | None = None
        self.lock = asyncio.Lock()
        self.used = time.monotonic()
        self.tabs: dict[str, str] = {}  # targetId -> sessionId, in der Reihenfolge des Öffnens
        self.tab = ""
        self.console: deque[dict] = deque(maxlen=200)
        self.errors: list[str] = []     # seit der letzten Antwort neu
        self.dialogs: list[str] = []
        self.accept, self.answer = False, ""  # wie confirm/prompt beantwortet werden
        self.status: dict[str, int] = {}      # sessionId -> HTTP-Status der Seite
        self.inflight: dict[str, set] = {}
        self.requests: dict[str, str] = {}
        self._tasks: set[asyncio.Task] = set()
        self._setups: set[asyncio.Task] = set()  # Tabs, die gerade eingerichtet werden
        self._ready = asyncio.Event()
        self._fetches = asyncio.Semaphore(8)

    # ---------------- Verbindung ----------------
    async def start(self) -> None:
        s = get_settings()
        url = (s.browser_run_url or API).format(account=s.cloudflare_account_id.strip() or s.cf_ai_account)
        url += "?browser=kitesurf" if self.mode == FAST else f"?keep_alive={(IDLE_S[FULL] + 60) * 1000}"
        self.cdp = await Cdp.connect(url, s.browser_token, self._event)
        try:
            # neue Tabs hält Chromium an, bis sie eingerichtet sind: sonst ginge ihre erste Anfrage an der Sandbox vorbei
            await self.cdp.call("Target.setAutoAttach", {"autoAttach": True, "waitForDebuggerOnStart": self.mode == FULL, "flatten": True})
            try:
                await asyncio.wait_for(self._ready.wait(), 3)
            except TimeoutError:
                await self.cdp.call("Target.createTarget", {"url": "about:blank"})
                await asyncio.wait_for(self._ready.wait(), 10)
        except TimeoutError as e:
            await self.close()
            raise Slow("Der Browser ist nicht rechtzeitig gestartet.") from e
        except BaseException:
            await self.close()
            raise

    async def close(self) -> None:
        for t in list(self._tasks):
            t.cancel()
        if self.cdp:
            await self.cdp.close()

    @property
    def alive(self) -> bool:
        return bool(self.cdp and not self.cdp.closed)

    @property
    def session(self) -> str:
        if self.tab not in self.tabs:
            raise Gone("Es ist kein Tab mehr offen.")
        return self.tabs[self.tab]

    def _spawn(self, coro) -> asyncio.Task:
        async def run():
            with suppress(Invalid):  # Tab oder Browser ist inzwischen zu
                await coro
        t = asyncio.create_task(run())
        self._tasks.add(t)
        t.add_done_callback(self._tasks.discard)
        return t

    async def cmd(self, method: str, params: dict | None = None, timeout: float = 20) -> dict:
        return await self.cdp.call(method, params, self.session, timeout)

    # ---------------- Ereignisse ----------------
    def _event(self, method: str, p: dict, session: str | None) -> None:
        if method == "Target.attachedToTarget":
            info = p["targetInfo"]
            if info.get("type") == "page" and info["targetId"] not in self.tabs:
                self.tabs[info["targetId"]] = p["sessionId"]
                t = self._spawn(self._setup(info["targetId"], p["sessionId"]))
                self._setups.add(t)
                t.add_done_callback(self._setups.discard)
            elif p.get("waitingForDebugger"):
                self._spawn(self.cdp.call("Runtime.runIfWaitingForDebugger", session=p["sessionId"]))
        elif method == "Target.detachedFromTarget":
            for target in [t for t, s in self.tabs.items() if s == p.get("sessionId")]:
                del self.tabs[target]
                if self.tab == target:
                    self.tab = next(reversed(self.tabs), "")
        elif method == "Fetch.requestPaused":
            own = host_of(p["request"]["url"]) in self.own
            self._spawn(self._to_own(p, session) if own else self._from_sandbox(p, session))
        elif method == "Page.javascriptDialogOpening":
            kind, text = p.get("type"), str(p.get("message") or "")[:300]
            yes = kind in ("alert", "beforeunload") or self.accept
            self.dialogs.append(f"{kind}: „{text}“ – {'bestätigt' if yes else 'abgelehnt'}")
            self._spawn(self.cdp.call("Page.handleJavaScriptDialog", {"accept": yes, **({"promptText": self.answer} if kind == "prompt" and yes else {})}, session))
        elif method == "Runtime.consoleAPICalled":
            text = " ".join(str(a.get("value", a.get("description", a.get("type", "")))) for a in p.get("args") or [])
            self._note(p.get("type") or "log", text)
        elif method == "Runtime.exceptionThrown":
            d = p.get("exceptionDetails") or {}
            self._note("error", (d.get("exception") or {}).get("description") or d.get("text") or "Fehler im Skript")
        elif method == "Log.entryAdded":
            e = p.get("entry") or {}
            if e.get("source") != "network":  # Netzwerkfehler kommen genauer über Network.*
                self._note(e.get("level") or "info", e.get("text") or "")
        elif method == "Network.requestWillBeSent":
            self.inflight.setdefault(session, set()).add(p["requestId"])
            if len(self.requests) > 2000:
                self.requests.clear()
            self.requests[p["requestId"]] = f"{p['request'].get('method', 'GET')} {p['request'].get('url', '')[:300]}"
        elif method == "Network.responseReceived":
            code = int((p.get("response") or {}).get("status") or 0)
            if p.get("type") == "Document" and (p.get("frameId") in (None, *self.tabs)):
                self.status[session] = code
            req = self.requests.get(p["requestId"], "")
            if code >= 400 and not req.endswith("/favicon.ico") and req not in self.blocked:
                self._note("error", f"HTTP {code}: {req}")
        elif method in ("Network.loadingFinished", "Network.loadingFailed"):
            self.inflight.get(session, set()).discard(p["requestId"])
            if method.endswith("Failed") and not p.get("canceled"):
                self._note("error", f"Nicht geladen ({p.get('errorText') or 'Fehler'}): {self.requests.get(p['requestId'], '')}")

    def _note(self, level: str, text: str) -> None:
        if "kitesurf: not yet supported" in text:
            text = "modus schnell kann das nicht, die Seite mit modus voll öffnen: " + text.split("\n")[0]
        text = from_box(text)[:600]
        self.console.append({"art": level, "text": text})
        if level in ("error", "assert"):
            self.errors.append(text)

    async def _setup(self, target: str, session: str) -> None:
        """Alles auf einmal senden: Ein angehaltener neuer Tab beantwortet manches erst, wenn er weiterlaufen darf (letzter Befehl)."""
        todo: list[tuple[str, dict]] = [(f"{d}.enable", {}) for d in ("Page", "Runtime", "Network", "Log")]
        todo += self._device_cmds()
        if self.thread or self.own:
            patterns = ([BOX_PATTERN] if self.thread else []) + [f"https://{h}/*" for h in sorted(self.own)]
            todo += [("Fetch.enable", {"patterns": [{"urlPattern": x} for x in patterns]}),
                     ("Network.setBypassServiceWorker", {"bypass": True})]  # Anfragen eines Service Workers gingen an IDA vorbei
        if self.mode == FULL:
            todo.append(("Runtime.runIfWaitingForDebugger", {}))
        for (method, _), r in zip(todo, await asyncio.gather(*(self.cdp.call(m, p, session) for m, p in todo), return_exceptions=True)):
            if isinstance(r, Exception):  # Kitesurf kennt nicht alles
                log.info("Browser (%s): %s: %s", self.mode, method, r)
        if target in self.tabs:
            self.tab = target  # ein neuer Tab kommt nach vorn, wie im echten Browser
            self._ready.set()

    def _device_cmds(self) -> list[tuple[str, dict]]:
        w, h, mobile = DEVICES[self.device]
        return [("Emulation.setDeviceMetricsOverride", {"width": w, "height": h, "deviceScaleFactor": 1, "mobile": mobile}),
                ("Emulation.setTouchEmulationEnabled", {"enabled": mobile})]

    async def set_device(self, device: str) -> None:
        self.device = device
        for session in list(self.tabs.values()):
            for method, params in self._device_cmds():
                with suppress(CdpError):
                    await self.cdp.call(method, params, session)

    # ---------------- Simons Seiten hinter Cloudflare Access ----------------
    async def sign_in(self, host: str) -> None:
        if host in self.signed:
            return
        r = await self.cmd("Network.setCookie", {"name": "CF_Authorization", "value": await access.cookie(host), "url": f"https://{host}/", "path": "/",
                                                 "secure": True, "httpOnly": True, "sameSite": "Strict"})
        if r.get("success") is False:
            raise Invalid("Die Anmeldung ließ sich im Browser nicht setzen.")
        self.signed.add(host)

    async def _to_own(self, p: dict, session: str) -> None:
        req = p["request"]
        why = ("Fremde Webseiten dürfen diese Seite nicht aufrufen" if foreign(req, p.get("resourceType") or "", self.own)
               else "Nur ansehen: Änderungen sind hier gesperrt (browser_oeffnen mit aendern)" if not self.write and req.get("method", "GET") not in ("GET", "HEAD", "OPTIONS")
               else "")
        if not why:
            await self.cdp.call("Fetch.continueRequest", {"requestId": p["requestId"]}, session)
            return
        self.blocked.add(f"{req.get('method', 'GET')} {req['url'][:300]}")
        self._note("ida", f"Von IDA gesperrt, kein Fehler der Seite – {why}: {req.get('method')} {req['url'][:200]}")
        await self.cdp.call("Fetch.fulfillRequest", {
            "requestId": p["requestId"], "responseCode": 403, "responseHeaders": [{"name": "content-type", "value": "application/json"}],
            "body": base64.b64encode(json.dumps({"detail": why}).encode()).decode()}, session)

    # ---------------- Brücke zur Sandbox ----------------
    async def _from_sandbox(self, p: dict, session: str) -> None:
        req, rid = p["request"], p["requestId"]
        m = BOX.match(req["url"])
        try:
            if not m or not self.thread:
                raise Invalid("Diese Adresse gibt es nicht")
            if foreign(req, p.get("resourceType") or ""):
                raise Invalid("Fremde Webseiten dürfen die Sandbox nicht aufrufen")
            path = req["url"][m.end():].split("#")[0] or "/"
            headers = {k: from_box(str(v)) for k, v in (req.get("headers") or {}).items() if k.lower() not in _DROP}
            entries = req.get("postDataEntries")
            body = (b"".join(base64.b64decode(e.get("bytes") or "") for e in entries) if entries else (req.get("postData") or "").encode())
            if req.get("hasPostData") and not body:
                body = (await self.cdp.call("Network.getRequestPostData", {"requestId": p.get("networkId") or rid}, session)).get("postData", "").encode()
            async with self._fetches:
                r = await sandbox.http(self.thread, int(m[1]), req.get("method") or "GET", path, headers, body)
            code, data = r["status"], base64.b64decode(r["body"])
            out = [{"name": k, "value": shared_cookie(v) if k.lower() == "set-cookie" else to_box(v)} for k, v in r["headers"]]
            if _TEXTUAL.search(next((v for k, v in r["headers"] if k.lower() == "content-type"), "")):
                with suppress(UnicodeDecodeError):  # z. B. ruft das Frontend auf 5173 die API auf http://localhost:8000
                    data = to_box(data.decode("utf8")).encode()
        except Gone:
            raise
        except Invalid as e:
            code, data, out = 502, f"Sandbox: {e}".encode(), [{"name": "content-type", "value": "text/plain; charset=utf-8"}]
        await self.cdp.call("Fetch.fulfillRequest", {"requestId": rid, "responseCode": code, "responseHeaders": out,
                                                     "body": base64.b64encode(data).decode()}, session)

    # ---------------- Seite ----------------
    async def js(self, code: str, timeout: float = 20):
        r = await self.cmd("Runtime.evaluate", {"expression": code, "returnByValue": True, "awaitPromise": True, "userGesture": True}, timeout)
        if d := r.get("exceptionDetails"):
            text = (d.get("exception") or {}).get("description") or d.get("text") or "Fehler im Skript"
            raise Invalid(re.sub(r"^(Uncaught )?(Error: )+| \(unknown at [^)]*\)$", "", text.split("\n    at ")[0])[:1500])
        res = r.get("result") or {}
        return res.get("value", res.get("description") if res.get("type") not in ("undefined", None) else None)

    async def page(self, fn: str, *args):
        """Ruft eine Funktion aus page.js in der Seite auf."""
        return await self.js(f"{PAGE_JS}\n;window.__ida.{fn}({', '.join(json.dumps(a) for a in args)})")

    async def settle(self, limit: float = 12) -> None:
        """Wartet, bis die Seite geladen ist und kurz nichts mehr nachlädt. Seiten, die nie ruhig werden, halten höchstens 3 s auf."""
        if self._setups:
            await asyncio.wait(set(self._setups), timeout=10)
        end, loaded, quiet = time.monotonic() + limit, None, 0
        while time.monotonic() < end:
            await asyncio.sleep(0.15)
            try:
                done = await self.js("document.readyState") == "complete"
            except CdpError:  # mitten im Seitenwechsel
                done = False
            if not done:
                loaded, quiet = None, 0
                continue
            loaded = loaded or time.monotonic()
            quiet = 0 if self.inflight.get(self.session) else quiet + 1
            if quiet >= 3 or time.monotonic() - loaded > 3:
                return

    async def goto(self, url: str) -> None:
        self.inflight.pop(self.session, None)
        self.status.pop(self.session, None)
        self.errors, self.dialogs = [], []
        r = await self.cmd("Page.navigate", {"url": url}, 30)
        if r.get("errorText") and r["errorText"] != "net::ERR_ABORTED":  # ABORTED: Download oder die Seite leitet selbst weiter
            raise Invalid(f"Die Seite lässt sich nicht öffnen ({r['errorText']}).")
        await self.settle(20)

    async def shot(self, full: bool = False) -> bytes:
        params: dict = {"format": "jpeg", "quality": 65}
        if full:
            w, h = await self.js("[innerWidth, Math.max(innerHeight, (document.scrollingElement || document.documentElement).scrollHeight)]")
            params |= {"captureBeyondViewport": True, "clip": {"x": 0, "y": 0, "width": w, "height": min(h, MAX_SHOT_HEIGHT), "scale": 1}}
        return base64.b64decode((await self.cmd("Page.captureScreenshot", params, 30))["data"])


# ---------------- Verwaltung ----------------
_open: dict[str, Browser] = {}
_starting: dict[str, asyncio.Lock] = {}
_sweeper: asyncio.Task | None = None


async def _sweep() -> None:
    while _open:
        await asyncio.sleep(10)
        for key, b in list(_open.items()):
            if not b.lock.locked() and (not b.alive or time.monotonic() - b.used > IDLE_S[b.mode]):
                await drop(key)
        for key in [k for k, lock in _starting.items() if k not in _open and not lock.locked()]:
            del _starting[key]


async def drop(key: str) -> bool:
    b = _open.pop(key, None)
    if b:
        await b.close()
    return bool(b)


def current(key: str) -> Browser:
    b = _open.get(key)
    if not b or not b.alive:
        raise Invalid("Es ist kein Browser offen (nach einer Pause schließt er von selbst). Öffne die Seite mit browser_oeffnen.")
    return b


async def get(key: str, mode: str | None, device: str | None, thread: str | None, own: frozenset[str] = frozenset()) -> Browser:
    """Der Browser des Chats; startet ihn, wenn keiner offen ist oder ein anderer Modus gewünscht wird."""
    global _sweeper
    async with _starting.setdefault(key, asyncio.Lock()):
        b = _open.get(key)
        if b and b.alive and mode in (None, b.mode) and own == b.own:
            if device and device != b.device:
                await b.set_device(device)
            return b
        await drop(key)
        b = Browser(mode or (b.mode if b else FAST), device or (b.device if b else "desktop"), thread, own)
        await b.start()
        _open[key] = b
        if not _sweeper or _sweeper.done():
            _sweeper = asyncio.create_task(_sweep())
        return b


async def stop() -> None:
    if _sweeper:
        _sweeper.cancel()
    await asyncio.gather(*(drop(k) for k in list(_open)), return_exceptions=True)
