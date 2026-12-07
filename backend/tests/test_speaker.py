"""Lautsprecher: IDA reicht die WebSocket-Verbindung der Boards an den Lautsprecher-Server durch."""
import threading

import pytest
from fastapi import FastAPI
from fastapi.testclient import TestClient
from starlette.websockets import WebSocketDisconnect
from websockets.sync.server import serve

from app.api import speaker


class Cfg:
    speaker_url = ""
    flasher_url = ""


@pytest.fixture
def client(monkeypatch):
    monkeypatch.setattr(speaker, "get_settings", lambda: Cfg)
    app = FastAPI()
    app.include_router(speaker.router)
    return TestClient(app)


def test_board_relay(client, monkeypatch):
    seen = []

    def handler(ws):
        seen.append(ws.request.path)
        ws.send("welcome:" + ws.recv())
        ws.send(ws.recv()[::-1])  # Binär bleibt binär; danach trennt der Server

    with serve(handler, "127.0.0.1", 0) as srv:
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        monkeypatch.setattr(Cfg, "speaker_url", f"http://127.0.0.1:{srv.socket.getsockname()[1]}/")
        with client.websocket_connect("/api/v1/speaker/board") as ws:
            ws.send_text("hello")
            assert ws.receive_text() == "welcome:hello"
            ws.send_bytes(b"\x01\x02")
            assert ws.receive_bytes() == b"\x02\x01"
            with pytest.raises(WebSocketDisconnect):
                ws.receive_text()
        srv.shutdown()
    assert seen == ["/board"]


def test_board_refused_without_server(client, monkeypatch):
    for url in ("", "http://127.0.0.1:9"):
        monkeypatch.setattr(Cfg, "speaker_url", url)
        with pytest.raises(WebSocketDisconnect), client.websocket_connect("/api/v1/speaker/board"):
            pass
    # Unter dem freigegebenen Pfad (Access-Bypass) gibt es sonst nichts
    for path in ("board", "board/settings", "board/..%2fsettings", "board%2f..%2fstate"):
        assert client.get(f"/api/v1/speaker/{path}").status_code in (404, 503)


def test_flash_proxy(client, monkeypatch):
    import httpx

    seen = []

    def handler(req: httpx.Request):
        seen.append(req.url.path)
        if req.url.path == "/board-config.json":
            return httpx.Response(200, json={"server": "wss://speaker.example/board", "token": "t"})
        return httpx.Response(200, content=b"\x00\x01", headers={"content-type": "application/octet-stream"})

    real = httpx.AsyncClient
    monkeypatch.setattr(speaker.httpx, "AsyncClient", lambda **kw: real(transport=httpx.MockTransport(handler), **kw))
    monkeypatch.setattr(Cfg, "flasher_url", "http://flasher", raising=False)
    r = client.get("/api/v1/speaker/flash/board-config.json", headers={"host": "ida.example"})
    assert r.json() == {"server": "wss://ida.example/api/v1/speaker/board", "token": "t"}
    assert client.get("/api/v1/speaker/flash/fw/bootloader/bootloader.bin").content == b"\x00\x01"
    assert client.get("/api/v1/speaker/flash/vendor/esptool-0.7.1.js").status_code == 200
    for ok in ("fw/version.txt", "fw/flasher_args.json", "fw/ida-board.bin"):
        assert client.get(f"/api/v1/speaker/flash/{ok}").status_code == 200
    for bad in ("index.html", "fw/..%2f..%2fx", "fw/a..b", "vendor/x.html", "fw//x"):
        assert client.get(f"/api/v1/speaker/flash/{bad}").status_code == 404
    assert seen == ["/board-config.json", "/fw/bootloader/bootloader.bin", "/vendor/esptool-0.7.1.js",
                    "/fw/version.txt", "/fw/flasher_args.json", "/fw/ida-board.bin"]


def test_api_proxy_routines(client, monkeypatch):
    """Routinen (Handy kommt/geht) und die Geräteliste dafür gehen durch, anderes nicht."""
    import httpx

    seen = []

    def handler(req: httpx.Request):
        seen.append((req.method, req.url.path))
        return httpx.Response(200, json={"ok": True})

    real = httpx.AsyncClient
    monkeypatch.setattr(speaker.httpx, "AsyncClient", lambda **kw: real(transport=httpx.MockTransport(handler), **kw))
    monkeypatch.setattr(Cfg, "speaker_url", "http://speaker", raising=False)
    assert client.get("/api/v1/speaker/routines").status_code == 200
    assert client.put("/api/v1/speaker/routines", json={"routines": []}).status_code == 200
    assert client.post("/api/v1/speaker/routines/r1/run", json={"room": "a"}).status_code == 200
    assert client.get("/api/v1/speaker/home").status_code == 200
    for bad in ("routinesx", "homes", "board-token"):
        assert client.get(f"/api/v1/speaker/{bad}").status_code == 404
    assert seen == [("GET", "/api/routines"), ("PUT", "/api/routines"), ("POST", "/api/routines/r1/run"), ("GET", "/api/home")]
