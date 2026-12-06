"""Einstellungen → Lautsprecher → SD-Karte für die IDA Station (Raspberry Pi).

Ein Browser darf keine SD-Karte beschreiben. Darum zeigt IDA einen Befehl, den man auf dem eigenen PC im Terminal einfügt:
Er holt das Image von GitHub, lässt die Karte im Terminal wählen und schreibt sie dort (Windows: PowerShell als Administrator,
Linux/macOS: sudo). Das Skript liegt als Release-Datei neben dem Image. Prefix /api/v1/speaker-sd.
"""
import re
import shlex

import httpx
from fastapi import APIRouter

from ..services.errors import Invalid

router = APIRouter(prefix="/api/v1/speaker-sd", tags=["speaker"])

REPO = "L8teNever/ida-speaker"
BASE = f"https://github.com/{REPO}/releases/download/pi-latest"


@router.get("/image")
async def image():
    """Gibt es das Image schon (Release pi-latest)?"""
    try:
        async with httpx.AsyncClient(timeout=20, headers={"user-agent": "ida"}) as c:
            r = await c.get(f"https://api.github.com/repos/{REPO}/releases/tags/pi-latest")
    except httpx.HTTPError as e:
        raise Invalid(f"GitHub nicht erreichbar: {e}") from e
    if r.status_code == 404:
        raise Invalid("Es gibt noch kein Image (Release pi-latest). Die CI baut es nach dem Push von pi/.")
    r.raise_for_status()
    rel = r.json()
    a = next((x for x in rel.get("assets", []) if x["name"] == "ida-station.img.gz"), None)
    if not a:
        raise Invalid("Das Release pi-latest enthält noch kein ida-station.img.gz.")
    return {"size": a["size"], "date": a.get("updated_at") or rel.get("published_at")}


@router.get("/command")
async def command(ssid: str = "", host: str = "ida-station", room: str = "", country: str = "DE"):
    """Befehle zum Einfügen im Terminal. Das WLAN-Passwort wird nie in den Befehl gelegt, das Skript fragt danach."""
    if not re.fullmatch(r"[a-zA-Z0-9-]{1,32}", host):
        raise Invalid("Gerätename: nur Buchstaben, Zahlen und Bindestrich")
    if not re.fullmatch(r"[A-Za-z]{2}", country):
        raise Invalid("Ländercode: zwei Buchstaben, z. B. DE")
    if any(c in v for v in (ssid, room) for c in "\r\n\0"):
        raise Invalid("Ungültige Zeichen")
    ps = lambda v: "'" + v.replace("'", "''") + "'"       # PowerShell: einfache Anführungszeichen
    args_ps = f"-HostName {ps(host)} -Country {ps(country.upper())}" + (f" -Ssid {ps(ssid)}" if ssid else "") + (f" -Room {ps(room)}" if room else "")
    args_sh = f"--host {shlex.quote(host)} --country {shlex.quote(country.upper())}" + (f" --ssid {shlex.quote(ssid)}" if ssid else "") + (f" --room {shlex.quote(room)}" if room else "")
    return {
        "windows": f"& ([scriptblock]::Create((irm {BASE}/flash-sd.ps1))) {args_ps}",
        "unix": f"curl -fsSL {BASE}/flash-sd.sh | sudo bash -s -- {args_sh}",
    }
