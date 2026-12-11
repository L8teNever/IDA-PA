"""Stellas eigene Kette (Einstellungen → Stella → Eigene Kette) – Ersatz für Gemini Live mit derselben Schnittstelle wie LiveSession:

  Mikro -> Sprecherkennung (VAD) -> nach einer Pause: Cloudflare Workers AI macht Text daraus
        -> Claude in IDA (voice_brain, ein offener Prozess pro Gespräch, mit allen Tools) antwortet Stück für Stück
        -> jeder fertige Satz geht sofort an Piper und als 24-kHz-PCM an den Browser bzw. das Telefon.

Kosten entstehen nur für Gesagtes: Stille geht nirgends hin. Redet der Nutzer dazwischen, verstummt Stella sofort (der Rest
der Antwort wird verworfen) und Claude erfährt beim nächsten Satz, wo sie unterbrochen wurde.
"""
import asyncio
import collections
import hashlib
import logging
import random
import time
from typing import Any

from . import live, speech
from .ida import Ida
from .vad import EnergyVad, config_from_settings

log = logging.getLogger("ida.voice.pipeline")
IN_RATE = 16000
PREROLL_MS = 400  # so viel vor dem erkannten Sprechbeginn kommt mit (sonst fehlt die erste Silbe)
MIN_UTTERANCE_MS = 300  # kürzer = Knacken, Husten …
MAX_UTTERANCE_S = 60
SYSTEM = "[System, nicht vorlesen] "
TTS_RULES = """
SPRACHAUSGABE (eigene Kette): Was du schreibst, liest eine Sprachausgabe vor, und was der Nutzer sagt, kommt aus einer
Spracherkennung (kann Hörfehler enthalten – deute sie sinnvoll, frag nur bei echter Unklarheit kurz nach).
- Schreib nur gesprochenen Fließtext: kein Markdown, keine Listen, keine Emojis, keine Links, keine Klammern, keine Abkürzungen.
- Kurze Sätze, jeder mit Punkt, Frage- oder Ausrufezeichen am Ende. Der erste Satz kommt sofort und ist kurz.
- Zahlen, Uhrzeiten und Daten so, wie man sie spricht („acht Uhr dreißig“, „am dritten Dezember“).
- Bevor du ein Tool aufrufst, das dauern kann, sag höchstens zwei, drei Wörter („Moment.“, „Ich schau nach.“).
- Nachrichten, die mit „[System“ beginnen, kommen vom System, nicht vom Nutzer.
- Zum Beenden ruf das Tool auflegen auf (nach deinem kurzen Tschüss).
""".strip()


ONESHOT_IDA_S = 50  # Befehls-Modus: so lange bleibt die Leitung für Idas Antwort offen
KEEP_LINE_S = 3


