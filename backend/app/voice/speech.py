"""Bausteine der eigenen Kette: Sprache -> Text (Cloudflare Workers AI oder Google) und Text -> Sprache (Piper im Stack)."""
from __future__ import annotations

import asyncio
import base64
import io
import re
import wave

try:
    import audioop
except ImportError:  # Python 3.13+: audioop-lts
    import audioop_lts as audioop  # type: ignore

import httpx

OUT_RATE = 24000  # was der Browser und das Telefon von Stella erwarten (wie Gemini)
CF_API = "https://api.cloudflare.com/client/v4/accounts/{account}/ai/run/{model}"
GOOGLE_STT = "google"
GOOGLE_API = "https://speech.googleapis.com/v1/speech:recognize"
# Whisper erfindet bei Rauschen gern Abspann-Sätze aus dem Fernsehen
HALLUCINATION = re.compile(r"(untertitel|amara\.org|vielen dank f[üu]r(?:s| das) zu(?:schauen|sehen|hören)|copyright|swr \d{4}|zdf|"
                           r"thanks for watching|bis zum nächsten mal\.?$)", re.IGNORECASE)


class SpeechError(RuntimeError):
    pass


def wav_bytes(pcm: bytes, rate: int) -> bytes:
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm)
    return buf.getvalue()


def read_wav(data: bytes) -> tuple[bytes, int]:
    with wave.open(io.BytesIO(data)) as w:
        pcm, rate, ch = w.readframes(w.getnframes()), w.getframerate(), w.getnchannels()
    if ch == 2:
        pcm = audioop.tomono(pcm, 2, 0.5, 0.5)
    return pcm, rate


def resample(pcm: bytes, rate: int, to: int = OUT_RATE) -> bytes:
    if rate == to or not pcm:
        return pcm
    return audioop.ratecv(pcm, 2, 1, rate, to, None)[0]


def _cf_text(body: dict) -> str:
    r = body.get("result") if isinstance(body.get("result"), dict) else body
    if isinstance(r.get("text"), str):
        return r["text"]
    try:  # Deepgram
        return r["results"]["channels"][0]["alternatives"][0]["transcript"]
    except (KeyError, IndexError, TypeError):
        return ""


def cf_words(body: dict, limit: int = 5000) -> list[list]:
    """Wörter mit Zeitpunkten aus der Antwort von Workers AI → [[Start s, Ende s, "Wort"], …]. Whisper large-v3-turbo liefert sie in
    segments[].words[], Deepgram in results.channels[0].alternatives[0].words[]. Andere Modelle: leer."""
    r = body.get("result") if isinstance(body.get("result"), dict) else body
    raw: list = []
    if isinstance(r, dict) and isinstance(r.get("segments"), list):
        raw = [w for seg in r["segments"] if isinstance(seg, dict) for w in seg.get("words") or []]
    elif isinstance(r, dict):
        try:
            raw = r["results"]["channels"][0]["alternatives"][0]["words"] or []
        except (KeyError, IndexError, TypeError):
            raw = []
    out = []
    for w in raw[:limit]:
        if not isinstance(w, dict):
            continue
        word = str(w.get("punctuated_word") or w.get("word") or "").strip()
        try:
            start, end = round(float(w.get("start")), 2), round(float(w.get("end")), 2)
        except (TypeError, ValueError):
            continue
        if word:
            out.append([start, max(start, end), word])
    return out


def clean_heard(text: str) -> str:
    text = " ".join((text or "").split())
    if not re.search(r"\w", text) or HALLUCINATION.search(text):
        return ""
    return text


async def transcribe(settings, model: str, pcm16k: bytes, language: str = "de", transport: httpx.AsyncBaseTransport | None = None) -> str:
    """PCM 16 kHz mono -> Text über Cloudflare Workers AI oder Google. Leer, wenn nichts (Sinnvolles) gesagt wurde."""
    if model == GOOGLE_STT:
        return await _transcribe_google(settings, pcm16k, language, transport)
    account, token = settings.cf_ai_account, settings.cf_ai_token
    if not (account and token):
        raise SpeechError("Cloudflare-Zugang fehlt (CLOUDFLARE_AI_ACCOUNT_ID und CLOUDFLARE_AI_TOKEN in .env)")
    url = CF_API.format(account=account, model=model)
    wav = wav_bytes(pcm16k, 16000)
    headers = {"authorization": f"Bearer {token}"}
    async with httpx.AsyncClient(timeout=30, transport=transport) as c:
        if model == "@cf/openai/whisper-large-v3-turbo":
            r = await c.post(url, headers=headers, json={"audio": base64.b64encode(wav).decode(), "language": language, "vad_filter": True})
        elif model == "@cf/deepgram/nova-3":
            r = await c.post(url, headers={**headers, "content-type": "audio/wav"}, content=wav,
                             params={"language": language, "smart_format": "true", "punctuate": "true"})
        else:  # @cf/openai/whisper: rohe Datei als Body
            r = await c.post(url, headers={**headers, "content-type": "application/octet-stream"}, content=wav)
    try:
        body = r.json()
    except ValueError:
        body = {}
    if r.status_code != 200 or body.get("success") is False:
        errs = body.get("errors") if isinstance(body, dict) else None
        why = "; ".join(str(e.get("message") or e) for e in errs) if isinstance(errs, list) and errs else r.text[:200]
        raise SpeechError(f"Cloudflare {r.status_code}: {why}")
    return clean_heard(_cf_text(body))


