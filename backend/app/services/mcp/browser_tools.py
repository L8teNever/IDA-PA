"""browser_*-Tools: Alle Agenten (Chat, Routinen, Code-Threads) bedienen einen echten Browser – ansehen, klicken, tippen, Videos, Konsole.

Der Browser läuft bei Cloudflare, siehe services/browser/session.py. Jeder Chat hat seinen eigenen. Ergebnisse: Text und auf Wunsch Bilder
(MCP-Bildblöcke), deshalb ruft der Hub dieses Modul direkt auf und ohne Datenbank-Sitzung. Nicht für Stella: im Gespräch dauert es zu lange.
"""
import asyncio
import base64
import json
import time
from urllib.parse import urlsplit

from ...config import get_settings
from ...db import session_scope
from ...models import Chat
from .. import files as file_svc
from ..browser import access, session as browser
from ..browser.cdp import Gone, Slow
from ..browser.session import DEVICES, FAST, FULL, from_box, host_of, to_box
from ..code import approvals
from ..errors import Invalid
from .web_tools import FOREIGN

ALL = "all"
E = {"type": "string"}
N = {"type": "number"}
MAX_ELEMENTS = 120
MAX_ACTIONS = 25
ACTIONS = ("klick", "doppelklick", "rechtsklick", "zeigen", "ziehen", "tippen", "taste", "waehlen", "scrollen", "warten", "video",
           "zurueck", "vor", "neu_laden", "tab", "tab_schliessen", "dialog")
KEYS = {"enter": ("Enter", 13), "tab": ("Tab", 9), "escape": ("Escape", 27), "esc": ("Escape", 27), "backspace": ("Backspace", 8), "entf": ("Delete", 46),
        "delete": ("Delete", 46), "leertaste": (" ", 32), "space": (" ", 32), "hoch": ("ArrowUp", 38), "runter": ("ArrowDown", 40), "links": ("ArrowLeft", 37),
        "rechts": ("ArrowRight", 39), "arrowup": ("ArrowUp", 38), "arrowdown": ("ArrowDown", 40), "arrowleft": ("ArrowLeft", 37), "arrowright": ("ArrowRight", 39),
        "pos1": ("Home", 36), "home": ("Home", 36), "ende": ("End", 35), "end": ("End", 35), "bildhoch": ("PageUp", 33), "pageup": ("PageUp", 33),
        "bildrunter": ("PageDown", 34), "pagedown": ("PageDown", 34), **{f"f{i}": (f"F{i}", 111 + i) for i in range(1, 13)}}
MODS = {"alt": 1, "strg": 2, "ctrl": 2, "control": 2, "meta": 4, "cmd": 4, "shift": 8, "umschalt": 8}


def enabled() -> bool:
    s = get_settings()
    return bool(s.browser_token and (s.cloudflare_account_id or s.cf_ai_account))


