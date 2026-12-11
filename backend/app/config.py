"""Settings from environment variables (see .env.example)."""
from functools import lru_cache
from pathlib import Path

from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_file=".env", extra="ignore")

    # Everything that has to survive a container restart lives below data_dir (Docker volume).
    data_dir: Path = Path("./data")
    # postgresql+asyncpg://user:pass@db:5432/ida in Docker, SQLite for local development/tests.
    database_url: str = ""

    # Claude Code CLI
    claude_bin: str = "claude"
    agy_runtime_dir: str = ""  # Antigravity ACP runtime; empty = downloaded into data/agy-runtime/<version>
    models: str = "claude-sonnet-5-5,claude-opus-5-5,claude-haiku-5-5,claude-fable-5-1"
    default_model: str = "claude-sonnet-5-5"
    cheap_model: str = "claude-haiku-5-5"
    timezone: str = "Europe/Berlin"  # routines with fixed times run in this zone  # memory consolidation and other housekeeping
    run_timeout_s: int = 3600
    # Code threads: ab so vielen Tokens fasst Claude den Verlauf selbst zusammen. Fest statt in Prozent: Jeder Schritt liest den ganzen
    # Verlauf neu, und 50 % wären bei Modellen mit 1-Mio.-Fenster erst rund 500.000. Mindestens 67.000 (Grenze der CLI), 0 = Standard der CLI
    code_compact_tokens: int = 150_000

    # Optional embeddings for the memory (Ollama on the host)
    ollama_url: str = "http://host.docker.internal:11434"
    embed_model: str = ""  # empty = auto-detect

    # Internal URL under which spawned CLI processes reach this server's /mcp endpoint.
    internal_url: str = "http://127.0.0.1:8000"
    # Built frontend (index.html, css, js). In the image: /app/frontend.
    frontend_dir: Path = Path(__file__).resolve().parents[2] / "frontend"
    scheduler_enabled: bool = True

    # Code area (projects, threads with real file/shell tools) – switched on in Einstellungen → Code
    git_bin: str = "git"
    # GitHub sign-in (Einstellungen → GitHub): Client ID of your own OAuth App with "Device Flow" enabled
    github_client_id: str = ""
    github_api_url: str = "https://api.github.com"
    github_url: str = "https://github.com"

    ida_public_url: str = ""  # öffentliche Adresse von IDA (z. B. https://ida.example.com) – Rücksprung beim OAuth-Login von MCP-Servern
    # Nachrichten-App (PWA mit Push, siehe docs/MESSAGES.md): unter diesen Subdomains zeigt IDA nur die Nachrichten an dich
    messages_subdomains: str = "messages,nachrichten"
    push_enabled: bool = True  # Web Push an die Geräte aus der Nachrichten-App

    # Kalender (eigener Dienst, siehe docs/KALENDER.md): Adresse und gemeinsames Geheimnis; leer = Kalender-Funktionen aus
    kalender_url: str = ""
    kalender_ida_token: str = ""
    kalender_public_url: str = ""  # öffentliche Adresse der Kalender-App (Seitenleiste, Termin-Links); leer = Eintrag versteckt

    # Google (eigener Dienst, siehe docs/GOOGLE.md): interne API-Adresse und Token; leer = Einstellungen → Google zeigt „nicht eingerichtet“
    google_api_url: str = ""
    google_api_token: str = ""

    # Spotify (eigene Entwickler-App auf developer.spotify.com, Besitzer braucht Premium): leer = musik_spielen nur über den Lautsprecher
    # Rücksprung-Adresse in der App eintragen: <IDA_PUBLIC_URL>/api/v1/spotify/callback; einmal anmelden: <IDA_PUBLIC_URL>/api/v1/spotify/login
    spotify_client_id: str = ""
    spotify_client_secret: str = ""

    # Tasks (eigener Dienst, siehe docs/TASKS.md): Adresse und gemeinsames Geheimnis; leer = tasks_*-Tools aus
    tasks_url: str = ""
    tasks_ida_token: str = ""

    # IDA Chats (Dienst chats, siehe docs/CHATS.md): interne Adresse; leer = chats_*-Tools aus (Ida liest dann nur über die Beeper-Tools)
    chats_url: str = ""
    chats_public_url: str = ""   # z. B. https://chats.kulbarts.com: Link „In IDA Chats öffnen“ an Nachrichten, die Ida zeigt

    # Wiki (eigener Dienst, siehe docs/WIKI.md): Adresse, Geheimnis und öffentliche URL; leer = Wiki-Funktionen aus
    wiki_url: str = ""
    wiki_ida_token: str = ""
    wiki_public_url: str = ""

    # Code-App (eigener Dienst, siehe docs/CODE.md): öffentliche URL; leer = Code-Bereich bleibt hier in IDA
    code_public_url: str = ""

    # Dashboard-App (eigener Dienst, siehe docs/DASHBOARD.md): öffentliche URL; leer = kein Eintrag in der Seitenleiste
    dashboard_public_url: str = ""
    dashboard_url: str = ""  # intern, z. B. http://dashboard:8000 – Code-Threads bedienen damit den Server-Stack ihres Projekts; leer = aus

    # IDA Health (eigener Dienst, siehe docs/HEALTH.md): Geräte mit ida-connect – geraet_*-Tools für Ida und Code-Threads; leer = aus
    health_url: str = ""  # intern, z. B. http://health:8000
    health_ida_token: str = ""

    # IDA Info (eigener Dienst, Rust, siehe docs/INFO.md): Handy-Daten – info_*-Tools, Satz im Kontext, Auslöser „info“ für Routinen; leer = aus
    info_url: str = ""  # intern, z. B. http://info:8000
    info_ida_token: str = ""  # beide Richtungen: IDA → Info (Bearer) und Info → IDA (/api/v1/ext/info)

    # Sofia Notes (eigene App im SOFIA-Repo): KI im Heft darf die Modelle der IDA-Accounts nutzen (/api/v1/ext/notes, Bearer); leer = aus
    notes_ida_token: str = ""

    # Stella / Live-Sprache (eigener Container „voice“ aus demselben Image, siehe docs/STELLA.md).
    # In IDA: wo der Voice-Dienst intern läuft, das gemeinsame Geheimnis und die öffentliche Adresse (Browser + Telnyx).
    voice_url: str = ""  # z. B. http://voice:8000; leer = Live-Gespräch und Anrufe aus
    voice_secret: str = ""  # gemeinsames Geheimnis IDA <-> voice (auch für die Browser-Tickets)
    voice_public_url: str = ""  # z. B. https://voice.example.com
    voice_telnyx_url: str = ""  # Adresse nur für Telnyx (Webhook/Media); leer = voice_public_url
    voice_app_url: str = ""  # Adresse der eigenständigen Live-App (z. B. https://voice.example.com); leer = voice_public_url
    voice_devices: str = ""  # Lautsprecher (ida-speaker), Namen mit Komma, z. B. "wohnzimmer,kueche"; Name entfernen = Gerät gesperrt
    speaker_url: str = ""  # Lautsprecher-Server (ida-speaker/server) intern, z. B. http://10.7.0.1:8460; leer = Einstellungen → Lautsprecher aus
    flasher_url: str = ""  # Flash-Seite (ida-speaker/flasher) intern, z. B. http://10.7.0.1:8461: Firmware fürs Installieren per USB in IDA
    voice_agent: str = "stella"  # dieser Agent spricht (Profil, Gedächtnis, Chats)
    # Im Gespräch direkt angebotene Tools (Muster, * erlaubt); alle anderen über tool_suchen/tool_ausfuehren
    voice_core_tools: str = ("calendar_day_brief,calendar_events,calendar_free_time,calendar_search,calendar_event_create,calendar_event_move,"
                             "reminder_create,reminder_list,tracker_list,tracker_check,memory_save,memory_search,wiki_search,wiki_read,"
                             "web_suchen,web_lesen,agent_delegate,stundenplan,vertretungen,ausfaelle,sofia_list_homework,google_termine_liste,google_mails_suchen,"
                             "homeassistant_zustand_lesen,homeassistant_einschalten,homeassistant_ausschalten,musik_spielen,musik_steuern,musik_status")
    # Im Gespräch nie erlaubt (Muster gegen den Tool-Namen)
    voice_deny_tools: str = ("ssh_*,cloudflare_*,browser_*,code_*,stella_*,geraet*,agent_create,agent_update,agent_delete,skill_create,skill_update,"
                             "skill_delete,routine_delete,tracker_delete,memory_delete")
    # Im Voice-Container: wie er IDA erreicht, Gemini Live und Telnyx
    voice_ida_url: str = "http://app:8000"
    gemini_api_key: str = ""
    web_search_model: str = "gemini-2.5-flash"  # web_suchen: Google-Suche über dieses Gemini-Modell
    gemini_live_model: str = "gemini-3.8-live"
    gemini_live_fallbacks: str = "gemini-3.1-flash-live-preview,gemini-2.5-flash-native-audio-preview-12-2025"
    gemini_thinking_budget: int = 0  # -1 = nicht senden
    gemini_live_url: str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
    telnyx_api_key: str = ""
    telnyx_connection_id: str = ""
    telnyx_from_number: str = ""
    telnyx_public_key: str = ""  # Ed25519 (Mission Control) – prüft die Webhooks
    telnyx_api_base: str = "https://api.telnyx.com/v2"
    stella_owner_number: str = ""  # deine Nummer: nur sie darf anrufen, nur mit ihr hat Stella Zugriff
    voice_max_call_min: int = 30
    # Telefon: eigene Sprach-Erkennung gegen Auto- und Motorgeräusche (aus dem alten Stella übernommen)
    voice_phone_vad: bool = True
    voice_vad_rms: int = 500
    voice_vad_silence_ms: int = 120
    voice_vad_min_speech_ms: int = 60
    voice_greeting_barge_in_s: float = 2.5
    voice_echo_rms_factor: float = 3.0
    # Live-Gespräch im Browser: derselbe Geräusch-Filter wie am Telefon. Eigene Pause, weil die Rauschunterdrückung
    # des Browsers Sprechpausen stumm macht und 120 ms sonst mitten im Satz das Ende melden würden.
    sandbox_url: str = ""  # Sandbox-Dienst der Code-Threads, leer = aus
    sandbox_secret: str = ""
    voice_web_vad: bool = True
    voice_web_vad_silence_ms: int = 500
    # Die Telefon-Schwelle (500) wäre hier zu hoch: normal laute Sprache käme nicht drüber. Gegen Geräusche hilft die mitlernende Grundlinie.
    voice_web_vad_rms: int = 120
    # Stella im Modus „Eigene Kette“ (Einstellungen → Stella): Cloudflare Workers AI erkennt die Sprache, Claude antwortet, Piper spricht
    piper_url: str = ""  # z. B. http://piper:8000; leer = Kette ohne Sprachausgabe nicht nutzbar
    # Sprachausgabe „Nvidia“ (Magpie TTS Multilingual, kostenloser Zugang von build.nvidia.com; Schlüssel beginnt mit nvapi-)
    nvidia_api_key: str = ""
    nvidia_tts_server: str = "grpc.nvcf.nvidia.com:443"
    nvidia_tts_function_id: str = "877104f7-e885-42b9-8de8-f6e4c6303969"
    cloudflare_ai_account_id: str = ""  # leer = CLOUDFLARE_ACCOUNT_ID
    cloudflare_ai_token: str = ""  # API-Token mit dem Recht „Workers AI“; leer = CLOUDFLARE_API_TOKEN
    cloudflare_account_id: str = ""
    cloudflare_api_token: str = ""
    # browser_*-Tools: Browser bei Cloudflare (Browser Run), Token mit dem Recht „Browser Rendering – Edit“
    cloudflare_browser_token: str = ""  # leer = CLOUDFLARE_API_TOKEN
    browser_run_url: str = ""  # nur für Tests: andere WebSocket-Adresse
    # Zuhören über Google Cloud Speech-to-Text: API-Schlüssel eines Projekts mit aktivierter „Cloud Speech-to-Text API“
    google_stt_api_key: str = ""  # leer = GEMINI_API_KEY (klappt, wenn dort die Speech-API freigeschaltet ist)
    google_stt_model: str = "latest_short"
    voice_pipeline_pause_ms: int = 700  # so lange Stille nach dem Sprechen, dann gilt der Satz als fertig (die Erkennung beginnt)
    # Schnelle Kette (Einstellungen → Stella → Schnell): nach dieser Pause fragt smart-turn, ob der Satz fertig ist; klingt er
    # unfertig, gilt er erst nach der längeren Pause als fertig. Schwelle: ab dieser Wahrscheinlichkeit „fertig“.
    voice_fast_vad_silence_ms: int = 300  # Server-VAD (Lautsprecher, Browser): so kurz, weil smart-turn danach entscheidet
    voice_fast_pause_ms: int = 450
    voice_fast_fallback_ms: int = 2800  # klingt der Satz unfertig: so lange Stille, bis er trotzdem gilt
    voice_fast_turn_threshold: float = 0.8  # ab so sicher gilt der Satz sofort als fertig
    voice_fast_max_tokens: int = 220  # Deckel pro Antwort (Kosten)
    voice_brain_idle_min: int = 20  # Claude-Prozess eines Gesprächs, das nichts mehr tut, wird danach beendet

    @property
    def model_list(self) -> list[str]:
        return [m.strip() for m in self.models.split(",") if m.strip()]

    @property
    def cf_ai_account(self) -> str:
        return (self.cloudflare_ai_account_id or self.cloudflare_account_id).strip()

    @property
    def cf_ai_token(self) -> str:
        return (self.cloudflare_ai_token or self.cloudflare_api_token).strip()

    @property
    def browser_token(self) -> str:
        return (self.cloudflare_browser_token or self.cloudflare_api_token).strip()

    @property
    def google_stt_key(self) -> str:
        return (self.google_stt_api_key or self.gemini_api_key).strip()

    @property
    def voice_on(self) -> bool:
        return bool(self.voice_url and self.voice_secret)

    @property
    def db_url(self) -> str:
        if self.database_url:
            return self.database_url
        return f"sqlite+aiosqlite:///{(self.data_dir / 'ida.db').resolve().as_posix()}"

    @property
    def claude_dir(self) -> Path:
        """One sub folder per Claude account (its own login / CLAUDE_CONFIG_DIR)."""
        return self.data_dir / "claude"

    @property
    def sandbox_dir(self) -> Path:
        """Empty working dir for CLI runs (no project files, no git)."""
        return self.data_dir / "sandbox"


    @property
    def projects_dir(self) -> Path:
        """One folder per code project (git clone / git init)."""
        return self.data_dir / "projects"


@lru_cache
def get_settings() -> Settings:
    s = Settings()
    for d in (s.data_dir, s.claude_dir, s.sandbox_dir):
        d.mkdir(parents=True, exist_ok=True)
    return s
