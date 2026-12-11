"""Stellas eigene Kette: Cloudflare (Erkennung) -> Claude in IDA (Gehirn mit Tools) -> Piper (Sprachausgabe)."""
import asyncio
import base64
import json

import httpx
import pytest

from .conftest import wait

API = "/api/v1"
SECRET = {"x-voice-secret": "test-voice-secret-123456"}


# ---------------- Einzelteile ----------------
def test_sentences_are_cut_where_one_ends():
    from app.voice.speech import split_sentences
    done, rest = split_sentences("Sehr wohl. Der Termin ist am 3. Mai um acht. Und dann")
    assert done == ["Sehr wohl.", "Der Termin ist am 3. Mai um acht."] and rest == "Und dann"
    assert split_sentences("Das ist z. B. gut! Ja? ") == (["Das ist z. B. gut!", "Ja?"], "")
    assert split_sentences("noch kein Ende") == ([], "noch kein Ende")


def test_heard_text_is_cleaned():
    from app.voice.speech import clean_heard, speakable
    assert clean_heard("  Hallo   Stella ") == "Hallo Stella"
    assert clean_heard("Untertitel der Amara.org-Community") == ""
    assert clean_heard("...") == ""
    assert speakable("**Termin** steht 🎉 siehe https://x.de [hier](https://y.de)") == "Termin steht siehe hier"


class S:
    cf_ai_account, cf_ai_token, piper_url = "acc1", "tok1", "http://piper"
    voice_pipeline_pause_ms = 50
    voice_vad_rms, voice_vad_min_speech_ms, voice_vad_silence_ms = 500, 60, 120



def test_transcribe_file_mit_woertern():
    """Ganze Sprachnachricht (IDA Chats): Whisper large-v3-turbo und Deepgram liefern Wörter mit Zeitpunkten → [[Start, Ende, Wort], …]."""
    from app.voice import speech

    def handler(req: httpx.Request):
        if "whisper-large" in req.url.path:
            return httpx.Response(200, json={"success": True, "result": {"text": " Hallo  Simon, wie gehts? ", "transcription_info": {"language": "de"},
                "segments": [{"start": 0, "end": 1.4, "words": [{"word": " Hallo", "start": 0, "end": 0.38}, {"word": " Simon,", "start": 0.38, "end": 0.761}]},
                             {"start": 1.4, "end": 2, "words": [{"word": " wie", "start": 1.4, "end": 1.6}, {"word": "kaputt"}, {"word": " gehts?", "start": 1.6, "end": 2}]}]}})
        return httpx.Response(200, json={"result": {"results": {"channels": [{"alternatives": [{"transcript": "licht an",
            "words": [{"word": "licht", "punctuated_word": "Licht", "start": 0.1, "end": 0.4}, {"word": "an", "punctuated_word": "an.", "start": 0.4, "end": 0.6}]}]}]}}})
    t = httpx.MockTransport(handler)
    text, lang, words = asyncio.run(speech.transcribe_file(S, "@cf/openai/whisper-large-v3-turbo", b"RIFF", transport=t))
    assert (text, lang) == ("Hallo Simon, wie gehts?", "de")
    assert words == [[0, 0.38, "Hallo"], [0.38, 0.76, "Simon,"], [1.4, 1.6, "wie"], [1.6, 2, "gehts?"]]
    assert asyncio.run(speech.transcribe_file(S, "@cf/deepgram/nova-3", b"RIFF", transport=t))[2] == [[0.1, 0.4, "Licht"], [0.4, 0.6, "an."]]
    assert speech.cf_words({"result": {"text": "ohne Wörter"}}) == []

def test_transcribe_with_cloudflare():
    from app.voice import speech
    seen = []

    def handler(req: httpx.Request):
        seen.append(req)
        if "whisper-large" in req.url.path:
            body = json.loads(req.content)
            assert body["language"] == "de" and base64.b64decode(body["audio"])[:4] == b"RIFF"
            return httpx.Response(200, json={"success": True, "result": {"text": " Wie spät ist es? "}})
        if "nova-3" in req.url.path:
            assert req.headers["content-type"] == "audio/wav" and req.url.params["language"] == "de"
            return httpx.Response(200, json={"result": {"results": {"channels": [{"alternatives": [{"transcript": "Licht an"}]}]}}})
        return httpx.Response(401, json={"success": False, "errors": [{"message": "Authentication error"}]})
    t = httpx.MockTransport(handler)
    pcm = b"\x00\x01" * 8000
    assert asyncio.run(speech.transcribe(S, "@cf/openai/whisper-large-v3-turbo", pcm, transport=t)) == "Wie spät ist es?"
    assert seen[0].url.path == "/client/v4/accounts/acc1/ai/run/@cf/openai/whisper-large-v3-turbo"
    assert seen[0].headers["authorization"] == "Bearer tok1"
    assert asyncio.run(speech.transcribe(S, "@cf/deepgram/nova-3", pcm, transport=t)) == "Licht an"
    with pytest.raises(speech.SpeechError, match="Authentication error"):
        asyncio.run(speech.transcribe(S, "@cf/openai/whisper", pcm, transport=t))

    class NoCf(S):
        cf_ai_token = ""
    with pytest.raises(speech.SpeechError, match="Cloudflare-Zugang fehlt"):
        asyncio.run(speech.transcribe(NoCf, "@cf/openai/whisper", pcm))


def test_transcribe_with_google():
    from app.voice import speech
    seen = []

    class G(S):
        google_stt_key, google_stt_model = "gkey", "latest_short"

    def handler(req: httpx.Request):
        seen.append(req)
        body = json.loads(req.content)
        assert req.headers["x-goog-api-key"] == "gkey"
        assert body["config"]["languageCode"] == "de-DE" and body["config"]["sampleRateHertz"] == 16000
        assert base64.b64decode(body["audio"]["content"]) == pcm
        return httpx.Response(200, json={"results": [{"alternatives": [{"transcript": "Mach das Licht"}]}, {"alternatives": [{"transcript": " an."}]}]})
    pcm = b"\x00\x01" * 8000
    assert asyncio.run(speech.transcribe(G, "google", pcm, transport=httpx.MockTransport(handler))) == "Mach das Licht an."
    assert seen[0].url.host == "speech.googleapis.com"
    assert asyncio.run(speech.transcribe(G, "google", pcm, transport=httpx.MockTransport(lambda r: httpx.Response(200, json={})))) == ""
    bad = httpx.MockTransport(lambda r: httpx.Response(403, json={"error": {"message": "API not enabled"}}))
    with pytest.raises(speech.SpeechError, match="API not enabled"):
        asyncio.run(speech.transcribe(G, "google", pcm, transport=bad))

    class NoKey(S):
        google_stt_key = ""
    with pytest.raises(speech.SpeechError, match="GOOGLE_STT_API_KEY"):
        asyncio.run(speech.transcribe(NoKey, "google", pcm))


