"""Stellas schnelle Kette (Einstellungen → Stella → Schnell), übernommen aus dem Projekt Test-voice:

  Mikro -> Sprecherkennung (VAD) -> nach kurzer Pause prüft smart-turn-v2 (Cloudflare), ob der Satz wirklich fertig ist
        -> Whisper (Cloudflare) macht Text daraus
        -> Claude (Standard, meist Haiku, über IDA wie die eigene Kette) oder ein Workers-AI-Modell antwortet Stück für Stück
        -> jeder fertige Satz geht an Piper und als 24-kHz-PCM an den Browser, den Lautsprecher oder das Telefon.

Das Modell kann selbst nur wenig (Mails und Termine lesen, Smart Home schalten, Gedächtnis durchsuchen, auflegen); alles andere
gibt es mit ida_fragen an Ida, die im Hintergrund arbeitet. Ihre Antwort kommt wie bei den anderen Wegen von selbst ins Gespräch.
Hören, Sprechen, Unterbrechen und Idas Antworten übernimmt PipelineSession, hier steht nur, was anders ist.
"""
import asyncio
import json
import logging
import random
import time
from typing import Any

import httpx

from . import speech
from .ida import Ida
from .pipeline import PipelineSession, filler_audio

log = logging.getLogger("ida.voice.fast")
CF_CHAT = "https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1/chat/completions"
DEFAULT_MODEL = "@cf/daily-co/phonellm-mini-alpha-2"
FAST_CLAUDE = "claude"  # wie voice_engine.FAST_CLAUDE
MAX_ROUNDS = 4  # Tool -> Antwort -> Tool … höchstens so oft pro Satz des Nutzers
HISTORY_MESSAGES = 24  # so viele Nachrichten (ohne System) gehen mit, ältere fallen weg
RESULT_CHARS = 2500
HANG_UP = {"type": "function", "function": {
    "name": "auflegen", "description": "Beendet das Gespräch jetzt (nach deinem kurzen Tschüss im selben Zug aufrufen).",
    "parameters": {"type": "object", "properties": {"ergebnis": {"type": "string", "description": "Ergebnis des Gesprächs in einem Satz"}},
                   "required": ["ergebnis"]}}}


def _schema(p: Any) -> dict:
    """Gemini-Schema (Typen groß geschrieben) -> JSON-Schema für Workers AI."""
    if isinstance(p, dict):
        out = {}
        for k, v in p.items():
            if k == "type" and isinstance(v, str):
                out[k] = v.lower()
            else:
                out[k] = _schema(v)
        return out
    if isinstance(p, list):
        return [_schema(x) for x in p]
    return p


def openai_tools(tools: list[dict]) -> list[dict]:
    out, seen = [HANG_UP], {"auflegen"}
    for t in tools:
        name = str(t.get("name") or "")
        if not name or name in seen:
            continue
        seen.add(name)
        params = _schema(t.get("parameters") or {"type": "object", "properties": {}})
        out.append({"type": "function", "function": {"name": name, "description": str(t.get("description") or "")[:600], "parameters": params}})
    return out


