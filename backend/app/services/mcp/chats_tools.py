"""chats_*-Tools des internen MCP: Ida liest und schreibt Simons Chats über IDA Chats (siehe docs/CHATS.md, Abschnitt „Ida und IDA Chats“).

Besser als die rohen Beeper-Tools: zusammengeführte Chats (eine Person über WhatsApp, Instagram, Snapchat …) kommen als ein Verlauf,
jede Nachricht trägt ihre App, eigene Namen gelten, und Sprachnachrichten werden auf demselben Weg wie in der App umgewandelt
(Cloudflare oder lokales Whisper, je nach Einstellung) und dort gesichert. Lesen löst keine Lesebestätigung aus.
Senden nur mit bestaetigt=true: im Gespräch mit Simon nach seinem Ja, in Routinen/geplanten Aufgaben, wenn der Auftrag genau dieses Senden
vorsieht (Simon hat ihn eingerichtet). Gesendetes trägt den Namen des Agenten: beim Empfänger kommt die Nachricht ganz normal an, in IDA
Chats steht sie in einer eigenen Blase mit „Gesendet von …“.

Der Proxy vor Beeper bearbeitet Anfragen nacheinander – deshalb kleine Seiten und keine Rundgänge über viele Chats.
"""
import asyncio
import re
import time
from urllib.parse import quote
from datetime import datetime
from zoneinfo import ZoneInfo

from ...config import get_settings
from .. import chats_client as cc
from ..errors import Invalid, NotFound

MAIN, MAIN_LIVE = "main", "main_live"   # wie in hub.py: lesen nur Ida
SEND = "chats_send"   # senden: Ida im Gespräch mit Simon oder jeder Agent in Routinen/geplanten Aufgaben (hub._allowed)
E = {"type": "string"}
OWN = "Simon"

# wie org.NET_KEYS in IDA Chats: Beepers Konto-Text („whatsapp.49…“, „instagramgo.…“) → App
NET_KEYS = (("whatsapp", "whatsapp"), ("instagram", "instagram"), ("snapchat", "snapchat"), ("telegram", "telegram"), ("signal", "signal"),
            ("discord", "discord"), ("messenger", "messenger"), ("facebook", "messenger"), ("gmessages", "gmessages"), ("googlechat", "googlechat"),
            ("slack", "slack"), ("linkedin", "linkedin"), ("imessage", "imessage"), ("twitter", "x"), ("untis", "untis"))
NET_NAME = {"whatsapp": "WhatsApp", "instagram": "Instagram", "snapchat": "Snapchat", "telegram": "Telegram", "signal": "Signal", "discord": "Discord",
            "messenger": "Messenger", "gmessages": "SMS", "googlechat": "Google Chat", "slack": "Slack", "linkedin": "LinkedIn", "imessage": "iMessage",
            "x": "X", "untis": "WebUntis", "matrix": "Beeper", "beeper": "Beeper"}
KIND = {"audio": "Sprachnachricht/Audio", "image": "Bild", "video": "Video", "file": "Datei", "gif": "GIF", "sticker": "Sticker"}

# Sprachnachrichten aus chats_lesen: Nachrichten-ID → (Teil-Chat, src, mime). So braucht Ida keine file:///-Pfade.
_voice: dict[str, tuple[str, str, str]] = {}
# Nachrichten aus chats_lesen/chats_suchen: id → (Chat der Ansicht, Teil-Chat, echte ID, Zeile für Ida, Nachricht wie IDA Chats sie liefert) – für chats_zeigen/chats_merken
_seen: dict[str, tuple[str, str, str, dict, dict]] = {}
_nets: dict[str, str] = {}   # Chat-ID → App-Schlüssel (aus Liste/Zusammenführungen gelernt)
_titles: dict[str, str] = {}   # Chat-ID → Name (Einzel-/Gruppenchat, aus Liste/Chat-Info)
_groups: set[str] = set()   # Chat-IDs echter Gruppenchats (aus Liste/Chat-Info)
RAW_ID = re.compile(r"^@([a-z]+)_(?:lid-)?(\d*)[^:]*:")   # Beeper-Nutzer-ID ohne Namen, z. B. @whatsapp_4917…:beeper.local
_ctx: dict = {"at": 0.0, "merges": [], "names": {}}
CTX_TTL = 60