def piper_transport(log=None):
    from app.voice.speech import wav_bytes

    def handler(req: httpx.Request):
        body = json.loads(req.content)
        if log is not None:
            log.append(body)
        return httpx.Response(200, content=wav_bytes(b"\x10\x00" * 2205, 22050), headers={"content-type": "audio/wav"})
    return httpx.MockTransport(handler)


def test_synthesize_gives_24khz():
    from app.voice import speech
    log = []
    pcm = asyncio.run(speech.synthesize(S, "Hallo.", "de_DE-thorsten-high", 1.1, transport=piper_transport(log)))
    assert abs(len(pcm) - 2400 * 2) <= 4  # 0,1 s bei 24 kHz
    assert log == [{"text": "Hallo.", "voice": "de_DE-thorsten-high", "speed": 1.1}]


def test_synthesize_nvidia(monkeypatch):
    from app.voice import speech
    calls = []
    monkeypatch.setattr(speech, "_nvidia_call", lambda st, text, voice: calls.append((text, voice)) or b"\x10\x00" * 2205)
    pcm = asyncio.run(speech.synthesize(S, "Hallo.", "nvidia:Magpie-Multilingual.DE-DE.Aria", 1.0))
    assert calls == [("Hallo.", "Magpie-Multilingual.DE-DE.Aria")] and abs(len(pcm) - 2400 * 2) <= 8  # 22,05 → 24 kHz
    assert speech.voice_id({"tts": "nvidia", "nvidia_voice": "Magpie-Multilingual.DE-DE.Leo"}) == "nvidia:Magpie-Multilingual.DE-DE.Leo"
    assert speech.voice_id({"tts": "piper", "piper_voice": "de_DE-kerstin-low"}) == "de_DE-kerstin-low"
    assert speech.voice_id({}) == "de_DE-thorsten-high"


def test_nvidia_voice_setting(client):
    e = client.get(f"{API}/voice/settings").json()["engine"]
    assert e["tts"] == "piper" and e["nvidia_voice"] == "Magpie-Multilingual.DE-DE.Aria" and {t["id"] for t in e["tts_engines"]} == {"piper", "nvidia"}
    assert e["status"]["nvidia"] is False
    r = client.patch(f"{API}/voice/settings", json={"tts": "nvidia", "nvidia_voice": "Magpie-Multilingual.DE-DE.Leo"}).json()["engine"]
    assert r["tts"] == "nvidia" and r["nvidia_voice"] == "Magpie-Multilingual.DE-DE.Leo"
    assert client.patch(f"{API}/voice/settings", json={"nvidia_voice": "../etc"}).status_code == 400
    assert client.get(f"{API}/voice/nvidia/voices").status_code == 400  # ohne NVIDIA_API_KEY
    client.patch(f"{API}/voice/settings", json={"tts": "piper", "nvidia_voice": "Magpie-Multilingual.DE-DE.Aria"})


# ---------------- die Kette im voice-Container (Ersatz für IDA, Cloudflare und Piper) ----------------
class FakeIda:
    def __init__(self, answers):
        self.answers = answers  # Text -> Liste von Ereignissen
        self.turns, self.closed, self.tools = [], False, []

    async def brain_open(self, call_id, instructions, warm=False):
        assert "SPRACHAUSGABE" in instructions
        return {"ok": True, "model": "claude-haiku-5-5"}

    async def brain_turn(self, call_id, text, who="user"):
        self.turns.append((who, text))
        for key, evs in self.answers.items():
            if key in text:
                for ev in evs:
                    await asyncio.sleep(0.01)
                    yield ev
                return
        yield {"t": "text", "text": "Okay."}
        yield {"t": "done", "ok": True}

    async def brain_close(self, call_id):
        self.closed = True

    async def tool(self, call_id, name, args):
        self.tools.append(name)
        return {"gone": True}


class Sink:
    def __init__(self):
        self.chunks, self.texts, self.tools, self.hung, self.interrupts = [], [], [], None, 0
        self.play_end = 0.0

    async def audio(self, pcm, rate):
        assert rate == 24000
        self.chunks.append(len(pcm))

    async def interrupted(self):
        self.interrupts += 1

    async def text(self, who, piece):
        self.texts.append((who, piece))

    async def tool(self, name, running):
        self.tools.append((name, running))

    def hang_up(self, outcome):
        self.hung = outcome

    async def timing(self, data):
        self.timings = [*getattr(self, "timings", []), data]


def _session(ida, sink, heard, **kw):
    from app.voice.pipeline import PipelineSession

    def stt(req):
        return httpx.Response(200, json={"success": True, "result": {"text": heard.pop(0) if heard else ""}})
    return PipelineSession(S, instructions="Du bist Stella.", ida=ida, call_id="p1", sink=sink, kickoff="Begrüß ihn.", client_vad=True,
                           engine={"engine": "pipeline", "stt": "@cf/openai/whisper-large-v3-turbo", "llm": "claude-haiku-5-5",
                                   "piper_voice": "de_DE-thorsten-high", "piper_speed": 1.0},
                           stt_transport=httpx.MockTransport(stt), tts_transport=piper_transport(), **kw)


async def _until(cond, timeout=5):
    for _ in range(int(timeout / 0.02)):
        if cond():
            return
        await asyncio.sleep(0.02)
    raise AssertionError("timeout")


