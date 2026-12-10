"""Sandbox-Dienst: je Code-Thread ein eigener Docker-Container, in dem die KI und der Nutzer Befehle ausführen.

Nur dieser Dienst bekommt den Docker-Socket, und er kann nichts außer Sandbox-Containern anlegen: festes Image, keine Ordner
vom Server, eigenes Netz, RAM-Grenze. Er kennt keine Zugangsdaten von IDA. Läuft 15 Minuten kein Befehl, wird die Sandbox
gestoppt (auch was darin noch läuft); ihr Ordner bleibt, nach 7 Tagen ohne Nutzung wird alles gelöscht.
Was man installiert, haben alle Sandboxen: /usr/local und /root liegen in gemeinsamen Volumes (SHARED), apt-Pakete werden in
neuen Sandboxen aus einem gemeinsamen Paket-Cache nachinstalliert (SETUP). Nur /workspace gehört jedem Thread allein.
Siehe docs/CODE.md. Anfragen brauchen x-sandbox-secret.
"""
import asyncio
import hmac
import json
import logging
import os
import re
import time
from contextlib import asynccontextmanager, suppress
from datetime import datetime, timezone

import httpx
from fastapi import FastAPI, Header, HTTPException, Request

log = logging.getLogger("ida.sandbox")
IMAGE, TAG = os.environ.get("SANDBOX_IMAGE", "node:22-bookworm").rsplit(":", 1)  # bringt Node, Python, git und Compiler mit
NETWORK = "ida-sandbox"
GB = 1024 ** 3
BASE_GB = 2
MAX_GB = int(os.environ.get("SANDBOX_MAX_GB", "6"))
CPUS = 2
IDLE_S = int(os.environ.get("SANDBOX_IDLE_S", str(15 * 60)))
KEEP_S = 7 * 24 * 3600
MAX_TIMEOUT = 600
OUTPUT = 20000  # so viele Zeichen vom Ende der Ausgabe kommen zurück

# Gemeinsam für alle Sandboxen (Volume -> Ort). Ein leeres Volume füllt Docker beim ersten Einhängen mit dem Inhalt des Images,
# so kommt Node nach /usr/local. Die Namen passen nie auf name_of(thread), das Aufräumen löscht sie also nicht.
SHARED = {
    "ida-sandboxes-local": "/usr/local",          # npm -g, pip install (als root), eigene Programme
    "ida-sandboxes-root": "/root",                # ~/.cargo, ~/.rustup, ~/.local, Caches von npm/pip/uv/pnpm, .bashrc
    "ida-sandboxes-apt": "/var/cache/apt/archives",  # heruntergeladene .deb, damit neue Sandboxen sie nicht neu laden
    "ida-sandboxes-apt-lists": "/var/lib/apt/lists",
}
SETUP_S = 75   # so lange darf das Nachinstallieren der apt-Pakete in einer neuen Sandbox dauern
APT_LIST = "/root/.ida-sandbox/apt-pakete"   # liegt im gemeinsamen /root
# Läuft einmal in jeder neuen Sandbox: apt behält die .deb (Debian-Images löschen sie sonst), merkt sich nach jedem apt-Lauf die
# installierten Pakete in APT_LIST und installiert, was andere Sandboxen schon haben. Fehler hier stoppen die Sandbox nie.
SETUP = f"""
rm -f /etc/apt/apt.conf.d/docker-clean
echo 'Binary::apt::APT::Keep-Downloaded-Packages "true";' > /etc/apt/apt.conf.d/10ida-keep
echo 'DPkg::Post-Invoke {{ "mkdir -p /root/.ida-sandbox && {{ apt-mark showmanual; cat {APT_LIST} 2>/dev/null; }} | sort -u > {APT_LIST}.neu && mv {APT_LIST}.neu {APT_LIST} || true"; }};' > /etc/apt/apt.conf.d/90ida-gemeinsam
[ -s {APT_LIST} ] || exit 0
fehlt=$(comm -23 <(sort -u {APT_LIST}) <(apt-mark showmanual | sort -u) | xargs)
[ -n "$fehlt" ] || exit 0
export DEBIAN_FRONTEND=noninteractive
ls /var/lib/apt/lists/*_Packages >/dev/null 2>&1 || apt-get update -qq
apt-get install -y -qq --no-install-recommends $fehlt || for p in $fehlt; do apt-get install -y -qq --no-install-recommends "$p"; done
"""


