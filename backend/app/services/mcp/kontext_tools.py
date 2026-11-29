"""kontext_link_*-Tools des internen MCP: Ida legt Kontext-Links an (z. B. für einen Termin), listet, ändert und löscht sie.
Ein Kontext-Link öffnet einen Chat, der alles zum Thema weiß – getippt und per Live-Gespräch (siehe services/context_links.py)."""
from ...db import session_scope
from .. import context_links as svc
from ..errors import Invalid, NotFound

MAIN = "main"
E = {"type": "string"}
ABLAUF = {**E, "description": "Wann der Link abläuft: weglassen = 30 Tage ab jetzt (Standard). „nie“ nur, wenn Simon sagt, er soll nicht ablaufen; "
                              "ein Datum JJJJ-MM-TT, wenn er „bis …“ sagt; oder eine Anzahl Tage."}


def spec() -> list[tuple[str, str, str, dict]]:
    obj = lambda props, req=(): {"type": "object", "properties": props, **({"required": list(req)} if req else {})}  # noqa: E731
    return [
        (MAIN, "kontext_link_erstellen", "Legt einen Kontext-Link an: Wer ihn öffnet, landet in einem Chat mit dir, in dem du schon alles zum Thema weißt "
                                         "(auch im Live-Gespräch aus diesem Chat). Gedacht z. B. für Termine: alle Infos in kontext schreiben (Was, Wann, Wo, "
                                         "Wer, Vorbereitung, Links, offene Fragen), termin = ID des Termins im IDA Kalender (dann kennt der Chat immer dessen "
                                         "aktuellen Stand). Danach die url in den Termin schreiben (calendar_event_update, Feld url). Läuft standardmäßig nach 30 Tagen ab.",
         obj({"titel": {**E, "description": "kurz, z. B. „Zahnarzt 12.12.“"},
              "kontext": {**E, "description": f"alles, was du in dem Chat wissen sollst (höchstens {svc.MAX_CONTEXT} Zeichen)"},
              "termin": {**E, "description": "optional: ID des Termins im IDA Kalender"},
              "ablauf": ABLAUF}, ("titel", "kontext"))),
        (MAIN, "kontext_links_liste", "Alle Kontext-Links mit url, Ablauf und ob sie schon geöffnet wurden (auch abgelaufene).", obj({})),
        (MAIN, "kontext_link_aendern", "Ändert einen Kontext-Link (id aus kontext_links_liste): Titel, Kontext, Termin oder Ablauf (z. B. verlängern). "
                                       "Der Chat dahinter weiß das ab seiner nächsten Antwort.",
         obj({"id": E, "titel": E, "kontext": E, "termin": E, "ablauf": ABLAUF}, ("id",))),
        (MAIN, "kontext_link_loeschen", "Löscht einen Kontext-Link: er öffnet dann nichts mehr. Der Chat dahinter bleibt.", obj({"id": E}, ("id",))),
    ]


def _short(x: dict, full: bool = False) -> dict:
    out = {k: x[k] for k in ("id", "titel", "url", "ablauf", "abgelaufen", "geoeffnet", "termin") if x.get(k) not in (None, "")}
    out.setdefault("ablauf", "nie")
    if full:
        out["kontext"] = x["kontext"][:300]
    return out


async def call(db, me, name: str, a: dict) -> dict:
    try:
        async with session_scope() as s:   # eigene Sitzung: das Ergebnis ist sofort gespeichert (der Link soll gleich gehen)
            return await _run(s, me, name, a)
    except (Invalid, NotFound) as e:
        return {"error": str(e)}


async def _run(db, me, name: str, a: dict) -> dict:
    if name == "kontext_link_erstellen":
        link = await svc.create(db, title=a.get("titel") or "", context=a.get("kontext") or "", event_id=a.get("termin"), expires=a.get("ablauf"),
                                by=me.agent_id)
        return {"ok": True, "link": _short(svc.info(link)),
                "hinweis": "Bei einem Termin die url jetzt mit calendar_event_update in dessen Feld url schreiben."}
    if name == "kontext_links_liste":
        links = [svc.info(x) for x in await svc.all_links(db)]
        return {"anzahl": len(links), "links": [_short(x, True) for x in links[:60]]}
    if name == "kontext_link_aendern":
        link = await svc.update(db, str(a.get("id") or ""), {"titel": a.get("titel"), "kontext": a.get("kontext"), "termin": a.get("termin"),
                                                             "ablauf": a.get("ablauf")})
        return {"ok": True, "link": _short(svc.info(link))}
    if name == "kontext_link_loeschen":
        link = await svc.delete(db, str(a.get("id") or ""))
        return {"ok": True, "geloescht": link.title}
    return {"error": f"Unbekanntes Tool: {name}"}
