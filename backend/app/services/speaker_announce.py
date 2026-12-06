"""IDA meldet sich von sich aus über einen Lautsprecher (ida-speaker) – aber nur dort, wo der Nutzer wirklich ist.

Ablauf: Handy-Position von IDA Info (/now) → Räume des Lautsprecher-Servers (SPEAKER_URL, /api/state) → Raum wählen
(verbunden, frei, mit Standort, Handy im Umkreis) → POST /api/rooms/{id}/announce. Ist das Handy nirgends in der Nähe,
sein Standort zu alt oder kein Raum frei, wird NICHTS gesagt; der Aufrufer bekommt den Grund und kann ausweichen (Nachricht, Anruf).
"""
import math

import httpx

from ..config import get_settings
from . import info_api
from .errors import Invalid

MAX_AGE_S = 15 * 60  # älter als das: erst das Handy fragen, sonst nichts sagen
SAME_PLACE_M = 25  # Räume so nah beieinander (GPS trennt keine Zimmer): der zuletzt benutzte gewinnt


def distance_m(lat1: float, lon1: float, lat2: float, lon2: float) -> float:
    """Luftlinie in Metern (Haversine)."""
    p1, p2 = math.radians(lat1), math.radians(lat2)
    a = math.sin((p2 - p1) / 2) ** 2 + math.cos(p1) * math.cos(p2) * math.sin(math.radians(lon2 - lon1) / 2) ** 2
    return 2 * 6_371_000 * math.asin(math.sqrt(a))


def has_location(room: dict) -> bool:
    lat, lon = room.get("lat"), room.get("lon")
    return isinstance(lat, (int, float)) and isinstance(lon, (int, float)) and not (lat == 0 and lon == 0)


def pick_room(pos: dict | None, age_s: float | None, rooms: list[dict], want: str = "") -> tuple[dict | None, str, float]:
    """Der Raum, in dem der Nutzer nach seinem Handy ist → (Raum, Grund wenn keiner, Abstand in m).
    `want` (Name oder id) beschränkt auf einen Raum. Nur verbundene, freie Räume mit Standort kommen infrage."""
    if not pos or pos.get("lat") is None or pos.get("lon") is None:
        return None, "Der Handy-Standort ist unbekannt", 0
    if age_s is None or age_s > MAX_AGE_S:
        return None, "Der Handy-Standort ist zu alt", 0
    acc = min(float(pos.get("acc") or 0), 50.0)  # eine schlechte Genauigkeit macht den Umkreis nicht beliebig groß
    located = [r for r in rooms if has_location(r)]
    if want:
        located = [r for r in located if want.lower() in (str(r.get("id", "")).lower(), str(r.get("name", "")).lower())]
    if not located:
        return None, "Kein Lautsprecher hat einen eingetragenen Standort", 0
    near = []
    for r in located:
        d = distance_m(pos["lat"], pos["lon"], r["lat"], r["lon"])
        if d <= float(r.get("radius_m") or 150) + acc:
            near.append((d, r))
    if not near:
        return None, "Das Handy ist bei keinem Lautsprecher", 0
    free = [(d, r) for d, r in near if r.get("connected") and r.get("state") == "idle"]
    if not free:
        return None, "Der Lautsprecher in der Nähe ist nicht verbunden, belegt oder stumm", min(d for d, _ in near)
    nearest = min(d for d, _ in free)
    same = [(d, r) for d, r in free if d <= nearest + SAME_PLACE_M]
    d, room = max(same, key=lambda x: (x[1].get("last_call_at") or 0, -x[0]))
    return room, "", d


async def _state() -> list[dict]:
    base = get_settings().speaker_url.rstrip("/")
    if not base:
        raise Invalid("Lautsprecher-Server ist nicht eingerichtet (SPEAKER_URL)")
    try:
        async with httpx.AsyncClient(timeout=10) as c:
            r = await c.get(f"{base}/api/state")
        r.raise_for_status()
        return list(r.json().get("rooms") or [])
    except (httpx.HTTPError, ValueError) as e:
        raise Invalid(f"Lautsprecher-Server nicht erreichbar: {e}") from e


async def announce(text: str, room: str = "") -> dict:
    """Sagt `text` im Raum, in dem der Nutzer ist. → {"ok": True, "raum": …} oder {"ok": False, "grund": …} (dann nichts gesagt)."""
    text = (text or "").strip()
    if not text:
        return {"ok": False, "grund": "Kein Text"}
    try:
        now = await info_api.request("GET", "/now")
        if now.get("alter_sec") is None or now["alter_sec"] > MAX_AGE_S:  # alt: das Handy einmal wecken (grob wie bei Routinen: schont den Akku, höchstens 30 s)
            r = await info_api.request("POST", "/request", json={"level": "grob", "by": "lautsprecher"}, timeout=40)
            now = r.get("now") or now
        rooms = await _state()
    except Invalid as e:
        return {"ok": False, "grund": str(e)}
    chosen, why, dist = pick_room(now.get("pos"), now.get("alter_sec"), rooms, room)
    if not chosen:
        return {"ok": False, "grund": why}
    base = get_settings().speaker_url.rstrip("/")
    try:
        async with httpx.AsyncClient(timeout=15) as c:
            r = await c.post(f"{base}/api/rooms/{chosen['id']}/announce", json={"text": text[:800]})
    except httpx.HTTPError as e:
        return {"ok": False, "grund": f"Lautsprecher-Server nicht erreichbar: {e}"}
    if r.status_code >= 400:
        try:
            msg = r.json().get("error") or r.text
        except ValueError:
            msg = r.text
        return {"ok": False, "grund": msg or f"Fehler {r.status_code}"}
    return {"ok": True, "raum": chosen.get("name") or chosen["id"], "abstand_m": round(dist)}