class PipelineSession:
    def __init__(self, settings, *, instructions: str, ida: Ida, call_id: str, engine: dict, sink: live.Sink, kickoff: str,
                 client_vad: bool, farewell_hangup: bool = True, oneshot: bool = False, stt_transport: Any = None, tts_transport: Any = None,
                 brain: Any = None):
        self.s = settings
        self.brain = brain or ClaudeBrain(ida, call_id)  # wer antwortet: Claude in IDA (Standard) oder z. B. Workers AI (fast.py)
        self.warm = False  # schnelle Kette: Claude gleich nach dem Start mit einem Probe-Zug aufwärmen
        self.oneshot = oneshot  # zweiter Name am Lautsprecher: nach der ersten Antwort auflegen, auch ohne „auflegen“ vom Modell
        self.instructions = instructions + "\n\n" + TTS_RULES
        self.ida = ida
        self.call_id = call_id
        self.engine = engine
        self.sink = sink
        self.kickoff_text = kickoff
        self.client_vad = client_vad
        self.farewell_hangup = farewell_hangup
        self._stt_transport, self._tts_transport = stt_transport, tts_transport
        self._filler_said = False
        self.quiet = False  # Lautsprecher: keine Floskeln („Moment.“, „Mach ich.“), Stille bis die Antwort da ist
        self.vad = None if client_vad else EnergyVad(config_from_settings(settings))
        self.voice = speech.voice_id(engine)
        self.model = f"{engine.get('stt')} → {engine.get('llm')} → {self._tts_name()}"
        self.speed = float(engine.get("piper_speed") or 1.0)
        self.closed = False
        self.transcript: list[dict] = []
        self.outcome = ""
        self.heard_audio = False
        self.first_turn_done = asyncio.Event()
        self._done = asyncio.Event()
        self._tasks: set[asyncio.Task] = set()
        self._pre: collections.deque[bytes] = collections.deque()
        self._pre_bytes = 0
        self._rec: bytearray | None = None  # Aufnahme des aktuellen Satzes
        self._finalize: asyncio.Task | None = None
        self._audio_q: asyncio.Queue[tuple[bytes, float, float]] = asyncio.Queue()  # fertige Aufnahmen (+ Sprechende, Satzende) -> Erkennung
        self._inbox: asyncio.Queue[tuple[str, str]] = asyncio.Queue()  # (who, text) -> Claude
        self._gen = 0  # zählt Unterbrechungen: Sätze einer älteren Antwort werden nicht mehr gesprochen
        self._in_turn = False
        self._cut = ""  # was Stella gesagt hatte, als sie unterbrochen wurde
        self._turn_gen = 0  # _gen des laufenden Zugs
        self._held: list[str] = []  # Sätze, die wegen einer Unterbrechung nicht gesprochen wurden (war es nur ein Geräusch: nachholen)
        self._late: tuple[str, str, bool, str] | None = None  # (who, gesagt, ok, hangup) eines unterbrochenen Zugs, der inzwischen fertig ist
        self._unheard = ""  # was der Nutzer gesagt hat, worauf er noch keine Antwort gehört hat, weil er weitergeredet hat
        self._turn_said = ""
        self._hung = False
        self._last_user = 0.0
        self._ida_waiting: asyncio.Task | None = None
        self._ida_again = False
        self._stt_errors = 0
        self._said_by_user = ""
        # Zeiten des laufenden Befehls (für die Anzeige am Lautsprecher)
        self._speech_end = 0.0  # Nutzer hat aufgehört zu reden
        self._heard: dict = {}  # Satz abgeschlossen, Erkennung fertig
        self._first_audio = 0.0
        self._tts_ms = 0

    # ---------- setup ----------
    def _tts_name(self) -> str:
        return self.voice.replace("nvidia:Magpie-Multilingual.", "nvidia:") if self.voice.startswith("nvidia:") else f"piper:{self.voice}"

    async def open(self) -> None:
        if self.engine.get("stt") == speech.GOOGLE_STT:
            if not self.s.google_stt_key:
                raise speech.SpeechError("Für die Erkennung über Google fehlt GOOGLE_STT_API_KEY in .env")
        elif not (self.s.cf_ai_account and self.s.cf_ai_token):
            raise speech.SpeechError("Für die eigene Kette fehlt der Cloudflare-Zugang (CLOUDFLARE_AI_ACCOUNT_ID und CLOUDFLARE_AI_TOKEN in .env)")
        if self.voice.startswith("nvidia:"):
            if not self.s.nvidia_api_key:
                raise speech.SpeechError("Für die Nvidia-Stimme fehlt NVIDIA_API_KEY in .env")
        elif not self.s.piper_url:
            raise speech.SpeechError("Für die eigene Kette fehlt Piper (PIPER_URL)")
        info = await self.brain.open(self.instructions, warm=self.oneshot or self.warm)
        self.model = f"{self.engine.get('stt')} → {info.get('model')} → {self._tts_name()}"
        log.info("Eigene Kette %s: %s", self.call_id, self.model)
        self._spawn(self._stt_worker())
        self._spawn(self._turn_worker())
        self._spawn(self._warm_fillers())

    async def _warm_fillers(self) -> None:
        """Floskeln vorab erzeugen, damit die erste sofort da ist."""
        for text in (t for group in FILLERS.values() for t in group):
            try:
                await filler_audio(self.s, FILLER_VOICE, self.speed, text, self._tts_transport)
            except Exception as e:  # noqa: BLE001 – dann eben ohne Floskel
                log.debug("Floskel %r: %s", text, e)
                return

    async def _filler(self, tool: str, gen: int) -> None:
        """„Mach ich.“ / „Moment.“, solange Claude noch nichts gesagt hat – höchstens einmal pro Zug."""
        if self.quiet or self._filler_said or self._first_audio or gen != self._gen or self.closed:
            return
        self._filler_said = True
        text = pick_filler(filler_kind(tool))
        try:
            pcm = await filler_audio(self.s, FILLER_VOICE, self.speed, text, self._tts_transport)
        except Exception:  # noqa: BLE001
            return
        if pcm and not self._first_audio and gen == self._gen and not self.closed:
            self.heard_audio = True
            self._first_audio, self._tts_ms = time.monotonic(), 0
            await self.sink.audio(pcm, speech.OUT_RATE)

    async def kickoff(self) -> None:
        await self._inbox.put(("system", self.kickoff_text))

    # ---------- input ----------
    async def send_audio(self, pcm16k: bytes) -> None:
        if self.closed:
            return
        if self.vad is not None:  # kein Erkennen von außen: selbst entscheiden, wann gesprochen wird
            for ev in self.vad.feed(pcm16k):
                if ev == "start":
                    await self.activity_start()
                elif ev == "end":
                    await self.activity_end()
        if self._rec is not None:
            self._rec += pcm16k
            if len(self._rec) > MAX_UTTERANCE_S * IN_RATE * 2:
                await self._end_utterance()
            return
        self._pre.append(pcm16k)
        self._pre_bytes += len(pcm16k)
        while self._pre and self._pre_bytes - len(self._pre[0]) >= PREROLL_MS * IN_RATE * 2 // 1000:
            self._pre_bytes -= len(self._pre.popleft())

    async def activity_start(self) -> None:
        self._last_user = time.monotonic()
        if self._finalize and not self._finalize.done():  # weitergesprochen: derselbe Satz
            self._finalize.cancel()
            self._finalize = None
        if self._rec is None:
            self._rec = bytearray(b"".join(self._pre))
            self._pre.clear()
            self._pre_bytes = 0
        await self._interrupt()

    async def activity_end(self) -> None:
        self._last_user = self._speech_end = time.monotonic()
        if self._rec is None:
            return
        if self._finalize and not self._finalize.done():
            self._finalize.cancel()

        async def later():
            await asyncio.sleep(self.s.voice_pipeline_pause_ms / 1000)
            await self._end_utterance()
        self._finalize = self._spawn(later())

    def user_spoke(self) -> None:
        self._last_user = time.monotonic()

    async def say(self, text: str) -> None:
        """Getippter Text aus dem Browser."""
        self._note("user", text)
        await self._interrupt()
        await self._inbox.put(("user", text))

    async def _end_utterance(self, stt: asyncio.Task | None = None) -> None:
        """Satz zu Ende. stt: Erkennung, die schon läuft (schnelle Kette: gleichzeitig mit smart-turn gestartet)."""
        rec, self._rec = self._rec, None
        if rec is None or len(rec) < MIN_UTTERANCE_MS * IN_RATE * 2 // 1000:
            if stt:
                stt.cancel()
            await self._false_alarm()
            return
        await self._audio_q.put((bytes(rec), self._speech_end or time.monotonic(), time.monotonic(), stt))

    async def _interrupt(self) -> None:
        """Der Nutzer redet: Stella hört sofort auf (nur wenn sie gerade spricht oder antwortet)."""
        if not (self._in_turn or self._playing()):
            return
        self._gen += 1
        if self._turn_said.strip():
            self._cut = self._turn_said.strip()
        await self.sink.interrupted()

    async def _false_alarm(self) -> None:
        """Was Stella unterbrochen hat, war nur ein Geräusch: ihre Antwort gilt doch, sonst bliebe es still und die Leitung offen."""
        if self._rec is not None or not self._inbox.empty() or not self._audio_q.empty() or self._hung:
            return
        if self._in_turn:
            self._gen = self._turn_gen
        elif self._late:
            (who, before, ok, hangup), self._late, self._unheard = self._late, None, ""
            self._turn_said = ""
            await self._speak_held(self._gen)
            said, self._turn_said = self._turn_said, ""
            self._after(who, before + said, ok, hangup)

    async def _speak_held(self, gen: int) -> None:
        held, self._held = self._held, []
        for sentence in held:
            await self._speak(sentence, gen)

    def _playing(self) -> bool:
        try:
            return float(getattr(self.sink, "play_end", 0.0) or 0.0) > time.monotonic()
        except (TypeError, ValueError):
            return False

    # ---------- Erkennung ----------
    async def _stt_worker(self) -> None:
        while not self.closed:
            pcm, spoke_end, t0, early = await self._audio_q.get()
            try:
                text = await (early or speech.transcribe(self.s, str(self.engine.get("stt")), pcm, transport=self._stt_transport))
                self._stt_errors = 0
            except Exception as e:  # noqa: BLE001
                log.warning("Erkennung fehlgeschlagen: %s", e)
                self._stt_errors += 1
                if self._stt_errors in (1, 5):  # einmal sagen, nicht bei jedem Satz
                    await self._inbox.put(("system", "Die Spracherkennung hatte gerade einen Fehler, der Nutzer wurde nicht verstanden. "
                                                     "Sag ihm das in einem kurzen Satz und bitte ihn, es nochmal zu sagen."))
                continue
            log.info("voice stt ms=%d chars=%d", (time.monotonic() - t0) * 1000, len(text))
            if not text:
                await self._false_alarm()
                continue
            self._heard = {"spoke_end": spoke_end, "closed": t0, "text_at": time.monotonic()}
            self._note("user", text)
            await self.sink.text("user", text)
            await self._inbox.put(("user", text))

    # ---------- Claude ----------
    async def _turn_worker(self) -> None:
        while not self.closed:
            who, text = await self._inbox.get()
            if who == "user":  # was inzwischen noch gesagt wurde, kommt mit in denselben Zug
                more = []
                while not self._inbox.empty() and self._inbox._queue[0][0] == "user":  # type: ignore[attr-defined]
                    more.append(self._inbox.get_nowait()[1])
                text = " ".join([text, *more])
                if self._cut:
                    text = f"[System: Du wurdest unterbrochen, gesagt hattest du bis dahin nur: „{self._cut[-300:]}“]\n{text}"
                    self._cut = ""
                if self._unheard:
                    text, before = (f"[System: Er hat weitergeredet, bevor du antworten konntest, deine letzte Antwort hat er nicht gehört. Davor sagte er: "
                                    f"„{self._unheard[-500:]}“. Beides gehört zusammen, antworte auf das Ganze und wiederhole keine schon erledigte Aktion.]\n{text}"), f"{self._unheard} {text}"
                else:
                    before = text
                self._unheard, self._said_by_user = "", before
            else:
                text = SYSTEM + text
            try:
                await self._turn(who, text)
            except Exception as e:  # noqa: BLE001
                log.warning("Zug fehlgeschlagen: %s", e)
                self._in_turn = False
                await self._speak("Da ist gerade etwas schiefgelaufen. Sag es bitte nochmal.", self._gen)

    async def _turn(self, who: str, text: str) -> None:
        gen = self._turn_gen = self._gen
        self._in_turn = True
        self._turn_said = ""
        self._held, self._late = [], None
        buf, hangup, ok, error, asked_ida = "", "", True, "", False
        t0, first = time.monotonic(), None
        heard, self._heard = (self._heard if who == "user" else {}), {}
        self._first_audio, self._tts_ms = 0.0, 0
        self._filler_said = False
        async for ev in self.brain.turn(text, "user" if who == "user" else "system", alive=lambda: gen == self._gen and not self.closed):
            t = ev.get("t")
            if t == "text":
                first = first or time.monotonic() - t0
                buf += str(ev.get("text") or "")
                done, buf = speech.split_sentences(buf)
                for sentence in done:
                    await self._speak(sentence, gen)
            elif t == "tool":
                name = str(ev.get("name") or "")
                await self.sink.tool(name, bool(ev.get("running")))
                if ev.get("running") and not buf.strip():
                    await self._filler(name, gen)
                if not ev.get("running") and name == "ida_fragen":  # erst jetzt läuft der Auftrag bei IDA – vorher hieße es „nichts offen“
                    asked_ida = True
                    self._ida_pending()
            elif t == "music":
                await live.send_music(self.sink, ev)
            elif t == "note":  # z. B. die Frage an Ida, damit sie in der Mitschrift steht
                self._note(str(ev.get("who") or "stella"), str(ev.get("text") or ""))
                await self.sink.text(str(ev.get("who") or "stella"), str(ev.get("text") or ""))
            elif t == "done":
                ok, error, hangup = bool(ev.get("ok")), str(ev.get("error") or ""), str(ev.get("hangup") or "")
        if buf.strip():
            await self._speak(buf, gen)
        if gen == self._gen:
            await self._speak_held(gen)
        log.info("voice turn first_text_ms=%s total_ms=%d ok=%s", int(first * 1000) if first else "-", (time.monotonic() - t0) * 1000, ok)
        said, self._turn_said = self._turn_said, ""
        self._in_turn = False
        if heard:
            await self._send_timing(heard, t0, first)
        self.first_turn_done.set()
        if not ok and not said.strip() and gen == self._gen:
            log.warning("Claude: %s", error)
            await self._speak("Ich komme gerade nicht an mein Gehirn. Versuch es gleich nochmal.", gen)
            said = "?"  # Leitung bleibt offen, er soll es nochmal sagen können
        if asked_ida and self.oneshot:  # Idas Antwort soll noch aus dem Lautsprecher kommen, danach wird aufgelegt
            hangup = ""
        if gen == self._gen:
            self._after(who, said, ok, hangup)
            return
        # Er redet weiter: nicht mitten in seinem Satz auflegen. Was er jetzt sagt, entscheidet (oder _false_alarm, wenn es nur ein Geräusch war).
        self._late = (who, said, ok, hangup)
        if who == "user" and not said.strip():
            self._unheard = self._said_by_user

    def _after(self, who: str, said: str, ok: bool, hangup: str) -> None:
        """Zug zu Ende: auflegen oder offen bleiben?"""
        if hangup:
            self._hang_up(hangup)
        elif self.oneshot and ok and who in ("user", "ida") and not live.asks_back(said) and not (self._ida_waiting and not self._ida_waiting.done()):
            self._hang_up("Befehl erledigt.")  # auch ohne ein Wort: bei Licht & Co. sagt sie nichts
        elif self.farewell_hangup and live.FAREWELL.search(said):
            self._spawn(self._farewell(time.monotonic()))

    async def _speak(self, text: str, gen: int) -> None:
        text = speech.speakable(text)
        if not text or self.closed:
            return
        if gen != self._gen:
            self._held.append(text)
            return
        if self._held:  # vor einem Geräusch zurückgehalten: zuerst
            await self._speak_held(gen)
        t_tts = time.monotonic()
        try:
            pcm = await speech.synthesize(self.s, text, self.voice, self.speed, transport=self._tts_transport)
        except Exception as e:  # noqa: BLE001 – dann wenigstens als Text
            log.warning("Sprachausgabe fehlgeschlagen: %s", e)
            pcm = b""
        if self.closed:
            return
        if gen != self._gen:
            self._held.append(text)
            return
        if pcm:
            self.heard_audio = True
            if not self._first_audio:
                self._first_audio, self._tts_ms = time.monotonic(), int((time.monotonic() - t_tts) * 1000)
            await self.sink.audio(pcm, speech.OUT_RATE)
        self._turn_said += text + " "
        self._note("stella", text + " ")
        await self.sink.text("stella", text + " ")

    async def _send_timing(self, heard: dict, t0: float, first: float | None) -> None:
        """Wie lange jeder Schritt gedauert hat, gemessen ab dem Ende deines Satzes (für die Website des Lautsprechers)."""
        def ms(a: float, b: float) -> int:
            return max(0, int((b - a) * 1000))
        end = time.monotonic()
        data = {"pause_ms": ms(heard["spoke_end"], heard["closed"]), "stt_ms": ms(heard["closed"], heard["text_at"]),
                "wait_ms": ms(heard["text_at"], t0), "think_ms": int(first * 1000) if first else ms(t0, end), "tts_ms": self._tts_ms,
                "first_ms": ms(heard["spoke_end"], self._first_audio) if self._first_audio else 0, "total_ms": ms(heard["spoke_end"], end)}
        log.info("voice timing %s", data)
        send = getattr(self.sink, "timing", None)
        if send:
            try:
                await send(data)
            except Exception:  # noqa: BLE001
                pass

    # ---------- Ida im Hintergrund ----------
    def _ida_pending(self) -> None:
        self._ida_again = True
        if not (self._ida_waiting and not self._ida_waiting.done()):
            self._ida_waiting = self._spawn(self._await_ida())
            if self.quiet:
                self._spawn(self._keep_line(self._ida_waiting))

    async def _keep_line(self, waiting: asyncio.Task) -> None:
        """Der Lautsprecher legt nach ein paar Sekunden Stille selbst auf: bis Idas Antwort zu hören ist, ab und zu ein Lebenszeichen.
        Dauert es länger, endet das Gespräch, und ihre Antwort kommt als Nachricht."""
        end = time.monotonic() + ONESHOT_IDA_S
        while not self.closed and not self._hung and (not waiting.done() or self._in_turn or not self._inbox.empty()):
            if time.monotonic() > end and not (self._in_turn or not self._inbox.empty()):
                if self.oneshot:
                    self._hang_up("Ida arbeitet noch daran, die Antwort kommt als Nachricht.")
                return
            await self.sink.tool("ida_fragen", True)
            await asyncio.sleep(KEEP_LINE_S)

    async def _await_ida(self) -> None:
        misses = 0
        for _ in range(45):  # höchstens rund 15 Minuten
            if self.closed or self._hung:
                return
            self._ida_again = False
            try:
                r = await self.ida.tool(self.call_id, "ida_warten", {})
            except Exception:  # noqa: BLE001
                r = {"error": "nicht erreichbar"}
            if "answer" in r:
                misses = 0
                answer = str(r.get("answer") or "")
                self._note("ida", answer)
                await self.sink.text("ida", answer)
                await self._quiet()
                await self._inbox.put(("ida", live.LiveSession._ida_turn(self, answer, bool(r.get("ok")))))  # type: ignore[arg-type]
            elif r.get("gone"):
                if not self._ida_again:
                    return
            elif "error" in r:
                misses += 1
                if misses >= 3:
                    return
                await asyncio.sleep(3)

    async def _quiet(self) -> None:
        """Idas Antwort erst in einer Pause: Stella fertig, der Nutzer still (höchstens 45 s warten)."""
        start = time.monotonic()
        while not self.closed and time.monotonic() - start < live.QUIET_HARD_S:
            now = time.monotonic()
            if (not self._in_turn and not self._playing() and self._rec is None and self._inbox.empty()
                    and now - self._last_user >= live.USER_QUIET_S):
                return
            await asyncio.sleep(0.1)

    # ---------- Ende ----------
    async def _farewell(self, since: float) -> None:
        """Tschüss gesagt, aber nicht aufgelegt: auflegen, wenn danach niemand mehr etwas sagt."""
        while self._playing() and not self.closed:
            await asyncio.sleep(0.1)
        await asyncio.sleep(1.5)
        if self._last_user <= since and self._rec is None and not self._in_turn and not (self._ida_waiting and not self._ida_waiting.done()):
            self._hang_up("Nach der Verabschiedung beendet.")

    def _hang_up(self, outcome: str) -> None:
        if self._hung:
            return
        self._hung = True
        self.outcome = self.outcome or outcome
        self.sink.hang_up(self.outcome)

    def _note(self, who: str, text: str) -> None:
        if self.transcript and self.transcript[-1]["who"] == who:
            self.transcript[-1]["text"] += text
        else:
            self.transcript.append({"who": who, "text": text})

    def history(self) -> list[dict]:
        return live.LiveSession.history(self)  # type: ignore[arg-type]

    def _spawn(self, coro) -> asyncio.Task:
        t = asyncio.create_task(coro)
        self._tasks.add(t)
        t.add_done_callback(self._tasks.discard)
        return t

    async def run(self) -> None:
        await self._done.wait()

    async def close(self) -> None:
        if self.closed:
            return
        self.closed = True
        self.first_turn_done.set()
        for t in list(self._tasks):
            t.cancel()
        self._done.set()
        await self.brain.close()


