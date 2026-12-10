"""Verbindung zum Browser bei Cloudflare (Browser Run) über das Chrome DevTools Protocol: Befehle senden, Ereignisse weitergeben."""
import asyncio
import json
import logging
from collections.abc import Callable
from contextlib import suppress

import websockets

from ..errors import Invalid

log = logging.getLogger("ida.browser")
TIMEOUT = 20


class Gone(Invalid):
    """Die Verbindung zum Browser ist weg."""


class CdpError(Invalid):
    """Der Browser hat einen Befehl abgelehnt."""


class Slow(Invalid):
    """Der Browser hat nicht rechtzeitig geantwortet."""


class Cdp:
    def __init__(self, ws, on_event: Callable[[str, dict, str | None], None]):
        self.ws, self.on_event = ws, on_event
        self._n, self._wait = 0, {}
        self.closed = False
        self._reader = asyncio.create_task(self._read())

    @classmethod
    async def connect(cls, url: str, token: str, on_event) -> "Cdp":
        try:
            # ohne Ping: Kitesurf antwortet darauf nicht, während eine Seite rechnet, und die Verbindung würde getrennt
            ws = await websockets.connect(url, additional_headers={"Authorization": f"Bearer {token}"}, max_size=None, open_timeout=40, ping_interval=None)
        except websockets.InvalidStatus as e:
            code = e.response.status_code
            if code in (401, 403):
                raise Invalid("Cloudflare lehnt den Zugang ab: Der API-Token braucht das Recht „Browser Rendering – Edit“.") from e
            if code == 429:
                wait = e.response.headers.get("retry-after")
                raise Invalid("Cloudflare startet gerade keinen weiteren Browser (zu viele auf einmal oder das Kontingent für heute ist aufgebraucht)."
                              + (f" Wieder möglich in {wait} s." if wait else "") + " modus schnell hat ein eigenes Kontingent.") from e
            raise Invalid(f"Cloudflare konnte keinen Browser starten (HTTP {code}).") from e
        except (OSError, TimeoutError, websockets.WebSocketException) as e:
            raise Invalid("Der Browser bei Cloudflare ist gerade nicht erreichbar.") from e
        return cls(ws, on_event)

    async def _read(self) -> None:
        try:
            async for raw in self.ws:
                msg = json.loads(raw)
                if "id" in msg:
                    fut = self._wait.pop(msg["id"], None)
                    if fut and not fut.done():
                        fut.set_result(msg)
                elif msg.get("method"):
                    try:
                        self.on_event(msg["method"], msg.get("params") or {}, msg.get("sessionId"))
                    except Exception:  # noqa: BLE001 – ein unerwartetes Ereignis darf die Verbindung nicht beenden
                        log.exception("Browser-Ereignis %s", msg["method"])
        except (websockets.WebSocketException, OSError, ValueError):
            pass
        finally:
            self.closed = True
            for fut in self._wait.values():
                if not fut.done():
                    fut.set_exception(Gone("Der Browser wurde beendet."))
            self._wait.clear()

    async def call(self, method: str, params: dict | None = None, session: str | None = None, timeout: float = TIMEOUT) -> dict:
        if self.closed:
            raise Gone("Der Browser wurde beendet.")
        self._n += 1
        n = self._n
        fut = self._wait[n] = asyncio.get_running_loop().create_future()
        try:
            await self.ws.send(json.dumps({"id": n, "method": method, "params": params or {}, **({"sessionId": session} if session else {})}))
            msg = await asyncio.wait_for(fut, timeout)
        except TimeoutError as e:
            raise Slow(f"Der Browser antwortet nicht ({method}).") from e
        except websockets.ConnectionClosed as e:
            raise Gone("Der Browser wurde beendet.") from e
        finally:
            self._wait.pop(n, None)
        if "error" in msg:
            raise CdpError(f"Browser: {(msg['error'] or {}).get('message') or 'Fehler'} ({method})")
        return msg.get("result") or {}

    async def close(self) -> None:
        with suppress(Invalid):
            await self.call("Browser.close", timeout=5)
        with suppress(Exception):
            await asyncio.wait_for(self.ws.close(), 5)
        self._reader.cancel()
        with suppress(asyncio.CancelledError):
            await self._reader