class WorkersBrain:
    """Antwortet über die OpenAI-kompatible Schnittstelle von Workers AI (Streaming, Tool-Aufrufe in Stücken)."""

    def __init__(self, settings, *, ida: Ida, call_id: str, model: str, tools: list[dict], transport: httpx.AsyncBaseTransport | None = None,
                 max_tokens: int = 220):
        self.s, self.ida, self.call_id = settings, ida, call_id
        self.model = model or DEFAULT_MODEL
        self.tools = openai_tools(tools)
        self.max_tokens = max_tokens
        self._transport = transport
        self.messages: list[dict] = []
        self.history = lambda: []  # Mitschrift für ida_fragen (setzt make_fast auf die der Session)
        self.neurons = 0.0

    async def open(self, instructions: str, warm: bool = False) -> dict:
        self.messages = [{"role": "system", "content": instructions}]
        return {"ok": True, "model": self.model.rsplit("/", 1)[-1]}

    async def close(self) -> None:
        log.info("Schnelle Kette %s: ~%d Neurons fürs Antworten", self.call_id, self.neurons)

    def _trim(self) -> None:
        """Alte Nachrichten weg, aber nie zwischen einem Tool-Aufruf und seinem Ergebnis schneiden: Schnitt immer vor einem Nutzersatz."""
        body = self.messages[1:]
        if len(body) <= HISTORY_MESSAGES:
            return
        cut = len(body) - HISTORY_MESSAGES
        while cut < len(body) and body[cut]["role"] != "user":
            cut += 1
        self.messages = self.messages[:1] + body[cut:]

    async def turn(self, text: str, who: str, alive=None):
        alive = alive or (lambda: True)
        self.messages.append({"role": "user", "content": text})
        self._trim()
        hangup = ""
        for _ in range(MAX_ROUNDS):
            said, calls = "", {}
            try:
                async for kind, piece in self._stream(alive):
                    if kind == "text":
                        said += piece
                        yield {"t": "text", "text": piece}
                    else:  # Stück eines Tool-Aufrufs: (index, id, name, arguments)
                        i, cid, name, args = piece
                        c = calls.setdefault(i, {"id": "", "name": "", "args": ""})
                        c["id"] = c["id"] or cid or ""
                        c["name"] = c["name"] or name or ""
                        c["args"] += args or ""
            except Exception as e:  # noqa: BLE001 – Fehler (z. B. Modell abgeschaltet) sagt die Kette laut
                log.warning("Workers AI (%s): %s", self.model, e)
                if said:
                    self.messages.append({"role": "assistant", "content": said})
                yield {"t": "done", "ok": False, "error": str(e)}
                return
            if not alive():  # unterbrochen: festhalten, was bis dahin kam, der Rest wird nicht mehr gesprochen
                self.messages.append({"role": "assistant", "content": (said or "…") + " [unterbrochen]"})
                yield {"t": "done", "ok": True}
                return
            if not calls:
                self.messages.append({"role": "assistant", "content": said})
                break
            ordered = [calls[i] for i in sorted(calls)]
            for n, c in enumerate(ordered):
                c["id"] = c["id"] or f"call_{len(self.messages)}_{n}"
            self.messages.append({"role": "assistant", "content": said, "tool_calls": [
                {"id": c["id"], "type": "function", "function": {"name": c["name"], "arguments": c["args"] or "{}"}} for c in ordered]})
            for c in ordered:
                result = ""
                async for ev in self._run(c, alive):
                    if ev.get("t") == "result":
                        result = ev["text"]
                    elif ev.get("t") == "hangup":
                        hangup = ev["outcome"]
                    else:
                        yield ev
                self.messages.append({"role": "tool", "tool_call_id": c["id"], "content": result[:RESULT_CHARS]})
            if hangup or not alive():
                break
        yield {"t": "done", "ok": True, "hangup": hangup}

    async def _run(self, c: dict, alive):
        """Ein Tool ausführen -> Ereignisse für die Kette und am Ende {"t": "result"}."""
        name = c["name"]
        try:
            args = json.loads(c["args"]) if c["args"].strip() else {}
        except ValueError:
            args = None
        if not isinstance(args, dict):
            yield {"t": "result", "text": json.dumps({"error": "Die Argumente sind kein gültiges JSON-Objekt."}, ensure_ascii=False)}
            return
        if name == "auflegen":
            yield {"t": "hangup", "outcome": str(args.get("ergebnis") or "Gespräch beendet.")}
            yield {"t": "result", "text": '{"result": "ok, wird aufgelegt"}'}
            return
        if name == "ida_fragen":
            question = str(args.get("frage") or "")
            args = {**args, "verlauf": self.history()}
            yield {"t": "note", "who": "ida_frage", "text": question}
        else:
            yield {"t": "tool", "name": name, "running": True}
        t0 = time.monotonic()
        try:
            out = await self.ida.tool(self.call_id, name, args)
        except Exception as e:  # noqa: BLE001
            out = {"error": f"Das Tool ist gerade nicht erreichbar ({e.__class__.__name__})."}
        log.info("voice fast tool=%s ms=%d ok=%s", name, (time.monotonic() - t0) * 1000, "error" not in out)
        out = dict(out) if isinstance(out, dict) else {"result": str(out)}
        music = out.pop("lautsprecher", None)
        out.pop("ida_pending", None)
        if isinstance(music, dict):
            yield {"t": "music", **music}
        if name == "ida_fragen":  # erst jetzt läuft der Auftrag bei IDA: dann Idas Antwort abholen lassen
            yield {"t": "tool", "name": name, "running": True}
        yield {"t": "tool", "name": name, "running": False}
        yield {"t": "result", "text": json.dumps(out, ensure_ascii=False)}

    async def _stream(self, alive):
        """Streamt eine Antwort -> ("text", Stück) oder ("call", (index, id, name, arguments-Stück))."""
        account, token = self.s.cf_ai_account, self.s.cf_ai_token
        body = {"model": self.model, "messages": self.messages, "tools": self.tools, "stream": True, "max_tokens": self.max_tokens,
                "temperature": 0.5, "stream_options": {"include_usage": True}}
        async with httpx.AsyncClient(timeout=httpx.Timeout(10, read=40), transport=self._transport) as c:
            async with c.stream("POST", CF_CHAT.format(account=account), json=body, headers={"authorization": f"Bearer {token}"}) as r:
                if r.status_code != 200:
                    raw = (await r.aread()).decode(errors="replace")
                    try:
                        why = "; ".join(str(e.get("message")) for e in json.loads(raw).get("errors") or []) or raw[:200]
                    except (ValueError, AttributeError):
                        why = raw[:200]
                    raise speech.SpeechError(f"Workers AI {r.status_code}: {why}")
                think = False
                async for line in r.aiter_lines():
                    if not alive():
                        return
                    line = line.strip()
                    if not line.startswith("data:"):
                        continue
                    data = line[5:].strip()
                    if data == "[DONE]":
                        break
                    try:
                        j = json.loads(data)
                    except ValueError:
                        continue
                    usage = j.get("usage")
                    if isinstance(usage, dict) and isinstance(usage.get("neurons"), (int, float)):
                        self.neurons += float(usage["neurons"])
                    for ch in j.get("choices") or []:
                        delta = ch.get("delta") or {}
                        for tc in delta.get("tool_calls") or []:
                            fn = tc.get("function") or {}
                            yield "call", (int(tc.get("index") or 0), tc.get("id"), fn.get("name"), fn.get("arguments"))
                        piece = delta.get("content") or ""
                        if "<think>" in piece:  # falls ein Modell doch laut denkt: verwerfen
                            think, piece = True, piece.split("<think>", 1)[0]
                        if think and "</think>" in piece:
                            think, piece = False, piece.split("</think>", 1)[1]
                        elif think:
                            piece = ""
                        if piece:
                            yield "text", piece


