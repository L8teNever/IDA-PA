//! Offline-Daten: Karte (PMTiles-Datei mit OpenStreetMap-Vektordaten von Protomaps) und Ortsnamen (GeoNames).
//! Beides wird EINMAL heruntergeladen und liegt dann in /data – danach läuft die Karte ganz ohne fremde Server.
//! Die Karte schneidet `pmtiles extract` (Programm im Image) aus dem aktuellen weltweiten Protomaps-Build aus.

use std::io::Read;
use std::time::Duration;

use rusqlite::params;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::api::AppState;
use crate::db::now_ms;
use crate::geocode;

/// (id, Name, bbox west,süd,ost,nord, maxzoom, ungefähre Größe)
pub const REGIONS: &[(&str, &str, &str, u8, &str)] = &[
    ("bw", "Baden-Württemberg (volle Details)", "7.4,47.5,10.6,49.8", 15, "≈ 1 GB"),
    ("de", "Deutschland (bis Zoom 14)", "5.8,47.2,15.1,55.1", 14, "≈ 3,5 GB"),
    ("de15", "Deutschland (volle Details)", "5.8,47.2,15.1,55.1", 15, "≈ 7,4 GB"),
];

#[derive(Default, Clone, serde::Serialize)]
pub struct Job {
    pub running: bool,
    pub what: String,
    pub log: Vec<String>,
    pub error: Option<String>,
    pub started: i64,
    pub finished: i64,
}

pub fn map_file(st: &AppState) -> std::path::PathBuf {
    st.cfg.data_dir.join("map").join("karte.pmtiles")
}

