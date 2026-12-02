"""Einstellungen aus Umgebungsvariablen (siehe docs/IGSTORIES.md)."""
from functools import lru_cache

from pydantic_settings import BaseSettings, SettingsConfigDict


class Settings(BaseSettings):
    model_config = SettingsConfigDict(env_file=".env", extra="ignore")

    ig_username: str = ""          # Instagram-Login (Benutzername oder E-Mail) – nur in der .env des Stacks
    ig_password: str = ""
    ig_sessionid: str = ""         # Ausweg, wenn der Passwort-Login scheitert: Cookie „sessionid“ aus dem Browser (instagram.com)
    ig_data: str = "/data"         # session.json (Sitzung + Gerät), igstories.db, media/
    ig_poll_min_s: int = 900       # Story-Leiste abrufen: zufällig zwischen min und max (wie jemand, der ab und zu die App öffnet)
    ig_poll_max_s: int = 1500
    ig_night_factor: float = 3.0   # nachts (0–7 Uhr) so viel seltener
    ig_tz: str = "Europe/Berlin"
    ig_vpn_port: int = 25344       # SOCKS5 von wireproxy (nur 127.0.0.1), wenn ein VPN-Profil gesetzt ist (Einstellungen → Instagram)
    ig_wireproxy: str = "/usr/local/bin/wireproxy"
    ig_media_keep_days: int = 3    # heruntergeladene Bilder/Videos so lange behalten (IDA Chats kopiert sie sofort zu sich)


@lru_cache
def get_settings() -> Settings:
    return Settings()
