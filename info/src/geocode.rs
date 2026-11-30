//! Ortsnamen komplett lokal: GeoNames-Tabelle `places` in info.db (Orte, Stadtteile, Schulen, Bahnhöfe … – geladen von offline.rs).
//! Rückwärts: Punkt → „Schule, Winnenden“ / „Aalen, Unterkochen“ / „Aalen“. Vorwärts: Name → Koordinaten (nur Namen, keine Straßen).

use rusqlite::params;

use crate::db::Store;
use crate::geo;

/// Raster für die Suche: 0,02° (~2 km Nord-Süd, ~1,5 km Ost-West)
pub const CELL: f64 = 50.0;

pub fn cell(lat: f64, lon: f64) -> i64 {
    ((lat * CELL).floor() as i64) * 100_000 + (lon * CELL).floor() as i64
}

#[derive(Debug, Clone)]
pub struct Place {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

/// Orte in den Rasterfeldern um den Punkt (`ring` = so viele Felder in jede Richtung).
fn near(store: &Store, lat: f64, lon: f64, ring: i64, where_: &str) -> Vec<Place> {
    let (cy, cx) = ((lat * CELL).floor() as i64, (lon * CELL).floor() as i64);
    let cells: Vec<i64> = (-ring..=ring).flat_map(|dy| (-ring..=ring).map(move |dx| (cy + dy) * 100_000 + cx + dx)).collect();
    let list = cells.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(",");
    let c = store.c();
    let sql = format!("SELECT name, lat, lon FROM places WHERE cell IN ({list}) AND {where_}");
    let Ok(mut st) = c.prepare(&sql) else { return vec![] };
    st.query_map([], |r| Ok(Place { name: r.get(0)?, lat: r.get(1)?, lon: r.get(2)? }))
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

fn nearest(ps: Vec<Place>, lat: f64, lon: f64, max_m: f64) -> Option<(Place, f64)> {
    ps.into_iter()
        .map(|p| {
            let d = geo::distance(lat, lon, p.lat, p.lon);
            (p, d)
        })
        .filter(|(_, d)| *d <= max_m)
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
}

/// Gebäude/Orte, die als Ortsname taugen (GeoNames-Klasse S = Bauwerk, dazu ein paar aus L/H/T).
const POI: &str = "(cls='S' OR code IN ('PRK','AIRF','RESF','LK','RSV','HLL','MT','PK'))";
/// Siedlungen ohne Stadtteile, ohne verlassene/zerstörte/historische
const TOWN: &str = "cls='P' AND code NOT IN ('PPLX','PPLH','PPLQ','PPLW','PPLCH')";

/// Ortsname für einen Punkt – oder None, wenn keine Ortsnamen geladen sind / nichts in der Nähe.
pub fn reverse(store: &Store, lat: f64, lon: f64) -> Option<String> {
    let town = nearest(near(store, lat, lon, 4, TOWN), lat, lon, 12_000.0)
        .or_else(|| nearest(near(store, lat, lon, 10, TOWN), lat, lon, 30_000.0));
    let poi = nearest(near(store, lat, lon, 1, POI), lat, lon, 150.0);
    let district = nearest(near(store, lat, lon, 1, "code='PPLX'"), lat, lon, 1_500.0);
    let town_name = town.as_ref().map(|t| t.0.name.clone());
    match (poi, district, town_name) {
        (Some((p, _)), _, Some(t)) if p.name != t => Some(format!("{}, {t}", p.name)),
        (Some((p, _)), _, _) => Some(p.name),
        (None, Some((d, _)), Some(t)) if d.name != t && town.as_ref().map(|x| x.1 < 6_000.0).unwrap_or(false) => Some(format!("{t}, {}", d.name)),
        (None, _, Some(t)) => Some(t),
        (None, Some((d, _)), None) => Some(d.name),
        _ => None,
    }
}

/// Ortsname mit Zwischenspeicher (Raster ~100 m) – so wird nicht bei jedem Aufruf neu gesucht.
pub fn place_at(store: &Store, lat: f64, lon: f64) -> Option<String> {
    if let Some(n) = store.geocache(lat, lon) {
        return Some(n);
    }
    let n = reverse(store, lat, lon)?;
    store.geocache_set(lat, lon, &n);
    Some(n)
}

/// Hintergrund: Aufenthalte ohne Bereich bekommen ihren Ortsnamen fest gespeichert (sobald Ortsnamen geladen sind).
pub async fn worker(st: crate::api::AppState) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        let has: i64 = st.store.c().query_row("SELECT COUNT(*) FROM places LIMIT 1", [], |r| r.get(0)).unwrap_or(0);
        if has == 0 {
            continue;
        }
        for (id, lat, lon) in st.store.segments_without_place(50) {
            st.store.set_segment_place(id, &place_at(&st.store, lat, lon).unwrap_or_default());
        }
    }
}

