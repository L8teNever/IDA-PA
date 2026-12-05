"""Schnittstelle der Chats-App: übersetzt die Beeper-Tools (MCP) für die Oberfläche."""
import asyncio
import base64
import difflib
import html
import json
import logging
import os
import re
import shutil
import tempfile
import time
from datetime import datetime, timedelta, timezone
from urllib.parse import quote

import httpx
from fastapi import APIRouter, File, Form, HTTPException, Request, Response, UploadFile
from fastapi.responses import StreamingResponse
from pydantic import BaseModel, Field

from . import bus, groupav, push, store
from .config import get_settings
from .mcp import Beeper, BeeperError

log = logging.getLogger("ida.chats")

router = APIRouter(prefix="/api/v1")

HEAD = re.compile(r"^## (?P<title>.*) \(chatID: (?P<id>[^)]+)\)\s*$")
NEXT = re.compile(r"Next page \(older\): cursor='([^']+)'")
NET = re.compile(r"^Chat on (?P<net>.+?) \((?P<acc>[^()]+)\) (?:with|in|called)\b|^Chat on (?P<net2>[\w.-]+) (?:with|in|called)\b")
UNREAD = re.compile(r"It has (\d+) unread")
SRC = re.compile(r"^(mxc|localmxc|beeper-mcp)://[\w./:%@!~+=?&-]{1,4000}$")
# Hat Beeper eine Datei schon heruntergeladen, steht statt mxc:// der lokale Pfad auf dem Beeper-Rechner da. Erlaubt ist nur
# Beepers eigener Medienordner – sonst könnte man über den Dienst beliebige Dateien vom Beeper-Rechner holen.
LOCAL = re.compile(r"^file:///[A-Za-z]:/Users/[^/\\]{1,100}/AppData/Roaming/BeeperTexts/media/[\w.@!~+=-]{1,200}(/[\w.@!~+=-]{1,200}){0,4}$")

_beeper: Beeper | None = None


def beeper() -> Beeper:
    global _beeper
    if _beeper is None:
        st = get_settings()
        _beeper = Beeper(st.beeper_mcp_url, st.beeper_mcp_token)
    return _beeper


async def call(fn, *a, **kw):
    try:
        return await fn(*a, **kw)
    except BeeperError as e:
        raise HTTPException(502 if e.status == 403 else e.status, str(e)) from e


def parse_chats(text: str) -> tuple[list[dict], str | None]:
    out: list[dict] = []
    for line in text.splitlines():
        if (m := HEAD.match(line)):
            out.append({"id": m["id"], "title": m["title"].strip(), "network": "", "type": "", "at": "", "unread": 0, "muted": False})
        elif out:
            c = out[-1]
            if line.startswith("**Type**:"):
                c["type"] = line.split(":", 1)[1].strip()
            elif line.startswith("**Last Activity**:"):
                c["at"] = line.split(":", 1)[1].strip()
            elif line.startswith("Chat on") and not c["network"]:
                n = NET.match(line)
                if n:
                    c["network"] = (n["acc"] or n["net2"] or "").lower()
                if (u := UNREAD.search(line)):
                    c["unread"] = int(u.group(1))
            elif "It has" in line and (u := UNREAD.search(line)):
                c["unread"] = int(u.group(1))
            elif line.strip() == "This chat is muted.":
                c["muted"] = True
    nxt = NEXT.search(text)
    return out, nxt.group(1) if nxt else None


def kind(a: dict) -> str:
    mime, t = (a.get("mimeType") or "").lower(), (a.get("type") or "").lower()
    if a.get("isVoiceNote") or mime.startswith("audio/") or t in ("audio", "voice"):
        return "audio"
    if mime.startswith("video/") or t == "video" or a.get("isGif"):
        return "video"
    if mime.startswith("image/") or t in ("img", "image"):
        return "image"
    return "file"


def is_round(m: dict, a: dict) -> bool:
    """Videokreis (WhatsApp-Videonachricht, Telegram-Videonachricht): Beeper liefert dafür kein eigenes Kennzeichen, nur ein
    quadratisches Video (WhatsApp: 480×480). Daran erkannt – die App zeigt es dann rund statt als Kachel mit schwarzen Ecken."""
    acc, sz = (m.get("accountID") or "").lower(), a.get("size") or {}
    return (("whatsapp" in acc or "telegram" in acc) and kind(a) == "video" and not a.get("isGif") and not a.get("isSticker")
            and len(m.get("attachments") or []) == 1 and bool(sz.get("width")) and sz.get("width") == sz.get("height"))


def reactions(m: dict, me: set[str] | None = None) -> list[dict]:
    out: dict[str, dict] = {}
    for r in m.get("reactions") or []:
        if not isinstance(r, dict):
            continue
        k = r.get("reactionKey") or r.get("emoji") or r.get("key")
        if k:
            e = out.setdefault(k, {"key": k, "n": 0, "mine": False})
            e["n"] += 1
            e["mine"] = e["mine"] or bool(r.get("isSender") or r.get("mine") or (me and r.get("participantID") in me))
    return list(out.values())


def seen_by(m: dict, me: set[str], names: dict[str, str]) -> list[dict]:
    """Wer hat meine Nachricht gelesen? Beeper liefert pro Nachricht {Nutzer-ID: Zeitpunkt} (ohne mich selbst)."""
    s = m.get("seen")
    if not m.get("isSender") or not isinstance(s, dict):
        return []
    return sorted(({"id": u, "name": names.get(u, ""), "at": t if isinstance(t, str) else None}
                   for u, t in s.items() if u not in me and t), key=lambda x: x["at"] or "")


HTML_TAG = re.compile(r"</?(?:p|br|a|b|i|em|strong|u|s|del|strike|code|pre|span|div|ul|ol|li|blockquote|h[1-6]|font|mx-reply)(?:\s[^<>]*)?/?>", re.I)
HTML_LINK = re.compile(r"<a\s[^<>]*?href=([\"'])(.*?)\1[^<>]*>(.*?)</a>", re.I | re.S)


MENTION_URL = re.compile(r"^https://matrix\.to/#/[@!]", re.I)
MD_MENTION = re.compile(r"\[([^\]\n]{1,80})\]\(https://matrix\.to/#/[@!][^)\s]+\)")


HTML_ENTITY = re.compile(r"&(?:#\d{1,7}|#x[0-9a-f]{1,6}|[a-z][a-z0-9]{1,31});", re.I)


# Eigene Emojis (Discord, Matrix …): <img data-mx-emoticon="" src="mxc://…" alt=":Name:" …>
EMOTICON = re.compile(r"<img\s[^<>]*\bdata-mx-emoticon\b[^<>]*>", re.I)
IMG_ATTR = re.compile(r"\b(src|alt|title)=([\"'])(.*?)\2", re.I | re.S)


def _emoticon(tag: str) -> tuple[str, str]:
    """(":Name:", Bildadresse)"""
    a = {k.lower(): html.unescape(v).strip() for k, _, v in IMG_ATTR.findall(tag)}
    name = re.sub(r"[\s:<>]+", "_", (a.get("alt") or a.get("title") or "").strip(": "))[:60] or "emoji"
    return f":{name}:", media_src(a.get("src"))


def emoticons(text: str) -> dict[str, str]:
    """{":Name:": Bildadresse} – im Text steht nach plain() nur noch :Name:, die Seite setzt dort das Bild ein."""
    return {n: s for n, s in map(_emoticon, EMOTICON.findall(text)) if s} if text and "data-mx-emoticon" in text else {}


def plain(text: str) -> str:
    """Manche Netzwerke (Matrix, Mail-Brücken, Bots) liefern HTML statt Text. Daraus wird lesbarer Text: Absätze und <br> zu
    Zeilenumbrüchen, Links zu ihrer Adresse. Text ohne HTML-Tags bleibt bis auf Zeichencodes (&quot; &amp; …) unverändert."""
    if text and "matrix.to/#/" in text:   # Erwähnung als Markdown-Link
        text = MD_MENTION.sub(lambda m: m[1] if m[1].startswith("@") else f"@{m[1]}", text)
    if text and "data-mx-emoticon" in text:
        text = EMOTICON.sub(lambda m: _emoticon(m[0])[0], text)
    if not text or not HTML_TAG.search(text):
        # Manche Brücken (z. B. Snapchat) schicken reinen Text, aber mit HTML-Zeichencodes: &quot;frei&quot; → "frei"
        return html.unescape(text) if text and HTML_ENTITY.search(text) else text

    def link(m: re.Match) -> str:
        url, label = html.unescape(m[2]).strip(), html.unescape(HTML_TAG.sub("", m[3])).strip()
        if MENTION_URL.match(url):   # Erwähnung (Matrix-Pill): als "@Name"
            return label if label.startswith("@") else f"@{label}"
        if not label or url in label:
            return label or url
        return f"{label} ({url})" if url.lower().startswith("http") else label

    t = re.sub(r"<mx-reply>.*?</mx-reply>", "", text, flags=re.I | re.S)
    t = HTML_LINK.sub(link, t)
    t = re.sub(r"<br\s*/?>\n?", "\n", t, flags=re.I)
    t = re.sub(r"<li(?:\s[^<>]*)?>", "• ", t, flags=re.I)
    t = re.sub(r"</(?:p|div|li|blockquote|h[1-6]|pre|ul|ol)>\n?", "\n", t, flags=re.I)
    t = html.unescape(HTML_TAG.sub("", t))
    return re.sub(r"\n{3,}", "\n\n", t).strip()


def media_src(src) -> str:
    """Nur Adressen, die /media auch holen darf (Beepers eigene Dateien) – sonst leer."""
    return src if isinstance(src, str) and (SRC.match(src) or is_local(src)) else ""


def is_system(m: dict) -> bool:
    """Hinweis des Netzwerks statt Nachricht von jemandem: Beeper-Typ NOTICE (Snapstreak gestartet/beendet, Verlauf gesendet …) oder – so kommen bei
    Signal und in Snapchat-Gruppen „X left the chat“, „joined“, „was invited“, „Disappearing messages turned off“ an – eine Nachricht ganz ohne
    Typ und ohne isDeleted. Echte Inhalte haben beides (auch die des WhatsApp-Bots, die ohne Typ kommen, aber isDeleted tragen)."""
    t = (m.get("type") or "").upper()
    return bool((m.get("text") or "").strip()) and (t == "NOTICE" or (not t and "isDeleted" not in m))


MEMBER_NOISE = re.compile(r"^.{1,120} (?:joined|was invited to|was removed from) the chat\.?$", re.I | re.S)


def is_member_noise(m: dict) -> bool:
    """„X was invited to / joined / was removed from the chat“: In Einzelchats (Snapchat, SMS) tritt niemand bei oder geht – da tauscht die
    Brücke nur intern das Konto der Person aus. Nur für Einzelchats gedacht; in Gruppen sind die Hinweise echt."""
    return is_system(m) and bool(MEMBER_NOISE.match((m.get("text") or "").strip()))


def is_poll(m: dict) -> bool:
    """Umfrage (WhatsApp/Signal): Beeper liefert nur die Frage – ohne Typ, ohne Antworten und Stimmen, aber mit isHidden, das normale Nachrichten nicht haben."""
    return not m.get("type") and "isHidden" in m and "isDeleted" in m and bool((m.get("text") or "").strip())


def _iso(s: str) -> float:
    try:
        return datetime.fromisoformat(str(s or "").replace("Z", "+00:00")).timestamp()
    except ValueError:
        return 0.0


def real_edit(m: dict) -> bool:
    """Bearbeitet – aber nicht, wenn die „Bearbeitung“ binnen Sekunden nach dem Senden kam: das ist die Brücke (z. B. Snapchat),
    die ihre eigene Nachricht gleich nach dem Senden noch einmal schreibt, nicht du."""
    e = m.get("editedTimestamp")
    if not e:
        return False
    a, b = _iso(m.get("timestamp") or ""), _iso(e)
    return not (a and b and 0 <= b - a < EDIT_ECHO_S)


EDIT_ECHO_S = 3


# ---------------- WhatsApp-Kanäle und Chats ohne Schreibrecht ----------------
# Beeper zeigt einen WhatsApp-Kanal als Gruppe: „isReadOnly“, nur man selbst als Mitglied, jede Nachricht vom Bridge-Bot
# (@whatsappbot:beeper.local). Daraus wird „channel“: die Seite zeigt ihn wie einen Kanal (kein Absender je Nachricht, „Kanal“ statt
# „Gruppe“, statt Eingabe „nur lesen“; Reagieren geht weiter). Andere Chats mit „isReadOnly“ (z. B. SMS von Diensten wie „TikTok“,
# denen man nicht antworten kann) werden nur „read_only“. Gemerkt in kv „chat_ro“ (Chat → "c"/"r"), damit auch ältere Chats, die
# nicht unter Beepers neuesten 200 sind, nach dem ersten Öffnen richtig dastehen.
_ro: dict[str, str] | None = None
_ro_title: dict[str, str] = {}


def ro_kind(d: dict) -> str:
    """"c" = WhatsApp-Kanal, "r" = sonst nur lesen, "" = normal (d: Chat aus Beepers REST-API)."""
    if not d.get("isReadOnly"):
        return ""
    acc = str(d.get("accountID") or d.get("network") or "").lower()
    ppl = d.get("participants") or {}
    total = int(ppl.get("total") or len(ppl.get("items") or []) or 0)
    if acc.startswith("whatsapp") and d.get("type") == "group" and total <= 1:
        return "c"
    return "r"


def _ro_map() -> dict[str, str]:
    global _ro
    if _ro is None:
        try:
            v = json.loads(push._kv("chat_ro") or "{}")
            _ro = {str(k): str(x) for k, x in v.items() if x in ("c", "r")} if isinstance(v, dict) else {}
        except ValueError:
            _ro = {}
    return _ro


def note_ro(chats: list[dict]) -> None:
    """Kanal/nur-lesen aus Beepers Chat-Daten merken (und wieder vergessen, wenn Beeper es nicht mehr meldet)."""
    m, changed = _ro_map(), False
    for d in chats:
        cid = str(d.get("localChatID") or d.get("id") or "")
        if not cid:
            continue
        k = ro_kind(d)
        if k == "c":
            _ro_title[cid] = (d.get("title") or "").strip()
        if m.get(cid, "") != k:
            if k:
                m[cid] = k
            else:
                m.pop(cid, None)
            changed = True
    if changed:
        push._kv_set("chat_ro", json.dumps(m))


def ro_of(chat_id: str) -> str:
    return _ro_map().get(chat_id, "")


def apply_ro(items: list[dict]) -> None:
    """Liste: „channel“/„read_only“ an die Chats; bei Kanälen ohne Absender in der Vorschau (der wäre der Bridge-Bot)."""
    for c in items:
        k = ro_of(str(c.get("id") or ""))
        if not k:
            continue
        c["read_only"] = True
        if k == "c":
            c["channel"] = True
            if isinstance(c.get("last"), dict):
                c["last"]["sender"] = ""


# Was ein Netzwerk kann, steht an jedem Chat (capabilities). Fehlt „edit“ (z. B. Snapchat), schlägt jede Bearbeitung fehl – Beeper zeigt dann
# „Message Not Sent. this bridge does not support edits“, die REST-API liefert aber nur den neuen Text. 1 Stunde gemerkt.
CAPS_TTL = 3600
_caps: dict[str, tuple[float, dict | None]] = {}


async def chat_caps(chat_id: str) -> dict | None:
    if chat_id.startswith(("untis:", "ida")) or chat_id in ("ida",):
        return None
    hit = _caps.get(chat_id)
    if hit and time.monotonic() - hit[0] < CAPS_TTL:
        return hit[1]
    caps = None
    try:
        r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}")
        if r.status_code == 200 and isinstance((d := r.json()), dict):
            note_ro([{**d, "localChatID": d.get("localChatID") or chat_id}])
            if isinstance(d.get("capabilities"), dict):
                caps = d["capabilities"]
    except (HTTPException, ValueError, httpx.HTTPError):
        return None
    if len(_caps) > 2000:
        _caps.clear()
    _caps[chat_id] = (time.monotonic(), caps)
    return caps


def caps_edit(caps: dict | None) -> bool | None:
    """True/False, ob das Netzwerk Bearbeiten kann; None = unbekannt (dann nichts behaupten)."""
    if not isinstance(caps, dict):
        return None
    v = caps.get("edit")
    return bool(v) and not (isinstance(v, (int, float)) and v <= 0)


def edit_rule(caps: dict | None) -> dict | None:
    """Was das Netzwerk beim Bearbeiten erlaubt: ok, wie lange nach dem Senden (age, Sekunden; 0 = unbegrenzt) und wie oft (count; 0 = beliebig).
    WhatsApp: 900 s, Instagram: 900 s und 5×, Snapchat: gar nicht. None = unbekannt."""
    if not isinstance(caps, dict):
        return None
    num = lambda k: int(v) if isinstance((v := caps.get(k)), (int, float)) and v > 0 else 0
    return {"ok": bool(caps_edit(caps)), "age": num("editMaxAge"), "count": num("editMaxCount")}


async def mark_failed_edits(chat_id: str, items: list[dict]) -> None:
    """Eigene bearbeitete Nachrichten in Netzwerken ohne Bearbeiten: edit_failed – die anderen sehen noch die alte Fassung."""
    if not any(m.get("mine") and m.get("edited") and not m.get("deleted") for m in items):
        return
    if caps_edit(await chat_caps(chat_id)) is False:
        for m in items:
            if m.get("mine") and m.get("edited") and not m.get("deleted"):
                m["edit_failed"] = True


def message(m: dict, me: set[str] | None = None, names: dict[str, str] | None = None) -> dict:
    return {
        "read_by": seen_by(m, me or set(), names or {}), "sender_id": m.get("senderID") or "",
        "id": m.get("id"), "sk": str(m.get("sortKey") or ""), "at": m.get("timestamp"), "mine": bool(m.get("isSender")), "unseen": bool(m.get("isUnread")) and not m.get("isSender"), "sender": m.get("senderName") or "",
        "type": (m.get("type") or "TEXT").upper(), "sys": is_system(m), "poll": m.get("_poll") or is_poll(m), "text": plain(m.get("text") or ""), "deleted": bool(m.get("isDeleted")), "edited": real_edit(m),
        **({"snap": True} if is_snap(m) else {}), **({"emo": e} if (e := emoticons(m.get("text") or "")) else {}),
        "reply_to": m.get("linkedMessageID") or None, "reactions": reactions(m, me),
        # Erwähnungen: wen (IDs) – und ob du gemeint bist (auch @room = alle)
        "mentions": [x for x in m.get("mentions") or [] if isinstance(x, str)][:50],
        "at_me": any(x == "@room" or x in (me or set()) for x in m.get("mentions") or []),
        "files": [{"src": (s := a.get("srcURL") or a.get("id")), "kind": kind(a), "mime": a.get("mimeType") or "", "name": a.get("fileName") or "",
                   "size": a.get("fileSize") or 0, "duration": a.get("duration") or 0, "w": (a.get("size") or {}).get("width"), "h": (a.get("size") or {}).get("height"),
                   "transcript": ((a.get("transcription") or {}).get("transcription") or "").strip(), "sticker": bool(a.get("isSticker")), "gif": bool(a.get("isGif")), "poster": media_src(a.get("posterImg")),
                   **({"hash": h} if s and (h := _media_hash.get(s)) else {}), **({"round": True} if is_round(m, a) else {})}
                  for a in m.get("attachments") or []],
        # Link-Vorschau (Titel, Bild), wie Beeper sie zeigt
        "links": uniq_links([{"url": l.get("originalURL") or l.get("url") or "", "title": plain(l.get("title") or "")[:200], "summary": plain(l.get("summary") or "")[:300],
                   "img": media_src(l.get("img")), "w": (l.get("imgSize") or {}).get("width"), "h": (l.get("imgSize") or {}).get("height")}
                  for l in (m.get("links") or [])[:6] if isinstance(l, dict) and str(l.get("url") or "").lower().startswith("http")])[:3],
    }


def _link_key(u: str) -> str:
    u = re.sub(r"^https?://(www\.)?", "", (u or "").strip().lower()).split("#")[0]
    return u.rstrip("/")


def uniq_links(links: list[dict]) -> list[dict]:
    """Beeper liefert denselben Link manchmal doppelt (kurze und lange Adresse, mit/ohne www) – jede Vorschau nur einmal."""
    out, seen = [], set()
    for l in links:
        k = {_link_key(l["url"])} | ({(l["title"], l["img"])} if l["title"] else set())
        if k & seen:
            continue
        seen |= k
        out.append(l)
    return out


@router.get("/health", include_in_schema=False)
async def health():
    return {"ok": True}


