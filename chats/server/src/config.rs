//! Einstellungen aus Umgebungsvariablen (wie chats/app/config.py: gleiche Namen in Großbuchstaben, gleiche Standardwerte, `.env` wird gelesen).
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Settings {
    pub frontend_dir: PathBuf,
    /// MCP-Adresse von Beeper Desktop und dessen Zugangs-Token
    pub beeper_mcp_url: String,
    pub beeper_mcp_token: String,
    /// REST-API von Beeper Desktop; leer = aus der MCP-Adresse abgeleitet
    pub beeper_api_url: String,
    /// Chat, den Beeper Desktop nach dem Öffnen eines Snapchat-Chats zeigt; leer = „Note to self“
    pub beeper_park_chat: String,
    pub chats_public_url: String,
    /// Adresse der Live-App (Stella); gesetzt = Mikrofon-Knopf unten
    pub voice_public_url: String,
    pub live_poll_s: f64,
    pub live_ws: bool,
    pub live_backup_s: f64,
    pub page_size: i64,
    /// chats.db: gemerkte Nachrichten
    pub data_dir: PathBuf,
    pub korrektur_url: String,
    pub mail_url: String,
    pub igstories_url: String,
    pub whatsapp_url: String,
    pub whatsapp_token: String,
    pub whisper_url: String,
    pub google_api_url: String,
    pub google_api_token: String,
    pub ida_public_url: String,
    pub ida_url: String,
    pub push_poll_s: f64,
    pub android_package: String,
    pub beeper_ssh: String,
    pub snap_open: bool,
    pub cache_poll_s: f64,
    pub archive_poll_s: f64,
}

/// Standard für `FRONTEND_DIR`. Python: `<Repo>/frontend`, relativ zur Quelldatei (im Image `/app/frontend`). Rust: das Binary kennt
/// seinen Quellort nur beim Bauen; darum der Reihe nach der Ordner `frontend` des Bauverzeichnisses, neben/über dem Programm
/// (`<Programm>/../frontend`, `<Programm>/../../frontend`) und neben/über dem Arbeitsverzeichnis (`./frontend`, `../frontend`) –
/// der erste, in dem `chats/` liegt. Ohne Treffer der Ordner des Bauverzeichnisses (dann gibt es keine Oberfläche, wie in Python).
fn default_frontend_dir() -> PathBuf {
    let m = Path::new(env!("CARGO_MANIFEST_DIR"));
    let built = m.parent().and_then(Path::parent).unwrap_or(m).join("frontend");
    let mut candidates = vec![built.clone()];
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        candidates.push(exe_dir.join("../frontend"));
        candidates.push(exe_dir.join("../../frontend"));
    }
    candidates.push(PathBuf::from("frontend"));
    candidates.push(PathBuf::from("../frontend"));
    candidates.into_iter().find(|c| c.join("chats").is_dir()).unwrap_or(built)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            frontend_dir: default_frontend_dir(),
            beeper_mcp_url: String::new(),
            beeper_mcp_token: String::new(),
            beeper_api_url: String::new(),
            beeper_park_chat: String::new(),
            chats_public_url: String::new(),
            voice_public_url: String::new(),
            live_poll_s: 5.0,
            live_ws: true,
            live_backup_s: 45.0,
            page_size: 40,
            data_dir: PathBuf::from("/data"),
            korrektur_url: String::new(),
            mail_url: String::new(),
            igstories_url: String::new(),
            whatsapp_url: String::new(),
            whatsapp_token: String::new(),
            whisper_url: String::new(),
            google_api_url: "http://google:4571".into(),
            google_api_token: String::new(),
            ida_public_url: String::new(),
            ida_url: "http://app:8000".into(),
            push_poll_s: 10.0,
            android_package: String::new(),
            beeper_ssh: String::new(),
            snap_open: true,
            cache_poll_s: 15.0,
            archive_poll_s: 60.0,
        }
    }
}

/// pydantic-Wahrheitswerte: 1/on/t/true/y/yes und 0/off/f/false/n/no (Groß-/Kleinschreibung egal).
fn parse_bool(name: &str, v: &str) -> Result<bool, String> {
    match v.trim().to_lowercase().as_str() {
        "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
        "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
        _ => Err(format!("{name}: kein Wahrheitswert: {v:?}")),
    }
}

fn parse_f64(name: &str, v: &str) -> Result<f64, String> {
    v.trim().parse::<f64>().map_err(|_| format!("{name}: keine Zahl: {v:?}"))
}