fn info(st: &AppState, key: &str) -> Value {
    st.store.kv(key).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

pub fn map_info(st: &AppState) -> Value {
    if map_file(st).exists() { info(st, "map_info") } else { Value::Null }
}

pub async fn status(st: &AppState) -> Value {
    let places: i64 = st.store.c().query_row("SELECT COUNT(*) FROM places", [], |r| r.get(0)).unwrap_or(0);
    json!({
        "map": map_info(st),
        "places": if places > 0 { json!({"count": places, "at": info(st, "places_info")["at"]}) } else { Value::Null },
        "job": st.job.lock().await.clone(),
        "regions": REGIONS.iter().map(|r| json!({"id": r.0, "name": r.1, "maxzoom": r.3, "size": r.4})).collect::<Vec<_>>(),
    })
}

async fn log(st: &AppState, line: impl Into<String>) {
    let line = line.into();
    tracing::info!("Offline-Daten: {line}");
    let mut j = st.job.lock().await;
    j.log.push(line);
    if j.log.len() > 30 {
        let n = j.log.len() - 30;
        j.log.drain(..n);
    }
}

/// Startet einen Download im Hintergrund (immer nur einer gleichzeitig).
pub async fn start(st: &AppState, what: &str) -> Result<(), String> {
    let region = if what == "places" { None } else { Some(REGIONS.iter().find(|r| r.0 == what).ok_or("Unbekannte Region (bw, de, de15)")?) };
    {
        let mut j = st.job.lock().await;
        if j.running {
            return Err(format!("Es läuft schon ein Download ({})", j.what));
        }
        *j = Job { running: true, what: region.map(|r| r.1.to_string()).unwrap_or_else(|| "Ortsnamen".into()), started: now_ms(), ..Default::default() };
    }
    let st2 = st.clone();
    let what = what.to_string();
    tokio::spawn(async move {
        let res = if what == "places" { places(&st2).await } else { map(&st2, region.unwrap()).await };
        let mut j = st2.job.lock().await;
        j.running = false;
        j.finished = now_ms();
        if let Err(e) = res {
            tracing::warn!("Offline-Daten: {e}");
            j.error = Some(e);
        }
        drop(j);
        let _ = st2.events.send(json!({"type": "offline"}).to_string());
    });
    Ok(())
}

async fn map(st: &AppState, r: &(&str, &str, &str, u8, &str)) -> Result<(), String> {
    let cfg = &st.cfg;
    log(st, "suche den neuesten Karten-Stand …").await;
    let builds: Value = st
        .http
        .get(&cfg.map_builds_url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("Karten-Liste nicht erreichbar: {e}"))?
        .json()
        .await
        .map_err(|_| "Karten-Liste unlesbar".to_string())?;
    let key = builds.as_array().and_then(|a| a.iter().rev().find_map(|b| b["key"].as_str().filter(|k| k.ends_with(".pmtiles")))).ok_or("Kein Karten-Stand gefunden")?.to_string();
    let src = format!("{}/{key}", cfg.map_source_url.trim_end_matches('/'));
    let dir = cfg.data_dir.join("map");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let part = dir.join("karte.part.pmtiles");
    let _ = std::fs::remove_file(&part);
    log(st, format!("lade {} ({}) aus {key} – das dauert ein paar Minuten", r.1, r.4)).await;
    let mut child = tokio::process::Command::new(&cfg.pmtiles_bin)
        .arg("extract")
        .arg(&src)
        .arg(&part)
        .arg(format!("--bbox={}", r.2))
        .arg(format!("--maxzoom={}", r.3))
        .arg("--download-threads=4")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("pmtiles nicht startbar ({}): {e}", cfg.pmtiles_bin))?;
    let err = child.stderr.take().unwrap();
    let out = child.stdout.take().unwrap();
    let st_a = st.clone();
    let reader = tokio::spawn(async move {
        let mut lines = BufReader::new(err).lines();
        let mut last = String::new();
        while let Ok(Some(l)) = lines.next_line().await {
            // Fortschrittsbalken kommen mit \r – nur echte Meldungen ins Protokoll
            let l = l.rsplit('\r').next().unwrap_or("").trim().to_string();
            if !l.is_empty() && l != last {
                log(&st_a, l.split(".go:").last().map(|s| s.split_once(": ").map(|x| x.1).unwrap_or(s)).unwrap_or(&l).to_string()).await;
                last = l;
            }
        }
    });
    tokio::spawn(async move {
        let mut l = BufReader::new(out).lines();
        while let Ok(Some(_)) = l.next_line().await {}
    });
    let status = child.wait().await.map_err(|e| e.to_string())?;
    let _ = reader.await;
    if !status.success() {
        let _ = std::fs::remove_file(&part);
        return Err(format!("pmtiles extract ist fehlgeschlagen ({status})"));
    }
    let size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    std::fs::rename(&part, map_file(st)).map_err(|e| e.to_string())?;
    st.store.kv_set("map_info", &json!({"region": r.0, "name": r.1, "maxzoom": r.3, "build": key, "size": size, "at": now_ms()}).to_string());
    log(st, format!("fertig: {:.1} GB, die Karte läuft jetzt lokal", size as f64 / 1e9)).await;
    Ok(())
}

