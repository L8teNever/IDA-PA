"""Auslöser „info“ für Routinen: IDA Info meldet jeden Wechsel am Handy sofort (POST /api/v1/ext/info, siehe api/info.py),
hier wird ohne KI entschieden, welche Routinen starten. Siehe docs/INFO.md → „Auslöser für Routinen“.

trigger = {"type": "info", "event": "zone_enter", "zone": "Schule", "activity": "", "from_activity": "", "in_zone": "",
           "below": 20, "cooldown_sec": 600, "every_sec": 0, "state": {}, "last_fired": …, "last_note": …}
"""
from datetime import datetime

from .errors import Invalid

EVENTS = {
    "zone_enter": "Bereich betreten",
    "zone_leave": "Bereich verlassen",
    "activity": "Aktivität wechselt",
    "charging_on": "Laden beginnt",
    "charging_off": "Laden endet",
    "battery_below": "Akku fällt unter",
    "any": "jeder Wechsel",
}
ACTIVITIES = {"auto", "fahrrad", "gehen", "laufen", "still", "schlafen"}
_SYN = {"in_vehicle": "auto", "car": "auto", "on_bicycle": "fahrrad", "bicycle": "fahrrad", "walking": "gehen", "on_foot": "gehen",
        "zu fuß": "gehen", "zu fuss": "gehen", "running": "laufen", "joggen": "laufen", "ruhig": "still", "sleeping": "schlafen", "schlaf": "schlafen"}
ACT_TEXT = {"auto": "Autofahrt", "fahrrad": "Fahrrad", "gehen": "zu Fuß", "laufen": "Laufen", "still": "ruhig", "schlafen": "Schlafen"}


def norm_activity(a: str) -> str:
    a = str(a or "").strip().lower()
    return _SYN.get(a, a)


def validate(t: dict) -> dict:
    ev = str(t.get("event") or "").strip()
    if ev not in EVENTS:
        raise Invalid("Info-Auslöser: event = " + ", ".join(EVENTS))
    out = {"type": "info", "event": ev, "zone": "", "activity": "", "from_activity": "", "in_zone": "", "below": None,
           "cooldown_sec": 600, "every_sec": 0, "state": {}}
    for k in ("zone", "in_zone"):
        v = str(t.get(k) or "").strip()
        if len(v) > 60:
            raise Invalid(f"{k}: höchstens 60 Zeichen")
        out[k] = v
    for k in ("activity", "from_activity"):
        v = norm_activity(t.get(k))
        if v and v not in ACTIVITIES:
            raise Invalid(f"{k}: " + ", ".join(sorted(ACTIVITIES)))
        out[k] = v
    if ev == "battery_below":
        try:
            b = int(t.get("below"))
        except (TypeError, ValueError) as e:
            raise Invalid("Akku-Auslöser: below = Prozent (1–99)") from e
        if not 1 <= b <= 99:
            raise Invalid("Akku-Auslöser: below = Prozent (1–99)")
        out["below"] = b
    try:
        cd = int(t.get("cooldown_sec") if t.get("cooldown_sec") is not None else 600)
    except (TypeError, ValueError) as e:
        raise Invalid("cooldown_sec: Sekunden") from e
    if not 0 <= cd <= 7 * 86400:
        raise Invalid("cooldown_sec: 0 bis 7 Tage")
    out["cooldown_sec"] = cd
    return out


def describe(t: dict) -> str:
    ev = t.get("event")
    s = EVENTS.get(ev, ev or "?")
    if ev in ("zone_enter", "zone_leave"):
        s += f" „{t['zone']}“" if t.get("zone") else " (jeder)"
    if ev == "activity":
        s = f"Aktivität wechselt zu {ACT_TEXT.get(t.get('activity'), t.get('activity'))}" if t.get("activity") else "Aktivität wechselt"
        if t.get("from_activity"):
            s += f" (von {ACT_TEXT.get(t['from_activity'], t['from_activity'])})"
    if ev == "battery_below":
        s += f" {t.get('below')} %"
    if t.get("in_zone"):
        s += f", nur in „{t['in_zone']}“"
    return "IDA Info: " + s


def _zone_hit(want: str, c: dict) -> bool:
    if not want:
        return True
    w = want.strip().lower()
    return w in (str(c.get("zone_id") or "").lower(), str(c.get("zone_name") or "").lower())


def _int(v) -> int | None:
    try:
        return int(str(v))
    except (TypeError, ValueError):
        return None


def match(t: dict, change: dict) -> str | None:
    """Passt ein einzelner Wechsel? → kurze Beschreibung oder None."""
    ev, key = t.get("event"), change.get("key")
    old, new = change.get("old"), change.get("new")
    if ev == "zone_enter" and key == "zone_enter" and _zone_hit(t.get("zone", ""), change):
        return f"Bereich „{change.get('zone_name') or change.get('zone_id')}“ betreten"
    if ev == "zone_leave" and key == "zone_leave" and _zone_hit(t.get("zone", ""), change):
        return f"Bereich „{change.get('zone_name') or change.get('zone_id')}“ verlassen"
    if ev == "activity" and key == "activity":
        if t.get("activity") and new != t["activity"]:
            return None
        if t.get("from_activity") and old != t["from_activity"]:
            return None
        return f"Aktivität: {ACT_TEXT.get(old, old or '?')} → {ACT_TEXT.get(new, new or '?')}"
    if ev == "charging_on" and key == "charging" and new == "on":
        return "Laden beginnt"
    if ev == "charging_off" and key == "charging" and new == "off" and old == "on":
        return "Laden endet"
    if ev == "battery_below" and key == "battery":
        o, n, b = _int(old), _int(new), t.get("below")
        if n is not None and b is not None and n < b and (o is None or o >= b):
            return f"Akku unter {b} % ({n} %)"
    if ev == "any":
        if key in ("zone_enter", "zone_leave"):
            return f"{'betreten' if key == 'zone_enter' else 'verlassen'}: {change.get('zone_name')}"
        return f"{key}: {old} → {new}"
    return None


def in_zone(t: dict, now: dict) -> bool:
    want = str(t.get("in_zone") or "").strip().lower()
    if not want:
        return True
    return any(want in (str(z.get("id") or "").lower(), str(z.get("name") or "").lower()) for z in now.get("zones") or [])


def evaluate(t: dict, payload: dict, now_utc: datetime) -> tuple[bool, str, str]:
    """→ (feuern, Notiz, Kontext für die Routine)"""
    hits = [h for c in payload.get("changes") or [] if (h := match(t, c))]
    if not hits:
        return False, "", ""
    now = payload.get("now") or {}
    if not in_zone(t, now):
        return False, f"{hits[0]} – aber nicht in „{t['in_zone']}“", ""
    last = t.get("last_fired")
    if last:
        try:
            ago = (now_utc - datetime.fromisoformat(last)).total_seconds()
            if ago < int(t.get("cooldown_sec") or 0):
                return False, f"{hits[0]} – Pause (zuletzt vor {int(ago // 60)} Min ausgelöst)", ""
        except ValueError:
            pass
    dev = (payload.get("device") or {}).get("name") or "Handy"
    ctx = (f"IDA Info meldet vom {dev}: {'; '.join(hits)}.\n"
           f"Aktueller Stand: {now.get('satz') or '–'}\n"
           "Mehr mit info_aktuell, info_zeitleiste und info_verlauf.")
    return True, "; ".join(hits)[:200], ctx