def test_pipeline_hears_thinks_and_speaks():
    async def go():
        ida = FakeIda({
            "Begrüß": [{"t": "text", "text": "Da bist"}, {"t": "text", "text": " du ja. Was"}, {"t": "text", "text": " gibt's?"}, {"t": "done", "ok": True}],
            "Termin": [{"t": "text", "text": "Moment."}, {"t": "tool", "name": "calendar_events", "running": True},
                       {"t": "tool", "name": "calendar_events", "running": False}, {"t": "text", "text": "Morgen um acht."}, {"t": "done", "ok": True}],
            "Tschüss": [{"t": "text", "text": "Bis bald!"}, {"t": "done", "ok": True, "hangup": "Erledigt."}],
        })
        sink = Sink()
        heard = ["Wann ist mein Termin?", "Tschüss"]
        s = _session(ida, sink, heard)
        await s.open()
        await s.kickoff()
        await _until(lambda: s.first_turn_done.is_set())
        assert [t for w, t in sink.texts if w == "stella"] == ["Da bist du ja. ", "Was gibt's? "]  # Satz für Satz gesprochen
        assert len(sink.chunks) == 2 and ida.turns[0] == ("system", "[System, nicht vorlesen] Begrüß ihn.")
        # ein Satz mit kurzer Pause in der Mitte bleibt ein Satz, kurzes Knacken zählt nicht
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 3200)
        await s.activity_end()
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 3200)
        await s.activity_end()
        await _until(lambda: ("user", "Wann ist mein Termin?") in sink.texts)
        await _until(lambda: any("acht" in t for _, t in sink.texts))
        assert ("calendar_events", True) in sink.tools and ("calendar_events", False) in sink.tools
        assert ida.turns[1] == ("user", "Wann ist mein Termin?") and len(heard) == 1  # einmal erkannt, nicht zweimal
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 160)  # 10 ms: kein Satz
        await s.activity_end()
        await asyncio.sleep(0.2)
        assert len(heard) == 1
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 8000)
        await s.activity_end()
        await _until(lambda: sink.hung)
        assert sink.hung == "Erledigt." and s.outcome == "Erledigt."
        assert [x["who"] for x in s.transcript] == ["stella", "user", "stella", "user", "stella"]
        await s.close()
        assert ida.closed
    asyncio.run(go())


def test_pipeline_oneshot_hangs_up_after_the_answer():
    """Zweiter Name am Lautsprecher: nach der Antwort auflegen, auch wenn das Modell auflegen vergisst."""
    async def go():
        ida = FakeIda({"Licht": [{"t": "tool", "name": "homeassistant_ausschalten", "running": True},
                                 {"t": "tool", "name": "homeassistant_ausschalten", "running": False},
                                 {"t": "text", "text": "Das Licht ist aus."}, {"t": "done", "ok": True}]})
        sink = Sink()
        s = _session(ida, sink, ["Mach das Licht wieder aus."], oneshot=True)
        await s.open()
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 8000)
        await s.activity_end()
        await _until(lambda: sink.hung)
        assert sink.hung == "Befehl erledigt." and ("stella", "Das Licht ist aus. ") in sink.texts
        t = sink.timings[0]  # Zeiten für die Website des Lautsprechers, ab dem Ende des Satzes
        assert set(t) == {"pause_ms", "stt_ms", "wait_ms", "think_ms", "tts_ms", "first_ms", "total_ms"}
        assert t["first_ms"] >= t["think_ms"] > 0 and t["total_ms"] >= t["first_ms"]
        await s.close()
    asyncio.run(go())


def test_pipeline_oneshot_stays_open_when_stella_asks():
    """Endet die Antwort mit einer Frage, legt der Befehls-Modus nicht auf."""
    async def go():
        ida = FakeIda({"Licht": [{"t": "text", "text": "Welches Licht meinst du?"}, {"t": "done", "ok": True}]})
        sink = Sink()
        s = _session(ida, sink, ["Mach das Licht aus."], oneshot=True)
        await s.open()
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 8000)
        await s.activity_end()
        await _until(lambda: sink.texts)
        await asyncio.sleep(0.3)
        assert not sink.hung
        await s.close()
    asyncio.run(go())


async def _say(s, n=8000):
    await s.activity_start()
    await s.send_audio(b"\x00\x01" * n)
    await s.activity_end()


class SlowIda(FakeIda):
    """Denkt nach, bis go gesetzt ist."""
    def __init__(self, answers):
        super().__init__(answers)
        self.go = asyncio.Event()

    async def brain_turn(self, call_id, text, who="user"):
        if not self.turns:
            self.turns.append((who, text))
            await self.go.wait()
            for ev in next(v for k, v in self.answers.items() if k in text):
                yield ev
            return
        async for ev in super().brain_turn(call_id, text, who):
            yield ev


def test_pipeline_oneshot_hangs_up_without_a_word():
    """„Licht an“: nur schalten, nichts sagen – und trotzdem auflegen."""
    async def go():
        ida = FakeIda({"Licht": [{"t": "tool", "name": "homeassistant_einschalten", "running": True},
                                 {"t": "tool", "name": "homeassistant_einschalten", "running": False}, {"t": "done", "ok": True}]})
        sink = Sink()
        s = _session(ida, sink, ["Licht an."], oneshot=True)
        s.quiet = True
        await s.open()
        await _say(s)
        await _until(lambda: sink.hung)
        assert not sink.chunks
        await s.close()
    asyncio.run(go())


@pytest.mark.parametrize("late", [False, True])
def test_pipeline_noise_does_not_swallow_the_answer(late):
    """Ein Geräusch, während Stella denkt: die Antwort kommt trotzdem, auch wenn sie mitten ins Geräusch fällt."""
    async def go():
        ida = SlowIda({"warm": [{"t": "text", "text": "Es sind 21 Grad."}, {"t": "done", "ok": True}]})
        sink = Sink()
        s = _session(ida, sink, ["Wie warm ist es?", ""], oneshot=True)
        await s.open()
        await _say(s)
        await _until(lambda: ida.turns)
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 8000)
        if late:
            ida.go.set()
            await _until(lambda: not s._in_turn)
            assert not sink.hung and not sink.chunks
        await s.activity_end()
        await asyncio.sleep(0.6)
        ida.go.set()
        await _until(lambda: sink.hung)
        assert [t for w, t in sink.texts if w == "stella"] == ["Es sind 21 Grad. "]
        await s.close()
    asyncio.run(go())


def test_pipeline_user_goes_on_while_stella_thinks():
    """Redet er weiter, wird nicht aufgelegt, und Stella bekommt beide Teile."""
    async def go():
        ida = SlowIda({"PC": [{"t": "text", "text": "An oder aus?"}, {"t": "done", "ok": True, "hangup": "Fertig."}],
                       "Rot": [{"t": "done", "ok": True, "hangup": "Licht rot."}]})
        sink = Sink()
        s = _session(ida, sink, ["Das PC-Licht", "soll Rot werden."], oneshot=True)
        await s.open()
        await _say(s)
        await _until(lambda: ida.turns)
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 8000)
        ida.go.set()
        await _until(lambda: not s._in_turn)
        assert not sink.hung
        ida.answers.pop("PC")
        await s.activity_end()
        await _until(lambda: sink.hung)
        assert sink.hung == "Licht rot." and "Das PC-Licht" in ida.turns[1][1] and ida.turns[1][1].endswith("soll Rot werden.") and not sink.chunks
        await s.close()
    asyncio.run(go())


