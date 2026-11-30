"""info_*-Tools: Simons Handy über IDA Info (siehe services/info_api.py, docs/INFO.md) – wo er ist, was er macht, Zeitleiste,
Verlauf und Bereiche (Zonen für Auslöser).

Wer darf: Ida (Haupt-Agent, auch in ihren Routinen) und die Stimme (Stella). Nicht in Code-Threads – Standortdaten sind privat.
`frisch` weckt das Handy per stiller Push-Nachricht; in Routinen (nicht interaktiv) fragt Info immer nur „grob“ (Akku-Bremse).
"""
from ...config import get_settings
from .. import info_api
from ..errors import Invalid, NotFound

INFO = "info"
E = {"type": "string"}
NUM = {"type": "number"}


def enabled() -> bool:
    return info_api.enabled()


def allowed(me) -> bool:
    if me.code:
        return False
    return me.is_main or me.agent_id == get_settings().voice_agent


def spec() -> list[tuple[str, str, str, dict]]:
    obj = lambda props, req=(): {"type": "object", "properties": props, **({"required": list(req)} if req else {})}  # noqa: E731
    day = {**E, "description": "Tag: heute, gestern, vorgestern, JJJJ-MM-TT oder TT.MM."}
    when = {**E, "description": "Zeitpunkt: JJJJ-MM-TTTHH:MM (Ortszeit), JJJJ-MM-TT oder heute/gestern"}
    dev = {**E, "description": "optional: Gerät (Name oder id); Standard = das zuletzt aktive Handy"}
    zone_props = {
        "name": {**E, "description": "z. B. „Schule“, „Zuhause Aalen“"},
        "adresse": {**E, "description": "Ort, Stadtteil oder Gebäudename (lokale Ortsliste, keine Straßen/Hausnummern) – statt lat/lon"},
        "lat": NUM, "lon": NUM,
        "radius_m": {"type": "number", "minimum": 10, "maximum": 50000, "description": "Kreis-Radius in Metern (Standard 100; Gebäude 80–150, Stadtteil 500–1500)"},
        "punkte": {"type": "array", "items": {"type": "array", "items": NUM, "minItems": 2, "maxItems": 2},
                   "description": "statt Kreis: Fläche als [[lat, lon], …] (mind. 3 Ecken)"},
        "farbe": {**E, "description": "optional, z. B. #81c995"},
    }
    return [
        (INFO, "info_aktuell", "Simons Handy jetzt (IDA Info): Ort/Bereich, Aktivität (Auto, Fahrrad, zu Fuß, ruhig, schläft), Akku, Laden, Bildschirm, WLAN – "
                               "mit Alter der Daten. frisch=true weckt das Handy (stille Push-Nachricht, bis 30 s), wenn die Daten älter als 2 Min sind. "
                               "stufe: grob (Standard, kostet praktisch keinen Akku), normal (WLAN/Funkmasten), genau (GPS, höchstens alle 10 Min – "
                               "nur wenn es wirklich auf den genauen Ort ankommt).",
         obj({"frisch": {"type": "boolean"}, "stufe": {"type": "string", "enum": ["grob", "normal", "genau"]}, "geraet": dev})),
        (INFO, "info_zeitleiste", "Zeitleiste von Simons Handy: Aufenthalte (Ort/Bereich, von–bis) und Wege (Auto/Fahrrad/zu Fuß, von → nach, km, Dauer). "
                                  "Für „wo war ich gestern?“, „wann bin ich heute losgefahren?“. Ein Tag (tag) oder Zeitraum (von/bis).",
         obj({"tag": day, "von": when, "bis": when, "geraet": dev})),
        (INFO, "info_verlauf", "Zustandswechsel von Simons Handy (wie die Verlaufsansicht von Home Assistant): wann sich Aktivität, Bereich, Akku, Laden, "
                               "Bildschirm, WLAN, Bluetooth geändert haben. Standard: letzte 24 Stunden, alle Werte.",
         obj({"werte": {"type": "array", "items": E, "description": "z. B. [\"activity\", \"zone\"]; leer = alle (activity, zone, battery, charging, screen, wifi, bt …)"},
              "tag": day, "von": when, "bis": when, "geraet": dev})),
        (INFO, "info_bereiche_liste", "Listet die Bereiche (Zonen) in IDA Info: Name, Kreis (Mitte, Radius) oder Fläche. Bereiche bestimmen Ortsnamen in der "
                                      "Zeitleiste und die Auslöser „Bereich betreten/verlassen“ von Routinen.", obj({})),
        (INFO, "info_bereich_erstellen", "Legt einen Bereich in IDA Info an – per adresse (Ortsname aus der lokalen Liste, keine Straßen) oder lat/lon, als Kreis (radius_m) "
                                         "oder Fläche (punkte). Das Handy bekommt ihn sofort als Android-Zone.",
         obj(zone_props, ("name",))),
        (INFO, "info_bereich_bearbeiten", "Ändert einen Bereich (id oder Name aus info_bereiche_liste): umbenennen, verschieben (adresse oder lat/lon), "
                                          "Radius, Fläche oder Farbe. Nur angegebene Felder ändern sich.",
         obj({"id": {**E, "description": "id oder aktueller Name"}, **zone_props}, ("id",))),
        (INFO, "info_bereich_loeschen", "Löscht einen Bereich (id oder Name). Routinen mit Auslöser auf diesen Bereich lösen danach nicht mehr aus.",
         obj({"id": E}, ("id",))),
    ]


