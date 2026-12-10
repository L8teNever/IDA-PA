"""Anmeldung des Browsers an Simons Seiten hinter Cloudflare Access.

IDA hat dafür ein eigenes Service-Token. Welche Seiten es öffnen darf, steht nur bei Cloudflare: jede Access-App mit einer Regel für dieses
Token. Das Token bleibt auf dem Server: IDA holt damit das Anmelde-Cookie der Seite, und nur das bekommt der Browser.

Einrichten oder weitere Seiten freigeben (legt Token und Regeln an, vorhandene Regeln bleiben unberührt):
    python -m app.services.browser.access docs.example.com wiki.example.com
Siehe docs/BROWSER.md.
"""
import asyncio
import json
import os
import sys
import time

import httpx

from ...config import get_settings
from ..errors import Invalid

NAME = "IDA Browser"
API = "https://api.cloudflare.com/client/v4/accounts/{account}/access"
CACHE_S = 300
_transport: httpx.AsyncBaseTransport | None = None  # Tests
_hosts: tuple[float, frozenset[str]] = (0.0, frozenset())


def _file():
    return get_settings().data_dir / "browser-access.json"


def token() -> dict | None:
    try:
        return json.loads(_file().read_text(encoding="utf8"))
    except (OSError, ValueError):
        return None


async def _api(method: str, path: str, body: dict | None = None):
    s = get_settings()
    try:
        async with httpx.AsyncClient(timeout=20, transport=_transport) as c:
            r = await c.request(method, API.format(account=s.cloudflare_account_id.strip()) + path, json=body,
                                headers={"Authorization": f"Bearer {s.cloudflare_api_token.strip()}"})
        data = r.json()
    except (httpx.HTTPError, ValueError) as e:
        raise Invalid("Cloudflare Access ist gerade nicht erreichbar.") from e
    if not data.get("success"):
        raise Invalid(f"Cloudflare Access: {'; '.join(str(e.get('message')) for e in data.get('errors') or []) or r.status_code}")
    return data.get("result")


async def _apps() -> list[dict]:
    out, page = [], 1
    while rows := await _api("GET", f"/apps?per_page=100&page={page}"):
        out += rows
        if len(rows) < 100:
            break
        page += 1
    return [a for a in out if a.get("type") == "self_hosted"]


def _domains(app: dict) -> set[str]:
    """Ganze Hostnamen der App; Einträge mit Pfad oder Platzhalter zählen nicht."""
    return {d.lower() for d in [app.get("domain"), *(app.get("self_hosted_domains") or [])] if d and "/" not in d and "*" not in d}


def _has(app: dict, token_id: str) -> bool:
    return any(p.get("decision") == "non_identity" and any((i.get("service_token") or {}).get("token_id") == token_id for i in p.get("include") or [])
               for p in app.get("policies") or [])


async def hosts() -> frozenset[str]:
    """Seiten, an denen sich der Browser anmelden darf. Fehler bei Cloudflare: der letzte bekannte Stand."""
    global _hosts
    t = token()
    if not t:
        return frozenset()
    if time.monotonic() > _hosts[0]:
        try:
            _hosts = (time.monotonic() + CACHE_S, frozenset(d for a in await _apps() if _has(a, t["id"]) for d in _domains(a)))
        except Invalid:
            _hosts = (time.monotonic() + 30, _hosts[1])
    return _hosts[1]


async def cookie(host: str) -> str:
    """Anmelde-Cookie (CF_Authorization) für diese Seite."""
    t = token() or {}
    try:
        async with httpx.AsyncClient(timeout=20, transport=_transport, follow_redirects=False) as c:
            r = await c.get(f"https://{host}/", headers={"CF-Access-Client-Id": t.get("client_id", ""), "CF-Access-Client-Secret": t.get("client_secret", "")})
    except httpx.HTTPError as e:
        raise Invalid(f"{host} ist gerade nicht erreichbar.") from e
    value = r.cookies.get("CF_Authorization")
    if not value:
        raise Invalid(f"Cloudflare Access lässt IDA nicht auf {host} (HTTP {r.status_code}). Vielleicht ist das Service-Token „{NAME}“ abgelaufen.")
    return value


async def setup(names: list[str]) -> None:
    t = token()
    if not t or not any(x["id"] == t["id"] for x in await _api("GET", "/service_tokens") or []):
        r = await _api("POST", "/service_tokens", {"name": NAME, "duration": "8760h"})
        t = {k: r[k] for k in ("id", "client_id", "client_secret")}
        fd = os.open(_file(), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            json.dump(t, f)
        print("Service-Token angelegt, gültig 1 Jahr")
    apps = await _apps()
    for name in names:
        app = next((a for a in apps if name.lower() in _domains(a)), None)
        if not app:
            print(f"{name}: keine Access-App gefunden")
        elif _has(app, t["id"]):
            print(f"{name}: schon freigegeben")
        else:
            await _api("POST", f"/apps/{app['id']}/policies", {
                "name": NAME, "decision": "non_identity", "include": [{"service_token": {"token_id": t["id"]}}],
                "precedence": max((p.get("precedence") or 0 for p in app.get("policies") or []), default=0) + 1})
            print(f"{name}: freigegeben")


if __name__ == "__main__":
    asyncio.run(setup(sys.argv[1:]))
