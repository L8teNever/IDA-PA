"""IDA Instagram-Storys: Auslesen, Zustände (gelöscht/abgelaufen), eine Runde mit falschem Instagram, Schnittstelle."""
import json
import time

import pytest
from fastapi.testclient import TestClient

from app import db, engine as eng, parse


def _item(pk, taken, kind=1, besties=False):
    it = {"pk": pk, "taken_at": taken, "expiring_at": taken + 86400, "media_type": kind,
          "image_versions2": {"candidates": [{"url": f"https://cdn/{pk}.jpg", "width": 1080, "height": 1920}, {"url": f"https://cdn/{pk}s.jpg", "width": 320, "height": 568}]},
          "caption": {"text": "Hallo"}}
    if kind == 2:
        it["video_versions"] = [{"url": f"https://cdn/{pk}.mp4", "width": 720, "height": 1280}]
        it["video_duration"] = 5.2
    if besties:
        it["audience"] = "besties"
    return it


@pytest.fixture(autouse=True)
def fresh_db(tmp_path, monkeypatch):
    monkeypatch.setenv("IG_DATA", str(tmp_path))
    from app.config import get_settings
    from app.vpn import vpn as vpn_inst
    get_settings.cache_clear()
    vpn_inst.last_error, vpn_inst.last_endpoint, vpn_inst.last_at = "", "", 0.0
    db._db = None
    db.init(":memory:")
    yield
    get_settings.cache_clear()


def test_parse_tray_and_reels():
    t = parse.tray({"tray": [{"user": {"username": "Meli", "pk": 11, "full_name": "Meli", "profile_pic_url": "https://cdn/av.jpg"}, "latest_reel_media": 100,
                              "has_besties_media": True, "seen": 100},
                             {"user": {}}, "kaputt"]})
    assert t == [{"username": "meli", "pk": "11", "full_name": "Meli", "latest": 100, "pic": "https://cdn/av.jpg", "seen": True, "close": True}]
    r = parse.reels({"reels": {"11": {"user": {"pk": 11, "username": "meli"}, "items": [_item(1, 50), _item(2, 60, kind=2, besties=True), {"pk": 3}]}}})
    s1, s2 = r["11"]
    assert s1["kind"] == "image" and s1["img_url"].endswith("/1.jpg") and s1["expires_at"] == 50 + 86400 and not s1["close"]
    assert s2["kind"] == "video" and s2["vid_url"].endswith("/2.mp4") and s2["close"] and s2["duration"] == 5.2


def test_parse_tray_ignores_highlight_rewind():
    user = {"username": "mia", "pk": 22}
    real = {"user": user, "reel_type": "user_reel", "latest_reel_media": 100}
    old = {"user": user, "reel_type": "highlight_rewind_reel"}
    for order in ([real, old], [old, real]):
        assert [(t["pk"], t["latest"]) for t in parse.tray({"tray": order})] == [("22", 100)]
    assert parse.tray({"tray": [old]}) == []
    # auch ein unbekannter zweiter Eintrag ohne Zeit verdrängt die echte Story nicht
    assert parse.tray({"tray": [real, {"user": user}]})[0]["latest"] == 100


def test_tags_visible_hidden_and_added_later(monkeypatch):
    it = {**_item(1, 50), "reel_mentions": [{"user": {"username": "Anna", "full_name": "Anna A"}, "width": 0.001}, {"user": None}, "kaputt"],
          "story_bloks_stickers": [{"bloks_sticker": {"sticker_data": {"ig_mention": {"username": "anna"}}}},
                                   {"bloks_sticker": {"sticker_data": {"ig_mention": {"username": "ben", "full_name": "Ben"}}}}, {"bloks_sticker": None}]}
    want = [{"username": "anna", "name": "Anna A"}, {"username": "ben", "name": "Ben"}]
    s = parse.item(it, {"pk": 11, "username": "meli"})
    assert s["tags"] == want and parse.item(_item(2, 50), {})["tags"] == []
    # schon gemerkte Story, Markierung kam später dazu: einmal neu melden, danach Ruhe
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    db.add({**s, "tags": []})
    _, seq = db.changes(0)
    e = eng.Engine()
    e._store({"11": [s]})
    items, seq2 = db.changes(seq)
    assert [i["tags"] for i in items] == [want]
    e._store({"11": [s]})
    assert db.changes(seq2)[0] == []


