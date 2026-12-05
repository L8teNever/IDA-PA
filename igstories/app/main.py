"""IDA Instagram-Storys: holt Storys ausgewählter Personen (docs/IGSTORIES.md). Nur im Stack erreichbar (kein Port nach außen);
IDA Chats sagt, wen es beobachten soll, holt neue/geänderte Storys samt Bild/Video und zeigt sie im Chat mit der Person."""
import asyncio
import logging
from contextlib import asynccontextmanager
from pathlib import Path

from fastapi import FastAPI, HTTPException, Query
from fastapi.responses import FileResponse
from pydantic import BaseModel, Field

from . import db
from .config import get_settings
from .engine import engine
from .vpn import VpnError, vpn

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")
log = logging.getLogger("igstories")


@asynccontextmanager
async def lifespan(app: FastAPI):
    db.init(str(Path(get_settings().ig_data) / "igstories.db"))
    if app.state.autostart:
        engine.start()   # eigener Thread; der Login passiert dort erst, wenn jemand beobachtet wird
    yield
    engine.stop()


class Watch(BaseModel):
    users: list[str] = Field(default_factory=list, max_length=200)
    tray: bool | None = None   # Instagram-Liste: ganze Story-Leiste merken (None = unverändert)


class Reply(BaseModel):
    pk: str = Field(pattern=r"^\d{1,30}$")
    user_pk: str = Field(pattern=r"^\d{1,30}$")
    text: str = Field(min_length=1, max_length=2000)
    kind: str = Field("image", pattern=r"^(image|video)$")


class Like(BaseModel):
    pk: str = Field(pattern=r"^\d{1,30}$")
    user_pk: str = Field(pattern=r"^\d{1,30}$")
    on: bool = True


class Seen(BaseModel):
    items: list[Like] = Field(min_length=1, max_length=50)   # je Story pk + user_pk (on wird nicht gebraucht)


class LoginIn(BaseModel):
    sessionid: str = Field("", max_length=400)   # Cookie „sessionid“ aus dem Browser; leer = gemerkte Zugangsdaten bzw. .env
    username: str = Field("", max_length=100)    # Benutzername/E-Mail + Passwort aus IDA Chats: werden gemerkt (account.json)
    password: str = Field("", max_length=200)


class VpnIn(BaseModel):
    conf: str = Field(min_length=20, max_length=20000)   # WireGuard-Profil (.conf), z. B. aus der FRITZ!Box


class Code(BaseModel):
    code: str = Field(min_length=4, max_length=12, pattern=r"^\d+$")


