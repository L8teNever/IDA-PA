//! Einstellungen aus der Umgebung (.env des Stacks). Siehe docs/INFO.md → „Einrichten im Stack“.

use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub data_dir: PathBuf,
    pub frontend_dir: PathBuf,
    pub public_url: String,
    /// IDA spricht intern mit diesem Token (Bearer) – und Info schickt damit Wechsel an IDA
    pub ida_token: String,
    pub access_team: String,
    pub access_aud: String,
    /// ALLOW_OPEN=1: ohne Token/Access trotzdem offen – NUR zum Testen
    pub allow_open: bool,
    pub timezone: chrono_tz::Tz,
    /// Positionen so viele Tage vollständig, danach höchstens eine pro 5 Minuten
    pub keep_exact_days: i64,
    /// danach ganz löschen (0 = nie)
    pub keep_days: i64,
    /// Ortsnamen (GeoNames-Zip eines Landes), einmal laden, dann lokal. Leer = keine Ortsnamen
    pub geonames_url: String,
    /// Karte: Liste der Protomaps-Builds und Ort der Dateien (nur zum einmaligen Herunterladen)
    pub map_builds_url: String,
    pub map_source_url: String,
    /// Region, die beim ersten Start von selbst geladen wird (bw, de, de15; leer = nur von Hand)
    pub map_region: String,
    pub pmtiles_bin: String,
    pub ida_webhook_url: String,
    /// freier OSRM-Dienst, um Fahrten auf die Straße zu legen (anonym, siehe roads.rs); leer = aus
    pub routing_url: String,
    /// Daten jünger als das gelten als frisch (kein Wecken nötig)
    pub fresh_sec: i64,
    /// „genau“ (GPS) höchstens so oft
    pub precise_every_sec: i64,
    /// so lange wartet „Jetzt abfragen“ höchstens auf das Handy
    pub request_wait_sec: u64,
}

fn env(k: &str, d: &str) -> String {
    std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_string())
}

fn num<T: std::str::FromStr>(k: &str, d: T) -> T {
    std::env::var(k).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(d)
}

impl Config {
    pub fn from_env() -> Self {
        Config {
            port: num("PORT", 8000),
            data_dir: PathBuf::from(env("DATA_DIR", "/data")),
            frontend_dir: PathBuf::from(env("FRONTEND_DIR", "/app/frontend")),
            public_url: env("PUBLIC_URL", "").trim_end_matches('/').to_string(),
            ida_token: env("IDA_TOKEN", ""),
            access_team: env("ACCESS_TEAM", "").trim_end_matches(".cloudflareaccess.com").to_string(),
            access_aud: env("ACCESS_AUD", ""),
            allow_open: matches!(env("ALLOW_OPEN", "0").as_str(), "1" | "true" | "yes"),
            timezone: env("TIMEZONE", "Europe/Berlin").parse().unwrap_or(chrono_tz::Europe::Berlin),
            keep_exact_days: num("KEEP_EXACT_DAYS", 30),
            keep_days: num("KEEP_DAYS", 0),
            geonames_url: std::env::var("GEONAMES_URL").unwrap_or_else(|_| "https://download.geonames.org/export/dump/DE.zip".into()).trim().to_string(),
            map_builds_url: env("MAP_BUILDS_URL", "https://build-metadata.protomaps.dev/builds.json"),
            map_source_url: env("MAP_SOURCE_URL", "https://build.protomaps.com"),
            map_region: std::env::var("MAP_REGION").unwrap_or_else(|_| "bw".into()).trim().to_string(),
            pmtiles_bin: env("PMTILES_BIN", "/app/pmtiles"),
            ida_webhook_url: std::env::var("IDA_WEBHOOK_URL").unwrap_or_else(|_| "http://app:8000/api/v1/ext/info".into()).trim().to_string(),
            routing_url: std::env::var("ROUTING_URL").unwrap_or_else(|_| "https://routing.openstreetmap.de".into()).trim().trim_end_matches('/').to_string(),
            fresh_sec: num("FRESH_SEC", 120),
            precise_every_sec: num("PRECISE_EVERY_SEC", 600),
            request_wait_sec: num("REQUEST_WAIT_SEC", 30),
        }
    }

    /// Für Tests: alles lokal, offen, ohne Netz.
    #[cfg(test)]
    pub fn test(dir: &std::path::Path) -> Self {
        Config {
            port: 0,
            data_dir: dir.to_path_buf(),
            frontend_dir: dir.to_path_buf(),
            public_url: "https://info.example.com".into(),
            ida_token: "ida-secret".into(),
            access_team: String::new(),
            access_aud: String::new(),
            allow_open: false,
            timezone: chrono_tz::Europe::Berlin,
            keep_exact_days: 30,
            keep_days: 0,
            geonames_url: String::new(),
            map_builds_url: String::new(),
            map_source_url: String::new(),
            map_region: String::new(),
            pmtiles_bin: "pmtiles".into(),
            ida_webhook_url: String::new(),
            routing_url: String::new(),
            fresh_sec: 120,
            precise_every_sec: 600,
            request_wait_sec: 1,
        }
    }
}
