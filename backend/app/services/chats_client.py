"""HTTP-Client zu IDA Chats (Dienst `chats`: Beeper-Chats mit Zusammenführungen, eigenen Namen und gesicherten Sprachnachricht-Texten).

IDA Chats hat keine eigene Anmeldung – davor steht Cloudflare Access, IDA erreicht es nur im internen Docker-Netz (http://chats:8000).
"""
import httpx

from ..config import get_settings
from .errors import Invalid, NotFound


class ChatsOffline(Exception):
    """IDA Chats antwortet nicht (oder Beeper dahinter hakt)."""


def enabled() -> bool:
    return bool(get_settings().chats_url)


async def request(method: str, path: str, *, params: dict | None = None, json=None, timeout: float = 30):
    """→ geparstes JSON. 4xx wird zu Invalid/NotFound (mit der Meldung des Dienstes), alles andere zu ChatsOffline."""
    base = get_settings().chats_url.rstrip("/")
    if not base:
        raise ChatsOffline("IDA Chats ist nicht eingerichtet (CHATS_URL fehlt)")
    try:
        async with httpx.AsyncClient(timeout=timeout) as c:
            r = await c.request(method, f"{base}/api/v1{path}", params=params, json=json)
    except httpx.HTTPError as e:
        raise ChatsOffline("IDA Chats nicht erreichbar") from e
    if r.status_code >= 400:
        try:
            detail = r.json().get("detail") or r.text
        except ValueError:
            detail = r.text
        detail = detail if isinstance(detail, str) else str(detail)
        if r.status_code == 404:
            raise NotFound(detail[:300])
        if r.status_code >= 500:
            raise ChatsOffline(f"IDA Chats: {detail[:300]}")
        raise Invalid(detail[:300])
    return r.json() if r.content else {}
