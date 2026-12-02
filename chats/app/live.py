"""Live: solange die App irgendwo offen ist, fragt der Dienst Beeper alle paar Sekunden nach den zuletzt aktiven Chats und sagt den
offenen Fenstern Bescheid, wenn sich einer geändert hat (neue Aktivität oder Ungelesen-Zahl). Ohne offene App fragt er nur selten
(ARCHIVE_POLL_S) – dann nur, um neue Nachrichten zu merken (store.py). Ist ein Handy für Benachrichtigungen angemeldet, fragt er
alle PUSH_POLL_S Sekunden und schickt bei neuen ungelesenen Nachrichten eine Meldung (push.py).

Live-Kanal: Zusätzlich hört listen() auf Beepers WebSocket (/v1/ws). Meldet Beeper etwas (neue/geänderte Nachricht oder Chat),
läuft der Abgleich sofort statt erst nach der nächsten Pause. Solange der Kanal steht, fragt der Dienst nur noch alle
LIVE_BACKUP_S Sekunden als Sicherheitsnetz; reißt er ab (PC schläft, Beeper startet neu), gelten sofort wieder die kurzen
Abstände, und listen() verbindet sich mit wachsender Pause (1 s … 30 s) neu."""
import asyncio
import json
import logging
import re

from . import api, bus, keep, mailcodes, push, stats, store
from .api import archive
from .config import get_settings

log = logging.getLogger("chats.live")
SCHEDULE_ALL_S = 60.0   # so oft plant der Abgleich die ganze Startseite für Statistik/Sicherung ein
PIN_RECHECK_S = 20.0    # so oft holt er angepinnte Chats ohne sonstige Änderung frisch (gelesen auf einem anderen Gerät)
WS_EVENTS = ("chat.upserted", "chat.deleted", "message.upserted", "message.deleted")
WS_SETTLE_S = 0.4       # nach einem Ereignis kurz sammeln: Beeper schickt oft mehrere auf einmal (z. B. zwei message.upserted je Nachricht)
WS_RECHECK_S = 1.5      # fand der Abgleich nach einem Ereignis nichts Neues, einmal so viel später nachsehen (Beepers Liste hinkt manchmal nach)
WS_MIN_GAP_S = 2.0      # Abgleiche wegen Meldungen höchstens so oft (ab Beginn des letzten): in einer lebhaften Gruppe sonst Dauerlast auf Beeper,
                        # und der Proxy reiht alle Anfragen hintereinander – Simons eigene (Chat öffnen, senden) müssten warten
WS_BACKOFF_MAX_S = 30.0
WS_MISS_LOG_S = 600.0   # „Live-Kanal hat etwas verpasst“ höchstens so oft ins Log

ws_up = False                       # Live-Kanal steht (angemeldet, Ereignisse kommen)
_poke: asyncio.Event | None = None  # „Beeper hat etwas gemeldet“ – weckt loop()


def poke_event() -> asyncio.Event:
    global _poke
    if _poke is None:
        _poke = asyncio.Event()
    return _poke


def ws_url() -> str:
    base = api.rest_base()
    return re.sub(r"^http", "ws", base, count=1) + "/v1/ws" if base else ""


def handle_ws(d: dict) -> str:
    """Eine Meldung vom Live-Kanal auswerten. Gibt zurück, was zu tun ist: "subscribe", "up", "poke" oder ""."""
    global ws_up
    t = d.get("type")
    if t == "ready":
        return "subscribe"
    if t == "subscriptions.updated":
        ws_up = True
        poke_event().set()   # gleich einmal abgleichen: zwischen Abriss und Neuanmeldung kann etwas passiert sein
        return "up"
    if t in WS_EVENTS:
        poke_event().set()
        return "poke"
    if t == "error":
        log.warning("Live-Kanal meldet Fehler: %s %s", d.get("code"), str(d.get("message"))[:200])
    return ""