def test_pipeline_oneshot_waits_for_ida(monkeypatch):
    """Nach ida_fragen bleibt die Leitung offen, Idas Antwort wird gesprochen, dann aufgelegt."""
    from types import SimpleNamespace
    monkeypatch.setattr("app.voice.pipeline.KEEP_LINE_S", 0.1)

    async def go():
        ida = FakeIda({"acht Uhr": [{"t": "text", "text": "Um acht."}, {"t": "done", "ok": True}],
                       "Schule": [{"t": "tool", "name": "ida_fragen", "running": True}, {"t": "tool", "name": "ida_fragen", "running": False},
                                  {"t": "done", "ok": True, "hangup": "An Ida gegeben."}]})

        async def tool(call_id, name, args):
            ida.tools.append(name)
            if len(ida.tools) > 1:
                return {"gone": True}
            await asyncio.sleep(0.4)
            return {"answer": "Um acht Uhr.", "ok": True}
        ida.tool = tool
        sink = Sink()
        slow = SimpleNamespace(pings=0)
        turn = ida.brain_turn

        async def brain_turn(call_id, text, who="user"):
            if "geantwortet" in text:
                n = len(sink.tools)
                await asyncio.sleep(0.5)
                slow.pings = len(sink.tools) - n
            async for ev in turn(call_id, text, who):
                yield ev
        ida.brain_turn = brain_turn
        s = _session(ida, sink, ["Wann ist Schule?"], oneshot=True)
        s.quiet = True
        await s.open()
        await _say(s)
        await _until(lambda: ida.tools)
        await asyncio.sleep(0.2)
        assert not sink.hung and sink.tools.count(("ida_fragen", True)) >= 2
        await _until(lambda: sink.hung, 10)
        assert ("stella", "Um acht. ") in sink.texts
        assert slow.pings  # auch während Stella über Idas Antwort nachdenkt, bleibt die Leitung wach
        await s.close()
    asyncio.run(go())


def test_light_colour_goes_straight_to_home_assistant():
    from app.services import voice_bridge as vb
    assert vb.light_args({"entity_id": "light.pc_licht", "farbe": "#00ff00", "helligkeit": 150}) == {
        "domain": "light", "dienst": "turn_on", "entity_id": "light.pc_licht", "daten": {"rgb_color": [0, 255, 0], "brightness_pct": 100}}
    assert vb.light_args({"entity_id": "light.x", "kelvin": 2700})["daten"] == {"color_temp_kelvin": 2700}
    assert "Farbe" in vb.light_can({"attributes": {"supported_color_modes": ["color_temp", "hs"]}})
    assert vb.light_can({"attributes": {"supported_color_modes": ["onoff"]}}) == "" == vb.light_can({"attributes": None})
    assert vb.light_args({"entity_id": "lock.haustuer"}) is None and vb.light_args({"entity_id": "light.x", "farbe": "grün"}) is None

    async def go(monkey):
        sess = vb.Session(call_id="wl", agent_id="stella", owner=True, direction="web", number="", purpose="", speaker={"device": "x"})
        sess.token, sess.fast = "t", True
        sess.tools["homeassistant_dienst_aufrufen"] = vb.Tool(name="homeassistant_dienst_aufrufen", bare="homeassistant_dienst_aufrufen", description="", schema={})
        calls = []

        async def run(_s, t, args):
            calls.append((t.bare, args["domain"], args["dienst"]))
            return {"result": "ok"}
        monkey.setattr(vb, "_run", run)
        monkey.setitem(vb._sessions, "wl", sess)
        out = await vb.call_tool("wl", "licht_einstellen", {"entity_id": "light.x", "farbe": "#FF0000"})
        assert calls == [("homeassistant_dienst_aufrufen", "light", "turn_on")] and out == {"result": "ok"}
        assert "error" in await vb.call_tool("wl", "licht_einstellen", {"entity_id": "lock.x"}) and len(calls) == 1
        sess.fast = False  # sonst gibt es das Tool nicht
        assert "error" in await vb.call_tool("wl", "licht_einstellen", {"entity_id": "light.x"}) and len(calls) == 1
    with pytest.MonkeyPatch.context() as m:
        asyncio.run(go(m))


def test_speaker_is_silent_after_switching():
    from types import SimpleNamespace
    from app.services import voice_bridge as vb
    from app.services.voice_brain import Hush

    def say(user, *steps, speaker=True):
        """steps: Text, oder (Tool, Ergebnis) wie im echten Zug"""
        sess = SimpleNamespace(speaker={"device": "x"} if speaker else None, deeds=["reden"], hangup="")
        h, out = Hush(sess, user), ""
        for x in steps:
            if isinstance(x, str):
                out += h.text(x)
                continue
            out += h.tool(x[0])
            if x[0] == "auflegen":
                sess.hangup = "x"
            else:
                sess.deeds.append(x[1])
        return out + h.rest()
    on, off, ida, read = ("homeassistant_einschalten", "still"), ("auflegen", ""), ("ida_fragen", "ida"), ("homeassistant_zustand_lesen", "reden")
    assert say("Mach das Licht an.", on, "Licht ", "ist an.", off) == ""
    assert say("Mach das Licht an.", "Das Licht geht gleich an.", on, off, "Licht ist an.") == ""
    assert say("Mach das Licht an.", on, "Licht ist an.", speaker=False) == "Licht ist an."
    assert say("Mach das Licht an.", ("homeassistant_einschalten", "reden"), "Das ging nicht.") == "Das ging nicht."
    assert say("Mach das Licht an.", on, "Welches ", "Licht?") == "Welches Licht?"
    assert say("Licht an und wie spät ist es?", on, "Acht Uhr.") == "Acht Uhr."
    assert say("Spiel mal was Ruhiges.", ("musik_spielen", "still"), "Läuft.") == ""
    assert say("Wann ist Schule?", "Einen Moment.", ida, "Ida ist dran.") == ""
    assert say("Wie warm ist es?", "Moment.", read, "21 Grad.", off, "21 Grad.") == "21 Grad."
    assert say("Hauptstadt von Australien?", "Canberra.", off, "Canberra.") == "Canberra."
    # auflegen VOR dem Satz: der ganze Satz kommt durch, nicht nur das erste Stück („Er“)
    assert say("Termine morgen.", ("calendar_events", "reden"), off, "Das ", "ist nur Sport.") == "Das ist nur Sport."
    # erst nachschauen, welche Lampe, dann schalten: still
    look = ("homeassistant_zustaende_liste", "lesen")
    assert say("Mach mein Licht aus.", look, ("homeassistant_ausschalten", "still"), off, "Er", "ledigt.") == ""
    assert say("Wie warm ist es?", ("homeassistant_zustand_lesen", "lesen"), "21 Grad.") == "21 Grad."
    assert say("Hallo", "Hi.") == "Hi." and say("Erzähl was.", "x" * 130, "y") == "x" * 130 + "y"
    assert vb.deed("homeassistant_einschalten", {"result": "[]"}) == "still" and vb.deed("homeassistant_einschalten", {"error": "x"}) == "reden"
    assert vb.deed("homeassistant_zustand_lesen", {"result": "on"}) == "lesen" and vb.deed("calendar_events", {}) == "reden"
    assert vb.deed("musik_spielen", {"result": "Nichts gefunden"}) == "reden" and vb.deed("ida_fragen", {"result": "…nicht…"}) == "ida"


