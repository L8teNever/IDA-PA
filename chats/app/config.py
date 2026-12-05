"""Einstellungen aus Umgebungsvariablen (siehe docs/CHATS.md)."""
from functools import lru_cache
from pathlib import Path

from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_file=".env", extra="ignore")

    frontend_dir: Path = Path(__file__).resolve().parents[2] / "frontend"
    # MCP-Adresse von Beeper Desktop (die gleiche wie im Beeper-Anbieter in IDA) und dessen Zugangs-Token
    beeper_mcp_url: str = ""
    beeper_mcp_token: str = ""      # Bearer-Token (OAuth-Zugang von Beeper), wenn die Adresse allein nicht reicht
    beeper_api_url: str = ""        # REST-API von Beeper Desktop; leer = aus der MCP-Adresse abgeleitet (…/v0/mcp → …)
    beeper_park_chat: str = ""      # Chat, den Beeper Desktop nach dem Öffnen eines Snapchat-Chats zeigt; leer = „Note to self“
    chats_public_url: str = ""
    voice_public_url: str = ""      # Adresse der Live-App (Stella); gesetzt = Mikrofon-Knopf in der Leiste unten, der das Gespräch direkt startet
    live_poll_s: float = 5.0        # so oft fragt der Dienst Beeper nach Änderungen – nur solange die App irgendwo offen ist
    live_ws: bool = True            # LIVE_WS: Beepers Live-Kanal (/v1/ws) hören – Neues kommt sofort, die Abfrage oben ist nur noch Sicherheitsnetz
    live_backup_s: float = 45.0     # so oft fragt er trotzdem, solange der Live-Kanal steht (fällt er aus, gelten wieder die kurzen Abstände)
    page_size: int = 40
    data_dir: Path = Path("/data")  # chats.db: gemerkte Nachrichten (damit Gelöschtes lesbar bleibt)
    korrektur_url: str = ""         # Dienst "korrektur" (Tippfehler-Vorschläge beim Tippen); leer = aus
    mail_url: str = ""              # Dienst "mail" (intern, z. B. http://mail:8000): neue Mails nach Bestätigungscodes durchsuchen; leer = aus
    igstories_url: str = ""         # Dienst "igstories" (Instagram-Storys im Chat, Chat-Info → Instagram-Storys); leer = aus
    whatsapp_url: str = ""          # Dienst "whatsapp" (Status als Ring ums Profilbild, „online“ neben dem Namen, Einstellungen → WhatsApp); leer = aus
    whatsapp_token: str = ""        # Bearer-Token für den Dienst (WA_TOKEN dort)
    whisper_url: str = ""           # Dienst "whisper" (Sprachnachrichten lokal in Text umwandeln, Einstellungen → Sprachnachrichten); leer = nur Beeper
    google_api_url: str = "http://google:4571"   # Dienst "google" (intern): Geburtstage aus Google Kontakte (oben in der Liste, Kuchen im Chat); leer = aus
    google_api_token: str = ""      # GOOGLE_API_TOKEN des Dienstes, falls dort gesetzt
    ida_public_url: str = ""   # IDA_PUBLIC_URL: Link „IDA“ beim Chat mit Ida; leer = kein Link
    ida_url: str = "http://app:8000"  # IDA (intern): Tippfehler per Claude Haiku + Engine-Einstellung; leer = nur T5
    push_poll_s: float = 10.0       # so oft fragt er, wenn ein Handy für Benachrichtigungen angemeldet ist (App zu); 0 = keine Benachrichtigungen
    android_package: str = ""   # ANDROID_PACKAGE: Paketname der Android-App (GitHub-Variable ANDROID_PACKAGE), passend zur App in Firebase; leer = erste App in der Datei
    beeper_ssh: str = ""            # BEEPER_SSH: ssh://Benutzer:Passwort@Host:Port des Windows-Rechners mit Beeper Desktop – holt Snap-Bilder aus dessen Datenbank (snapdb.py); leer = aus
    snap_open: bool = True          # Snapchat-Snaps beim Lesen in Beeper Desktop öffnen (/v1/focus) – erst dann liefert Beeper das Bild (SNAP_OPEN=false schaltet es ab)
    cache_poll_s: float = 15.0      # so oft baut er die Chatliste auch bei geschlossener App neu, damit sie beim Öffnen sofort frisch da ist; 0 = aus
    archive_poll_s: float = 60.0    # so oft merkt sich der Dienst neue Nachrichten, auch wenn die App zu ist; 0 = aus


@lru_cache
def get_settings() -> Settings:
    return Settings()
