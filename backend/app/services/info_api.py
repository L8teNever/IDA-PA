"""IDA Info intern (INFO_URL + INFO_IDA_TOKEN, siehe docs/INFO.md): Handy-Daten – aktueller Stand, Zeitleiste, Verlauf, Bereiche.
Die info_*-Tools (services/mcp/info_tools.py) gehen hier durch; dazu der kurze Satz im Kontext von Ida. Leer = aus.
"""
import time

import httpx

from ..config import get_settings
from .errors import Invalid, NotFound

_line: dict = {"at": 0.0, "text": ""}


def enabled() -> bool:
    return bool(get_settings().info_url.strip())


async def request(method: str, path: str, *, timeout: float = 20, **kw) -> dict:
    s = get_settings()
    if not enabled():
        raise Invalid("IDA Info ist nicht eingerichtet (INFO_URL)")
    headers = {"authorization": f"Bearer {s.info_ida_token}"} if s.info_ida_token else {}
    try:
        async with httpx.AsyncClient(timeout=timeout, headers=headers) as c:
            r = await c.request(method, s.info_url.rstrip("/") + "/api/v1" + path, **kw)
    except httpx.HTTPError as e:
        raise Invalid(f"IDA Info nicht erreichbar: {e}") from e
    try:
        data = r.json()
    except ValueError:
        data = {"detail": r.text[:300]}
    if r.status_code == 404:
        raise NotFound(str(data.get("detail") or "Nicht gefunden"))
    if r.status_code >= 400:
        raise Invalid(str(data.get("detail") or f"Info antwortet {r.status_code}"))
    return data


async def context_line() -> str:
    """„Handy (vor 4 Min): in Schule seit 07:52 · ist ruhig seit 07:55 · Akku 63 %“ – höchstens jede Minute neu gefragt,
    höchstens 1,5 s Wartezeit; ohne Info oder ohne Handy leer."""
    if not enabled():
        return ""
    if time.monotonic() - _line["at"] < 60:
        return _line["text"]
    text = ""
    try:
        d = await request("GET", "/now", timeout=1.5)
        if d.get("satz"):
            text = f"Handy laut IDA Info (info_aktuell für mehr): {d['satz']}"
    except Exception:  # noqa: BLE001 – der Satz ist nur eine Beigabe
        text = _line["text"] if time.monotonic() - _line["at"] < 900 else ""
    _line.update(at=time.monotonic(), text=text)
    return text