def enabled() -> bool:
    return cc.enabled()


def net_key(n: str) -> str:
    n = (n or "").lower()
    return next((v for k, v in NET_KEYS if k in n), n.split(".")[0])


def app_name(n: str) -> str:
    k = net_key(n)
    return NET_NAME.get(k, k.capitalize() if k else "")


def when(iso: str) -> str:
    """ISO-Zeit (UTC, „…Z“) → „2026-11-29 22:07“ in Simons Zeitzone."""
    if not iso:
        return ""
    try:
        t = datetime.fromisoformat(iso.replace("Z", "+00:00"))
    except ValueError:
        return iso
    return t.astimezone(ZoneInfo(get_settings().timezone)).strftime("%Y-%m-%d %H:%M")


def spec() -> list[tuple[str, str, str, dict]]:
    obj = lambda props, req=(): {"type": "object", "properties": props, **({"required": list(req)} if req else {})}  # noqa: E731
    chat = {**E, "description": "Chat-ID aus chats_liste (bei zusammengeführten Chats die ID der Zusammenführung)"}
    return [
        (MAIN, "chats_liste", "Simons Chats aus IDA Chats (WhatsApp, Instagram, Snapchat, SMS, Signal, Discord, WebUntis …), neueste zuerst. "
                              "Zusammengeführte Chats (eine Person über mehrere Apps) kommen als ein Eintrag mit allen Apps. Für Chats, Nachrichten "
                              "und Sprachnachrichten immer die chats_*-Tools nehmen, die Beeper-Tools nur, wenn IDA Chats nicht geht.",
         obj({"suche": {**E, "description": "Name der Person oder Gruppe (findet eigene und Originalnamen)"},
              "ungelesen": {"type": "boolean", "description": "nur Chats mit Ungelesenem"},
              "anzahl": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Standard 20"}})),
        (MAIN, "chats_lesen", "Liest den Verlauf eines Chats (älteste zuerst, die neuesten am Ende). Jede Nachricht hat app (über welche App sie kam), "
                              "von, zeit (Simons Zeitzone) und Text; bei Sprachnachrichten steht der umgewandelte Text dabei, falls es ihn schon gibt "
                              "(sonst ohne_text=true → chats_sprachnachricht). Markiert nichts als gelesen.",
         obj({"chat": chat, "anzahl": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Standard 30"},
              "aelter": {**E, "description": "Wert von weiter aus der letzten Antwort: lädt die Nachrichten davor"},
              "app": {**E, "description": "Optional bei zusammengeführten Chats: nur Nachrichten dieser App (z. B. snapchat)"}}, ("chat",))),
        (MAIN, "chats_suchen", "Sucht Nachrichten in einem Chat (bei Zusammenführung in allen Apps).",
         obj({"chat": chat, "suche": {**E, "description": "Suchwörter"},
              "art": {"type": "string", "enum": ["image", "video", "link", "file"], "description": "optional nur Medien dieser Art"}}, ("chat",))),
        (MAIN, "chats_sprachnachricht", "Wandelt eine Sprachnachricht in Text um, wie in IDA Chats (Cloudflare oder lokal, je nach Einstellung); "
                                        "der Text wird dort gesichert und steht danach auch in der App. Nachricht vorher mit chats_lesen laden.",
         obj({"chat": chat, "nachricht": {**E, "description": "id der Nachricht aus chats_lesen"},
              "neu": {"type": "boolean", "description": "true = neu umwandeln, auch wenn es schon einen Text gibt (z. B. war er falsch)"}},
             ("chat", "nachricht"))),
        (MAIN, "chats_zeigen", "Zeigt Simon eine Nachricht aus seinen Chats als Karte hier im Chat (Absender, App, Zeit, Text, Link zum Öffnen in IDA Chats). "
                               "Nimm das immer, wenn du auf eine bestimmte Nachricht verweist („die hier meinte ich“), statt sie abzuschreiben; mehrere "
                               "Nachrichten = mehrmals aufrufen. Nachricht vorher mit chats_lesen oder chats_suchen laden.",
         obj({"chat": chat, "nachricht": {**E, "description": "id der Nachricht aus chats_lesen/chats_suchen"},
              "titel": {**E, "description": "optional: kurze Überschrift über der Karte, z. B. „Termin“"}}, ("chat", "nachricht"))),
        (MAIN, "chats_merken", "Merkt eine Nachricht in IDA Chats als Lesezeichen (wie „Merken“ in der App), optional mit Notiz – die Suche findet sie "
                               "dann auch über die Notiz. entfernen=true nimmt das Lesezeichen wieder weg.",
         obj({"chat": chat, "nachricht": {**E, "description": "id der Nachricht aus chats_lesen/chats_suchen"},
              "notiz": {**E, "description": "optional, z. B. „Arbeitszeiten“ (höchstens 500 Zeichen)"},
              "entfernen": {"type": "boolean"}}, ("chat", "nachricht"))),
        (SEND, "chats_senden", "Schickt eine Textnachricht in einen Chat. Im Gespräch NUR wenn Simon Empfänger und genauen Text gesehen und "
                               "ausdrücklich Ja gesagt hat – dann bestaetigt=true. In einer Routine/geplanten Aufgabe nur, wenn der Auftrag genau dieses "
                               "Senden vorsieht. Ohne bestaetigt kommt nur, an wen und über welche App es gehen würde. Bei zusammengeführten Chats geht "
                               "es über die eingestellte App bzw. die, über die die Person zuletzt geschrieben hat; mit app eine bestimmte wählen. "
                               "Der Empfänger bekommt nur den Text; Simon sieht in IDA Chats „Gesendet von <dein Name>“.",
         obj({"chat": chat, "text": {**E, "description": "genau der Text, den Simon freigegeben hat"},
              "antwort_auf": {**E, "description": "optional: id einer Nachricht aus chats_lesen, auf die geantwortet wird"},
              "app": {**E, "description": "optional: über diese App senden (whatsapp, instagram, snapchat, sms …)"},
              "bestaetigt": {"type": "boolean", "description": "true nur nach Simons ausdrücklichem Ja zu genau diesem Text (bzw. wenn der Auftrag der Routine es vorsieht)"},
              "als_agent": {"type": "boolean", "description": "Standard true: in IDA Chats als von dir gesendet markiert. false nur, wenn Simon will, dass es wie seine eigene Nachricht aussieht"}},
             ("chat", "text"))),
    ]


async def call(db, me, name: str, a: dict) -> dict:
    try:
        return await _run(name, a, await _sender(db, me) if name == "chats_senden" else "", _source(me) if name == "chats_senden" else "")
    except cc.ChatsOffline as e:
        return {"error": str(e)}
    except (Invalid, NotFound, ValueError) as e:
        return {"error": str(e) or "Ging nicht"}


async def _context() -> tuple[list[dict], dict[str, str]]:
    """Zusammenführungen und eigene Namen (kurz gemerkt – sie ändern sich selten)."""
    if time.monotonic() - _ctx["at"] > CTX_TTL:
        merges, names = await asyncio.gather(cc.request("GET", "/merges"), cc.request("GET", "/names"))
        _ctx.update(at=time.monotonic(), merges=merges.get("items") or [], names=names.get("names") or {})
        for g in _ctx["merges"]:
            for m in g.get("chats") or []:
                if m.get("network"):
                    _nets[str(m["id"])] = net_key(m["network"])
    return _ctx["merges"], _ctx["names"]


async def _group(chat_id: str) -> dict | None:
    merges, _ = await _context()
    return next((g for g in merges if str(g.get("id")) == chat_id), None)


async def _net_of(chat_id: str) -> str:
    if chat_id in _nets:
        return _nets[chat_id]
    if chat_id == "ida":
        return "ida"
    if chat_id.startswith("untis:"):
        return "untis"
    try:
        about = await cc.request("GET", f"/chats/{chat_id}/about")
    except (Invalid, NotFound, cc.ChatsOffline):
        return ""   # z. B. gesicherter Chat ohne Beeper dahinter: dann eben ohne App
    c = next((x for x in about.get("chats") or [] if str(x.get("id")) == chat_id), None)
    _nets[chat_id] = net_key((c or {}).get("network") or "")
    if (c or {}).get("type") == "group":
        _groups.add(chat_id)
    return _nets[chat_id]


def _member_apps(g: dict) -> list[dict]:
    ro = {str(x) for x in g.get("noreply") or []}
    return [{"chat": str(m["id"]), "app": app_name(m.get("network") or ""), "name": m.get("title") or "", **({"nur_mitlesen": True} if str(m["id"]) in ro else {})}
            for m in g.get("chats") or []]


async def _sender(db, me) -> str:
    """Name des sendenden Agenten (Lena, Ida …) für „Gesendet von …“ in IDA Chats."""
    from ...models import Agent
    agent = await db.get(Agent, me.agent_id) if me and me.agent_id else None
    return (agent.name if agent else (me.agent_id if me else "")) or "Ida"


def _source(me) -> str:
    """Woher der Lauf kommt (Routine, geplante Aufgabe, Chat in IDA): IDA Chats bietet bei der Nachricht „Zur Routine“ usw. an."""
    if not me:
        return ""
    return me.source or (f"chat:{me.chat_id}" if me.chat_id and not me.code else "")


async def _run(name: str, a: dict, by: str = "", src: str = "") -> dict:
    if name == "chats_liste":
        return await _list(a)
    chat = str(a.get("chat") or "").strip()
    if not chat:
        raise Invalid("chat fehlt (ID aus chats_liste)")
    if chat == "ida":
        raise Invalid("Das ist dein eigener Chat mit Simon – dafür gibt es chat_search/chat_read")
    if name == "chats_lesen":
        return await _read(chat, a)
    if name == "chats_suchen":
        return await _search(chat, a)
    if name == "chats_sprachnachricht":
        return await _voice_text(chat, a)
    if name == "chats_senden":
        return await _send(chat, a, by, src)
    if name == "chats_zeigen":
        return await _show(chat, a)
    if name == "chats_merken":
        return await _bookmark(chat, a)
    return {"error": f"Unbekanntes Tool: {name}"}


async def _list(a: dict) -> dict:
    n = max(1, min(int(a.get("anzahl") or 20), 50))
    params = {"q": str(a.get("suche") or "")[:100], "unread": "true" if a.get("ungelesen") else "false"}
    got, (merges, names) = await asyncio.gather(cc.request("GET", "/chats", params=params), _context())
    of_group = {str(m["id"]): g for g in merges for m in g.get("chats") or []}
    out, seen = [], set()
    for c in got.get("items") or []:
        cid = str(c.get("id"))
        if c.get("network"):
            _nets[cid] = net_key(c["network"])
        if c.get("type") == "group":
            _groups.add(cid)
        if c.get("title"):
            _titles[cid] = str(c["title"])
        g = of_group.get(cid)
        key = f"g:{g['id']}" if g else cid
        if key in seen:
            continue
        seen.add(key)
        last = c.get("last") or {}
        row = {"chat": str(g["id"]) if g else cid,
               "name": (await _title(str(g["id"]), g)) if g else (names.get(cid) or c.get("title") or ""),
               "app": app_name(c.get("network") or ""), "typ": "gruppe" if c.get("type") == "group" else "einzeln",
               "zuletzt": when(c.get("at") or "")}
        if g:
            row["zusammengefuehrt"] = _member_apps(g)
            row.pop("app")
        if c.get("unread"):
            row["ungelesen"] = c["unread"]
        if c.get("muted"):
            row["stumm"] = True
        if last.get("text"):
            row["letzte"] = {"von": OWN if last.get("mine") else (last.get("sender") or row["name"]), "text": str(last["text"])[:200]}
        out.append(row)
        if len(out) >= n:
            break
    return {"anzahl": len(out), "chats": out}


async def _shape(chat: str, g: dict | None, m: dict, title: str) -> dict:
    part = str(m.get("chat") or chat)
    mid = str(m.get("id"))
    if g and "~" not in mid:
        mid = f"{part}~{mid}"
    row: dict = {"id": mid, "zeit": when(m.get("at") or ""), "von": OWN if m.get("mine") else _who(str(m.get("sender") or ""), title, part),
                 "app": app_name(await _net_of(part)) if (g or part != chat) else None}
    if row["app"] is None:
        row.pop("app")
    if m.get("text"):
        row["text"] = str(m["text"])[:2000]
    if m.get("sys"):
        row["system"] = True
    if m.get("deleted"):
        row["geloescht"] = True
    if m.get("edited"):
        row["bearbeitet"] = True
    if m.get("reply_to"):
        rt = str(m["reply_to"])
        row["antwort_auf"] = f"{part}~{rt}" if g and "~" not in rt else rt
    if m.get("reactions"):
        row["reaktionen"] = [str(r.get("key") or r.get("emoji") or "") for r in m["reactions"] if isinstance(r, dict)][:10]
    files = []
    for f in m.get("files") or []:
        x: dict = {"art": KIND.get(f.get("kind") or "", f.get("kind") or "Datei")}
        if f.get("name") and f.get("kind") == "file":
            x["name"] = str(f["name"])[:120]
        if f.get("duration"):
            x["dauer_s"] = round(float(f["duration"]))
        if f.get("kind") == "audio":
            if f.get("src"):
                _voice[mid] = (part, str(f["src"]), str(f.get("mime") or ""))
                while len(_voice) > 2000:
                    _voice.pop(next(iter(_voice)))
            if f.get("transcript"):
                x["text"] = str(f["transcript"])[:4000]
            else:
                x["ohne_text"] = True
        files.append(x)
    if files:
        row["anhaenge"] = files
    raw = {k: v for k, v in m.items() if k not in ("chat", "mid")}
    raw["id"] = str(m.get("mid") or (mid.split("~", 1)[1] if "~" in mid else mid))
    _seen[mid] = (chat, part, raw["id"], {**row, "app": row.get("app") or app_name(await _net_of(part))}, raw)
    while len(_seen) > 3000:
        _seen.pop(next(iter(_seen)))
    return row


def _who(sender: str, title: str, part: str) -> str:
    """Absender ohne Namen kommt von Beeper als rohe ID: im Einzelchat ist das die Person des Chats, in Gruppen die Nummer."""
    raw = RAW_ID.match(sender)
    if sender and not raw:
        return sender
    if part not in _groups:
        return title or sender
    num = raw.group(2) if raw else ""
    return f"+{num}" if len(num) >= 8 else "Unbekannt"


def _clean(t: str) -> str:
    return re.sub(r"^[\W_]+", "", t or "").strip()   # „| Luka“, „! Luca“ → „Luka“, „Luca“ (Sortier-Zeichen in Kontaktnamen)


async def _title(chat: str, g: dict | None) -> str:
    _, names = await _context()
    if g:
        if g.get("name") or names.get(chat):
            return g.get("name") or names[chat]
        titles = [_clean(m.get("title") or "") for m in g.get("chats") or []]
        return max(titles, key=lambda t: (sum(ch.isalpha() for ch in t) > 0, -len(t)), default="") if titles else ""
    if names.get(chat):
        return names[chat]
    if chat not in _titles:
        try:
            about = await cc.request("GET", f"/chats/{chat}/about")
            c = next((x for x in about.get("chats") or [] if str(x.get("id")) == chat), None) or {}
            _titles[chat] = str(c.get("title") or "")
            if c.get("type") == "group":
                _groups.add(chat)
        except (Invalid, NotFound, cc.ChatsOffline):
            _titles[chat] = ""
    return _titles.get(chat, "")


async def _read(chat: str, a: dict) -> dict:
    n = max(1, min(int(a.get("anzahl") or 30), 100))
    g = await _group(chat)
    params = {"cursor": str(a["aelter"])} if a.get("aelter") else None
    d = await cc.request("GET", f"/chats/{chat}/messages", params=params, timeout=60)
    items = sorted(d.get("items") or [], key=lambda m: m.get("at") or "")
    want = net_key(str(a.get("app") or "")) if a.get("app") else ""
    if want and g:
        items = [m for m in items if net_key(_nets.get(str(m.get("chat")), "")) == want]
    title = await _title(chat, g)
    rows = [await _shape(chat, g, m, title) for m in items[-n:]]
    out: dict = {"chat": chat, "name": title, "anzahl": len(rows), "nachrichten": rows}
    if g:
        out["zusammengefuehrt"] = _member_apps(g)
    else:
        out["app"] = app_name(await _net_of(chat))
    if d.get("more") and d.get("oldest"):
        out["weiter"] = d["oldest"]   # → chats_lesen mit aelter=… für die Nachrichten davor
    return out


async def _search(chat: str, a: dict) -> dict:
    params = {"q": str(a.get("suche") or "")[:200]}
    if a.get("art"):
        params["media"] = str(a["art"])
    if not params["q"] and not a.get("art"):
        raise Invalid("suche oder art angeben")
    g = await _group(chat)
    d = await cc.request("GET", f"/chats/{chat}/search", params=params, timeout=60)
    title = await _title(chat, g)
    items = sorted(d.get("items") or [], key=lambda m: m.get("at") or "")
    rows = [await _shape(chat, g, m, title) for m in items[-40:]]
    return {"chat": chat, "anzahl": len(rows), "treffer": rows}


async def _voice_text(chat: str, a: dict) -> dict:
    mid = str(a.get("nachricht") or "").strip()
    hit = _voice.get(mid)
    if not hit:   # z. B. nach einem Neustart: die neueste Seite einmal laden
        await _read(chat, {"anzahl": 100})
        hit = _voice.get(mid)
    if not hit:
        raise NotFound("Keine Sprachnachricht mit dieser id gefunden – erst mit chats_lesen laden (bei älteren Nachrichten mit aelter)")
    part, src, mime = hit
    params = {"src": src, "mime": mime, "chat": part}
    if a.get("neu"):
        params["redo"] = "true"
    end = time.monotonic() + 100
    while True:   # IDA Chats hält eine Anfrage bis zu 50 s offen, danach pending – dieselbe Anfrage hängt sich an die laufende Umwandlung
        d = await cc.request("GET", "/transcript", params=params, timeout=70)
        params.pop("redo", None)
        if d.get("text") or not d.get("pending"):
            break
        if time.monotonic() > end:
            return {"nachricht": mid, "fertig": False, "hinweis": "Die Umwandlung läuft noch – in einer Minute nochmal fragen"}
    text = str(d.get("text") or "").strip()
    if not text:
        return {"nachricht": mid, "fertig": True, "text": "", "hinweis": "Kein Text erkannt (leer oder nur Geräusche)"}
    return {"nachricht": mid, "fertig": True, "text": text[:8000]}


async def _send(chat: str, a: dict, by: str = "", src: str = "") -> dict:
    text = str(a.get("text") or "").strip()
    if not text:
        raise Invalid("text fehlt")
    g = await _group(chat)
    reply = str(a.get("antwort_auf") or "").strip()
    target, how = chat, ""
    if g:
        ro = {str(x) for x in g.get("noreply") or []}   # in IDA Chats auf „nur mitlesen“ gestellt: darüber nie antworten
        members = [str(m["id"]) for m in g.get("chats") or [] if str(m["id"]) not in ro]
        if not members:
            raise Invalid("In diesem Chat wird über alle Apps nur mitgelesen – Antworten geht nicht")
        for m in g.get("chats") or []:
            if m.get("network"):
                _nets[str(m["id"])] = net_key(m["network"])
        if a.get("app"):
            want = "gmessages" if str(a["app"]).strip().lower() in ("sms", "rcs") else net_key(str(a["app"]))
            target = next((c for c in members if _nets.get(c) == want), "")
            if not target and any(_nets.get(c) == want for c in ro):
                raise Invalid(f"Über {a['app']} wird in diesem Chat nur mitgelesen – möglich: {', '.join(x['app'] for x in _member_apps(g))}")
            if not target:
                raise Invalid(f"Im Chat gibt es kein {a['app']} – möglich: {', '.join(x['app'] for x in _member_apps(g))}")
            how = "gewählte App"
        elif "~" in reply:
            target, how = reply.split("~", 1)[0], "App der Nachricht, auf die geantwortet wird"
            if target in ro:
                raise Invalid("Auf diese Nachricht kann man nicht antworten: über ihre App wird nur mitgelesen. Ohne antwort_auf senden")
        elif g.get("send") and str(g["send"]) in members:
            target, how = str(g["send"]), "in IDA Chats eingestellte App"
        else:
            d = await cc.request("GET", f"/chats/{chat}/messages", timeout=60)
            items = sorted(d.get("items") or [], key=lambda m: m.get("at") or "")
            last = next((m for m in reversed(items) if str(m.get("chat") or "") in members and not m.get("mine") and not m.get("sys")), None) \
                or next((m for m in reversed(items) if str(m.get("chat") or "") in members), None)
            target = str(last["chat"]) if last else members[0]
            how = "App, über die zuletzt geschrieben wurde"
        if target not in members:
            raise Invalid("Diese Nachricht gehört nicht zu dem Chat")
    if "~" in reply:
        part, reply = reply.split("~", 1)
        if part != target:
            raise Invalid("antwort_auf gehört zu einer anderen App als die, über die gesendet wird")
    title = await _title(chat, g) or (await _title(target, None))
    where = {"chat": target, "an": title or target, "app": app_name(await _net_of(target))}
    if how:
        where["warum_diese_app"] = how
    if not a.get("bestaetigt"):
        return {"BESTAETIGUNG_NOETIG": True, "wuerde_senden": {**where, "text": text},
                "hinweis": "Nichts gesendet. Erst Simon Empfänger, App und Text zeigen; nach seinem Ja nochmal mit bestaetigt=true."}
    body: dict = {"text": text, "want_id": True}   # echte ID zurück: dann gilt der normale Link auf die Nachricht
    if reply:
        body["reply_to"] = reply
    if by and a.get("als_agent", True) is not False:
        body["by"] = by[:60]
        if src:
            body["src"] = src[:80]
    res = await cc.request("POST", f"/chats/{target}/send", json=body, timeout=60)
    out: dict = {"ok": True, "gesendet": {**where, "text": text}}
    if body.get("by"):
        out["markiert"] = f"In IDA Chats als „Gesendet von {body['by']}“ markiert, beim Empfänger normal"
    res = res if isinstance(res, dict) else {}
    if res.get("id"):   # echte ID der neuen Nachricht, wie bei chats_lesen; der Link ist der normale Nachrichten-Link
        out["nachricht"] = f"{target}~{res['id']}" if g else str(res["id"])
        if link := chats_link(target, str(res["id"])):
            out["link"] = link
    return out


async def _find(chat: str, mid: str) -> tuple[str, str, str, dict, dict]:
    """Eine Nachricht aus chats_lesen/chats_suchen wiederfinden (sonst die neueste Seite des Chats einmal laden)."""
    mid = mid.strip()
    hit = _seen.get(mid)
    if not hit:
        await _read(chat, {"anzahl": 100})
        hit = _seen.get(mid)
    if not hit:
        raise NotFound("Diese Nachricht kenne ich nicht – erst mit chats_lesen oder chats_suchen laden (bei älteren mit aelter)")
    return hit


def chats_link(part: str, real: str) -> str:
    base = get_settings().chats_public_url.rstrip("/")
    return f"{base}/chat/{quote(part, safe='')}?m={quote(real, safe='')}" if base else ""


async def _show(chat: str, a: dict) -> dict:
    view, part, real, row, _ = await _find(chat, str(a.get("nachricht") or ""))
    title = await _title(view, await _group(view))
    ref = {"chat": part, "ansicht": view, "nachricht": real, "name": title, "von": row.get("von") or "", "app": row.get("app") or "",
           "zeit": row.get("zeit") or "", "text": str(row.get("text") or "")[:350], "link": chats_link(part, real)}
    if a.get("titel"):
        ref["titel"] = str(a["titel"])[:80]
    files = row.get("anhaenge") or []
    if files:
        f = files[0]
        ref["anhang"] = f.get("art") or "Datei"
        if f.get("text") and not ref["text"]:
            ref["text"] = str(f["text"])[:350]   # Sprachnachricht: ihr Text
    if row.get("geloescht"):
        ref["geloescht"] = True
    return {"verweis": ref, "hinweis": "Simon sieht die Nachricht jetzt als Karte im Chat. Nicht nochmal abschreiben, nur kurz einordnen."}


async def _bookmark(chat: str, a: dict) -> dict:
    view, part, real, row, raw = await _find(chat, str(a.get("nachricht") or ""))
    path = f"/bookmarks/{quote(part, safe='')}/{quote(real, safe='')}"
    if a.get("entfernen"):
        await cc.request("DELETE", path)
        return {"ok": True, "entfernt": True, "nachricht": str(a.get("nachricht"))}
    body: dict = {"msg": raw}
    if a.get("notiz") is not None:
        body["note"] = str(a["notiz"])[:500]
    await cc.request("PUT", path, json=body)
    return {"ok": True, "gemerkt": {"von": row.get("von"), "app": row.get("app"), "zeit": row.get("zeit"), "notiz": body.get("note") or ""},
            "link": chats_link(part, real)}