_search_cache: dict[str, tuple[float, list[dict], str | None]] = {}
SEARCH_TTL = 30   # Sekunden; nur Suchen, die normale Liste bleibt immer frisch


# ---------------- Chatliste fertig im Speicher ----------------
# Der Hintergrund-Abgleich (live.py) baut die erste Seite der Liste ohnehin regelmäßig – auch bei geschlossener App. Die App bekommt
# beim Öffnen diesen Stand sofort, statt dass erst Beeper gefragt wird (kalt bis ~2 s: Vorschau, Beeper-Sammelchats, Snaps).
# Nach jeder Änderung über die App (alles außer GET, siehe main.py) wird beim nächsten Abruf frisch gebaut; die Generation
# verhindert, dass ein Bau, der vor der Änderung begonnen hat, danach als frisch gilt.
_snap: dict = {"t": 0.0, "out": None, "gen": 0, "clean": False}
SNAP_MAX_AGE = 0.0   # setzt live.loop: etwa doppelter Abfrageabstand; 0 = Abgleich läuft nicht, immer frisch bauen


def list_dirty() -> None:
    _snap["gen"] += 1
    _snap["clean"] = False


def _copy(out: dict) -> dict:
    return json.loads(json.dumps(out))


def snapshot(max_age: float | None = None) -> dict | None:
    """Gemerkte erste Seite (Kopie), wenn sauber und jung genug; sonst None."""
    age = SNAP_MAX_AGE if max_age is None else max_age
    if _snap["out"] is not None and _snap["clean"] and age > 0 and time.monotonic() - _snap["t"] < age:
        out = _copy(_snap["out"])
        from . import whatsapp
        whatsapp.apply_list(out["items"])
        return out
    return None


async def build_first_page() -> dict:
    """Erste Seite frisch von Beeper bauen und merken (Abgleich und App teilen sie)."""
    gen = _snap["gen"]
    out = await build_list()
    _snap.update(t=time.monotonic(), out=_copy(out), clean=_snap["gen"] == gen)
    return out


# Tote Chats: Das Gerät merkt sich jeden Chat, der einmal in der Liste stand (Verzeichnis für die Suche). Löscht oder ersetzt
# Beeper einen Chat (z. B. Signal neu verbunden), stünde der alte bei der Suche weiter doppelt da und ließe sich nicht öffnen.
# Die App fragt hier nach, welche ihrer gemerkten Chats Beeper nicht mehr kennt (404), und wirft sie raus.
_alive_cache: dict[str, tuple[float, bool]] = {}
ALIVE_TTL = 3600


class Alive(BaseModel):
    ids: list[str] = Field(default_factory=list, max_length=100)


async def chat_alive(cid: str) -> bool:
    """False nur, wenn Beeper den Chat sicher nicht mehr kennt (404) – bei Fehlern lieber behalten."""
    hit = _alive_cache.get(cid)
    if hit and time.monotonic() - hit[0] < ALIVE_TTL:
        return hit[1]
    try:
        async with _nets_sem:
            r = await rest_get(f"/v1/chats/{quote(cid, safe='')}")
    except HTTPException:
        return True
    if r.status_code >= 500:
        return True
    ok = r.status_code != 404
    if len(_alive_cache) > 3000:
        _alive_cache.clear()
    _alive_cache[cid] = (time.monotonic(), ok)
    return ok


@router.post("/chats/alive")
async def chats_alive(body: Alive):
    ids = list(dict.fromkeys(str(i)[:300] for i in body.ids if i and str(i) != "ida" and not str(i).startswith(("untis:", "kept:"))))
    alive = await asyncio.gather(*(chat_alive(i) for i in ids))
    return {"gone": [i for i, ok in zip(ids, alive) if not ok]}


@router.get("/chats")
async def chats(q: str = "", unread: bool = False, inbox: str = "primary", cursor: str = ""):
    first = not q.strip() and not unread and inbox == "primary" and not cursor
    if not first:
        return await build_list(q, unread, inbox, cursor)
    if (hit := snapshot()) is not None:
        return hit
    try:
        return await build_first_page()
    except HTTPException:
        if _snap["out"] is not None:   # Beeper hakt gerade: lieber den letzten Stand als gar nichts
            return _copy(_snap["out"])
        raise


async def build_list(q: str = "", unread: bool = False, inbox: str = "primary", cursor: str = "") -> dict:
    s = get_settings()
    args = {"limit": s.page_size, "query": q.strip()[:100], "unreadOnly": True if unread else None,
            "inbox": inbox if inbox in ("primary", "low-priority", "archive") else None}
    if cursor:
        args.update(cursor=cursor[:300], direction="before")
    key = repr(sorted(args.items())) if args["query"] else ""
    hit = _search_cache.get(key) if key else None
    if hit and time.monotonic() - hit[0] < SEARCH_TTL:
        items, nxt = [dict(c) for c in hit[1]], hit[2]
    else:
        items, nxt = parse_chats(await call(beeper().text, "search_chats", args))
        if key:
            if len(_search_cache) > 200:
                _search_cache.clear()
            _search_cache[key] = (time.monotonic(), [dict(c) for c in items], nxt)
    # Bis hierher hat Beeper geliefert (Reihenfolge nach letzter Aktivität). Danach rutschen manche Chats auf eine ältere Zeit
    # (Snapchat nur mit Snaps, gelöschte letzte Nachricht) – die App zeigt Älteres als edge erst, wenn die nächste Seite da ist,
    # sonst tauchen beim Nachladen neue Chats mitten in der Liste auf statt unten.
    edge = min((c["at"] for c in items if c.get("at")), default=None) if nxt else None
    try:
        prev = {k: c.get("preview") for c in await rest_chats() for k in (c.get("localChatID"), c.get("id")) if k}
    except HTTPException:
        prev = {}
    for c in items:
        c["last"] = preview(prev.get(c["id"]), c.get("type") == "group")
    items = await skip_deleted(items, prev)
    items = await split_merged(items, with_last=True)
    await fill_nets(items)
    if push.snaps_quiet():
        items = await quiet_snaps(items)
    await fill_kinds(items)
    apply_read_hold(items)
    apply_ro(items)
    from . import whatsapp
    whatsapp.apply_list(items)
    if unread:
        items = [c for c in items if c["unread"]]
    try:   # „Chat löschen“ (keep.py): ausgeblendet, bis eine neue Nachricht kommt; die Suche findet ihn aber (neu anschreiben)
        items = items if q else store.drop_hidden(items)
    except Exception as e:  # noqa: BLE001
        log.warning("Gelöschte Chats nicht lesbar: %s", e)
    return {"items": items, "next": nxt, "edge": edge}


# ---------------- Snaps still (Einstellung): bei Snapchat zählen nur echte Nachrichten, keine Snaps ----------------
# Ein Snap kommt bei Beeper als Bild/Video ohne Text an (fremde ungeöffnet sogar ohne Anhang, eigene als SNAP-….jpg); dazu Hinweise
# wie „Your Snapstreak ended“. Solche Chats rutschen nicht nach oben, zählen nicht als ungelesen und melden sich nicht.
_snap_cache: dict[str, tuple[str, dict]] = {}   # Chat → (letzte Aktivität, {at, unread, last})
_snap_sem = asyncio.Semaphore(6)


def is_snap(m: dict) -> bool:
    if m.get("_is_snap"):
        return True
    t = (m.get("type") or "").upper()
    if t == "NOTICE":
        return True
    if t not in ("IMAGE", "VIDEO") or (m.get("text") or "").strip():
        return False
    att = [a for a in m.get("attachments") or [] if isinstance(a, dict)]
    return all((a.get("fileName") or "").upper().startswith("SNAP-") for a in att)


async def _snap_state(c: dict) -> dict | None:
    key = f'{c["at"]}|{c.get("unread") or 0}'   # gelesen ändert die Zeit nicht, aber Beepers Zähler
    hit = _snap_cache.get(c["id"])
    if hit and hit[0] == key:
        return hit[1]
    async with _snap_sem:
        try:
            d = await fetch_messages(c["id"], "", "before")
        except HTTPException:
            return None
    msgs = sorted((m for m in d.get("items", []) if isinstance(m, dict) and (m.get("type") or "").upper() != "REACTION"),
                  key=lambda m: m.get("timestamp") or "", reverse=True)
    if not msgs:
        return None
    real = [m for m in msgs if not is_snap(m) and not (c.get("type") == "single" and is_member_noise(m))]
    st = {"at": real[0].get("timestamp") if real else msgs[-1].get("timestamp") or "",   # nur Snaps: hinter den ältesten geladenen
          "unread": sum(1 for m in real if m.get("isUnread") and not m.get("isSender")),
          # neue Snaps trotzdem anzeigen (leiser Hinweis in der Liste), nur ohne Meldung, Zähler und Hochrutschen
          "snaps": sum(1 for m in msgs if m.get("isUnread") and not m.get("isSender") and is_snap(m) and (m.get("type") or "").upper() != "NOTICE"),
          "last": real[0] if real else None}
    if len(_snap_cache) > 500:
        _snap_cache.clear()
    _snap_cache[c["id"]] = (key, st)
    return st


async def quiet_snaps(items: list[dict]) -> list[dict]:
    """Snapchat-Chats auf ihre letzte echte Nachricht setzen (Zeit, Ungelesen, Vorschau) und die Liste danach neu sortieren."""
    snaps = [c for c in items if "snapchat" in (c.get("network") or "")]
    if not snaps:
        return items
    for c, st in zip(snaps, await asyncio.gather(*(_snap_state(c) for c in snaps))):
        if not st:
            continue
        c["at"], c["unread"], c["snaps"] = st["at"] or c["at"], st["unread"], st.get("snaps", 0)
        if "last" in c:
            c["last"] = preview(st["last"], c.get("type") == "group")
    return sorted(items, key=lambda c: c.get("at") or "", reverse=True)


# ---------------- Gelöschte letzte Nachricht: der Chat steht dort, wo er ohne sie stünde ----------------
# Nach „Löschen“ meldet Beeper eine Weile noch die gelöschte Nachricht als neueste (Zeit und Vorschau „Du: Sticker“), der Chat stünde oben.
# Ist die Vorschau eine Nachricht, die hier gelöscht wurde (oder die Beeper als gelöscht kennzeichnet), gelten Zeit und Vorschau der
# letzten Nachricht davor. Gemerkt pro Chat + Vorschau-ID, damit nicht jedes Laden der Liste nachschlägt.
_gone: dict[str, set[str]] = {}   # Chat → hier gelöschte Nachrichten-IDs
_gone_fix: dict[tuple[str, str], dict | None] = {}


def mark_gone(chat_id: str, msg_id: str) -> None:
    if len(_gone) > 500:
        _gone.clear()
    _gone.setdefault(str(chat_id), set()).add(str(msg_id))


def last_shown(items: list, gone: set[str] | None = None, single: bool = False) -> dict | None:
    """Neueste Nachricht für die Vorschau: Gelöschtes (bei Beeper oder hier) zählt nicht, Reaktionen schon – außer auf Gelöschtes
    oder auf etwas, das nicht mitgeladen ist (dann wüsste die Vorschau nicht, worauf). fill_kinds macht daraus „hat auf … mit 🙏 reagiert“."""
    gone = gone or set()
    by = {str(m.get("id")): m for m in items if isinstance(m, dict)}
    dead = lambda m: bool(m.get("isDeleted")) or str(m.get("id")) in gone or (single and is_member_noise(m))   # noqa: E731
    for m in sorted(by.values(), key=lambda m: m.get("timestamp") or "", reverse=True):
        if dead(m):
            continue
        if (m.get("type") or "").upper() == "REACTION":
            to = by.get(str(m.get("linkedMessageID") or ""))
            if not to or dead(to):
                continue
        return m
    return None


async def _before_gone(chat_id: str, pid: str, single: bool = False) -> dict | None:
    key = (chat_id, pid)
    if key in _gone_fix:
        return _gone_fix[key]
    try:
        d = await fetch_messages(chat_id, "", "before")
    except HTTPException:
        return None
    out = last_shown(d.get("items", []), _gone.get(chat_id, set()), single)
    if len(_gone_fix) > 500:
        _gone_fix.clear()
    _gone_fix[key] = out
    return out


async def skip_deleted(items: list[dict], prev: dict) -> list[dict]:
    todo = []
    for c in items:
        p = prev.get(c["id"])
        if isinstance(p, dict) and p.get("id") and (p.get("isDeleted") or str(p["id"]) in _gone.get(str(c["id"]), set())
                                                    or (c.get("type") == "single" and MEMBER_NOISE.match((p.get("text") or "").strip()))):
            todo.append((c, str(p["id"])))
    if not todo:
        return items
    for (c, pid), m in zip(todo, await asyncio.gather(*(_before_gone(str(c["id"]), pid, c.get("type") == "single") for c, pid in todo), return_exceptions=True)):
        if isinstance(m, dict):
            c["at"] = m.get("timestamp") or c.get("at")
            c["last"] = preview(m, c.get("type") == "group")
    return sorted(items, key=lambda c: c.get("at") or "", reverse=True)


_chats_cache: tuple[float, list[dict]] | None = None


async def rest_chats_safe() -> list[dict]:
    """rest_chats mit lokaler ID als „id“; leer, wenn Beeper gerade nicht antwortet."""
    try:
        return [{**c, "id": str(c.get("localChatID") or c["id"])} for c in await rest_chats() if c.get("id")]
    except HTTPException:
        return []


async def rest_chats() -> list[dict]:
    """Die neuesten 200 Chats aus der REST-API (Vorschau, Pins) – 5 s gemerkt, die Liste lädt oft hintereinander."""
    global _chats_cache
    if _chats_cache and time.monotonic() - _chats_cache[0] < 5:
        return _chats_cache[1]
    r = await rest_get("/v1/chats", limit=200)
    if r.status_code != 200:
        raise HTTPException(502, "Beeper: Chats nicht lesbar")
    _chats_cache = (time.monotonic(), [c for c in r.json().get("items", []) if isinstance(c, dict)])
    try:
        note_ro(_chats_cache[1])
    except Exception as e:  # noqa: BLE001 – darf die Liste nie verhindern
        log.warning("Kanäle nicht merkbar: %s", e)
    return _chats_cache[1]


# Sammelchats von Beeper (mehrere Chats in Beeper zu einem verbunden) haben selbst kein Netzwerk (Konto „matrix“, in der Liste leer) –
# die App hätte „Chat“ gezeigt. Stattdessen: die Konten der Chats dahinter, getrennt mit „|“ („whatsapp.49…|instagramgo.178…“).
# Reihenfolge wie bei Beeper; das Frontend nimmt das erste fürs Abzeichen und zählt alle auf. Auch ein Chat, den Beeper nicht mehr kennt, bleibt leer.
BEEPER_ONLY = ("", "matrix", "beeper", "hungryserv")
_nets_cache: dict[str, tuple[float, str]] = {}
NETS_TTL = 3600
_nets_sem = asyncio.Semaphore(6)


async def beeper_nets(chat_id: str) -> str:
    """„konto1|konto2“ eines Beeper-Sammelchats, sonst „“ (kein Sammelchat / nicht gefunden)."""
    hit = _nets_cache.get(chat_id)
    if hit and time.monotonic() - hit[0] < (NETS_TTL if hit[1] else 600):
        return hit[1]
    out = ""
    try:
        async with _nets_sem:
            r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}")
            subs = [x for x in ((r.json().get("merge") or {}).get("chatIDs") or []) if isinstance(x, str)] if r.status_code < 400 else []

            async def acc(sid: str) -> str:
                g = await rest_get(f"/v1/chats/{quote(sid, safe='')}")
                return str((g.json() if g.status_code < 400 else {}).get("accountID") or "").lower()
            nets = [a for a in await asyncio.gather(*(acc(s) for s in subs)) if a and a not in BEEPER_ONLY]
        out = "|".join(dict.fromkeys(nets))
    except (HTTPException, ValueError):
        return ""   # nicht merken: beim nächsten Mal noch einmal versuchen
    if len(_nets_cache) > 2000:
        _nets_cache.clear()
    _nets_cache[chat_id] = (time.monotonic(), out)
    return out


async def fill_nets(items: list[dict]) -> list[dict]:
    """Setzt bei Beeper-Sammelchats ohne eigenes Netzwerk die Konten der Chats dahinter (siehe beeper_nets)."""
    todo = [c for c in items if (c.get("network") or "").lower() in BEEPER_ONLY and re.fullmatch(r"\d{1,12}", str(c.get("id") or ""))]
    for c, n in zip(todo, await asyncio.gather(*(beeper_nets(str(c["id"])) for c in todo))):
        if n:
            c["network"] = n
    return items


# Beeper-Sammelchats aufteilen: Beeper führt Chats derselben Person selbst zusammen (Nils auf Instagram und WhatsApp → ein Chat
# „Nils“ ohne eigenes Netzwerk). Die App zeigt stattdessen die Chats dahinter einzeln – zusammenführen kann man sie dann selbst
# (store.merge), mit Wahl, worüber gesendet wird. Beeper selbst bleibt unberührt. Gemerkt pro Sammelchat, solange sich dessen
# letzte Aktivität und Ungelesen-Zahl nicht ändern – die Live-Abfrage alle paar Sekunden kostet so keine zusätzlichen Aufrufe.
_subs_cache: dict[str, tuple[str, list[dict] | None]] = {}
_last_cache: dict[str, tuple[str, dict | None]] = {}   # Unterchat → (letzte Aktivität, letzte Nachricht)


def maybe_merged(c: dict) -> bool:
    return (c.get("network") or "").lower() in BEEPER_ONLY and bool(re.fullmatch(r"\d{1,12}", str(c.get("id") or "")))


async def _sub_last(sid: str, at: str) -> dict | None:
    """Letzte Nachricht eines Unterchats (für die Vorschau) – Beeper liefert sie dort nicht mit."""
    hit = _last_cache.get(sid)
    if hit and hit[0] == at:
        return hit[1]
    try:
        d = await fetch_messages(sid, "", "before")
        out = last_shown(d.get("items", []))
    except HTTPException:
        return None
    if len(_last_cache) > 1000:
        _last_cache.clear()
    _last_cache[sid] = (at, out)
    return out


async def beeper_subs(c: dict) -> list[dict] | None:
    """Die Chats hinter einem Beeper-Sammelchat als eigene Listeneinträge; None = kein Sammelchat oder nicht lesbar (dann bleibt er)."""
    key = f'{c.get("at") or ""}|{c.get("unread") or 0}'
    hit = _subs_cache.get(str(c["id"]))
    if hit and hit[0] == key:
        return [dict(x) for x in hit[1]] if hit[1] else None
    try:
        async with _nets_sem:
            r = await rest_get(f"/v1/chats/{quote(str(c['id']), safe='')}")
        top = r.json() if r.status_code < 400 else {}
        ids = [x for x in ((top.get("merge") or {}).get("chatIDs") or []) if isinstance(x, str)]
        if not ids:
            out = None
        else:
            async def one(sid: str) -> dict | None:
                async with _nets_sem:
                    g = await rest_get(f"/v1/chats/{quote(sid, safe='')}")
                if g.status_code == 404:
                    return None   # verwaister Chat, den Beeper nicht mehr kennt
                if g.status_code >= 400:
                    raise HTTPException(502, "Beeper: Chat nicht lesbar")
                return g.json()
            subs = [d for d in await asyncio.gather(*(one(s) for s in ids)) if isinstance(d, dict) and d.get("id")]
            pv = top.get("preview") if isinstance(top.get("preview"), dict) else None
            out = []
            for d in subs:
                at = d.get("lastActivity") or ""
                last = pv if pv and pv.get("chatID") == d["id"] else await _sub_last(str(d.get("localChatID") or d["id"]), at)
                out.append({"id": str(d.get("localChatID") or d["id"]), "title": (d.get("title") or "").strip() or c.get("title") or "",
                            "network": str(d.get("accountID") or d.get("network") or "").lower(), "type": d.get("type") or c.get("type") or "",
                            "at": at, "unread": int(d.get("unreadCount") or 0) or (1 if d.get("isMarkedUnread") else 0),
                            "muted": bool(d.get("isMuted")), "_last": last, "beeper_merged": str(c["id"])})
            out = out or None
    except (HTTPException, ValueError, httpx.HTTPError):
        return None   # nicht merken: beim nächsten Mal noch einmal versuchen
    if len(_subs_cache) > 500:
        _subs_cache.clear()
    _subs_cache[str(c["id"])] = (key, out)
    return [dict(x) for x in out] if out else None


def _adopted() -> set[str]:
    try:
        v = json.loads(push._kv("beeper_adopted") or "[]")
        return {str(x) for x in v} if isinstance(v, list) else set()
    except ValueError:
        return set()