class ClaudeBrain:
    """Claude in IDA (voice_brain): ein offener Prozess pro Gespräch mit allen Tools."""
    def __init__(self, ida: Ida, call_id: str):
        self.ida, self.call_id = ida, call_id

    async def open(self, instructions: str, warm: bool = False) -> dict:
        return await self.ida.brain_open(self.call_id, instructions, warm=warm)

    async def turn(self, text: str, who: str, alive=None):
        async for ev in self.ida.brain_turn(self.call_id, text, who):
            yield ev

    async def close(self) -> None:
        await self.ida.brain_close(self.call_id)


# Floskeln: kommen sofort, wenn Claude ein Werkzeug startet und noch nichts gesagt hat (Feedback, während im Hintergrund geschaltet wird)
FILLERS = {
    "do": ("Mach ich.", "Okay, mach ich.", "Sofort.", "Klar.", "Alles klar.", "Geht klar.", "Wird gemacht.", "Okay.",
           "Kommt sofort.", "Bin dran.", "Erledige ich.", "Na klar.", "Gerne.", "Läuft.", "Kein Ding."),
    "wait": ("Moment.", "Einen Moment.", "Ich schau mal.", "Sekunde.", "Kurz warten.", "Ich schau kurz nach.", "Mal sehen.",
             "Augenblick.", "Lass mich kurz schauen.", "Ich guck mal.", "Gleich.", "Einen Augenblick.", "Hm, Moment.",
             "Ich seh mal nach.", "Bin gleich so weit."),
}
_last_filler: dict[str, str] = {}  # zuletzt gesagte Floskel je Art – nie zweimal hintereinander dieselbe