def spec() -> list[tuple[str, str, str, dict]]:
    obj = lambda props, req=(): {"type": "object", "properties": props, **({"required": list(req)} if req else {})}  # noqa: E731
    bild = {"type": "boolean", "description": "Screenshot mitschicken"}
    action = obj({
        "art": {"type": "string", "enum": list(ACTIONS), "description": "zeigen = Maus darüber halten; taste = Taste drücken; waehlen = Option einer Auswahlliste (text); "
                "warten = sekunden oder bis text erscheint; tab = zu Tab nummer wechseln; dialog = wie kommende Rückfragen (confirm/prompt) beantwortet werden, vor dem Klick setzen"},
        "element": {"type": "integer", "description": "Nummer aus der Elementliste, z. B. 12 für [12]"},
        "x": {**N, "description": "statt element: Punkt im Screenshot"}, "y": N,
        "nach_element": {"type": "integer", "description": "ziehen: Ziel"}, "nach_x": N, "nach_y": N,
        "text": {**E, "description": "tippen: neuer Inhalt des Felds; waehlen: Option; warten: Text; dialog: Antwort für prompt"},
        "anhaengen": {"type": "boolean", "description": "tippen: vorhandenen Inhalt behalten"},
        "enter": {"type": "boolean", "description": "tippen: danach Enter"},
        "taste": {**E, "description": "z. B. Enter, Escape, Tab, Runter, Leertaste, a, Strg+A"},
        "sekunden": {**N, "description": "warten: Dauer (höchstens 30); taste: so lange gedrückt halten (höchstens 10)"},
        "pixel": {**N, "description": "scrollen: positiv = nach unten, Standard 600"},
        "befehl": {"type": "string", "enum": ["abspielen", "pause", "springen", "stumm", "ton", "tempo"], "description": "video; ohne element das größte"},
        "wert": {**N, "description": "video: springen = Sekunde, ton = Lautstärke 0–100, tempo = z. B. 1.5"},
        "nummer": {"type": "integer", "description": "tab: 1 = erster"},
        "annehmen": {"type": "boolean", "description": "dialog: true = OK, false = Abbrechen (Standard)"}}, ("art",))
    return [
        (ALL, "browser_oeffnen", "Öffnet eine Seite in einem echten Browser (JavaScript läuft) und liefert Text, bedienbare Elemente mit Nummern und einen Screenshot. Danach mit "
         "browser_aktion bedienen. Für Seiten, die web_lesen nicht lesen kann, zum Bedienen von Webseiten und zum Testen von Webapps. In Code-Threads ist http://localhost:PORT die "
         "Sandbox des Threads: Server dort mit sandbox_ausfuehren im Hintergrund starten (nohup … &), dann hier öffnen; WebSockets (z. B. Vite-HMR) gehen dabei nicht. "
         "Auf den eigenen Seiten des Nutzers hinter Cloudflare Access (z. B. seine IDA-Apps) wirst du automatisch angemeldet und kannst dort Fehler suchen, zunächst nur ansehen. "
         "Ohne Ja des Nutzers nichts kaufen, senden, löschen oder anmelden.",
         obj({"url": {**E, "description": "http(s)-Adresse"},
              "modus": {"type": "string", "enum": [FAST, FULL], "description": "schnell (Standard, kostenlos): Lesen, Klicken, Formulare. voll: echtes Chromium für Videos, WebGL/Spiele, "
                        "genaue Darstellung oder wenn schnell nicht klappt – Zeit am Tag begrenzt, danach browser_schliessen"},
              "geraet": {"type": "string", "enum": list(DEVICES), "description": "Bildschirm, Standard desktop"},
              "aendern": {"type": "boolean", "description": "Nur für eigene Seiten des Nutzers hinter Access: auch speichern, senden, löschen. Das sind seine echten Daten, also nur, wenn er es will"},
              "bild": {**bild, "description": "Screenshot mitschicken, Standard true"}}, ("url",))),
        (ALL, "browser_ansehen", "Zeigt den jetzigen Stand der offenen Seite: Text, Elemente mit Nummern, Screenshot. Mit bilder mehrere Screenshots nacheinander, um Videos, Animationen oder Spiele zu verfolgen.",
         obj({"bild": {**bild, "description": "Standard true"}, "ganze_seite": {"type": "boolean", "description": "Screenshot der ganzen Seite statt nur des Fensters"},
              "bilder": {"type": "integer", "minimum": 1, "maximum": 6}, "abstand_s": {**N, "description": "Abstand zwischen den Bildern, Standard 1, höchstens 10"},
              "text_start": {"type": "integer", "minimum": 0, "description": "Text ab diesem Zeichen"}})),
        (ALL, "browser_aktion", "Bedient die offene Seite mit echter Maus und Tastatur: eine oder mehrere Aktionen nacheinander, danach der neue Stand. Bei einem Fehler hält es dort an. "
         "Nummern gelten, bis sich die Seite neu aufbaut.",
         obj({"aktionen": {"type": "array", "items": action, "minItems": 1, "maxItems": MAX_ACTIONS}, "bild": {**bild, "description": "Standard false"}}, ("aktionen",))),
        (ALL, "browser_js", "Führt JavaScript in der offenen Seite aus und gibt das Ergebnis zurück (Ausdruck; für mehrere Zeilen mit await: (async () => { … return x })()).", obj({"code": E}, ("code",))),
        (ALL, "browser_konsole", "Konsole der offenen Seite: Ausgaben, JavaScript-Fehler, fehlgeschlagene Anfragen. Zum Testen und zur Fehlersuche.",
         obj({"nur_fehler": {"type": "boolean"}, "leeren": {"type": "boolean", "description": "danach leeren"}})),
        (ALL, "browser_zeigen", "Zeigt dem Nutzer einen Screenshot der offenen Seite hier im Chat.", obj({"titel": E, "ganze_seite": {"type": "boolean"}})),
        (ALL, "browser_schliessen", "Schließt den Browser dieses Chats. Nach modus voll immer nutzen, wenn du fertig bist.", obj({})),
    ]