async def listen() -> None:
    """Beepers Live-Kanal hören, solange der Dienst läuft. Fehler und Abrisse sind normal (PC schläft) – dann neu verbinden."""
    global ws_up
    from websockets.asyncio.client import connect   # erst hier: ohne Live-Kanal wird es nie gebraucht
    backoff = 1.0
    was_up = False
    while True:
        s = get_settings()
        url = ws_url()
        if not s.live_ws or not url:
            ws_up = False
            await asyncio.sleep(30)
            continue
        try:
            headers = {"Authorization": f"Bearer {s.beeper_mcp_token}"} if s.beeper_mcp_token else {}
            async with connect(url, additional_headers=headers, open_timeout=10, ping_interval=25, ping_timeout=20,
                               max_size=None, close_timeout=3) as ws:
                async for raw in ws:
                    try:
                        d = json.loads(raw)
                    except (TypeError, ValueError):
                        continue
                    what = handle_ws(d) if isinstance(d, dict) else ""
                    if what == "subscribe":
                        await ws.send(json.dumps({"type": "subscriptions.set", "chatIDs": ["*"]}))
                    elif what == "up":
                        backoff = 1.0
                        if not was_up:
                            log.info("Live-Kanal zu Beeper steht")
                        was_up = True
        except asyncio.CancelledError:
            ws_up = False
            raise
        except Exception as e:  # noqa: BLE001 – Abriss, Beeper aus, Proxy neu gestartet …
            if was_up:
                log.warning("Live-Kanal zu Beeper abgerissen (%s) – solange wieder kurze Abfragen", type(e).__name__)
            else:
                log.debug("Live-Kanal: %s", e)
        if ws_up:
            poke_event().set()   # loop() soll sofort auf die kurzen Abstände zurückschalten
        ws_up = False
        was_up = False
        await asyncio.sleep(backoff)
        backoff = min(backoff * 2, WS_BACKOFF_MAX_S)


async def remember(ids: list[str]) -> None:
    """Geänderte Chats einmal laden, damit ihre Nachrichten gemerkt sind – auch wenn sie später jemand löscht."""
    for i in ids:
        try:
            await archive(i)
        except Exception as e:  # noqa: BLE001
            log.debug("Merken %s: %s", i, e)


def _real(c: dict) -> int:
    return max(0, int(c.get("unread") or 0) - int(c.get("stories") or 0))


def _rb(before: tuple) -> int:
    return before[3] if len(before) > 3 else before[1]


