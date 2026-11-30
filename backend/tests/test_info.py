"""IDA Info: info_*-Tools gegen einen kleinen Ersatz-Dienst, der Satz im Kontext von Ida und der Auslöser „info“ für Routinen
(Webhook /api/v1/ext/info). Der echte Dienst (Rust) hat eigene Tests in info/."""
import json
import threading
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

import pytest

from .conftest import chat, wait

API = "/api/v1"
TOKEN = {"authorization": "Bearer test-info-token-123456"}


def said(ev: list[dict]) -> str:
    return "".join(e.get("text", "") for e in ev)


NOW = {"device": {"id": "d1", "name": "Pixel", "last_seen": 1, "app_version": "0.1", "push": True},
       "pos": {"t": 1, "lat": 48.876, "lon": 9.398, "acc": 12}, "place": "Schule", "zones": [{"id": "z1", "name": "Schule", "since": 1}],
       "states": {"activity": {"v": "still", "t": 1}, "battery": {"v": "63", "t": 1}}, "alter_sec": 240,
       "satz": "Pixel (vor 4 Min): in Schule seit 07:52 · ist ruhig seit 07:55 · Akku 63 %"}


class FakeInfo:
    def __init__(self):
        self.requests: list[dict] = []
        self.zones = [{"id": "z1", "name": "Schule", "kind": "circle", "lat": 48.876, "lon": 9.398, "radius": 150, "points": []}]
        outer = self

        class H(BaseHTTPRequestHandler):
            def _json(self, obj, code=200):
                raw = json.dumps(obj).encode()
                self.send_response(code)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def _handle(self):
                n = int(self.headers.get("content-length", 0) or 0)
                body = json.loads(self.rfile.read(n) or b"null") if n else None
                u = urlparse(self.path)
                q = {k: v[0] for k, v in parse_qs(u.query).items()}
                outer.requests.append({"method": self.command, "path": u.path, "query": q, "body": body, "auth": self.headers.get("authorization")})
                p = u.path.removeprefix("/api/v1")
                if self.headers.get("authorization") != "Bearer test-info-ida":
                    return self._json({"detail": "Nicht angemeldet"}, 401)
                if p == "/now":
                    return self._json(NOW)
                if p == "/request":
                    lvl = "grob" if "routine" in body.get("by", "") else body.get("level")
                    return self._json({"fresh": True, "woke": True, "level": lvl, "note": "", "now": NOW})
                if p == "/timeline":
                    return self._json({"segments": [
                        {"kind": "stay", "ort": "Zuhause", "von": "30.11. 06:00", "bis": "30.11. 07:05", "minuten": 65, "start": 0, "end": 1},
                        {"kind": "trip", "aktivitaet": "auto", "von_ort": "Zuhause", "nach_ort": "Schule", "von": "30.11. 07:05", "bis": "30.11. 07:48",
                         "minuten": 43, "km": 52.1, "start": 1, "end": 2}]})
                if p == "/history":
                    return self._json({"keys": ["activity", "zone"], "series": {"activity": [{"t": 1, "v": "auto", "label": "auto", "zeit": "30.11. 07:05"}]}})
                if p == "/zones" and self.command == "GET":
                    return self._json({"version": 1, "zones": outer.zones})
                if p == "/zones" and self.command == "POST":
                    if not (body.get("lat") or body.get("address") or body.get("points")):
                        return self._json({"detail": "Ort fehlt"}, 400)
                    z = {"id": "z2", "name": body["name"], "kind": body.get("kind", "circle"), "lat": body.get("lat") or 48.8, "lon": body.get("lon") or 10.1,
                         "radius": body.get("radius", 100), "points": body.get("points") or []}
                    outer.zones.append(z)
                    return self._json({"ok": True, "zone": z})
                if p.startswith("/zones/"):
                    key = p.split("/")[-1]
                    z = next((z for z in outer.zones if z["id"] == key or z["name"].lower() == key.lower()), None)
                    if not z:
                        return self._json({"detail": "Bereich nicht gefunden"}, 404)
                    if self.command == "DELETE":
                        outer.zones.remove(z)
                        return self._json({"ok": True, "deleted": z["name"]})
                    z.update({k: v for k, v in body.items() if k in ("name", "radius", "lat", "lon")})
                    return self._json({"ok": True, "zone": z})
                return self._json({"detail": "?"}, 404)

            do_GET = do_POST = do_PATCH = do_DELETE = _handle

            def log_message(self, *a):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