class FastSession(PipelineSession):
    """Wie die eigene Kette, aber das Satzende erkennt smart-turn: kurze Pause, dann fragen, ob der Satz fertig klingt.
    Klingt er unfertig („und dann …“), wird bis zur längeren Pause gewartet – redet der Nutzer weiter, bleibt es ein Satz."""

    GREETINGS = ("Ja?", "Bin da.", "Was gibt's?")

    def __init__(self, *a, turn_transport: Any = None, **kw):
        super().__init__(*a, **kw)
        self._turn_transport = turn_transport
        self.warm = True  # der erste echte Satz soll nicht auf den Start von Claude warten
        self.vad_silence_ms = int(getattr(self.s, "voice_fast_vad_silence_ms", 200))
        self.model = f"{self.engine.get('stt')} → smart-turn → {getattr(self.brain, 'model', '') or 'claude'} → piper:{self.voice}"

    async def open(self) -> None:
        await super().open()
        self.model = self.model.replace(" → ", " → smart-turn → ", 1) if "smart-turn" not in self.model else self.model

    async def greet(self) -> None:
        """Lautsprecher: sofort ein kurzes „Ja?“ aus dem Floskel-Vorrat statt einer Begrüßung über Claude (spart einen ganzen Zug)."""
        text = random.choice(self.GREETINGS)
        try:
            pcm = await filler_audio(self.s, self.voice, self.speed, text, self._tts_transport)
        except Exception as e:  # noqa: BLE001 – dann wie bisher über Claude
            log.debug("Begrüßung %r: %s", text, e)
            await self.kickoff()
            return
        self._note("stella", text)
        await self.sink.text("stella", text)
        if pcm and not self.closed:
            self.heard_audio = True
            await self.sink.audio(pcm, speech.OUT_RATE)
        self.first_turn_done.set()

    async def activity_end(self) -> None:
        self._last_user = self._speech_end = time.monotonic()
        if self._rec is None:
            return
        if self._finalize and not self._finalize.done():
            self._finalize.cancel()
        pause = int(getattr(self.s, "voice_fast_pause_ms", 250)) / 1000
        fallback = max(pause, int(getattr(self.s, "voice_fast_fallback_ms", 1200)) / 1000)
        threshold = float(getattr(self.s, "voice_fast_turn_threshold", 0.5))

        async def later():
            await asyncio.sleep(pause)
            if self._rec is None:
                return
            # wie in Test-voice: Whisper und smart-turn laufen gleichzeitig; danach kommt nur noch Stille dazu,
            # darum gilt der Text auch, wenn der Satz erst nach der längeren Pause als fertig zählt
            snap = bytes(self._rec)
            stt = asyncio.ensure_future(speech.transcribe(self.s, str(self.engine.get("stt")), snap, transport=self._stt_transport))
            handed = False
            try:
                done = False
                t0 = time.monotonic()
                try:
                    done, p = await speech.turn_complete(self.s, snap, threshold, transport=self._turn_transport)
                    log.info("voice smart-turn ms=%d p=%.2f fertig=%s", (time.monotonic() - t0) * 1000, p, done)
                except Exception as e:  # noqa: BLE001 – dann eben nach der längeren Pause
                    log.debug("smart-turn: %s", e)
                if not done:
                    await asyncio.sleep(max(0.0, fallback - pause - (time.monotonic() - t0)))
                handed = True
                await self._end_utterance(stt)
            finally:
                if not handed:  # weitergesprochen: dieser Text ist veraltet
                    stt.cancel()
        self._finalize = self._spawn(later())