async def transcribe_file(settings, model: str, audio: bytes, ctype: str = "audio/wav", timeout: float = 180,
                          transport: httpx.AsyncBaseTransport | None = None) -> tuple[str, str, list[list]]:
    """Ganze Audiodatei (z. B. Sprachnachricht aus IDA Chats) -> (Text, Sprache, Wörter mit Zeitpunkten, siehe cf_words) über Cloudflare Workers AI. Sprache erkennt das Modell selbst;
    anders als bei Stella kein Filter gegen erfundene Sätze (eine echte Nachricht darf „ZDF“ enthalten)."""
    account, token = settings.cf_ai_account, settings.cf_ai_token
    if not (account and token):
        raise SpeechError("Cloudflare-Zugang fehlt (CLOUDFLARE_AI_ACCOUNT_ID und CLOUDFLARE_AI_TOKEN in .env)")
    url = CF_API.format(account=account, model=model)
    headers = {"authorization": f"Bearer {token}"}
    async with httpx.AsyncClient(timeout=timeout, transport=transport) as c:
        if model == "@cf/openai/whisper-large-v3-turbo":
            r = await c.post(url, headers=headers, json={"audio": base64.b64encode(audio).decode(), "vad_filter": True})
        elif model == "@cf/deepgram/nova-3":
            r = await c.post(url, headers={**headers, "content-type": ctype}, content=audio,
                             params={"language": "multi", "smart_format": "true", "punctuate": "true"})
        else:  # @cf/openai/whisper: rohe Datei als Body
            r = await c.post(url, headers={**headers, "content-type": "application/octet-stream"}, content=audio)
    try:
        body = r.json()
    except ValueError:
        body = {}
    if r.status_code != 200 or body.get("success") is False:
        errs = body.get("errors") if isinstance(body, dict) else None
        why = "; ".join(str(e.get("message") or e) for e in errs) if isinstance(errs, list) and errs else r.text[:200]
        raise SpeechError(f"Cloudflare {r.status_code}: {why}")
    res = body.get("result") if isinstance(body.get("result"), dict) else body
    lang = ""
    info = res.get("transcription_info") if isinstance(res, dict) else None
    if isinstance(info, dict):
        lang = str(info.get("language") or "")
    elif isinstance(res, dict) and isinstance(res.get("language"), str):
        lang = res["language"]
    return " ".join(_cf_text(body).split()), lang[:8], cf_words(body)


SMART_TURN = "@cf/pipecat-ai/smart-turn-v2"


async def turn_complete(settings, pcm16k: bytes, threshold: float = 0.5, max_s: float = 8.0,
                        transport: httpx.AsyncBaseTransport | None = None) -> tuple[bool, float]:
    """Hat der Nutzer zu Ende gesprochen? smart-turn-v2 bei Cloudflare hört sich die letzten max_s Sekunden an
    (Tonfall, nicht nur Stille) -> (fertig, Wahrscheinlichkeit). Fehler als SpeechError."""
    import numpy as np
    account, token = settings.cf_ai_account, settings.cf_ai_token
    if not (account and token):
        raise SpeechError("Cloudflare-Zugang fehlt (CLOUDFLARE_AI_ACCOUNT_ID und CLOUDFLARE_AI_TOKEN in .env)")
    pcm16k = pcm16k[-int(max_s * 16000) * 2:]
    audio = (np.frombuffer(pcm16k, dtype="<i2").astype("<f4") / 32768.0).tobytes()
    async with httpx.AsyncClient(timeout=10, transport=transport) as c:
        r = await c.post(CF_API.format(account=account, model=SMART_TURN), headers={"authorization": f"Bearer {token}"},
                         json={"audio": base64.b64encode(audio).decode(), "dtype": "float32"})
    try:
        body = r.json()
    except ValueError:
        body = {}
    if r.status_code != 200 or body.get("success") is False:
        raise SpeechError(f"smart-turn {r.status_code}: {r.text[:200]}")
    res = body.get("result") if isinstance(body.get("result"), dict) else body
    p = res.get("probability")
    if isinstance(p, (int, float)):
        return float(p) >= threshold, float(p)
    return bool(res.get("is_complete")), 1.0 if res.get("is_complete") else 0.0