async def call(me, token: str, name: str, a: dict) -> list[dict]:
    """→ MCP-Inhalte (Text, Bilder)."""
    if not enabled():
        raise Invalid("Der Browser ist nicht eingerichtet (CLOUDFLARE_API_TOKEN, CLOUDFLARE_ACCOUNT_ID)")
    key = me.chat_id or token
    if name == "browser_schliessen":
        return _content({"ok": True, "war_offen": await browser.drop(key)})
    if name == "browser_oeffnen":
        return await _open(me, key, a)
    b = browser.current(key)
    async with b.lock:
        try:
            if name == "browser_ansehen":
                return await _look(b, a)
            if name == "browser_aktion":
                return await _act(b, a)
            if name == "browser_js":
                value = await b.js(to_box(str(a.get("code") or "")) if b.thread else str(a.get("code") or ""), 35)
                text = from_box(value if isinstance(value, str) else json.dumps(value, ensure_ascii=False, default=str))
                return _content({"ergebnis": text[:20000], **({"gekuerzt": True} if len(text) > 20000 else {}), **_news(b), "hinweis": FOREIGN})
            if name == "browser_konsole":
                rows = [c for c in b.console if not a.get("nur_fehler") or c["art"] in ("error", "assert")][-80:]
                if a.get("leeren"):
                    b.console.clear()
                b.errors.clear()
                return _content({"konsole": [f"{c['art']}: {c['text']}" for c in rows], "hinweis": FOREIGN})
            if name == "browser_zeigen":
                return await _show(b, me, a)
        except Gone as e:
            await browser.drop(key)
            raise Invalid(f"{e} Öffne die Seite mit browser_oeffnen neu.") from e
        except Slow as e:
            if b.mode == FAST:
                raise Invalid(f"{e} Diese Seite ist vermutlich zu viel für modus schnell: öffne sie mit modus voll.") from e
            raise
        except (TypeError, ValueError) as e:
            raise Invalid(f"Ungültige Angabe: {e}") from e
        finally:
            b.used = time.monotonic()
    raise Invalid(f"Unbekanntes Tool: {name}")


def _address(raw: str, thread: str | None) -> str:
    url = raw.strip()
    if url and "://" not in url:
        url = ("http://" if url.startswith(("localhost", "127.")) else "https://") + url
    try:
        u = urlsplit(url)
        host = u.hostname
        _ = u.port
    except ValueError as e:
        raise Invalid("Das ist keine gültige Adresse") from e
    if u.scheme not in ("http", "https") or not host:
        raise Invalid("Nur http- und https-Adressen")
    if u.username or u.password:
        raise Invalid("Adressen mit Zugangsdaten sind nicht erlaubt")
    boxed = to_box(url)
    if boxed != url and not thread:
        raise Invalid("localhost gibt es nur in Code-Threads (die Sandbox des Threads)")
    return boxed