@pytest.fixture
def info(client, monkeypatch):
    from app.config import get_settings
    from app.services import info_api
    fake = FakeInfo()
    monkeypatch.setattr(get_settings(), "info_url", fake.url)
    monkeypatch.setattr(get_settings(), "info_ida_token", "test-info-ida")
    info_api._line.update(at=0.0, text="")
    yield fake
    info_api._line.update(at=0.0, text="")
    fake.server.shutdown()


# ---------------- Tools ----------------
def test_ida_reads_phone_and_manages_zones(client, info):
    out = said(chat(client, text='TOOL info_aktuell {}'))
    assert "in Schule seit 07:52" in out and '"ort": "Schule"' in out
    assert info.requests[-1]["auth"] == "Bearer test-info-ida"
    out = said(chat(client, text='TOOL info_aktuell {"frisch": true, "stufe": "genau"}'))
    req = next(r for r in info.requests if r["path"] == "/api/v1/request")
    assert req["body"] == {"device": "", "level": "genau", "by": "ida"} and '"frisch_vom_handy": true' in out
    out = said(chat(client, text='TOOL info_zeitleiste {"tag": "heute"}'))
    assert '"art": "weg"' in out and '"km": 52.1' in out and '"mit": "auto"' in out
    assert info.requests[-1]["query"] == {"day": "heute"}
    out = said(chat(client, text='TOOL info_verlauf {"werte": ["activity"]}'))
    assert '"wert": "auto"' in out and info.requests[-1]["query"]["keys"] == "activity"
    out = said(chat(client, text='TOOL info_bereich_erstellen {"name": "Zuhause Aalen", "adresse": "Aalen, Bahnhofstraße 1", "radius_m": 80}'))
    post = next(r for r in info.requests if r["method"] == "POST" and r["path"] == "/api/v1/zones")
    assert post["body"] == {"name": "Zuhause Aalen", "address": "Aalen, Bahnhofstraße 1", "radius": 80.0, "kind": "circle"}
    assert '"radius_m": 80' in out
    out = said(chat(client, text='TOOL info_bereich_erstellen {"name": "Nirgends"}'))
    assert "Ort fehlt" in out
    out = said(chat(client, text='TOOL info_bereich_bearbeiten {"id": "schule", "radius_m": 200}'))
    assert '"radius_m": 200' in out
    out = said(chat(client, text='TOOL info_bereich_loeschen {"id": "gibtsnicht"}'))
    assert "nicht gefunden" in out
    out = said(chat(client, text='TOOL info_bereiche_liste {}'))
    assert "Zuhause Aalen" in out


def test_context_line_in_system_prompt(client, info):
    sys_text = said(chat(client, text="SHOWSYS hallo"))
    assert "Handy laut IDA Info" in sys_text and "Akku 63 %" in sys_text


def test_without_info_service_there_are_no_tools(client):
    from app.services.mcp import hub
    assert not any(n.startswith("info_") for _, n, _, _ in hub._spec(["ida"]))


# ---------------- Auslöser ----------------
def test_trigger_logic():
    from app.services import info_triggers as it
    from app.services.errors import Invalid
    t = it.validate({"event": "activity", "activity": "IN_VEHICLE"})
    assert t["activity"] == "auto" and t["cooldown_sec"] == 600 and t["type"] == "info"
    with pytest.raises(Invalid):
        it.validate({"event": "teleport"})
    with pytest.raises(Invalid):
        it.validate({"event": "battery_below", "below": 150})
    with pytest.raises(Invalid):
        it.validate({"event": "activity", "activity": "fliegen"})
    enter = {"key": "zone_enter", "new": "z1", "zone_id": "z1", "zone_name": "Zuhause"}
    z = it.validate({"event": "zone_enter", "zone": "zuhause"})
    assert it.match(z, enter) and not it.match(z, {**enter, "zone_name": "Schule", "zone_id": "z2"})
    assert not it.match(z, {**enter, "key": "zone_leave"})
    b = it.validate({"event": "battery_below", "below": 20})
    assert it.match(b, {"key": "battery", "old": "21", "new": "19"}) and not it.match(b, {"key": "battery", "old": "19", "new": "18"})
    a = it.validate({"event": "activity", "activity": "still", "from_activity": "auto", "in_zone": "Schule"})
    ch = {"key": "activity", "old": "auto", "new": "still"}
    now = datetime.now(timezone.utc)
    fire, note, ctx = it.evaluate(a, {"changes": [ch], "now": {"zones": [{"id": "z1", "name": "Schule"}], "satz": "S"}}, now)
    assert fire and "Autofahrt → ruhig" in note and "Aktueller Stand: S" in ctx
    fire, note, _ = it.evaluate(a, {"changes": [ch], "now": {"zones": []}}, now)
    assert not fire and "nicht in" in note
    a["last_fired"] = (now - timedelta(minutes=3)).isoformat()
    fire, note, _ = it.evaluate(a, {"changes": [ch], "now": {"zones": [{"name": "Schule"}]}}, now)
    assert not fire and "Pause" in note
    assert "Aktivität wechselt zu ruhig (von Autofahrt), nur in „Schule“" in it.describe(a)