async def _transcribe_google(settings, pcm16k: bytes, language: str, transport) -> str:
    key = settings.google_stt_key
    if not key:
        raise SpeechError("Google-Zugang fehlt (GOOGLE_STT_API_KEY in .env)")
    lang = language if "-" in language else f"{language}-{language.upper()}"
    body = {"config": {"encoding": "LINEAR16", "sampleRateHertz": 16000, "languageCode": lang,
                       "model": settings.google_stt_model or "latest_short", "enableAutomaticPunctuation": True},
            "audio": {"content": base64.b64encode(pcm16k).decode()}}
    async with httpx.AsyncClient(timeout=30, transport=transport) as c:
        r = await c.post(GOOGLE_API, headers={"x-goog-api-key": key}, json=body)
    try:
        data = r.json()
    except ValueError:
        data = {}
    if r.status_code != 200:
        err = data.get("error") if isinstance(data, dict) else None
        why = err.get("message") if isinstance(err, dict) else r.text[:200]
        raise SpeechError(f"Google {r.status_code}: {why}")
    parts = [(res.get("alternatives") or [{}])[0].get("transcript", "") for res in data.get("results") or []]
    return clean_heard(" ".join(p.strip() for p in parts if p))


SPEAK_CLEAN = [(re.compile(r"\[(.*?)\]\(.*?\)"), r"\1"), (re.compile(r"https?://\S+"), ""), (re.compile(r"[*_`#>|~]+"), ""),
               (re.compile("[\U0001F000-\U0001FAFF☀-➿️]"), ""), (re.compile(r"\s+"), " ")]


def speakable(text: str) -> str:
    for pat, rep in SPEAK_CLEAN:
        text = pat.sub(rep, text)
    return text.strip()