def adopt_beeper_merges(found: dict[str, tuple[str, list[dict]]]) -> None:
    """Was Beeper zusammengeführt hat, wird einmalig auch in der App zusammengeführt (eigene Gruppe, Name des Beeper-Chats) – danach
    gehört es dir: Auflösen, Umbenennen, Chats herausnehmen; die App führt denselben Beeper-Sammelchat nie wieder zusammen.
    Steckt einer der Chats schon in einer deiner Gruppen, kommen die anderen dort dazu."""
    done = _adopted()
    new = {k: v for k, v in found.items() if k not in done and len(v[1]) >= 2}
    if not new:
        return
    for bid, (title, subs) in new.items():
        try:
            fresh = not any(store.group_of(x["id"]) for x in subs)
            grp = store.merge([{"id": x["id"], "title": x.get("title") or "", "network": x.get("network") or ""} for x in subs])
            if fresh and title:
                store.set_meta(grp, name=title[:100])
            done.add(bid)
        except Exception as e:  # noqa: BLE001 – dann beim nächsten Mal
            log.warning("Beeper-Sammelchat %s übernehmen: %s", bid, e)
    push._kv_set("beeper_adopted", json.dumps(sorted(done)))
    list_dirty()
    bus.publish({"type": "merges"})


async def split_merged(items: list[dict], with_last: bool = False, sort: bool = True, extra: dict | None = None) -> list[dict]:
    """Beeper-Sammelchats in der Liste durch die Chats dahinter ersetzen (doppelte raus, mit sort neu nach Aktivität sortiert).
    with_last: Vorschau („last“) der Unterchats mitliefern; extra: Felder, die jeder Unterchat zusätzlich bekommt (z. B. pinned)."""
    todo = [c for c in items if maybe_merged(c)]
    if not todo:
        return items
    got = dict(zip([c["id"] for c in todo], await asyncio.gather(*(beeper_subs(c) for c in todo))))
    if not any(got.values()):
        return items
    adopt_beeper_merges({c["id"]: (c.get("title") or "", got[c["id"]]) for c in todo if got.get(c["id"])})
    out: list[dict] = []
    seen: set[str] = set()
    for c in items:
        for x in got.get(c["id"]) or [c]:
            if x["id"] in seen:
                continue
            seen.add(x["id"])
            last = x.pop("_last", None)
            if "beeper_merged" in x:
                if with_last:
                    x["last"] = preview(last, x.get("type") == "group")
                x.update(extra or {})
            out.append(x)
    return sorted(out, key=lambda c: c.get("at") or "", reverse=True) if sort else out


def preview(p, group: bool) -> dict | None:
    if not isinstance(p, dict):
        return None
    text = re.sub(r"\s+", " ", plain(p.get("text") or "")).strip()[:140]
    out = {"text": text, "mine": bool(p.get("isSender")), "sender": "" if p.get("isSender") or not group else (p.get("senderName") or "").split(" ")[0][:40],
           "at": p.get("timestamp") or ""}
    if not text and p.get("id"):
        out["_mid"] = str(p["id"])   # für fill_kinds: Reaktion/Sprachnachricht/Foto statt nur „Anhang“
        if p.get("type"):
            out["kind"] = _KINDS.get(str(p["type"]).upper(), "")
    return out


# Vorschau ohne Text: Beeper sagt in der Chatliste nicht, was es ist (Reaktionen kommen als leere Nachricht). Einmal die Nachricht
# nachschlagen und merken (Nachrichten-ID ändert sich nicht): Art der Nachricht, bei Reaktionen Emoji und worauf.
_KINDS = {"VOICE": "Sprachnachricht", "AUDIO": "Audio", "IMAGE": "Foto", "VIDEO": "Video", "FILE": "Datei", "STICKER": "Sticker", "LOCATION": "Standort"}
_kind_cache: dict[tuple[str, str], dict] = {}


async def _kind_of(chat_id: str, mid: str) -> dict:
    if (hit := _kind_cache.get((chat_id, mid))) is not None:
        return hit
    try:
        async with _nets_sem:
            d = await fetch_messages(chat_id, "", "before")
    except HTTPException:
        return {}
    by = {str(m.get("id")): m for m in d.get("items", []) if isinstance(m, dict)}
    m = by.get(mid)
    if not m:
        return {}   # nicht merken: steckt vielleicht im nächsten Abruf
    t = (m.get("type") or "").upper()
    out: dict = {"kind": _KINDS.get(t, "")}
    if t == "REACTION":
        to = by.get(str(m.get("linkedMessageID") or ""))
        out = {"kind": "reaction", "emoji": "", "to": ""}
        if to:
            out["to"] = re.sub(r"\s+", " ", plain(to.get("text") or "")).strip()[:60] or _KINDS.get((to.get("type") or "").upper(), "")
            who = m.get("senderID")
            for r in to.get("reactions") or []:
                if isinstance(r, dict) and r.get("participantID") == who and r.get("emoji", True):
                    out["emoji"] = str(r.get("reactionKey") or "")[:16]
    if len(_kind_cache) > 2000:
        _kind_cache.clear()
    _kind_cache[(chat_id, mid)] = out
    return out


async def fill_kinds(items: list[dict]) -> list[dict]:
    """Vorschauen ohne Text ergänzen (kind, bei Reaktionen emoji/to) – siehe _kind_of."""
    todo = [c for c in items if isinstance(c.get("last"), dict) and c["last"].get("_mid")]
    got = await asyncio.gather(*(_kind_of(str(c["id"]), c["last"]["_mid"]) for c in todo), return_exceptions=True)
    for c, g in zip(todo, got):
        c["last"] = {k: v for k, v in c["last"].items() if k != "_mid"}
        if isinstance(g, dict):
            c["last"].update({k: v for k, v in g.items() if v})
    for c in items:   # übrige (z. B. Sammelchats) ohne interne ID ausliefern
        if isinstance(c.get("last"), dict):
            c["last"].pop("_mid", None)
    return items


@router.get("/chats/{chat_id}/messages")
async def messages(chat_id: str, cursor: str = "", direction: str = "before"):
    if (members := group_members(chat_id)):
        return await group_messages(members, cursor if direction == "before" else "")
    direction = "after" if direction == "after" else "before"
    key = (chat_id, cursor[:300]) if cursor and direction == "before" else None
    from . import igstories
    if key and (hit := _older.get(key)) and time.monotonic() - hit[0] < OLDER_TTL:
        return igstories.inject(chat_id, hit[1], False)   # ältere Seiten ändern sich kaum: "Ältere laden" kommt dann sofort
    d = await add_receipts(chat_id, await fetch_messages(chat_id, cursor[:300], direction))
    out = shape_messages(d, chat_id)
    await mark_failed_edits(chat_id, out["items"])
    caps = await chat_caps(chat_id)
    out["can_edit"] = caps_edit(caps) is not False   # die Seite bietet „Bearbeiten“ nur an, wo das Netzwerk es kann
    out["edit"] = edit_rule(caps)                    # … und nur, solange Zeit und Anzahl es noch erlauben
    if k := ro_of(chat_id):   # chat_caps hat den Chat gerade (oder vor < 1 h) gelesen
        out["read_only"] = True
        if k == "c":   # Kanal: Absender ist der Bridge-Bot – stattdessen der Kanal selbst
            out["channel"] = True
            name = _ro_title.get(chat_id) or ""
            for m in out["items"]:
                if not m.get("mine") and not m.get("sys"):
                    m["sender"] = name
    if key:
        if len(_older) > 400:
            _older.clear()
        _older[key] = (time.monotonic(), out)
    return igstories.inject(chat_id, out, not cursor and direction == "before")


OLDER_TTL = 600
_older: dict[tuple[str, str], tuple[float, dict]] = {}


async def fetch_messages(chat_id: str, cursor: str, direction: str, with_snaps: bool = True) -> dict:
    """Erst die REST-API von Beeper (JSON, ~100 ms), sonst über MCP (gleiche Daten, langsamer)."""
    params = {"cursor": cursor, "direction": direction} if cursor else {}
    d = None
    try:
        r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}/messages", **params)
        if r.status_code == 200 and isinstance((x := r.json()), dict) and "items" in x:
            d = x
    except (HTTPException, ValueError):
        pass
    if d is None:
        args = {"chatID": chat_id, **params}
        try:
            d = json.loads(await call(beeper().text, "list_messages", args))
        except ValueError as e:
            raise HTTPException(502, "Beeper: unerwartete Antwort") from e
    if with_snaps and isinstance(d, dict) and isinstance(d.get("items"), list):
        from . import snapdb   # Snaps zum einmal Ansehen: Beeper liefert sie ohne Anhang – Bild aus Beepers Datenbank (BEEPER_SSH)
        await snapdb.fill(d["items"])
    return d


async def add_receipts(chat_id: str, d: dict) -> dict:
    """Snapchat: Beepers API sagt nicht, ob die andere Person meinen Snap (oder meine Nachricht) geöffnet hat – Beepers Datenbank
    schon (snapdb.receipts). Nur beim Anzeigen eines Chats, nicht bei Export/Verlauf-Sync (dort bräuchte jeder Raum eine Abfrage)."""
    items = d.get("items") if isinstance(d, dict) else None
    if isinstance(items, list) and any(isinstance(m, dict) and m.get("isSender") and "snapchat" in (m.get("accountID") or "") for m in items):
        from . import snapdb
        snapdb.apply(items, await snapdb.receipts(chat_id))
    # Umfragen: Antworten und Stimmen stehen nur in Beepers Datenbank (snapdb.polls) – als m["_poll"] für message()
    if isinstance(items, list) and (pl := [m for m in items if isinstance(m, dict) and is_poll(m) and not m.get("isDeleted")]):
        from . import snapdb
        got = await snapdb.polls([str(m.get("id")) for m in pl])
        if got:
            try:
                people = (await chat_info(chat_id)).get("people") or {}
            except HTTPException:
                people = {}
            for m in pl:
                if (p := got.get(str(m.get("id")))):
                    m["_poll"] = snapdb.shape_poll(p, people)
    return d


def shape_messages(d: dict, chat_id: str = "") -> dict:
    raw = [m for m in d.get("items", []) if (m.get("type") or "").upper() != "REACTION"]
    me = {m["senderID"] for m in raw if m.get("isSender") and m.get("senderID")}
    names = {m["senderID"]: m["senderName"] for m in raw if m.get("senderID") and m.get("senderName") and not m.get("isSender")}
    items = [message(m, me, names) for m in raw]
    items.reverse()   # Beeper liefert neueste zuerst; die Seite will alt → neu
    try:
        store.sync_transcripts(items)   # Sprachnachrichten: gespeicherten Text einsetzen, Beepers eigenen sichern (stt.py)
    except Exception as e:  # noqa: BLE001 – der Merkzettel darf das Laden nie verhindern
        log.warning("Umwandlungen nicht lesbar: %s", e)
    if chat_id:
        items = keep_deleted(chat_id, items)
        try:
            store.mark_agent_sent(chat_id, items)   # von Routinen/Ida gesendet: die Seite zeigt „Gesendet von …“
        except Exception as e:  # noqa: BLE001 – darf das Laden nie verhindern
            log.warning("Agent-Markierung nicht lesbar: %s", e)
        try:
            from . import stats
            stats.record_messages(chat_id, items)
        except Exception as e:  # noqa: BLE001 – Statistik-Speicher darf das Laden nie verhindern
            log.warning("Statistiken nicht merkbar: %s", e)
        from . import stt   # erst hier: stt braucht api
        stt.auto(chat_id, items)   # „Automatisch umwandeln“: neue Sprachnachrichten im Hintergrund
        stt.mark_busy(items)   # was gerade umgewandelt wird, zeigt die Seite als „Wird umgewandelt …“ – auch nach Verlassen oder Neustart
    return {"items": items, "more": bool(d.get("hasMore")), "oldest": d.get("oldestCursor"), "newest": d.get("newestCursor")}


def keep_deleted(chat_id: str, items: list[dict]) -> list[dict]:
    """Merkt sich alle Nachrichten; bei gelöschten hängt es an, was vorher drinstand ("was"), bei bearbeiteten die früheren Fassungen ("prev"). Für mich Gelöschtes fällt raus."""
    try:
        known = store.recall(chat_id, [m["id"] for m in items if m.get("id")])
        store.remember(chat_id, [m for m in items if not m["deleted"]])
        past = store.history(chat_id, [m["id"] for m in items if m.get("id") and m.get("edited")])
    except Exception:  # noqa: BLE001 – der Merkzettel darf das Laden nie verhindern
        return items
    keep_snaps(items)
    out = []
    for m in items:
        k = known.get(str(m["id"]))
        if k and k["hidden"]:
            continue
        if past.get(str(m["id"])) and not m["deleted"]:
            m["prev"] = past[str(m["id"])]   # frühere Fassungen einer bearbeiteten Nachricht, älteste zuerst
        if not m["deleted"] and not m["files"] and not m["text"] and k and k["files"] and _all_saved(k["files"]):
            m["files"] = k["files"]   # Snap: Beeper hat die Datei inzwischen entfernt – gesichert ist sie noch (keep_snaps)
        if m["deleted"]:
            was = k if k and (k["text"] or k["files"]) else m
            m["was"] = {"text": was["text"], "files": was["files"]} if was["text"] or was["files"] else None
            m["text"], m["files"] = "", []
        out.append(m)
    return out


def _all_saved(files: list[dict]) -> bool:
    try:
        return all(f.get("src") and store.has_file(f["src"]) for f in files)
    except Exception:  # noqa: BLE001
        return False


SNAP_FILE = re.compile(r"^SNAP-", re.I)
_snap_saving: set[str] = set()


def keep_snaps(items: list[dict]) -> None:
    """Snaps von anderen mit Datei (SNAP-…, nur nach dem Öffnen in Beeper Desktop vorhanden): im Hintergrund sichern (store.save_file)."""
    for m in items:
        if m.get("mine") or m.get("deleted"):
            continue
        for f in m.get("files") or []:
            src = f.get("src") or ""
            if f.get("kind") in ("image", "video") and SNAP_FILE.match(f.get("name") or "") and src and src not in _snap_saving:
                try:
                    if store.has_file(src):
                        continue
                except Exception:  # noqa: BLE001
                    continue
                _snap_saving.add(src)
                try:
                    asyncio.get_running_loop().create_task(_save_snap(src, f.get("mime") or ""))
                except RuntimeError:   # ohne laufende Schleife (Tests, Skripte): beim nächsten Laden
                    _snap_saving.discard(src)


async def _save_snap(src: str, mime: str) -> None:
    try:
        data, ct = await fetch_media(src, mime)
        store.save_file(src, data, ct)
        log.info("Snap gesichert (%d Bytes)", len(data))
    except Exception as e:  # noqa: BLE001 – nächster Versuch beim nächsten Laden
        log.info("Snap sichern ging nicht: %s", getattr(e, "detail", e))
    finally:
        _snap_saving.discard(src)


# ---------------- Angepinnte Nachrichten (Leiste oben im Chat, wie in WhatsApp) ----------------
PIN_DAYS = 7    # WhatsApp lässt Pins standardmäßig 7 Tage stehen (24 Std., 7 oder 30 Tage wählbar)
PIN_MAX_SHOWN = 3
PIN_NOTICE = re.compile(r"^pinned a message\.?$", re.I)
MSG_ID = re.compile(r"^[\w!:.@=+$-]{1,300}$")


@router.get("/chats/{chat_id}/pins")
async def message_pins(chat_id: str):
    """Angepinnte Nachrichten eines Chats. Beeper hat dafür kein Feld – nur den Hinweis „Pinned a message“ (Typ NOTICE) mit Verweis auf die
    Nachricht (linkedMessageID). Dass ein Pin aufgehoben wurde oder abgelaufen ist, meldet Beeper nicht: darum zählen nur Pins der letzten
    PIN_DAYS Tage, neueste zuerst. Bei zusammengeführten Chats tragen die Nachrichten `chat` und die ID chat~id wie im Verlauf."""
    check_ids(chat_id)
    members = group_members(chat_id)
    after = (datetime.now(timezone.utc) - timedelta(days=PIN_DAYS)).strftime("%Y-%m-%dT%H:%M:%SZ")

    async def one(c: str) -> list[dict]:
        if c.startswith("untis:") or c == "ida":
            return []
        try:
            r = await rest_get("/v1/messages/search", query="pinned", chatIDs=[c], dateAfter=after, limit=20, excludeLowPriority="false")
            hits = r.json().get("items", []) if r.status_code == 200 else []
        except (HTTPException, ValueError):
            return []
        notes = sorted((m for m in hits if isinstance(m, dict) and (m.get("type") or "").upper() == "NOTICE" and PIN_NOTICE.match((m.get("text") or "").strip())
                        and MSG_ID.match(str(m.get("linkedMessageID") or ""))), key=lambda m: m.get("timestamp") or "", reverse=True)
        out, done = [], set()
        for n in notes:
            lid = str(n["linkedMessageID"])
            if lid in done:
                continue
            done.add(lid)
            try:
                r = await rest_get(f"/v1/chats/{quote(c, safe='')}/messages/{quote(lid, safe='')}")
                raw = r.json() if r.status_code == 200 else None
            except (HTTPException, ValueError):
                raw = None
            if not isinstance(raw, dict) or raw.get("isDeleted"):
                continue
            x = message(raw, {raw["senderID"]} if raw.get("isSender") and raw.get("senderID") else set())
            if members:
                x["chat"], x["mid"], x["id"] = c, x["id"], f"{c}~{x['id']}"
            x["pinned_at"], x["pinned_by"] = n.get("timestamp"), n.get("senderName") or ""
            out.append(x)
            if len(out) >= PIN_MAX_SHOWN:
                break
        return out

    items = [x for part in await asyncio.gather(*(one(c) for c in members or [chat_id])) for x in part]
    items.sort(key=lambda x: x.get("pinned_at") or "", reverse=True)
    return {"items": items[:PIN_MAX_SHOWN], "days": PIN_DAYS}


# ---------------- Suche im Chat (Text, Medien, Tag; bei zusammengeführten Chats auf Wunsch nur ein Netzwerk) ----------------
MEDIA_KINDS = ("image", "video", "link", "file")
ISO = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$")


@router.get("/chats/{chat_id}/search")
async def search_chat(chat_id: str, q: str = "", media: str = "", start: str = "", end: str = "", only: str = "", cursor: str = "", bm: str = ""):
    """Nachrichten eines Chats suchen. media: image/video/link/file (Komma), start/end: ISO-Zeit (z. B. ein Tag), only: ein Chat
    der Zusammenführung. Pro Chat höchstens 20 je Seite; cursor gilt pro Chat (bei Zusammenführung zusammen kodiert).
    bm=1: nur gemerkte Nachrichten (aus dem eigenen Speicher, Suchbegriff in Text oder Notiz). Ohne bm findet ein Suchbegriff gemerkte
    Nachrichten zusätzlich über ihre Notiz – die stehen dann ganz oben."""
    check_ids(chat_id)
    ids = group_members(chat_id) or [chat_id]
    if only:
        if only not in ids:
            raise HTTPException(400, "Chat gehört nicht dazu")
        ids = [only]
    kinds = [k for k in media.split(",") if k in MEDIA_KINDS]
    for v in (start, end):
        if v and not ISO.match(v):
            raise HTTPException(400, "Ungültiges Datum")
    if bm in ("1", "true"):
        return {"items": bookmark_hits(ids, q, kinds, start, end), "next": ""}
    base: dict = {"limit": 20, "excludeLowPriority": "false"}
    if q.strip():
        base["query"] = q.strip()[:100]
    if kinds:
        base["mediaTypes"] = kinds
    for k, v in (("dateAfter", start), ("dateBefore", end)):
        if v:
            if not ISO.match(v):
                raise HTTPException(400, "Ungültiges Datum")
            base[k] = v
    if not (q.strip() or kinds or start or end):
        return {"items": [], "next": ""}
    curs = _dec(cursor) if cursor else {}
    todo = [c for c in ids if not cursor or curs.get(c)]

    async def one(c: str) -> tuple[str, dict]:
        if c.startswith("kept:"):   # gesicherter Chat: in der Sicherung suchen
            from . import keep
            return c, {"_untis_items": keep.search(c[len("kept:"):], q, kinds, start, end)}
        if c.startswith("untis:"):
            from . import untis
            d = await untis.messages(c[len("untis:"):], "", "before")
            ql = q.strip().lower()
            hits = []
            for m in reversed(d.get("items") or []):
                if ql and ql not in (m.get("text") or "").lower():
                    continue
                if kinds and not (
                    ("image" in kinds and any(f.get("kind") == "image" for f in m.get("files") or []))
                    or ("video" in kinds and any(f.get("kind") == "video" for f in m.get("files") or []))
                    or ("file" in kinds and any(f.get("kind") not in ("image", "video") for f in m.get("files") or []))
                    or ("link" in kinds and (m.get("links") or "http" in (m.get("text") or "")))
                ):
                    continue
                if start and (m.get("at") or "") < start:
                    continue
                if end and (m.get("at") or "") > end:
                    continue
                hits.append({**m, "chat": c})
            return c, {"_untis_items": hits[:20]}
        params = {**base, "chatIDs": [c], **({"cursor": curs[c][:300], "direction": "before"} if curs.get(c) else {})}
        r = await rest_get("/v1/messages/search", **params)
        if r.status_code != 200:
            raise HTTPException(502, "Beeper: Suche ging nicht")
        return c, r.json()

    got = await asyncio.gather(*(one(c) for c in todo))
    items, nxt = [], {}
    for c, d in got:
        if "_untis_items" in d:
            items.extend(d["_untis_items"])
            continue
        raw = [m for m in d.get("items", []) if isinstance(m, dict) and (m.get("type") or "").upper() != "REACTION"]
        me = {m["senderID"] for m in raw if m.get("isSender") and m.get("senderID")}
        for m in raw:
            x = message(m, me)
            x["chat"] = c
            items.append(x)
        if d.get("hasMore") and d.get("oldestCursor"):
            nxt[c] = d["oldestCursor"]
    items.sort(key=lambda x: x["at"] or "", reverse=True)   # neueste zuerst
    if q.strip() and not cursor:   # gemerkte, die nur über ihre Notiz passen, vorne dazu (nur auf der ersten Seite)
        have = {(x.get("chat"), x.get("id")) for x in items}
        extra = [x for x in bookmark_hits(ids, q, kinds, start, end, notes_only=True) if (x["chat"], x["id"]) not in have]
        items = extra + items
    return {"items": items, "next": _enc(nxt) if nxt else ""}