def test_states_deleted_vs_expired():
    now = time.time()
    s = {"pk": "1", "user_pk": "11", "username": "meli", "taken_at": int(now) - 100, "expires_at": int(now) + 1000}
    assert db.add(s) and not db.add(s)
    assert db.gone("1", now) == "deleted"
    db.add({**s, "pk": "2", "taken_at": int(now) - 90000, "expires_at": int(now) - 10})
    assert db.expire_old(now) == 1
    items, seq = db.changes(0)
    assert {i["pk"]: i["state"] for i in items} == {"1": "deleted", "2": "expired"} and seq >= 3
    assert db.changes(seq)[0] == []


class FakeClient:
    def __init__(self, tray, reels):
        self.tray, self.reels, self.calls, self.user_id, self.uuid = tray, reels, [], 1, "u"

    def get_reels_tray_feed(self, reason="pull_to_refresh"):
        self.calls.append("tray")
        return self.tray

    def private_request(self, path, data):
        self.calls.append(path)
        assert "seen" not in path   # nie als gesehen markieren
        return {"reels": {k: v for k, v in self.reels.items() if k in data["user_ids"]}}

    def media_seen(self, *a, **k):  # pragma: no cover
        raise AssertionError("darf nie aufgerufen werden")

    story_seen = media_seen


def test_poll_round_new_then_deleted(monkeypatch):
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    monkeypatch.setattr(eng.Engine, "_download", lambda self, url, dest: bool(url))
    e = eng.Engine()
    now = int(time.time())
    # niemand beobachtet: keine Anfrage
    e.cl = FakeClient({}, {})
    assert e.poll() == {"skipped": "niemand beobachtet"} and e.cl.calls == []
    e.set_watch(["@Meli"])
    tray = {"tray": [{"user": {"username": "meli", "pk": 11}, "latest_reel_media": now - 50},
                     {"user": {"username": "fremd", "pk": 22}, "latest_reel_media": now}]}
    e.cl = FakeClient(tray, {"11": {"user": {"pk": 11, "username": "meli"}, "items": [_item(1, now - 100), _item(2, now - 50, kind=2)]}})
    assert e.poll()["new"] == 2 and e.cl.calls == ["tray", "feed/reels_media/"]
    # nichts Neues in der Leiste, aber laufende Storys: Story 1 fehlt jetzt → gelöscht
    e.cl = FakeClient(tray, {"11": {"user": {"pk": 11, "username": "meli"}, "items": [_item(2, now - 50, kind=2)]}})
    res = e.poll()
    assert res["new"] == 0 and res["gone"] == 1
    items, _ = db.changes(0)
    st = {i["pk"]: i for i in items}
    assert st["1"]["state"] == "deleted" and st["2"]["state"] == "live" and st["2"]["kind"] == "video" and "vid_url" not in st["2"]
    assert all(i["username"] == "meli" for i in items)   # „fremd“ wird nie geladen


