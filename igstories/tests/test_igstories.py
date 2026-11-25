"""IDA Instagram-Storys: Auslesen, Zustände (gelöscht/abgelaufen), eine Runde mit falschem Instagram, Schnittstelle."""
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
    get_settings.cache_clear()
    db._db = None
    db.init(":memory:")
    yield
    get_settings.cache_clear()


def test_parse_tray_and_reels():
    t = parse.tray({"tray": [{"user": {"username": "Meli", "pk": 11, "full_name": "Meli"}, "latest_reel_media": 100, "has_besties_media": True},
                             {"user": {}}, "kaputt"]})
    assert t == [{"username": "meli", "pk": "11", "full_name": "Meli", "latest": 100, "close": True}]
    r = parse.reels({"reels": {"11": {"user": {"pk": 11, "username": "meli"}, "items": [_item(1, 50), _item(2, 60, kind=2, besties=True), {"pk": 3}]}}})
    s1, s2 = r["11"]
    assert s1["kind"] == "image" and s1["img_url"].endswith("/1.jpg") and s1["expires_at"] == 50 + 86400 and not s1["close"]
    assert s2["kind"] == "video" and s2["vid_url"].endswith("/2.mp4") and s2["close"] and s2["duration"] == 5.2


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


def test_login_with_sessionid_and_halt_on_final_error(monkeypatch, tmp_path):
    """IG_SESSIONID: kein Passwort-Login. „App veraltet“/falsches Passwort: keine weiteren Versuche bis zum Neustart."""
    pytest.importorskip("instagrapi")
    import instagrapi
    from instagrapi.exceptions import BadPassword, ClientNeedsUpgradeError
    from app.config import get_settings

    calls = []

    class FakeIG:
        def __init__(self):
            self.delay_range = None
        def __getattr__(self, name):
            return lambda *a, **k: calls.append(name)

    monkeypatch.setattr(instagrapi, "Client", FakeIG)
    monkeypatch.setattr(eng.Engine, "human_delay", staticmethod(lambda *a, **k: None))
    monkeypatch.setenv("IG_USERNAME", "ich")
    monkeypatch.setenv("IG_PASSWORD", "pw")
    monkeypatch.setenv("IG_SESSIONID", "123%3Aabc")
    get_settings.cache_clear()
    e = eng.Engine()
    assert e._login() and e.status == "ok"
    assert "login_by_sessionid" in calls and "login" not in calls and "dump_settings" in calls

    assert "IG_SESSIONID" in eng.Engine._final_login_error(ClientNeedsUpgradeError("veraltet"))
    assert "Passwort falsch" in eng.Engine._final_login_error(BadPassword("nein"))
    assert eng.Engine._final_login_error(RuntimeError("Netz weg")) == ""
    e.halted = True
    assert not e.poll_soon()