/// GeoNames (Zip mit einer Tabelle) → Tabelle places. Behalten: Siedlungen und Stadtteile (P), Bauwerke (S), ein paar Gebiete.
pub fn import_geonames(store: &crate::db::Store, zip_bytes: &[u8]) -> Result<usize, String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).map_err(|e| format!("Zip unlesbar: {e}"))?;
    let name = (0..z.len())
        .filter_map(|i| z.by_index(i).ok().map(|f| f.name().to_string()))
        .find(|n| n.ends_with(".txt") && !n.to_lowercase().contains("readme"))
        .ok_or("Keine Tabelle im Zip")?;
    let mut text = String::new();
    z.by_name(&name).map_err(|e| e.to_string())?.read_to_string(&mut text).map_err(|e| e.to_string())?;
    let c = store.c();
    let tx = c.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM places", []).map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM geocache", []).map_err(|e| e.to_string())?;
    tx.execute("UPDATE segments SET place=NULL WHERE place=''", []).map_err(|e| e.to_string())?;
    let mut n = 0;
    {
        let mut ins = tx.prepare("INSERT INTO places (name, lat, lon, cls, code, pop, cell) VALUES (?1,?2,?3,?4,?5,?6,?7)").map_err(|e| e.to_string())?;
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 15 {
                continue;
            }
            let (cls, code) = (f[6], f[7]);
            let keep = cls == "P" || cls == "S" || matches!(code, "PRK" | "AIRF" | "RESF" | "LK" | "RSV" | "HLL" | "MT" | "PK");
            let (Ok(lat), Ok(lon)) = (f[4].parse::<f64>(), f[5].parse::<f64>()) else { continue };
            if !keep || f[1].is_empty() {
                continue;
            }
            let pop: i64 = f[14].parse().unwrap_or(0);
            if ins.execute(params![f[1], lat, lon, cls, code, pop, geocode::cell(lat, lon)]).is_ok() {
                n += 1;
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(n)
}

async fn places(st: &AppState) -> Result<(), String> {
    let url = st.cfg.geonames_url.clone();
    if url.is_empty() {
        return Err("GEONAMES_URL ist leer".into());
    }
    log(st, format!("lade Ortsnamen ({url}) …")).await;
    let bytes = st
        .http
        .get(&url)
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|e| format!("GeoNames nicht erreichbar: {e}"))?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    log(st, format!("{:.1} MB geladen, lese ein …", bytes.len() as f64 / 1e6)).await;
    let st2 = st.clone();
    let n = tokio::task::spawn_blocking(move || import_geonames(&st2.store, &bytes)).await.map_err(|e| e.to_string())??;
    st.store.kv_set("places_info", &json!({"count": n, "at": now_ms()}).to_string());
    log(st, format!("fertig: {n} Orte und Gebäude")).await;
    Ok(())
}

/// Beim Start: fehlende Ortsnamen von selbst holen (klein), die Karte nur, wenn MAP_REGION gesetzt ist.
pub async fn autostart(st: AppState) {
    tokio::time::sleep(Duration::from_secs(5)).await;
    let places: i64 = st.store.c().query_row("SELECT COUNT(*) FROM places", [], |r| r.get(0)).unwrap_or(0);
    if places == 0 && !st.cfg.geonames_url.is_empty() {
        let _ = start(&st, "places").await;
        while st.job.lock().await.running {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    if !map_file(&st).exists() && !st.cfg.map_region.is_empty() {
        if let Err(e) = start(&st, &st.cfg.map_region.clone()).await {
            tracing::warn!("Karte nicht gestartet: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn geonames_import() {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            z.start_file("readme.txt", zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"egal").unwrap();
            z.start_file("DE.txt", zip::write::SimpleFileOptions::default()).unwrap();
            let row = |id: u32, name: &str, lat: f64, lon: f64, cls: &str, code: &str, pop: u32| {
                format!("{id}\t{name}\t{name}\t\t{lat}\t{lon}\t{cls}\t{code}\tDE\t\t01\t\t\t\t{pop}\t\t300\tEurope/Berlin\t2024-01-01\n")
            };
            z.write_all(row(1, "Winnenden", 48.8764, 9.3984, "P", "PPL", 28000).as_bytes()).unwrap();
            z.write_all(row(2, "Rems", 48.8, 9.4, "H", "STM", 0).as_bytes()).unwrap();
            z.write_all(row(3, "Bahnhof Winnenden", 48.8730, 9.3950, "S", "RSTN", 0).as_bytes()).unwrap();
            z.write_all(b"kaputt\n").unwrap();
            z.finish().unwrap();
        }
        let s = crate::db::Store::memory();
        assert_eq!(import_geonames(&s, buf.get_ref()).unwrap(), 2, "Fluss und kaputte Zeile fallen weg");
        assert_eq!(geocode::reverse(&s, 48.8731, 9.3951).as_deref(), Some("Bahnhof Winnenden, Winnenden"));
        assert!(REGIONS.iter().any(|r| r.0 == "de"));
    }
}