def create_app(autostart: bool = True) -> FastAPI:
    app = FastAPI(title="IDA Instagram-Storys", version="1.0", lifespan=lifespan, docs_url="/api/docs", openapi_url="/api/openapi.json")
    app.state.autostart = autostart

    @app.get("/api/v1/health", include_in_schema=False)
    async def health():
        return {"ok": True, "status": engine.status}

    @app.get("/api/v1/status")
    async def status():
        return engine.view()

    @app.put("/api/v1/watch")
    async def put_watch(body: Watch):
        """Wen beobachten (Instagram-Benutzernamen). Leer = keine Anfragen mehr an Instagram."""
        return {"users": await asyncio.to_thread(engine.set_watch, [u[:40] for u in body.users], body.tray)}

    @app.get("/api/v1/tray")
    async def tray():
        """Wer gerade Storys hat (aus der letzten Story-Leiste), nur mit eingeschalteter Instagram-Liste."""
        return await asyncio.to_thread(engine.tray)

    @app.get("/api/v1/avatar/{pk}")
    async def avatar(pk: str):
        if not pk.isdigit():
            raise HTTPException(400, "Ungültig")
        p = Path(get_settings().ig_data) / "media" / f"av_{pk}.jpg"
        if not p.is_file():
            raise HTTPException(404, "Kein Profilbild")
        return FileResponse(p, media_type="image/jpeg")

    @app.post("/api/v1/user/{user_pk}")
    async def user(user_pk: str):
        """Storys einer Person holen (Antippen in der Instagram-Liste). Neue landen wie immer in /stories."""
        if not user_pk.isdigit() or len(user_pk) > 30:
            raise HTTPException(400, "Ungültig")
        try:
            return await asyncio.to_thread(engine.fetch_user, user_pk)
        except Exception as e:  # noqa: BLE001
            log.warning("Storys von %s: %s", user_pk, e)
            raise HTTPException(502, str(e)[:300] or "Ging nicht") from e

    @app.get("/api/v1/stories")
    async def stories(since: int = Query(0, ge=0)):
        """Neue und geänderte Storys seit der Nummer `since` (ohne Instagram-Adressen; Bild/Video über /media)."""
        items, seq = await asyncio.to_thread(db.changes, since)
        return {"items": items, "seq": seq}

    @app.get("/api/v1/media/{pk}/{kind}")
    async def media(pk: str, kind: str):
        if not pk.isdigit() or kind not in ("image", "video"):
            raise HTTPException(400, "Ungültig")
        p = Path(get_settings().ig_data) / "media" / f"{pk}.{'jpg' if kind == 'image' else 'mp4'}"
        if not p.is_file():
            raise HTTPException(404, "Nicht (mehr) da")
        return FileResponse(p, media_type="image/jpeg" if kind == "image" else "video/mp4")

    @app.post("/api/v1/poll")
    async def poll():
        """Bald einmal nachsehen (höchstens alle 2 Minuten)."""
        return {"ok": engine.poll_soon()}

    @app.post("/api/v1/reply")
    async def reply(body: Reply):
        """Auf eine Story antworten (Direktnachricht an die Person, mit der Story als Bezug – wie in der App)."""
        try:
            return await asyncio.to_thread(engine.reply, body.pk, body.user_pk, body.text.strip(), body.kind)
        except Exception as e:  # noqa: BLE001 – Fehler von Instagram als Text an IDA Chats
            log.warning("Story-Antwort %s: %s", body.pk, e)
            raise HTTPException(502, str(e)[:300] or "Ging nicht") from e

    @app.post("/api/v1/like")
    async def like(body: Like):
        """Story liken (on=true) oder das Like zurücknehmen – wie das Herz in der App."""
        try:
            return await asyncio.to_thread(engine.like, body.pk, body.user_pk, body.on)
        except Exception as e:  # noqa: BLE001
            log.warning("Story-Like %s: %s", body.pk, e)
            raise HTTPException(502, str(e)[:300] or "Ging nicht") from e

    @app.post("/api/v1/seen")
    async def seen(body: Seen):
        """Storys bei Instagram als gesehen markieren – nur auf ausdrücklichen Wunsch (Knopf „Als gesehen markieren“)."""
        try:
            return await asyncio.to_thread(engine.seen, [(i.pk, i.user_pk) for i in body.items])
        except Exception as e:  # noqa: BLE001
            log.warning("Gesehen %s: %s", [i.pk for i in body.items], e)
            raise HTTPException(502, str(e)[:300] or "Ging nicht") from e

    @app.post("/api/v1/challenge")
    async def challenge(body: Code):
        """Bestätigungscode von Instagram (Mail/SMS) eingeben, wenn der Status „bestätigung nötig“ ist."""
        if not engine.challenge_code(body.code):
            raise HTTPException(409, "Gerade wird kein Code erwartet")
        return {"ok": True}

    @app.post("/api/v1/login")
    async def login(body: LoginIn):
        """Von Hand neu anmelden – der einzige Weg zu einem neuen Login (beim Start wird nur die gemerkte Sitzung benutzt)."""
        if bool(body.username.strip()) != bool(body.password):
            raise HTTPException(400, "Benutzername und Passwort angeben")
        if not engine.request_login(body.sessionid, body.username, body.password):
            raise HTTPException(409, "Anmeldung läuft schon")
        return {"ok": True}

    @app.get("/api/v1/vpn")
    async def get_vpn():
        return vpn.view()

    @app.put("/api/v1/vpn")
    async def put_vpn(body: VpnIn):
        """WireGuard-Profil setzen: wird erst getestet (Internet über den Tunnel, andere IP als der Server), dann übernommen.
        Der Inhalt (privater Schlüssel) wird nie geloggt oder zurückgegeben."""
        try:
            view = await asyncio.to_thread(vpn.set, body.conf)
        except VpnError as e:
            log.warning("VPN-Profil abgelehnt: %s", e)
            raise HTTPException(400, str(e)) from None
        await asyncio.to_thread(engine.apply_proxy)
        return view

    @app.delete("/api/v1/vpn")
    async def del_vpn():
        await asyncio.to_thread(vpn.remove)
        await asyncio.to_thread(engine.apply_proxy)
        return vpn.view()

    return app


app = create_app()
