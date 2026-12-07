"""Lautsprecher (ida-speaker): IDA reicht die Schnittstelle des Lautsprecher-Servers durch (SPEAKER_URL, nur intern erreichbar).
Die Seite Einstellungen → Lautsprecher zeigt damit Räume, Boards und die Einstellungen des Servers; eine eigene Website hat er nicht mehr.
Die Boards (ESP32) verbinden sich ebenfalls über IDA: WS /api/v1/speaker/board → /board des Lautsprecher-Servers. Dieser eine Pfad
braucht in Cloudflare Access eine Bypass-App; den Schlüssel des Boards (BOARD_TOKEN) prüft der Lautsprecher-Server."""
import asyncio
import contextlib
import logging
import re

import httpx
from fastapi import APIRouter, Request, Response, WebSocket
from fastapi.responses import JSONResponse

from ..config import get_settings

router = APIRouter(prefix="/api/v1/speaker", tags=["speaker"])
log = logging.getLogger("ida.speaker")

# Nur diese Pfade der Server-API (alles unter /api/ des Lautsprecher-Servers)
ALLOWED = ("state", "settings", "rooms/", "photos", "photos/", "routines", "routines/", "home")


@router.websocket("/board")
async def board(ws: WebSocket):
    """Reicht die Verbindung eines Boards unverändert durch (Text = Steuerung, Binär = Ton in beide Richtungen)."""
    from websockets.asyncio.client import connect
    from websockets.exceptions import WebSocketException

    base = get_settings().speaker_url.rstrip("/")
    if not base:
        await ws.close(code=1013)
        return
    try:
        up = await connect("ws" + base.removeprefix("http") + "/board", compression=None, open_timeout=5, proxy=None)
    except (OSError, TimeoutError, WebSocketException) as e:
        log.warning("Board abgewiesen, Lautsprecher-Server nicht erreichbar: %s", e)
        await ws.close(code=1013)
        return

    async def to_server():
        while (m := await ws.receive())["type"] == "websocket.receive":
            await up.send(m["text"] if m.get("text") is not None else m["bytes"])

    async def to_board():
        async for m in up:
            await (ws.send_text(m) if isinstance(m, str) else ws.send_bytes(m))

    tasks: list[asyncio.Task] = []
    try:
        await ws.accept()
        tasks = [asyncio.create_task(to_server()), asyncio.create_task(to_board())]
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    finally:
        for t in tasks:
            t.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        await up.close()
        with contextlib.suppress(Exception):  # Board ist evtl. schon weg
            await ws.close()


@router.get("/phone-position")
async def phone_position():
    """Handy-Standort von IDA Info – für „Standort des Handys übernehmen“ beim Raum (der Nutzer steht dann am Lautsprecher)."""
    from ..services import info_api
    from ..services.errors import Invalid
    try:
        now = await info_api.request("GET", "/now")
    except Invalid as e:
        return JSONResponse({"detail": str(e)}, status_code=503)
    pos = now.get("pos") or {}
    if pos.get("lat") is None or pos.get("lon") is None:
        return JSONResponse({"detail": "Das Handy hat noch keinen Standort gemeldet."}, status_code=404)
    return {"lat": pos["lat"], "lon": pos["lon"], "acc": pos.get("acc"), "alter_sec": now.get("alter_sec")}


# Flash-Container: Firmware-Teile, esptool-js und die Vorgaben fürs Einrichten (Seite Lautsprecher → Board per USB)
FLASH_PATH = re.compile(r"(fw/[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)*|vendor/[A-Za-z0-9_.-]+\.js|board-config\.json)")


@router.get("/flash/{path:path}", include_in_schema=False)
async def flash(path: str, request: Request):
    base = get_settings().flasher_url.rstrip("/")
    if not base:
        return JSONResponse({"detail": "Flash-Container ist nicht eingerichtet (FLASHER_URL in der .env)."}, status_code=503)
    if ".." in path or not FLASH_PATH.fullmatch(path):
        return JSONResponse({"detail": "Unbekannt"}, status_code=404)
    try:
        async with httpx.AsyncClient(timeout=30) as c:
            r = await c.get(f"{base}/{path}")
    except httpx.HTTPError:
        return JSONResponse({"detail": "Flash-Container nicht erreichbar."}, status_code=502)
    if r.status_code >= 400:
        return JSONResponse({"detail": f"{path}: Fehler {r.status_code}"}, status_code=r.status_code)
    if path == "board-config.json":
        # Boards verbinden sich über IDA (siehe board()), nicht mehr über eine eigene Adresse
        try:
            cfg = r.json()
        except ValueError:
            cfg = {}
        cfg["server"] = f"wss://{request.headers.get('host', 'ida.kulbarts.com')}/api/v1/speaker/board"
        return JSONResponse(cfg, headers={"cache-control": "no-store"})
    return Response(r.content, media_type=r.headers.get("content-type", "application/octet-stream"),
                    headers={"cache-control": "no-store"})


@router.api_route("/{path:path}", methods=["GET", "PUT", "POST", "DELETE"], include_in_schema=False)
async def proxy(path: str, request: Request):
    base = get_settings().speaker_url.rstrip("/")
    if not base:
        return JSONResponse({"detail": "Lautsprecher-Server ist nicht eingerichtet (SPEAKER_URL in der .env)."}, status_code=503)
    if ".." in path or not (path in ALLOWED or path.startswith(tuple(a for a in ALLOWED if a.endswith("/")))):
        return JSONResponse({"detail": "Unbekannt"}, status_code=404)
    body = await request.body()
    try:
        async with httpx.AsyncClient(timeout=15) as c:
            r = await c.request(request.method, f"{base}/api/{path}", content=body or None,
                                headers={"content-type": "application/json"} if body else None)
    except httpx.HTTPError:
        return JSONResponse({"detail": "Lautsprecher-Server nicht erreichbar."}, status_code=502)
    if r.status_code >= 400:
        try:
            msg = r.json().get("error") or r.text
        except ValueError:
            msg = r.text or f"Fehler {r.status_code}"
        return JSONResponse({"detail": msg}, status_code=r.status_code)
    return Response(r.content, status_code=r.status_code, media_type=r.headers.get("content-type", "application/json"))