def pick_filler(kind: str) -> str:
    choices = [t for t in FILLERS[kind] if t != _last_filler.get(kind)] or list(FILLERS[kind])
    _last_filler[kind] = text = random.choice(choices)
    return text
# Floskeln immer in einer besseren Stimme als die Antworten (die nehmen eine schnelle, einfache Stimme). Einmal erzeugt,
# liegen sie unter data_dir/voice/fillers und werden danach nur noch abgespielt – auch nach einem Neustart.
FILLER_VOICE = "de_DE-kerstin-medium"
_filler_pcm: dict[tuple[str, float, str], bytes] = {}  # (Stimme, Tempo, Text) -> PCM, einmal erzeugt


def filler_kind(tool: str) -> str:
    return "do" if tool.startswith(("homeassistant_", "musik_")) else "wait"


def _filler_file(settings, key: tuple[str, float, str]):
    base = getattr(settings, "data_dir", None)
    if base is None:
        return None
    name = hashlib.sha256(repr(key).encode()).hexdigest()[:24]
    return base / "voice" / "fillers" / f"{name}.pcm"


async def filler_audio(settings, voice: str, speed: float, text: str, transport=None) -> bytes:
    key = (voice, speed, text)
    if key in _filler_pcm:
        return _filler_pcm[key]
    path = _filler_file(settings, key)
    try:
        pcm = path.read_bytes() if path else b""
    except OSError:
        pcm = b""
    if not pcm:
        pcm = await speech.synthesize(settings, text, voice, speed, transport=transport, hq=True)
    if path and not path.exists():
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            tmp = path.with_suffix(".tmp")
            tmp.write_bytes(pcm)
            tmp.replace(path)
        except OSError as e:  # dann eben nur im Speicher
            log.warning("Floskel %r nicht gespeichert: %s", text, e)
    _filler_pcm[key] = pcm
    return pcm


