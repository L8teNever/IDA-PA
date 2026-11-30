//! Rechnen mit Koordinaten: Abstand, Bereiche (Kreis oder Fläche), Treffer mit Toleranz.

use serde::{Deserialize, Serialize};

const EARTH_M: f64 = 6_371_008.8;

/// Abstand zweier Punkte in Metern (Haversine).
pub fn distance(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * EARTH_M * a.sqrt().asin()
}

/// Lokale Ebene um einen Bezugspunkt (Meter). Reicht für Bereiche bis einige km Größe.
fn to_xy(lat0: f64, lat: f64, lon: f64) -> (f64, f64) {
    let k = EARTH_M * std::f64::consts::PI / 180.0;
    (lon * k * lat0.to_radians().cos(), lat * k)
}

fn seg_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) };
    let (cx, cy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
}

/// Punkt in Fläche (Strahlverfahren); `poly` = [[lat, lon], …].
pub fn in_polygon(lat: f64, lon: f64, poly: &[[f64; 2]]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (yi, xi) = (poly[i][0], poly[i][1]);
        let (yj, xj) = (poly[j][0], poly[j][1]);
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Abstand in Metern vom Punkt zum Rand der Fläche.
pub fn polygon_edge_distance(lat: f64, lon: f64, poly: &[[f64; 2]]) -> f64 {
    let p = to_xy(lat, lat, lon);
    let n = poly.len();
    let mut best = f64::INFINITY;
    for i in 0..n {
        let a = to_xy(lat, poly[i][0], poly[i][1]);
        let b = to_xy(lat, poly[(i + 1) % n][0], poly[(i + 1) % n][1]);
        best = best.min(seg_dist(p, a, b));
    }
    best
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Zone {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub icon: String,
    /// "circle" oder "polygon"
    pub kind: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(default)]
    pub radius: f64,
    #[serde(default)]
    pub points: Vec<[f64; 2]>,
}

impl Zone {
    /// Liegt der Punkt im Bereich? `margin` > 0 vergrößert ihn (Toleranz beim Verlassen, damit der Rand nicht flackert).
    pub fn contains(&self, lat: f64, lon: f64, margin: f64) -> bool {
        if self.kind == "polygon" && self.points.len() >= 3 {
            in_polygon(lat, lon, &self.points) || (margin > 0.0 && polygon_edge_distance(lat, lon, &self.points) <= margin)
        } else {
            distance(self.lat, self.lon, lat, lon) <= self.radius + margin.max(0.0)
        }
    }

    /// Fläche in m² (zum Sortieren: der kleinste Bereich ist der genaueste).
    pub fn area(&self) -> f64 {
        if self.kind == "polygon" && self.points.len() >= 3 {
            let lat0 = self.lat;
            let pts: Vec<(f64, f64)> = self.points.iter().map(|p| to_xy(lat0, p[0], p[1])).collect();
            let mut s = 0.0;
            for i in 0..pts.len() {
                let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                s += a.0 * b.1 - b.0 * a.1;
            }
            (s / 2.0).abs()
        } else {
            std::f64::consts::PI * self.radius * self.radius
        }
    }
}

/// Mittelpunkt einer Fläche (für die Anzeige und die Mitte im Datensatz).
pub fn centroid(points: &[[f64; 2]]) -> (f64, f64) {
    if points.is_empty() {
        return (0.0, 0.0);
    }
    let n = points.len() as f64;
    (points.iter().map(|p| p[0]).sum::<f64>() / n, points.iter().map(|p| p[1]).sum::<f64>() / n)
}

/// Bereiche, in denen der Punkt liegt. `current` = Bereiche, in denen das Handy schon war: für die gilt die Toleranz
/// (`hyst` Meter), neue Bereiche zählen erst, wenn der Punkt wirklich drin ist. Ergebnis sortiert, kleinster zuerst.
pub fn zones_at<'a>(zones: &'a [Zone], lat: f64, lon: f64, current: &[String], hyst: f64) -> Vec<&'a Zone> {
    let mut hit: Vec<&Zone> = zones
        .iter()
        .filter(|z| z.contains(lat, lon, if current.contains(&z.id) { hyst } else { 0.0 }))
        .collect();
    hit.sort_by(|a, b| a.area().partial_cmp(&b.area()).unwrap_or(std::cmp::Ordering::Equal));
    hit
}

/// Toleranz beim Verlassen: Genauigkeit der Messung, aber mindestens 20 m und höchstens 150 m.
pub fn hysteresis(acc: Option<f64>) -> f64 {
    acc.unwrap_or(50.0).clamp(20.0, 150.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle(id: &str, lat: f64, lon: f64, r: f64) -> Zone {
        Zone { id: id.into(), name: id.into(), color: String::new(), icon: String::new(), kind: "circle".into(), lat, lon, radius: r, points: vec![] }
    }

    #[test]
    fn distance_known() {
        // Aalen → Winnenden, Luftlinie rund 52 km
        let d = distance(48.8378, 10.0933, 48.8763, 9.3982);
        assert!((d - 51_000.0).abs() < 2_000.0, "{d}");
        assert!(distance(48.0, 9.0, 48.0, 9.0) < 0.001);
    }

    #[test]
    fn circle_with_margin() {
        let z = circle("a", 48.0, 9.0, 100.0);
        assert!(z.contains(48.0, 9.0, 0.0));
        let lat_120 = 48.0 + 120.0 / 111_195.0; // ~120 m nördlich
        assert!(!z.contains(lat_120, 9.0, 0.0));
        assert!(z.contains(lat_120, 9.0, 30.0));
    }

    #[test]
    fn polygon_hit_and_edge() {
        let sq = vec![[48.0, 9.0], [48.0, 9.01], [48.01, 9.01], [48.01, 9.0]];
        assert!(in_polygon(48.005, 9.005, &sq));
        assert!(!in_polygon(48.02, 9.005, &sq));
        let (clat, clon) = centroid(&sq);
        let z = Zone { kind: "polygon".into(), points: sq.clone(), lat: clat, lon: clon, ..circle("p", 0.0, 0.0, 0.0) };
        assert!(z.contains(48.005, 9.005, 0.0));
        // 50 m südlich der Südkante
        let south = 48.0 - 50.0 / 111_195.0;
        assert!(!z.contains(south, 9.005, 0.0));
        assert!(z.contains(south, 9.005, 60.0));
        assert!((polygon_edge_distance(south, 9.005, &sq) - 50.0).abs() < 2.0);
        assert!(z.area() > 800_000.0 && z.area() < 860_000.0);
    }

    #[test]
    fn zones_hysteresis_and_order() {
        let big = circle("stadt", 48.0, 9.0, 2000.0);
        let small = circle("schule", 48.0, 9.0, 100.0);
        let zs = vec![big, small];
        let hit = zones_at(&zs, 48.0, 9.0, &[], 50.0);
        assert_eq!(hit.iter().map(|z| z.id.as_str()).collect::<Vec<_>>(), vec!["schule", "stadt"]);
        let edge = 48.0 + 120.0 / 111_195.0;
        assert_eq!(zones_at(&zs, edge, 9.0, &[], 50.0).len(), 1);
        assert_eq!(zones_at(&zs, edge, 9.0, &["schule".into()], 50.0).len(), 2);
    }
}
