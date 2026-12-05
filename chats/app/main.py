"""IDA Chats: deine Beeper-Chats im IDA-Stil – eigene App mit eigener PWA (docs/CHATS.md). Chats liegen in Beeper; chats.db merkt sich nur gesehene Nachrichten (store.py)."""
import asyncio
import hashlib
import html
import logging
import re
from contextlib import asynccontextmanager
from pathlib import Path

from fastapi import FastAPI
from fastapi.responses import HTMLResponse, JSONResponse
from fastapi.staticfiles import StaticFiles

from . import api, birthdays, communities, compact, export, ida, igstories, keep, live, mailcodes, org, push, schedule, smartcopy, stats, stt, untis, whatsapp
from .config import get_settings

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")
logging.getLogger("httpx").setLevel(logging.WARNING)
log = logging.getLogger("chats")


class Static(StaticFiles):
    def __init__(self, *, cache: str = "no-cache", **kw):
        super().__init__(**kw)
        self.cache = cache

    async def get_response(self, path, scope):
        resp = await super().get_response(path, scope)
        resp.headers["cache-control"] = self.cache if resp.status_code == 200 else "no-cache"
        return resp


def frontend_version(*dirs: Path) -> str:
    h = hashlib.sha1()
    for d in dirs:
        for f in sorted(p for p in d.rglob("*") if p.is_file()):
            h.update(str(f.relative_to(d)).encode())
            h.update(f.read_bytes())
    return h.hexdigest()[:10]


@asynccontextmanager
async def lifespan(app: FastAPI):
    task = asyncio.create_task(live.loop())
    ida_task = asyncio.create_task(ida.loop())   # Idas Benachrichtigungen (Chat „Ida“)
    untis_task = asyncio.create_task(untis.loop())   # neue WebUntis-Nachrichten
    sched_task = asyncio.create_task(schedule.loop())   # „Später senden“: Geplantes zur Zeit abschicken
    mail_task = asyncio.create_task(mailcodes.loop())   # Codes aus Mails (nur wenn eingeschaltet und die App offen ist)
    stats_task = asyncio.create_task(stats.startup_loop()) if get_settings().archive_poll_s > 0 else None
    ig_task = asyncio.create_task(igstories.loop()) if get_settings().igstories_url else None   # Instagram-Storys im Chat
    wa_task = asyncio.create_task(whatsapp.loop()) if get_settings().whatsapp_url else None   # WhatsApp-Status und „online“
    wa_typing = asyncio.create_task(whatsapp.typing_loop()) if get_settings().whatsapp_url else None   # „schreibt …“ live
    compact_task = asyncio.create_task(compact.loop())   # gleiche Dateien nur einmal, nachts die Datenbank verkleinern
    log.info("Chats bereit")
    yield
    compact_task.cancel()
    if wa_task:
        wa_task.cancel()
    if wa_typing:
        wa_typing.cancel()
    task.cancel()
    ida_task.cancel()
    untis_task.cancel()
    sched_task.cancel()
    mail_task.cancel()
    if stats_task:
        stats_task.cancel()
    if ig_task:
        ig_task.cancel()
    if api._beeper:
        await api._beeper.close()


# POSTs, die nur etwas ausrechnen und nichts an Chats ändern – sie lassen die gemerkte Chatliste stehen (api.list_dirty)
READ_ONLY = re.compile(r"^/api/v1/(clientlog|korrektur|korrektur/stil|korrektur/antwort|smartcopy|fcm/test|export|ui|bg/image|chats/[^/]+/(name|stats/(sync|enabled)))$")