def make_session(settings, info: dict, *, ida: Ida, call_id: str, instructions: str, tools: list[dict], sink, kickoff: str,
                 client_vad: bool, connect=None, voice: str | None = None, farewell_hangup: bool = True, oneshot: bool = False):
    """Gemini Live, die eigene Kette (Claude) oder die schnelle Kette (Workers AI) – je nach Einstellungen → Stella (info["engine"] von IDA)."""
    engine = info.get("engine") or {}
    if engine.get("engine") == "fast" and not info.get("offline"):
        from .fast import make_fast
        return make_fast(settings, info, ida=ida, call_id=call_id, instructions=instructions, tools=tools, sink=sink, kickoff=kickoff,
                         client_vad=client_vad, farewell_hangup=farewell_hangup, oneshot=oneshot)
    if engine.get("engine") == "pipeline" and not info.get("offline"):
        return PipelineSession(settings, instructions=instructions, ida=ida, call_id=call_id, engine=engine, sink=sink, kickoff=kickoff,
                               client_vad=client_vad, farewell_hangup=farewell_hangup, oneshot=oneshot)
    return live.LiveSession(settings, instructions=instructions, tools=tools, run_tool=lambda n, a: ida.tool(call_id, n, a), sink=sink,
                            kickoff=kickoff, client_vad=client_vad, farewell_hangup=farewell_hangup, connect=connect, voice=voice,
                            oneshot=oneshot)