def safe_thread(thread: str) -> str:
    if not re.fullmatch(r"[A-Za-z0-9_-]{1,40}", thread or ""):
        raise HTTPException(400, "Ungültiger Thread")
    return thread


def name_of(thread: str) -> str:
    return f"ida-sandbox-{safe_thread(thread)}"


def shared_binds() -> set[str]:
    return {f"{vol}:{path}" for vol, path in SHARED.items()}


HTTP_BODY = 10 * 1024 * 1024  # größte Antwort, die der Browser aus der Sandbox holt
HTTP_SEND = 1024 * 1024       # größte Anfrage dorthin
# Läuft in der Sandbox: eine HTTP-Anfrage an einen Server dort. Nur so kommt man hin, das Netz der Sandboxen ist abgeschottet.
HTTP = f"""
import base64, http.client, json, sys, zlib
a = json.loads(sys.argv[1])
c = http.client.HTTPConnection("localhost", a["port"], timeout=30)
try:
    h = {{**a["headers"], "Host": "localhost:%d" % a["port"], "Accept-Encoding": "identity", "Connection": "close"}}
    c.request(a["method"], a["path"], base64.b64decode("".join(sys.argv[2:])) or None, h)
    r = c.getresponse()
    b = r.read({HTTP_BODY} + 1)
    if len(b) > {HTTP_BODY}:
        raise ValueError("Die Antwort ist zu groß")
    if r.headers.get("content-encoding") in ("gzip", "deflate") and b:
        b = zlib.decompress(b, 47)
    skip = ("content-encoding", "content-length", "transfer-encoding", "connection", "keep-alive")
    print(json.dumps({{"status": r.status, "headers": [[k, v] for k, v in r.getheaders() if k.lower() not in skip], "body": base64.b64encode(b).decode()}}))
except ConnectionRefusedError:
    print(json.dumps({{"fehler": "Auf Port %d läuft in der Sandbox nichts" % a["port"]}}))
except Exception as e:
    print(json.dumps({{"fehler": str(e) or type(e).__name__}}))
"""


def demux(raw: bytes) -> str:
    """Docker schickt stdout und stderr in Rahmen: 8 Byte Kopf (Typ, 0, 0, 0, Länge) und dann die Daten."""
    out, i = bytearray(), 0
    while i + 8 <= len(raw):
        size = int.from_bytes(raw[i + 4:i + 8], "big")
        out += raw[i + 8:i + 8 + size]
        i += 8 + size
    return out.decode("utf-8", "replace")