def test_tray_list_and_fetch_on_tap(monkeypatch):
    """Instagram-Liste: ganze Leiste merken (auch ohne Beobachtete), Storys anderer Personen nur beim Antippen – nie als gesehen."""
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    got = []
    monkeypatch.setattr(eng.Engine, "_download", lambda self, url, dest: got.append(dest.name) or bool(url))
    e = eng.Engine()
    now = int(time.time())
    tray = {"tray": [{"user": {"username": "meli", "pk": 11, "profile_pic_url": "https://cdn/a11.jpg"}, "latest_reel_media": now - 50},
                     {"user": {"username": "fremd", "pk": 22, "full_name": "Fremd", "profile_pic_url": "https://cdn/a22.jpg"}, "latest_reel_media": now}]}
    reels = {"11": {"user": {"pk": 11, "username": "meli"}, "items": [_item(4, now - 50)]},
             "22": {"user": {"pk": 22, "username": "fremd"}, "items": [_item(5, now)]}}
    e.cl = FakeClient(tray, reels)
    assert not e.active()
    e.set_watch([], tray=True)
    assert e.active() and e.tray_on()
    res = e.poll()   # Leiste + alle mit Neuem in EINEM gebündelten reels_media vorladen
    assert res["checked"] == 2 and res["new"] == 2 and e.cl.calls == ["tray", "feed/reels_media/"]
    t = e.tray()
    assert t["on"] and [x["username"] for x in t["items"]] == ["meli", "fremd"] and "pic" not in t["items"][0]
    assert "av_22.jpg" in got and [i["pk"] for i in db.changes(0)[0]] == ["4", "5"]
    # Antippen: schon vorgeladen → keine Anfrage
    e._fetched.clear()
    assert e.fetch_user("22") == {"cached": True} and e.cl.calls.count("feed/reels_media/") == 1
    # nächste Runde ohne Neues in der Leiste: nur die Leiste
    e.poll()
    assert e.cl.calls == ["tray", "feed/reels_media/", "tray"]
    # Neues in der Leiste: Antippen vor der nächsten Runde holt genau diese Person
    tray["tray"][1]["latest_reel_media"] = now + 5
    e._save_tray(parse.tray(tray))
    reels["22"]["items"].append(_item(6, now + 5))
    e._fetched.clear()
    assert e.fetch_user("22")["new"] == 1 and e.cl.calls.count("feed/reels_media/") == 2
    assert e.fetch_user("22") == {"cached": True}   # gleich nochmal: gemerkt
    # Liste aus: Leiste vergessen
    e.set_watch([], tray=False)
    assert not e.active() and e.tray()["items"] == []


def test_failed_download_is_tried_again(monkeypatch):
    """Bricht ein Download ab oder fehlt die Story in der Antwort, gilt die Person nicht als geholt: Antippen und nächste Runde holen sie nach."""
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    monkeypatch.setattr(eng.vpn, "ensure", lambda: None)
    monkeypatch.setattr(eng, "USER_GAP_S", 0)
    broken = {"9.mp4"}
    monkeypatch.setattr(eng.Engine, "_download", lambda self, url, dest: bool(url) and dest.name not in broken)
    e = eng.Engine()
    now = int(time.time())
    tray = {"tray": [{"user": {"username": "patrik", "pk": 33}, "latest_reel_media": now}]}
    reels = {"33": {"user": {"pk": 33, "username": "patrik"}, "items": [_item(9, now, kind=2)]}}
    e.cl = FakeClient(tray, reels)
    e.set_watch([], tray=True)
    assert e.poll()["new"] == 0 and db.users(["patrik"])["patrik"]["latest"] == 0
    assert e.fetch_user("33") == {"cached": True}   # nicht bei jedem Tippen Instagram fragen
    e._fetched["33"] -= eng.USER_RETRY_S
    broken.clear()
    assert e.fetch_user("33")["new"] == 1 and e.fetch_user("33") == {"cached": True}
    assert db.users(["patrik"])["patrik"]["latest"] == now
    # Story steht in der Leiste, fehlt aber in der Antwort: ein paar Runden lang nachfragen, dann gut sein lassen
    tray["tray"][0]["latest_reel_media"] = now + 5
    e.cl.calls.clear()
    for _ in range(eng.MAX_TRIES + 2):
        e.poll()
    assert e.cl.calls.count("feed/reels_media/") == eng.MAX_TRIES


def test_api(monkeypatch, tmp_path):
    from app.main import create_app
    with TestClient(create_app(autostart=False)) as c:
        assert c.get("/api/v1/health").json()["ok"]
        assert c.put("/api/v1/watch", json={"users": ["Meli", " @meli ", "anna"]}).json()["users"] == ["anna", "meli"]
        assert c.get("/api/v1/status").json()["watch"] == 2
        assert c.get("/api/v1/stories").json() == {"items": [], "seq": 0}
        assert c.get("/api/v1/media/abc/image").status_code == 400
        assert c.get("/api/v1/media/123/image").status_code == 404
        (tmp_path / "media").mkdir()
        (tmp_path / "media" / "123.jpg").write_bytes(b"JPG")
        assert c.get("/api/v1/media/123/image").content == b"JPG"
        assert c.post("/api/v1/challenge", json={"code": "123456"}).status_code == 409


