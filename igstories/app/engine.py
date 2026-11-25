"""Instagram-Anbindung (instagrapi): Login mit gemerkter Sitzung, Story-Leiste in Abständen wie ein Mensch, Storys sichern.

Grundsätze:
- Nichts gilt als gesehen: story_seen/media_seen nur, wenn du eine Story likst (wie in der App) – sonst sieht die Person nicht, dass du sie angeschaut hast.
- Ohne beobachtete Personen geht keine einzige Anfrage an Instagram.
- Pro Runde höchstens zwei Anfragen: die Story-Leiste (wie beim Öffnen der App) und – nur wenn nötig – ein gebündeltes
  reels_media für die beobachteten Personen (wie das Antippen ihrer Storys).
- Bei „bitte warten“/Rate-Limit/Bestätigung: lange Pause statt erneut versuchen.
Alles hier läuft in einem eigenen Thread (instagrapi ist blockierend) – nie in der Ereignisschleife des Servers."""
import json
import logging
import random
import threading
import time
from datetime import datetime
from pathlib import Path
from zoneinfo import ZoneInfo

from . import db, parse
from .config import get_settings

log = logging.getLogger("igstories")

REELS_BATCH = 20


class Engine:
    def __init__(self) -> None:
        self.cl = None
        self.status = "aus"          # aus | anmelden | ok | bestätigung nötig | pause | fehler
        self.error = ""
        self.last_poll = 0.0
        self.next_poll = 0.0
        self.pause_until = 0.0
        self.halted = False          # Login endgültig abgelehnt: keine Versuche mehr bis zum Neustart (neue Zugangsdaten)
        self._wake = threading.Event()
        self._code = threading.Event()
        self._code_val = ""
        self._stop = False
        self._thread: threading.Thread | None = None
        self._lock = threading.Lock()   # instagrapi-Client nie gleichzeitig aus Abruf-Thread und Story-Antwort benutzen

    # ---------------- Zustand / Steuerung ----------------
    @property
    def data(self) -> Path:
        return Path(get_settings().ig_data)

    def watch(self) -> list[str]:
        try:
            return [u for u in json.loads(db.get_meta("watch", "[]")) if isinstance(u, str)]
        except ValueError:
            return []

    def set_watch(self, names: list[str]) -> list[str]:
        clean = sorted({n.strip().lstrip("@").lower() for n in names if n and n.strip()})[:200]
        added = set(clean) - set(self.watch())
        db.set_meta("watch", json.dumps(clean))
        if added and self.status in ("ok", "aus", "anmelden"):
            # Neu eingeschaltet: bald einmal nachsehen (nicht sofort – wie jemand, der kurz danach die App öffnet)
            self.next_poll = min(self.next_poll or 1e18, time.time() + random.uniform(45, 120))
            self._wake.set()
        return clean

    def view(self) -> dict:
        s = get_settings()
        return {"status": self.status, "error": self.error, "configured": bool((s.ig_username and s.ig_password) or s.ig_sessionid),
                "last_poll": self.last_poll, "next_poll": self.next_poll, "pause_until": self.pause_until, "watch": len(self.watch())}

    def poll_soon(self) -> bool:
        if self.halted:
            return False
        if time.time() - self.last_poll < 120:   # nicht öfter als alle 2 Minuten von Hand
            return False
        self.next_poll = time.time() + random.uniform(3, 10)
        self._wake.set()
        return True

    def challenge_code(self, code: str) -> bool:
        if self.status != "bestätigung nötig":
            return False
        self._code_val = code.strip()
        self._code.set()
        return True

    def start(self) -> None:
        if self._thread and self._thread.is_alive():
            return
        self._thread = threading.Thread(target=self._run, name="igstories", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop = True
        self._wake.set()
        self._code.set()

    # ---------------- Mensch-ähnliche Pausen ----------------
    @staticmethod
    def human_delay(lo: float = 1.5, hi: float = 3.5) -> None:
        mean, sigma = (lo + hi) / 2, (hi - lo) / 4
        time.sleep(max(lo, min(hi, random.gauss(mean, sigma))))

    def _interval(self) -> float:
        s = get_settings()
        base = random.uniform(s.ig_poll_min_s, s.ig_poll_max_s)
        hour = datetime.now(ZoneInfo(s.ig_tz)).hour
        return base * (s.ig_night_factor if hour < 7 else 1.0)

    # ---------------- Login ----------------
    def _challenge_handler(self, username, choice=None) -> str:
        """instagrapi fragt nach dem Code (Mail/SMS von Instagram): warten, bis er über POST /challenge kommt (höchstens 15 Min.)."""
        self.status, self.error = "bestätigung nötig", f"Instagram hat einen Bestätigungscode geschickt ({choice or 'Mail/SMS'})"
        self._code.clear()
        self._code.wait(900)
        code, self._code_val = self._code_val, ""
        if not code:
            raise RuntimeError("Kein Bestätigungscode eingegeben")
        self.status, self.error = "anmelden", ""
        return code

    def _login(self) -> bool:
        from instagrapi import Client
        from instagrapi.exceptions import LoginRequired
        s = get_settings()
        sid = s.ig_sessionid.strip()
        has_pw = bool(s.ig_username and s.ig_password)
        if not (has_pw or sid):
            self.status, self.error = "aus", "IG_USERNAME/IG_PASSWORD (oder IG_SESSIONID) fehlen"
            return False
        self.status = "anmelden"
        sess = self.data / "session.json"
        cl = Client()
        cl.delay_range = [2, 5]
        cl.challenge_code_handler = self._challenge_handler
        try:
            cl.set_locale("de_DE")
            cl.set_country("DE")
            cl.set_country_code(49)
            cl.set_timezone_offset(int(datetime.now(ZoneInfo(s.ig_tz)).utcoffset().total_seconds()))
        except Exception:  # noqa: BLE001 – ältere instagrapi-Fassungen
            pass

        def fresh() -> None:
            # Mit Sitzungs-Cookie aus dem Browser kein Passwort-Login (der scheitert gerade oft mit „App veraltet“)
            self.human_delay(2.5, 4.5)
            if sid:
                cl.login_by_sessionid(sid)
            else:
                cl.login(s.ig_username, s.ig_password)

        if sess.is_file():
            # Gemerkte Sitzung samt Gerät: kein neues Gerät für Instagram, meist gar kein Login-Aufruf
            cl.load_settings(sess)
            try:
                if has_pw and not sid:
                    cl.login(s.ig_username, s.ig_password)
                self.human_delay(1.2, 2.5)
                cl.get_timeline_feed()
            except LoginRequired:
                old = cl.get_settings()
                cl.set_settings({})
                cl.set_uuids(old.get("uuids") or {})
                fresh()
        else:
            fresh()
        self.data.mkdir(parents=True, exist_ok=True)
        cl.dump_settings(sess)
        self.cl = cl
        self.status, self.error = "ok", ""
        log.info("Instagram angemeldet")
        return True

    @staticmethod
    def _final_login_error(e: Exception) -> str:
        """Fehler, bei denen ein neuer Versuch mit denselben Zugangsdaten nichts bringt (und das Konto nur verdächtig macht)."""
        from instagrapi import exceptions as ex
        if isinstance(e, getattr(ex, "ClientNeedsUpgradeError", ())):
            return ("Instagram lehnt den Passwort-Login ab („App veraltet“) – oft eigentlich falsches Passwort oder "
                    "Kontobestätigung nötig. Ausweg: IG_SESSIONID aus dem Browser in die .env, dann igstories neu starten.")
        if isinstance(e, (ex.BadPassword, ex.BadCredentials)):
            return "Instagram: Benutzername oder Passwort falsch – in der .env korrigieren, dann igstories neu starten."
        if isinstance(e, AssertionError) and "sessionid" in str(e).lower():
            return "IG_SESSIONID ist ungültig (ganzen Wert des Cookies „sessionid“ kopieren), dann igstories neu starten."
        return ""

    # ---------------- Eine Runde ----------------
    def _download(self, url: str, dest: Path) -> bool:
        if not url:
            return False
        if dest.is_file():
            return True
        import requests
        try:
            r = requests.get(url, timeout=60, headers={"User-Agent": getattr(self.cl, "user_agent", "") or "Instagram"})
            if r.status_code != 200 or not r.content:
                return False
            dest.parent.mkdir(parents=True, exist_ok=True)
            tmp = dest.with_suffix(dest.suffix + ".part")
            tmp.write_bytes(r.content)
            tmp.replace(dest)
            return True
        except Exception as e:  # noqa: BLE001
            log.info("Download %s: %s", dest.name, e)
            return False

    def _reels_media(self, user_pks: list[str]) -> dict[str, list[dict]]:
        from instagrapi import config as igconf
        out: dict[str, list[dict]] = {}
        for i in range(0, len(user_pks), REELS_BATCH):
            part = user_pks[i:i + REELS_BATCH]
            if i:
                self.human_delay(2.0, 4.5)
            res = self.cl.private_request("feed/reels_media/", {
                "supported_capabilities_new": json.dumps(igconf.SUPPORTED_CAPABILITIES),
                "source": "reel_feed_timeline", "_uid": str(self.cl.user_id), "_uuid": self.cl.uuid, "user_ids": part})
            got = parse.reels(res)
            for pk in part:   # wer in der (erfolgreichen) Antwort fehlt, hat gerade keine Storys
                out[pk] = got.get(pk, [])
        return out

    def poll(self) -> dict:
        """Eine Runde: Story-Leiste, dann gebündelt die Storys der beobachteten Personen mit Neuem oder laufenden Storys."""
        db.expire_old()
        watch = self.watch()
        if not watch:
            return {"skipped": "niemand beobachtet"}
        self.human_delay(1.5, 3.2)
        tray = parse.tray(self.cl.get_reels_tray_feed(reason="pull_to_refresh"))
        self.last_poll = time.time()
        in_tray = {t["username"]: t for t in tray if t["username"] in watch}
        for t in in_tray.values():
            db.put_user(t["username"], t["pk"], t["full_name"])
        known_users = db.users(watch)
        fresh = [t["pk"] for name, t in in_tray.items() if t["latest"] > known_users.get(name, {}).get("latest", 0)]
        # laufende Storys prüfen (gelöscht?): nur bei beobachteten Personen
        watched_pks = {u["pk"] for u in known_users.values() if u.get("pk")}
        check = [pk for pk in db.live_users() if pk in watched_pks]
        todo = list(dict.fromkeys(fresh + check))
        if not todo:
            return {"tray": len(tray), "checked": 0, "new": 0}
        self.human_delay(1.0, 2.8)
        reels = self._reels_media(todo)
        live = db.live_of(todo)
        new = gone = 0
        media = self.data / "media"
        for upk, items in reels.items():
            ids = {s["pk"] for s in items}
            for s in sorted(items, key=lambda x: x["taken_at"]):
                if s["pk"] in db.known([s["pk"]]):
                    continue
                # Sofort herunterladen: die Adressen von Instagram laufen nach Stunden ab
                s["has_img"] = self._download(s["img_url"], media / f"{s['pk']}.jpg")
                s["has_vid"] = self._download(s["vid_url"], media / f"{s['pk']}.mp4") if s["kind"] == "video" else False
                if not s["has_img"] and not s["has_vid"]:
                    continue
                if db.add(s):
                    new += 1
                self.human_delay(0.4, 1.2)
            for pk in live.get(upk, []):
                if pk not in ids:
                    db.gone(pk)
                    gone += 1
        for name, t in in_tray.items():
            db.set_latest(name, t["latest"])
        return {"tray": len(tray), "checked": len(todo), "new": new, "gone": gone}

    # ---------------- Auf eine Story antworten ----------------
    def reply(self, pk: str, user_pk: str, text: str, kind: str) -> dict:
        """Antwort auf eine Story als Direktnachricht, wie in der App (reel_share): bei der Person erscheint sie als
        „Hat auf deine Story geantwortet“ mit der Story darüber. story_seen wird dabei nicht aufgerufen."""
        if self.halted:
            raise RuntimeError(self.error or "Instagram-Login abgelehnt")
        if not self._lock.acquire(timeout=90):
            raise RuntimeError("Instagram ist gerade beschäftigt, gleich nochmal versuchen")
        try:
            if self.cl is None and not self._login():
                raise RuntimeError(self.error or "Instagram nicht angemeldet")
            cl = self.cl
            self.human_delay(0.6, 1.6)
            token = cl.generate_mutation_token()
            data = {
                "action": "send_item",
                "is_shh_mode": "0",
                "send_attribution": "reel_feed_timeline",
                "client_context": token,
                "mutation_token": token,
                "offline_threading_id": token,
                "recipient_users": json.dumps([[int(user_pk)]]),
                "media_id": f"{pk}_{user_pk}",
                "reel_id": str(user_pk),
                "text": text,
                "entry": "reel",
                "containermodule": "reel_feed_timeline",
            }
            res = cl.private_request("direct_v2/threads/broadcast/reel_share/", params={"media_type": "video" if kind == "video" else "photo"},
                                     data=cl.with_default_data(data), with_signature=False)
        finally:
            self._lock.release()
        if not isinstance(res, dict) or res.get("status") != "ok":
            raise RuntimeError(f"Instagram: {str((res or {}).get('message') or res)[:200]}")
        log.info("Story-Antwort gesendet (Story %s)", pk)
        return {"ok": True}

    def like(self, pk: str, user_pk: str, on: bool) -> dict:
        """Story liken (Herz wie in der App) oder das Like zurücknehmen. Beim Liken gilt die Story wie in der App als gesehen –
        sonst taucht das Herz bei der Person nicht auf (Instagram zeigt Likes in der Liste der Zuschauer)."""
        if self.halted:
            raise RuntimeError(self.error or "Instagram-Login abgelehnt")
        if not self._lock.acquire(timeout=90):
            raise RuntimeError("Instagram ist gerade beschäftigt, gleich nochmal versuchen")
        try:
            if self.cl is None and not self._login():
                raise RuntimeError(self.error or "Instagram nicht angemeldet")
            # Nicht cl.story_like(): das schlägt die Story vorher über die öffentliche Web-Schnittstelle nach (media_user → graphql),
            # und die antwortet mit 401. Mit der vollen ID <story>_<person> braucht es keine Nachfrage.
            cl, mid = self.cl, f"{pk}_{user_pk}"
            self.human_delay(0.4, 1.2)
            if on:
                cl.media_seen([mid])
                self.human_delay(0.3, 0.9)
            res = cl.private_request(f"story_interactions/{'send' if on else 'unsend'}_story_like", cl.with_action_data({
                "media_id": mid, "_uid": str(cl.user_id), "source_of_like": "button", "tray_session_id": cl.tray_session_id,
                "viewer_session_id": cl.client_session_id, "container_module": "reel_feed_timeline"}))
            ok = isinstance(res, dict) and res.get("status") == "ok"
        finally:
            self._lock.release()
        if not ok:
            raise RuntimeError("Instagram hat das Like nicht angenommen")
        log.info("Story %s %s", pk, "geliked" if on else "Like zurückgenommen")
        return {"ok": True, "liked": on}

    def _cleanup_media(self) -> None:
        keep = get_settings().ig_media_keep_days * 86400
        for p in (self.data / "media").glob("*"):
            try:
                if time.time() - p.stat().st_mtime > keep:
                    p.unlink()
            except OSError:
                pass

    # ---------------- Schleife ----------------
    def _run(self) -> None:
        from instagrapi.exceptions import ChallengeRequired, LoginRequired, PleaseWaitFewMinutes, RateLimitError
        db.init(str(self.data / "igstories.db"))
        if not self.next_poll:
            self.next_poll = time.time() + random.uniform(20, 60)
        while not self._stop:
            wait = max(1.0, self.next_poll - time.time())
            self._wake.wait(min(wait, 300))
            self._wake.clear()
            if self._stop:
                return
            if self.halted or time.time() < self.next_poll:
                continue
            if not self.watch():
                db.expire_old()
                self.next_poll = time.time() + 300
                continue
            try:
                with self._lock:
                    if self.cl is None and not self._login():
                        self.next_poll = time.time() + 3600
                        continue
                    res = self.poll()
                log.info("Runde: %s", res)
                self.status, self.error = "ok", ""
                self._cleanup_media()
                self.next_poll = time.time() + self._interval()
            except (PleaseWaitFewMinutes, RateLimitError) as e:
                self.pause_until = time.time() + random.uniform(3600, 7200)
                self.status, self.error = "pause", f"Instagram bremst: {e}"[:300]
                self.next_poll = self.pause_until
                log.warning("Instagram bremst – Pause bis %s", time.strftime("%H:%M", time.localtime(self.pause_until)))
            except (ChallengeRequired, LoginRequired) as e:
                self.cl = None
                self.status, self.error = "fehler", f"Anmeldung nötig: {e}"[:300]
                self.next_poll = time.time() + random.uniform(3600, 5400)
                log.warning("Instagram-Anmeldung: %s", e)
            except Exception as e:  # noqa: BLE001 – die Schleife darf nie sterben
                if self.cl is None and (msg := self._final_login_error(e)):
                    self.halted = True
                    self.next_poll = time.time() + 365 * 86400   # nicht inf: /status liefert JSON
                    self.status, self.error = "fehler", msg[:300]
                    log.warning("Instagram-Login abgelehnt, keine weiteren Versuche bis zum Neustart: %s", e)
                    continue
                self.status, self.error = "fehler", str(e)[:300]
                self.next_poll = time.time() + random.uniform(1200, 2400)
                log.warning("Runde fehlgeschlagen: %s", e)


engine = Engine()