def create_app() -> FastAPI:
    s = get_settings()
    app = FastAPI(title="IDA Chats", version="1.0", lifespan=lifespan, docs_url="/api/docs", openapi_url="/api/openapi.json")

    @app.middleware("http")
    async def fresh_list(request, call_next):
        """Jede Änderung über die App (Senden, Lesen, Archivieren, Anpinnen, Zusammenführen …): beim nächsten Abruf die Liste frisch bauen.
        Vorher und nachher – ein Abruf, der währenddessen baut, gilt so nicht als frisch."""
        change = request.method not in ("GET", "HEAD", "OPTIONS") and request.url.path.startswith("/api/") and not READ_ONLY.match(request.url.path)
        if change:
            api.list_dirty()
        try:
            return await call_next(request)
        finally:
            if change:
                api.list_dirty()
    app.include_router(ida.router)   # vor api: /chats/ida/… ist der Chat mit Ida, nicht Beeper
    app.include_router(untis.router)   # vor api: /chats/untis:…/… sind WebUntis-Nachrichten
    app.include_router(keep.router)   # vor api: /chats/kept:…/… sind gesicherte Chats
    app.include_router(igstories.router)
    app.include_router(whatsapp.router)
    app.include_router(birthdays.router)
    app.include_router(communities.router)
    app.include_router(api.router)
    app.include_router(stats.router)
    app.include_router(schedule.router)
    app.include_router(stt.router)
    app.include_router(smartcopy.router)
    app.include_router(mailcodes.router)
    app.include_router(push.router)
    app.include_router(org.router)
    app.include_router(export.router)

    front = s.frontend_dir
    own, css, fonts, js = front / "chats", front / "css", front / "fonts", front / "js" / "ui"
    if not own.exists():
        return app
    version = frontend_version(own, css, fonts, js)
    imm = "public, max-age=31536000, immutable"
    # alles unter /s/<version>/: ändert sich eine Datei, ändert sich die Adresse – kein Cache liefert Altes
    app.mount(f"/s/{version}/shared/css", Static(directory=css, cache=imm), name="shared-css")
    app.mount(f"/s/{version}/shared/fonts", Static(directory=fonts, cache=imm), name="shared-fonts")
    app.mount(f"/s/{version}/shared/js", Static(directory=js, cache=imm), name="shared-js")
    app.mount(f"/s/{version}", Static(directory=own, cache=imm), name="assets")
    app.mount("/icons", Static(directory=own / "icons", cache="public, max-age=86400"), name="icons")
    index_html = (own / "index.html").read_text(encoding="utf8").replace('"/static/', f'"/s/{version}/')
    ida_pub = s.ida_public_url.strip().rstrip("/")
    if ida_pub.startswith("https://"):   # Adresse von IDA für Links aus der App (z. B. „Zur Routine“ bei Nachrichten von Agenten)
        index_html = index_html.replace("</head>", f'<meta name="ida-url" content="{html.escape(ida_pub, quote=True)}">\n</head>', 1)
    voice = s.voice_public_url.strip().rstrip("/")
    if voice.startswith("https://"):   # Mikrofon-Knopf: öffnet die Live-App und startet das Gespräch
        index_html = index_html.replace('id="voicebtn" hidden', f'id="voicebtn" href="{html.escape(voice, quote=True)}/?start=1"')

    @app.get("/version", include_in_schema=False)
    async def frontend_ver():   # offene Tabs fragen das beim Zurückholen ab und laden sich nach einem Update neu
        return JSONResponse({"v": version}, headers={"cache-control": "no-store"})

    @app.get("/manifest.webmanifest", include_in_schema=False)
    async def manifest():
        icon, rev = "/icons", "?v=1"
        return JSONResponse({
            "id": "/chats-app", "name": "IDA Chats", "short_name": "Chats", "description": "Deine Chats aus Beeper im IDA-Stil",
            "lang": "de", "start_url": "/", "scope": "/", "display": "standalone",
            "background_color": "#000000", "theme_color": "#000000", "categories": ["productivity"],
            "icons": [
                {"src": f"{icon}/icon-192.png{rev}", "sizes": "192x192", "type": "image/png", "purpose": "any"},
                {"src": f"{icon}/icon-512.png{rev}", "sizes": "512x512", "type": "image/png", "purpose": "any"},
                {"src": f"{icon}/maskable-192.png{rev}", "sizes": "192x192", "type": "image/png", "purpose": "maskable"},
                {"src": f"{icon}/maskable-512.png{rev}", "sizes": "512x512", "type": "image/png", "purpose": "maskable"},
            ],
        }, media_type="application/manifest+json", headers={"cache-control": "no-cache"})

    @app.get("/sw.js", include_in_schema=False)
    async def service_worker():
        return HTMLResponse((own / "sw.js").read_text(encoding="utf8"), media_type="text/javascript", headers={"cache-control": "no-cache"})

    @app.get("/{path:path}", include_in_schema=False)
    async def spa(path: str):
        if path.startswith(("api/", "s/")):
            return JSONResponse({"detail": "Nicht gefunden"}, status_code=404)
        return HTMLResponse(index_html, headers={"cache-control": "no-store"})

    return app


app = create_app()