def _fake_ig(monkeypatch, fail_timeline=False):
    import instagrapi
    from instagrapi.exceptions import LoginRequired
    calls = []

    class FakeIG:
        def __init__(self):
            self.delay_range = None
        def get_timeline_feed(self):
            calls.append("get_timeline_feed")
            if fail_timeline:
                raise LoginRequired("login_required")
        def get_settings(self):
            return {"uuids": {"uuid": "alt"}}
        def __getattr__(self, name):
            return lambda *a, **k: calls.append(name)

    monkeypatch.setattr(instagrapi, "Client", FakeIG)
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    return calls


def _env(monkeypatch, pw=True, sid="123%3Aabc"):
    from app.config import get_settings
    monkeypatch.setenv("IG_USERNAME", "ich" if pw else "")
    monkeypatch.setenv("IG_PASSWORD", "pw" if pw else "")
    monkeypatch.setenv("IG_SESSIONID", sid)
    get_settings.cache_clear()


def test_no_automatic_login_without_session(monkeypatch, tmp_path):
    """Kein session.json (z. B. erster Start): kein Login von selbst, nur „abgemeldet“ – und keine Anfrage an Instagram."""
    pytest.importorskip("instagrapi")
    calls = _fake_ig(monkeypatch)
    _env(monkeypatch)
    e = eng.Engine()
    assert not e._login()
    assert e.status == "abgemeldet" and e.halted and calls == []
    assert not e.poll_soon()


def test_restart_reuses_session_without_login(monkeypatch, tmp_path):
    """Neustart/Update mit gültiger Sitzung: weder login() noch login_by_sessionid(), nur die Sitzung prüfen."""
    pytest.importorskip("instagrapi")
    calls = _fake_ig(monkeypatch)
    _env(monkeypatch)
    (tmp_path / "session.json").write_text("{}")
    e = eng.Engine()
    assert e._login() and e.status == "ok"
    assert "get_timeline_feed" in calls and "login" not in calls and "login_by_sessionid" not in calls


def test_dead_session_halts_instead_of_relogin(monkeypatch, tmp_path):
    """Instagram beendet die Sitzung: „abgemeldet“, kein neuer Login – erst „Anmelden“ von Hand meldet neu an (gleiches Gerät)."""
    pytest.importorskip("instagrapi")
    calls = _fake_ig(monkeypatch, fail_timeline=True)
    _env(monkeypatch)
    (tmp_path / "session.json").write_text("{}")
    e = eng.Engine()
    assert not e._login()
    assert e.status == "abgemeldet" and e.halted and "login" not in calls and "login_by_sessionid" not in calls
    assert e.request_login("neu%3Asid") and not e.halted
    assert not e.request_login()   # läuft schon
    e._manual_login()
    assert e.status == "ok" and "login_by_sessionid" in calls and "login" not in calls and "set_uuids" in calls


def test_manual_login_password_and_final_errors(monkeypatch, tmp_path):
    """Von Hand ohne Cookie: Passwort aus der .env. „App veraltet“/falsches Passwort: abgemeldet mit Hinweis, keine Wiederholung."""
    pytest.importorskip("instagrapi")
    from instagrapi.exceptions import BadPassword, ClientNeedsUpgradeError
    calls = _fake_ig(monkeypatch)
    _env(monkeypatch)
    e = eng.Engine()
    assert e._login(manual=True) and "login" in calls and "dump_settings" in calls
    assert "Das war ich" in eng.Engine._final_login_error(ClientNeedsUpgradeError("veraltet"))
    assert "Passwort falsch" in eng.Engine._final_login_error(BadPassword("nein"))
    assert eng.Engine._final_login_error(RuntimeError("Netz weg")) == ""