def test_asks_back():
    from app.voice.live import asks_back
    assert asks_back("Welches Licht meinst du?") and asks_back("Soll ich das machen? ") and asks_back("Wirklich „aus“?\"")
    assert not asks_back("Licht ist aus.") and not asks_back("") and not asks_back("Wie bitte? Ich mache es.")


def test_pipeline_barge_in_stops_stella():
    async def go():
        gate = asyncio.Event()

        class SlowIda(FakeIda):
            async def brain_turn(self, call_id, text, who="user"):
                self.turns.append((who, text))
                if "erzähl" in text:
                    yield {"t": "text", "text": "Es war einmal ein Satz. "}
                    await gate.wait()
                    yield {"t": "text", "text": "Und noch einer, den keiner hören soll. "}
                    yield {"t": "done", "ok": True}
                else:
                    yield {"t": "text", "text": "Klar."}
                    yield {"t": "done", "ok": True}
        ida = SlowIda({})
        sink = Sink()
        s = _session(ida, sink, ["erzähl was", "Stopp, andere Frage"])
        await s.open()
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 8000)
        await s.activity_end()
        await _until(lambda: any("einmal" in t for _, t in sink.texts))
        await s.activity_start()  # der Nutzer redet dazwischen
        assert sink.interrupts == 1
        await s.send_audio(b"\x00\x01" * 8000)
        await s.activity_end()
        gate.set()
        await _until(lambda: len(ida.turns) == 2)
        await _until(lambda: any("Klar" in t for _, t in sink.texts))
        assert not any("keiner" in t for _, t in sink.texts)  # der Rest der alten Antwort wird nicht gesprochen
        assert "unterbrochen" in ida.turns[1][1] and "Es war einmal ein Satz." in ida.turns[1][1] and "Stopp, andere Frage" in ida.turns[1][1]
        await s.close()
    asyncio.run(go())


def test_pipeline_needs_cloudflare_and_piper():
    from app.voice import speech

    class NoCf(S):
        cf_ai_account = ""
    from app.voice.pipeline import PipelineSession
    s = PipelineSession(NoCf, instructions="", ida=FakeIda({}), call_id="x", engine={}, sink=Sink(), kickoff="", client_vad=True)
    with pytest.raises(speech.SpeechError, match="Cloudflare"):
        asyncio.run(s.open())

    class NoGoogle(S):
        google_stt_key = ""
    s = PipelineSession(NoGoogle, instructions="", ida=FakeIda({}), call_id="x", engine={"stt": "google"}, sink=Sink(), kickoff="", client_vad=True)
    with pytest.raises(speech.SpeechError, match="GOOGLE_STT_API_KEY"):
        asyncio.run(s.open())


def test_make_session_picks_the_engine():
    from app.voice.live import LiveSession
    from app.voice.pipeline import PipelineSession, make_session
    kw = dict(ida=FakeIda({}), call_id="x", instructions="", tools=[], sink=Sink(), kickoff="", client_vad=True)
    assert isinstance(make_session(S, {"engine": {"engine": "pipeline"}}, **kw), PipelineSession)
    assert isinstance(make_session(S, {"engine": {"engine": "gemini"}}, **kw), LiveSession)
    assert isinstance(make_session(S, {"engine": {"engine": "pipeline"}, "offline": True}, **kw), LiveSession)  # ohne IDA kein Gehirn


# ---------------- IDA: Einstellungen, Gehirn und Tools ----------------
def test_engine_settings(client):
    d = client.get(f"{API}/voice/settings").json()
    e = d["engine"]
    assert e["engine"] == "gemini" and e["llm"] == "claude-haiku-5-5" and e["stt"] == "@cf/openai/whisper-large-v3-turbo"
    assert e["piper_voice"] == "de_DE-thorsten-high" and {m["id"] for m in e["engines"]} == {"gemini", "pipeline", "fast"}
    assert e["fast_llm"] == "claude" and len(e["fast_llms"]) >= 2  # Standard: Claude wie die eigene Kette
    assert any(m["id"] == "claude-sonnet-5-5" for m in e["llm_models"]) and e["status"]["cloudflare"] is False and e["status"]["piper"] is False and "google" in e["status"]
    r = client.patch(f"{API}/voice/settings", json={"engine": "pipeline", "llm": "claude-sonnet-5-5", "stt": "@cf/deepgram/nova-3",
                                                    "piper_voice": "de_DE-kerstin-low", "piper_speed": 1.2}).json()
    assert r["engine"]["engine"] == "pipeline" and r["engine"]["llm"] == "claude-sonnet-5-5" and r["engine"]["piper_speed"] == 1.2
    for bad in ({"engine": "x"}, {"fast_llm": "@cf/foo"}, {"llm": "agy:gemini-3-pro"}, {"llm": "gpt-9"}, {"stt": "@cf/foo"}, {"piper_voice": "../etc"}):
        assert client.patch(f"{API}/voice/settings", json=bad).status_code == 400, bad
    assert client.patch(f"{API}/voice/settings", json={"voice": "Kore"}).json()["voice"] == "Kore"  # Gemini-Stimme wie bisher
    assert client.get(f"{API}/voice/settings").json()["engine"]["stt"] == "@cf/deepgram/nova-3"
    client.patch(f"{API}/voice/settings", json={"engine": "gemini", "llm": "claude-haiku-5-5", "stt": "@cf/openai/whisper-large-v3-turbo",
                                                "piper_voice": "de_DE-thorsten-high", "piper_speed": 1.0, "voice": "Aoede"})


