"""The voice container: `uvicorn app.voice.main:app` – same image as IDA, own container (docker-compose service „voice“).

Public (VOICE_PUBLIC_URL):  /telnyx/webhook (Ed25519 signature), /telnyx/media/{call}?k=… (per-call secret), /live?ticket=…[&mode=tasks|speaker]
                            /device/ticket (x-device-name + x-device-key, Lautsprecher aus VOICE_DEVICES)
Internal (x-voice-secret):  /internal/calls, /internal/busy – used by IDA's stella_* tools
/health tells whether a conversation is running (the watchtower hook updates the container only when idle).
"""
import asyncio
import contextlib
import hashlib
import hmac
import logging
import re

from fastapi import FastAPI, Header, Request, WebSocket
from fastapi.responses import FileResponse, HTMLResponse, JSONResponse, Response
from fastapi.staticfiles import StaticFiles

from ..config import get_settings
from . import speech, web
from .phone import CallError, Phone
from .telnyx import TelnyxError, verify_signature

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")

# Ansagen, die der Lautsprecher bei sich speichert und selbst abspielt, wenn IDA nicht hilft (kein Internet, Fehler)
PHRASES = {
    "offline": "Ich erreiche den Server gerade nicht. Prüf bitte das Internet.",
    "error": "Da ist gerade etwas schiefgelaufen. Versuch es gleich noch mal.",
    "busy": "Ich bin gerade schon in einem anderen Gespräch.",
    "setup": "Ich bin noch nicht fertig eingerichtet. Schau bitte auf meiner Website nach.",
}
_phrase_pcm: dict[tuple[str, float, str], bytes] = {}
log = logging.getLogger("ida.voice")


class _NoCache(StaticFiles):
    """Static files of the live app: always re-validate (Cloudflare must not keep an old app.css for hours).
    Links with ?v=… change with every deploy and fonts never change: those stay on the phone, the app starts without asking the server."""

    async def get_response(self, path, scope):
        resp = await super().get_response(path, scope)
        if scope.get("query_string", b"").startswith(b"v="):
            resp.headers["cache-control"] = "public, max-age=31536000, immutable"
        elif path.endswith(".woff2"):
            resp.headers["cache-control"] = "public, max-age=2592000"
        else:
            resp.headers["cache-control"] = "no-cache"
        return resp


def _version(front) -> str:
    h = hashlib.sha1()
    for d in ("css", "live"):
        for f in sorted(p for p in (front / d).rglob("*") if p.is_file()):
            h.update(f.read_bytes())
    return h.hexdigest()[:10]