def test_account_from_app_wins_and_switch_drops_session(monkeypatch, tmp_path):
    """Benutzername + Passwort aus IDA Chats: gemerkt (nur für den Dienst lesbar), gehen vor der .env, Passwort kommt nie zurück.
    Anderes Konto als bisher: die alte Sitzung wird verworfen, damit wirklich neu angemeldet wird."""
    pytest.importorskip("instagrapi")
    calls = _fake_ig(monkeypatch)
    _env(monkeypatch, pw=False, sid="")
    e = eng.Engine()
    assert e.view()["configured"] is False and e.view()["username"] == ""
    assert e.request_login("", "neu.konto", "geheim")
    assert e.creds() == ("neu.konto", "geheim")
    assert (tmp_path / "account.json").stat().st_mode & 0o077 == 0
    v = e.view()
    assert v["username"] == "neu.konto" and v["password"] is True and "geheim" not in json.dumps(v)
    e._manual_login()
    assert e.status == "ok" and "login" in calls
    (tmp_path / "session.json").write_text("{}")
    assert e.request_login("", "Neu.Konto", "neu")   # gleiches Konto, neues Passwort: Sitzung bleibt
    assert (tmp_path / "session.json").exists()
    e._want_login, e.status = False, "ok"
    assert e.request_login("", "anderes", "pw2")
    assert not (tmp_path / "session.json").exists() and e.creds() == ("anderes", "pw2")


def test_vpn_down_sends_nothing(monkeypatch, tmp_path):
    """Mit VPN-Profil und totem Tunnel: kein Login, keine Story-Antwort – nichts geht direkt raus."""
    pytest.importorskip("instagrapi")
    from app import vpn as vpnmod
    calls = _fake_ig(monkeypatch)
    _env(monkeypatch)
    (tmp_path / "session.json").write_text("{}")
    (tmp_path / "wg.conf").write_text("x")
    monkeypatch.setattr(vpnmod.Vpn, "_start", lambda self, wg: (_ for _ in ()).throw(vpnmod.VpnError("Tunnel weg")))
    monkeypatch.setattr(vpnmod, "parse", lambda t: ("wg", {}))
    e = eng.Engine()
    with pytest.raises(vpnmod.VpnError):
        e._login()
    assert calls == []

    class FakeCl:
        def __getattr__(self, name):
            raise AssertionError(f"unerwartet: {name}")
    e.cl = FakeCl()
    with pytest.raises(RuntimeError, match="VPN"):
        e.reply("201", "77", "x", "image")
    assert vpnmod.vpn.proxy().startswith("socks5h://127.0.0.1:")


def test_vpn_restarts_tunnel_when_check_fails(monkeypatch, tmp_path):
    """FRITZ!Box hat nachts eine neue Adresse: der laufende Tunnel kommt nicht mehr durch – neu starten (Endpunkt neu auflösen), dann geht es."""
    from app import vpn as vpnmod
    v = vpnmod.Vpn()
    monkeypatch.setattr(vpnmod.Vpn, "data", property(lambda self: tmp_path))
    (tmp_path / "wg.conf").write_text("x")
    monkeypatch.setattr(vpnmod, "parse", lambda t: ("wg", {}))

    class Alive:
        def poll(self):
            return None
    starts, checks = [], iter([vpnmod.VpnError("alte Adresse"), "1.2.3.4"])
    v.proc = Alive()
    monkeypatch.setattr(vpnmod.Vpn, "_start", lambda self, wg: starts.append(wg))

    def check(self, endpoint=""):
        r = next(checks)
        if isinstance(r, Exception):
            raise r
        return r
    monkeypatch.setattr(vpnmod.Vpn, "_check", check)
    assert v.ensure() == "1.2.3.4" and starts == ["wg"] and v.ok


FRITZ = """[Interface]
PrivateKey = aGVsbG8=
Address = 192.168.178.201/24,fd00::201/64
DNS = 192.168.178.1,fritz.box

[Peer]
PublicKey = d29ybGQ=
AllowedIPs = 192.168.178.0/24,0.0.0.0/0
Endpoint = abc.myfritz.net:51820
"""