def test_brain_with_tools_and_hang_up(client):
    client.patch(f"{API}/voice/settings", json={"engine": "pipeline"})
    try:
        start = client.post(f"{API}/voice/internal/start", headers=SECRET, json={"call_id": "pbrain1", "direction": "web", "owner": True}).json()
        assert start["engine"]["engine"] == "pipeline"
        assert client.post(f"{API}/voice/internal/brain/open", json={"call_id": "pbrain1"}).status_code == 403
        o = client.post(f"{API}/voice/internal/brain/open", headers=SECRET, json={"call_id": "pbrain1", "instructions": "Du bist Stella."}).json()
        assert o["ok"] and o["model"] == "claude-haiku-5-5"

        def turn(text, who="user"):
            with client.stream("POST", f"{API}/voice/internal/brain/turn", headers=SECRET, json={"call_id": "pbrain1", "text": text, "who": who}) as r:
                return [json.loads(line) for line in r.iter_lines() if line]
        evs = turn("Hallo Stella")
        text = "".join(e["text"] for e in evs if e["t"] == "text")
        assert text == "Verstanden: Hallo Stella. Noch ein Satz am 3. Mai." and evs[-1] == {"t": "done", "ok": True}
        tools = "".join(e["text"] for e in turn("TOOLS") if e["t"] == "text")
        assert tools.startswith("Tools: auflegen,") and "ida_fragen" in tools and "memory_save" in tools
        evs = turn("AUFLEGEN")  # derselbe Prozess, dritter Zug
        assert {"t": "tool", "name": "auflegen", "running": True} in evs and evs[-1] == {"t": "done", "ok": True, "hangup": "Alles erledigt."}
        from app.services import voice_bridge
        assert [x["who"] for x in voice_bridge._sessions["pbrain1"].talk] == ["user", "stella"] * 3
        # MCP-Schlüssel gilt nur fürs laufende Gespräch
        token = voice_bridge._sessions["pbrain1"].brain_token
        assert client.post(f"/mcp/voice/{token}", json={"jsonrpc": "2.0", "id": 1, "method": "ping"}).json()["result"] == {}
        assert client.post("/mcp/voice/falsch", json={"jsonrpc": "2.0", "id": 1, "method": "ping"}).status_code == 404
        client.post(f"{API}/voice/internal/finish", headers=SECRET, json={"call_id": "pbrain1", "transcript": []})
        assert client.post(f"/mcp/voice/{token}", json={"jsonrpc": "2.0", "id": 1, "method": "ping"}).status_code == 404
        from app.services import voice_brain
        assert "pbrain1" not in voice_brain._brains
        evs = turn("Noch da?")
        assert evs[-1]["t"] == "done" and evs[-1]["ok"] is False
    finally:
        client.patch(f"{API}/voice/settings", json={"engine": "gemini"})


def test_brain_warm_up_stays_hidden(client):
    """Zweiter Name: gleich nach dem Start ein Probe-Zug – der echte Satz kommt danach, ohne Reste der Probe."""
    client.patch(f"{API}/voice/settings", json={"engine": "pipeline"})
    try:
        client.post(f"{API}/voice/internal/start", headers=SECRET, json={"call_id": "pwarm1", "direction": "web", "owner": True})
        assert client.post(f"{API}/voice/internal/brain/open", headers=SECRET, json={"call_id": "pwarm1", "instructions": "Du bist Nina.", "warm": True}).json()["ok"]
        from app.services import voice_brain, voice_bridge
        assert voice_brain._brains["pwarm1"].warm is not None
        with client.stream("POST", f"{API}/voice/internal/brain/turn", headers=SECRET, json={"call_id": "pwarm1", "text": "Hallo Stella"}) as r:
            evs = [json.loads(line) for line in r.iter_lines() if line]
        assert "".join(e["text"] for e in evs if e["t"] == "text") == "Verstanden: Hallo Stella. Noch ein Satz am 3. Mai." and evs[-1] == {"t": "done", "ok": True}
        assert voice_brain._brains["pwarm1"].warm.done()
        assert [x["who"] for x in voice_bridge._sessions["pwarm1"].talk] == ["user", "stella"]
        client.post(f"{API}/voice/internal/finish", headers=SECRET, json={"call_id": "pwarm1", "transcript": []})
    finally:
        client.patch(f"{API}/voice/settings", json={"engine": "gemini"})


def test_brain_for_a_stranger_has_only_hang_up(client):
    client.post(f"{API}/voice/internal/start", headers=SECRET, json={"call_id": "pbrain2", "direction": "out", "number": "+491111", "owner": False})
    client.post(f"{API}/voice/internal/brain/open", headers=SECRET, json={"call_id": "pbrain2", "instructions": "Auftrag."})
    with client.stream("POST", f"{API}/voice/internal/brain/turn", headers=SECRET, json={"call_id": "pbrain2", "text": "TOOLS"}) as r:
        text = "".join(json.loads(x).get("text", "") for x in r.iter_lines() if x)
    assert text == "Tools: auflegen."
    client.post(f"{API}/voice/internal/finish", headers=SECRET, json={"call_id": "pbrain2", "transcript": []})
    wait(lambda: True)


# ---------------- schnelle Kette (Test-voice): smart-turn, Workers AI antwortet, Ida im Hintergrund ----------------
def _sse(*chunks):
    body = "".join("data: " + json.dumps(c) + "\n\n" for c in chunks) + "data: [DONE]\n\n"
    return httpx.Response(200, content=body.encode(), headers={"content-type": "text/event-stream"})


def _text(t):
    return {"choices": [{"delta": {"content": t}}]}


def _call(i, args, cid=None, name=None):
    fn = {"arguments": args}
    if name:
        fn["name"] = name
    return {"choices": [{"delta": {"tool_calls": [{"index": i, "id": cid, "function": fn}]}}]}


class ToolIda(FakeIda):
    def __init__(self):
        super().__init__({})
        self.calls, self.waits = [], 0

    async def tool(self, call_id, name, args):
        self.calls.append((name, args))
        if name == "ida_warten":
            self.waits += 1
            return {"answer": "Die Mail an Tom ist als Entwurf abgelegt.", "ok": True} if self.waits == 1 else {"gone": True}
        if name == "ida_fragen":
            return {"result": "Ida arbeitet jetzt daran.", "ida_pending": True}
        return {"result": "ok, light.wohnzimmer ist an"}


