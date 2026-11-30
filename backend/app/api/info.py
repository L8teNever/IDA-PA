"""IDA Info → IDA: jeder Wechsel am Handy (Bereich betreten/verlassen, Aktivität, Laden, Akku …) kommt hier sofort an.
Routinen mit Auslöser „info“ starten dann ohne KI-Prüfung (services/info_triggers.py). Anmeldung: Bearer INFO_IDA_TOKEN. Siehe docs/INFO.md
"""
import hmac
import logging

from fastapi import APIRouter, Request
from fastapi.responses import JSONResponse

from ..config import get_settings
from ..services import routines

router = APIRouter(tags=["info"], include_in_schema=False)
log = logging.getLogger("ida.info")


def _authorized(request: Request) -> bool:
    tok = get_settings().info_ida_token
    h = request.headers.get("authorization", "")
    got = h[7:].strip() if h.lower().startswith("bearer ") else ""
    return bool(tok) and hmac.compare_digest(got.encode(), tok.encode())


@router.post("/api/v1/ext/info")
async def webhook(request: Request):
    if not _authorized(request):
        return JSONResponse({"detail": "Nicht erlaubt"}, status_code=401)
    try:
        p = await request.json()
    except ValueError:
        return JSONResponse({"detail": "Kein JSON"}, status_code=400)
    if not isinstance(p, dict) or p.get("type") != "change" or not isinstance(p.get("changes"), list):
        return {"ok": True, "ignored": True}
    hits = await routines.fire_info(p)
    for h in hits:
        log.info("Info-Auslöser %s (%s): %s%s", h["name"], h["id"], h["note"], " → gestartet" if h["started"] else "")
    return {"ok": True, "routines": hits}