def test_vpn_parse_fritzbox_profile():
    from app.vpn import VpnError, parse
    wg, info = parse(FRITZ)
    assert "DNS = 192.168.178.1" in wg and "fritz.box" not in wg and "[Socks5]" not in wg
    assert "Address = 192.168.178.201/24" in wg and "fd00::" not in wg
    assert info == {"endpoint": "abc.myfritz.net:51820", "address": "192.168.178.201/24", "warn": ""}
    # Zwei DNS-Zeilen (FRITZ!Box) + UTF-8-BOM + IPv6-ULA in DNS/AllowedIPs: im Tunnel bleibt nur IPv4, Endpoint unberührt
    two_dns = ("\ufeff" + FRITZ
               .replace("DNS = 192.168.178.1,fritz.box", "DNS = 192.168.178.1\nDNS = fritz.box, fd00::1")
               .replace("AllowedIPs = 192.168.178.0/24,0.0.0.0/0", "AllowedIPs = 192.168.178.0/24,0.0.0.0/0,fd00::/64,::/0"))
    wg2, _ = parse(two_dns)
    assert "DNS = 192.168.178.1" in wg2 and "fritz.box" not in wg2 and "fd00::" not in wg2 and "::/0" not in wg2
    assert "AllowedIPs = 192.168.178.0/24, 0.0.0.0/0" in wg2 and "Endpoint = abc.myfritz.net:51820" in wg2
    assert "Internet über VPN" in parse(FRITZ.replace(",0.0.0.0/0", ""))[1]["warn"]
    with pytest.raises(VpnError, match="OpenVPN"):
        parse("client\ndev tun\nremote x 1194\n[Interface]\n")
    with pytest.raises(VpnError):
        parse(FRITZ.replace("Endpoint = abc.myfritz.net:51820", ""))


def test_vpn_endpoint_ipv6_only_check(monkeypatch):
    import socket
    from app import vpn as vpnmod
    monkeypatch.setattr(socket, "getaddrinfo", lambda host, port, **kw: [(socket.AF_INET6, socket.SOCK_DGRAM, 17, "", ("2001:db8::1", port, 0, 0))])
    monkeypatch.setattr(vpnmod, "_has_ipv6_route", lambda: False)
    with pytest.raises(vpnmod.VpnError, match="IPv6"):
        vpnmod._check_endpoint("abc.myfritz.net:51820")


def test_api_vpn_and_login(monkeypatch, tmp_path):
    from app.main import create_app
    with TestClient(create_app(autostart=False)) as c:
        assert c.get("/api/v1/vpn").json() == {"configured": False}
        r = c.put("/api/v1/vpn", json={"conf": "kein profil, nur text hier"})
        assert r.status_code == 400 and "WireGuard" in r.json()["detail"]
        vpn_st = c.get("/api/v1/status").json()["vpn"]
        assert vpn_st["configured"] is False and "WireGuard" in vpn_st["last_error"]
        # Ohne 0.0.0.0/0 sofort ablehnen (nicht 20 s warten) und Endpunkt merken
        r2 = c.put("/api/v1/vpn", json={"conf": FRITZ.replace(",0.0.0.0/0", "")})
        assert r2.status_code == 400 and "0.0.0.0/0" in r2.json()["detail"]
        assert c.get("/api/v1/status").json()["vpn"]["last_endpoint"] == "abc.myfritz.net:51820"
        assert c.post("/api/v1/login", json={}).json() == {"ok": True}
        assert c.post("/api/v1/login", json={}).status_code == 409
        assert c.post("/api/v1/login", json={"username": "x"}).status_code == 400   # nur halb ausgefüllt


def test_reply_sends_reel_share(monkeypatch):
    """Story-Antwort: reel_share mit media_id <story>_<person>, ohne story_seen."""
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    calls = []

    class FakeCl:
        def generate_mutation_token(self):
            return "tok"
        def with_default_data(self, d):
            return {**d, "_uuid": "u"}
        def private_request(self, path, data=None, params=None, with_signature=True):
            calls.append((path, params, data))
            return {"status": "ok"}
        def __getattr__(self, name):
            raise AssertionError(f"unerwartet: {name}")

    e = eng.Engine()
    e.cl = FakeCl()
    assert e.reply("201", "77", "schön!", "video") == {"ok": True}
    path, params, data = calls[0]
    assert path == "direct_v2/threads/broadcast/reel_share/" and params == {"media_type": "video"}
    assert data["media_id"] == "201_77" and data["reel_id"] == "77" and data["text"] == "schön!" and data["recipient_users"] == "[[77]]"
    e.halted = True
    with pytest.raises(RuntimeError):
        e.reply("201", "77", "x", "image")