def test_workers_brain_streams_tool_calls_in_pieces():
    from app.voice.fast import WorkersBrain
    seen = []

    def llm(req):
        body = json.loads(req.content)
        seen.append(body)
        assert req.url.path == "/client/v4/accounts/acc1/ai/v1/chat/completions" and body["stream"] is True
        if len(seen) == 1:  # erst ein Tool-Aufruf, die Argumente in Stücken
            return _sse(_call(0, "", "c1", "homeassistant_einschalten"), _call(0, '{"entity_id": "light.'), _call(0, 'wohnzimmer"}'))
        assert body["messages"][-1] == {"role": "tool", "tool_call_id": "c1", "content": '{"result": "ok, light.wohnzimmer ist an"}'}
        assert body["messages"][-2]["tool_calls"][0]["function"] == {"name": "homeassistant_einschalten", "arguments": '{"entity_id": "light.wohnzimmer"}'}
        return _sse(_text("Licht ist"), _text(" an."), {"choices": [], "usage": {"neurons": 3.5}})

    async def go():
        ida = ToolIda()
        b = WorkersBrain(S, ida=ida, call_id="f1", model="@cf/daily-co/phonellm-mini-alpha-2", transport=httpx.MockTransport(llm),
                         tools=[{"name": "homeassistant_einschalten", "description": "Schaltet ein", "parameters": {"type": "OBJECT", "properties": {"entity_id": {"type": "STRING"}}}}])
        await b.open("Du bist Stella.")
        evs = [ev async for ev in b.turn("Licht an im Wohnzimmer", "user")]
        assert ida.calls == [("homeassistant_einschalten", {"entity_id": "light.wohnzimmer"})]
        assert "".join(e["text"] for e in evs if e["t"] == "text") == "Licht ist an." and evs[-1] == {"t": "done", "ok": True, "hangup": ""}
        assert {"t": "tool", "name": "homeassistant_einschalten", "running": True} in evs
        names = [t["function"]["name"] for t in seen[0]["tools"]]
        assert names == ["auflegen", "homeassistant_einschalten"]
        assert seen[0]["tools"][1]["function"]["parameters"]["properties"]["entity_id"]["type"] == "string"  # Gemini-Typen klein
        assert b.messages[-1] == {"role": "assistant", "content": "Licht ist an."} and b.neurons == 3.5
    asyncio.run(go())


def test_workers_brain_hang_up_and_errors():
    from app.voice.fast import WorkersBrain

    def llm(req):
        if "kaputt" in req.content.decode():
            return httpx.Response(410, json={"success": False, "errors": [{"message": "Model has been deprecated"}]})
        return _sse(_text("Tschüss!"), _call(0, '{"ergebnis": "Fertig."}', "c9", "auflegen"))

    async def go():
        b = WorkersBrain(S, ida=ToolIda(), call_id="f2", model="m", tools=[], transport=httpx.MockTransport(llm))
        await b.open("x")
        evs = [ev async for ev in b.turn("Tschüss", "user")]
        assert evs[-1] == {"t": "done", "ok": True, "hangup": "Fertig."}
        evs = [ev async for ev in b.turn("kaputt", "user")]
        assert evs[-1]["ok"] is False and "deprecated" in evs[-1]["error"]
    asyncio.run(go())


def test_workers_brain_keeps_tool_results_with_their_call():
    from app.voice.fast import HISTORY_MESSAGES, WorkersBrain
    b = WorkersBrain(S, ida=ToolIda(), call_id="f3", model="m", tools=[])
    b.messages = [{"role": "system", "content": "s"}]
    for i in range(HISTORY_MESSAGES):
        b.messages += [{"role": "user", "content": str(i)}, {"role": "assistant", "content": "", "tool_calls": []}, {"role": "tool", "content": "r"}]
    b._trim()
    assert b.messages[0]["role"] == "system" and b.messages[1]["role"] == "user" and len(b.messages) <= HISTORY_MESSAGES + 1


def _fast(ida, sink, heard, llm, complete=True, **kw):
    from app.voice.fast import make_fast
    turns = []

    def stt(req):
        return httpx.Response(200, json={"success": True, "result": {"text": heard.pop(0) if heard else ""}})

    def turn(req):
        turns.append(json.loads(req.content))
        return httpx.Response(200, json={"success": True, "result": {"is_complete": complete, "probability": 0.9 if complete else 0.1}})

    class F(S):
        voice_fast_pause_ms, voice_fast_fallback_ms = 20, 300
    s = make_fast(F, {"engine": {"engine": "fast", "stt": "google", "fast_llm": "@cf/daily-co/phonellm-mini-alpha-2",
                                 "piper_voice": "de_DE-kerstin-medium", "piper_speed": 1.0}},
                  ida=ida, call_id="f9", instructions="Du bist Stella.", tools=[], sink=sink, kickoff="Begrüß ihn.", client_vad=True,
                  stt_transport=httpx.MockTransport(stt), tts_transport=piper_transport(), llm_transport=httpx.MockTransport(llm),
                  turn_transport=httpx.MockTransport(turn), **kw)
    return s, turns


def test_fast_session_answers_and_hands_bigger_things_to_ida():
    def llm(req):
        body = json.loads(req.content)
        last = body["messages"][-1]
        if last["role"] == "user" and "Mail" in last["content"]:
            return _sse(_text("Ida ist dran. "), _call(0, '{"frage": "Schreib Tom eine Mail"}', "q1", "ida_fragen"))
        if last["role"] == "tool":
            return _sse(_text("Sonst noch was?"))
        if "Ida hat jetzt geantwortet" in last["content"]:
            return _sse(_text("Übrigens, der Entwurf an Tom liegt bereit."))
        return _sse(_text("Hi, was gibt's?"))

    async def go():
        ida, sink = ToolIda(), Sink()
        s, turns = _fast(ida, sink, ["Schreib Tom eine Mail."], llm)
        assert s.engine["stt"] == "@cf/openai/whisper-large-v3-turbo"  # smart-turn braucht Cloudflare, also auch dort erkennen
        await s.open()
        await s.kickoff()
        await _until(lambda: ("stella", "Hi, was gibt's? ") in sink.texts)
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 8000)
        await s.activity_end()
        await _until(lambda: ("user", "Schreib Tom eine Mail.") in sink.texts)
        assert len(turns) == 1 and turns[0]["dtype"] == "float32"  # smart-turn hat „fertig“ gesagt
        await _until(lambda: any("Entwurf" in t for _, t in sink.texts), 8)
        q = next(a for n, a in ida.calls if n == "ida_fragen")
        assert q["frage"] == "Schreib Tom eine Mail" and q["verlauf"]  # Ida bekommt den Verlauf mit
        assert ("ida_frage", "Schreib Tom eine Mail") in sink.texts and ("ida", "Die Mail an Tom ist als Entwurf abgelegt.") in sink.texts
        assert "smart-turn" in s.model
        await s.close()
    asyncio.run(go())