# ---------------- Gemerkte Nachrichten (Lesezeichen, nur hier in IDA Chats) ----------------
def _kind_ok(m: dict, kinds: list[str]) -> bool:
    fs = m.get("files") or []
    return not kinds or (
        ("image" in kinds and any(f.get("kind") == "image" for f in fs))
        or ("video" in kinds and any(f.get("kind") == "video" for f in fs))
        or ("file" in kinds and any(f.get("kind") not in ("image", "video") for f in fs))
        or ("link" in kinds and bool(m.get("links") or "http" in (m.get("text") or ""))))


def bookmark_hits(ids: list[str], q: str, kinds: list[str], start: str = "", end: str = "", notes_only: bool = False) -> list[dict]:
    """Gemerkte Nachrichten dieser Chats als Suchtreffer (wie /search: id = echte ID, chat daneben), mit `bookmark` (Notiz).
    Jedes Wort des Suchbegriffs muss in Text, Dateiname oder Notiz vorkommen; notes_only: mindestens eins nur in der Notiz."""
    words = [w for w in q.lower().split() if w][:10]
    out = []
    for b in store.bookmarks(ids):
        m = dict(b["msg"] or {})
        m.setdefault("files", [])
        m.setdefault("reactions", [])
        m.update({"chat": b["chat"], "id": b["id"], "at": m.get("at") or b["at"], "bookmark": {"note": b["note"], "saved": b["saved"]}})
        m.pop("mid", None)
        note = b["note"].lower()
        body = " ".join([str(m.get("text") or "")] + [str(f.get("name") or "") for f in m["files"] if isinstance(f, dict)]).lower()
        if words and not all(w in body or w in note for w in words):
            continue
        if notes_only and not any(w in note and w not in body for w in words):
            continue
        if not _kind_ok(m, kinds) or (start and (m["at"] or "") < start) or (end and (m["at"] or "") > end):
            continue
        out.append(m)
    return out


class Bookmark(BaseModel):
    msg: dict | None = None            # Kopie der Nachricht (beim Merken); fehlt sie, bleibt die gespeicherte
    note: str | None = Field(None, max_length=store.MAX_NOTE)


@router.get("/bookmarks")
async def bookmark_list():
    """Alle gemerkten Nachrichten ohne Kopie (Chat, ID, Notiz) – das Gerät holt das beim Start und beim Zurückholen der App."""
    return {"items": store.bookmarks(full=False)}


@router.get("/chats/{chat_id}/bookmarks")
async def chat_bookmarks(chat_id: str):
    """Gemerkte Nachrichten eines Chats (bei Zusammenführung aller Chats darin), neueste zuerst – für die Info-Seite."""
    check_ids(chat_id)
    return {"items": bookmark_hits(group_members(chat_id) or [chat_id], "", [])}


@router.put("/bookmarks/{chat_id}/{msg_id}")
async def bookmark_save(chat_id: str, msg_id: str, body: Bookmark):
    check_ids(chat_id, msg_id)
    if body.msg is None and body.note is None:
        raise HTTPException(400, "Nichts zu speichern")
    msg = {k: v for k, v in (body.msg or {}).items() if k not in ("pending", "pendingFile", "progress", "bookmark")} if body.msg is not None else None
    return store.save_bookmark(chat_id, msg_id, msg, body.note)


@router.delete("/bookmarks/{chat_id}/{msg_id}")
async def bookmark_delete(chat_id: str, msg_id: str):
    check_ids(chat_id, msg_id)
    store.del_bookmark(chat_id, msg_id)
    return {"ok": True}


# ---------------- Zusammengeführte Chats (nur hier in IDA Chats, Beeper weiß davon nichts) ----------------
def group_members(chat_id: str) -> list[str]:
    try:
        g = store.groups().get(chat_id)
    except Exception:  # noqa: BLE001
        return []
    return [m["id"] for m in g] if g else []


def _enc(d: dict) -> str:
    return base64.urlsafe_b64encode(json.dumps(d, separators=(",", ":")).encode()).decode()


def _dec(c: str) -> dict:
    try:
        d = json.loads(base64.urlsafe_b64decode(c.encode()))
        return {str(k): str(v) for k, v in d.items()} if isinstance(d, dict) else {}
    except (ValueError, TypeError):
        return {}


async def group_messages(members: list[str], cursor: str) -> dict:
    """Alle Chats der Gruppe als ein Verlauf. Jede Nachricht trägt ihren Chat ("chat") und die echte ID ("mid");
    "id" ist chat~id, weil IDs nur pro Chat eindeutig sind. Der Cursor merkt sich pro Chat, wie weit zurück geladen ist."""
    cur = _dec(cursor[:8000]) if cursor else {c: "" for c in members}
    todo = [c for c in members if c in cur]

    async def one(c: str):
        try:
            if c.startswith("untis:"):
                from . import untis
                return c, await untis.messages(c[len("untis:"):], cur[c][:300], "before")
            p = shape_messages(await add_receipts(c, await fetch_messages(c, cur[c][:300], "before")), c)
            await mark_failed_edits(c, p["items"])
            from . import igstories
            return c, igstories.inject(c, p, not cur[c])
        except HTTPException:
            return c, None
    pages = await asyncio.gather(*(one(c) for c in todo))
    if all(p is None for _, p in pages) and pages:
        raise HTTPException(502, "Beeper: Chats nicht lesbar")
    # Lücken vermeiden: Jede App liefert ihre neueste Seite. Hat eine App noch ältere Seiten, reicht ihr Verlauf erst bis zu ihrer
    # ältesten geladenen Nachricht (Grenze). Ältere Nachrichten anderer Apps stünden sonst über dieser Lücke – es sähe so aus, als
    # fehlten Nachrichten (z. B. WhatsApp-Sprachnachrichten zwischen einem Instagram-Beitrag vom 26. und WhatsApp ab dem 29.).
    # Solche älteren Nachrichten kommen erst beim Weiterblättern: der Cursor der App setzt bei ihrer ältesten gezeigten Nachricht an.
    edge = max((min(m.get("at") or "" for m in p["items"]) for _, p in pages if p and p["more"] and p["oldest"] and p["items"]), default="")
    if edge:
        for c, p in pages:
            if not p or not p["items"]:
                continue
            # Eingemischte Instagram-Storys haben keinen Cursor (sk). Liegen sie zeitlich bei den abgeschnittenen Nachrichten, kommen sie
            # mit deren Seite wieder (inject nimmt deren Zeitraum) – blieben sie hier, stünden sie ganz oben, und alles Weitergeblätterte
            # landete darunter mitten im schon sichtbaren Verlauf (der Chat springt beim Hochscrollen).
            cut = max((m.get("at") or "" for m in p["items"] if m.get("sk") and (m.get("at") or "") < edge), default="")
            keep = [m for m in p["items"] if (m.get("at") or "") >= edge or (not m.get("sk") and (not str(m.get("id", "")).startswith("igs:") or (cut and (m.get("at") or "") > cut)))]
            if len(keep) == len(p["items"]):
                continue
            ks = [m["sk"] for m in keep if m.get("sk")]
            p["items"], p["more"] = keep, True
            p["oldest"] = min(ks, key=lambda k: (len(k), k)) if ks else cur.get(c, "")
    items, nxt = [], {}
    for c, p in pages:
        if not p:
            continue
        for m in p["items"]:
            m["chat"], m["mid"], m["id"] = c, m["id"], f"{c}~{m['id']}"
            if m.get("reply_to"):
                m["reply_to"] = f"{c}~{m['reply_to']}"
        items += p["items"]
        if p["more"] and (p["oldest"] or p["oldest"] == ""):   # "" = diese App noch einmal von vorn (nichts davon gezeigt)
            nxt[c] = p["oldest"] or ""
    items.sort(key=lambda m: m.get("at") or "")
    # Bearbeiten je Chat (zusammengeführt kann ein Teil z. B. Snapchat sein, das gar nicht bearbeiten kann); chat_caps ist 1 h gemerkt
    caps = await asyncio.gather(*(chat_caps(c) for c, p in pages if p))
    edit_by = {c: r for (c, _), cp in zip([x for x in pages if x[1]], caps) if (r := edit_rule(cp))}
    return {"items": items, "more": bool(nxt), "oldest": _enc(nxt) if nxt else None, "newest": None, "edit_by": edit_by}


class MergeChat(BaseModel):
    id: str = Field(min_length=1, max_length=300)
    title: str = Field("", max_length=300)
    network: str = Field("", max_length=100)


class Merge(BaseModel):
    chats: list[MergeChat] = Field(min_length=2, max_length=10)


@router.get("/merges")
async def merges():
    groups = store.groups()
    # Beeper-Sammelchats in einer Gruppe (von früher oder aus einem alten Eintrag am Handy): an ihrer Stelle die Chats dahinter,
    # sonst käme ihr Verlauf doppelt (Sammelchat + Chat dahinter). Am gespeicherten Netzwerk erkennt man sie nicht sicher – darum
    # jeden noch unbekannten Chat einmal bei Beeper nachsehen; was kein Sammelchat ist, wird gemerkt und nicht wieder gefragt.
    if await expand_beeper_members([m["id"] for ms in groups.values() for m in ms]):
        groups = store.groups()
    meta = store.metas()
    await fill_nets([m for ms in groups.values() for m in ms])   # gespeichert ist ggf. noch „“ von einem Beeper-Sammelchat
    return {"items": [{"id": g, "chats": m, **meta.get(g, {"name": "", "avatar": "", "send": ""})} for g, m in groups.items()]}


class MergeMeta(BaseModel):
    name: str | None = Field(None, max_length=100)
    avatar: str | None = Field(None, max_length=300)   # "" = erster Chat
    send: str | None = Field(None, max_length=300)     # "" = automatisch (Chat der letzten eingehenden Nachricht)


@router.patch("/merges/{grp}")
async def merge_settings(grp: str, body: MergeMeta):
    g = store.groups().get(grp)
    if not g:
        raise HTTPException(404, "Keine zusammengeführten Chats")
    ids = {m["id"] for m in g}
    for v in (body.avatar, body.send):
        if v and v not in ids:
            raise HTTPException(400, "Chat gehört nicht dazu")
    store.set_meta(grp, name=body.name.strip() if body.name is not None else None, avatar=body.avatar, send=body.send)
    from . import stats
    stats.invalidate_overview()
    bus.publish({"type": "merges"})
    return {"ok": True}


@router.post("/merges")
async def merge(body: Merge):
    check_ids(*[c.id for c in body.chats])
    grp = store.merge([c.model_dump() for c in body.chats])
    await expand_beeper_members([c.id for c in body.chats])   # ein Beeper-Sammelchat kommt als die Chats dahinter in die Gruppe
    from . import stats
    stats.invalidate_overview()
    return {"ok": True, "id": store.group_of(grp) or grp}


_not_merged: set[str] = set()


async def expand_beeper_members(ids: list[str]) -> bool:
    """Beeper-Sammelchats unter diesen Gruppenmitgliedern durch die Chats dahinter ersetzen (store.replace_member). True = etwas geändert."""
    todo = list(dict.fromkeys(i for i in ids if re.fullmatch(r"\d{1,12}", i) and i not in _not_merged))
    if not todo:
        return False
    cur = {c["id"]: c for c in await rest_chats_safe()}
    got = await asyncio.gather(*(beeper_subs({"id": i, "at": cur.get(i, {}).get("lastActivity", ""), "unread": cur.get(i, {}).get("unreadCount", 0)})
                                 for i in todo))
    changed = False
    for i, subs in zip(todo, got):
        if subs:
            store.replace_member(i, subs)
            changed = True
        elif i in _subs_cache:   # sicher kein Sammelchat (bei einem Fehler steht nichts im Gedächtnis: nächstes Mal noch einmal)
            _not_merged.add(i)
    return changed


@router.delete("/merges/{grp}")
async def unmerge(grp: str, chat: str = ""):
    check_ids(grp, *([chat] if chat else []))
    res = store.split(grp, chat or None)
    from . import stats
    stats.invalidate_overview()
    return {"ok": True, "id": res}


class DeadOp(BaseModel):
    grp: str = Field(min_length=1, max_length=300)
    old: str = Field(min_length=1, max_length=300)
    new: MergeChat | None = None


class DeadReplace(BaseModel):
    ops: list[DeadOp] = Field(min_length=1, max_length=100)


async def _live_for_dead(need_nets: set[str]) -> list[dict]:
    """Aktuelle Chats aus Beeper holen – erst die letzten 200, dazu pro betroffener App bis zu 200, damit ältere Snapchat-/Signal-Chats nicht fehlen."""
    by: dict[str, dict] = {}

    def add(c: dict) -> None:
        if not isinstance(c, dict) or not c.get("id"):
            return
        cid = str(c.get("localChatID") or c["id"])
        cur = by.get(cid)
        row = {"id": cid, "title": (c.get("title") or "").strip(), "network": str(c.get("accountID") or c.get("network") or ""),
               "type": c.get("type") or "", "at": c.get("lastActivity") or "", "archived": bool(c.get("isArchived"))}
        if not cur or (row["at"] or "") > (cur["at"] or ""):
            by[cid] = row

    for c in await rest_chats_safe():
        add(c)
    if need_nets:
        from . import org
        try:
            r = await rest_get("/v1/accounts")
            raw_accs = r.json() if r.status_code == 200 else []
            if isinstance(raw_accs, dict):
                raw_accs = raw_accs.get("items") or []
            accs = [str(a.get("accountID") or a.get("id") or "") for a in raw_accs
                    if isinstance(a, dict) and org.net_key(str(a.get("accountID") or a.get("network") or a.get("id") or "")) in need_nets]
        except (HTTPException, ValueError):
            accs = []

        async def fetch_acc(aid: str) -> list[dict]:
            try:
                async with _nets_sem:
                    ra = await rest_get("/v1/chats", accountIDs=[aid], limit=200)
                return [x for x in (ra.json().get("items") or []) if isinstance(x, dict)] if ra.status_code == 200 else []
            except (HTTPException, ValueError):
                return []

        for chunk in await asyncio.gather(*(fetch_acc(a) for a in accs if a)):
            for c in chunk:
                add(c)
    return list(by.values())


@router.get("/merges/dead")
async def dead_merges(fresh: bool = False):
    """Tote Chats (404 in Beeper) in Zusammenführungen finden und passende lebende Chats derselben App vorschlagen."""
    from . import org
    groups = store.groups()
    if not groups:
        return {"items": []}
    meta = store.metas()
    await fill_nets([m for ms in groups.values() for m in ms])
    need_nets = {k for ms in groups.values() for m in ms if (k := org.net_key(m["network"])) and k not in org.SKIP_NETS}
    live = await _live_for_dead(need_nets)
    live_by = {c["id"]: c for c in live}

    member_ids = list(dict.fromkeys(m["id"] for ms in groups.values() for m in ms
                                    if m["id"] != "ida" and not m["id"].startswith(("untis:", "kept:"))))
    check = [mid for mid in member_ids if mid not in live_by]
    if fresh:
        for mid in check:
            _alive_cache.pop(mid, None)
    alive_res = await asyncio.gather(*(chat_alive(mid) for mid in check)) if check else []
    alive = {mid: True for mid in live_by}
    alive.update(zip(check, alive_res))

    all_grouped = {m["id"] for ms in groups.values() for m in ms}
    pool = [c for c in live if c["id"] not in all_grouped and not c["archived"]]
    pool_norm = [(c, org.net_key(c["network"]), org.norm_name(c["title"])) for c in pool]

    items: list[dict] = []
    for grp, ms in groups.items():
        dead = [m for m in ms if m["id"] in alive and not alive[m["id"]]]
        if not dead:
            continue
        live_ms = [m for m in ms if alive.get(m["id"], True)]
        live_nets = {org.net_key(m["network"]) for m in live_ms if org.net_key(m["network"]) not in org.SKIP_NETS}
        gname = meta.get(grp, {}).get("name") or ""
        mtype = next((live_by[m["id"]]["type"] for m in live_ms if m["id"] in live_by and live_by[m["id"]].get("type")), "")
        grp_title = gname or next((m["title"] for m in live_ms if m["title"]), "") or next((m["title"] for m in ms if m["title"]), grp)
        for m in dead:
            wnet = org.net_key(m["network"])
            already = bool(wnet and wnet not in org.SKIP_NETS and wnet in live_nets)
            refs: list[tuple[str, float]] = []
            onorm = org.norm_name(m["title"])
            if len(onorm) >= 2:
                refs.append((onorm, 1.0))
            for alt in [gname, *(x["title"] for x in live_ms)]:
                an = org.norm_name(alt)
                if len(an) >= 2 and all(an != r[0] for r in refs):
                    refs.append((an, 0.95))
            cands: list[dict] = []
            if refs:
                for c, cnet, cnorm in pool_norm:
                    if len(cnorm) < 2:
                        continue
                    if wnet and wnet not in org.SKIP_NETS and cnet != wnet:
                        continue
                    if mtype and c["type"] and c["type"] != mtype:
                        continue
                    best_s = 0.0
                    for rnorm, w in refs:
                        s, _ = org._score({"norm": rnorm, "type": mtype or "single"}, {"norm": cnorm, "type": c["type"] or "single"})
                        if not s:
                            r = difflib.SequenceMatcher(None, rnorm, cnorm).ratio()
                            if r >= 0.65 and min(len(rnorm), len(cnorm)) >= 4:
                                s = r * 0.85
                        best_s = max(best_s, s * w)
                    if best_s >= 0.45:
                        cands.append({"id": c["id"], "title": c["title"], "network": c["network"], "at": c["at"], "score": round(best_s, 3)})
                cands.sort(key=lambda x: (x["score"], x["at"]), reverse=True)
                cands = cands[:5]
            best = None if already else (cands[0] if cands and cands[0]["score"] >= 0.6 else None)
            items.append({"grp": grp, "group_name": grp_title, "old": m, "best": best, "candidates": cands, "already": already})
    return {"items": items}


@router.post("/merges/replace")
async def replace_dead_merges(body: DeadReplace):
    global _chats_cache
    ids = [op.grp for op in body.ops] + [op.old for op in body.ops] + [op.new.id for op in body.ops if op.new]
    check_ids(*ids)
    res = store.replace_dead([op.model_dump() for op in body.ops])
    for cid in res["touched"]:
        _alive_cache.pop(cid, None)
        for k in [k for k in _older if k[0] == cid]:
            _older.pop(k, None)
    _chats_cache = None
    list_dirty()
    from . import stats
    stats.invalidate_overview()
    bus.publish({"type": "merges"})
    bus.publish({"type": "org"})
    if res["ui"]:
        bus.publish({"type": "ui", "rev": store.ui_settings()["rev"]})
    return {"ok": True, **(await merges())}


class UiIn(BaseModel):
    pv: dict | None = None
    bg: dict | None = None


@router.get("/ui")
async def ui_get():
    return store.ui_settings()


@router.put("/ui")
async def ui_put(body: UiIn):
    out = store.save_ui_settings(body.model_dump(exclude_none=True))
    bus.publish({"type": "ui", "rev": out["rev"]})
    return out


