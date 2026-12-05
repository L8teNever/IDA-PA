"""Instagram-Anbindung (instagrapi): Login mit gemerkter Sitzung, Story-Leiste in Abständen wie ein Mensch, Storys sichern.

Grundsätze:
- Nichts gilt als gesehen: story_seen/media_seen nur, wenn du eine Story likst (wie in der App) oder ausdrücklich „Als gesehen markieren“ drückst – sonst sieht die Person nicht, dass du sie angeschaut hast.
- Ohne beobachtete Personen (und ohne eingeschaltete Instagram-Liste) geht keine einzige Anfrage an Instagram.
- Instagram-Liste an: die Story-Leiste wird ganz gemerkt, und jede Runde lädt die Storys aller mit Neuem vor (wie die App beim
  Öffnen) – so kommen sie beim Antippen sofort vom Server.
- Pro Runde: die Story-Leiste (wie beim Öffnen der App) und – nur wenn nötig – gebündelte reels_media (je bis zu 20 Personen)
  für alle mit neuen Storys.
- Bei „bitte warten“/Rate-Limit/Bestätigung: lange Pause statt erneut versuchen.
- Nie von selbst neu anmelden: Beim Start (auch nach Update/Neustart) wird nur die gemerkte Sitzung (session.json) weiterbenutzt.
  Ist sie weg oder beendet Instagram sie, heißt es „abgemeldet“, bis du in IDA Chats → Einstellungen → Instagram „Anmelden“ tippst
  (POST /login). Jeder neue Login ist für Instagram ein Warnsignal, automatische Wiederholungen erst recht.
- Mit VPN-Profil (vpn.py) läuft alles über dein Zuhause; steht der Tunnel nicht, geht gar nichts raus.
Alles hier läuft in einem eigenen Thread (instagrapi ist blockierend) – nie in der Ereignisschleife des Servers."""
import json
import logging
import random
import re
import threading
import time
from datetime import datetime
from pathlib import Path
from zoneinfo import ZoneInfo

from . import db, parse
from .config import get_settings
from .vpn import VpnError, vpn

log = logging.getLogger("igstories")

REELS_BATCH = 20
USER_CACHE_S = 300      # Storys einer Person (Antippen in der Instagram-Liste) so lange nicht erneut bei Instagram holen
USER_RETRY_S = 45       # hat dabei etwas gefehlt (Download abgebrochen, Story nicht in der Antwort): so lange bis zum nächsten Versuch
MAX_TRIES = 3           # so oft versucht eine Runde, fehlende Storys nachzuholen
USER_GAP_S = 8          # zwischen zwei solchen Abrufen mindestens so viele Sekunden (wie jemand, der durchtippt)


# Nur Sätze, die nach einer Meldung an den Nutzer klingen – Bloks-Antworten sind voller Parameterwerte („Deploy: Not in Experiment“, „null null“)
MSG_WORDS = re.compile(r"sorry|wrong|try again|password|passwort|incorrect|falsch|account|konto|confirm|bestätig|suspicious|verdächtig|"
                       r"eligible|too many|zu viele|error|fehler|invalid|ungültig|find|gefunden|check|prüf|block|gesperrt|wait|warte|"
                       r"later|später|security|sicherheit|verif|approve|login|anmeld|notification|benachrichtig", re.I)