async def check(state: dict) -> None:
    # Dieselbe erste Seite, die die App bekommt (Beeper-Sammelchats aufgeteilt, Snaps still) – gebaut und gleich für die App gemerkt
    items = (await api.build_first_page())["items"]
    try:
        mailcodes.from_chats(items)   # Bestätigungscodes aus Chats merken, auch wenn die App zu ist
    except Exception as e:  # noqa: BLE001
        log.warning("Codes aus Chats: %s", e)
    # 4. Wert: ungelesen ohne eingemischte Instagram-Storys (früherer Story-Modus; heute landen Storys nicht mehr von selbst im Chat)
    sig = {c["id"]: (c["at"], c["unread"], c.get("snaps", 0), _real(c)) for c in items}
    old = state.get("sig")
    state["sig"] = sig
    changed_items = [c for c in items if old is None or old.get(c["id"], ("",))[0] != c["at"]]
    changed = [c["id"] for c in changed_items]
    if old is not None:
        quiet_sc = push.snaps_quiet()
        for c in changed_items:
            cid = c["id"]
            if "snapchat" not in (c.get("network") or "").lower() or quiet_sc:
                stats.on_chat_activity(cid, c.get("at") or "")
    to_remember = changed if get_settings().archive_poll_s > 0 else []
    if to_remember and not (state.get("job") and not state["job"].done()):
        state["job"] = asyncio.create_task(remember(to_remember))
    if get_settings().archive_poll_s > 0:
        # Die ganze Startseite nur alle SCHEDULE_ALL_S einplanen, sonst nur Geänderte (spart Tabellen-Scans alle paar Sekunden)
        now = asyncio.get_running_loop().time()
        if old is None or now - state.get("sched_at", 0.0) >= SCHEDULE_ALL_S:
            state["sched_at"] = now
            top = [c["id"] for c in items]
        else:
            top = []
        if top or changed:
            keep.auto_schedule(changed if old is not None else [], top)
            stats.auto_schedule(top or changed)
    if old is None:
        state.pop("pin_sig", None)
        return
    fresh: list[dict] = []
    gone: list[str] = []
    any_changed = False
    ar, ar_nets = push.autoreads(), push.net_autoreads()
    metas = store.metas()
    names = store.chat_names()
    for c in items:
        before = old.get(c["id"])
        if before != sig[c["id"]]:
            any_changed = True
            more_unread = _real(c) > (_rb(before) if before else 0)
            grp = store.group_of(c["id"])
            title = (metas.get(grp, {}).get("name") if grp else "") or names.get(c["id"]) or c["title"]
            if more_unread and push.autoread_of(c["id"], ar, c.get("network", ""), ar_nets) == "always":   # sofort gelesen: keine Meldung, in Beeper gelesen
                try:
                    await api.beeper_read(c['id'])
                    api.list_dirty()
                    c["unread"] = 0
                    sig[c["id"]] = (c["at"], 0, c.get("snaps", 0), 0)
                    bus.publish({"type": "chat", "id": c["id"], "title": title, "new": False, "unread": 0, "at": c["at"], "snaps": c.get("snaps", 0)})
                    continue
                except Exception as e:  # noqa: BLE001
                    log.warning("Automatisch gelesen %s: %s", c["id"], e)
            bus.publish({"type": "chat", "id": c["id"], "title": title, "new": more_unread, "unread": c["unread"], "at": c["at"], "snaps": c.get("snaps", 0)})
            if more_unread:
                fresh.append(c)
            elif before and before[1] > 0 and c["unread"] == 0:
                gone.append(c["id"])
    if any_changed:
        api._pins = None
    if bus.count():
        # Angepinnte Chats außerhalb der Top 40: bei Änderungen sofort, sonst höchstens alle PIN_RECHECK_S frisch von Beeper
        now = asyncio.get_running_loop().time()
        if any_changed or now - state.get("pin_at", 0.0) >= PIN_RECHECK_S:
            state["pin_at"] = now
            api._pins = None
        try:
            pin_items = await api.pinned()
        except Exception:  # noqa: BLE001
            pin_items = []
        pin_sig = {c["id"]: (c["at"], c["unread"], c.get("snaps", 0), _real(c)) for c in pin_items if c.get("id") and c["id"] not in sig}
        old_pin = state.get("pin_sig")
        state["pin_sig"] = pin_sig
        if old_pin is not None:
            for c in pin_items:
                cid = c.get("id")
                if not cid or cid in sig:
                    continue
                before = old_pin.get(cid)
                if before != pin_sig.get(cid):
                    more_unread = _real(c) > (_rb(before) if before else 0)
                    grp = store.group_of(cid)
                    title = (metas.get(grp, {}).get("name") if grp else "") or names.get(cid) or c["title"]
                    bus.publish({"type": "chat", "id": cid, "title": title, "new": more_unread, "unread": c["unread"], "at": c["at"], "snaps": c.get("snaps", 0)})
                    if before and before[1] > 0 and c["unread"] == 0:
                        gone.append(cid)
    else:
        state.pop("pin_sig", None)
    # Gelesen (hier, in Beeper oder auf einem anderen Gerät): Meldung am Handy wegnehmen – bei zusammengeführten Chats erst,
    # wenn keiner der Gruppe mehr Ungelesenes hat
    for i in gone:
        key = push.note_key(i)
        if key == i or not any(sig.get(m, ("", 0))[1] for m in api.group_members(key)):
            asyncio.create_task(push.dismiss(key))
    if fresh and push.has_subs():
        await notify(fresh)


# Anruf: die Brücken liefern nur einen englischen Hinweis („Incoming call. Use the WhatsApp app to answer.“) – in der Meldung deutsch
_CALL = re.compile(r"^(incoming|missed)\s+(group\s+)?(video\s+|voice\s+|audio\s+)?call\b\.?(\s+use the [\w ]{1,20} app to (answer|join)\.?)?$", re.I)