fn parse_i64(name: &str, v: &str) -> Result<i64, String> {
    let t = v.trim();
    if let Ok(i) = t.parse::<i64>() {
        return Ok(i);
    }
    match t.parse::<f64>() {
        Ok(f) if f.fract() == 0.0 && f.is_finite() => Ok(f as i64),
        _ => Err(format!("{name}: keine ganze Zahl: {v:?}")),
    }
}

impl Settings {
    /// Aus der Prozessumgebung und `.env` im Arbeitsverzeichnis (die Umgebung gewinnt, wie bei pydantic-settings).
    pub fn from_env() -> Result<Self, String> {
        let mut vars: HashMap<String, String> = HashMap::new();
        if let Ok(iter) = dotenvy::from_path_iter(".env") {
            for (k, v) in iter.flatten() {
                vars.insert(k.to_lowercase(), v);
            }
        }
        for (k, v) in std::env::vars() {
            vars.insert(k.to_lowercase(), v);
        }
        Self::from_map(&vars)
    }

    /// Aus einer Zuordnung kleingeschriebener Namen → Werte (für Tests ohne Prozessumgebung).
    pub fn from_map(vars: &HashMap<String, String>) -> Result<Self, String> {
        let mut s = Self::default();
        let get = |k: &str| vars.get(k);
        macro_rules! text {
            ($($f:ident),*) => { $( if let Some(v) = get(stringify!($f)) { s.$f = v.clone(); } )* };
        }
        text!(
            beeper_mcp_url,
            beeper_mcp_token,
            beeper_api_url,
            beeper_park_chat,
            chats_public_url,
            voice_public_url,
            korrektur_url,
            mail_url,
            igstories_url,
            whatsapp_url,
            whatsapp_token,
            whisper_url,
            google_api_url,
            google_api_token,
            ida_public_url,
            ida_url,
            android_package,
            beeper_ssh
        );
        macro_rules! float {
            ($($f:ident),*) => { $( if let Some(v) = get(stringify!($f)) { s.$f = parse_f64(stringify!($f), v)?; } )* };
        }
        float!(live_poll_s, live_backup_s, push_poll_s, cache_poll_s, archive_poll_s);
        macro_rules! flag {
            ($($f:ident),*) => { $( if let Some(v) = get(stringify!($f)) { s.$f = parse_bool(stringify!($f), v)?; } )* };
        }
        flag!(live_ws, snap_open);
        if let Some(v) = get("page_size") {
            s.page_size = parse_i64("page_size", v)?;
        }
        if let Some(v) = get("data_dir") {
            s.data_dir = PathBuf::from(v);
        }
        if let Some(v) = get("frontend_dir") {
            s.frontend_dir = PathBuf::from(v);
        }
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(p: &[(&str, &str)]) -> HashMap<String, String> {
        p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn standardwerte_wie_python() {
        let s = Settings::from_map(&HashMap::new()).unwrap();
        assert_eq!(s.live_poll_s, 5.0);
        assert!(s.live_ws);
        assert_eq!(s.live_backup_s, 45.0);
        assert_eq!(s.page_size, 40);
        assert_eq!(s.data_dir, PathBuf::from("/data"));
        assert_eq!(s.google_api_url, "http://google:4571");
        assert_eq!(s.ida_url, "http://app:8000");
        assert_eq!(s.push_poll_s, 10.0);
        assert!(s.snap_open);
        assert_eq!(s.cache_poll_s, 15.0);
        assert_eq!(s.archive_poll_s, 60.0);
        assert!(s.frontend_dir.ends_with("frontend"));
    }

    #[test]
    fn werte_aus_umgebung() {
        let s = Settings::from_map(&map(&[
            ("live_poll_s", "0.2"),
            ("live_ws", "False"),
            ("snap_open", "no"),
            ("page_size", "25"),
            ("data_dir", "/tmp/x"),
            ("ida_url", ""),
        ]))
        .unwrap();
        assert_eq!(s.live_poll_s, 0.2);
        assert!(!s.live_ws && !s.snap_open);
        assert_eq!(s.page_size, 25);
        assert_eq!(s.data_dir, PathBuf::from("/tmp/x"));
        assert_eq!(s.ida_url, "");
        assert!(Settings::from_map(&map(&[("live_ws", "vielleicht")])).is_err());
        assert!(Settings::from_map(&map(&[("live_poll_s", "")])).is_err());
    }
}