def test_like_sends_story_like_without_lookup(monkeypatch):
    """Like: send_story_like mit <story>_<person>, vorher media_seen (sonst zeigt Instagram das Herz nicht); zurücknehmen ohne seen.
    Nie story_like()/media_user – die fragen die öffentliche Web-Schnittstelle (401)."""
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    calls = []

    class FakeCl:
        user_id, tray_session_id, client_session_id = 1, "t", "c"
        def media_seen(self, ids):
            calls.append(("seen", ids))
        def with_action_data(self, d):
            return d
        def private_request(self, path, data=None):
            calls.append((path, data["media_id"]))
            return {"status": "ok"}
        def __getattr__(self, name):
            raise AssertionError(f"unerwartet: {name}")

    e = eng.Engine()
    e.cl = FakeCl()
    assert e.like("401", "77", True) == {"ok": True, "liked": True}
    assert e.like("401", "77", False)["liked"] is False
    assert calls == [("seen", ["401_77"]), ("story_interactions/send_story_like", "401_77"), ("story_interactions/unsend_story_like", "401_77")]


def test_caa_reason_shows_instagram_text_without_tokens():
    """Der echte Grund aus der ersten CAA-Antwort landet in der Meldung – ohne Tokens/Base64 und ohne Bloks-Code."""
    err = RuntimeError("needs_upgrade")
    err.caa_initial_outcome = {"logged_in": False, "reason": "CAA login did not return a session", "result": {
        "layout": {"bloks_payload": {"tree": '(bk.action.core.TakeLast, (bk.action.dialog.Open, "Check your notifications on '
                                            'another device", "Approve this login from a device you have used before."), '
                                            '"CAA_LOGIN_FALLBACK:legacy", "CAA_REDIRECT:checkpoint", '
                                            '"AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/=")'}},
        "password": "#PWD_INSTAGRAM:4:123:geheim mit leerzeichen"}}
    r = eng.Engine._caa_reason(err)
    assert "Check your notifications on another device" in r and "Approve this login" in r
    assert "CAA_REDIRECT:checkpoint" in r and "CAA_LOGIN_FALLBACK" not in r
    assert "AbCdEf" not in r and "geheim" not in r and "bk.action" not in r
    msg = eng.Engine._final_login_error(err)
    assert msg.startswith("Instagram sagt: „Check your notifications") and "Das war ich" in msg
    assert eng.Engine._caa_reason(RuntimeError("x")) == ""


def test_caa_reason_ignores_bloks_parameter_values():
    """Bloks-Antwort ohne Meldung (nur Rückfall auf den alten Login): keine Parameterwerte als „Instagram sagt“ anzeigen."""
    err = RuntimeError("needs_upgrade")
    err.caa_initial_outcome = {"logged_in": False, "reason": "CAA login did not return a session", "result": {
        "layout": {"bloks_payload": {"tree": '(bk.action.core.TakeLast, "null null", "Deploy: Not in Experiment", "false null null", '
                                            '"CAA_LOGIN_FALLBACK:legacy", "CAA_REG_DATA_PREFILL:first_name", "CAA_REG_DATA_PREFILL:last_name")'}}}}
    assert eng.Engine._caa_reason(err) == ""
    msg = eng.Engine._final_login_error(err)
    assert msg.startswith("Instagram hat den Login abgelehnt, ohne einen Grund zu nennen") and "Deploy" not in msg and "null" not in msg


def test_seen_marks_stories_and_greys_ring(monkeypatch):
    """Als gesehen markieren: media_seen mit <story>_<person> für alle, und der gemerkte Ring der Person wird grau."""
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    monkeypatch.setattr(eng.vpn, "ensure", lambda: None)
    calls = []

    class FakeCl:
        def media_seen(self, ids):
            calls.append(ids)
            return True
        def __getattr__(self, name):
            raise AssertionError(f"unerwartet: {name}")

    db.set_meta("tray", json.dumps({"at": 1, "items": [{"pk": "77", "username": "a", "latest": 5, "seen": False},
                                                       {"pk": "88", "username": "b", "latest": 6, "seen": False}]}))
    e = eng.Engine()
    e.cl = FakeCl()
    assert e.seen([("501", "77"), ("502", "77")]) == {"ok": True, "seen": ["501", "502"]}
    assert calls == [["501_77", "502_77"]]
    seen = {t["pk"]: t["seen"] for t in e.tray()["items"]}
    assert seen == {"77": True, "88": False}
    e.halted = True
    with pytest.raises(RuntimeError):
        e.seen([("1", "2")])