async def _open(me, key: str, a: dict) -> list[dict]:
    from ..code import sandbox
    thread = me.chat_id if me.code and me.chat_id and sandbox.enabled() else None
    url = _address(str(a.get("url") or ""), thread)
    mode, device = a.get("modus") or None, a.get("geraet") or None
    if mode not in (None, FAST, FULL) or device not in (None, *DEVICES):
        raise Invalid("modus ist schnell oder voll, geraet ist desktop oder handy")
    own = await access.hosts() if me.code or me.is_main else frozenset()  # andere Agenten haben nicht alle Rechte auf diese Daten
    host = host_of(url)
    write = bool(a.get("aendern")) and host in own
    if write:
        await _may_write(me, host)
    for last in (False, True):
        b = await browser.get(key, mode, device, thread, own)
        async with b.lock:
            try:
                b.write = write
                if host in own:
                    await b.sign_in(host)
                await b.goto(url)
                try:
                    out = await _look(b, {"bild": a.get("bild", True)})
                except Invalid as e:
                    raise Slow(f"Die Seite lässt sich nicht auslesen: {e}") from e
                if last:
                    out[0]["text"] = out[0]["text"].replace("{", '{"wechsel": "modus schnell kam mit der Seite nicht zurecht, jetzt läuft modus voll", ', 1)
                return out
            except (Gone, Slow):
                if b.mode == FULL or last:
                    await browser.drop(key)
                    raise
                mode = FULL  # Kitesurf ist noch eine Beta und bleibt an manchen Seiten hängen
            finally:
                b.used = time.monotonic()
    raise Invalid("Die Seite lässt sich nicht öffnen")


async def _may_write(me, host: str) -> None:
    if not me.code:
        if not me.interactive:
            raise Invalid("Ändern geht nur, wenn der Nutzer dabei ist. Ohne aendern kannst du die Seite ansehen.")
        return
    async with session_scope() as db:
        chat = await db.get(Chat, me.chat_id)
        mode = chat.permission_mode if chat else ""
    if mode != "full" and (await approvals.ask(me.chat_id, f"Browser: auf {host} ändern", {"seite": host})).get("behavior") != "allow":
        raise Invalid("Der Nutzer hat das abgelehnt. Ohne aendern kannst du die Seite ansehen.")


def _content(data: dict, images: list[bytes] = ()) -> list[dict]:
    return [{"type": "text", "text": json.dumps(data, ensure_ascii=False, default=str)},
            *({"type": "image", "data": base64.b64encode(i).decode(), "mimeType": "image/jpeg"} for i in images)]


def _news(b) -> dict:
    """Was seit der letzten Antwort passiert ist: Fehler und Rückfragen der Seite."""
    out = {}
    if b.errors:
        out["neue_fehler"] = [e[:250] for e in b.errors[-5:]] + ([f"… und {len(b.errors) - 5} weitere (browser_konsole)"] if len(b.errors) > 5 else [])
    if b.dialogs:
        out["dialoge"] = b.dialogs[-5:]
    b.errors, b.dialogs = [], []
    return out