/// Name → (lat, lon, Name). Exakte Treffer zuerst, dann nach Einwohnern; „Teil1, Teil2“ probiert die Teile einzeln.
pub fn search(store: &Store, q: &str) -> Result<(f64, f64, String), String> {
    let q = q.trim();
    if q.is_empty() {
        return Err("Suchbegriff fehlt".into());
    }
    let count: i64 = store.c().query_row("SELECT COUNT(*) FROM places", [], |r| r.get(0)).unwrap_or(0);
    if count == 0 {
        return Err("Ortsnamen sind noch nicht geladen (Geräte → Offline-Daten) – bitte lat/lon angeben".into());
    }
    let mut tries: Vec<String> = vec![q.to_string()];
    tries.extend(q.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s != q));
    for t in tries {
        let c = store.c();
        let hit: Option<(String, f64, f64)> = c
            .query_row(
                "SELECT name, lat, lon FROM places WHERE name = ?1 COLLATE NOCASE OR name LIKE ?2
                 ORDER BY (name = ?1 COLLATE NOCASE) DESC, (cls = 'P') DESC, pop DESC LIMIT 1",
                params![t, format!("%{t}%")],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        if let Some((name, lat, lon)) = hit {
            return Ok((lat, lon, name));
        }
    }
    Err(format!("„{q}“ nicht gefunden (lokal gibt es nur Orts- und Gebäudenamen, keine Straßen) – bitte lat/lon angeben"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(s: &Store, name: &str, lat: f64, lon: f64, cls: &str, code: &str, pop: i64) {
        s.c().execute(
            "INSERT INTO places (name, lat, lon, cls, code, pop, cell) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![name, lat, lon, cls, code, pop, cell(lat, lon)],
        )
        .unwrap();
    }

    #[test]
    fn reverse_and_search() {
        let s = Store::memory();
        assert!(reverse(&s, 48.87, 9.39).is_none());
        assert!(search(&s, "Aalen").is_err());
        add(&s, "Winnenden", 48.8764, 9.3984, "P", "PPL", 28_000);
        add(&s, "Aalen", 48.8378, 10.0933, "P", "PPLA3", 68_000);
        add(&s, "Unterkochen", 48.8166, 10.1310, "P", "PPLX", 0);
        add(&s, "Berufskolleg Winnenden", 48.8790, 9.4010, "S", "SCH", 0);
        assert_eq!(reverse(&s, 48.8791, 9.4011).as_deref(), Some("Berufskolleg Winnenden, Winnenden"));
        assert_eq!(reverse(&s, 48.8700, 9.3900).as_deref(), Some("Winnenden"));
        assert_eq!(reverse(&s, 48.8170, 10.1300).as_deref(), Some("Aalen, Unterkochen"));
        assert!(reverse(&s, 52.5, 13.4).is_none(), "nichts in der Nähe");
        assert_eq!(search(&s, "aalen").unwrap().2, "Aalen");
        assert_eq!(search(&s, "Aalen, Bahnhofstraße 1").unwrap().2, "Aalen");
        assert_eq!(search(&s, "berufskolleg").unwrap().2, "Berufskolleg Winnenden");
        assert!(search(&s, "Atlantis").is_err());
    }
}