class Engine:
    def __init__(self) -> None:
        self.cl = None
        self.status = "aus"          # aus | anmelden | ok | abgemeldet | bestätigung nötig | pause | vpn getrennt | fehler
        self.error = ""
        self.last_poll = 0.0
        self.next_poll = 0.0
        self.pause_until = 0.0
        self.halted = False          # abgemeldet / Login abgelehnt: keine Anfragen mehr, bis du von Hand neu anmeldest
        self._want_login = False     # „Anmelden“ in IDA Chats getippt: der Abruf-Thread meldet sich einmal neu an
        self._login_sid = ""
        self._wake = threading.Event()
        self._code = threading.Event()
        self._code_val = ""
        self._stop = False
        self._thread: threading.Thread | None = None
        self._fetched: dict[str, float] = {}   # fetch_user: Person → wann zuletzt geholt
        self._tries: dict[tuple[str, int], int] = {}   # (Person, neueste Story) → Runden, in denen noch etwas fehlte
        self._dl_fail: dict[str, int] = {}   # Story → fehlgeschlagene Downloads
        self._failed: set[str] = set()       # Personen, bei denen beim letzten _store ein Download fehlschlug
        self._last_user = 0.0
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

    def tray_on(self) -> bool:
        """Instagram-Liste in IDA Chats an: die ganze Story-Leiste merken (wer gerade Storys hat), auch ohne Beobachtete."""
        return db.get_meta("tray_on", "0") == "1"

    def active(self) -> bool:
        return bool(self.watch()) or self.tray_on()

    def set_watch(self, names: list[str], tray: bool | None = None) -> list[str]:
        clean = sorted({n.strip().lstrip("@").lower() for n in names if n and n.strip()})[:200]
        added = set(clean) - set(self.watch())
        was = self.active()
        db.set_meta("watch", json.dumps(clean))
        if tray is not None:
            db.set_meta("tray_on", "1" if tray else "0")
            if not tray:
                db.set_meta("tray", "")
        if (added or (not was and self.active())) and self.status in ("ok", "aus", "anmelden"):
            # Neu eingeschaltet: bald einmal nachsehen (nicht sofort – wie jemand, der kurz danach die App öffnet)
            self.next_poll = min(self.next_poll or 1e18, time.time() + random.uniform(45, 120))
            self._wake.set()
        return clean

    # ---------------- Zugangsdaten ----------------
    # In IDA Chats eingegeben (Einstellungen → Instagram → Anmelden): account.json im Datenordner (nur für den Dienst lesbar),
    # geht vor IG_USERNAME/IG_PASSWORD aus der .env. Das Passwort wird nie zurückgegeben oder geloggt.
    @property
    def _account_file(self) -> Path:
        return self.data / "account.json"

    def creds(self) -> tuple[str, str]:
        try:
            a = json.loads(self._account_file.read_text())
            if a.get("username") and a.get("password"):
                return str(a["username"]), str(a["password"])
        except (OSError, ValueError, AttributeError):
            pass
        s = get_settings()
        return s.ig_username, s.ig_password

    def _save_account(self, username: str, password: str) -> None:
        """Neue Zugangsdaten merken. Anderes Konto als bisher: die gemerkte Sitzung gehört zum alten – weg damit."""
        old = self.creds()[0].strip().lstrip("@").lower()
        if old and old != username.strip().lstrip("@").lower():
            (self.data / "session.json").unlink(missing_ok=True)   # der Abruf-Thread meldet sich gleich mit dem neuen Konto an
        self.data.mkdir(parents=True, exist_ok=True)
        tmp = self._account_file.with_suffix(".tmp")
        tmp.touch(mode=0o600)
        tmp.chmod(0o600)
        tmp.write_text(json.dumps({"username": username.strip(), "password": password}))
        tmp.replace(self._account_file)

    def view(self) -> dict:
        s = get_settings()
        user, pw = self.creds()
        return {"status": self.status, "error": self.error, "configured": bool((user and pw) or s.ig_sessionid),
                "last_poll": self.last_poll, "next_poll": self.next_poll, "pause_until": self.pause_until, "watch": len(self.watch()), "tray_on": self.tray_on(),
                "session": (self.data / "session.json").is_file(), "password": bool(user and pw), "username": user if pw else "",
                "vpn": vpn.view()}

    def request_login(self, sessionid: str = "", username: str = "", password: str = "") -> bool:
        """Von Hand neu anmelden (Knopf in IDA Chats). Mit Benutzername + Passwort: die werden gemerkt und benutzt.
        Mit sessionid: Cookie „sessionid“ aus dem Browser statt Passwort. Ohne beides: gemerkte Zugangsdaten bzw. .env."""
        if self.status in ("anmelden", "bestätigung nötig") or self._want_login:
            return False
        if username.strip() and password:
            self._save_account(username, password)
        self._login_sid, self._want_login, self.halted = sessionid.strip(), True, False
        self.status, self.error = "anmelden", ""
        self._wake.set()
        return True

    def _logged_out(self, msg: str) -> None:
        self.cl = None
        self.halted = True
        self.next_poll = time.time() + 365 * 86400   # nicht inf: /status liefert JSON
        self.status, self.error = "abgemeldet", msg[:600]
        log.warning("Instagram abgemeldet, keine Anfragen bis zum Anmelden von Hand: %s", msg)

    def apply_proxy(self) -> None:
        """Nach Setzen/Entfernen des VPN-Profils: den laufenden Client umstellen."""
        with self._lock:
            if self.cl is not None:
                self.cl.set_proxy(vpn.proxy())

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
        vpn.shutdown()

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

    def _login(self, manual: bool = False, sessionid: str = "") -> bool:
        """Ohne manual nur die gemerkte Sitzung weiterbenutzen – nie ein neuer Login. Mit manual (Knopf „Anmelden“): gemerkte
        Sitzung, wenn sie noch gilt, sonst neu anmelden – mit sessionid aus IDA Chats, sonst Passwort, sonst IG_SESSIONID."""
        from instagrapi import Client
        from instagrapi.exceptions import ChallengeRequired, LoginRequired
        s = get_settings()
        env_sid = s.ig_sessionid.strip()
        user, pw = self.creds()
        has_pw = bool(user and pw)
        sess = self.data / "session.json"
        if not sess.is_file() and not manual:
            if not (has_pw or env_sid):
                self.status, self.error = "aus", "Noch keine Zugangsdaten – in IDA Chats unter Einstellungen → Instagram „Anmelden“ tippen"
                self.halted = True
                return False
            self._logged_out("Noch nicht angemeldet – in IDA Chats unter Einstellungen → Instagram „Anmelden“ tippen")
            return False
        if manual and not (sessionid or has_pw or env_sid or sess.is_file()):
            raise RuntimeError("Keine Zugangsdaten – Benutzername und Passwort eingeben")
        vpn.ensure()   # mit Profil: erst der Tunnel, sonst geht nichts raus
        self.status = "anmelden"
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
            cl.set_proxy(vpn.proxy())
            self.human_delay(2.5, 4.5)
            if sessionid:
                cl.login_by_sessionid(sessionid)
            elif has_pw:
                cl.login(user, pw)
            else:
                cl.login_by_sessionid(env_sid)

        if sess.is_file():
            # Gemerkte Sitzung samt Gerät: kein neues Gerät für Instagram und kein Login-Aufruf
            cl.load_settings(sess)
            cl.set_proxy(vpn.proxy())
            try:
                self.human_delay(1.2, 2.5)
                cl.get_timeline_feed()
            except (LoginRequired, ChallengeRequired):
                if not manual:
                    self._logged_out("Instagram hat die Sitzung beendet – in IDA Chats unter Einstellungen → Instagram neu anmelden")
                    return False
                old = cl.get_settings()
                cl.set_settings({})
                cl.set_uuids(old.get("uuids") or {})   # gleiches „Gerät“ wie vorher
                fresh()
        else:
            fresh()
        self.data.mkdir(parents=True, exist_ok=True)
        cl.dump_settings(sess)
        self.cl = cl
        self.halted = False
        self.status, self.error = "ok", ""
        log.info("Instagram %s", "neu angemeldet" if manual else "Sitzung übernommen")
        return True

    @staticmethod
    def _caa_reason(e: Exception) -> str:
        """Was Instagram beim (neuen) Bloks-/CAA-Login wirklich sagt. instagrapi fällt danach auf den alten Login zurück, der nur
        „needs_upgrade“ meldet; die erste Antwort hängt als caa_initial_outcome am Fehler. Nur kurze, lesbare Sätze und CAA-Marker
        – keine Tokens, Nonces oder Base64 (landet im Log und in IDA Chats)."""
        texts: list[str] = []
        markers: list[str] = []

        def walk(v) -> None:
            if isinstance(v, str):
                for m in re.findall(r"CAA_[A-Z_]+:[A-Za-z0-9_.\-]+", v):
                    if m not in markers:
                        markers.append(m)
                for q in re.findall(r'"((?:[^"\\]|\\.){6,240})"', v) or [v]:
                    q = q.replace('\\"', '"').replace("\\n", " ").strip()
                    if (len(q) <= 240 and " " in q and re.search(r"[A-Za-zÄÖÜäöü]{3,}\s+[A-Za-zÄÖÜäöü]{2,}", q) and MSG_WORDS.search(q)
                            and not re.search(r"[A-Za-z0-9+/_=\-]{28,}", q) and not re.search(r"[{}()\[\];<>]|\bbk\.|https?:", q)
                            and q not in texts):
                        texts.append(q)
            elif isinstance(v, dict):
                for k, c in v.items():
                    if k not in ("password", "enc_password", "authorization", "headers"):
                        walk(c)
            elif isinstance(v, (list, tuple)):
                for c in v:
                    walk(c)

        outcome = getattr(e, "caa_initial_outcome", None)
        if isinstance(outcome, dict):
            walk(outcome.get("result"))
            if outcome.get("reason") and outcome["reason"] != "CAA login did not return a session":
                walk(str(outcome["reason"]) + " ")
        walk(getattr(e, "caa_actions", None) or [])
        parts = texts[:3] + [m for m in markers if not m.startswith(("CAA_LOGIN_FALLBACK", "CAA_REG_DATA_PREFILL"))][:2]
        return " · ".join(parts)[:300]

    @classmethod
    def _final_login_error(cls, e: Exception) -> str:
        """Fehler, bei denen ein neuer Versuch mit denselben Zugangsdaten nichts bringt (und das Konto nur verdächtig macht)."""
        from instagrapi import exceptions as ex
        reason = cls._caa_reason(e)
        if reason:
            log.warning("Instagram-Login abgelehnt, Antwort von Instagram: %s", reason)
        if isinstance(e, getattr(ex, "ClientNeedsUpgradeError", ())) or getattr(e, "caa_initial_outcome", None) is not None:
            return ((f"Instagram sagt: „{reason}“. " if reason
                     else "Instagram hat den Login abgelehnt, ohne einen Grund zu nennen (neuer Login: keine Sitzung, alter Login: „App veraltet“). ")
                    + "Meist hilft: in der Instagram-App am Handy „Das war ich“ bestätigen (Benachrichtigung oder Einstellungen → "
                    "Sicherheit → Login-Aktivität), Passwort prüfen und mit dem Benutzernamen statt der E-Mail anmelden. "
                    "Danach einmal neu anmelden – die Sitzung wird gemerkt und hält Monate.")[:600]
        if isinstance(e, (ex.BadPassword, ex.BadCredentials)):
            return "Instagram: Benutzername oder Passwort falsch – in der .env korrigieren oder mit dem Cookie „sessionid“ anmelden."
        if isinstance(e, AssertionError) and "sessionid" in str(e).lower():
            return "Cookie „sessionid“ ist ungültig oder abgelaufen – ganzen Wert frisch aus dem Browser kopieren und neu anmelden."
        return ""

    # ---------------- Eine Runde ----------------
    def _download(self, url: str, dest: Path) -> bool:
        if not url:
            return False
        if dest.is_file():
            return True
        import requests
        try:
            p = vpn.proxy()
            r = requests.get(url, timeout=60, headers={"User-Agent": getattr(self.cl, "user_agent", "") or "Instagram"},
                             proxies={"http": p, "https": p} if p else None)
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
        """Eine Runde: Story-Leiste, dann gebündelt die Storys aller mit Neuem (Instagram-Liste an: alle aus der Leiste,
        sonst nur die Beobachteten) und die laufenden Storys der Beobachteten (gelöscht?). Wie die Instagram-App, die beim
        Öffnen die Storys der Leiste vorlädt – ohne „gesehen“. So kommt beim Antippen alles sofort aus dem Gemerkten."""
        db.expire_old()
        watch = self.watch()
        tray_on = self.tray_on()
        if not watch and not tray_on:
            return {"skipped": "niemand beobachtet"}
        self.human_delay(1.5, 3.2)
        tray = parse.tray(self.cl.get_reels_tray_feed(reason="pull_to_refresh"))
        self.last_poll = time.time()
        if tray_on:
            self._save_tray(tray)
        pick = {t["username"]: t for t in tray if tray_on or t["username"] in watch}
        for t in pick.values():
            db.put_user(t["username"], t["pk"], t["full_name"])
        known_users = db.users(list(pick) + [w for w in watch if w not in pick])
        fresh = [t["pk"] for name, t in pick.items() if t["latest"] > known_users.get(name, {}).get("latest", 0)]
        # laufende Storys prüfen (gelöscht?): nur bei beobachteten Personen
        watched_pks = {u["pk"] for n, u in known_users.items() if n in watch and u.get("pk")}
        check = [pk for pk in db.live_users() if pk in watched_pks]
        todo = list(dict.fromkeys(fresh + check))
        if not todo:
            return {"tray": len(tray), "checked": 0, "new": 0}
        self.human_delay(1.0, 2.8)
        reels = self._reels_media(todo)
        new, gone = self._store(reels)
        for name, t in pick.items():
            if t["pk"] in reels:
                self._mark(name, t["pk"], t["latest"])
        return {"tray": len(tray), "checked": len(todo), "new": new, "gone": gone}

    def _mark(self, name: str, user_pk: str, latest: int) -> None:
        """Person als geholt merken – aber nur, wenn die neueste Story wirklich da ist. Sonst versucht es die nächste Runde nochmal
        (höchstens MAX_TRIES), und Antippen holt sie gleich neu."""
        ok = user_pk not in self._failed and db.newest_taken(user_pk) >= latest
        self._fetched[user_pk] = time.time() - (0 if ok else USER_CACHE_S - USER_RETRY_S)
        key = (user_pk, latest)
        if not ok:
            self._tries[key] = self._tries.get(key, 0) + 1
            log.info("Storys von %s unvollständig (Versuch %d)", user_pk, self._tries[key])
            if self._tries[key] < MAX_TRIES:
                return
        self._tries.pop(key, None)
        db.set_latest(name, latest)

    def _store(self, reels: dict[str, list[dict]]) -> tuple[int, int]:
        """Antwort von reels_media sichern: neue Storys sofort herunterladen, fehlende als gelöscht/abgelaufen markieren."""
        live = db.live_of(list(reels))
        new = gone = 0
        self._failed = set()
        media = self.data / "media"
        for upk, items in reels.items():
            ids = {s["pk"] for s in items}
            for s in sorted(items, key=lambda x: x["taken_at"]):
                if s["pk"] in db.known([s["pk"]]):
                    db.set_tags(s["pk"], s["tags"])
                    continue
                # Sofort herunterladen: die Adressen von Instagram laufen nach Stunden ab
                s["has_img"] = self._download(s["img_url"], media / f"{s['pk']}.jpg")
                s["has_vid"] = self._download(s["vid_url"], media / f"{s['pk']}.mp4") if s["kind"] == "video" else False
                if not s["has_img"] or (s["kind"] == "video" and not s["has_vid"]):
                    n = self._dl_fail[s["pk"]] = self._dl_fail.get(s["pk"], 0) + 1
                    if n < MAX_TRIES or not (s["has_img"] or s["has_vid"]):   # nochmal versuchen, statt sie für immer halb zu speichern
                        self._failed.add(upk)
                        continue
                self._dl_fail.pop(s["pk"], None)
                if db.add(s):
                    new += 1
                self.human_delay(0.4, 1.2)
            for pk in live.get(upk, []):
                if pk not in ids:
                    db.gone(pk)
                    gone += 1
        return new, gone

    def _save_tray(self, tray: list[dict]) -> None:
        """Ganze Story-Leiste merken (für die Instagram-Liste in IDA Chats). Profilbilder einmal herunterladen – die Adressen
        von Instagram laufen ab, und die meisten Konten haben keinen Chat (also kein anderes Profilbild)."""
        av = self.data / "media"
        for t in tray:
            db.put_user(t["username"], t["pk"], t["full_name"])
            p = av / f"av_{t['pk']}.jpg"
            if t.get("pic") and (not p.is_file() or time.time() - p.stat().st_mtime > 2 * 86400):
                p.unlink(missing_ok=True)
                self._download(t["pic"], p)
            t["has_pic"] = p.is_file()
            t.pop("pic", None)
        db.set_meta("tray", json.dumps({"at": int(time.time()), "items": tray}, ensure_ascii=False))

    def tray(self) -> dict:
        try:
            d = json.loads(db.get_meta("tray", "") or "{}")
        except ValueError:
            d = {}
        return {"on": self.tray_on(), "at": int(d.get("at") or 0), "items": d.get("items") or []}

    def _prefetched(self, user_pk: str) -> bool:
        """Die Runde hat die Storys dieser Person schon geholt, und in der Story-Leiste ist seitdem nichts Neues dazugekommen."""
        latest = next((int(t.get("latest") or 0) for t in self.tray()["items"] if str(t.get("pk")) == user_pk), 0)
        return latest > 0 and db.newest_taken(user_pk) >= latest and user_pk not in self._failed

    def fetch_user(self, user_pk: str) -> dict:
        """Storys einer Person holen, weil du sie in der Instagram-Liste angetippt hast – wie das Antippen in der App
        (ein reels_media für genau diese Person). Ohne story_seen: die Person sieht nicht, dass du sie angeschaut hast.
        Höchstens alle USER_CACHE_S pro Person, dazwischen kommt das Gemerkte."""
        if self.halted:
            raise RuntimeError(self.error or "Instagram-Login abgelehnt")
        now = time.time()
        if now - self._fetched.get(user_pk, 0) < USER_CACHE_S or self._prefetched(user_pk):
            return {"cached": True}
        if not self._lock.acquire(timeout=90):
            raise RuntimeError("Instagram ist gerade beschäftigt, gleich nochmal versuchen")
        try:
            try:
                if self.cl is None and not self._login():
                    raise RuntimeError(self.error or "Instagram nicht angemeldet")
                vpn.ensure()
            except VpnError as e:
                raise RuntimeError(f"VPN getrennt: {e}") from e
            gap = USER_GAP_S - (time.time() - self._last_user)
            if gap > 0:
                time.sleep(gap)
            self.human_delay(0.3, 1.0)
            new, gone = self._store(self._reels_media([user_pk]))
            self._last_user = time.time()
            t = next((t for t in self.tray()["items"] if str(t.get("pk")) == user_pk), None)
            if t and t.get("username"):   # die nächste Runde braucht sie dann nicht nochmal zu holen
                db.put_user(t["username"], user_pk, t.get("full_name") or "")
                self._mark(t["username"], user_pk, int(t.get("latest") or 0))
            else:
                self._fetched[user_pk] = time.time()
        finally:
            self._lock.release()
        log.info("Storys von %s geholt: %d neu, %d weg", user_pk, new, gone)
        return {"cached": False, "new": new, "gone": gone}

    # ---------------- Auf eine Story antworten ----------------
    def reply(self, pk: str, user_pk: str, text: str, kind: str) -> dict:
        """Antwort auf eine Story als Direktnachricht, wie in der App (reel_share): bei der Person erscheint sie als
        „Hat auf deine Story geantwortet“ mit der Story darüber. story_seen wird dabei nicht aufgerufen."""
        if self.halted:
            raise RuntimeError(self.error or "Instagram-Login abgelehnt")
        if not self._lock.acquire(timeout=90):
            raise RuntimeError("Instagram ist gerade beschäftigt, gleich nochmal versuchen")
        try:
            try:
                if self.cl is None and not self._login():
                    raise RuntimeError(self.error or "Instagram nicht angemeldet")
                vpn.ensure()
            except VpnError as e:
                raise RuntimeError(f"VPN getrennt: {e}") from e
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
            try:
                if self.cl is None and not self._login():
                    raise RuntimeError(self.error or "Instagram nicht angemeldet")
                vpn.ensure()
            except VpnError as e:
                raise RuntimeError(f"VPN getrennt: {e}") from e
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

    def seen(self, items: list[tuple[str, str]]) -> dict:
        """Storys bei Instagram als gesehen markieren (wie Anschauen in der App): die Person sieht dich dann bei den Zuschauern,
        der Ring in der Story-Leiste wird grau. Nur auf ausdrücklichen Wunsch (Knopf im Betrachter) – sonst gilt nie etwas als gesehen."""
        if self.halted:
            raise RuntimeError(self.error or "Instagram-Login abgelehnt")
        if not self._lock.acquire(timeout=90):
            raise RuntimeError("Instagram ist gerade beschäftigt, gleich nochmal versuchen")
        try:
            try:
                if self.cl is None and not self._login():
                    raise RuntimeError(self.error or "Instagram nicht angemeldet")
                vpn.ensure()
            except VpnError as e:
                raise RuntimeError(f"VPN getrennt: {e}") from e
            self.human_delay(0.4, 1.2)
            ok = self.cl.media_seen([f"{pk}_{user_pk}" for pk, user_pk in items])
        finally:
            self._lock.release()
        if ok is False:
            raise RuntimeError("Instagram hat „gesehen“ nicht angenommen")
        users = {u for _, u in items}
        try:   # gemerkte Leiste: Ring grau, bis die nächste Runde die Leiste neu holt
            d = json.loads(db.get_meta("tray", "") or "{}")
        except ValueError:
            d = {}
        if any(str(t.get("pk")) in users for t in d.get("items") or []):
            for t in d["items"]:
                if str(t.get("pk")) in users:
                    t["seen"] = True
            db.set_meta("tray", json.dumps(d, ensure_ascii=False))
        log.info("Als gesehen markiert: %s", ", ".join(pk for pk, _ in items))
        return {"ok": True, "seen": [pk for pk, _ in items]}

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
            if self._want_login:
                self._manual_login()
                continue
            if self.halted or time.time() < self.next_poll:
                continue
            if not self.active():
                db.expire_old()
                self.next_poll = time.time() + 300
                continue
            try:
                with self._lock:
                    if self.cl is None and not self._login():
                        continue   # abgemeldet: wartet auf „Anmelden“ von Hand
                    vpn.ensure()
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
            except VpnError as e:
                self.status, self.error = "vpn getrennt", f"VPN nach Hause steht nicht – nichts geht raus: {e}"[:300]
                self.next_poll = time.time() + random.uniform(600, 900)
                log.warning("VPN getrennt, Runde ausgelassen: %s", e)
            except (ChallengeRequired, LoginRequired) as e:
                self._logged_out(f"Instagram hat die Sitzung beendet ({e}) – in IDA Chats unter Einstellungen → Instagram neu anmelden")
            except Exception as e:  # noqa: BLE001 – die Schleife darf nie sterben
                if self.cl is None and (msg := self._final_login_error(e)):
                    self._logged_out(msg)
                    continue
                self.status, self.error = "fehler", str(e)[:300]
                self.next_poll = time.time() + random.uniform(1200, 2400)
                log.warning("Runde fehlgeschlagen: %s", e)


    def _manual_login(self) -> None:
        sid, self._login_sid, self._want_login = self._login_sid, "", False
        try:
            with self._lock:
                ok = self._login(manual=True, sessionid=sid)
            if ok:
                self.next_poll = time.time() + random.uniform(30, 90)   # danach bald einmal die Storys holen
        except VpnError as e:
            self.status, self.error = "vpn getrennt", f"VPN nach Hause steht nicht – keine Anmeldung: {e}"[:300]
            self.halted = True
        except Exception as e:  # noqa: BLE001
            self._logged_out(self._final_login_error(e) or f"Anmeldung fehlgeschlagen: {e}")


engine = Engine()