async def _state(b, start: int = 0, size: int = 6000) -> dict:
    p = await b.page("look", start, size, MAX_ELEMENTS)
    out = {"url": from_box(p["url"]), "titel": p["titel"], "modus": b.mode}
    if (h := host_of(p["url"])) in b.signed:
        out["angemeldet"] = "ja, darf ändern (echte Daten)" if b.write else "ja, nur ansehen"
    elif h.endswith(".cloudflareaccess.com"):
        out["anmeldung"] = "Cloudflare Access sperrt diese Seite. Eigene Seiten direkt mit browser_oeffnen öffnen; kommt das dann auch, ist sie für IDA nicht freigegeben (docs/BROWSER.md)."
    if (code := b.status.get(b.session)) and code >= 400:
        out["http_status"] = code
    if len(b.tabs) > 1:
        out["tab"] = f"{list(b.tabs).index(b.tab) + 1} von {len(b.tabs)}"
    out |= _news(b)
    out["elemente_im_fenster"] = from_box(p["sichtbar"])
    if p["ausserhalb"]:
        out["elemente_ausserhalb"] = from_box(p["ausserhalb"])
    if p["weitere"] > 0:
        out["elemente_weitere"] = f"{p['weitere']} nicht aufgelistet, erst scrollen"
    out["fenster"] = f"{p['fenster'][0]}×{p['fenster'][1]}, gescrollt {p['gescrollt']} von {p['hoehe']}"
    out["text"] = from_box(p["text"])
    if start + size < p["text_gesamt"]:
        out["text_weiter_ab"] = start + size
    if b.mode == FAST and not p["text"] and not p["sichtbar"]:
        out["leer"] = "Die Seite sieht leer aus. Das liegt oft an modus schnell: mit modus voll prüfen, bevor du es für einen Fehler hältst."
    if p["videos"] and b.mode == FAST:
        out["video"] = "Videos spielen nur in modus voll."
    out["hinweis"] = FOREIGN
    return out


async def _look(b, a: dict) -> list[dict]:
    images = []
    if a.get("bild", True) is not False:
        count, gap = max(1, min(int(a.get("bilder") or 1), 6)), max(0.1, min(float(a.get("abstand_s") or 1), 10))
        for i in range(count):
            if i:
                await asyncio.sleep(gap)
            images.append(await b.shot(bool(a.get("ganze_seite"))))
    return _content(await _state(b, max(0, int(a.get("text_start") or 0))), images)


async def _act(b, a: dict) -> list[dict]:
    todo = a.get("aktionen")
    if not isinstance(todo, list) or not todo or len(todo) > MAX_ACTIONS or not all(isinstance(x, dict) for x in todo):
        raise Invalid(f"aktionen ist eine Liste mit 1 bis {MAX_ACTIONS} Aktionen")
    done, stopped = [], ""
    for i, x in enumerate(todo, 1):
        try:
            note = await _do(b, x)
        except (Gone, Slow):
            raise
        except (Invalid, TypeError, ValueError) as e:
            stopped = f"Aktion {i} ({x.get('art')}): {e}"
            break
        done.append(f"{i}. {x.get('art')}" + (f": {note}" if note else ""))
        if x.get("art") not in ("warten", "dialog", "video"):
            await b.settle(10)
    out = {"erledigt": done, **({"angehalten": stopped + " Spätere Aktionen liefen nicht."} if stopped else {}), **await _state(b, 0, 2500)}
    return _content(out, [await b.shot()] if a.get("bild") else [])


async def _point(b, x: dict, pre: str = "") -> tuple[float, float]:
    if x.get(pre + "element") is not None:
        p = await b.page("point", int(x[pre + "element"]))
        if p["gesperrt"]:
            raise Invalid("Das Element ist gesperrt.")
        if p["verdeckt"] and b.mode == FULL:  # Kitesurf misst das nicht zuverlässig genug, um deshalb abzulehnen
            raise Invalid(f"Das Element ist verdeckt von {from_box(p['verdeckt'])}. Erst schließen oder mit x/y klicken.")
        return p["x"], p["y"]
    if x.get(pre + "x") is None or x.get(pre + "y") is None:
        raise Invalid(f"{pre}element oder {pre}x und {pre}y fehlt.")
    return float(x[pre + "x"]), float(x[pre + "y"])


async def _mouse(b, kind: str, x: float, y: float, button: str = "none", clicks: int = 0, held: int = 0) -> None:
    await b.cmd("Input.dispatchMouseEvent", {"type": kind, "x": x, "y": y, "button": button, "clickCount": clicks, "buttons": held})