def make_fast(settings, info: dict, *, ida: Ida, call_id: str, instructions: str, tools: list[dict], sink, kickoff: str, client_vad: bool,
              farewell_hangup: bool = True, oneshot: bool = False, stt_transport: Any = None, tts_transport: Any = None,
              llm_transport: Any = None, turn_transport: Any = None) -> FastSession:
    engine = dict(info.get("engine") or {})
    if engine.get("stt") == speech.GOOGLE_STT:  # smart-turn braucht ohnehin Cloudflare: dann auch dort erkennen
        engine["stt"] = "@cf/openai/whisper-large-v3-turbo"
    llm = str(engine.get("fast_llm") or FAST_CLAUDE)
    brain = None if llm == FAST_CLAUDE else WorkersBrain(  # None = ClaudeBrain aus pipeline.py (Claude in IDA, sieht nur die schnellen Tools)
        settings, ida=ida, call_id=call_id, model=llm, tools=tools, transport=llm_transport,
        max_tokens=int(getattr(settings, "voice_fast_max_tokens", 220)))
    s = FastSession(settings, instructions=instructions, ida=ida, call_id=call_id, engine=engine, sink=sink, kickoff=kickoff,
                    client_vad=client_vad, farewell_hangup=farewell_hangup, oneshot=oneshot, stt_transport=stt_transport,
                    tts_transport=tts_transport, brain=brain, turn_transport=turn_transport)
    if brain is not None:
        brain.history = s.history
    return s
