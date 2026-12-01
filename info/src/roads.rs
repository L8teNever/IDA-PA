//! Fahrten auf die Straße legen („Map-Matching“) über einen freien OSRM-Dienst – standardmäßig der von FOSSGIS e. V.
//! (routing.openstreetmap.de, ohne Konto und Schlüssel). Klappt das nicht (Dienst weg, Fehler, Unsinn), bleibt die Strecke,
//! wie sie ist – es geht nichts kaputt.
//!
//! Was der Dienst sieht: nackte Koordinaten aus der **Mitte** einer Fahrt und die IP-Adresse des Servers – keine Uhrzeiten,
//! kein Gerät, kein Name, kein Konto (User-Agent nur „IDA-Info“). Anfang und Ende (je 500 m Luftlinie) und alles bis 300 m um
//! einen Bereich (Zuhause, Schule …) gehen nie raus. Die Stücke (max. 10 Punkte, so viel nimmt der Dienst) kommen kurz
//! nacheinander von derselben IP – der Dienst könnte sie also zu einer Strecke zusammensetzen, aber Start und Ziel fehlen.

use serde_json::Value;

use crate::geo::{self, Zone};
use crate::timeline::Pt;

/// Anfang und Ende einer Fahrt bleiben so weit (Luftlinie) privat.
pub const PRIVATE_END_M: f64 = 500.0;
/// So weit um jeden Bereich herum wird nichts geschickt.
pub const PRIVATE_ZONE_M: f64 = 300.0;
/// Fahrten kürzer als das werden nicht angepasst.
pub const MIN_TRIP_M: f64 = 1500.0;
/// Punkte je Anfrage – der FOSSGIS-Dienst nimmt höchstens 10 („TooBig“ darüber); kleine Stücke sind auch anonymer.
const CHUNK: usize = 10;

/// Die Stücke, die rausgehen dürfen: zusammenhängende Läufe von Punkten (Index in `pts`), ohne Anfang/Ende und Bereiche.
pub fn shareable(pts: &[Pt], zones: &[Zone]) -> Vec<Vec<usize>> {
    let (Some(a), Some(b)) = (pts.first(), pts.last()) else { return vec![] };
    let ok = |p: &Pt| {
        geo::distance(a.lat, a.lon, p.lat, p.lon) > PRIVATE_END_M
            && geo::distance(b.lat, b.lon, p.lat, p.lon) > PRIVATE_END_M
            && !zones.iter().any(|z| z.contains(p.lat, p.lon, PRIVATE_ZONE_M))
    };
    let mut runs: Vec<Vec<usize>> = vec![];
    let mut cur: Vec<usize> = vec![];
    for (i, p) in pts.iter().enumerate() {
        if ok(p) {
            cur.push(i);
        } else if !cur.is_empty() {
            runs.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        runs.push(cur);
    }
    // in Stücke für die Anfragen; benachbarte Stücke teilen einen Punkt, damit die Linie durchgeht
    let mut out = vec![];
    for r in runs.into_iter().filter(|r| r.len() >= 3) {
        let mut s = 0;
        while s + 1 < r.len() {
            let e = (s + CHUNK).min(r.len());
            out.push(r[s..e].to_vec());
            s = e - 1;
        }
    }
    out
}

/// Eine Anfrage an OSRM `match`: nur Koordinaten und Suchradius je Punkt, ohne Zeit.
/// → Ok(Some(Linie)), Ok(None) = dieses Stück passt nicht, Err = Dienst nicht erreichbar/kaputt (Rest gar nicht erst versuchen).
async fn match_chunk(http: &reqwest::Client, base: &str, profile: &str, pts: &[&Pt]) -> Result<Option<Vec<[f64; 2]>>, ()> {
    let r = request(http, base, profile, pts).await?;
    Ok(parse(&r, pts))
}

async fn request(http: &reqwest::Client, base: &str, profile: &str, pts: &[&Pt]) -> Result<Value, ()> {
    let coords: Vec<String> = pts.iter().map(|p| format!("{:.5},{:.5}", p.lon, p.lat)).collect();
    let radii: Vec<String> = pts.iter().map(|p| format!("{:.0}", (p.acc.unwrap_or(20.0) + 15.0).clamp(20.0, 60.0))).collect();
    let url = format!(
        "{base}/routed-{profile}/match/v1/driving/{}?geometries=geojson&overview=full&tidy=true&gaps=ignore&radiuses={}",
        coords.join(";"),
        radii.join(";")
    );
    let r = http
        .get(&url)
        .header(reqwest::header::USER_AGENT, "IDA-Info")
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| tracing::debug!("Straßen-Dienst: {e}"))?;
    // 400 heißt bei OSRM „passt nicht“ (NoMatch, TooBig …), alles andere: Dienst hat ein Problem
    if !r.status().is_success() && r.status() != reqwest::StatusCode::BAD_REQUEST {
        tracing::debug!("Straßen-Dienst: HTTP {}", r.status());
        return Err(());
    }
    r.json().await.map_err(|_| ())
}