async def _click(b, x: float, y: float, button: str = "left", times: int = 1) -> None:
    held = 2 if button == "right" else 1
    await _mouse(b, "mouseMoved", x, y)
    for n in range(1, times + 1):
        await _mouse(b, "mousePressed", x, y, button, n, held)
        await _mouse(b, "mouseReleased", x, y, button, n)


async def _key(b, combo: str, hold: float = 0) -> None:
    parts = [combo] if len(combo) == 1 else [p for p in combo.split("+") if p] + (["+"] if combo.endswith("++") else [])
    if not parts:
        raise Invalid("taste fehlt.")
    mods = 0
    for p in parts[:-1]:
        if p.strip().lower() not in MODS:
            raise Invalid(f"Taste „{p}“ kenne ich nicht.")
        mods |= MODS[p.strip().lower()]
    last = parts[-1] if len(parts[-1]) == 1 else parts[-1].strip()
    if last.lower() in KEYS:
        key, code = KEYS[last.lower()]
        name = "Space" if key == " " else key
    elif len(last) == 1:
        key, code = (last.upper() if mods & 8 else last), ord(last.upper()) if last.isascii() and last.isalnum() else 0
        name = f"Key{last.upper()}" if last.isascii() and last.isalpha() else f"Digit{last}" if last.isascii() and last.isdigit() else ""
    else:
        raise Invalid(f"Taste „{last}“ kenne ich nicht.")
    text = "\r" if key == "Enter" else key if len(key) == 1 else ""
    ev = {"key": key, "code": name, "windowsVirtualKeyCode": code, "modifiers": mods}
    typed = bool(text) and not mods & 7
    extra = {"commands": ["selectAll"]} if mods & 6 and key.lower() == "a" else {}  # Strg+A macht sonst das Betriebssystem
    await b.cmd("Input.dispatchKeyEvent", {"type": "keyDown" if typed else "rawKeyDown", **ev, **({"text": text} if typed else {}), **extra})
    if hold:
        await asyncio.sleep(max(0.0, min(hold, 10)))
    await b.cmd("Input.dispatchKeyEvent", {"type": "keyUp", **ev})


