//! Ortsnamen über Nominatim (OpenStreetMap): höchstens eine Anfrage pro Sekunde, Ergebnisse bleiben im geocache.
//! NOMINATIM_URL leer = aus (dann stehen in der Zeitleiste Koordinaten bzw. Bereichsnamen).

use std::time::Duration;

use serde_json::Value;

use crate::api::AppState;

const UA: &str = "IDA-Info/0.1 (self-hosted, https://github.com/L8teNever/IDA-PA)";

async fn wait_turn(st: &AppState) {
    let mut last = st.nominatim_at.lock().await;
    if let Some(t) = *last {
        let gap = Duration::from_millis(1100);
        if t.elapsed() < gap {
            tokio::time::sleep(gap - t.elapsed()).await;
        }
    }
    *last = Some(std::time::Instant::now());
}

/// Kurzer Name aus einer Nominatim-Antwort: „Name, Ort“ oder „Ort, Straße“.
pub fn short_name(v: &Value) -> Option<String> {
    let a = &v["address"];
    let town = ["city", "town", "village", "municipality", "suburb", "county"].iter().find_map(|k| a[*k].as_str()).unwrap_or("");
    let road = a["road"].as_str().or(a["pedestrian"].as_str()).unwrap_or("");
    let name = v["name"].as_str().unwrap_or("").trim();
    let out = if !name.is_empty() && name != road && name != town {
        if town.is_empty() { name.to_string() } else { format!("{name}, {town}") }
    } else if !town.is_empty() && !road.is_empty() {
        format!("{town}, {road}")
    } else if !town.is_empty() {
        town.to_string()
    } else {
        v["display_name"].as_str()?.split(", ").take(2).collect::<Vec<_>>().join(", ")
    };
    (!out.is_empty()).then(|| out.chars().take(120).collect())
}

/// Ortsname (aus dem Zwischenspeicher oder frisch von Nominatim).
pub async fn reverse(st: &AppState, lat: f64, lon: f64) -> Option<String> {
    if let Some(n) = st.store.geocache(lat, lon) {
        return Some(n);
    }
    if st.cfg.nominatim_url.is_empty() {
        return None;
    }
    wait_turn(st).await;
    let url = format!("{}/reverse", st.cfg.nominatim_url);
    let r = st
        .http
        .get(&url)
        .header("user-agent", UA)
        .query(&[("format", "jsonv2"), ("lat", &format!("{lat:.5}")), ("lon", &format!("{lon:.5}")), ("zoom", "18"), ("accept-language", "de")])
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    let v: Value = r.json().await.ok()?;
    let name = short_name(&v)?;
    st.store.geocache_set(lat, lon, &name);
    Some(name)
}

/// Adresse → (lat, lon, Name).
pub async fn search(st: &AppState, q: &str) -> Result<(f64, f64, String), String> {
    if st.cfg.nominatim_url.is_empty() {
        return Err("Adresssuche ist aus (NOMINATIM_URL leer) – bitte Koordinaten angeben".into());
    }
    wait_turn(st).await;
    let r = st
        .http
        .get(format!("{}/search", st.cfg.nominatim_url))
        .header("user-agent", UA)
        .query(&[("format", "jsonv2"), ("q", q), ("limit", "1"), ("accept-language", "de"), ("addressdetails", "1")])
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("Adresssuche nicht erreichbar: {e}"))?;
    let v: Value = r.json().await.map_err(|_| "Adresssuche: unlesbare Antwort".to_string())?;
    let hit = v.as_array().and_then(|a| a.first()).ok_or_else(|| format!("Adresse „{q}“ nicht gefunden"))?;
    let lat: f64 = hit["lat"].as_str().and_then(|s| s.parse().ok()).ok_or("Adresssuche: keine Koordinaten")?;
    let lon: f64 = hit["lon"].as_str().and_then(|s| s.parse().ok()).ok_or("Adresssuche: keine Koordinaten")?;
    Ok((lat, lon, short_name(hit).unwrap_or_else(|| q.to_string())))
}

/// Hintergrund: Aufenthalte ohne Bereich bekommen nach und nach ihren Ortsnamen; dazu Orte, nach denen gerade gefragt wurde.
pub async fn worker(st: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if st.cfg.nominatim_url.is_empty() {
            continue;
        }
        let job = st.geo_queue.lock().await.pop_front();
        if let Some((lat, lon)) = job {
            reverse(&st, lat, lon).await;
            continue;
        }
        for (id, lat, lon) in st.store.segments_without_place(1) {
            if let Some(n) = reverse(&st, lat, lon).await {
                st.store.set_segment_place(id, &n);
            } else {
                st.store.set_segment_place(id, ""); // nicht endlos neu versuchen
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names() {
        let v = json!({"name": "Berufskolleg", "address": {"town": "Winnenden", "road": "Albertviller Straße"}});
        assert_eq!(short_name(&v).as_deref(), Some("Berufskolleg, Winnenden"));
        let v = json!({"name": "", "address": {"city": "Stuttgart", "road": "Königstraße"}});
        assert_eq!(short_name(&v).as_deref(), Some("Stuttgart, Königstraße"));
        let v = json!({"display_name": "A, B, C"});
        assert_eq!(short_name(&v).as_deref(), Some("A, B"));
    }
}