fn parse(v: &Value, pts: &[&Pt]) -> Option<Vec<[f64; 2]>> {
    if v["code"] != "Ok" {
        return None;
    }
    let mut line: Vec<[f64; 2]> = vec![];
    let mut matched_m = 0.0;
    for m in v["matchings"].as_array()? {
        // „confidence“ ist bei Wenden oft fast 0, obwohl die Linie stimmt – geprüft wird unten die Länge
        matched_m += m["distance"].as_f64().unwrap_or(0.0);
        for c in m["geometry"]["coordinates"].as_array()? {
            line.push([c[1].as_f64()?, c[0].as_f64()?]);
        }
    }
    // Plausibel? Die Straße darf länger sein als die Luftlinie zwischen den Punkten, aber kein Umweg
    let raw: f64 = pts.windows(2).map(|w| geo::distance(w[0].lat, w[0].lon, w[1].lat, w[1].lon)).sum();
    if line.len() < 2 || matched_m > raw * 1.6 + 500.0 || matched_m < raw * 0.6 {
        return None;
    }
    Some(line)
}

/// Ganze Fahrt: Stücke anpassen und mit den unveränderten privaten Teilen (Anfang, Ende, Bereiche) zusammensetzen.
/// None = nichts angepasst (Dienst aus, Fehler oder nichts Teilbares) → die Oberfläche zeigt die Punkte wie bisher.
pub async fn snap_trip(http: &reqwest::Client, base: &str, profile: &str, pts: &[Pt], zones: &[Zone]) -> Option<Vec<[f64; 2]>> {
    let chunks = shareable(pts, zones);
    if chunks.is_empty() {
        return None;
    }
    let mut out: Vec<[f64; 2]> = vec![];
    let mut next = 0usize; // erster Punkt, der noch nicht in `out` steckt
    let mut any = false;
    for (n, ch) in chunks.iter().enumerate() {
        if n > 0 {
            // freundlich zum freien Dienst (erlaubt: max. 1 Anfrage pro Sekunde, keine Massennutzung) – wir bleiben weit darunter
            tokio::time::sleep(std::time::Duration::from_millis(3000)).await;
        }
        let (a, b) = (ch[0], ch[ch.len() - 1]);
        // Privates dazwischen unverändert (Stücke am Stück teilen sich einen Punkt, dann ist hier nichts)
        if a > next {
            out.extend(pts[next..a].iter().map(|p| [p.lat, p.lon]));
        }
        let sel: Vec<&Pt> = ch.iter().map(|&i| &pts[i]).collect();
        match match_chunk(http, base, profile, &sel).await {
            Ok(Some(line)) => {
                any = true;
                out.extend(line);
            }
            Ok(None) => out.extend(sel.iter().map(|p| [p.lat, p.lon])),
            // Dienst weg: nichts speichern, später noch einmal ganz
            Err(()) => return None,
        }
        next = b + 1;
    }
    out.extend(pts[next..].iter().map(|p| [p.lat, p.lon]));
    any.then_some(out)
}