async def _do(b, x: dict) -> str:
    art = x.get("art")
    if art in ("klick", "doppelklick", "rechtsklick"):
        px, py = await _point(b, x)
        before = len(b.tabs)
        await _click(b, px, py, "right" if art == "rechtsklick" else "left", 2 if art == "doppelklick" else 1)
        await asyncio.sleep(0.2)
        return "neuer Tab geöffnet" if len(b.tabs) > before else ""
    if art == "zeigen":
        px, py = await _point(b, x)
        await _mouse(b, "mouseMoved", px, py)
        return ""
    if art == "ziehen":
        px, py = await _point(b, x)
        zx, zy = await _point(b, x, "nach_")
        await _mouse(b, "mouseMoved", px, py)
        await _mouse(b, "mousePressed", px, py, "left", 1, 1)
        for i in range(1, 11):
            await _mouse(b, "mouseMoved", px + (zx - px) * i / 10, py + (zy - py) * i / 10, "left", 0, 1)
        await _mouse(b, "mouseReleased", zx, zy, "left", 1)
        return ""
    if art == "tippen":
        text = str(x.get("text") if x.get("text") is not None else "")
        if x.get("element") is None and x.get("x") is not None:
            px, py = await _point(b, x)
            await _click(b, px, py)
        state = await b.page("field", x.get("element"), text, bool(x.get("anhaengen")))
        if state != "gesetzt":
            if text:
                await b.cmd("Input.insertText", {"text": text})
            elif state == "markiert":
                await _key(b, "Backspace")
        if x.get("enter"):
            await _key(b, "Enter")
        return ""
    if art == "taste":
        await _key(b, str(x.get("taste") or ""), float(x.get("sekunden") or 0))
        return ""
    if art == "waehlen":
        await b.page("choose", x.get("element"), str(x.get("text") or ""))
        return ""
    if art == "scrollen":
        if x.get("element") is not None or x.get("x") is not None:
            px, py = await _point(b, x)
        else:
            w, h, _ = DEVICES[b.device]
            px, py = w / 2, h / 2
        if x.get("element") is None or x.get("pixel") is not None:
            await b.cmd("Input.dispatchMouseEvent", {"type": "mouseWheel", "x": px, "y": py, "deltaX": 0, "deltaY": float(x.get("pixel") or 600)})
            await asyncio.sleep(0.3)
        return ""
    if art == "warten":
        limit = max(0.1, min(float(x.get("sekunden") or (10 if x.get("text") else 1)), 30))
        if not x.get("text"):
            await asyncio.sleep(limit)
            return ""
        for _ in range(int(limit / 0.3) + 1):
            if await b.page("hasText", str(x["text"])):
                return "Text ist da"
            await asyncio.sleep(0.3)
        raise Invalid(f"„{x['text']}“ ist nach {limit:g} s nicht erschienen.")
    if art == "video":
        if b.mode == FAST:
            raise Invalid("Videos spielen nur in modus voll: Seite mit browser_oeffnen und modus voll öffnen.")
        if not x.get("befehl"):
            raise Invalid("befehl fehlt.")
        await b.page("video", x.get("element"), x["befehl"], x.get("wert"))
        await asyncio.sleep(1)
        return await b.page("videoState")
    if art in ("zurueck", "vor"):
        h = await b.cmd("Page.getNavigationHistory")
        i = h["currentIndex"] + (-1 if art == "zurueck" else 1)
        if not 0 <= i < len(h["entries"]):
            raise Invalid("Da gibt es keine Seite.")
        await b.cmd("Page.navigateToHistoryEntry", {"entryId": h["entries"][i]["id"]})
        await asyncio.sleep(0.3)
        return ""
    if art == "neu_laden":
        await b.cmd("Page.reload", {"ignoreCache": True})
        await asyncio.sleep(0.3)
        return ""
    if art in ("tab", "tab_schliessen"):
        tabs = list(b.tabs)
        n = int(x.get("nummer") or (tabs.index(b.tab) + 1 if art == "tab_schliessen" else 0))
        if not 1 <= n <= len(tabs):
            raise Invalid(f"Es gibt {len(tabs)} Tab(s).")
        if art == "tab_schliessen":
            if len(tabs) == 1:
                raise Invalid("Das ist der letzte Tab, nimm browser_schliessen.")
            await b.cdp.call("Target.closeTarget", {"targetId": tabs[n - 1]})
            await asyncio.sleep(0.3)
        else:
            b.tab = tabs[n - 1]
        await b.cdp.call("Target.activateTarget", {"targetId": b.tab})  # im Hintergrund pausiert Chromium Videos und Animationen
        return ""
    if art == "dialog":
        b.accept, b.answer = bool(x.get("annehmen")), str(x.get("text") or "")
        return "wird bestätigt" if b.accept else "wird abgelehnt"
    raise Invalid(f"art „{art}“ gibt es nicht.")


async def _show(b, me, a: dict) -> list[dict]:
    if not me.chat_id:
        raise Invalid("Hier gibt es keinen Chat, in dem der Nutzer das sehen könnte")
    data = await b.shot(bool(a.get("ganze_seite")))
    title = str(a.get("titel") or "").strip()[:200] or from_box(str(await b.js("document.title") or "Screenshot"))[:200]
    async with session_scope() as db:
        f = await file_svc.save(db, "screenshot.jpg", "image/jpeg", data, any_file=True)
        f.chat_id = me.chat_id
        info = {**file_svc.info(f), "titel": title, "vorschau": file_svc.previewable(f)}
    return _content({"ok": True, "datei": info, "hinweis": "Der Nutzer sieht das Bild jetzt im Chat."})
