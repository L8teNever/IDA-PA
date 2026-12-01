//! Speicher (`info.db`, SQLite WAL): Geräte, Positionen, Zustandswechsel, Zeitleiste, Bereiche, Abfragen, Ortsnamen.
//! Alles läuft über eine Verbindung hinter einem Mutex – die Datenmengen sind klein (ein Handy, ein paar Tausend Zeilen am Tag).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::geo::{self, Zone};
use crate::timeline::{self, Pt, Segment};

pub const MIN: i64 = 60_000;
pub const HOUR: i64 = 60 * MIN;
pub const DAY: i64 = 24 * HOUR;
/// Wechsel, die älter sind (z. B. aus der Warteschlange eines Handys ohne Netz), lösen nichts mehr aus.
pub const EVENT_MAX_AGE: i64 = 15 * MIN;

const SCHEMA: &str = r#"
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS devices (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, secret_hash TEXT NOT NULL UNIQUE, fcm_token TEXT,
  created INTEGER NOT NULL, last_seen INTEGER, app_version TEXT, info TEXT NOT NULL DEFAULT '{}',
  last TEXT NOT NULL DEFAULT '{}', finalized_until INTEGER NOT NULL DEFAULT 0, last_precise INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS pair_codes (code TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', expires INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS positions (
  device TEXT NOT NULL, t INTEGER NOT NULL, lat REAL NOT NULL, lon REAL NOT NULL, acc REAL, speed REAL, alt REAL, src TEXT,
  PRIMARY KEY (device, t)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS states (
  device TEXT NOT NULL, key TEXT NOT NULL, t INTEGER NOT NULL, value TEXT NOT NULL,
  PRIMARY KEY (device, key, t)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS states_t ON states(device, t);
CREATE TABLE IF NOT EXISTS segments (
  id INTEGER PRIMARY KEY, device TEXT NOT NULL, kind TEXT NOT NULL, start INTEGER NOT NULL, end INTEGER NOT NULL,
  lat REAL NOT NULL, lon REAL NOT NULL, zone_id TEXT, activity TEXT, distance_m REAL NOT NULL DEFAULT 0, points INTEGER NOT NULL DEFAULT 0,
  from_lat REAL, from_lon REAL, to_lat REAL, to_lon REAL, place TEXT);
CREATE INDEX IF NOT EXISTS segments_t ON segments(device, start);
CREATE TABLE IF NOT EXISTS routes (
  device TEXT NOT NULL, start INTEGER NOT NULL, end INTEGER NOT NULL, geom TEXT, t INTEGER NOT NULL,
  PRIMARY KEY (device, start, end)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS zones (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, color TEXT NOT NULL DEFAULT '', icon TEXT NOT NULL DEFAULT '', kind TEXT NOT NULL,
  lat REAL NOT NULL, lon REAL NOT NULL, radius REAL NOT NULL DEFAULT 0, points TEXT NOT NULL DEFAULT '[]',
  created_by TEXT NOT NULL DEFAULT '', updated INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS requests (
  id TEXT PRIMARY KEY, device TEXT NOT NULL, t INTEGER NOT NULL, by TEXT NOT NULL, level TEXT NOT NULL,
  status TEXT NOT NULL, answered INTEGER, note TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS requests_t ON requests(t);
CREATE TABLE IF NOT EXISTS geocache (k TEXT PRIMARY KEY, name TEXT NOT NULL, t INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS places (
  name TEXT NOT NULL, lat REAL NOT NULL, lon REAL NOT NULL, cls TEXT NOT NULL, code TEXT NOT NULL, pop INTEGER NOT NULL DEFAULT 0, cell INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS places_cell ON places(cell);
CREATE INDEX IF NOT EXISTS places_name ON places(name COLLATE NOCASE);
"#;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn random_id(n: usize) -> String {
    use rand::Rng;
    const A: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut r = rand::thread_rng();
    (0..n).map(|_| A[r.gen_range(0..A.len())] as char).collect()
}

pub fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

#[derive(Debug, Clone, Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created: i64,
    pub last_seen: Option<i64>,
    pub app_version: Option<String>,
    pub push: bool,
    pub info: Value,
    pub last: Value,
}

/// Eine gemeldete Position vom Handy.
#[derive(Debug, Clone, Deserialize)]
pub struct InPoint {
    pub t: i64,
    pub lat: f64,
    pub lon: f64,
    #[serde(default)]
    pub acc: Option<f64>,
    #[serde(default)]
    pub speed: Option<f64>,
    #[serde(default)]
    pub alt: Option<f64>,
    #[serde(default)]
    pub src: Option<String>,
}

/// Ein gemeldeter Zustand: Aktivität, Akku, Laden, Bildschirm, WLAN, Bluetooth …
#[derive(Debug, Clone, Deserialize)]
pub struct InState {
    pub t: i64,
    pub key: String,
    pub value: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Report {
    #[serde(default)]
    pub points: Vec<InPoint>,
    #[serde(default)]
    pub states: Vec<InState>,
    /// Kurzform: {t, activity, battery, charging, screen, wifi, bt, …} – wird zu states
    #[serde(default)]
    pub state: Option<serde_json::Map<String, Value>>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub app_version: Option<String>,
    #[serde(default)]
    pub info: Option<Value>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Change {
    pub t: i64,
    /// activity, battery, charging, screen, wifi, bt, … oder zone_enter / zone_leave
    pub key: String,
    pub old: Option<String>,
    pub new: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zone_name: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct ReportResult {
    pub points: usize,
    pub states: usize,
    pub changes: Vec<Change>,
    pub zones_version: i64,
}

/// Erlaubte Zustands-Schlüssel und ihre Form.
fn norm_state(key: &str, v: &Value) -> Option<(String, String)> {
    let key = key.trim().to_lowercase();
    if key.is_empty() || key.len() > 24 || !key.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit()) {
        return None;
    }
    if matches!(key.as_str(), "t" | "zone" | "zone_enter" | "zone_leave") {
        return None;
    }
    let text = match v {
        Value::Null => String::new(),
        Value::Bool(b) => (if *b { "on" } else { "off" }).into(),
        Value::Number(n) => {
            if key == "battery" {
                format!("{}", n.as_f64().unwrap_or(0.0).round().clamp(0.0, 100.0) as i64)
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.trim().chars().take(200).collect(),
        Value::Array(a) => {
            let mut xs: Vec<String> = a.iter().filter_map(|x| x.as_str().map(|s| s.trim().chars().take(60).collect())).collect();
            xs.sort();
            xs.join(", ").chars().take(400).collect()
        }
        Value::Object(_) => return None,
    };
    let text = match key.as_str() {
        "activity" => timeline::norm_activity(&text),
        "charging" | "screen" | "power_save" | "headphones" => match text.to_lowercase().as_str() {
            "1" | "true" | "on" | "an" | "ja" => "on".into(),
            "" => return None,
            _ => "off".into(),
        },
        _ => text,
    };
    Some((key, text))
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { conn: Mutex::new(conn) })
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        Store { conn: Mutex::new(conn) }
    }

    pub fn c(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------------- kv ----------------
    pub fn kv(&self, k: &str) -> Option<String> {
        self.c().query_row("SELECT v FROM kv WHERE k=?1", [k], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn kv_set(&self, k: &str, v: &str) {
        let c = self.c();
        let _ = if v.is_empty() {
            c.execute("DELETE FROM kv WHERE k=?1", [k])
        } else {
            c.execute("INSERT OR REPLACE INTO kv (k, v) VALUES (?1, ?2)", [k, v])
        };
    }

    // ---------------- Geräte ----------------
    pub fn create_pair_code(&self, name: &str, now: i64) -> (String, i64) {
        let code = random_id(8);
        let exp = now + 10 * MIN;
        let c = self.c();
        let _ = c.execute("DELETE FROM pair_codes WHERE expires < ?1", [now]);
        let _ = c.execute("INSERT INTO pair_codes (code, name, expires) VALUES (?1, ?2, ?3)", params![code, name, exp]);
        (code, exp)
    }

    /// Einmal-Code einlösen → (Geräte-id, Schlüssel). Der Schlüssel wird nur hier einmal herausgegeben.
    pub fn pair(&self, code: &str, name: &str, fcm: Option<&str>, now: i64) -> Option<(String, String)> {
        let c = self.c();
        let row: Option<String> = c
            .query_row("SELECT name FROM pair_codes WHERE code=?1 AND expires >= ?2", params![code.trim().to_lowercase(), now], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        let preset = row?;
        let _ = c.execute("DELETE FROM pair_codes WHERE code=?1", [code.trim().to_lowercase()]);
        let id = random_id(10);
        let secret = format!("{}{}", random_id(24), random_id(24));
        let name = if !name.trim().is_empty() { name.trim() } else if !preset.is_empty() { preset.as_str() } else { "Handy" };
        let name: String = name.chars().take(60).collect();
        c.execute(
            "INSERT INTO devices (id, name, secret_hash, fcm_token, created) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, name, sha256_hex(&secret), fcm.filter(|s| !s.is_empty()), now],
        )
        .ok()?;
        Some((id, secret))
    }

    /// Geräteschlüssel → Geräte-id.
    pub fn device_by_secret(&self, secret: &str) -> Option<String> {
        if secret.len() < 20 {
            return None;
        }
        self.c()
            .query_row("SELECT id FROM devices WHERE secret_hash=?1", [sha256_hex(secret)], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn secret_hash(&self, id: &str) -> Option<String> {
        self.c().query_row("SELECT secret_hash FROM devices WHERE id=?1", [id], |r| r.get(0)).optional().ok().flatten()
    }

    fn row_device(r: &rusqlite::Row) -> rusqlite::Result<Device> {
        let info: String = r.get(6)?;
        let last: String = r.get(7)?;
        let fcm: Option<String> = r.get(5)?;
        Ok(Device {
            id: r.get(0)?,
            name: r.get(1)?,
            created: r.get(2)?,
            last_seen: r.get(3)?,
            app_version: r.get(4)?,
            push: fcm.map(|s| !s.is_empty()).unwrap_or(false),
            info: serde_json::from_str(&info).unwrap_or(json!({})),
            last: serde_json::from_str(&last).unwrap_or(json!({})),
        })
    }

    const DEV_COLS: &'static str = "id, name, created, last_seen, app_version, fcm_token, info, last";

    pub fn devices(&self) -> Vec<Device> {
        let c = self.c();
        let mut st = c.prepare(&format!("SELECT {} FROM devices ORDER BY COALESCE(last_seen, created) DESC", Self::DEV_COLS)).unwrap();
        st.query_map([], Self::row_device).unwrap().filter_map(Result::ok).collect()
    }

    /// Gerät per id oder Name; leer = das zuletzt aktive.
    pub fn device(&self, key: &str) -> Option<Device> {
        let key = key.trim();
        let all = self.devices();
        if key.is_empty() {
            return all.into_iter().next();
        }
        let lk = key.to_lowercase();
        all.iter().find(|d| d.id == key).or_else(|| all.iter().find(|d| d.name.to_lowercase() == lk)).cloned()
    }

    pub fn fcm_token(&self, id: &str) -> Option<String> {
        self.c()
            .query_row("SELECT fcm_token FROM devices WHERE id=?1", [id], |r| r.get::<_, Option<String>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten()
            .filter(|s| !s.is_empty())
    }

    pub fn set_fcm(&self, id: &str, token: &str) {
        let _ = self.c().execute("UPDATE devices SET fcm_token=?2 WHERE id=?1", params![id, token.trim()]);
    }

    pub fn rename_device(&self, id: &str, name: &str) -> bool {
        let name: String = name.trim().chars().take(60).collect();
        !name.is_empty() && self.c().execute("UPDATE devices SET name=?2 WHERE id=?1", params![id, name]).unwrap_or(0) > 0
    }

    pub fn delete_device(&self, id: &str) -> bool {
        let c = self.c();
        for t in ["positions", "states", "segments", "requests", "routes"] {
            let _ = c.execute(&format!("DELETE FROM {t} WHERE device=?1"), [id]);
        }
        c.execute("DELETE FROM devices WHERE id=?1", [id]).unwrap_or(0) > 0
    }

    pub fn last_precise(&self, id: &str) -> i64 {
        self.c().query_row("SELECT last_precise FROM devices WHERE id=?1", [id], |r| r.get(0)).unwrap_or(0)
    }

    pub fn set_last_precise(&self, id: &str, t: i64) {
        let _ = self.c().execute("UPDATE devices SET last_precise=?2 WHERE id=?1", params![id, t]);
    }

    // ---------------- Bereiche ----------------
    pub fn zones(&self) -> Vec<Zone> {
        let c = self.c();
        let mut st = c.prepare("SELECT id, name, color, icon, kind, lat, lon, radius, points FROM zones ORDER BY name COLLATE NOCASE").unwrap();
        st.query_map([], |r| {
            let pts: String = r.get(8)?;
            Ok(Zone {
                id: r.get(0)?,
                name: r.get(1)?,
                color: r.get(2)?,
                icon: r.get(3)?,
                kind: r.get(4)?,
                lat: r.get(5)?,
                lon: r.get(6)?,
                radius: r.get(7)?,
                points: serde_json::from_str(&pts).unwrap_or_default(),
            })
        })
        .unwrap()
        .filter_map(Result::ok)
        .collect()
    }

    pub fn zone(&self, key: &str) -> Option<Zone> {
        let lk = key.trim().to_lowercase();
        let zs = self.zones();
        zs.iter().find(|z| z.id == key.trim()).or_else(|| zs.iter().find(|z| z.name.to_lowercase() == lk)).cloned()
    }

    pub fn zones_version(&self) -> i64 {
        self.kv("zones_version").and_then(|v| v.parse().ok()).unwrap_or(0)
    }

    fn bump_zones(&self) -> i64 {
        let v = self.zones_version() + 1;
        self.kv_set("zones_version", &v.to_string());
        v
    }

    /// Prüft und speichert einen Bereich (neu, wenn id leer). Kreis: lat/lon/radius; Fläche: points (mind. 3).
    pub fn save_zone(&self, mut z: Zone, by: &str) -> Result<Zone, String> {
        z.name = z.name.trim().chars().take(60).collect();
        if z.name.is_empty() {
            return Err("Name fehlt".into());
        }
        if z.kind == "polygon" {
            if z.points.len() < 3 || z.points.len() > 200 {
                return Err("Fläche: 3 bis 200 Punkte".into());
            }
            if z.points.iter().any(|p| !valid(p[0], p[1])) {
                return Err("Fläche: ungültige Koordinaten".into());
            }
            let (lat, lon) = geo::centroid(&z.points);
            z.lat = lat;
            z.lon = lon;
            z.radius = 0.0;
        } else {
            z.kind = "circle".into();
            z.points.clear();
            if !valid(z.lat, z.lon) {
                return Err("Mitte: ungültige Koordinaten".into());
            }
            if !(10.0..=50_000.0).contains(&z.radius) {
                return Err("Radius: 10 m bis 50 km".into());
            }
        }
        z.color = z.color.trim().chars().take(20).collect();
        z.icon = z.icon.trim().chars().take(40).collect();
        let dup = self.zones().into_iter().any(|o| o.id != z.id && o.name.to_lowercase() == z.name.to_lowercase());
        if dup {
            return Err(format!("Es gibt schon einen Bereich „{}“", z.name));
        }
        if z.id.is_empty() {
            z.id = random_id(8);
        }
        self.c()
            .execute(
                "INSERT INTO zones (id, name, color, icon, kind, lat, lon, radius, points, created_by, updated) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                 ON CONFLICT(id) DO UPDATE SET name=?2, color=?3, icon=?4, kind=?5, lat=?6, lon=?7, radius=?8, points=?9, updated=?11",
                params![z.id, z.name, z.color, z.icon, z.kind, z.lat, z.lon, z.radius, serde_json::to_string(&z.points).unwrap(), by, now_ms()],
            )
            .map_err(|e| e.to_string())?;
        self.bump_zones();
        Ok(z)
    }

    pub fn delete_zone(&self, id: &str) -> bool {
        let n = self.c().execute("DELETE FROM zones WHERE id=?1", [id]).unwrap_or(0);
        if n > 0 {
            self.bump_zones();
        }
        n > 0
    }

    // ---------------- Empfang ----------------
    /// Verarbeitet eine Meldung vom Handy: Positionen speichern, Bereiche bestimmen, Zustandswechsel festhalten.
    pub fn report(&self, device: &str, rep: Report, now: i64) -> ReportResult {
        let zones = self.zones();
        let zones_version = self.zones_version();
        let c = self.c();
        let last_json: String = c.query_row("SELECT last FROM devices WHERE id=?1", [device], |r| r.get(0)).unwrap_or_else(|_| "{}".into());
        let mut last: Value = serde_json::from_str(&last_json).unwrap_or(json!({}));
        if !last.is_object() {
            last = json!({});
        }
        let mut out = ReportResult { zones_version, ..Default::default() };
        let tx = c.unchecked_transaction().expect("Transaktion");

        // Positionen
        let mut pts: Vec<InPoint> = rep.points.into_iter().filter(|p| valid(p.lat, p.lon) && p.t > now - 366 * DAY && p.t <= now + 5 * MIN).collect();
        pts.sort_by_key(|p| p.t);
        let last_pos_t = last["pos"]["t"].as_i64().unwrap_or(0);
        let mut zone_ids: Vec<String> = last["zones"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        zone_ids.retain(|id| zones.iter().any(|z| &z.id == id));
        let mut min_t = i64::MAX;
        // Zeitpunkt der neuesten Messung (nicht des Uploads): danach richtet sich „frisch“ bei „Jetzt abfragen“
        let mut data_t = last["data_t"].as_i64().unwrap_or(0);
        for p in &pts {
            let n = tx
                .execute(
                    "INSERT OR IGNORE INTO positions (device, t, lat, lon, acc, speed, alt, src) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![device, p.t, p.lat, p.lon, p.acc.map(|a| a.clamp(0.0, 100_000.0)), p.speed, p.alt, p.src.as_deref().map(|s| s.chars().take(16).collect::<String>())],
                )
                .unwrap_or(0);
            if n == 0 {
                continue;
            }
            out.points += 1;
            min_t = min_t.min(p.t);
            data_t = data_t.max(p.t);
            if p.t < last_pos_t {
                continue; // nachgereicht: zählt für Verlauf und Zeitleiste, nicht für den jetzigen Bereich
            }
            // Bereiche mit Toleranz beim Verlassen
            let inside: Vec<String> = geo::zones_at(&zones, p.lat, p.lon, &zone_ids, geo::hysteresis(p.acc)).iter().map(|z| z.id.clone()).collect();
            let mut changed = false;
            for id in inside.iter().filter(|id| !zone_ids.contains(id)) {
                changed = true;
                out.changes.push(Change { t: p.t, key: "zone_enter".into(), old: None, new: Some(id.clone()), zone_id: Some(id.clone()), zone_name: zones.iter().find(|z| &z.id == id).map(|z| z.name.clone()) });
            }
            for id in zone_ids.iter().filter(|id| !inside.contains(id)) {
                changed = true;
                out.changes.push(Change { t: p.t, key: "zone_leave".into(), old: Some(id.clone()), new: None, zone_id: Some(id.clone()), zone_name: zones.iter().find(|z| &z.id == id).map(|z| z.name.clone()) });
            }
            if changed {
                let v = inside.join(",");
                let _ = tx.execute("INSERT OR REPLACE INTO states (device, key, t, value) VALUES (?1, 'zone', ?2, ?3)", params![device, p.t, v]);
                last["zones_since"] = json!(p.t);
            }
            zone_ids = inside;
            last["pos"] = json!({"t": p.t, "lat": p.lat, "lon": p.lon, "acc": p.acc, "speed": p.speed, "src": p.src});
        }
        last["zones"] = json!(zone_ids);

        // Zustände
        let mut states: Vec<(i64, String, String)> = vec![];
        for s in &rep.states {
            if let Some((k, v)) = norm_state(&s.key, &s.value) {
                states.push((s.t, k, v));
            }
        }
        if let Some(m) = &rep.state {
            let t = m.get("t").and_then(|v| v.as_i64()).unwrap_or(now);
            for (k, v) in m {
                if let Some((k, v)) = norm_state(k, v) {
                    states.push((t, k, v));
                }
            }
        }
        states.retain(|s| s.0 > now - 366 * DAY && s.0 <= now + 5 * MIN);
        states.sort_by_key(|s| s.0);
        if !last["states"].is_object() {
            last["states"] = json!({});
        }
        for (t, k, v) in states {
            let prev = last["states"][&k].clone();
            let prev_v = prev["v"].as_str().map(String::from);
            let prev_t = prev["t"].as_i64().unwrap_or(0);
            if t < prev_t {
                // nachgereicht: nur in den Verlauf, wenn es sich vom Stand davor unterscheidet
                let before: Option<String> = tx
                    .query_row("SELECT value FROM states WHERE device=?1 AND key=?2 AND t<?3 ORDER BY t DESC LIMIT 1", params![device, k, t], |r| r.get(0))
                    .optional()
                    .ok()
                    .flatten();
                if before.as_deref() != Some(v.as_str()) {
                    let _ = tx.execute("INSERT OR IGNORE INTO states (device, key, t, value) VALUES (?1,?2,?3,?4)", params![device, k, t, v]);
                    out.states += 1;
                    if k == "activity" {
                        min_t = min_t.min(t);
                    }
                }
                continue;
            }
            data_t = data_t.max(t);
            if prev_v.as_deref() == Some(v.as_str()) {
                last["states"][&k]["seen"] = json!(t);
                continue;
            }
            let _ = tx.execute("INSERT OR REPLACE INTO states (device, key, t, value) VALUES (?1,?2,?3,?4)", params![device, k, t, v]);
            out.states += 1;
            if k == "activity" {
                min_t = min_t.min(t);
            }
            out.changes.push(Change { t, key: k.clone(), old: prev_v, new: Some(v.clone()), zone_id: None, zone_name: None });
            last["states"][&k] = json!({"v": v, "t": t, "seen": t});
        }

        last["data_t"] = json!(data_t);

        // Zeitleiste: Nachgereichtes vor dem schon Gespeicherten → ab dort neu rechnen
        if min_t != i64::MAX {
            let fu: i64 = tx.query_row("SELECT finalized_until FROM devices WHERE id=?1", [device], |r| r.get(0)).unwrap_or(0);
            if min_t < fu {
                let first: Option<i64> = tx
                    .query_row("SELECT MIN(start) FROM segments WHERE device=?1 AND end >= ?2", params![device, min_t], |r| r.get(0))
                    .unwrap_or(None);
                let _ = tx.execute("DELETE FROM segments WHERE device=?1 AND end >= ?2", params![device, min_t]);
                let nfu = first.unwrap_or(min_t).min(min_t).min(fu);
                let _ = tx.execute("UPDATE devices SET finalized_until=?2 WHERE id=?1", params![device, nfu]);
            }
        }

        let _ = tx.execute(
            "UPDATE devices SET last=?2, last_seen=?3, app_version=COALESCE(?4, app_version), info=COALESCE(?5, info) WHERE id=?1",
            params![device, last.to_string(), now, rep.app_version.map(|s| s.chars().take(40).collect::<String>()), rep.info.filter(|v| v.is_object()).map(|v| v.to_string())],
        );
        let _ = tx.commit();
        out.changes.sort_by_key(|c| c.t);
        out
    }

    // ---------------- Abfragen ----------------
    pub fn positions(&self, device: &str, from: i64, to: i64, limit: usize) -> Vec<(Pt, Option<f64>, Option<String>)> {
        let c = self.c();
        let mut st = c.prepare("SELECT t, lat, lon, acc, speed, src FROM positions WHERE device=?1 AND t>=?2 AND t<=?3 ORDER BY t").unwrap();
        let rows: Vec<_> = st
            .query_map(params![device, from, to], |r| Ok((Pt { t: r.get(0)?, lat: r.get(1)?, lon: r.get(2)?, acc: r.get(3)? }, r.get(4)?, r.get(5)?)))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        if rows.len() <= limit || limit == 0 {
            return rows;
        }
        // gleichmäßig ausdünnen, erster und letzter Punkt bleiben
        let step = rows.len() as f64 / limit as f64;
        let mut out: Vec<_> = (0..limit).map(|i| rows[(i as f64 * step) as usize].clone()).collect();
        if let Some(l) = rows.last() {
            out.push(l.clone());
        }
        out
    }

    /// Wechsel eines Schlüssels; dazu der Stand direkt vor `from` (damit der Verlauf am Anfang nicht leer ist).
    pub fn states(&self, device: &str, key: &str, from: i64, to: i64) -> Vec<(i64, String)> {
        let c = self.c();
        let before: Option<(i64, String)> = c
            .query_row("SELECT t, value FROM states WHERE device=?1 AND key=?2 AND t<?3 ORDER BY t DESC LIMIT 1", params![device, key, from], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .ok()
            .flatten();
        let mut st = c.prepare("SELECT t, value FROM states WHERE device=?1 AND key=?2 AND t>=?3 AND t<=?4 ORDER BY t").unwrap();
        let mut out: Vec<(i64, String)> = before.into_iter().collect();
        out.extend(st.query_map(params![device, key, from, to], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().filter_map(Result::ok));
        out
    }

    pub fn state_keys(&self, device: &str) -> Vec<String> {
        let c = self.c();
        let mut st = c.prepare("SELECT DISTINCT key FROM states WHERE device=?1 ORDER BY key").unwrap();
        st.query_map([device], |r| r.get(0)).unwrap().filter_map(Result::ok).collect()
    }

    // ---------------- Zeitleiste ----------------
    /// Rechnet ab `finalized_until` und speichert alles, was sicher fertig ist. Offen bleiben der letzte Abschnitt,
    /// alles aus der letzten halben Stunde und – wenn der letzte ein Weg ist – der Aufenthalt davor.
    /// → (gespeicherte Zahl, ungespeicherter Rest)
    pub fn finalize(&self, device: &str, now: i64) -> (usize, Vec<Segment>) {
        let zones = self.zones();
        let fu: i64 = self.c().query_row("SELECT finalized_until FROM devices WHERE id=?1", [device], |r| r.get(0)).unwrap_or(0);
        let pts: Vec<Pt> = self.positions(device, fu, now + 5 * MIN, 0).into_iter().map(|x| x.0).collect();
        let acts = self.states(device, "activity", fu, now + 5 * MIN);
        let segs = timeline::compute(&pts, &acts, &zones, now);
        if segs.len() < 2 {
            return (0, segs);
        }
        let mut idx = segs.len() - 1;
        while idx > 0 && segs[idx - 1].end > now - 30 * MIN {
            idx -= 1;
        }
        if idx > 0 && segs[idx].kind == "trip" {
            idx -= 1;
        }
        if idx == 0 {
            return (0, segs);
        }
        let c = self.c();
        let tx = c.unchecked_transaction().expect("Transaktion");
        for s in &segs[..idx] {
            let _ = tx.execute(
                "INSERT INTO segments (device, kind, start, end, lat, lon, zone_id, activity, distance_m, points, from_lat, from_lon, to_lat, to_lon)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![device, s.kind, s.start, s.end, s.lat, s.lon, s.zone_id, s.activity, s.distance_m, s.points as i64,
                        s.from.map(|p| p[0]), s.from.map(|p| p[1]), s.to.map(|p| p[0]), s.to.map(|p| p[1])],
            );
        }
        let _ = tx.execute("UPDATE devices SET finalized_until=?2 WHERE id=?1", params![device, segs[idx].start]);
        let _ = tx.commit();
        (idx, segs[idx..].to_vec())
    }

    /// Zeitleiste [from, to]: gespeicherte Abschnitte + frisch gerechneter Rest. → (Abschnitt, gespeicherter Ortsname)
    pub fn timeline(&self, device: &str, from: i64, to: i64, now: i64) -> Vec<(Segment, Option<String>)> {
        let (_, tail) = self.finalize(device, now);
        let c = self.c();
        let mut st = c
            .prepare(
                "SELECT kind, start, end, lat, lon, zone_id, activity, distance_m, points, from_lat, from_lon, to_lat, to_lon, place
                 FROM segments WHERE device=?1 AND end>=?2 AND start<=?3 ORDER BY start",
            )
            .unwrap();
        let mut out: Vec<(Segment, Option<String>)> = st
            .query_map(params![device, from, to], |r| {
                let fl: Option<f64> = r.get(9)?;
                let fo: Option<f64> = r.get(10)?;
                let tl: Option<f64> = r.get(11)?;
                let to_: Option<f64> = r.get(12)?;
                Ok((
                    Segment {
                        kind: r.get(0)?,
                        start: r.get(1)?,
                        end: r.get(2)?,
                        lat: r.get(3)?,
                        lon: r.get(4)?,
                        zone_id: r.get(5)?,
                        activity: r.get(6)?,
                        distance_m: r.get(7)?,
                        points: r.get::<_, i64>(8)? as usize,
                        from: fl.zip(fo).map(|(a, b)| [a, b]),
                        to: tl.zip(to_).map(|(a, b)| [a, b]),
                        open: false,
                    },
                    r.get(13)?,
                ))
            })
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        out.extend(tail.into_iter().filter(|s| s.end >= from && s.start <= to).map(|s| (s, None)));
        out
    }

    /// Rechnet die Zeitleiste neu, wenn sich ihre Berechnung geändert hat (`timeline::VERSION`) – nur so weit zurück,
    /// wie die Positionen noch vollständig sind; Älteres bleibt, wie es war. → Zahl der gelöschten Abschnitte
    pub fn recompute_if_changed(&self, now: i64, exact_days: i64) -> usize {
        let v = timeline::VERSION.to_string();
        if self.kv("timeline_version").as_deref() == Some(v.as_str()) {
            return 0;
        }
        let since = now - exact_days.max(1) * DAY;
        let c = self.c();
        let tx = c.unchecked_transaction().expect("Transaktion");
        // ab dem ersten Abschnitt, der in den genauen Zeitraum reicht
        let first: Option<i64> = tx.query_row("SELECT MIN(start) FROM segments WHERE end >= ?1", [since], |r| r.get(0)).unwrap_or(None);
        let gone = match first {
            Some(f) => {
                let n = tx.execute("DELETE FROM segments WHERE start >= ?1", [f]).unwrap_or(0);
                let _ = tx.execute("UPDATE devices SET finalized_until = MIN(finalized_until, ?1)", [f]);
                n
            }
            None => 0,
        };
        let _ = tx.execute("INSERT OR REPLACE INTO kv (k, v) VALUES ('timeline_version', ?1)", [&v]);
        let _ = tx.commit();
        gone
    }

    // ---------------- Strecken auf der Straße (roads.rs) ----------------
    /// Fertige Auto-/Fahrradfahrten ab `since` ohne Strecke (oder mit „ging nicht“ vor `retry_before`). → (Gerät, Start, Ende, Aktivität)
    pub fn trips_without_route(&self, since: i64, retry_before: i64, min_m: f64, limit: usize) -> Vec<(String, i64, i64, String)> {
        let c = self.c();
        let mut st = c
            .prepare(
                "SELECT s.device, s.start, s.end, s.activity FROM segments s
                 LEFT JOIN routes r ON r.device=s.device AND r.start=s.start AND r.end=s.end
                 WHERE s.kind='trip' AND s.activity IN ('auto','fahrrad') AND s.distance_m >= ?2 AND s.end >= ?1
                   AND (r.t IS NULL OR (r.geom IS NULL AND r.t < ?3))
                 ORDER BY s.start DESC LIMIT ?4",
            )
            .unwrap();
        st.query_map(params![since, min_m, retry_before, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .filter_map(Result::ok)
            .collect()
    }

    /// Ergebnis speichern; `None` = ging nicht (wird später noch einmal versucht).
    pub fn set_route(&self, device: &str, start: i64, end: i64, line: Option<&[[f64; 2]]>, now: i64) {
        let geom = line.map(|l| serde_json::to_string(l).unwrap_or_default());
        let _ = self.c().execute("INSERT OR REPLACE INTO routes (device, start, end, geom, t) VALUES (?1,?2,?3,?4,?5)", params![device, start, end, geom, now]);
    }

    /// Strecke auf der Straße für eine Fahrt, falls vorhanden.
    pub fn route(&self, device: &str, start: i64, end: i64) -> Option<Vec<[f64; 2]>> {
        let g: Option<String> = self
            .c()
            .query_row("SELECT geom FROM routes WHERE device=?1 AND start=?2 AND end=?3", params![device, start, end], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .flatten();
        g.and_then(|g| serde_json::from_str(&g).ok())
    }

    /// Aufenthalte ohne Bereich und ohne Ortsnamen (für den Ortsnamen-Dienst).
    pub fn segments_without_place(&self, limit: usize) -> Vec<(i64, f64, f64)> {
        let c = self.c();
        let mut st = c.prepare("SELECT id, lat, lon FROM segments WHERE kind='stay' AND place IS NULL AND zone_id IS NULL ORDER BY start DESC LIMIT ?1").unwrap();
        st.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().filter_map(Result::ok).collect()
    }

    pub fn set_segment_place(&self, id: i64, place: &str) {
        let _ = self.c().execute("UPDATE segments SET place=?2 WHERE id=?1", params![id, place]);
    }

    // ---------------- Ortsnamen ----------------
    pub fn geo_key(lat: f64, lon: f64) -> String {
        format!("{:.3},{:.3}", lat, lon)
    }

    pub fn geocache(&self, lat: f64, lon: f64) -> Option<String> {
        self.c().query_row("SELECT name FROM geocache WHERE k=?1", [Self::geo_key(lat, lon)], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn geocache_set(&self, lat: f64, lon: f64, name: &str) {
        let _ = self.c().execute("INSERT OR REPLACE INTO geocache (k, name, t) VALUES (?1, ?2, ?3)", params![Self::geo_key(lat, lon), name, now_ms()]);
    }

    // ---------------- Abfrage-Protokoll ----------------
    pub fn add_request(&self, id: &str, device: &str, by: &str, level: &str, status: &str, note: &str) {
        let _ = self.c().execute(
            "INSERT INTO requests (id, device, t, by, level, status, note) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![id, device, now_ms(), by.chars().take(40).collect::<String>(), level, status, note],
        );
    }

    pub fn finish_request(&self, id: &str, status: &str, note: &str) {
        let _ = self.c().execute("UPDATE requests SET status=?2, answered=?3, note=?4 WHERE id=?1", params![id, status, now_ms(), note]);
    }

    pub fn request_device(&self, id: &str) -> Option<String> {
        self.c().query_row("SELECT device FROM requests WHERE id=?1", [id], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn requests(&self, limit: usize) -> Vec<Value> {
        let c = self.c();
        let mut st = c
            .prepare("SELECT r.id, r.device, d.name, r.t, r.by, r.level, r.status, r.answered, r.note FROM requests r LEFT JOIN devices d ON d.id=r.device ORDER BY r.t DESC LIMIT ?1")
            .unwrap();
        st.query_map([limit as i64], |r| {
            Ok(json!({"id": r.get::<_, String>(0)?, "device": r.get::<_, String>(1)?, "device_name": r.get::<_, Option<String>>(2)?,
                      "t": r.get::<_, i64>(3)?, "by": r.get::<_, String>(4)?, "level": r.get::<_, String>(5)?, "status": r.get::<_, String>(6)?,
                      "answered": r.get::<_, Option<i64>>(7)?, "note": r.get::<_, String>(8)?}))
        })
        .unwrap()
        .filter_map(Result::ok)
        .collect()
    }

    // ---------------- Aufräumen ----------------
    /// Positionen älter als `exact_days`: höchstens eine pro 5 Minuten; älter als `keep_days` (> 0): weg.
    /// Akku-Werte älter als `exact_days`: höchstens einer pro Stunde. Abfrage-Protokoll: 90 Tage. → gelöschte Zeilen
    pub fn prune(&self, now: i64, exact_days: i64, keep_days: i64) -> usize {
        let c = self.c();
        let cut = now - exact_days.max(1) * DAY;
        let mut n = 0;
        // je Gerät und 5-Minuten-Fenster nur den ersten Punkt behalten
        n += c
            .execute(
                "DELETE FROM positions WHERE t < ?1 AND EXISTS (SELECT 1 FROM positions p2 WHERE p2.device=positions.device
                   AND p2.t/300000 = positions.t/300000 AND p2.t < positions.t)",
                [cut],
            )
            .unwrap_or(0);
        n += c
            .execute(
                "DELETE FROM states WHERE key='battery' AND t < ?1 AND EXISTS (SELECT 1 FROM states s2 WHERE s2.device=states.device
                   AND s2.key='battery' AND s2.t/3600000 = states.t/3600000 AND s2.t < states.t)",
                [cut],
            )
            .unwrap_or(0);
        if keep_days > 0 {
            n += c.execute("DELETE FROM positions WHERE t < ?1", [now - keep_days * DAY]).unwrap_or(0);
        }
        n += c.execute("DELETE FROM requests WHERE t < ?1", [now - 90 * DAY]).unwrap_or(0);
        let _ = c.execute("DELETE FROM pair_codes WHERE expires < ?1", [now]);
        n
    }
}

pub fn valid(lat: f64, lon: f64) -> bool {
    lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && !(lat == 0.0 && lon == 0.0)
}

/// Letzte Werte aller Zustände (aus devices.last) als einfache Map.
pub fn last_states(last: &Value) -> BTreeMap<String, (String, i64)> {
    let mut m = BTreeMap::new();
    if let Some(o) = last["states"].as_object() {
        for (k, v) in o {
            if let (Some(s), Some(t)) = (v["v"].as_str(), v["t"].as_i64()) {
                m.insert(k.clone(), (s.to_string(), t));
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paired(s: &Store) -> String {
        let (code, _) = s.create_pair_code("Pixel", 0);
        let (id, secret) = s.pair(&code, "", Some("fcm-1"), 1).expect("koppeln");
        assert_eq!(s.device_by_secret(&secret).as_deref(), Some(id.as_str()));
        assert!(s.pair(&code, "", None, 2).is_none(), "Code nur einmal");
        id
    }

    fn pt(t: i64, lat: f64, lon: f64) -> InPoint {
        InPoint { t, lat, lon, acc: Some(15.0), speed: None, alt: None, src: None }
    }

    #[test]
    fn pairing_and_expiry() {
        let s = Store::memory();
        let id = paired(&s);
        assert_eq!(s.device("").unwrap().id, id);
        assert_eq!(s.device("pixel").unwrap().id, id);
        assert!(s.devices()[0].push);
        let (code, _) = s.create_pair_code("", 0);
        assert!(s.pair(&code, "x", None, 11 * MIN).is_none(), "abgelaufen");
        assert!(s.device_by_secret("falsch-falsch-falsch-falsch").is_none());
    }

    #[test]
    fn zone_enter_leave_and_state_changes() {
        let s = Store::memory();
        let dev = paired(&s);
        let school = s
            .save_zone(Zone { id: String::new(), name: "Schule".into(), color: String::new(), icon: String::new(), kind: "circle".into(), lat: 48.0, lon: 9.0, radius: 100.0, points: vec![] }, "test")
            .unwrap();
        assert_eq!(s.zones_version(), 1);
        let now = 10 * DAY;
        let r = s.report(&dev, Report { points: vec![pt(now - 20 * MIN, 48.01, 9.0)], ..Default::default() }, now);
        assert_eq!(r.points, 1);
        assert!(r.changes.is_empty());
        // rein, mit Zuständen in Kurzform
        let mut st = serde_json::Map::new();
        st.insert("t".into(), json!(now - 10 * MIN));
        st.insert("activity".into(), json!("IN_VEHICLE"));
        st.insert("battery".into(), json!(63.4));
        st.insert("charging".into(), json!(false));
        let r = s.report(&dev, Report { points: vec![pt(now - 9 * MIN, 48.0, 9.0)], state: Some(st), ..Default::default() }, now);
        let keys: Vec<_> = r.changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["activity", "battery", "charging", "zone_enter"], "{:?}", r.changes);
        assert_eq!(r.changes[0].new.as_deref(), Some("auto"));
        assert_eq!(r.changes[1].new.as_deref(), Some("63"));
        assert_eq!(r.changes[3].zone_name.as_deref(), Some("Schule"));
        // gleicher Wert nochmal: kein Wechsel; am Rand (110 m) dank Toleranz noch drin
        let r = s.report(
            &dev,
            Report { points: vec![pt(now - 8 * MIN, 48.0 + 110.0 / 111_195.0, 9.0)], states: vec![InState { t: now - 8 * MIN, key: "battery".into(), value: json!(63) }], ..Default::default() },
            now,
        );
        assert!(r.changes.is_empty(), "{:?}", r.changes);
        // raus
        let r = s.report(&dev, Report { points: vec![pt(now - 5 * MIN, 48.01, 9.0)], ..Default::default() }, now);
        assert_eq!(r.changes.len(), 1);
        assert_eq!(r.changes[0].key, "zone_leave");
        assert_eq!(r.changes[0].zone_id.as_deref(), Some(school.id.as_str()));
        // Verlauf
        let z = s.states(&dev, "zone", 0, now);
        assert_eq!(z.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), vec![school.id.as_str(), ""]);
        assert_eq!(s.states(&dev, "activity", now - 5 * MIN, now).len(), 1, "Stand davor kommt mit");
        // nachgereicht (älter als der letzte Stand): in den Verlauf, aber kein Wechsel
        let r = s.report(&dev, Report { states: vec![InState { t: now - 15 * MIN, key: "activity".into(), value: json!("still") }], ..Default::default() }, now);
        assert!(r.changes.is_empty());
        assert_eq!(s.states(&dev, "activity", 0, now).len(), 2);
        // Unsinn wird ignoriert
        let r = s.report(&dev, Report { points: vec![pt(now, 0.0, 0.0), pt(now, 91.0, 9.0), pt(now + DAY, 48.0, 9.0)], ..Default::default() }, now);
        assert_eq!(r.points, 0);
    }

    #[test]
    fn zone_validation() {
        let s = Store::memory();
        let base = Zone { id: String::new(), name: "A".into(), color: String::new(), icon: String::new(), kind: "circle".into(), lat: 48.0, lon: 9.0, radius: 5.0, points: vec![] };
        assert!(s.save_zone(base.clone(), "t").is_err(), "Radius zu klein");
        let a = s.save_zone(Zone { radius: 50.0, ..base.clone() }, "t").unwrap();
        assert!(s.save_zone(Zone { radius: 50.0, name: "a".into(), ..base.clone() }, "t").is_err(), "doppelter Name");
        let poly = s.save_zone(Zone { name: "Fläche".into(), kind: "polygon".into(), points: vec![[48.0, 9.0], [48.0, 9.01], [48.01, 9.0]], ..base.clone() }, "t").unwrap();
        assert!((poly.lat - 48.00333).abs() < 0.001);
        assert_eq!(s.zone("fläche").unwrap().id, poly.id);
        assert!(s.delete_zone(&a.id));
        assert_eq!(s.zones().len(), 1);
        assert_eq!(s.zones_version(), 3);
    }

    #[test]
    fn timeline_finalizes_and_late_points_recompute() {
        let s = Store::memory();
        let dev = paired(&s);
        let day0 = 100 * DAY;
        let mut pts = vec![pt(day0, 48.0, 9.0), pt(day0 + 60 * MIN, 48.0, 9.0)];
        for i in 1..=10 {
            pts.push(pt(day0 + 60 * MIN + i * MIN, 48.0 + i as f64 * 0.01, 9.0));
        }
        pts.push(pt(day0 + 80 * MIN, 48.1, 9.0));
        let st = vec![
            InState { t: day0, key: "activity".into(), value: json!("still") },
            InState { t: day0 + 60 * MIN, key: "activity".into(), value: json!("in_vehicle") },
            InState { t: day0 + 71 * MIN, key: "activity".into(), value: json!("still") },
        ];
        s.report(&dev, Report { points: pts, states: st, ..Default::default() }, day0 + 81 * MIN);
        // viel später: Aufenthalt am Ziel bis jetzt
        let now = day0 + 300 * MIN;
        let tl = s.timeline(&dev, day0, now, now);
        let kinds: Vec<_> = tl.iter().map(|x| x.0.kind.as_str()).collect();
        assert_eq!(kinds, vec!["stay", "trip", "stay"], "{tl:#?}");
        // Gespeichert: Aufenthalt und Weg; nur der offene Aufenthalt am Ziel bleibt ungespeichert
        let saved: i64 = s.c().query_row("SELECT COUNT(*) FROM segments", [], |r| r.get(0)).unwrap();
        assert_eq!(saved, 2);
        // zweimal rechnen ergibt dasselbe
        let tl2 = s.timeline(&dev, day0, now, now);
        assert_eq!(tl.iter().map(|x| (x.0.kind.clone(), x.0.start)).collect::<Vec<_>>(), tl2.iter().map(|x| (x.0.kind.clone(), x.0.start)).collect::<Vec<_>>());
        // Nachgereichter Punkt mitten im ersten Aufenthalt → Gespeichertes ab dort wird neu gerechnet
        s.report(&dev, Report { points: vec![pt(day0 + 30 * MIN, 48.0, 9.0)], ..Default::default() }, now);
        let saved: i64 = s.c().query_row("SELECT COUNT(*) FROM segments", [], |r| r.get(0)).unwrap();
        assert_eq!(saved, 0);
        let tl3 = s.timeline(&dev, day0, now, now);
        assert_eq!(tl3.len(), 3);
        assert_eq!(tl3[0].0.points, 3);
    }

    #[test]
    fn recompute_after_version_change() {
        let s = Store::memory();
        let dev = paired(&s);
        let day0 = 100 * DAY;
        let pts = vec![pt(day0, 48.0, 9.0), pt(day0 + 60 * MIN, 48.0, 9.0), pt(day0 + 70 * MIN, 48.1, 9.0), pt(day0 + 80 * MIN, 48.2, 9.0), pt(day0 + 200 * MIN, 48.2, 9.0)];
        s.report(&dev, Report { points: pts, ..Default::default() }, day0 + 200 * MIN);
        let now = day0 + 300 * MIN;
        let before = s.timeline(&dev, day0, now, now);
        let saved: i64 = s.c().query_row("SELECT COUNT(*) FROM segments", [], |r| r.get(0)).unwrap();
        assert!(saved > 0);
        // erster Start: alte Version → alles im genauen Zeitraum neu
        assert_eq!(s.recompute_if_changed(now, 30), saved as usize);
        assert_eq!(s.c().query_row("SELECT finalized_until FROM devices", [], |r| r.get::<_, i64>(0)).unwrap(), day0);
        // zweiter Start: nichts mehr zu tun
        assert_eq!(s.recompute_if_changed(now, 30), 0);
        let after = s.timeline(&dev, day0, now, now);
        assert_eq!(before.iter().map(|x| (x.0.kind.clone(), x.0.start, x.0.end)).collect::<Vec<_>>(), after.iter().map(|x| (x.0.kind.clone(), x.0.start, x.0.end)).collect::<Vec<_>>());
    }

    #[test]
    fn prune_thins_old_positions() {
        let s = Store::memory();
        let dev = paired(&s);
        let now = 400 * DAY;
        let old = now - 40 * DAY;
        let pts: Vec<InPoint> = (0..60).map(|i| pt(old + i * MIN, 48.0, 9.0 + i as f64 * 0.0001)).collect();
        // direkt einfügen (report lehnt nichts Altes ab, aber das hier ist schneller)
        s.report(&dev, Report { points: pts, ..Default::default() }, now);
        s.report(&dev, Report { points: vec![pt(now - MIN, 48.0, 9.0)], ..Default::default() }, now);
        let before = s.positions(&dev, 0, now, 0).len();
        assert_eq!(before, 61);
        s.prune(now, 30, 0);
        let after = s.positions(&dev, 0, now, 0).len();
        assert_eq!(after, 12 + 1, "eine pro 5 Minuten + der neue");
        s.prune(now, 30, 35);
        assert_eq!(s.positions(&dev, 0, now, 0).len(), 1);
    }
}