def test_webhook_starts_routine(client):
    r = client.post(f"{API}/routines", json={"name": "Angekommen", "prompt": "Sag Simon Hallo", "trigger": {"type": "info", "event": "zone_enter", "zone": "Zuhause"}})
    assert r.status_code in (200, 201), r.text
    r = r.json()
    assert r["trigger"]["type"] == "info" and r["trigger"]["zone"] == "Zuhause" and r["next_run"] is None
    # der Scheduler prüft Info-Auslöser nicht selbst
    chk = client.post(f"{API}/routines/{r['id']}/check").json()
    assert chk["started"] is False and "wartet" in chk["note"]
    body = {"type": "change", "device": {"id": "d1", "name": "Pixel"}, "now": {"satz": "Pixel: in Zuhause", "zones": [{"id": "z1", "name": "Zuhause"}]},
            "changes": [{"t": 1, "key": "zone_enter", "new": "z9", "zone_id": "z9", "zone_name": "Schule"}]}
    assert client.post(f"{API}/ext/info", json=body).status_code == 401
    assert client.post(f"{API}/ext/info", json=body, headers={"authorization": "Bearer falsch"}).status_code == 401
    out = client.post(f"{API}/ext/info", json=body, headers=TOKEN).json()
    assert out["ok"] and not any(h["id"] == r["id"] for h in out["routines"])
    body["changes"][0].update(zone_id="z1", zone_name="Zuhause", new="z1")
    out = client.post(f"{API}/ext/info", json=body, headers=TOKEN).json()
    hit = next(h for h in out["routines"] if h["id"] == r["id"])
    assert hit["started"], out
    run = wait(lambda: client.get(f"{API}/routines/{r['id']}").json()["runs"])
    assert run[0]["via"] == "trigger" and "IDA Info meldet vom Pixel" in run[0]["text"] and "Bereich „Zuhause“ betreten" in run[0]["text"]
    # gleich nochmal: Pause gegen Dauerfeuer
    out = client.post(f"{API}/ext/info", json=body, headers=TOKEN).json()
    hit = next(h for h in out["routines"] if h["id"] == r["id"])
    assert not hit["started"] and "Pause" in hit["note"]
    full = client.get(f"{API}/routines/{r['id']}").json()
    assert full["trigger"]["last_fired"] and "Pause" in full["trigger"]["last_note"]
    # zurück auf Intervall
    p = client.patch(f"{API}/routines/{r['id']}", json={"interval_min": 60, "trigger": None})
    assert p.status_code == 200 and p.json()["trigger"] is None
    client.delete(f"{API}/routines/{r['id']}")


def test_ida_may_set_info_trigger_but_not_others(client):
    out = said(chat(client, text='TOOL routine_create {"name": "Akku", "prompt": "Sag Bescheid", "trigger": {"type": "info", "event": "battery_below", "below": 15}}'))
    assert '"ok": true' in out and "Akku fällt unter 15 %" in out
    rid = json.loads(out[out.index("{"):out.rindex("}") + 1])["id"]
    out = said(chat(client, text='TOOL routine_create {"name": "Fremd", "prompt": "x", "interval_min": 30, "trigger": {"type": "mcp", "connector": "c", "tool": "t"}}'))
    rid2 = json.loads(out[out.index("{"):out.rindex("}") + 1])["id"]
    assert client.get(f"{API}/routines/{rid2}").json()["trigger"] is None, "fremde Auslöser setzt nur der Nutzer"
    out = said(chat(client, text=f'TOOL routine_update {{"id": "{rid}", "trigger": {{"type": "info", "event": "charging_on"}}}}'))
    assert '"ok": true' in out
    assert client.get(f"{API}/routines/{rid}").json()["trigger"]["event"] == "charging_on"
    for x in (rid, rid2):
        client.delete(f"{API}/routines/{x}")