BG_TYPES = {"image/jpeg", "image/png", "image/webp", "image/gif"}


@router.put("/bg/image")
async def bg_image_put(file: UploadFile = File(...)):
    ct = (file.content_type or "").split(";")[0].strip().lower()
    if ct not in BG_TYPES:
        raise HTTPException(400, "Nur JPEG, PNG, WebP oder GIF")
    data = await file.read()
    if not data:
        raise HTTPException(400, "Leere Datei")
    if len(data) > store.MAX_BG_IMAGE:
        raise HTTPException(400, f"Bild zu groß (max. {store.MAX_BG_IMAGE // (1024 * 1024)} MB)")
    return {"id": store.save_bg_image(data, ct)}


@router.get("/bg/image/{bid}")
async def bg_image_get(bid: str):
    if not re.fullmatch(r"[0-9a-f]{32}", bid):
        raise HTTPException(400, "Ungültige Bild-ID")
    hit = store.load_bg_image(bid)
    if not hit:
        raise HTTPException(404, "Bild nicht gefunden")
    data, ct = hit
    return Response(data, media_type=ct, headers={
        "cache-control": "private, max-age=31536000, immutable",
        "x-content-type-options": "nosniff",
    })


async def archive(chat_id: str) -> None:
    """Neueste Seite eines Chats holen, nur damit sie gemerkt ist (läuft im Hintergrund, siehe live.py)."""
    for sub in group_members(chat_id) or [chat_id]:
        if sub != "ida" and not sub.startswith(("untis:", "kept:")):
            shape_messages(await fetch_messages(sub, "", "before"), sub)


@router.delete("/chats/{chat_id}/messages/{msg_id}")
async def delete_message(chat_id: str, msg_id: str, everyone: bool = False):
    """everyone=true: für alle löschen (wenn das Netzwerk es kann), sonst nur bei mir. Geht nur über die REST-API von Beeper."""
    await rest_call("DELETE", f"/v1/chats/{quote(chat_id, safe='')}/messages/{quote(msg_id, safe='')}?forEveryone={'true' if everyone else 'false'}")
    if not everyone:
        store.hide(chat_id, msg_id)
    mark_gone(chat_id, msg_id)   # war es die letzte Nachricht, rutscht der Chat in der Liste wieder dorthin, wo er vorher stand
    for k in [k for k in _older if k[0] == chat_id]:
        _older.pop(k, None)
    return {"ok": True}


class Mention(BaseModel):
    id: str = Field(max_length=300)
    name: str = Field(max_length=120)


class Send(BaseModel):
    text: str = Field(min_length=1, max_length=8000)
    reply_to: str | None = None
    mentions: list[Mention] = Field(default_factory=list, max_length=50)   # beim Tippen per @ ausgewählt
    by: str = Field("", max_length=60)   # Name des Agenten (Routine, Ida): beim Empfänger normal, in der App „Gesendet von …“
    src: str = Field("", max_length=80, pattern=r"^((routine|reminder|chat):[A-Za-z0-9_-]{1,60})?$")   # Herkunft (Routine, Aufgabe, Chat in IDA): „Zur Routine“ im Menü
    want_id: bool = False   # auf die echte ID der neuen Nachricht warten (~7 s) und zurückgeben (chats_senden); mit `by` immer


def with_mentions(text: str, mentions: list[Mention]) -> str:
    """"@Name" im Text wird zur echten Erwähnung (Matrix-Link als Markdown; Beeper macht daraus die Erwähnung im jeweiligen Netzwerk)."""
    for m in sorted(mentions, key=lambda x: -len(x.name)):
        name = m.name.strip()
        if not name or not re.match(r"^@[\w.=+/-]+:[\w.-]+$", m.id):
            continue
        label = re.sub(r"[\[\]()\\]", "", name)
        text = re.sub(rf"(?<![\w\[])@{re.escape(name)}(?![\w])", lambda _: f"[{label}](https://matrix.to/#/{m.id})", text)
    return text


@router.post("/chats/{chat_id}/send")
async def send(chat_id: str, body: Send):
    text = body.text.strip()
    if not text:
        raise HTTPException(400, "Leere Nachricht")
    from . import igstories, stats
    if igstories.is_story_id(body.reply_to):   # Antwort auf eine Instagram-Story (nur hier im Chat): als echte Story-Antwort an Instagram
        check_ids(chat_id)
        await igstories.reply(chat_id, body.reply_to or "", text)
        stats.on_chat_activity(chat_id)
        return {"ok": True, "info": "Story-Antwort"}
    key, t0, find = "", time.time(), bool(body.want_id or body.by.strip())
    before = await _own_ids(chat_id) if find else None   # was schon da war, ist sicher nicht die neue Nachricht
    if body.by.strip():
        key = store.note_agent_send(chat_id, text, body.by, body.src)
    rich = with_mentions(text, body.mentions) if body.mentions else text
    if rich != text:   # mit Erwähnung: über die REST-API (nimmt Markdown an)
        check_ids(chat_id)
        out = await rest_call("POST", f"/v1/chats/{quote(chat_id, safe='')}/messages",
                              {"text": rich, **({"replyToMessageID": body.reply_to} if body.reply_to else {})})
        info = str(out)[:300]
    else:
        info = (await call(beeper().text, "send_message", {"chatID": chat_id, "text": text, "replyToMessageID": body.reply_to}))[:300]
    stats.on_chat_activity(chat_id)
    res: dict = {"ok": True, "info": info}
    # Die neue Nachricht bekommt (wie jede) ihre echte Beeper-ID; die geben wir zurück, damit der normale Link /chat/…?m=… gilt.
    # Mit `by` hängt „Gesendet von …“ sofort fest an dieser ID statt später über Text und Zeit.
    if find and (mid := await _bind_sent(chat_id, key, text, t0, before, SENT_WAIT)):
        res["id"] = mid
    elif key:   # dauert beim Netzwerk länger: im Hintergrund weiter zuordnen (sonst greift beim Laden Text und Zeit)
        t = asyncio.get_running_loop().create_task(_bind_sent(chat_id, key, text, t0, before, SENT_WAIT_BG))
        _bg.add(t)
        t.add_done_callback(_bg.discard)
    return res


_bg: set[asyncio.Task] = set()   # laufende Zuordnungen im Hintergrund (sonst räumt Python sie vorzeitig weg)


SENT_WAIT = (0.4, 0.8, 1.2, 2.0, 3.0)   # direkt nach dem Senden (~7 s), solange wartet der Agent auf die echte ID
SENT_WAIT_BG = (5.0, 10.0, 15.0, 30.0, 60.0, 120.0)   # danach im Hintergrund (~4 min)


async def _own_ids(chat_id: str) -> set[str] | None:
    """IDs der eigenen Nachrichten auf der neuesten Seite; None = ließ sich nicht laden (dann nur über die Zeit)."""
    try:
        d = await fetch_messages(chat_id, "", "", with_snaps=False)
    except Exception as e:  # noqa: BLE001 – darf das Senden nie verhindern
        log.info("Eigene Nachrichten vor dem Senden nicht lesbar (%s): %s", chat_id, e)
        return None
    return {str(m.get("id")) for m in d.get("items") or [] if m.get("isSender") and m.get("id")}


async def _bind_sent(chat_id: str, key: str, text: str, t0: float, before: set[str] | None, waits: tuple[float, ...]) -> str:
    """Findet die gerade gesendete Nachricht (eigene, gleicher Text, neu seit dem Senden) und gibt ihre echte ID zurück, leer = (noch)
    nicht gefunden. Mit `key` (Sendung eines Agenten) wird sie daran gebunden; bei mehreren Treffern die zeitlich nächste."""
    want = store._norm(text)
    for w in waits:
        await asyncio.sleep(w)
        try:
            d = await fetch_messages(chat_id, "", "", with_snaps=False)
        except Exception as e:  # noqa: BLE001
            log.info("Gesendete Nachricht nicht prüfbar (%s): %s", chat_id, e)
            continue
        taken = store.agent_bound(chat_id) if key else set()
        hits = []
        for m in d.get("items") or []:
            mid = str(m.get("id") or "")
            if not mid or not m.get("isSender") or mid in taken or (before is not None and mid in before):
                continue
            at = store._ts(m.get("timestamp") or "")
            if store._norm(m.get("text") or "") != want or at is None or not (t0 - 60 <= at <= t0 + store.AGENT_MATCH_S):
                continue
            hits.append((abs(at - t0), mid))
        for _, mid in sorted(hits):
            if not key or store.bind_agent_sent(key, mid):
                return mid
        if key and (row := store.agent_sent(key)) and row["id"]:   # schon anders zugeordnet (z. B. beim Laden des Chats)
            return row["id"]
    return ""


class FixCtx(BaseModel):
    who: str = Field(default="", max_length=80)
    text: str = Field(default="", max_length=1000)


class Fix(BaseModel):
    text: str = Field(max_length=8000)
    context: list[FixCtx] = Field(default_factory=list, max_length=20)   # letzte Nachrichten des Chats (älteste zuerst)


_fix: httpx.AsyncClient | None = None
_engine = {"v": {"engine": "haiku", "vorfilter": True, "kontext": True, "kontext_n": 5}, "t": 0.0}


async def fix_options() -> dict:
    """Einstellungen aus IDA (Engine, Vorab-Check, Kontext); 30 s gemerkt."""
    url = get_settings().ida_url.rstrip("/")
    if not url:
        return {**_engine["v"], "engine": "t5"}
    if time.time() - _engine["t"] > 30:
        _engine["t"] = time.time()
        try:
            r = await _fix.get(f"{url}/api/v1/korrektur/settings", timeout=5)
            if r.status_code == 200:
                _engine["v"] = {**_engine["v"], **{k: v for k, v in r.json().items() if k in _engine["v"]}}
        except httpx.HTTPError:
            pass
    return _engine["v"]


_spell: list | None = None
WORD = re.compile(r"[^\W\d_]+(?:['’-][^\W\d_]+)*", re.UNICODE)
SKIP = re.compile(r"https?://\S+|www\.\S+|\S+@\S+|@\S+|:[a-z_]+:")


def _dicts() -> list:
    global _spell
    if _spell is None:
        from spellchecker import SpellChecker   # Wörterbücher Deutsch + Englisch, einmal geladen
        _spell = [SpellChecker(language="de", distance=1), SpellChecker(language="en", distance=1)]
    return _spell


def looks_ok(text: str) -> bool:
    """Schneller Vorab-Check (wenige ms): stehen alle Wörter im deutschen oder englischen Wörterbuch, braucht es keine KI.
    "Hi wie geht's" geht so gar nicht erst an Haiku. Kurze Wörter (Kürzel wie "hdl", "ok") zählen als bekannt."""
    words = [w for w in WORD.findall(SKIP.sub(" ", text)) if len(w) > 3]
    if not words:
        return True
    ds = _dicts()
    for w in words:
        lw = w.lower().replace("’", "'")
        if any(v in d for d in ds for v in (lw, lw.replace("'", ""), lw.split("'")[0])):   # geht's, gibt's
            continue
        if w[0].isupper() and w[1:].islower() and len(w) > 4:   # Namen, Orte, zusammengesetzte Hauptwörter: nicht anmeckern lassen
            if any(d.known([lw[:i]]) and d.known([lw[i:]]) for d in ds for i in range(3, len(lw) - 2)):
                continue
        return False
    return True


# Fragen erkennen, damit die Korrektur ein fehlendes „?“ anhängt – auch wenn sonst alles richtig geschrieben ist (dann ohne KI).
# Bewusst vorsichtig: W-Fragen („wie ist es …“) und Verb am Anfang mit Person danach („hast du …“, „ist es …“). „Wie geil“, „Ist gut“,
# „Kann sein“ bleiben ohne Fragezeichen.
Q_LEAD = {"und", "aber", "also", "oder", "achso", "ach", "hey", "hi", "na", "ok", "okay", "ja", "nein", "nee", "übrigens", "sag", "mal", "ähm", "äh"}
Q_W = {"wie", "was", "wann", "wo", "warum", "wieso", "weshalb", "weswegen", "wer", "wen", "wem", "wessen", "woher", "wohin", "womit", "wozu",
       "worauf", "worüber", "wofür", "woran", "worin", "wovon", "wieviel", "wieviele", "welche", "welcher", "welches", "welchen", "welchem"}
Q_W_NOT = {"geil", "cool", "schön", "süß", "suess", "krass", "lustig", "toll", "nice", "witzig", "schade", "gut", "lieb", "dumm", "schlimm", "immer", "auch"}
Q_V = {"ist", "sind", "bist", "seid", "war", "warst", "wart", "waren", "hast", "hat", "habt", "haben", "hattest", "hättest", "hätte", "kannst",
       "kann", "könnt", "können", "könntest", "könnte", "willst", "will", "wollt", "wollen", "möchtest", "möchte", "magst", "darf", "darfst",
       "dürfen", "soll", "sollen", "sollte", "solltest", "musst", "muss", "müssen", "wirst", "wird", "werdet", "würdest", "würde", "wäre",
       "wärst", "gehst", "geht", "kommst", "kommt", "machst", "macht", "weißt", "weisst", "meinst", "glaubst", "findest", "gibt", "gibst",
       "brauchst", "siehst", "hörst", "fährst", "bleibst", "schläfst", "isst", "trinkst", "spielst", "lernst", "schreibst", "arbeitest", "denkst",
       "kennst", "verstehst", "läuft", "lief", "klappt", "passt", "stimmt", "do", "does", "did", "are", "is", "can", "could", "would", "will", "have", "has"}
Q_PRON = {"du", "ihr", "sie", "er", "es", "wir", "man", "ich", "das", "der", "die", "dein", "deine", "euer", "eure", "dir", "dich", "denn",
          "jemand", "you", "he", "she", "it", "we", "they"}


def is_question(text: str) -> bool:
    """Sieht die Nachricht nach einer Frage ohne Fragezeichen aus? (nur der letzte Satz zählt)"""
    t = text.strip()
    if not t or "?" in t[-3:] or not t[-1].isalnum():   # endet schon mit ? oder mit Emoji/Satzzeichen: nichts anfassen
        return False
    last = re.split(r"(?<=[.!?])\s+|\n+", t)[-1]
    ws = [w.lower() for w in WORD.findall(SKIP.sub(" ", last))]
    while ws and ws[0] in Q_LEAD and len(ws) > 2:
        ws = ws[1:]
    if len(ws) < 2:
        return False
    if ws[0] in Q_W:
        return ws[1] not in Q_W_NOT
    return ws[0] in Q_V and ws[1] in Q_PRON


def with_qmark(old: str, new: str) -> dict:
    new = new.rstrip() + "?"
    return {"changed": True, "text": new, "parts": word_parts(old, new), "engine": "regel"}


def word_parts(old: str, new: str) -> list[dict]:
    """Geänderte Wörter markieren (wie der T5-Dienst: [{t, neu}])."""
    a, b = re.split(r"(\s+)", old), re.split(r"(\s+)", new)
    out: list[dict] = []
    for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, a, b, autojunk=False).get_opcodes():
        t, neu = "".join(b[j1:j2]), op != "equal"
        if t:
            out.append({"t": t, "neu": neu})
    return out


async def fix_haiku(text: str, context: list | None = None) -> dict | None:
    url = get_settings().ida_url.rstrip("/")
    if not url:
        return None
    try:
        r = await _fix.post(f"{url}/api/v1/korrektur/haiku", json={"text": text, "context": context or []}, timeout=30)
        d = r.json() if r.status_code == 200 else {}
    except (httpx.HTTPError, ValueError):
        return None
    new = (d.get("text") or "").strip()
    # Nur Tippfehler: ändert Haiku den Text stark (anderes Wort, Satz umgebaut), geht kein Vorschlag raus
    if not d.get("ok") or not new or difflib.SequenceMatcher(None, text, new, autojunk=False).ratio() < 0.75:
        return None
    return {"changed": new != text, "text": new, "parts": word_parts(text, new), "engine": "haiku"}


async def fix_t5(text: str, context: list | None = None) -> dict | None:
    url = get_settings().korrektur_url.rstrip("/")
    if not url:
        return None
    try:
        r = await _fix.post(f"{url}/api/v1/korrigieren", json={"text": text})
    except httpx.HTTPError:
        return None
    if r.status_code != 200:
        return None
    d = r.json()
    return {"changed": bool(d.get("changed")), "text": d.get("text", ""), "parts": d.get("parts", []), "engine": "t5"}


@router.post("/korrektur")
async def korrektur(body: Fix):
    """Tippfehler-Vorschlag: die in IDA gewählte Engine zuerst (Haiku oder lokales T5), bei Fehler/Limit die andere. Nichts erreichbar: kein Vorschlag."""
    global _fix
    if not body.text.strip():
        return {"changed": False}
    if _fix is None:
        _fix = httpx.AsyncClient(timeout=20)
    o = await fix_options()
    eng = o["engine"]
    if eng == "aus":
        return {"changed": False}
    q = is_question(body.text)
    if o.get("vorfilter", True):
        try:
            if await asyncio.to_thread(looks_ok, body.text):   # alles richtig geschrieben: höchstens das Fragezeichen
                return with_qmark(body.text, body.text) if q else {"changed": False, "skipped": True}
        except Exception:  # noqa: BLE001 – ohne Wörterbuch einfach die KI fragen
            pass
    n = int(o.get("kontext_n") or 5)
    ctx = [c.model_dump() for c in body.context if c.text.strip()][-n:] if o.get("kontext", True) else []
    order = (fix_haiku, fix_t5) if eng == "haiku" else (fix_t5, fix_haiku)
    for f in order:
        d = await f(body.text, ctx)
        if d is not None:
            fixed = d["text"] if d.get("changed") and d.get("text") else body.text
            if q and not fixed.rstrip().endswith("?"):
                return {**with_qmark(body.text, fixed), "engine": d.get("engine", "regel")}
            return d
    return with_qmark(body.text, body.text) if q else {"changed": False}


class StilReq(BaseModel):
    text: str = Field(max_length=8000)
    stil: str = Field(max_length=20)
    name: str = Field(default="", max_length=120)
    me: str = Field(default="", max_length=80)
    context: list[FixCtx] = Field(default_factory=list, max_length=20)
    wunsch: str = Field(default="", max_length=500)   # stil="wunsch": „mach das höflicher“ …


@router.post("/korrektur/stil")
async def korrektur_stil(body: StilReq):
    """KI-Knopf im Eingabefeld: die Nachricht förmlich, verbessert oder nur in Rechtschreibung korrigiert (über IDA, günstiges Modell)."""
    global _fix
    url = get_settings().ida_url.rstrip("/")
    if not url:
        raise HTTPException(409, "IDA ist nicht verbunden")
    if not body.text.strip():
        return {"text": ""}
    if _fix is None:
        _fix = httpx.AsyncClient(timeout=20)
    try:
        r = await _fix.post(f"{url}/api/v1/korrektur/stil", json=body.model_dump(), timeout=60)
        d = r.json() if r.status_code == 200 else {}
    except (httpx.HTTPError, ValueError) as e:
        raise HTTPException(502, "IDA nicht erreichbar") from e
    if not d.get("ok") or not (d.get("text") or "").strip():
        raise HTTPException(503, "Gerade kein KI-Modell frei")
    return {"text": d["text"].strip()}


class RundeReq(BaseModel):
    wunsch: str = Field(default="", max_length=500)
    gewaehlt: str = Field(default="", max_length=2000)
    vorschlaege: list[str] = Field(default_factory=list, max_length=3)


class AntwortReq(BaseModel):
    name: str = Field(default="", max_length=120)
    me: str = Field(default="", max_length=80)
    context: list[FixCtx] = Field(default_factory=list, max_length=120)   # KI-Antwort: Verlauf wählbar bis 100 Nachrichten
    entwurf: str = Field(default="", max_length=4000)
    wuensche: list[str] = Field(default_factory=list, max_length=12)
    runden: list[RundeReq] = Field(default_factory=list, max_length=12)   # kleiner Chat mit der KI (älteste zuerst, letzte = aktuelle)


@router.post("/korrektur/antwort")
async def korrektur_antwort(body: AntwortReq):
    """KI-Knopf: drei Antwortvorschläge aus dem Verlauf; mit „wuensche“ (kleiner Chat mit der KI) angepasst. Über IDA, günstiges Modell."""
    global _fix
    url = get_settings().ida_url.rstrip("/")
    if not url:
        raise HTTPException(409, "IDA ist nicht verbunden")
    if _fix is None:
        _fix = httpx.AsyncClient(timeout=20)
    try:
        r = await _fix.post(f"{url}/api/v1/korrektur/antwort", json=body.model_dump(), timeout=60)
        d = r.json() if r.status_code == 200 else {}
    except (httpx.HTTPError, ValueError) as e:
        raise HTTPException(502, "IDA nicht erreichbar") from e
    v = [str(x).strip() for x in d.get("vorschlaege") or [] if str(x).strip()][:3]
    if not d.get("ok") or not v:
        raise HTTPException(503, "Gerade kein KI-Modell frei")
    return {"vorschlaege": v}