def hq_resample(pcm: bytes, rate: int, to: int = OUT_RATE) -> bytes:
    """Saubere Umrechnung (FFT, ohne Aliasing) für kurze, gespeicherte Ansagen; Stille vorn/hinten weg, weiche Ränder."""
    import numpy as np
    x = np.frombuffer(pcm, dtype="<i2").astype(np.float64)
    if x.size == 0:
        return pcm
    loud = np.nonzero(np.abs(x) > 300)[0]  # Piper setzt Stille davor und danach: kostet bei Floskeln Zeit
    if loud.size:
        pad = int(rate * 0.03)
        x = x[max(0, loud[0] - pad): loud[-1] + pad]
    if rate != to:
        n = int(round(x.size * to / rate))
        spec = np.fft.rfft(x)
        spec_to = np.zeros(n // 2 + 1, dtype=complex)
        k = min(spec.size, spec_to.size)
        spec_to[:k] = spec[:k]
        out = np.fft.irfft(spec_to, n) * (n / x.size)
        x = out
    fade = min(int(to * 0.008), x.size // 2)
    if fade:
        ramp = np.linspace(0.0, 1.0, fade)
        x[:fade] *= ramp
        x[-fade:] *= ramp[::-1]
    return np.clip(np.round(x), -32768, 32767).astype("<i2").tobytes()


NVIDIA_PREFIX = "nvidia:"
NVIDIA_RATE = 22050
NVIDIA_DEFAULT = "Magpie-Multilingual.DE-DE.Aria"


def voice_id(eng: dict) -> str:
    """Stimme für synthesize: Piper-Schlüssel oder „nvidia:<Stimme>“ (je nach Einstellung Stella → Sprachausgabe)."""
    if eng.get("tts") == "nvidia":
        return NVIDIA_PREFIX + str(eng.get("nvidia_voice") or NVIDIA_DEFAULT)
    return str(eng.get("piper_voice") or "de_DE-thorsten-high")


def _nvidia_auth(settings):
    try:
        import riva.client  # noqa: PLC0415 – nur laden, wenn die Nvidia-Stimme gebraucht wird
    except ImportError as e:
        raise SpeechError("Nvidia-Stimme: Paket nvidia-riva-client fehlt") from e
    if not settings.nvidia_api_key:
        raise SpeechError("Für die Nvidia-Stimme fehlt NVIDIA_API_KEY in .env")
    auth = riva.client.Auth(None, True, settings.nvidia_tts_server,
                            [["function-id", settings.nvidia_tts_function_id], ["authorization", f"Bearer {settings.nvidia_api_key}"]])
    return riva, auth


def _nvidia_call(settings, text: str, voice: str) -> bytes:
    riva, auth = _nvidia_auth(settings)
    lang = voice.split(".")[1] if voice.count(".") >= 2 else "DE-DE"
    ll, _, cc = lang.partition("-")
    lang = f"{ll.lower()}-{cc.upper()}" if cc else lang.lower()  # Nvidia verlangt „de-DE“; „DE-DE“ endet in „Mapping failed“
    try:
        r = riva.client.SpeechSynthesisService(auth).synthesize(
            text, voice, language_code=lang, sample_rate_hz=NVIDIA_RATE, encoding=riva.client.AudioEncoding.LINEAR_PCM)
    except Exception as e:  # noqa: BLE001 – gRPC-Fehler (Schlüssel, Limit, Netz)
        raise SpeechError(f"Nvidia: {getattr(e, 'details', lambda: str(e))()}"[:200]) from e
    return r.audio


def nvidia_voices(settings) -> list[str]:
    """Deutsche Stimmen des gehosteten Magpie-Modells (leer, wenn nicht abrufbar)."""
    riva, auth = _nvidia_auth(settings)
    try:
        cfg = riva.client.SpeechSynthesisService(auth).stub.GetRivaSynthesisConfig(
            riva.client.proto.riva_tts_pb2.RivaSynthesisConfigRequest(), metadata=auth.get_auth_metadata())
    except Exception as e:  # noqa: BLE001
        raise SpeechError(f"Nvidia: {getattr(e, 'details', lambda: str(e))()}"[:200]) from e
    out = set()
    for m in cfg.model_config:
        p = dict(m.parameters)
        base = p.get("voice_name", "")
        # Magpie liefert alle Stimmen in „subvoices“: „DE-DE.Aria:11,DE-DE.Leo:18,…“
        for sv in p.get("subvoices", "").split(","):
            name = sv.split(":")[0].strip()
            if name.upper().startswith("DE-DE.") and base:
                out.add(f"{base}.{name}")
    return sorted(v for v in out if v)


async def synthesize(settings, text: str, voice: str, speed: float = 1.0, transport: httpx.AsyncBaseTransport | None = None,
                     hq: bool = False) -> bytes:
    """Text -> PCM 24 kHz mono über den Piper-Dienst (oder Nvidia, wenn voice mit „nvidia:“ beginnt).
    hq: saubere Umrechnung und ohne Stille (für gespeicherte Ansagen)."""
    if voice.startswith(NVIDIA_PREFIX):
        pcm = await asyncio.to_thread(_nvidia_call, settings, text, voice[len(NVIDIA_PREFIX):])
        return hq_resample(pcm, NVIDIA_RATE) if hq else resample(pcm, NVIDIA_RATE)
    if not settings.piper_url:
        raise SpeechError("Piper ist nicht eingerichtet (PIPER_URL)")
    async with httpx.AsyncClient(timeout=120, transport=transport) as c:
        r = await c.post(settings.piper_url.rstrip("/") + "/api/v1/tts", json={"text": text, "voice": voice, "speed": speed})
    if r.status_code != 200:
        raise SpeechError(f"Piper {r.status_code}: {r.text[:200]}")
    pcm, rate = read_wav(r.content)
    return hq_resample(pcm, rate) if hq else resample(pcm, rate)


# Satzende: Satzzeichen + Leerraum. Nicht nach Zahlen („am 3. Mai“) und gängigen Abkürzungen.
_END = re.compile(r"[.!?…:;]+[\"“”»)]*\s+")
_NO_SPLIT = re.compile(r"(\b\d{1,4}|\b[^\W\d_]|\b(?:z\.\s?B|ca|bzw|usw|Nr|Dr|Hr|Fr|St|evtl|ggf|inkl|vgl|u\.\s?a|d\.\s?h|etc))[.]+[\"“”»)]*\s+$", re.IGNORECASE)


def split_sentences(buf: str, min_len: int = 2) -> tuple[list[str], str]:
    """Fertige Sätze vorne aus dem Puffer -> (Sätze, Rest). Der Rest wartet auf mehr Text."""
    out: list[str] = []
    start = 0
    for m in _END.finditer(buf):
        piece = buf[start:m.end()]
        if _NO_SPLIT.search(piece) or len(piece.strip()) < min_len:
            continue
        out.append(piece.strip())
        start = m.end()
    return out, buf[start:]