class Sandboxes:
    def __init__(self, transport: httpx.AsyncBaseTransport | None = None):
        self.docker = httpx.AsyncClient(transport=transport or httpx.AsyncHTTPTransport(uds="/var/run/docker.sock"),
                                        base_url="http://docker", timeout=httpx.Timeout(60, read=None))
        self.last: dict[str, float] = {}    # Thread -> letzte Aktivität
        self.active: dict[str, int] = {}    # Thread -> laufende Befehle

    async def _inspect(self, name: str) -> dict | None:
        r = await self.docker.get(f"/containers/{name}/json")
        if r.status_code == 404:
            return None
        r.raise_for_status()
        return r.json()

    async def _prepare(self) -> None:
        r = await self.docker.get(f"/images/{IMAGE}:{TAG}/json")
        if r.status_code == 404:
            async with self.docker.stream("POST", "/images/create", params={"fromImage": IMAGE, "tag": TAG}) as s:
                s.raise_for_status()
                async for _ in s.aiter_raw():
                    pass
        r = await self.docker.post("/networks/create", json={"Name": NETWORK, "CheckDuplicate": True,
                                                             "Options": {"com.docker.network.bridge.enable_icc": "false",
                                                                         "com.docker.network.bridge.name": "ida-sandbox0"}})  # an diesem Namen hängt die Firewall
        if r.status_code not in (201, 409):  # 409: gibt es schon
            r.raise_for_status()

    async def ensure(self, thread: str) -> str:
        """Läuft die Sandbox? Sonst anlegen oder wieder starten. Ein Neustart beginnt immer mit dem Grund-RAM."""
        name = name_of(thread)
        info = await self._inspect(name)
        if info and info["State"]["Running"]:
            return name
        if info and not shared_binds() <= set(info.get("HostConfig", {}).get("Binds") or []):
            # ältere Sandbox ohne die gemeinsamen Volumes: Container neu anlegen (Mounts lassen sich nicht nachrüsten), /workspace bleibt
            log.info("Sandbox %s: wird mit den gemeinsamen Volumes neu angelegt", thread)
            r = await self.docker.delete(f"/containers/{name}", params={"force": "true"})
            if r.status_code not in (204, 404):
                r.raise_for_status()
            info = None
        created = not info
        if not info:
            await self._prepare()
            limit = BASE_GB * GB
            r = await self.docker.post("/containers/create", params={"name": name}, json={
                "Image": f"{IMAGE}:{TAG}", "Cmd": ["sleep", "infinity"], "WorkingDir": "/workspace",
                "Env": ["CI=1", "PIP_BREAK_SYSTEM_PACKAGES=1"],   # pip darf nach /usr/local (gemeinsam), Debian sperrt das sonst
                "Labels": {"ida.sandbox": "1", "ida.sandbox.thread": thread},
                "HostConfig": {"Memory": limit, "MemorySwap": limit, "NanoCpus": CPUS * 10 ** 9, "PidsLimit": 1024,
                               "Binds": [f"{name}:/workspace", *sorted(shared_binds())], "NetworkMode": NETWORK,
                               "SecurityOpt": ["no-new-privileges:true"], "CapDrop": ["NET_RAW", "MKNOD", "AUDIT_WRITE"]}})
            r.raise_for_status()
        else:
            await self._set_memory(name, BASE_GB)
        r = await self.docker.post(f"/containers/{name}/start")
        if r.status_code not in (204, 304):
            r.raise_for_status()
        self.last[thread] = time.time()
        if created:
            try:
                out = await self._exec(name, ["timeout", "-k", "5", str(SETUP_S), "bash", "-c", SETUP])
                if out[0]:
                    log.warning("Sandbox %s: Nachinstallieren mit Exit %s: %s", thread, out[0], out[1][-500:])
            except Exception:  # noqa: BLE001 – die Sandbox geht auch ohne
                log.exception("Sandbox %s: Nachinstallieren fehlgeschlagen", thread)
        return name

    async def _exec(self, name: str, cmd: list[str], limit: int = 8 * 1024 * 1024) -> tuple[int | None, str]:
        """Befehl im Container, wartet aufs Ende: (Exit-Code, Ausgabe)."""
        r = await self.docker.post(f"/containers/{name}/exec", json={
            "AttachStdout": True, "AttachStderr": True, "Tty": False, "WorkingDir": "/workspace", "Cmd": cmd})
        r.raise_for_status()
        exec_id = r.json()["Id"]
        raw = bytearray()
        async with self.docker.stream("POST", f"/exec/{exec_id}/start", json={"Detach": False, "Tty": False}) as s:
            s.raise_for_status()
            async for chunk in s.aiter_raw():
                if len(raw) < limit:  # sehr viel Ausgabe: weiterlesen, aber nicht alles behalten
                    raw += chunk
        code = (await self.docker.get(f"/exec/{exec_id}/json")).json().get("ExitCode")
        return code, demux(bytes(raw))

    async def reset_shared(self) -> dict:
        """Gemeinsame Installationen verwerfen (z. B. wenn ein kaputtes npm -g alle Sandboxen stört). Nur, wenn keine Sandbox läuft:
        gestoppte Container werden entfernt (ihr /workspace bleibt), dann die gemeinsamen Volumes gelöscht."""
        r = await self.docker.get("/containers/json", params={"all": "true", "filters": '{"label":["ida.sandbox=1"]}'})
        r.raise_for_status()
        boxes = r.json()
        if any(c["State"] == "running" for c in boxes):
            raise HTTPException(409, "Erst alle Sandboxen stoppen")
        for c in boxes:
            if thread := c["Labels"].get("ida.sandbox.thread", ""):
                await self.docker.delete(f"/containers/{name_of(thread)}", params={"force": "true"})
        for vol in SHARED:
            r = await self.docker.delete(f"/volumes/{vol}")
            if r.status_code not in (204, 404):
                r.raise_for_status()
        return {"ok": True}

    async def _set_memory(self, name: str, gb: int) -> None:
        r = await self.docker.post(f"/containers/{name}/update", json={"Memory": gb * GB, "MemorySwap": gb * GB})
        r.raise_for_status()

    async def run(self, thread: str, command: str, timeout: int) -> dict:
        timeout = max(1, min(int(timeout or 120), MAX_TIMEOUT))
        self.active[thread] = self.active.get(thread, 0) + 1
        self.last[thread] = time.time()
        try:
            name = await self.ensure(thread)
            code, text = await self._exec(name, ["timeout", "-k", "5", str(timeout), "bash", "-lc", command])
            out = {"exit": code, "ausgabe": text[-OUTPUT:], "gekuerzt": len(text) > OUTPUT}
            if code == 124:
                out["hinweis"] = f"Nach {timeout} s abgebrochen."
            elif code == 137:
                out["hinweis"] = "Der Befehl wurde hart beendet, vermutlich reicht der RAM nicht."
            return out
        finally:
            self.active[thread] -= 1
            self.last[thread] = time.time()

    async def http(self, thread: str, port: int, method: str, path: str, headers: dict, body: str) -> dict:
        info = await self._inspect(name_of(thread))
        if not info or not info["State"]["Running"]:
            raise HTTPException(409, "Die Sandbox läuft nicht. Starte den Server dort zuerst.")
        self.last[thread] = time.time()
        req = json.dumps({"port": port, "method": method, "path": path, "headers": headers})
        parts = [body[i:i + 100_000] for i in range(0, len(body), 100_000)]  # ein Argument darf höchstens 128 KB haben
        code, text = await self._exec(name_of(thread), ["timeout", "-k", "2", "40", "/usr/bin/python3", "-I", "-c", HTTP, req, *parts], 2 * HTTP_BODY)
        try:
            out = json.loads(text.strip().splitlines()[-1])
        except (ValueError, IndexError) as e:
            raise HTTPException(502, f"Keine Antwort aus der Sandbox (Exit {code})") from e
        if out.get("fehler"):
            raise HTTPException(502, out["fehler"])
        return out

    async def stop(self, thread: str) -> None:
        r = await self.docker.post(f"/containers/{name_of(thread)}/stop", params={"t": 1})
        if r.status_code not in (204, 304, 404):
            r.raise_for_status()

    async def status(self, thread: str) -> dict:
        info = await self._inspect(name_of(thread))
        if not info:
            return {"vorhanden": False, "laeuft": False, "ram_gb": BASE_GB, "max_gb": MAX_GB}
        idle = max(0, int(IDLE_S - (time.time() - self.last.get(thread, 0))))
        return {"vorhanden": True, "laeuft": info["State"]["Running"], "ram_gb": round(info["HostConfig"]["Memory"] / GB, 1), "max_gb": MAX_GB,
                "stoppt_in_s": idle if info["State"]["Running"] else None}

    async def sweep(self, now: float | None = None) -> None:
        """Stoppt untätige Sandboxen und löscht alte. Nach einem Neustart dieses Dienstes zählt die Zeit von vorn."""
        now = now or time.time()
        r = await self.docker.get("/containers/json", params={"all": "true", "filters": '{"label":["ida.sandbox=1"]}'})
        r.raise_for_status()
        for c in r.json():
            thread = c["Labels"].get("ida.sandbox.thread", "")
            if not thread:
                continue
            if c["State"] == "running":
                self.last.setdefault(thread, now)
                if not self.active.get(thread) and now - self.last[thread] >= IDLE_S:
                    log.info("Sandbox %s: %d s ohne Aktivität, wird gestoppt", thread, IDLE_S)
                    await self.stop(thread)
            elif c["State"] == "exited":
                info = await self._inspect(name_of(thread))
                done = datetime.fromisoformat((info or {}).get("State", {}).get("FinishedAt", "")[:19]).replace(tzinfo=timezone.utc).timestamp() if info else now
                if now - done >= KEEP_S:
                    log.info("Sandbox %s: wird gelöscht", thread)
                    await self.docker.delete(f"/containers/{name_of(thread)}", params={"force": "true"})
                    await self.docker.delete(f"/volumes/{name_of(thread)}")
                    self.last.pop(thread, None)


