//! Zeitleiste: aus Positionen und Aktivitätswechseln werden Aufenthalte („Schule 07:52–13:10“) und Wege
//! („mit dem Auto von Aalen nach Winnenden, 52 km“).
//!
//! Die App schickt sparsam: beim Stillstand kommt oft nur ein Punkt bei der Ankunft, dann stundenlang nichts. Ein Aufenthalt
//! dauert deshalb bis zum ersten Punkt außerhalb – oder bis vorher eine Bewegung (Auto, Fahrrad, Gehen, Laufen) beginnt.

use crate::geo::{self, Zone};
use serde::Serialize;

pub const STAY_RADIUS: f64 = 120.0;
pub const MIN_STAY_MS: i64 = 5 * 60_000;
pub const MIN_STAY_ZONE_MS: i64 = 2 * 60_000;
/// Zwei Aufenthalte am selben Ort mit so kurzer Lücke dazwischen werden einer.
pub const MERGE_GAP_MS: i64 = 10 * 60_000;
/// So lange muss das Handy „Gehen“/„Fahrrad“/… melden, damit ein Weg innerhalb eines Aufenthalts (z. B. quer durch die
/// Schule) als eigener Weg in der Zeitleiste steht.
pub const MIN_INNER_MOVE_MS: i64 = 2 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pt {
    pub t: i64,
    pub lat: f64,
    pub lon: f64,
    pub acc: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Segment {
    /// "stay" oder "trip"
    pub kind: String,
    pub start: i64,
    pub end: i64,
    pub lat: f64,
    pub lon: f64,
    pub zone_id: Option<String>,
    /// Wege: auto, fahrrad, gehen, laufen, unterwegs
    pub activity: Option<String>,
    pub distance_m: f64,
    pub points: usize,
    /// Weg: Start- und Zielpunkt (für die Ortsnamen)
    pub from: Option<[f64; 2]>,
    pub to: Option<[f64; 2]>,
    pub open: bool,
}

/// Android-Namen und eigene Namen auf eine Form bringen.
pub fn norm_activity(a: &str) -> String {
    match a.trim().to_lowercase().as_str() {
        "in_vehicle" | "vehicle" | "auto" | "car" | "driving" => "auto",
        "on_bicycle" | "bicycle" | "fahrrad" | "cycling" => "fahrrad",
        "walking" | "on_foot" | "gehen" | "walk" => "gehen",
        "running" | "laufen" | "run" => "laufen",
        "still" | "stationary" => "still",
        "schlafen" | "sleeping" | "sleep" => "schlafen",
        _ => "unbekannt",
    }
    .to_string()
}

pub fn is_moving(a: &str) -> bool {
    matches!(a, "auto" | "fahrrad" | "gehen" | "laufen")
}

fn is_vehicle(a: &str) -> bool {
    matches!(a, "auto" | "fahrrad")
}

/// Anteil der Zeit in [from, to), in der eine der Aktivitäten galt. `acts` = sortierte Wechsel (t, aktivität).
fn share(acts: &[(i64, String)], from: i64, to: i64, pred: impl Fn(&str) -> bool) -> f64 {
    if to <= from {
        return 0.0;
    }
    let mut total = 0i64;
    for (i, (t, a)) in acts.iter().enumerate() {
        let next = acts.get(i + 1).map(|x| x.0).unwrap_or(i64::MAX);
        let (s, e) = ((*t).max(from), next.min(to));
        if e > s && pred(a) {
            total += e - s;
        }
    }
    total as f64 / (to - from) as f64
}

/// Häufigste Bewegungs-Aktivität in [from, to) – oder None.
fn dominant(acts: &[(i64, String)], from: i64, to: i64) -> Option<String> {
    let mut best: Option<(String, f64)> = None;
    for a in ["auto", "fahrrad", "laufen", "gehen"] {
        let s = share(acts, from, to, |x| x == a);
        if s > 0.0 && best.as_ref().map(|b| s > b.1).unwrap_or(true) {
            best = Some((a.to_string(), s));
        }
    }
    best.map(|b| b.0)
}

/// Erste Bewegung, die im Zeitraum (after, until] beginnt.
fn first_move(acts: &[(i64, String)], after: i64, until: i64) -> Option<i64> {
    let mut prev_moving = acts.iter().rev().find(|(t, _)| *t <= after).map(|(_, a)| is_moving(a)).unwrap_or(false);
    for (t, a) in acts.iter().filter(|(t, _)| *t > after && *t <= until) {
        let m = is_moving(a);
        if m && !prev_moving {
            return Some(*t);
        }
        prev_moving = m;
    }
    None
}

/// Bewegungsabschnitte (Start, Ende) mitten in einem Aufenthalt [start, end): mindestens MIN_INNER_MOVE_MS lang und mit
/// genug Ruhe davor und danach (am offenen Ende reicht es, dass der Weg vorbei ist). Kurze Pausen beim Gehen zählen mit.
fn inner_moves(acts: &[(i64, String)], start: i64, end: i64, open: bool) -> Vec<(i64, i64)> {
    let mut runs: Vec<(i64, i64)> = vec![];
    for (i, (t, a)) in acts.iter().enumerate() {
        if !is_moving(a) {
            continue;
        }
        let next = acts.get(i + 1).map(|x| x.0).unwrap_or(i64::MAX);
        let (s, e) = ((*t).max(start), next.min(end));
        if e <= s {
            continue;
        }
        match runs.last_mut() {
            Some(r) if s - r.1 < MIN_STAY_ZONE_MS => r.1 = r.1.max(e),
            _ => runs.push((s, e)),
        }
    }
    runs.retain(|&(s, e)| e - s >= MIN_INNER_MOVE_MS && s - start >= MIN_STAY_ZONE_MS && (end - e >= MIN_STAY_ZONE_MS || (open && e < end)));
    runs
}

fn zone_of(zones: &[Zone], p: &Pt) -> Option<String> {
    geo::zones_at(zones, p.lat, p.lon, &[], 0.0).first().map(|z| z.id.clone())
}

struct Cluster {
    first: usize,
    last: usize,
    lat: f64,
    lon: f64,
    n: f64,
    zone: Option<String>,
}

fn path_len(pts: &[Pt]) -> f64 {
    pts.windows(2).map(|w| geo::distance(w[0].lat, w[0].lon, w[1].lat, w[1].lon)).sum()
}

/// Rechnet die Zeitleiste. `pts` und `acts` sortiert nach Zeit; `acts` darf vor dem ersten Punkt beginnen
/// (dann gilt die Aktivität von dort). `now` = Ende des offenen letzten Abschnitts.
pub fn compute(pts: &[Pt], acts: &[(i64, String)], zones: &[Zone], now: i64) -> Vec<Segment> {
    if pts.is_empty() {
        return vec![];
    }
    let acts: Vec<(i64, String)> = acts.iter().map(|(t, a)| (*t, norm_activity(a))).collect();
    let acts = &acts[..];
    // 1) Punkte zu Häufchen zusammenfassen: gleicher Bereich oder nah an der Mitte
    let mut clusters: Vec<Cluster> = vec![];
    for (i, p) in pts.iter().enumerate() {
        let z = zone_of(zones, p);
        if let Some(c) = clusters.last_mut() {
            let (clat, clon) = (c.lat / c.n, c.lon / c.n);
            let near = geo::distance(clat, clon, p.lat, p.lon) <= STAY_RADIUS.max(p.acc.unwrap_or(0.0).min(250.0));
            let same_zone = z.is_some() && z == c.zone;
            if near || same_zone {
                c.last = i;
                c.lat += p.lat;
                c.lon += p.lon;
                c.n += 1.0;
                if c.zone.is_none() {
                    c.zone = z;
                }
                continue;
            }
        }
        clusters.push(Cluster { first: i, last: i, lat: p.lat, lon: p.lon, n: 1.0, zone: z });
    }

    // 2) Häufchen, die lange genug dauern (und nicht im Auto), sind Aufenthalte
    struct Stay {
        first: usize,
        last: usize,
        start: i64,
        end: i64,
        lat: f64,
        lon: f64,
        zone: Option<String>,
        open: bool,
        /// beginnt nach einem Weg innerhalb desselben Ortes – der Weg davor steht immer da
        after_inner: bool,
    }
    let mut stays: Vec<Stay> = vec![];
    for c in &clusters {
        let start = pts[c.first].t;
        let next_t = pts.get(c.last + 1).map(|p| p.t);
        let until = next_t.unwrap_or(now);
        let end = first_move(acts, pts[c.last].t, until).unwrap_or(until).max(pts[c.last].t);
        let dur = end - start;
        let min = if c.zone.is_some() { MIN_STAY_ZONE_MS } else { MIN_STAY_MS };
        let vehicle = share(acts, start, end.max(start + 1), is_vehicle);
        // ohne Aktivitätsdaten: ein einzelner Punkt, von dem es schnell weitergeht, ist ein Punkt unterwegs
        let known = share(acts, start, end.max(start + 1), |a| a != "unbekannt");
        let passing = known < 0.5 && c.first == c.last && next_t.is_some_and(|nt| {
            let q = &pts[c.last + 1];
            let kmh = geo::distance(pts[c.last].lat, pts[c.last].lon, q.lat, q.lon) / (((nt - pts[c.last].t) as f64 / 1000.0).max(1.0)) * 3.6;
            kmh > 15.0
        });
        if dur >= min && vehicle < 0.5 && !passing {
            stays.push(Stay { first: c.first, last: c.last, start, end, lat: c.lat / c.n, lon: c.lon / c.n, zone: c.zone.clone(), open: next_t.is_none() && end == now, after_inner: false });
        }
    }

    // 3) Aufenthalte am selben Ort mit kurzer Lücke verbinden
    let mut merged: Vec<Stay> = vec![];
    for s in stays {
        if let Some(m) = merged.last_mut() {
            let same = match (&m.zone, &s.zone) {
                (Some(a), Some(b)) => a == b,
                (None, None) => geo::distance(m.lat, m.lon, s.lat, s.lon) <= STAY_RADIUS,
                _ => false,
            };
            if same && s.start - m.end <= MERGE_GAP_MS {
                m.last = s.last;
                m.end = s.end;
                m.open = s.open;
                continue;
            }
        }
        merged.push(s);
    }

    // 3b) Wege innerhalb eines Aufenthalts: meldet das Handy mitten im Aufenthalt eine Weile Bewegung (quer über das
    // Schulgelände), wird der Aufenthalt dort geteilt – sonst bleibt der Weg unsichtbar, weil alle Punkte im Bereich liegen.
    let mut split: Vec<Stay> = vec![];
    for s in merged {
        let moves = inner_moves(acts, s.start, s.end, s.open);
        if moves.is_empty() {
            split.push(s);
            continue;
        }
        let (mut start, mut first, mut after_inner) = (s.start, s.first, s.after_inner);
        for (a, b) in moves {
            // letzter Punkt vor dem Losgehen und erster nach dem Ankommen (innerhalb des Aufenthalts)
            let before = (s.first..=s.last).rev().find(|&i| pts[i].t <= a).unwrap_or(first).max(first);
            let after = (s.first..=s.last).find(|&i| pts[i].t >= b).unwrap_or(s.last).max(before);
            split.push(Stay { first, last: before, start, end: a, lat: s.lat, lon: s.lon, zone: s.zone.clone(), open: false, after_inner });
            (start, first, after_inner) = (b, after, true);
        }
        split.push(Stay { first, last: s.last.max(first), start, end: s.end, lat: s.lat, lon: s.lon, zone: s.zone, open: s.open, after_inner });
    }
    let merged = split;

    // 4) Wege dazwischen
    let mut out: Vec<Segment> = vec![];
    let trip = |from_idx: usize, to_idx: usize, start: i64, end: i64, open: bool| -> Option<Segment> {
        if end <= start || to_idx < from_idx {
            return None;
        }
        let path = &pts[from_idx..=to_idx];
        let dist = path_len(path);
        let secs = ((end - start) as f64 / 1000.0).max(1.0);
        let activity = dominant(acts, start, end).or_else(|| {
            let kmh = dist / secs * 3.6;
            Some(if kmh > 30.0 { "auto" } else if kmh > 12.0 { "fahrrad" } else if dist > 50.0 { "gehen" } else { "unterwegs" }.to_string())
        });
        let mid = &path[path.len() / 2];
        Some(Segment {
            kind: "trip".into(),
            start,
            end,
            lat: mid.lat,
            lon: mid.lon,
            zone_id: None,
            activity,
            distance_m: dist.round(),
            points: path.len(),
            from: Some([path[0].lat, path[0].lon]),
            to: Some([path[path.len() - 1].lat, path[path.len() - 1].lon]),
            open,
        })
    };
    let mut cursor: Option<(usize, i64)> = None; // (letzter Punkt des vorigen Aufenthalts, sein Ende)
    if merged.first().map(|s| s.first > 0).unwrap_or(true) {
        cursor = Some((0, pts[0].t));
    }
    for s in &merged {
        if let Some((idx, t)) = cursor {
            // Weg vom Ende des vorigen Aufenthalts bis zum Beginn dieses
            if let Some(tr) = trip(idx, s.first, t, s.start, false) {
                if s.first > idx || tr.distance_m > 0.0 || s.after_inner {
                    out.push(tr);
                }
            }
        }
        out.push(Segment {
            kind: "stay".into(),
            start: s.start,
            end: s.end,
            lat: s.lat,
            lon: s.lon,
            zone_id: s.zone.clone(),
            activity: None,
            distance_m: 0.0,
            points: s.last - s.first + 1,
            from: None,
            to: None,
            open: s.open,
        });
        cursor = Some((s.last, s.end));
    }
    // offenes Ende: nach dem letzten Aufenthalt (oder ganz ohne Aufenthalt) unterwegs
    if let Some((idx, t)) = cursor {
        let last = pts.len() - 1;
        if merged.last().map(|s| s.last < last || !s.open).unwrap_or(true) {
            let end = if merged.last().map(|s| s.last < last).unwrap_or(true) { now.max(pts[last].t) } else { t };
            if end > t {
                if let Some(tr) = trip(idx, last, t, end, true) {
                    out.push(tr);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;

    fn p(t_min: i64, lat: f64, lon: f64) -> Pt {
        Pt { t: t_min * MIN, lat, lon, acc: Some(20.0) }
    }
    fn act(t_min: i64, a: &str) -> (i64, String) {
        (t_min * MIN, a.to_string())
    }
    fn zone(id: &str, lat: f64, lon: f64, r: f64) -> Zone {
        Zone { id: id.into(), name: id.into(), color: String::new(), icon: String::new(), kind: "circle".into(), lat, lon, radius: r, points: vec![] }
    }

    /// Zuhause (Aalen) → Auto → Schule (Winnenden), nur wenige Punkte wie bei der sparsamen App.
    #[test]
    fn home_drive_school() {
        let home = (48.8378, 10.0933);
        let school = (48.8763, 9.3982);
        let pts = vec![
            p(0, home.0, home.1),                   // Ankunft zuhause am Vorabend
            p(600, home.0 + 0.0001, home.1),        // 10 h später: noch da
            p(610, 48.85, 9.9),                     // unterwegs
            p(625, 48.86, 9.7),
            p(640, 48.87, 9.5),
            p(652, school.0, school.1),             // Ankunft Schule
        ];
        let acts = vec![act(0, "still"), act(605, "in_vehicle"), act(650, "walking"), act(653, "still")];
        let zones = vec![zone("schule", school.0, school.1, 150.0), zone("zuhause", home.0, home.1, 100.0)];
        let segs = compute(&pts, &acts, &zones, 900 * MIN);
        let kinds: Vec<_> = segs.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, vec!["stay", "trip", "stay"], "{segs:#?}");
        assert_eq!(segs[0].zone_id.as_deref(), Some("zuhause"));
        assert_eq!(segs[0].end, 605 * MIN, "Abfahrt = Beginn der Autofahrt");
        assert_eq!(segs[1].activity.as_deref(), Some("auto"));
        assert!(segs[1].distance_m > 45_000.0, "{}", segs[1].distance_m);
        assert_eq!(segs[2].zone_id.as_deref(), Some("schule"));
        assert!(segs[2].open);
        assert_eq!(segs[2].end, 900 * MIN);
        assert!(!segs[0].open && !segs[1].open);
    }

    #[test]
    fn short_stop_is_part_of_trip() {
        // 2 Minuten an der Ampel ohne Bereich sind kein Aufenthalt
        let pts = vec![p(0, 48.0, 9.0), p(10, 48.0, 9.0), p(12, 48.05, 9.0), p(14, 48.05, 9.0), p(16, 48.1, 9.0), p(40, 48.1, 9.0)];
        let acts = vec![act(0, "still"), act(11, "in_vehicle"), act(15, "still")];
        let segs = compute(&pts, &acts, &[], 40 * MIN);
        let kinds: Vec<_> = segs.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, vec!["stay", "trip", "stay"], "{segs:#?}");
        assert_eq!(segs[1].activity.as_deref(), Some("auto"));
    }

    #[test]
    fn sparse_points_in_car_are_no_stay() {
        // Zug/Auto mit 20 Minuten zwischen zwei Punkten: Aktivität sagt „Auto“, also kein Aufenthalt
        let pts = vec![p(0, 48.0, 9.0), p(20, 48.2, 9.0), p(40, 48.4, 9.0)];
        let acts = vec![act(0, "in_vehicle")];
        let segs = compute(&pts, &acts, &[], 40 * MIN);
        assert!(segs.iter().all(|s| s.kind == "trip"), "{segs:#?}");
        assert_eq!(segs.len(), 1);
        assert!(segs[0].open);
    }

    #[test]
    fn merge_same_place() {
        // kurz raus zum Bäcker (3 Min) und zurück: ein Aufenthalt zuhause, wenn die Lücke kurz ist
        let z = vec![zone("zuhause", 48.0, 9.0, 80.0)];
        let pts = vec![p(0, 48.0, 9.0), p(30, 48.0, 9.0), p(31, 48.003, 9.0), p(34, 48.0, 9.0), p(90, 48.0, 9.0)];
        let acts = vec![act(0, "still")];
        let segs = compute(&pts, &acts, &z, 90 * MIN);
        assert_eq!(segs.len(), 1, "{segs:#?}");
        assert_eq!(segs[0].kind, "stay");
        assert_eq!(segs[0].start, 0);
    }

    #[test]
    fn speed_fallback_without_activity() {
        let pts = vec![p(0, 48.0, 9.0), p(10, 48.0, 9.0), p(15, 48.06, 9.0), p(20, 48.12, 9.0), p(60, 48.12, 9.0)];
        let segs = compute(&pts, &[], &[], 60 * MIN);
        let trip = segs.iter().find(|s| s.kind == "trip").expect("Weg");
        assert_eq!(trip.activity.as_deref(), Some("auto"), "{segs:#?}");
    }

    /// Echte Daten vom 30.11.: zweimal quer über das Schulgelände gelaufen, alle Punkte im Bereich „Schule“.
    #[test]
    fn walk_inside_zone_is_shown() {
        let z = vec![zone("schule", 48.869212, 9.386545, 100.0)];
        let s = |m: i64, sec: i64| m * MIN + sec * 1000;
        let q = |t: i64, lat: f64, lon: f64| Pt { t, lat, lon, acc: Some(20.0) };
        let pts = vec![
            q(s(0, 13), 48.869402, 9.385624),
            q(s(7, 11), 48.869209, 9.386534),
            q(s(14, 53), 48.869212, 9.386545),
            q(s(26, 17), 48.869337, 9.386248),
            q(s(27, 23), 48.869349, 9.385545),
            q(s(29, 16), 48.869737, 9.385735),
            q(s(32, 24), 48.869673, 9.385353),
            q(s(32, 54), 48.869673, 9.385353),
            q(s(38, 5), 48.869835, 9.385823),
        ];
        let acts = vec![act(0, "still"), act(4, "walking"), act(8, "still"), act(26, "walking"), act(34, "still")];
        let segs = compute(&pts, &acts, &z, 40 * MIN);
        let kinds: Vec<_> = segs.iter().map(|s| s.kind.as_str()).collect();
        assert_eq!(kinds, vec!["stay", "trip", "stay", "trip", "stay"], "{segs:#?}");
        assert!(segs.iter().filter(|s| s.kind == "stay").all(|s| s.zone_id.as_deref() == Some("schule")));
        assert_eq!((segs[1].start, segs[1].end), (4 * MIN, 8 * MIN));
        assert_eq!((segs[3].start, segs[3].end), (26 * MIN, 34 * MIN));
        assert!(segs[1].activity.as_deref() == Some("gehen") && segs[3].activity.as_deref() == Some("gehen"));
        assert!(segs[3].distance_m > 50.0, "{}", segs[3].distance_m);
        assert!(segs[4].open && !segs[0].open);
        // eine Minute „Gehen“ im Klassenzimmer teilt nichts
        let acts = vec![act(0, "still"), act(10, "walking"), act(11, "still")];
        assert_eq!(compute(&pts, &acts, &z, 40 * MIN).len(), 1);
    }

    #[test]
    fn activity_names() {
        assert_eq!(norm_activity("IN_VEHICLE"), "auto");
        assert_eq!(norm_activity("on_foot"), "gehen");
        assert_eq!(norm_activity("tilting"), "unbekannt");
        assert!(is_moving("fahrrad") && !is_moving("still"));
    }
}