IGSTORY_SRC = re.compile(r"^igstory:\d{1,30}\.(jpg|mp4)$")   # gesicherte Instagram-Story (igstories.py)


def is_local(src: str) -> bool:
    return bool(LOCAL.match(src)) and ".." not in src


def check_src(src: str) -> None:
    if not (SRC.match(src) or is_local(src) or src.startswith(("untis:", "ida:")) or IGSTORY_SRC.match(src)):
        raise HTTPException(400, "Ungültige Adresse")


MEDIA_MAX = 60 * 1024 * 1024     # größer wird nichts geholt
MEDIA_CACHE = 120 * 1024 * 1024  # so viel hält der Dienst im Speicher (zuletzt benutzte zuerst raus)
_media: "dict[str, tuple[bytes, str]]" = {}
_media_hash: "dict[str, str]" = {}
_media_size = 0
_media_locks: "dict[str, asyncio.Lock]" = {}
_media_gate = asyncio.Semaphore(6)   # mehrere Bilder gleichzeitig, aber Beeper nicht überrennen


def _remember_hash(src: str, data: bytes, ct: str) -> str | None:
    if not src or not ct.startswith("image/") or len(data) > store.MAX_STICKER:
        return None
    sid = store.sticker_id(data)
    _media_hash.pop(src, None)
    if len(_media_hash) >= 5000:
        _media_hash.pop(next(iter(_media_hash)))
    _media_hash[src] = sid
    return sid


async def fetch_media(src: str, mime: str) -> tuple[bytes, str]:
    if (saved := store.load_file(src)):   # gesicherter Snap: bleibt, auch wenn Beeper ihn gelöscht hat
        return saved
    if src.startswith("untis:"):
        from . import untis
        data = await untis.file_bytes(src)
        ct = mime.split(";")[0].strip().lower() if SAFE_MIME.match(mime or "") else (sniff(data) or "application/octet-stream")
        return data, ct
    if src.startswith("ida:"):
        from . import ida
        data = await ida.file_bytes(src)
        ct = mime.split(";")[0].strip().lower() if SAFE_MIME.match(mime or "") else (sniff(data) or "application/octet-stream")
        return data, ct
    if is_local(src):   # lokal bei Beeper: über die REST-API (assets/serve) holen
        global _rest
        if not rest_base():
            raise HTTPException(409, "Beeper ist nicht eingerichtet")
        if _rest is None:
            _rest = httpx.AsyncClient(timeout=20)
        tok = get_settings().beeper_mcp_token
        try:
            r = await _rest.get(rest_base() + "/v1/assets/serve", params={"url": src}, timeout=120,
                                headers={"authorization": f"Bearer {tok}"} if tok else {})
        except httpx.HTTPError as e:
            raise HTTPException(502, "Beeper nicht erreichbar") from e
        if r.status_code != 200 or not r.content:
            raise HTTPException(404, "Keine Datei")
        ct = (r.headers.get("content-type") or "").split(";")[0].strip().lower()
        if not SAFE_MIME.match(ct):   # Beeper sagt meist nur octet-stream: Typ aus der Nachricht oder aus den ersten Bytes
            ct = mime.split(";")[0].strip().lower() if SAFE_MIME.match(mime or "") else (sniff(r.content) or "application/octet-stream")
        return r.content, ct
    args = {"srcURL": src, "mimeType": mime if re.match(r"^[\w.+-]+/[\w.+;= -]{1,80}$", mime or "") else None}
    parts = await call(beeper().content, "get_attachment_image", args)
    part = next((p for p in parts if p.get("data") and p.get("mimeType")), None)
    if not part:
        raise HTTPException(404, "Keine Datei")
    return base64.b64decode(part["data"]), part["mimeType"]


async def media_bytes(src: str, mime: str) -> tuple[bytes, str]:
    """Holt eine Datei (Bild, Audio, Video) von Beeper – per MCP (mxc://) oder REST (lokale Datei bei Beeper)."""
    global _media_size
    if src in _media:
        _media[src] = _media.pop(src)   # als zuletzt benutzt merken
        if src not in _media_hash:
            _remember_hash(src, *_media[src])
        return _media[src]
    lock = _media_locks.setdefault(src, asyncio.Lock())   # dieselbe Datei nur einmal holen, verschiedene parallel
    async with lock:
        if src in _media:
            return _media[src]
        async with _media_gate:
            data, ct = await fetch_media(src, mime)
        if len(data) > MEDIA_MAX:
            raise HTTPException(413, "Datei zu groß")
        _media[src] = (data, ct)
        _remember_hash(src, data, ct)
        _media_size += len(data)
        while _media_size > MEDIA_CACHE and len(_media) > 1:
            _, (old, _) = next(iter(_media.items()))
            _media_size -= len(old)
            _media.pop(next(iter(_media)))
        _media_locks.pop(src, None)
        return _media[src]


SAFE_MIME = re.compile(r"^(image/(png|jpe?g|gif|webp|avif|heic)|audio/[\w.+-]+|video/[\w.+-]+)(;.*)?$", re.I)


@router.get("/media")
async def media(request: Request, src: str, mime: str = ""):
    """Bild, Audio oder Video einer Nachricht – mit Range-Unterstützung (Spulen, iPhone-Wiedergabe)."""
    check_src(src)
    data, ctype = await media_bytes(src, mime)
    return bytes_response(request, data, ctype)


RANGE_CHUNK = 2 * 1024 * 1024


def bytes_response(request: Request, data: bytes, ctype: str, name: str = "") -> Response:
    """Datei ausliefern: Bilder/Audio/Video direkt (mit Range), alles andere nur als Download."""
    if not SAFE_MIME.match(ctype):   # alles andere (HTML, SVG …) nur als Download, nie im Browser ausführen
        ctype = "application/octet-stream"
    headers = {"cache-control": "private, max-age=86400", "content-security-policy": "default-src 'none'", "x-content-type-options": "nosniff",
               "accept-ranges": "bytes"}
    if ctype == "application/octet-stream":
        headers["content-disposition"] = "attachment" + (f"; filename*=UTF-8''{quote(name)}" if name else "")
    rng = re.match(r"bytes=(\d*)-(\d*)$", request.headers.get("range", ""))
    if rng and (rng[1] or rng[2]):
        n = len(data)
        start, end = (int(rng[1]), int(rng[2]) if rng[2] else n - 1) if rng[1] else (max(0, n - int(rng[2])), n - 1)
        if rng[1] and not rng[2]:   # „ab hier bis Ende“: nur ein Stück. Sonst schickt jede Anfrage des Players den Rest eines großen
            end = start + RANGE_CHUNK - 1   # Videos (58 MB) durch den Tunnel, er bricht ab, fragt neu – und das Video lädt nie
        end = min(end, n - 1)
        if start > end:
            return Response(status_code=416, headers={"content-range": f"bytes */{n}"})
        return Response(data[start:end + 1], status_code=206, media_type=ctype, headers={**headers, "content-range": f"bytes {start}-{end}/{n}"})
    return Response(data, media_type=ctype, headers=headers)


IG_REEL = re.compile(r"^https?://(?:www\.)?instagram\.com/(?:reel|reels|p|tv)/([A-Za-z0-9_-]{5,40})", re.I)


@router.get("/video")
async def ig_video(request: Request, url: str):
    """Instagram-Reel/Video direkt als MP4 ausliefern (ohne die Instagram-Web-Oberfläche darum herum)."""
    m = IG_REEL.match((url or "").strip())
    if not m:
        raise HTTPException(400, "Kein unterstützter Video-Link")
    code = m[1]
    key = f"ig:{code}"
    if key not in _media:
        async with _media_gate:
            try:
                async with httpx.AsyncClient(timeout=30) as c:
                    r = await c.get(f"https://kkinstagram.com/reel/{code}/",
                                    headers={"user-agent": "TelegramBot (like TwitterBot)"}, follow_redirects=False)
                    loc = r.headers.get("location") or ""
                    if not loc.lower().startswith("https://"):
                        raise HTTPException(404, "Video nicht direkt abrufbar")
                    v = await c.get(loc, follow_redirects=True, timeout=60)
                    if v.status_code >= 400 or not v.content:
                        raise HTTPException(404, "Video nicht ladbar")
                    if len(v.content) <= MEDIA_MAX:
                        _media[key] = (v.content, "video/mp4")
                    else:
                        return bytes_response(request, v.content, "video/mp4", f"{code}.mp4")
            except httpx.HTTPError as e:
                raise HTTPException(502, "Video nicht erreichbar") from e
    data, ctype = _media[key]
    return bytes_response(request, data, ctype, f"{code}.mp4")


@router.get("/image", include_in_schema=False)
async def image(request: Request, src: str):
    return await media(request, src, "")


# ---------------- Profilbilder (REST-API von Beeper Desktop; das MCP liefert keine Bilder) ----------------
_info: dict[str, tuple[float, dict]] = {}
_avatars: dict[str, tuple[bytes, str] | None] = {}
INFO_TTL = 3600
_rest: httpx.AsyncClient | None = None


def rest_base() -> str:
    s = get_settings()
    return (s.beeper_api_url or re.sub(r"/v\d+/mcp/?$|/mcp/?$", "", s.beeper_mcp_url)).rstrip("/")


async def rest_get(path: str, **params) -> httpx.Response:
    global _rest
    if not rest_base():
        raise HTTPException(409, "Beeper ist nicht eingerichtet")
    if _rest is None:
        _rest = httpx.AsyncClient(timeout=20)
    tok = get_settings().beeper_mcp_token
    try:
        return await _rest.get(rest_base() + path, params=params, headers={"authorization": f"Bearer {tok}"} if tok else {})
    except httpx.HTTPError as e:
        raise HTTPException(502, "Beeper nicht erreichbar") from e


def file_url(u: str | None) -> str:
    """Beeper gibt Bilder als file:///C:/…, als Windows-Pfad (C:\\…) oder mxc:// an – assets/serve will eine URL."""
    u = (u or "").strip()
    if re.match(r"^[A-Za-z]:\\", u):
        u = "file:///" + u.replace("\\", "/")
    return u if re.match(r"^(file|mxc|localmxc)://", u) else ""


async def chat_info(chat_id: str) -> dict:
    hit = _info.get(chat_id)
    if hit and time.time() - hit[0] < INFO_TTL:
        return hit[1]
    r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}")
    if r.status_code != 200:
        info = {"img": "", "people": {}}
    else:
        d = r.json()
        people = {p["id"]: {"name": p.get("fullName") or "", "img": file_url(p.get("imgURL")), "self": bool(p.get("isSelf"))}
                  for p in (d.get("participants") or {}).get("items", []) if p.get("id")}
        img = file_url(d.get("imgURL"))
        if not img and d.get("type") == "single":   # Einzelchat: Bild der anderen Person
            img = next((p["img"] for p in people.values() if not p["self"] and p["img"]), "")
        info = {"img": img, "people": people, "group": d.get("type") == "group"}
    if len(_info) > 1000:
        _info.pop(next(iter(_info)))
    _info[chat_id] = (time.time(), info)
    return info


def sniff(b: bytes) -> str:
    if b[:8] == b"\x89PNG\r\n\x1a\n":
        return "image/png"
    if b[:3] == b"\xff\xd8\xff":
        return "image/jpeg"
    if b[:4] == b"RIFF" and b[8:12] == b"WEBP":
        return "image/webp"
    if b[:6] in (b"GIF87a", b"GIF89a"):
        return "image/gif"
    return ""


async def avatar_bytes(url: str) -> tuple[bytes, str] | None:
    if url in _avatars:
        return _avatars[url]
    r = await rest_get("/v1/assets/serve", url=url)
    out = None
    if r.status_code == 200 and len(r.content) < 5 * 1024 * 1024 and (ct := sniff(r.content)):
        out = (r.content, ct)
    if len(_avatars) > 800:
        _avatars.pop(next(iter(_avatars)))
    _avatars[url] = out
    return out


async def rest_call(method: str, path: str, json_body: dict | None = None) -> dict:
    global _rest
    if not rest_base():
        raise HTTPException(409, "Beeper ist nicht eingerichtet")
    if _rest is None:
        _rest = httpx.AsyncClient(timeout=20)
    tok = get_settings().beeper_mcp_token
    try:
        r = await _rest.request(method, rest_base() + path, json=json_body, headers={"authorization": f"Bearer {tok}"} if tok else {})
    except httpx.HTTPError as e:
        raise HTTPException(502, "Beeper nicht erreichbar") from e
    if r.status_code >= 400:
        try:
            msg = r.json().get("message") or r.text
        except ValueError:
            msg = r.text
        raise HTTPException(502 if r.status_code >= 500 or r.status_code in (401, 403) else 400, f"Beeper: {str(msg)[:200]}")
    return r.json() if r.content else {}


class React(BaseModel):
    key: str = Field(min_length=1, max_length=64)


def check_ids(*ids: str) -> None:
    for i in ids:
        if not re.match(r"^[\w!:.@=+$-]{1,300}$", i or ""):
            raise HTTPException(400, "Ungültige ID")


@router.post("/chats/{chat_id}/messages/{msg_id}/react")
async def react(chat_id: str, msg_id: str, body: React):
    """Reaktion setzen (Emoji) – über die REST-API von Beeper Desktop."""
    check_ids(chat_id, msg_id)
    await rest_call("POST", f"/v1/chats/{quote(chat_id, safe='')}/messages/{quote(msg_id, safe='')}/reactions", {"reactionKey": body.key})
    return {"ok": True}


@router.delete("/chats/{chat_id}/messages/{msg_id}/react")
async def unreact(chat_id: str, msg_id: str, key: str):
    check_ids(chat_id, msg_id)
    if not 0 < len(key) <= 64:
        raise HTTPException(400, "Ungültige Reaktion")
    await rest_call("DELETE", f"/v1/chats/{quote(chat_id, safe='')}/messages/{quote(msg_id, safe='')}/reactions/{quote(key, safe='')}")
    return {"ok": True}


class Archive(BaseModel):
    archived: bool = True


@router.post("/chats/{chat_id}/archive")
async def archive_chat(chat_id: str, body: Archive):
    """In Beeper archivieren bzw. zurückholen – bei zusammengeführten Chats alle."""
    check_ids(chat_id)
    for c in group_members(chat_id) or [chat_id]:
        if not c.startswith("untis:") and c != "ida":
            await rest_call("POST", f"/v1/chats/{quote(c, safe='')}/archive", {"archived": body.archived})
    global _chats_cache
    _chats_cache = None
    _search_cache.clear()
    return {"ok": True}


_read_hold: dict[str, tuple[str, float, bool]] = {}   # Chat -> (at, läuft ab, Snaps mitgelesen)
READ_HOLD_S = 120.0


def apply_read_hold(items: list[dict]) -> list[dict]:
    """Hält kürzlich gelesene Chats auf 0 ungelesen, bis Beeper nachzieht oder etwas Neueres kommt."""
    if not _read_hold:
        return items
    now = time.monotonic()
    for c in items:
        cid = str(c.get("id") or "")
        hold = _read_hold.get(cid)
        if not hold:
            continue
        at_hold, exp, snaps_ok = hold
        cur_at = c.get("at") or ""
        if now > exp or (at_hold and cur_at > at_hold):
            _read_hold.pop(cid, None)
            continue
        if not c.get("unread") and (not snaps_ok or not c.get("snaps")):
            _read_hold.pop(cid, None)
            continue
        c["unread"] = 0
        if snaps_ok and "snaps" in c:
            c["snaps"] = 0
    return items


def _clear_read_caches(ids: set[str]) -> None:
    global _pins, _chats_cache
    _pins = _chats_cache = None
    for i in ids:
        _snap_cache.pop(i, None)
    for k in [k for k, (_, v) in _subs_cache.items() if v and any(x.get("id") in ids for x in v)]:
        _subs_cache.pop(k, None)


def _known_at(ids: set[str]) -> dict[str, str]:
    out: dict[str, str] = {}
    for c in (_snap.get("out") or {}).get("items") or []:
        cid = str(c.get("id") or "")
        if cid in ids and c.get("at"):
            out[cid] = str(c["at"])
    if _chats_cache:
        for c in _chats_cache[1]:
            at = str(c.get("lastActivity") or "")
            if not at:
                continue
            for k in (c.get("localChatID"), c.get("id")):
                if k and str(k) in ids and str(k) not in out:
                    out[str(k)] = at
    return out


class ReadBody(BaseModel):
    snaps: bool = False   # Knopf „Als gesehen markieren“ am Snap: auch bei „Nur per Knopf“ öffnen
    at: str = Field("", max_length=60)


@router.post("/chats/{chat_id}/read")
async def mark_read(chat_id: str, body: ReadBody | None = None):
    """Chat in Beeper als gelesen markieren – damit auch in Beeper und (je nach Netzwerk) beim Absender."""
    check_ids(chat_id)
    members = group_members(chat_id) or [chat_id]
    snaps_ok = bool(body and body.snaps)
    req_at = (body.at if body else "") or ""
    errs: list[Exception] = []
    read_ids: list[str] = []
    for c in members:   # zusammengeführt: alle Chats der Gruppe – einer, der nicht geht, hält die anderen nicht auf
        try:
            if c.startswith("untis:"):
                from . import untis
                await untis.read(c[len("untis:"):])
                read_ids.append(c)
            elif c == "ida":
                from . import ida
                await ida.ida_read()
                read_ids.append(c)
            else:
                if await beeper_read(c, snaps_ok) is not False:
                    read_ids.append(c)
        except Exception as e:  # noqa: BLE001
            log.warning("Chat %s gelesen markieren fehlgeschlagen: %s", c, getattr(e, "detail", e))
            errs.append(e)
    if read_ids:
        all_ids = set(read_ids) | ({chat_id} if len(read_ids) == len(members) else set())
        known_at = _known_at(all_ids | {chat_id})
        exp = time.monotonic() + READ_HOLD_S
        for rid in read_ids:
            m_at = max(req_at, known_at.get(rid, "")) if rid == chat_id else (known_at.get(rid, "") or req_at)
            _read_hold[rid] = (m_at, exp, snaps_ok)
        seen_at = req_at or max((_read_hold[r][0] for r in read_ids), default="") or known_at.get(chat_id, "")
        if len(read_ids) == len(members) and chat_id not in _read_hold:
            _read_hold[chat_id] = (seen_at, exp, snaps_ok)
        _clear_read_caches(all_ids)
        list_dirty()
        pub_ids = list(dict.fromkeys([chat_id, *read_ids] if len(read_ids) == len(members) else read_ids))
        bus.publish({"type": "read", "id": chat_id, "ids": pub_ids, "at": seen_at, "snaps": snaps_ok})
    asyncio.create_task(push.dismiss(chat_id if group_members(chat_id) else push.note_key(chat_id)))   # Meldung am Handy weg
    if errs:
        raise errs[0]
    return {"ok": True}


def unread_snap(items: list[dict]) -> bool:
    """Liegt ein noch nicht geöffneter Snap vom Gegenüber da (Bild/Video, in Beeper ungelesen)?"""
    return any(not m.get("isSender") and m.get("isUnread") and (m.get("type") or "").upper() in ("IMAGE", "VIDEO") for m in items)


async def newest_incoming(chat_id: str, out: dict | None = None) -> tuple[str | None, str]:
    """(ID der neuesten Nachricht vom Gegenüber, Netzwerk des Chats) – auf die ID zeigt die Lesebestätigung.
    out bekommt "snap": ob ein ungeöffneter Snap dabei ist."""
    try:
        r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}/messages")
        items = r.json().get("items") or [] if r.status_code < 400 else []
    except (HTTPException, ValueError):
        return None, ""
    if out is not None:
        out["snap"] = unread_snap(items)
    net = next((str(m.get("accountID") or "").lower() for m in items if m.get("accountID")), "")
    for m in items:
        if not m.get("isSender") and m.get("id") and re.match(r"^[\w!:.@=+$-]{1,300}$", str(m["id"])):
            return str(m["id"]), net
    return None, net


