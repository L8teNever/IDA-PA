"""GitHub-Zugang von Health: Health holt Updates und Install-Skript von ida-connect mit EINEM Token und reicht sie an die Geräte weiter.
Die Geräte brauchen so keinen GitHub-Zugang – das Repo kann privat sein. Derselbe Token dient für `docker login ghcr.io` auf den Geräten
Für `docker login ghcr.io` auf den Geräten gibt es einen ZWEITEN Token (github_packages_token, klassisch, nur `read:packages` –
Pakete gehen nicht mit fein abgestuften Token), denn der landet auf den Geräten."""
import re
import time

import httpx

from .config import get_settings

API = "https://api.github.com"
ARCHS = ("x86_64", "aarch64", "armv7", "windows-x86_64")


def asset_name(arch: str) -> str:
    """Dateiname im Release: ida-connect-<arch>, Windows mit .exe."""
    return f"ida-connect-{arch}.exe" if arch.startswith("windows-") else f"ida-connect-{arch}"
_cache: dict = {}


class GithubError(Exception):
    pass


def _headers(accept: str = "application/vnd.github+json", token: str | None = None) -> dict:
    h = {"Accept": accept, "X-GitHub-Api-Version": "2022-11-28", "User-Agent": "ida-health"}
    if t := (get_settings().github_token if token is None else token).strip():
        h["Authorization"] = f"Bearer {t}"
    return h


def _repo() -> str:
    r = get_settings().github_repo.strip()
    if not re.fullmatch(r"[\w.-]+/[\w.-]+", r):
        raise GithubError("GitHub-Repo ungültig (Form: Besitzer/Name)")
    return r


async def _get(client: httpx.AsyncClient, url: str, **kw) -> httpx.Response:
    try:
        r = await client.get(url, **kw)
    except httpx.HTTPError as e:
        raise GithubError(f"GitHub nicht erreichbar: {e}") from e
    if r.status_code in (401, 403, 404):
        raise GithubError(f"GitHub antwortet {r.status_code} – Token fehlt oder hat kein Leserecht auf {_repo()}?")
    if r.status_code >= 400:
        raise GithubError(f"GitHub antwortet {r.status_code}")
    return r


async def latest_release() -> dict:
    """{version, assets: {name: id}} – eine Minute zwischengespeichert."""
    c = _cache.get("rel")
    if c and time.time() - c[0] < 60 and c[2] == (_repo(), get_settings().github_token):
        return c[1]
    async with httpx.AsyncClient(timeout=20) as cl:
        j = (await _get(cl, f"{API}/repos/{_repo()}/releases/latest", headers=_headers())).json()
    m = re.fullmatch(r"v?(\d+\.\d+\.\d+)", str(j.get("tag_name", "")).strip())
    if not m:
        raise GithubError("Unerwarteter Release-Name")
    rel = {"version": m.group(1), "assets": {a["name"]: a["id"] for a in j.get("assets", []) if "name" in a and "id" in a}}
    _cache["rel"] = (time.time(), rel, (_repo(), get_settings().github_token))
    return rel


async def install_script(name: str = "install.sh") -> str:
    if name not in ("install.sh", "install.ps1"):
        raise GithubError("unbekanntes Skript")
    async with httpx.AsyncClient(timeout=20) as cl:
        r = await _get(cl, f"{API}/repos/{_repo()}/contents/{name}", headers=_headers("application/vnd.github.raw"))
    return r.text


async def open_asset(arch: str):
    """Datei des neuesten Releases als (Client, Antwort) zum Durchreichen. Der Aufrufer schließt beides."""
    if arch not in ARCHS:
        raise GithubError("Prozessor wird nicht unterstützt")
    rel = await latest_release()
    aid = rel["assets"].get(asset_name(arch))
    if not aid:
        raise GithubError(f"Release {rel['version']} hat keine Datei für {arch}")
    cl = httpx.AsyncClient(timeout=httpx.Timeout(60, read=120), follow_redirects=True)
    try:
        req = cl.build_request("GET", f"{API}/repos/{_repo()}/releases/assets/{aid}", headers=_headers("application/octet-stream"))
        r = await cl.send(req, stream=True)
        if r.status_code >= 400:
            await r.aclose()
            raise GithubError(f"GitHub antwortet {r.status_code}")
        return cl, r
    except httpx.HTTPError as e:
        await cl.aclose()
        raise GithubError(f"GitHub nicht erreichbar: {e}") from e
    except BaseException:
        await cl.aclose()
        raise


async def whoami(token: str) -> str:
    """GitHub-Benutzername zum Token (für docker login)."""
    async with httpx.AsyncClient(timeout=15) as cl:
        j = (await _get(cl, f"{API}/user", headers=_headers(token=token))).json()
    return str(j.get("login", ""))