def _call(text: str) -> str:
    x = _CALL.match(text)
    if not x:
        return ""
    missed, video = x[1].lower() == "missed", "video" in (x[3] or "").lower()
    name = "Gruppenanruf" if x[2] else "Videoanruf" if video else "Anruf" if missed else "Sprachanruf"
    return f"{'📹' if video else '📞'} {'Verpasster ' if missed else ''}{name}"


# Einmalansicht (WhatsApp): „You received a view once message. For added privacy, you can only open it on the WhatsApp app.“
_ONCE = re.compile(r"^you (received|sent) a view once (message|photo|video|voice message)\b", re.I)
_ONCE_NAME = {"photo": "Foto", "video": "Video", "voice message": "Sprachnachricht"}


def _once(text: str) -> str:
    x = _ONCE.match(text)
    if not x:
        return ""
    k = _ONCE_NAME.get(x[2].lower())
    return f"① {k} zur einmaligen Ansicht" if k else "① Einmalansicht"


def _what(p: dict) -> str:
    """Text der Meldung; ohne Text ein Hinweis auf den Anhang."""
    text = re.sub(r"\s+", " ", api.plain(p.get("text") or "")).strip()
    if text:
        return _call(text) or _once(text) or text[:300]
    att = [a for a in p.get("attachments") or [] if isinstance(a, dict)]
    kinds = [api.kind(a) for a in att]
    t = (p.get("type") or "").upper()
    if any(a.get("isVoiceNote") for a in att) or t == "VOICE":
        return "🎤 Sprachnachricht"
    if "video" in kinds or t == "VIDEO":
        return "🎥 Video"
    if any(a.get("isSticker") for a in att) or t == "STICKER":
        return "Sticker"
    if "image" in kinds or t == "IMAGE":
        return "📷 Foto"
    if kinds or t in ("FILE", "AUDIO", "MEDIA"):
        return "📎 Datei"
    return "Neue Nachricht"


async def notify(chats: list[dict]) -> None:
    """Eine Meldung pro Chat mit neuen Nachrichten – außer stummgeschaltet (hier oder in Beeper)."""
    m = push.mutes()
    chats = [c for c in chats if not c.get("muted") and not push.muted(c["id"], m)]
    if not chats:
        return
    api._chats_cache = None   # Vorschau ganz frisch holen
    try:
        prev = {k: c.get("preview") for c in await api.rest_chats() for k in (c.get("localChatID"), c.get("id")) if k}
    except Exception:  # noqa: BLE001 – ohne Vorschau trotzdem melden
        prev = {}
    metas = store.metas()
    names = store.chat_names()
    for c in chats:
        p = prev.get(c["id"]) if isinstance(prev.get(c["id"]), dict) else {}
        if not p and c.get("beeper_merged"):   # Chat hinter einem Beeper-Sammelchat: steht nicht in der REST-Liste
            p = await api._sub_last(c["id"], c["at"]) or {}
        if "snapchat" in (c.get("network") or "") and (st := api._snap_cache.get(c["id"])) and st[1].get("last") and push.snaps_quiet():
            p = st[1]["last"]   # nicht den Snap danach melden, sondern die echte Nachricht
        if p.get("isSender"):
            continue
        grp = store.group_of(c["id"])
        title = (metas.get(grp, {}).get("name") if grp else "") or names.get(c["id"]) or c["title"]
        who = (p.get("senderName") or "").strip() if c.get("type") == "group" and api.ro_of(c["id"]) != "c" else ""   # Kanal: kein Bot-Name
        body = _what(p) if p else ("Neue Nachricht" if c["unread"] <= 1 else f"{c['unread']} neue Nachrichten")
        push.new_note(grp or c["id"])
        try:
            await push.send({"chat": grp or c["id"], "from": c["id"], "title": title[:80], "body": f"{who}: {body}" if who else body,
                             "unread": c["unread"], "at": p.get("timestamp") or c["at"],
                             "av": (metas.get(grp, {}).get("avatar") if grp else "") or c["id"]})
        except Exception as e:  # noqa: BLE001
            log.warning("Push für %s: %s", c["id"], e)