def _zone_body(a: dict) -> dict:
    b: dict = {}
    if a.get("name"):
        b["name"] = str(a["name"])
    if a.get("adresse"):
        b["address"] = str(a["adresse"])
    if a.get("lat") is not None or a.get("lon") is not None:
        b["lat"], b["lon"] = a.get("lat"), a.get("lon")
    if a.get("radius_m") is not None:
        b["radius"] = float(a["radius_m"])
        b["kind"] = "circle"
    if a.get("punkte"):
        b["points"] = a["punkte"]
        b["kind"] = "polygon"
    if a.get("farbe"):
        b["color"] = str(a["farbe"])
    return b


def _zone_short(z: dict) -> dict:
    out = {"id": z["id"], "name": z["name"], "art": "fläche" if z.get("kind") == "polygon" else "kreis", "mitte": [round(z["lat"], 6), round(z["lon"], 6)]}
    if z.get("kind") == "polygon":
        out["ecken"] = len(z.get("points") or [])
    else:
        out["radius_m"] = round(z.get("radius") or 0)
    return out


def _range(a: dict) -> dict:
    q = {}
    for k, v in (("tag", "day"), ("von", "from"), ("bis", "to")):
        if a.get(k):
            q[v] = str(a[k])
    return q


async def call(me, name: str, a: dict) -> dict:
    try:
        return await _run(me, name, a)
    except (Invalid, NotFound) as e:
        return {"error": str(e)}


async def _run(me, name: str, a: dict) -> dict:
    dev = {"device": str(a.get("geraet") or "")}
    if name == "info_aktuell":
        if a.get("frisch"):
            by = "ida" if me.interactive else f"routine:{me.agent_id}"
            r = await info_api.request("POST", "/request", json={**dev, "level": a.get("stufe") or "grob", "by": by}, timeout=75)
            out = _now_short(r["now"])
            out["abfrage"] = {"frisch_vom_handy": r.get("fresh") and r.get("woke"), "stufe": r.get("level"), **({"hinweis": r["note"]} if r.get("note") else {})}
            return out
        return _now_short(await info_api.request("GET", "/now", params=dev))
    if name == "info_zeitleiste":
        r = await info_api.request("GET", "/timeline", params={**dev, **(_range(a) or {"day": "heute"})})
        segs = []
        for s in r["segments"]:
            if s["kind"] == "stay":
                segs.append({"art": "aufenthalt", "ort": s.get("ort"), "von": s["von"], "bis": s["bis"], "minuten": s["minuten"]})
            else:
                segs.append({"art": "weg", "mit": s.get("aktivitaet"), "von_ort": s.get("von_ort"), "nach_ort": s.get("nach_ort"),
                             "von": s["von"], "bis": s["bis"], "minuten": s["minuten"], "km": s.get("km")})
        return {"abschnitte": segs} if segs else {"abschnitte": [], "hinweis": "Keine Daten in dem Zeitraum"}
    if name == "info_verlauf":
        q = {**dev, **_range(a)}
        werte = a.get("werte") or []
        if isinstance(werte, str):
            werte = [w.strip() for w in werte.split(",")]
        if werte:
            q["keys"] = ",".join(str(w) for w in werte)
        r = await info_api.request("GET", "/history", params=q)
        out = {}
        for k, rows in r["series"].items():
            out[k] = [{"zeit": x["zeit"], "wert": x["label"]} for x in rows][-200:]
        return {"verlauf": out, "verfuegbar": r.get("keys")}
    if name == "info_bereiche_liste":
        r = await info_api.request("GET", "/zones")
        return {"bereiche": [_zone_short(z) for z in r["zones"]]}
    if name == "info_bereich_erstellen":
        body = _zone_body(a)
        if not ({"lat", "address", "points"} & body.keys()):
            raise Invalid("Ort fehlt: adresse, lat+lon oder punkte")
        r = await info_api.request("POST", "/zones", json=body)
        return {"ok": True, "bereich": _zone_short(r["zone"])}
    if name == "info_bereich_bearbeiten":
        from urllib.parse import quote
        r = await info_api.request("PATCH", f"/zones/{quote(str(a.get('id') or ''), safe='')}", json=_zone_body(a))
        return {"ok": True, "bereich": _zone_short(r["zone"])}
    if name == "info_bereich_loeschen":
        from urllib.parse import quote
        r = await info_api.request("DELETE", f"/zones/{quote(str(a.get('id') or ''), safe='')}")
        return {"ok": True, "geloescht": r.get("deleted")}
    return {"error": f"Unbekanntes Tool: {name}"}


def _now_short(n: dict) -> dict:
    st = n.get("states") or {}
    out = {"satz": n.get("satz"), "geraet": n["device"]["name"], "ort": n.get("place"), "bereiche": [z["name"] for z in n.get("zones") or []],
           "daten_alter_sek": n.get("alter_sec")}
    pos = n.get("pos") or {}
    if pos.get("lat") is not None:
        out["position"] = {"lat": round(pos["lat"], 6), "lon": round(pos["lon"], 6), "genauigkeit_m": round(pos.get("acc") or 0)}
    out["zustaende"] = {k: v["v"] for k, v in st.items()}
    return out