/// Hintergrund: fertige Auto- und Fahrradfahrten nacheinander anpassen und das Ergebnis speichern (auch „ging nicht“,
/// das wird nach einem Tag noch einmal versucht).
pub async fn worker(st: crate::api::AppState) {
    if st.cfg.routing_url.is_empty() {
        tracing::info!("Straßen-Anpassung aus (INFO_ROUTING_URL leer)");
        return;
    }
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(120)).await;
        let now = crate::db::now_ms();
        let since = now - st.cfg.keep_exact_days.max(1) * crate::db::DAY;
        for (device, start, end, activity) in st.store.trips_without_route(since, now - crate::db::DAY, MIN_TRIP_M, 20) {
            let pts: Vec<Pt> = st.store.positions(&device, start, end, 0).into_iter().map(|x| x.0).collect();
            let profile = if activity == "fahrrad" { "bike" } else { "car" };
            let line = snap_trip(&st.http, &st.cfg.routing_url, profile, &pts, &st.store.zones()).await;
            st.store.set_route(&device, start, end, line.as_deref(), now);
            tokio::time::sleep(std::time::Duration::from_millis(3000)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(i: usize, lat: f64, lon: f64) -> Pt {
        Pt { t: i as i64 * 60_000, lat, lon, acc: Some(10.0) }
    }

    #[test]
    fn ends_and_zones_stay_private() {
        // 20 km nach Osten, Punkt alle ~200 m; Bereich „Tankstelle“ in der Mitte
        let pts: Vec<Pt> = (0..=100).map(|i| p(i, 48.8, 9.3 + i as f64 * 0.0027)).collect();
        let tank = Zone { id: "t".into(), name: "Tankstelle".into(), color: String::new(), icon: String::new(), kind: "circle".into(), lat: 48.8, lon: 9.3 + 50.0 * 0.0027, radius: 50.0, points: vec![] };
        let chunks = shareable(&pts, std::slice::from_ref(&tank));
        let sent: Vec<&Pt> = chunks.iter().flatten().map(|&i| &pts[i]).collect();
        assert!(!sent.is_empty());
        let (a, b) = (&pts[0], &pts[100]);
        for q in &sent {
            assert!(geo::distance(a.lat, a.lon, q.lat, q.lon) > PRIVATE_END_M, "Anfang geht nicht raus");
            assert!(geo::distance(b.lat, b.lon, q.lat, q.lon) > PRIVATE_END_M, "Ende geht nicht raus");
            assert!(!tank.contains(q.lat, q.lon, PRIVATE_ZONE_M), "Bereich geht nicht raus");
        }
        assert!(chunks.iter().all(|c| c.len() <= CHUNK && c.len() >= 2));
        // kurze Fahrt: alles privat
        let short: Vec<Pt> = (0..5).map(|i| p(i, 48.8, 9.3 + i as f64 * 0.002)).collect();
        assert!(shareable(&short, &[]).is_empty());
    }

    /// Echter Aufruf (Netz nötig): `cargo test -- --ignored live_fossgis`. Fahrt Schule → Schorndorf vom 30.11.
    #[tokio::test]
    #[ignore]
    async fn live_fossgis() {
        let d: Value = serde_json::from_str(include_str!("../testdata/2026-11-30.json")).unwrap();
        let pts: Vec<Pt> = d["PTS"].as_array().unwrap().iter()
            .filter(|x| (14309..=17218).contains(&x[0].as_i64().unwrap()))
            .map(|x| Pt { t: x[0].as_i64().unwrap() * 1000, lat: x[1].as_f64().unwrap(), lon: x[2].as_f64().unwrap(), acc: x[3].as_f64() })
            .collect();
        let line = snap_trip(&reqwest::Client::new(), "https://routing.openstreetmap.de", "car", &pts, &[]).await.expect("angepasst");
        let len: f64 = line.windows(2).map(|w| geo::distance(w[0][0], w[0][1], w[1][0], w[1][1])).sum();
        println!("{} Punkte → {} Linienpunkte, {:.1} km", pts.len(), line.len(), len / 1000.0);
        assert!(line.len() > pts.len() * 3);
    }

    #[tokio::test]
    async fn fallback_when_service_is_down() {
        let pts: Vec<Pt> = (0..=100).map(|i| p(i, 48.8, 9.3 + i as f64 * 0.0027)).collect();
        let http = reqwest::Client::new();
        // nicht erreichbar → None, die Oberfläche zeigt die Punkte wie bisher
        assert!(snap_trip(&http, "http://127.0.0.1:9", "car", &pts, &[]).await.is_none());
    }
}
