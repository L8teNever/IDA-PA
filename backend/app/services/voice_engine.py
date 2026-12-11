"""Wie Stella spricht (Einstellungen → Stella), gespeichert unter dem Schlüssel „voice_engine“:

  gemini:   Gemini Live macht alles in einem (hören, denken, sprechen) – schnell, aber teuer (Audio-Tokens, auch für Stille).
  pipeline: die eigene Kette – Cloudflare Workers AI wandelt das Gesagte in Text, ein Claude-Modell der Accounts antwortet
            (Standard Haiku), Piper spricht die Antwort lokal. Nur Gesagtes kostet etwas, das Freikontingent von Cloudflare reicht weit.
  fast:     die schnelle Kette (aus dem Projekt Test-voice): wie pipeline, aber smart-turn erkennt das Satzende und ein kleines
            Modell antwortet sofort (Standard: das Claude-Modell der eigenen Kette, meist Haiku; wahlweise Workers AI). Selbst kann es Mails und Termine lesen und Smart Home schalten,
            alles andere gibt es im Hintergrund an Ida (ida_fragen).
"""
import re

from sqlalchemy.ext.asyncio import AsyncSession

from ..config import get_settings
from . import providers, settings_store
from .errors import Invalid

KEY = "voice_engine"
ENGINES = [
    {"id": "gemini", "name": "Gemini Live", "description": "Alles in einem: hört, denkt und spricht selbst. Am schnellsten, kostet aber Google-Guthaben – auch für Stille."},
    {"id": "pipeline", "name": "Eigene Kette", "description": "Cloudflare oder Google erkennt die Sprache, Claude antwortet, Piper spricht. Kostet nur das Gesagte, dafür etwas langsamer."},
    {"id": "fast", "name": "Schnell", "description": "Aus Test Voice: smart-turn erkennt, wann du fertig bist, Claude Haiku antwortet mit kleinem Prompt sofort, Piper spricht. "
                                                     "Liest selbst Mails und Termine und schaltet das Smart Home, alles andere fragt es im Hintergrund Ida."},
]
# Gehirn der schnellen Kette: „claude“ = das Claude-Modell aus „llm“ (Accounts, Standard Haiku) – entscheidet zuverlässig,
# was es selbst macht und was an Ida geht. Die Workers-AI-Modelle sind günstiger, erfinden aber eher Antworten.
FAST_CLAUDE = "claude"
FAST_LLMS = [
    {"id": FAST_CLAUDE, "name": "Claude (wie eigene Kette)", "cost": "über die Accounts",
     "description": "Das Claude-Modell von unten, meist Haiku: erstes Wort nach rund 0,9 s, hält sich zuverlässig an die Regeln."},
    {"id": "@cf/daily-co/phonellm-mini-alpha-2", "name": "phonellm mini", "cost": "~25 Neurons pro Satz",
     "description": "Fürs Telefonieren gebaut, am schnellsten (erstes Wort nach rund 0,3 s)."},
    {"id": "@cf/meta/llama-4-scout-17b-16e-instruct", "name": "Llama 4 Scout", "cost": "~120 Neurons pro Satz",
     "description": "Klüger bei Tools und Deutsch, aber langsamer (rund 1,5 s)."},
    {"id": "@cf/meta/llama-3.3-70b-instruct-fp8-fast", "name": "Llama 3.3 70B", "cost": "~140 Neurons pro Satz",
     "description": "Groß und zuverlässig, am langsamsten."},
]
# Neurons pro Audiominute laut Cloudflare (10.000 Neurons am Tag sind frei); „provider“ sagt, welcher Zugang nötig ist
STT_MODELS = [
    {"id": "@cf/openai/whisper-large-v3-turbo", "name": "Whisper large-v3-turbo", "neurons": 47, "provider": "cloudflare", "cost": "47 Neurons/Min.",
     "description": "Genau, versteht Deutsch gut. Rund 210 Gratis-Minuten am Tag."},
    {"id": "@cf/deepgram/nova-3", "name": "Deepgram Nova-3", "neurons": 473, "provider": "cloudflare", "cost": "473 Neurons/Min.",
     "description": "Sehr schnell, rund 21 Gratis-Minuten am Tag."},
    {"id": "@cf/openai/whisper", "name": "Whisper (älter)", "neurons": 41, "provider": "cloudflare", "cost": "41 Neurons/Min.",
     "description": "Das ältere Whisper-Modell ohne Sprachvorgabe – nur als Ausweichmöglichkeit."},
    {"id": "google", "name": "Google Speech-to-Text", "neurons": 0, "provider": "google", "cost": "60 Min./Monat frei, dann ~1,6 ct/Min.",
     "description": "Schnell und gut auf Deutsch. Braucht ein Google-Cloud-Projekt mit Zahlungsmethode (GOOGLE_STT_API_KEY)."},
]
TTS_ENGINES = [
    {"id": "piper", "name": "Piper (lokal)", "description": "Läuft im Stack auf dem Prozessor, kostet nichts. Stimme frei wählbar."},
    {"id": "nvidia", "name": "Nvidia (Cloud)", "description": "Magpie TTS Multilingual von build.nvidia.com: natürlichere deutsche Stimmen auf Nvidias Grafikkarten. Braucht Internet und NVIDIA_API_KEY."},
]
DEFAULT_NVIDIA_VOICE = "Magpie-Multilingual.DE-DE.Aria"
NVIDIA_KEY = re.compile(r"^Magpie-Multilingual\.[A-Za-z]{2}-[A-Za-z]{2}\.[\w.]{1,40}$")
NVIDIA_PREFIX = "nvidia:"
DEFAULT_PIPER_VOICE = "de_DE-thorsten-high"
PIPER_KEY = re.compile(r"^[a-z]{2,3}_[A-Z]{2}-[\w]+-(x_low|low|medium|high)$")