def create_app(boxes: Sandboxes | None = None) -> FastAPI:
    box = boxes or Sandboxes()
    secret = os.environ.get("SANDBOX_SECRET", "")

    async def loop():
        while True:
            await asyncio.sleep(30)
            try:
                await box.sweep()
            except Exception:  # noqa: BLE001
                log.exception("Aufräumen fehlgeschlagen")

    @asynccontextmanager
    async def lifespan(_):
        task = asyncio.create_task(loop())
        yield
        task.cancel()
        with suppress(asyncio.CancelledError):
            await task

    app = FastAPI(lifespan=lifespan, docs_url=None, redoc_url=None, openapi_url=None)

    def check(given: str | None) -> None:
        if not secret or not given or not hmac.compare_digest(given, secret):
            raise HTTPException(403, "Kein Zugriff")

    @app.get("/health")
    @app.get("/api/v1/health", include_in_schema=False)   # der HEALTHCHECK im gemeinsamen Image fragt hier
    async def health():
        return {"ok": True}

    @app.post("/sandbox/{thread}/run")
    async def run(thread: str, request: Request, x_sandbox_secret: str | None = Header(None)):
        check(x_sandbox_secret)
        b = await request.json()
        safe_thread(thread)
        if not str(b.get("befehl") or "").strip():
            raise HTTPException(400, "Befehl fehlt")
        return await box.run(thread, str(b["befehl"]), int(b.get("timeout_s") or 120))

    @app.post("/sandbox/{thread}/http")
    async def http(thread: str, request: Request, x_sandbox_secret: str | None = Header(None)):
        """Der Browser von IDA ruft einen Server auf, der in der Sandbox läuft."""
        check(x_sandbox_secret)
        b = await request.json()
        port, method, path, body = int(b.get("port") or 0), str(b.get("method") or "GET"), str(b.get("path") or "/"), str(b.get("body") or "")
        if not 0 < port < 65536 or not re.fullmatch(r"[A-Z]{3,10}", method) or not path.startswith(("/", "?")):
            raise HTTPException(400, "Ungültige Anfrage")
        if len(body) > HTTP_SEND * 4 // 3 + 4:
            raise HTTPException(413, "Die Anfrage ist zu groß (höchstens 1 MB)")
        headers = {str(k): str(v) for k, v in (b.get("headers") or {}).items()}
        return await box.http(safe_thread(thread), port, method, path if path.startswith("/") else "/" + path, headers, body)

    @app.put("/sandbox/{thread}/files")
    async def files(thread: str, request: Request, x_sandbox_secret: str | None = Header(None)):
        """Projektdateien als tar nach /workspace (Kopie: die Sandbox sieht nie den echten Projektordner)."""
        check(x_sandbox_secret)
        name = await box.ensure(thread)
        box.last[thread] = time.time()
        r = await box.docker.put(f"/containers/{name}/archive", params={"path": "/workspace"}, content=await request.body(),
                                 headers={"content-type": "application/x-tar"})
        r.raise_for_status()
        return {"ok": True}

    @app.post("/sandbox/{thread}/memory")
    async def memory(thread: str, request: Request, x_sandbox_secret: str | None = Header(None)):
        check(x_sandbox_secret)
        gb = int((await request.json()).get("gb") or 0)
        if not BASE_GB <= gb <= MAX_GB:
            raise HTTPException(400, f"Erlaubt sind {BASE_GB} bis {MAX_GB} GB")
        name = await box.ensure(thread)
        await box._set_memory(name, gb)
        return await box.status(thread)

    @app.post("/sandbox/{thread}/stop")
    async def stop(thread: str, x_sandbox_secret: str | None = Header(None)):
        check(x_sandbox_secret)
        await box.stop(thread)
        return await box.status(thread)

    @app.post("/sandboxes/shared/reset")
    async def reset_shared(x_sandbox_secret: str | None = Header(None)):
        check(x_sandbox_secret)
        return await box.reset_shared()

    @app.get("/sandbox/{thread}")
    async def status(thread: str, x_sandbox_secret: str | None = Header(None)):
        check(x_sandbox_secret)
        return await box.status(thread)

    return app


app = create_app()
