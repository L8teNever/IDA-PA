"""Lautsprecher (ida-speaker): IDA reicht die Schnittstelle des Lautsprecher-Servers durch (SPEAKER_URL, nur intern erreichbar).
Die Seite Einstellungen → Lautsprecher zeigt damit Räume, Boards und die Einstellungen des Servers; eine eigene Website hat er nicht mehr."""
import httpx
from fastapi import APIRouter, Request, Response
from fastapi.responses import JSONResponse

from ..config import get_settings

router = APIRouter(prefix="/api/v1/speaker", tags=["speaker"])

# Nur diese Pfade der Server-API (alles unter /api/ des Lautsprecher-Servers)
ALLOWED = ("state", "settings", "rooms/")


@router.api_route("/{path:path}", methods=["GET", "PUT", "POST", "DELETE"], include_in_schema=False)
async def proxy(path: str, request: Request):
    base = get_settings().speaker_url.rstrip("/")
    if not base:
        return JSONResponse({"detail": "Lautsprecher-Server ist nicht eingerichtet (SPEAKER_URL in der .env)."}, status_code=503)
    if ".." in path or not (path in ALLOWED or path.startswith(ALLOWED[2])):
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