def create_app(phone: Phone | None = None, connect=None) -> FastAPI:
    s = get_settings()
    phone = phone or Phone(s, connect=connect)
    live: set[str] = set()

    async def reaper():
        while True:
            await asyncio.sleep(30)
            with contextlib.suppress(Exception):
                await phone.reap()

    @contextlib.asynccontextmanager
    async def lifespan(_app):
        task = asyncio.create_task(reaper())
        log.info("Stella bereit (Gemini %s, Telnyx %s)", "ja" if s.gemini_api_key else "NEIN", "ja" if phone.telnyx.configured else "nein")
        yield
        task.cancel()

    app = FastAPI(title="IDA voice", lifespan=lifespan, docs_url=None, redoc_url=None, openapi_url=None)
    app.state.phone, app.state.live = phone, live

    def secret_ok(given: str | None) -> bool:
        return bool(s.voice_secret and given and hmac.compare_digest(given, s.voice_secret))

    @app.get("/health")
    async def health():
        return {"ok": True, "busy": bool(phone.busy() or live), "calls": len(phone.busy()), "live": len(live),
                "gemini": bool(s.gemini_api_key), "telnyx": phone.telnyx.configured}

    @app.post("/internal/calls")
    async def place(request: Request, x_voice_secret: str | None = Header(None)):
        if not secret_ok(x_voice_secret):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        b = await request.json()
        try:
            c = await phone.place(str(b.get("to") or ""), str(b.get("brief") or ""), bool(b.get("read_only")))
        except CallError as e:
            return JSONResponse({"detail": str(e)}, status_code=400)
        return {**c.view(), "hinweis": "Stella wählt. Ergebnis und Mitschrift später mit stella_call_status(call_id)."}

    @app.get("/internal/busy")
    async def busy(x_voice_secret: str | None = Header(None)):
        if not secret_ok(x_voice_secret):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        return {"busy": bool(phone.busy() or live), "anrufe": [c.view() for c in phone.busy()], "live_gespraeche": len(live)}

    @app.post("/telnyx/webhook")
    @app.post("/webhooks/telnyx", include_in_schema=False)  # Pfad des alten Stella – so bleibt die URL in Telnyx gleich
    async def telnyx_webhook(request: Request):
        raw = await request.body()
        if not s.telnyx_public_key:
            log.warning("Telnyx-Webhook ohne TELNYX_PUBLIC_KEY abgelehnt")
            return JSONResponse({"detail": "TELNYX_PUBLIC_KEY fehlt"}, status_code=403)
        try:
            verify_signature(raw, request.headers.get("telnyx-timestamp", ""), request.headers.get("telnyx-signature-ed25519", ""), s.telnyx_public_key)
        except TelnyxError as e:
            log.warning("Telnyx-Webhook abgelehnt: %s", e)
            return JSONResponse({"detail": str(e)}, status_code=401)
        try:
            body = await request.json()
            await phone.webhook(body if isinstance(body, dict) else {})
        except Exception:  # noqa: BLE001 – Telnyx should not retry forever because of us
            log.exception("Telnyx-Webhook")
        return {"ok": True}

    @app.websocket("/telnyx/media/{call_id}")
    async def media(ws: WebSocket, call_id: str):
        call = phone.media_allowed(call_id, ws.query_params.get("k", ""))
        if not call:
            await ws.close(code=1008)
            return
        await ws.accept()
        await phone.media(ws, call)

    # Stand-alone live app (PWA) on the voice host: its own install, opens straight into the conversation.
    front = s.frontend_dir
    icon = "/static/live/icons"
    icon_rev = "?v=2"  # nur hochzählen, wenn sich die Icons ändern (eine neue Adresse holt Android das neue Icon)

    @app.get("/", include_in_schema=False)
    async def live_app():
        html = (front / "live" / "index.html").read_text(encoding="utf-8")
        v = _version(front)  # version in the asset links: a fresh deploy never meets an old cached copy
        html = html.replace('.css"', f'.css?v={v}"').replace('/live.js"', f'/live.js?v={v}"')
        return HTMLResponse(html, headers={"cache-control": "no-cache"})

    @app.get("/manifest.webmanifest", include_in_schema=False)
    async def live_manifest():
        return JSONResponse({
            "id": "/", "name": "IDA Live", "short_name": "IDA Live", "description": "Direkt mit Stella sprechen",
            "lang": "de", "start_url": "/", "scope": "/", "display": "fullscreen", "display_override": ["fullscreen", "standalone"],
            "background_color": "#000000", "theme_color": "#000000",
            "icons": [
                {"src": f"{icon}/icon-192.png{icon_rev}", "sizes": "192x192", "type": "image/png", "purpose": "any"},
                {"src": f"{icon}/icon-512.png{icon_rev}", "sizes": "512x512", "type": "image/png", "purpose": "any"},
                {"src": f"{icon}/maskable-192.png{icon_rev}", "sizes": "192x192", "type": "image/png", "purpose": "maskable"},
                {"src": f"{icon}/maskable-512.png{icon_rev}", "sizes": "512x512", "type": "image/png", "purpose": "maskable"},
            ],
        }, media_type="application/manifest+json", headers={"cache-control": "no-cache"})

    @app.get("/sw.js", include_in_schema=False)
    async def live_sw():
        return FileResponse(front / "sw.js", media_type="text/javascript", headers={"cache-control": "no-cache"})

    @app.post("/pwa/ticket", include_in_schema=False)
    async def pwa_ticket(x_live_key: str | None = Header(None)):
        """The live app trades its key for a one-minute ticket (same as IDA's /api/v1/voice/ticket)."""
        key = web.app_key(s.voice_secret)
        if not (key and x_live_key and hmac.compare_digest(x_live_key, key)):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        return {"ticket": web.make_ticket(s.voice_secret), "name": "Stella"}

    @app.post("/device/ticket", include_in_schema=False)
    async def device_ticket(request: Request, x_device_name: str | None = Header(None), x_device_key: str | None = Header(None)):
        """Lautsprecher (ida-speaker): Name + Schlüssel gegen ein Ticket für eine Minute. Erlaubt sind nur Namen aus VOICE_DEVICES.
        Body (optional): {"prompt": eigene Anweisungen nur für diesen Lautsprecher, "smart_home": Licht & Co. ohne Nachfrage schalten}."""
        if not web.device_ok(s.voice_secret, s.voice_devices, x_device_name, x_device_key):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        try:
            body = await request.json()
        except Exception:  # noqa: BLE001 – kein oder kaputter Body = keine Extras
            body = None
        ticket = web.make_ticket(s.voice_secret)
        web.remember_extra(ticket, web.speaker_extra((x_device_name or "").strip().lower(), body))
        return {"ticket": ticket, "name": "Stella", "busy": len(live) >= 2}

    @app.post("/device/spotify", include_in_schema=False)
    async def device_spotify(x_device_name: str | None = Header(None), x_device_key: str | None = Header(None)):
        """Lautsprecher: Spotify-Token für seinen Web-Player (Anmeldung nur in IDA)."""
        if not web.device_ok(s.voice_secret, s.voice_devices, x_device_name, x_device_key):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        try:
            out = await phone.ida.spotify()
        except Exception:  # noqa: BLE001
            return JSONResponse({"detail": "IDA ist gerade nicht erreichbar."}, status_code=502)
        return JSONResponse(out, status_code=200 if out.get("token") else 409, headers={"cache-control": "no-store"})

    @app.post("/device/phrases", include_in_schema=False)
    async def device_phrases(x_device_name: str | None = Header(None), x_device_key: str | None = Header(None)):
        """Lautsprecher: welche Ansagen es gibt (für Fehler, wenn er IDA nicht erreicht) und mit welcher Stimme.
        Der Lautsprecher holt sie einzeln über /device/phrase/<id> und spielt sie danach selbst ab, auch ohne Internet."""
        if not web.device_ok(s.voice_secret, s.voice_devices, x_device_name, x_device_key):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        voice, speed = await _phrase_voice()
        return {"rate": speech.OUT_RATE, "voice": f"{voice}@{speed}", "ids": list(PHRASES)}

    @app.post("/device/phrase/{pid}", include_in_schema=False)
    async def device_phrase(pid: str, x_device_name: str | None = Header(None), x_device_key: str | None = Header(None)):
        """Eine Ansage als rohes PCM (16 bit, mono, 24 kHz)."""
        if not web.device_ok(s.voice_secret, s.voice_devices, x_device_name, x_device_key):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        if pid not in PHRASES:
            return JSONResponse({"detail": "Unbekannt"}, status_code=404)
        voice, speed = await _phrase_voice()
        key = (voice, speed, pid)
        if key not in _phrase_pcm:
            try:
                _phrase_pcm[key] = await speech.synthesize(s, PHRASES[pid], voice, speed, hq=True)
            except Exception as e:  # noqa: BLE001
                return JSONResponse({"detail": f"Piper: {e}"[:200]}, status_code=502)
        return Response(_phrase_pcm[key], media_type="application/octet-stream")

    async def _phrase_voice() -> tuple[str, float]:
        try:
            eng = await phone.ida.engine()
        except Exception:  # noqa: BLE001 – IDA gerade weg: Standardstimme
            eng = {}
        return str(eng.get("piper_voice") or "de_DE-thorsten-high"), float(eng.get("piper_speed") or 1.0)

    @app.post("/pwa/recent", include_in_schema=False)
    async def pwa_recent(x_live_key: str | None = Header(None)):
        """Button "Gespräch weiterführen": the last conversations to pick from."""
        key = web.app_key(s.voice_secret)
        if not (key and x_live_key and hmac.compare_digest(x_live_key, key)):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        try:
            return {"calls": await phone.ida.recent()}
        except Exception:  # noqa: BLE001
            return JSONResponse({"detail": "IDA ist gerade nicht erreichbar"}, status_code=502)

    @app.post("/pwa/phone", include_in_schema=False)
    async def pwa_phone(request: Request, x_live_key: str | None = Header(None)):
        """Button "Am Telefon weiterführen": Stella ruft Simons Nummer an und macht mit dem bisherigen Verlauf weiter."""
        key = web.app_key(s.voice_secret)
        if not (key and x_live_key and hmac.compare_digest(x_live_key, key)):
            return JSONResponse({"detail": "Nicht erlaubt"}, status_code=403)
        try:
            lines = (await request.json()).get("lines") or []
        except Exception:
            lines = []
        talk = "\n".join(f"{'Simon' if str(l.get('who')) == 'user' else 'Stella'}: {str(l.get('text') or '')[:600]}"
                         for l in lines[-30:] if isinstance(l, dict))
        brief = ("Simon hat gerade in der Live-App mit dir gesprochen und möchte das Gespräch jetzt am Telefon weiterführen. "
                 "Begrüße ihn kurz und mach nahtlos dort weiter, wo ihr aufgehört habt."
                 + (f"\n\nBisheriger Verlauf:\n{talk}" if talk else ""))
        try:
            c = await phone.place("", brief)
        except CallError as e:
            return JSONResponse({"detail": str(e)}, status_code=400)
        return {"ok": True, "call": c.id}

    for d in ("css", "fonts", "icons", "live"):  # only what the page needs
        app.mount(f"/static/{d}", _NoCache(directory=front / d), name=f"static-{d}")

    @app.websocket("/live")
    async def live_ws(ws: WebSocket):
        if not web.check_ticket(ws.query_params.get("ticket", ""), s.voice_secret):
            await ws.close(code=1008)
            return
        if len(live) >= 2:
            await ws.close(code=1013)
            return
        await ws.accept()
        resume = ws.query_params.get("resume", "")
        mode = ws.query_params.get("mode")  # "tasks" = Sprechen in der Tasks-App, "speaker" = Lautsprecher (ida-speaker)
        mode = mode if mode in ("tasks", "speaker") else ""
        speaker = web.take_extra(ws.query_params.get("ticket", "")) if mode == "speaker" else None
        await web.run(ws, s, ida=phone.ida, connect=connect, active=live, resume=resume if re.fullmatch(r"[\w-]{1,24}", resume) else "", mode=mode,
                      speaker=speaker)

    return app


app = create_app()