async def merged_parts(chat_id: str) -> list[tuple[str, bool]]:
    """Beeper-Sammelchat (mehrere Chats in Beeper zu einem verbunden, Feld „merge“): die Chats dahinter als (ID, noch ungelesen).
    Auf dem Sammelchat selbst lässt Beeper „gelesen“ nicht zu (500, ohne Ungelesenes 404) – nur auf den Chats dahinter.
    Leer = normaler Chat."""
    try:
        r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}")
        subs = [x for x in ((r.json().get("merge") or {}).get("chatIDs") or []) if isinstance(x, str)] if r.status_code < 400 else []
    except (HTTPException, ValueError):
        return []

    async def part(sid: str) -> tuple[str, bool] | None:
        try:
            g = await rest_get(f"/v1/chats/{quote(sid, safe='')}")
            if g.status_code == 404:
                return None   # Beeper kennt den Chat nicht mehr (z. B. verwaister Instagram-Bridge-Chat) – nichts zu lesen
            d = g.json() if g.status_code < 400 else {}
        except (HTTPException, ValueError):
            d = {}
        # Weiß man es nicht, wird der Chat sicherheitshalber gelesen markiert
        return str(d.get("localChatID") or sid), not d or bool(d.get("unreadCount")) or bool(d.get("isMarkedUnread"))
    return [p for p in await asyncio.gather(*(part(x) for x in subs)) if p]


async def beeper_read(chat_id: str, snaps: bool = False) -> bool:
    """In Beeper gelesen markieren. Ein Sammelchat von Beeper (mehrere Chats zu einem) wird über die Chats dahinter gelesen markiert,
    die noch Ungelesenes haben; geht einer nicht, kommen die übrigen trotzdem dran, danach der erste Fehler. False = wegen „Nur per Knopf“ übersprungen."""
    errs: list[HTTPException] = []
    todo = await merged_parts(chat_id) or [(chat_id, True)]
    did_any = False
    had_unread = False
    for sub, unread in todo:
        if not unread:
            continue
        had_unread = True
        try:
            if await read_chat(sub, snaps) is not False:
                did_any = True
        except HTTPException as e:
            log.warning("Chat %s (Teil von %s) gelesen markieren fehlgeschlagen: %s", sub, chat_id, e.detail)
            errs.append(e)
    if errs:
        raise errs[0]
    return did_any or not had_unread


async def read_chat(chat_id: str, snaps: bool = False) -> bool:
    """In Beeper gelesen markieren – ausdrücklich bis zur neuesten Nachricht. Snapchat reicht das nicht: dort gilt ein Snap
    erst als geöffnet, wenn der Chat in Beeper Desktop wirklich aufgeht, und zwar solange er noch ungelesen ist. Deshalb
    öffnet open_in_beeper den Chat ZUERST und markiert erst danach als gelesen. False = wegen „Nur per Knopf“ übersprungen."""
    info: dict = {}
    mid, net = await newest_incoming(chat_id, info)
    # Einstellung „Snaps als gesehen markieren“: „button“ = nur über den Knopf am Snap (snaps=True). Sonst bleibt ein Chat mit
    # ungeöffnetem Snap in Beeper ungelesen – sonst gälte der Snap nie mehr als geöffnet und der Knopf ginge nicht mehr.
    if mid and any(n in net for n in OPEN_NETS) and info.get("snap") and not snaps and push.prefs()["snap_seen"] == "button":
        return False
    if mid and get_settings().snap_open and any(n in net for n in OPEN_NETS):   # SNAP_OPEN (Standard an)
        t = asyncio.create_task(open_in_beeper(chat_id, mid))
        _open_tasks.add(t)
        t.add_done_callback(_open_tasks.discard)
        return True
    await send_read(chat_id, mid)
    return True


async def send_read(chat_id: str, mid: str | None) -> None:
    await rest_call("POST", f"/v1/chats/{quote(chat_id, safe='')}/read", {"messageID": mid} if mid else {})


# ---------------- Chat in Beeper Desktop öffnen (Snapchat: erst dadurch gilt der Snap beim Absender als geöffnet) ----------------
OPEN_NETS = ("snapchat",)      # Netzwerke, bei denen "gelesen" allein nicht beim Absender ankommt
OPEN_HOLD_S = 4.0              # so lange bleibt der Chat in Beeper Desktop offen, bevor der Park-Chat drankommt
_open_lock = asyncio.Lock()    # Beeper Desktop zeigt nur einen Chat – nacheinander öffnen
_open_tasks: set = set()
_park: dict = {}


async def park_chat() -> str:
    """Chat, auf den Beeper Desktop danach zurückspringt („Note to self“), damit im geöffneten Chat nicht jede weitere
    Nachricht von selbst als gelesen/geöffnet gilt. BEEPER_PARK_CHAT legt ihn fest; sonst der eigene Notiz-Chat."""
    if get_settings().beeper_park_chat:
        return get_settings().beeper_park_chat
    if "id" not in _park:
        try:
            r = await rest_get("/v1/chats", accountIDs="matrix", limit=50)
            items = r.json().get("items") or [] if r.status_code < 400 else []
        except (HTTPException, ValueError):
            return ""
        solo = [c for c in items if c.get("type") == "single" and len((c.get("participants") or {}).get("items") or []) <= 1]
        solo.sort(key=lambda c: (c.get("title") or "").lower() != "note to self")
        _park["id"] = str(solo[0].get("localChatID") or solo[0]["id"]) if solo else ""
    return _park["id"]


async def open_in_beeper(chat_id: str, msg_id: str) -> None:
    """Chat in Beeper Desktop öffnen (wie von Hand), solange er noch ungelesen ist – nur dann meldet Beeper den Snap als
    geöffnet. Kurz offen lassen, dann gelesen markieren und auf den Park-Chat wechseln."""
    async with _open_lock:
        try:
            await rest_call("POST", "/v1/focus", {"chatID": chat_id, "messageID": msg_id})
            await asyncio.sleep(OPEN_HOLD_S)
            # Kontrolle fürs Log: Steht der Chat jetzt schon auf 0 ungelesen, hat Beeper Desktop ihn wirklich geöffnet
            r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}")
            n = r.json().get("unreadCount") if r.status_code < 400 else None
            log.info("Chat %s in Beeper geöffnet – danach ungelesen: %s (0 = Beeper hat ihn selbst als geöffnet gemeldet)", chat_id, n)
        except (HTTPException, ValueError) as e:
            log.warning("Chat %s in Beeper öffnen fehlgeschlagen: %s", chat_id, getattr(e, "detail", e))
        try:
            await send_read(chat_id, msg_id)     # auch wenn das Öffnen scheitert: gelesen wird immer markiert
            park = await park_chat()
            if park and park != chat_id:
                await rest_call("POST", "/v1/focus", {"chatID": park})
        except HTTPException as e:
            log.warning("Chat %s gelesen markieren/parken fehlgeschlagen: %s", chat_id, e.detail)
    # Erst jetzt hat Beeper die Snaps samt Bild (SNAP-…): Chat laden, damit sie gesichert werden – einmal sofort, einmal etwas später
    task = asyncio.create_task(_grab_snaps(chat_id))
    _open_tasks.add(task)
    task.add_done_callback(_open_tasks.discard)


async def _grab_snaps(chat_id: str) -> None:
    for wait in (0, SNAP_GRAB_LATER_S):
        await asyncio.sleep(wait)
        try:
            await archive(chat_id)
        except HTTPException:
            pass


SNAP_GRAB_LATER_S = 20.0


# ---------------- Angepinnte Chats (echte Beeper-Pins + lokale Pins für Ida & Untis) ----------------
PIN_MAX = 3
PINS_TTL = 60
_pins: tuple[float, list[dict]] | None = None


def local_pins() -> list[str]:
    try:
        v = json.loads(push._kv("local_pins") or "[]")
        return [str(x) for x in v if isinstance(x, str)] if isinstance(v, list) else []
    except ValueError:
        return []


def set_local_pins(ids: list[str]) -> None:
    push._kv_set("local_pins", json.dumps(list(dict.fromkeys(ids))))


async def resolve_local_pin(cid: str) -> dict | None:
    if cid == "ida":
        from . import ida
        if not ida.enabled():
            return None
        try:
            r = await ida.row()
            return {**r, "pinned": True}
        except HTTPException:
            return {"id": "ida", "title": "Ida", "network": "ida", "type": "single", "ida": True, "at": "", "unread": 0, "muted": push.muted("ida"), "pinned": True, "last": None}
    if cid.startswith("untis:"):
        from . import untis
        if not untis.enabled():
            return None
        key = cid[len("untis:"):]
        try:
            for r in await untis.rows():
                if r["id"] == cid:
                    return {**r, "pinned": True}
            t = await untis.teacher(key)
            return {"id": cid, "title": t["name"] if t else key, "network": "untis", "type": "single", "untis": True, "at": "", "unread": 0, "muted": push.muted(cid), "pinned": True, "last": None}
        except HTTPException:
            return {"id": cid, "title": key, "network": "untis", "type": "single", "untis": True, "at": "", "unread": 0, "muted": push.muted(cid), "pinned": True, "last": None}
    return None


async def pinned() -> list[dict]:
    """Angepinnte Chats aus der REST-Liste von Beeper + lokale Pins (Ida, WebUntis)."""
    global _pins
    if _pins and time.monotonic() - _pins[0] < PINS_TTL:
        out = [dict(c) for c in _pins[1]]
        from . import whatsapp
        whatsapp.apply_list(out)
        return out
    loc = [x for x in await asyncio.gather(*(resolve_local_pin(c) for c in local_pins())) if x]
    try:
        # Die Chatliste (MCP) nutzt die lokale ID ("66736"), REST die Matrix-ID – lokal nehmen, sonst steht der Chat doppelt da
        b_pins = [{"id": str(c.get("localChatID") or c["id"]), "title": (c.get("title") or "").strip(), "network": (c.get("accountID") or c.get("network") or "").lower(),
                   "type": c.get("type") or "", "at": c.get("lastActivity") or "", "unread": int(c.get("unreadCount") or 0),
                   "muted": bool(c.get("isMuted")), "pinned": True, "last": preview(c.get("preview"), c.get("type") == "group")}
                  for c in await rest_chats() if c.get("isPinned") and c.get("id")]
    except HTTPException:
        b_pins = []
    b_pins = await split_merged(b_pins, with_last=True, sort=False, extra={"pinned": True})
    seen = {x["id"] for x in loc}
    out = await fill_kinds(await fill_nets((loc + [x for x in b_pins if x["id"] not in seen])[:PIN_MAX]))
    apply_read_hold(out)
    apply_ro(out)
    from . import whatsapp
    whatsapp.apply_list(out)
    _pins = (time.monotonic(), out)
    return out


@router.get("/pins")
async def pins():
    return {"items": await pinned(), "max": PIN_MAX}


class Pin(BaseModel):
    pinned: bool


@router.post("/chats/{chat_id}/pin")
async def pin(chat_id: str, body: Pin):
    global _pins, _chats_cache
    check_ids(chat_id)
    now = await pinned()
    if body.pinned and chat_id not in {c["id"] for c in now} and len(now) >= PIN_MAX:
        raise HTTPException(400, f"Höchstens {PIN_MAX} Chats anpinnen")
    if chat_id == "ida" or chat_id.startswith("untis:"):
        cur = local_pins()
        if body.pinned and chat_id not in cur:
            cur.append(chat_id)
        elif not body.pinned and chat_id in cur:
            cur.remove(chat_id)
        set_local_pins(cur)
        _pins = None
        return {"ok": True}
    await rest_call("PATCH", f"/v1/chats/{quote(chat_id, safe='')}", {"isPinned": body.pinned})
    _pins = _chats_cache = None
    return {"ok": True}


class Unread(BaseModel):
    message_id: str | None = None   # ab dieser Nachricht ungelesen; leer = nur den Chat als ungelesen markieren


@router.post("/chats/{chat_id}/unread")
async def mark_unread(chat_id: str, body: Unread | None = None):
    """Chat in Beeper wieder als ungelesen markieren (optional ab einer bestimmten Nachricht)."""
    check_ids(chat_id)
    mid = body.message_id if body else None
    if mid:
        check_ids(mid)
    chat = await rest_call("POST", f"/v1/chats/{quote(chat_id, safe='')}/unread", {"messageID": mid} if mid else {})
    n = chat.get("unreadCount") if isinstance(chat, dict) else None
    ids = list(dict.fromkeys([chat_id, *(group_members(chat_id) or [])]))
    for i in ids:
        _read_hold.pop(i, None)
    _clear_read_caches(set(ids))
    list_dirty()
    cnt = n if isinstance(n, int) else 1
    bus.publish({"type": "unread", "id": chat_id, "ids": ids, "unread": cnt})
    return {"ok": True, "unread": n if isinstance(n, int) else None}


# ---------------- Dateien und Sprachnachrichten senden (REST-API von Beeper Desktop) ----------------
UPLOAD_MAX = 95 * 1024 * 1024   # Cloudflare lässt pro Anfrage höchstens 100 MB durch
# WhatsApp spielt eine Sprachnachricht nur ab, wenn der Typ genau so lautet. Mit nacktem "audio/ogg" kommt sie beim Empfänger mit Häkchen an,
# lässt sich dort aber nicht öffnen (so gesehen am 17.11.2026; Beepers eigene Sprachnachrichten tragen "; codecs=opus").
VOICE_MIME = "audio/ogg; codecs=opus"
VOICE_FILTER = "highpass=f=70,loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000,asetpts=N/SR/TB"


async def to_ogg(data: bytes) -> bytes | None:
    """Sprachaufnahme aus dem Browser (WebM/MP4) → Ogg/Opus, das Format, das WhatsApp, Signal & Co. als Sprachnachricht erwarten.
    Über Dateien statt Pipes: So kann ffmpeg in der Aufnahme springen (MP4 mit moov am Ende, WebM ohne Längenangabe).
    Geht es schief, steht der Grund im Log – None heißt: nicht umgewandelt."""
    if not shutil.which("ffmpeg"):
        log.warning("Sprachnachricht: ffmpeg fehlt, nicht umgewandelt")
        return None
    with tempfile.TemporaryDirectory(prefix="voice-") as tmp:
        src, dst = os.path.join(tmp, "in"), os.path.join(tmp, "out.ogg")
        with open(src, "wb") as f:
            f.write(data)
        # Wie WhatsApps eigene Sprachnachrichten: 120-ms-Pakete, keine Zusatzangaben (Sprache, Encoder). Die Aufnahme kommt mit 128 kbit/s,
        # hier 48 kbit/s – mit 32 kbit/s nach zweimal Verlustkompression klang es dumpf.
        # asetpts zählt die Zeit ab 0 neu: Browser-Aufnahmen beginnen manchmal knapp vor 0, dann beginnt auch die Ogg-Datei bei −0,5 ms,
        # und WhatsApp auf Android lehnt sie ab („mit der Audiodatei stimmt etwas nicht“). Deshalb steht asetpts ganz am Ende der Kette.
        # Lautstärke: Handy-Aufnahmen kamen beim Empfänger arg leise an (Simon, 02.12.2026). loudnorm hebt auf −16 LUFS (wie WhatsApp-/Podcast-
        # Sprache) mit Spitzen höchstens −1,5 dBTP, highpass nimmt vorher Rumpeln/Wind weg, damit das nicht mit verstärkt wird.
        # loudnorm rechnet intern mit 192 kHz – aresample holt es auf 48 kHz zurück.
        p = await asyncio.create_subprocess_exec("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-i", src, "-vn", "-map", "0:a:0", "-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact",
                                                 "-ac", "1", "-ar", "48000", "-af", VOICE_FILTER, "-c:a", "libopus", "-b:a", "48k", "-application", "voip", "-frame_duration", "120",
                                                 "-f", "ogg", dst,
                                                 stdin=asyncio.subprocess.DEVNULL, stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.PIPE)
        try:
            _, err = await asyncio.wait_for(p.communicate(), 60)
        except asyncio.TimeoutError:
            p.kill()
            await p.wait()
            log.warning("Sprachnachricht: ffmpeg nach 60 s abgebrochen (Aufnahme %d Bytes)", len(data))
            return None
        out = b""
        if os.path.exists(dst):
            with open(dst, "rb") as f:
                out = f.read()
    if p.returncode != 0 or not out.startswith(b"OggS"):
        log.warning("Sprachnachricht: ffmpeg fehlgeschlagen (Code %s, Aufnahme %d Bytes, Anfang %r, Ergebnis %d Bytes): %s",
                    p.returncode, len(data), data[:12], len(out), err.decode("utf-8", "replace").strip()[-300:])
        return None
    return out


def att_type(mime: str, voice: bool) -> str:
    if voice:
        return "voice-note"
    if mime == "image/gif":
        return "gif"
    return next((t for t in ("image", "video", "audio") if mime.startswith(t + "/")), "file")


@router.post("/chats/{chat_id}/upload")
async def upload(chat_id: str, file: UploadFile = File(...), text: str = Form(""), reply_to: str = Form(""),
                 voice: bool = Form(False), duration: float = Form(0), sticker: bool = Form(False)):
    """Bild, Video, Datei oder Sprachnachricht senden: erst zu Beeper hochladen, dann als Anhang verschicken."""
    check_ids(chat_id)
    if reply_to:
        check_ids(reply_to)
        if reply_to.startswith("igs:"):
            raise HTTPException(400, "Auf Storys kannst du nur mit Text antworten")
    data = await file.read(UPLOAD_MAX + 1)
    if not data:
        raise HTTPException(400, "Leere Datei")
    if len(data) > UPLOAD_MAX:
        raise HTTPException(413, "Datei zu groß (höchstens 95 MB)")
    name = re.sub(r"[\\/\x00-\x1f]", "_", file.filename or "datei")[:200] or "datei"
    mime = (file.content_type or "application/octet-stream").split(";")[0].strip().lower()
    if voice:
        ogg = await to_ogg(data)
        if ogg:
            data, mime, name = ogg, VOICE_MIME, "Sprachnachricht.ogg"
        elif data.startswith(b"OggS"):
            mime = VOICE_MIME   # schon Ogg/Opus (Firefox): nur den Typ richtig setzen
        else:
            # Rohes WebM/MP4 als Sprachnachricht würde bei WhatsApp & Co. ankommen (Häkchen!), sich aber nicht abspielen lassen
            log.warning("Sprachnachricht an %s nicht gesendet: ließ sich nicht umwandeln (%s, %d Bytes)", chat_id, mime, len(data))
            raise HTTPException(422, "Die Aufnahme ließ sich nicht umwandeln – bitte nochmal aufnehmen")
    kind_ = "sticker" if sticker and mime.startswith("image/") else att_type(mime, voice)   # Favoriten-Sticker: kommt als Sticker an, nicht als Foto
    out = await send_attachment(chat_id, data, name, mime, kind_, duration=duration, text=text, reply_to=reply_to)
    return {"ok": True, "id": out.get("pendingMessageID"), "type": kind_}


async def send_attachment(chat_id: str, data: bytes, name: str, mime: str, kind_: str, duration: float = 0, text: str = "", reply_to: str = "") -> dict:
    """Datei zu Beeper hochladen und als Anhang in einen Chat schicken."""
    global _rest
    if not rest_base():
        raise HTTPException(409, "Beeper ist nicht eingerichtet")
    if _rest is None:
        _rest = httpx.AsyncClient(timeout=20)
    tok = get_settings().beeper_mcp_token
    what = f"{kind_} an {chat_id} ({mime}, {len(data)} Bytes)"   # fürs Log: ohne Text und Dateiname
    try:
        r = await _rest.post(rest_base() + "/v1/assets/upload", files={"file": (name, data, mime)}, data={"fileName": name, "mimeType": mime},
                             headers={"authorization": f"Bearer {tok}"} if tok else {}, timeout=300)
    except httpx.HTTPError as e:
        log.warning("Anhang %s nicht gesendet: Beeper beim Hochladen nicht erreichbar (%s)", what, e.__class__.__name__)
        raise HTTPException(502, "Beeper nicht erreichbar") from e
    try:
        up = r.json() if r.status_code == 200 else {}
    except ValueError:
        up = {}
    if not isinstance(up, dict) or not up.get("uploadID"):
        err = (up.get("error") if isinstance(up, dict) else "") or r.text
        log.warning("Anhang %s nicht gesendet: Hochladen zu Beeper ging nicht (HTTP %s): %s", what, r.status_code, str(err)[:200])
        raise HTTPException(502, f"Beeper: Hochladen ging nicht ({str(err)[:150]})")
    att: dict = {"uploadID": up["uploadID"], "type": kind_, "mimeType": mime, "fileName": name}
    if duration and 0 < duration < 36000:
        att["duration"] = round(duration, 2)
    body: dict = {"attachment": att}
    if text.strip():
        body["text"] = text.strip()[:8000]
    if reply_to:
        body["replyToMessageID"] = reply_to
    try:
        res = await rest_call("POST", f"/v1/chats/{quote(chat_id, safe='')}/messages", body)
    except HTTPException as e:
        log.warning("Anhang %s hochgeladen, aber nicht verschickt (HTTP %s): %s", what, e.status_code, e.detail)
        raise
    from . import stats
    if text.strip() or not SNAP_FILE.match(name):
        stats.on_chat_activity(chat_id)
    return res


