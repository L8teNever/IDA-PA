"""Live-Kanal zu Beeper (/v1/ws): Meldungen auswerten, Abstände der Abfrage, echtes Verbinden gegen einen kleinen WebSocket-Server."""
import asyncio
import json
from types import SimpleNamespace

from app import live


def _reset():
    live.ws_up = False
    live._poke = None


def test_meldungen_auswerten():
    _reset()
    assert live.handle_ws({"type": "ready", "version": "1"}) == "subscribe"
    assert not live.ws_up and not live.poke_event().is_set()
    assert live.handle_ws({"type": "subscriptions.updated", "chatIDs": ["*"]}) == "up"
    assert live.ws_up and live.poke_event().is_set()   # nach dem Anmelden gleich einmal abgleichen
    live.poke_event().clear()
    for t in live.WS_EVENTS:
        assert live.handle_ws({"type": t, "chatID": "!x:beeper.local", "ids": ["1"]}) == "poke"
        assert live.poke_event().is_set()
        live.poke_event().clear()
    assert live.handle_ws({"type": "app.state.updated"}) == ""
    assert live.handle_ws({"type": "error", "code": "INVALID_PAYLOAD", "message": "x"}) == ""
    assert not live.poke_event().is_set()
    _reset()


def test_abstaende_mit_und_ohne_live_kanal():
    s = SimpleNamespace(live_poll_s=5.0, push_poll_s=10.0, cache_poll_s=15.0, archive_poll_s=60.0, live_backup_s=45.0)
    assert live.pause_s(s, True, False, False) == (5.0, 5.0)      # App offen, ohne Live-Kanal: wie bisher
    assert live.pause_s(s, True, False, True) == (45.0, 5.0)      # mit Live-Kanal nur Sicherheitsnetz
    assert live.pause_s(s, False, True, False) == (10.0, 10.0)    # App zu, Handy angemeldet
    assert live.pause_s(s, False, True, True) == (45.0, 10.0)
    s.live_backup_s = 0                                            # Sicherheitsnetz aus: Abstände bleiben
    assert live.pause_s(s, True, False, True) == (5.0, 5.0)
    off = SimpleNamespace(live_poll_s=5.0, push_poll_s=0, cache_poll_s=0, archive_poll_s=0, live_backup_s=45.0)
    assert live.pause_s(off, False, False, True) == (0, 0)        # gar nichts zu tun: auch mit Live-Kanal keine Abfrage


def test_listen_verbindet_meldet_und_faellt_zurueck(monkeypatch):
    from websockets.asyncio.server import serve

    _reset()
    got: list[dict] = []
    auth: list[str] = []

    async def run():
        async def beeper(ws):
            auth.append(ws.request.headers.get("Authorization", ""))
            await ws.send(json.dumps({"type": "ready", "version": "1", "chatIDs": []}))
            got.append(json.loads(await ws.recv()))
            await ws.send(json.dumps({"type": "subscriptions.updated", "chatIDs": ["*"]}))
            await asyncio.sleep(0.1)
            live.poke_event().clear()
            await ws.send(json.dumps({"type": "message.upserted", "chatID": "!a:beeper.local", "ids": ["1"], "entries": [{}]}))
            await asyncio.sleep(0.2)
            # Beeper weg (PC schläft): Verbindung zu
        async with serve(beeper, "127.0.0.1", 0) as srv:
            port = srv.sockets[0].getsockname()[1]
            monkeypatch.setattr(live.api, "rest_base", lambda: f"http://127.0.0.1:{port}")
            monkeypatch.setattr(live.get_settings(), "beeper_mcp_token", "geheim")
            monkeypatch.setattr(live.get_settings(), "live_ws", True)
            task = asyncio.create_task(live.listen())
            try:
                for _ in range(50):
                    if live.ws_up:
                        break
                    await asyncio.sleep(0.02)
                assert live.ws_up
                for _ in range(50):
                    if live.poke_event().is_set():
                        break
                    await asyncio.sleep(0.02)
                assert live.poke_event().is_set()    # neue Nachricht weckt den Abgleich
                live.poke_event().clear()
                for _ in range(100):
                    if not live.ws_up:
                        break
                    await asyncio.sleep(0.02)
                assert not live.ws_up                # abgerissen: wieder kurze Abfragen
                assert live.poke_event().is_set()    # und sofort einmal abgleichen
            finally:
                task.cancel()
                try:
                    await task
                except asyncio.CancelledError:
                    pass

    asyncio.run(run())
    assert got[0] == {"type": "subscriptions.set", "chatIDs": ["*"]}
    assert auth[0] == "Bearer geheim"
    _reset()


def test_ws_url(monkeypatch):
    monkeypatch.setattr(live.api, "rest_base", lambda: "https://beeper.example.com")
    assert live.ws_url() == "wss://beeper.example.com/v1/ws"
    monkeypatch.setattr(live.api, "rest_base", lambda: "http://10.0.0.2:23373")
    assert live.ws_url() == "ws://10.0.0.2:23373/v1/ws"
    monkeypatch.setattr(live.api, "rest_base", lambda: "")
    assert live.ws_url() == ""


def test_meldungsflut_wird_gedrosselt(monkeypatch):
    """Lebhafte Gruppe: viele Meldungen hintereinander → die erste sofort, danach höchstens ein Abgleich je WS_MIN_GAP_S."""
    _reset()
    monkeypatch.setattr(live, "WS_MIN_GAP_S", 0.5)
    monkeypatch.setattr(live, "WS_SETTLE_S", 0.05)
    monkeypatch.setattr(live, "WS_RECHECK_S", 0.2)
    s = live.get_settings()
    monkeypatch.setattr(s, "live_ws", False)          # kein echter Kanal – Meldungen kommen unten von Hand
    monkeypatch.setattr(s, "live_backup_s", 45.0)
    monkeypatch.setattr(s, "live_poll_s", 5.0)
    monkeypatch.setattr(live.bus, "count", lambda: 1)
    monkeypatch.setattr(live.push, "has_subs", lambda: False)
    starts: list[float] = []
    n = {"v": 0}
    ours: dict = {}

    async def fake_check(state):
        if asyncio.get_running_loop() is not ours.get("loop"):
            return   # die App aus den anderen Tests läuft im Hintergrund mit derselben Schleife – nur unsere zählen
        starts.append(asyncio.get_running_loop().time())
        n["v"] += 1
        state["sig"] = {"x": n["v"]}   # jedes Mal etwas Neues: kein Nachsehen
    monkeypatch.setattr(live, "check", fake_check)

    async def run():
        ours["loop"] = asyncio.get_running_loop()
        live.ws_up = True
        task = asyncio.create_task(live.loop())
        await asyncio.sleep(0.1)                       # erster Abgleich beim Start
        t0 = asyncio.get_running_loop().time()
        for _ in range(40):                            # 2 s lang alle 50 ms eine Meldung
            live.poke_event().set()
            await asyncio.sleep(0.05)
        await asyncio.sleep(0.7)
        task.cancel()
        try:
            await task
        except asyncio.CancelledError:
            pass
        return t0

    t0 = asyncio.run(run())
    during = [t for t in starts if t >= t0]
    assert during and during[0] - t0 < 0.6               # erste Meldung nach dem Start-Abgleich: sobald der Mindestabstand um ist
    gaps = [b - a for a, b in zip(starts, starts[1:])]
    assert gaps and min(gaps) >= 0.5 - 0.02              # nie öfter als WS_MIN_GAP_S
    assert 3 <= len(during) <= 6                         # 2,7 s Flut → etwa alle 0,5 s einer, nicht 40
    live.ws_up = False
    _reset()