def default_llm() -> str:
    ids = providers.claude_models()
    return next((m for m in ids if "haiku" in m), None) or next((m for m in get_settings().model_list if "haiku" in m), "claude-haiku-5-5")


def _clean(raw: dict | None) -> dict:
    r = raw if isinstance(raw, dict) else {}
    out = {
        "engine": r.get("engine") if r.get("engine") in {e["id"] for e in ENGINES} else "gemini",
        "stt": r.get("stt") if r.get("stt") in {m["id"] for m in STT_MODELS} else STT_MODELS[0]["id"],
        "llm": str(r.get("llm") or "") or default_llm(),
        "fast_llm": r.get("fast_llm") if r.get("fast_llm") in {m["id"] for m in FAST_LLMS} else FAST_LLMS[0]["id"],
        "tts": r.get("tts") if r.get("tts") in {t["id"] for t in TTS_ENGINES} else "piper",
        "nvidia_voice": r.get("nvidia_voice") if NVIDIA_KEY.match(str(r.get("nvidia_voice") or "")) else DEFAULT_NVIDIA_VOICE,
        "piper_voice": r.get("piper_voice") if PIPER_KEY.match(str(r.get("piper_voice") or "")) else DEFAULT_PIPER_VOICE,
    }
    try:
        out["piper_speed"] = round(min(1.5, max(0.7, float(r.get("piper_speed") or 1.0))), 2)
    except (TypeError, ValueError):
        out["piper_speed"] = 1.0
    return out


async def get(db: AsyncSession) -> dict:
    return _clean(await settings_store.get(db, KEY, None))


async def update(db: AsyncSession, patch: dict) -> dict:
    cur = await get(db)
    for k in ("engine", "stt", "llm", "fast_llm", "tts", "piper_voice", "nvidia_voice", "piper_speed"):
        if k not in patch or patch[k] is None:
            continue
        v = patch[k]
        if k == "engine" and v not in {e["id"] for e in ENGINES}:
            raise Invalid(f"Unbekannter Modus: {v}")
        if k == "stt" and v not in {m["id"] for m in STT_MODELS}:
            raise Invalid(f"Unbekanntes Erkennungsmodell: {v}")
        if k == "fast_llm" and v not in {m["id"] for m in FAST_LLMS}:
            raise Invalid(f"Unbekanntes Modell für die schnelle Kette: {v}")
        if k == "tts" and v not in {t["id"] for t in TTS_ENGINES}:
            raise Invalid(f"Unbekannte Sprachausgabe: {v}")
        if k == "llm":
            v = str(v)
            if providers.of_model(v) != "claude":
                raise Invalid("Für Stella geht hier nur ein Claude-Modell")
            providers.check_model(v)
        if k == "nvidia_voice" and not NVIDIA_KEY.match(str(v)):
            raise Invalid(f"Ungültige Nvidia-Stimme: {v}")
        if k == "piper_voice" and not PIPER_KEY.match(str(v)):
            raise Invalid(f"Ungültige Piper-Stimme: {v}")
        cur[k] = v
    cur = _clean(cur)
    await settings_store.put(db, KEY, cur)
    return cur


def status() -> dict:
    """Was für die Kette eingerichtet ist (ohne Geheimnisse)."""
    s = get_settings()
    return {"cloudflare": bool(s.cf_ai_account and s.cf_ai_token), "google": bool(s.google_stt_key), "piper": bool(s.piper_url), "nvidia": bool(s.nvidia_api_key)}