# ---------------- Sticker-Favoriten ----------------
STICKER_ID = re.compile(r"^[0-9a-f]{32}$")


class StickerAdd(BaseModel):
    src: str = Field(max_length=4000)
    mime: str = Field("", max_length=120)


class Drafts(BaseModel):
    items: dict[str, dict] = Field(default_factory=dict, max_length=200)


class ClientLog(BaseModel):
    what: str = Field(max_length=60)
    info: dict = Field(default_factory=dict)


@router.post("/clientlog")
async def client_log(body: ClientLog):
    """Kurze Meldungen der App (z. B. Sprachaufnahme: Format, Größe, Fehler) – nur fürs Log, damit Fehler am Handy sichtbar werden."""
    info = json.dumps(body.info, ensure_ascii=False)[:500]
    log.info("App: %s %s", re.sub(r"[^\w .:-]", "", body.what)[:60], info)
    return {"ok": True}


@router.get("/drafts")
async def draft_list():
    return {"items": store.drafts()}


@router.post("/drafts")
async def draft_save(body: Drafts):
    """Entwürfe gesammelt sichern (beim Verlassen eines Chats oder wenn die App in den Hintergrund geht). Neuer gewinnt."""
    return {"items": store.save_drafts(body.items)}


@router.get("/stickers")
async def sticker_list():
    return {"items": store.stickers()}


@router.post("/stickers")
async def sticker_add(body: StickerAdd):
    """Sticker aus einer Nachricht zu den Favoriten: die Datei wird einmal geholt und im Volume gesichert."""
    check_src(body.src)
    data, ct = await media_bytes(body.src, body.mime)
    if not ct.startswith("image/"):
        raise HTTPException(415, "Das ist kein Bild-Sticker")
    if len(data) > store.MAX_STICKER:
        raise HTTPException(413, "Sticker zu groß")
    already = store.has_sticker(store.sticker_id(data))
    return {"ok": True, "id": store.add_sticker(data, ct, body.src), "already": already}


@router.get("/stickers/check")
async def sticker_check(src: str, mime: str = ""):
    """Prüft per SHA-256, ob ein Sticker (auch mit anderer Beeper-Quelle) schon in den Favoriten liegt."""
    check_src(src)
    if not (sid := _media_hash.get(src)):
        data, ct = await media_bytes(src, mime)
        if not ct.startswith("image/") or len(data) > store.MAX_STICKER:
            return {"id": None, "favorite": False}
        sid = _remember_hash(src, data, ct)
    return {"id": sid, "favorite": bool(sid and store.has_sticker(sid))}


@router.get("/stickers/{sid}")
async def sticker_file(request: Request, sid: str):
    if not STICKER_ID.match(sid) or not (got := store.sticker(sid)):
        raise HTTPException(404, "Sticker nicht gefunden")
    return bytes_response(request, *got)


@router.delete("/stickers/{sid}")
async def sticker_del(sid: str):
    if not STICKER_ID.match(sid):
        raise HTTPException(404, "Sticker nicht gefunden")
    store.del_sticker(sid)
    return {"ok": True}


# ---------------- Bearbeiten und Weiterleiten ----------------
class Edit(BaseModel):
    text: str = Field(min_length=1, max_length=8000)


@router.put("/chats/{chat_id}/messages/{msg_id}")
async def edit(chat_id: str, msg_id: str, body: Edit):
    """Eigene Textnachricht bearbeiten (Beeper: nur Text, keine Nachrichten mit Anhang; ob es geht, entscheidet das Netzwerk)."""
    check_ids(chat_id, msg_id)
    text = body.text.strip()
    if not text:
        raise HTTPException(400, "Leere Nachricht")
    if caps_edit(await chat_caps(chat_id)) is False:
        raise HTTPException(400, "Dieses Netzwerk kann keine Nachrichten bearbeiten")
    await rest_call("PUT", f"/v1/chats/{quote(chat_id, safe='')}/messages/{quote(msg_id, safe='')}", {"text": text})
    for k in [k for k in _older if k[0] == chat_id]:   # ältere Seiten dieses Chats neu holen, sonst stünde dort der alte Text
        _older.pop(k, None)
    return {"ok": True}


class FwdFile(BaseModel):
    src: str = Field(max_length=4000)
    mime: str = Field("", max_length=120)
    name: str = Field("", max_length=200)
    kind: str = Field("file", max_length=10)
    duration: float = 0
    sticker: bool = False
    gif: bool = False


class Forward(BaseModel):
    text: str = Field("", max_length=8000)
    files: list[FwdFile] = Field(default_factory=list, max_length=10)


EXT = {"image/jpeg": "jpg", "image/png": "png", "image/webp": "webp", "image/gif": "gif", "video/mp4": "mp4", "audio/ogg": "ogg", "audio/mpeg": "mp3", "audio/mp4": "m4a"}


@router.post("/chats/{chat_id}/forward")
async def forward(chat_id: str, body: Forward):
    """Nachricht in einen anderen Chat weiterleiten. Beeper kennt kein echtes Weiterleiten: Text und Anhänge werden dort neu gesendet
    (die Dateien holt der Dienst direkt bei Beeper, sie laufen nicht übers Handy)."""
    check_ids(chat_id)
    text = body.text.strip()
    if not text and not body.files:
        raise HTTPException(400, "Nichts zum Weiterleiten")
    for f in body.files:
        check_src(f.src)
    if chat_id.startswith("untis:"):
        from . import untis
        att = []
        for f in body.files:
            data, ct = await media_bytes(f.src, f.mime)
            mime = ct if ct != "application/octet-stream" else (f.mime.split(";")[0].strip().lower() or ct)
            name = re.sub(r"[\\/\x00-\x1f]", "_", f.name)[:200] or f"datei.{EXT.get(mime, 'bin')}"
            att.append((name, data, mime))
        await untis.deliver(chat_id[len("untis:"):], text, None, att)
        return {"ok": True}
    if chat_id == "ida":
        from . import ida
        fids = []
        for f in body.files:
            data, ct = await media_bytes(f.src, f.mime)
            mime = ct if ct != "application/octet-stream" else (f.mime.split(";")[0].strip().lower() or ct)
            name = re.sub(r"[\\/\x00-\x1f]", "_", f.name)[:200] or f"datei.{EXT.get(mime, 'bin')}"
            r = await ida.client().post("/api/v1/uploads", params={"any": "true"}, files={"file": (name, data, mime)}, timeout=60)
            if r.status_code < 400:
                fids.append(r.json()["id"])
        await ida.start(text or "Weitergeleitete Datei", files=fids or None)
        return {"ok": True}
    for i, f in enumerate(body.files):
        data, ct = await media_bytes(f.src, f.mime)
        mime = ct if ct != "application/octet-stream" else (f.mime.split(";")[0].strip().lower() or ct)
        voice = f.kind == "audio" and "ogg" in mime
        t = "sticker" if f.sticker else "gif" if f.gif else att_type(mime, voice)
        name = re.sub(r"[\\/\x00-\x1f]", "_", f.name)[:200] or f"datei.{EXT.get(mime, 'bin')}"
        await send_attachment(chat_id, data, name, mime, t, duration=f.duration, text=text if i == 0 else "")
    if text and not body.files:
        await rest_call("POST", f"/v1/chats/{quote(chat_id, safe='')}/messages", {"text": text})
    return {"ok": True}


# ---------------- Info-Seite (wie "Kontaktinfo" bei WhatsApp) ----------------
async def about_one(chat_id: str) -> dict:
    if chat_id.startswith("untis:"):
        from . import untis
        return await untis.about_one(chat_id[len("untis:"):])
    if chat_id == "ida":
        from . import ida
        return (await ida.ida_about())["chats"][0]
    r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}")
    if r.status_code != 200:
        raise HTTPException(404 if r.status_code == 404 else 502, "Chat nicht gefunden")
    d = r.json()
    people = [{"id": p["id"], "name": (p.get("fullName") or "").strip(), "phone": p.get("phoneNumber") or "", "username": p.get("username") or "",
               "email": p.get("email") or "", "admin": bool(p.get("isAdmin")), "self": bool(p.get("isSelf")), "bot": bool(p.get("isNetworkBot"))}
              for p in (d.get("participants") or {}).get("items", []) if isinstance(p, dict) and p.get("id")]
    net = d.get("network") or d.get("accountID") or ""
    if (d.get("accountID") or "").lower() in BEEPER_ONLY:
        net = await beeper_nets(chat_id) or net
    return {"id": chat_id, "title": (d.get("title") or "").strip(), "network": net,
            "description": plain(d.get("description") or "")[:2000], "type": d.get("type") or "", "muted": bool(d.get("isMuted")),
            "archived": bool(d.get("isArchived")), "pinned": bool(d.get("isPinned")), "expiry": d.get("messageExpirySeconds") or 0,
            "can_edit": caps_edit(d.get("capabilities")) is not False,
            "total": int((d.get("participants") or {}).get("total") or len(people)), "people": people[:300]}


# ---------------- Einzelchat mit einem Gruppenmitglied (Gruppeninfo → Mitglied antippen) ----------------
# Beeper kann nicht nach Teilnehmern suchen; die ganze Chatliste (alle Seiten, ~1 s für 500 Chats) gibt aber zu jedem Einzelchat
# den Gegenüber. Daraus ein Verzeichnis Konto + Person → Chat, 5 Minuten gemerkt (bei einem Fehltreffer frühestens nach 30 s neu).
_dm_index: tuple[float, dict] | None = None


async def dm_index(fresh: bool = False) -> dict:
    global _dm_index
    age = time.monotonic() - _dm_index[0] if _dm_index else 1e9
    if _dm_index and age < (30 if fresh else 300):
        return _dm_index[1]
    idx: dict[tuple[str, str], str] = {}
    cur = None
    for _ in range(25):
        kw = {"limit": 200, **({"cursor": cur, "direction": "before"} if cur else {})}
        r = await rest_get("/v1/chats", **kw)
        if r.status_code != 200:
            raise HTTPException(502, "Beeper: Chats nicht lesbar")
        d = r.json()
        for c in d.get("items") or []:
            if isinstance(c, dict) and c.get("type") == "single":
                for p in (c.get("participants") or {}).get("items") or []:
                    if isinstance(p, dict) and p.get("id") and not p.get("isSelf"):
                        idx.setdefault((c.get("accountID") or "", p["id"]), str(c.get("localChatID") or c.get("id")))
        cur = d.get("oldestCursor")
        if not d.get("hasMore") or not d.get("items") or not cur:
            break
    _dm_index = (time.monotonic(), idx)
    return idx


@router.get("/chats/{chat_id}/dm")
async def dm_of(chat_id: str, user: str):
    """Der Einzelchat mit einem Mitglied der Gruppe chat_id (gleiches Konto, also gleiche App) – 404, wenn es keinen gibt."""
    r = await rest_get(f"/v1/chats/{quote(chat_id, safe='')}")
    acc = (r.json().get("accountID") or "") if r.status_code == 200 else ""
    for fresh in (False, True):
        idx = await dm_index(fresh)
        hit = idx.get((acc, user)) or next((v for (a, u), v in idx.items() if u == user), None)
        if hit:
            return {"id": hit}
    raise HTTPException(404, "Noch kein Einzelchat mit dieser Person")


@router.get("/chats/{chat_id}/about")
async def about(chat_id: str):
    """Kontakt- bzw. Gruppeninfo; bei zusammengeführten Chats eine Info pro Chat."""
    check_ids(chat_id)
    ids = group_members(chat_id) or [chat_id]
    got = await asyncio.gather(*(about_one(c) for c in ids), return_exceptions=True)
    chats = [g for g in got if isinstance(g, dict)]
    if not chats:
        raise HTTPException(502, "Beeper: Info nicht lesbar")
    return {"chats": chats}


async def group_collage(info: dict, seed: str = "") -> tuple[bytes, str] | None:
    """Gruppe ohne eigenes Bild: die Mitglieder (Profilbild oder Buchstabe) dicht in einem großen Kreis (groupav, SVG mit eingebetteten Bildern)."""
    people = [(pid, p) for pid, p in info["people"].items() if not p["self"]][:groupav.MAX_PEOPLE]
    if not people:
        return None
    got = await asyncio.gather(*(avatar_bytes(p["img"]) if p["img"] else asyncio.sleep(0) for _, p in people), return_exceptions=True)
    members = [{"key": pid, "name": p["name"], "img": g if isinstance(g, tuple) and len(g[0]) < 400 * 1024 else None}
               for (pid, p), g in zip(people, got)]
    return groupav.render(members, seed), "image/svg+xml"


@router.get("/avatar/{chat_id}")
async def avatar(chat_id: str, user: str = ""):
    """Profilbild eines Chats (Gruppenbild bzw. Bild der anderen Person) oder – mit user – eines Gruppenmitglieds."""
    if not re.match(r"^[\w!:.@=+-]{1,300}$", chat_id) or len(user) > 300:
        raise HTTPException(400, "Ungültige ID")
    if not user and (own := store.chat_avatar(chat_id)):   # eigenes Bild geht vor Beeper
        return Response(own[0], media_type=own[1], headers={"cache-control": "private, max-age=31536000, immutable", "x-content-type-options": "nosniff"})
    info = await chat_info(chat_id)
    url = (info["people"].get(user) or {}).get("img", "") if user else info["img"]
    got = await avatar_bytes(url) if url else None
    if not got and not user and info.get("group"):
        got = await group_collage(info, chat_id)
    if not got:
        return Response(status_code=404, headers={"cache-control": "private, max-age=3600"})
    return Response(got[0], media_type=got[1], headers={"cache-control": "private, max-age=86400", "x-content-type-options": "nosniff"})


AV_MIME = ("image/png", "image/jpeg", "image/webp", "image/gif")


def _own_av_id(chat_id: str) -> None:
    if not re.match(r"^[\w!:.@=+-]{1,300}$", chat_id) or chat_id == "ida" or chat_id.startswith(("ida:", "untis:", "kept:")):
        raise HTTPException(400, "Für diesen Chat geht kein eigenes Bild")


@router.get("/avatars")
async def own_avatars():
    """Welche Chats ein eigenes Profilbild haben (Chat → Version)."""
    return {"avatars": store.chat_avatars()}


@router.put("/avatar/{chat_id}")
async def put_own_avatar(chat_id: str, file: UploadFile = File(...)):
    """Eigenes Profilbild für einen Chat – Person, Gruppe oder zusammengeführter Chat. Nur in IDA Chats, Beeper bleibt unberührt."""
    _own_av_id(chat_id)
    data = await file.read(5 * 1024 * 1024 + 1)
    if not data or len(data) > 5 * 1024 * 1024:
        raise HTTPException(400, "Bild fehlt oder ist größer als 5 MB")
    store.set_chat_avatar(chat_id, data, file.content_type if file.content_type in AV_MIME else "image/jpeg")
    bus.publish({"type": "avatars"})
    return {"ok": True, "avatars": store.chat_avatars()}


@router.delete("/avatar/{chat_id}")
async def delete_own_avatar(chat_id: str):
    _own_av_id(chat_id)
    store.set_chat_avatar(chat_id, None)
    bus.publish({"type": "avatars"})
    return {"ok": True, "avatars": store.chat_avatars()}


@router.get("/stream")
async def stream(request: Request):
    """Server-Sent Events: {"type": "chat", "id", "title", "new"} wenn sich ein Chat geändert hat, {"type": "list"} bei Sammeländerungen."""
    q = bus.subscribe()

    async def gen():
        try:
            yield "retry: 3000\n\n"
            while True:
                try:
                    evt = await asyncio.wait_for(q.get(), 20)
                except asyncio.TimeoutError:
                    yield ": ping\n\n"
                    continue
                yield f"data: {json.dumps(evt, ensure_ascii=False)}\n\n"
        finally:
            bus.unsubscribe(q)

    return StreamingResponse(gen(), media_type="text/event-stream", headers={"cache-control": "no-cache", "x-accel-buffering": "no"})


# ---------------- Link-Vorschau selbst holen (z. B. Snapchat: Beeper liefert dort keine) ----------------
# Holt Titel, Beschreibung und Bild aus den og:-Angaben der Seite. Nur öffentliche Adressen (kein Heimnetz, kein Server-Inneres).
_og: dict[str, tuple[float, dict]] = {}
_ogimg: dict[str, tuple[float, bytes, str]] = {}
_web: httpx.AsyncClient | None = None
OG_TTL = 6 * 3600
UA = "Mozilla/5.0 (compatible; IDA-Chats-Linkvorschau; +facebookexternalhit/1.1)"


def _public_url(u: str) -> bool:
    import ipaddress
    import socket
    from urllib.parse import urlsplit
    try:
        p = urlsplit(u)
        if p.scheme not in ("http", "https") or not p.hostname or len(u) > 2000:
            return False
        for info in socket.getaddrinfo(p.hostname, p.port or (443 if p.scheme == "https" else 80), proto=socket.IPPROTO_TCP):
            if not ipaddress.ip_address(info[4][0]).is_global:
                return False
        return True
    except (ValueError, OSError):
        return False


async def _web_get(u: str, limit: int) -> httpx.Response | None:
    """GET mit eigener Weiterleitung (jede Station wird geprüft) und Größenlimit."""
    global _web
    if _web is None:
        _web = httpx.AsyncClient(timeout=8, headers={"user-agent": UA, "accept-language": "de,en;q=0.8"})
    for _ in range(5):
        if not await asyncio.to_thread(_public_url, u):
            return None
        try:
            async with _web.stream("GET", u) as r:
                if r.is_redirect and r.headers.get("location"):
                    u = str(r.url.join(r.headers["location"]))
                    continue
                if r.status_code >= 400:
                    return None
                buf = bytearray()
                async for chunk in r.aiter_bytes():
                    buf += chunk
                    if len(buf) > limit:
                        break
                r._content = bytes(buf[:limit])   # noqa: SLF001 – gelesener Anfang reicht
                return r
        except httpx.HTTPError:
            return None
    return None


def _meta(page: str, *names: str) -> str:
    for n in names:
        for pat in (rf'<meta[^>]+(?:property|name)=["\']{re.escape(n)}["\'][^>]*content=["\']([^"\']*)',
                    rf'<meta[^>]+content=["\']([^"\']*)["\'][^>]*(?:property|name)=["\']{re.escape(n)}["\']'):
            if (mm := re.search(pat, page, re.I)) and mm[1].strip():
                return html.unescape(mm[1]).strip()
    return ""


@router.get("/link")
async def link_preview(url: str):
    """Vorschau zu einem Link: {title, summary, img, w, h}. img zeigt auf /link/img (über den Dienst geladen)."""
    url = url.strip()
    hit = _og.get(url)
    if hit and time.time() - hit[0] < OG_TTL:
        return hit[1]
    out: dict = {"url": url, "title": "", "summary": "", "img": ""}
    r = await _web_get(url, 600_000)
    if r is not None and "html" in r.headers.get("content-type", ""):
        page = r.content.decode(r.encoding or "utf-8", "replace")
        title = _meta(page, "og:title", "twitter:title") or html.unescape((re.search(r"<title[^>]*>([^<]{1,300})", page, re.I) or [None, ""])[1]).strip()
        out["title"] = plain(title)[:200]
        out["summary"] = plain(_meta(page, "og:description", "twitter:description", "description"))[:300]
        img = _meta(page, "og:image:secure_url", "og:image", "twitter:image", "twitter:image:src")
        if img:
            out["img"] = str(r.url.join(img))
            for k, n in (("w", "og:image:width"), ("h", "og:image:height")):
                v = _meta(page, n)
                out[k] = int(v) if v.isdigit() else None
    elif r is not None and r.headers.get("content-type", "").startswith("image/"):
        out["img"] = url
    if len(_og) > 2000:
        _og.clear()
    _og[url] = (time.time(), out)
    return out


@router.get("/link/img")
async def link_img(u: str):
    hit = _ogimg.get(u)
    if not hit or time.time() - hit[0] > OG_TTL:
        r = await _web_get(u, 8_000_000)
        ctype = (r.headers.get("content-type", "") if r is not None else "").split(";")[0].strip().lower()
        if r is None or ctype not in ("image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"):
            raise HTTPException(404, "Kein Bild")
        if sum(len(x[1]) for x in _ogimg.values()) > 80_000_000:
            _ogimg.clear()
        hit = _ogimg[u] = (time.time(), r.content, ctype)
    return Response(hit[1], media_type=hit[2], headers={"cache-control": "private, max-age=86400", "content-security-policy": "default-src 'none'",
                                                         "x-content-type-options": "nosniff"})