def test_fast_session_waits_when_the_sentence_sounds_unfinished():
    async def go():
        sink = Sink()
        s, turns = _fast(ToolIda(), sink, ["Und dann"], lambda req: _sse(_text("Okay.")), complete=False)
        await s.open()
        await s.activity_start()
        await s.send_audio(b"\x00\x01" * 8000)
        await s.activity_end()
        await _until(lambda: len(turns) == 1)
        await asyncio.sleep(0.05)
        assert ("user", "Und dann") not in sink.texts  # noch nicht fertig: wartet auf die längere Pause
        await _until(lambda: ("user", "Und dann") in sink.texts)
        await s.close()
    asyncio.run(go())


def test_make_session_picks_the_fast_chain():
    from app.voice.fast import FastSession
    from app.voice.live import LiveSession
    from app.voice.pipeline import make_session
    kw = dict(ida=FakeIda({}), call_id="x", instructions="", tools=[], sink=Sink(), kickoff="", client_vad=True)
    assert isinstance(make_session(S, {"engine": {"engine": "fast"}}, **kw), FastSession)
    assert isinstance(make_session(S, {"engine": {"engine": "fast"}, "offline": True}, **kw), LiveSession)


def test_fast_start_gives_few_tools_and_a_small_prompt(client):
    from app.services import voice_bridge as vb
    client.patch(f"{API}/voice/settings", json={"engine": "fast"})
    try:
        start = client.post(f"{API}/voice/internal/start", headers=SECRET, json={"call_id": "pfast1", "direction": "web", "owner": True}).json()
        names = {t["name"] for t in start["tools"]}
        assert start["engine"]["engine"] == "fast" and {"ida_fragen", "wissen_suchen", "calendar_day_brief"} <= names
        assert not names & {"tool_suchen", "tool_ausfuehren", "memory_save", "tasks_create"}
        assert "WAS DU SELBST KANNST" in start["context"] and "Wiki-Gedächtnis" not in start["context"]
        sess = vb._sessions["pfast1"]
        assert sess.fast and not vb._needs_yes(sess, "homeassistant_einschalten") and vb._needs_yes(sess, "homeassistant_automation_loeschen")
        client.post(f"{API}/voice/internal/finish", headers=SECRET, json={"call_id": "pfast1", "transcript": []})
        # Aufgaben-Modus bleibt wie er ist
        start = client.post(f"{API}/voice/internal/start", headers=SECRET, json={"call_id": "pfast2", "direction": "web", "owner": True, "mode": "tasks"}).json()
        assert not vb._sessions["pfast2"].fast and "WAS DU SELBST KANNST" not in start["context"]
        client.post(f"{API}/voice/internal/finish", headers=SECRET, json={"call_id": "pfast2", "transcript": []})
    finally:
        client.patch(f"{API}/voice/settings", json={"engine": "gemini"})


def test_fast_uses_claude_brain_by_default():
    from app.voice.fast import FastSession, make_fast
    from app.voice.pipeline import ClaudeBrain
    s = make_fast(S, {"engine": {"engine": "fast", "stt": "@cf/openai/whisper-large-v3-turbo", "fast_llm": "claude",
                                 "piper_voice": "de_DE-kerstin-medium", "piper_speed": 1.0}},
                  ida=ToolIda(), call_id="f10", instructions="Du bist Stella.", tools=[], sink=Sink(), kickoff="", client_vad=True)
    assert isinstance(s, FastSession) and isinstance(s.brain, ClaudeBrain) and "smart-turn" in s.model


def test_fast_speaker_greets_from_cache_without_claude():
    from app.voice.fast import FastSession, make_fast
    from app.voice.web import BrowserMic

    class Brainless(ToolIda):
        async def brain_turn(self, *a, **kw):  # die Begrüßung darf Claude nicht brauchen
            raise AssertionError("Claude gefragt")
            yield {}

    class W(S):
        voice_web_vad_rms, voice_web_vad_silence_ms = 120, 500
        voice_vad_min_speech_ms, voice_echo_rms_factor = 60, 0
        voice_vad_rms, voice_vad_silence_ms = 500, 120

    async def go():
        sink = Sink()
        s = make_fast(W, {"engine": {"engine": "fast", "stt": "@cf/openai/whisper-large-v3-turbo", "fast_llm": "claude",
                                     "piper_voice": "de_DE-kerstin-medium", "piper_speed": 1.0}},
                      ida=Brainless(), call_id="f11", instructions="Du bist Stella.", tools=[], sink=sink, kickoff="Begrüß ihn.",
                      client_vad=True, tts_transport=piper_transport())
        assert isinstance(s, FastSession) and s.warm and BrowserMic(s, sink, W).vad.config.silence_ms == 200
        await s.greet()
        assert sink.chunks and s.transcript[-1]["who"] == "stella" and s.transcript[-1]["text"] in FastSession.GREETINGS
        assert s.first_turn_done.is_set()
    asyncio.run(go())


def test_nvidia_language_code_klein_gross(monkeypatch):
    import types
    from app.voice import speech
    seen = {}

    class Svc:
        def __init__(self, auth): pass

        def synthesize(self, text, voice, language_code, sample_rate_hz, encoding):
            seen["lang"] = language_code
            return types.SimpleNamespace(audio=b"\x00\x00")

    fake = types.SimpleNamespace(client=types.SimpleNamespace(SpeechSynthesisService=Svc, AudioEncoding=types.SimpleNamespace(LINEAR_PCM=1)))
    monkeypatch.setattr(speech, "_nvidia_auth", lambda st: (fake, None))
    speech._nvidia_call(S, "Hallo.", "Magpie-Multilingual.DE-DE.Aria")
    assert seen["lang"] == "de-DE"  # „DE-DE“ lehnt Nvidia mit „Mapping failed“ ab