def pause_s(s, app_open: bool, subs: bool, live: bool) -> tuple[float, float]:
    """(Pause bis zur nächsten Abfrage, Pause ohne Live-Kanal). App offen: oft; App zu: so oft, dass die Liste beim Öffnen frisch
    bereitliegt (cache_poll_s), mit angemeldetem Handy für Benachrichtigungen ggf. öfter (push_poll_s); sonst nur zum Merken.
    Steht der Live-Kanal, ist die Abfrage nur Sicherheitsnetz (live_backup_s) – Neues meldet Beeper dann selbst."""
    fast = s.live_poll_s if app_open else min([w for w in (s.push_poll_s if subs else 0, s.cache_poll_s, s.archive_poll_s) if w > 0], default=0)
    if fast > 0 and live and s.live_backup_s > 0:
        return max(fast, s.live_backup_s), fast
    return fast, fast


async def loop() -> None:
    state: dict = {}
    listener = asyncio.create_task(listen()) if get_settings().live_ws else None
    poke = poke_event()
    recheck = False   # nach einem Ereignis ohne sichtbare Änderung einmal kurz darauf nachsehen
    last_start = -WS_MIN_GAP_S   # Beginn des letzten Abgleichs (Uhr der Ereignisschleife)
    try:
        while True:
            s = get_settings()
            wait, _ = pause_s(s, bool(bus.count()), push.has_subs(), ws_up)
            # Die App nimmt den gemerkten Stand, solange er jünger ist. Mit Live-Kanal darf er alt sein: Jede Änderung bei Beeper löst
            # sofort einen Abgleich aus, ein 45 s alter Stand ist also noch aktuell. Reißt der Kanal ab, gilt ab der nächsten Runde der kurze Abstand.
            api.SNAP_MAX_AGE = wait * 2 + 5 if wait > 0 else 0
            poked = poke.is_set()
            poke.clear()
            if wait > 0:
                if poked or recheck:
                    api._chats_cache = None   # Beeper hat gerade etwas gemeldet: nicht die bis zu 5 s alte Liste nehmen
                before = state.get("sig")
                was_recheck = recheck
                last_start = asyncio.get_running_loop().time()
                try:
                    await check(state)
                    same = before is not None and state.get("sig") == before
                    recheck = poked and same and not was_recheck
                    if ws_up and not poked and not was_recheck and before is not None and not same:
                        # Sicherheitsnetz fand etwas, das der Live-Kanal nicht gemeldet hat (Kanal hängt, ohne abzureißen?)
                        if last_start - state.get("miss_at", -WS_MISS_LOG_S) >= WS_MISS_LOG_S:
                            state["miss_at"] = last_start
                            log.warning("Live-Kanal hat eine Änderung nicht gemeldet – erst die Abfrage hat sie gefunden")
                except Exception as e:  # noqa: BLE001 – live darf nie sterben
                    log.warning("Live-Abgleich: %s", e)
                    wait = max(wait, 30)
                    recheck = False
                    api.SNAP_MAX_AGE = 0   # Abgleich hakt: die App baut selbst frisch (mit dem letzten Stand als Rückfall)
            else:
                state.pop("sig", None)
                recheck = False
            if recheck:
                wait = max(WS_RECHECK_S, last_start + WS_MIN_GAP_S - asyncio.get_running_loop().time())
            # Warten, bis die Pause um ist, Beeper etwas meldet oder die App auf-/zugeht (dann gelten andere Abstände)
            loop_ = asyncio.get_running_loop()
            end = loop_.time() + (wait if wait > 0 else 2)
            open_before = bool(bus.count())
            while loop_.time() < end and bool(bus.count()) == open_before:
                try:
                    await asyncio.wait_for(poke.wait(), timeout=min(2, max(0.05, end - loop_.time())))
                except asyncio.TimeoutError:
                    continue
                if wait > 0:
                    # weitere Meldungen derselben Nachricht mitnehmen; höchstens alle WS_MIN_GAP_S ein Abgleich, Meldungen dazwischen fasst der nächste zusammen
                    await asyncio.sleep(max(WS_SETTLE_S, last_start + WS_MIN_GAP_S - loop_.time()))
                    break
                poke.clear()   # gerade gar keine Abfrage nötig (alles aus): Meldung verwerfen
    finally:
        if listener:
            listener.cancel()
