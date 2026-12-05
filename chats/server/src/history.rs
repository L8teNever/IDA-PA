//! Gemeinsame Bausteine für Sicherung (keep) und Statistik (stats): Verlauf seitenweise nachladen, Zeiten lesen, Snaps erkennen.
use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use serde_json::Value;

use crate::util::{get_truthy, iso_to_ts, py_str, py_strip, str_or_empty};

/// Schutz vor endlosen Seiten je Teil-Chat
pub const MAX_PAGES: i64 = 2000;
/// alle N Seiten zwischenspeichern, damit Abbrüche/Neustarts den Fortschritt behalten
pub const SAVE_EVERY: i64 = 5;
/// Pause zwischen zwei Seiten (Standard von `sync_pages`)
pub const PAUSE_S: f64 = 0.02;

/// `ts`: ISO-Zeit (auch mit „Z“) als Unix-Zeit; 0 wenn leer oder unlesbar.
pub fn ts(iso: Option<&str>) -> f64 {
    match iso {
        Some(s) if !s.is_empty() => iso_to_ts(s).unwrap_or(0.0),
        _ => 0.0,
    }
}

/// `is_shaped_snap`: Snap/Hinweis an einer geformten Nachricht (`api.message` / `kept_msgs`) – zählt nicht in Statistiken und nicht als Aktivität.
pub fn is_shaped_snap(m: &Value) -> bool {
    if !m.is_object() {
        return false;
    }
    if get_truthy(m, "snap") {
        return true;
    }
    let t = str_or_empty(m, "type").to_uppercase();
    if t == "NOTICE" {
        return true;
    }
    if (t != "IMAGE" && t != "VIDEO") || !py_strip(&str_or_empty(m, "text")).is_empty() {
        return false;
    }
    // all() über eine leere Liste ist wahr: ein Bild ohne Text und ohne Dateien gilt auch als Snap (wie Python)
    match m.get("files") {
        Some(Value::Array(fs)) => fs.iter().filter(|f| f.is_object()).all(|f| str_or_empty(f, "name").to_uppercase().starts_with("SNAP-")),
        _ => true,
    }
}

/// `_raw`: die Nachrichten einer Seite ohne Reaktionen
pub fn raw(resp: &Value) -> Vec<Value> {
    match resp.get("items") {
        Some(Value::Array(a)) => a.iter().filter(|m| m.is_object() && str_or_empty(m, "type").to_uppercase() != "REACTION").cloned().collect(),
        _ => vec![],
    }
}

/// Die drei Rückrufe von `sync_pages` (in Python drei Funktionen, die denselben Puffer des Aufrufers teilen).
pub trait PageSink {
    /// `take(raw, seen)`: übernimmt die neuen Nachrichten einer Seite in den Puffer und gibt ihre IDs zurück (`seen` = in diesem Lauf schon gesehen).
    fn take(&mut self, raw: &[Value], seen: &mut HashSet<String>) -> Vec<String>;
    /// `flush(complete, cursor, pages)`: speichert Puffer und Stand.
    fn flush(&mut self, complete: bool, cursor: &str, pages: i64);
    /// `job["pages"] = pages`: Fortschritt für die Anzeige
    fn pages_done(&mut self, _pages: i64) {}
}

/// Startwerte von `sync_pages`.
pub struct SyncArgs<'a> {
    pub known: &'a HashSet<String>,
    pub was_complete: bool,
    pub saved_cursor: &'a str,
    pub pages: i64,
    pub pause: f64,
}

async fn page<E, F, Fut, S: PageSink>(fetch: &mut F, cur: &str, pages: &mut i64, sink: &mut S) -> Result<(Vec<Value>, String, bool), E>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<Value, E>>,
{
    let resp = fetch(cur.to_string()).await?;
    *pages += 1;
    sink.pages_done(*pages);
    let nxt = match resp.get("oldestCursor") {
        Some(v) if crate::util::truthy(v) => py_str(v),
        _ => String::new(),
    };
    let more = get_truthy(&resp, "hasMore") && !nxt.is_empty() && nxt != cur;
    Ok((raw(&resp), nxt, more))
}

/// `sync_pages`: fehlende Nachrichten eines Teil-Chats nachladen.
///
/// 1. Vom neuesten Stand zurück, bis bekannte Nachrichten überlappen oder Beeper keine älteren mehr hat.
/// 2. Ist der Chat noch nicht komplett: ab dem gemerkten Cursor (sonst ab dort, wo Schritt 1 aufhörte) weiter zurück.
///
/// `fetch(cursor)` holt eine Seite (`{items, hasMore, oldestCursor}`); ein Fehler bricht ab und geht an den Aufrufer.
pub async fn sync_pages<E, F, Fut, S: PageSink>(mut fetch: F, a: SyncArgs<'_>, sink: &mut S) -> Result<(), E>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<Value, E>>,
{
    let mut pages = a.pages;
    let mut seen: HashSet<String> = HashSet::new();
    let pause = Duration::from_secs_f64(a.pause.max(0.0));

    // Schritt 1
    let (mut cur, mut top_nxt, mut reached_end, mut overlapped) = (String::new(), String::new(), false, false);
    while pages < MAX_PAGES {
        let (raw, nxt, has_more) = page(&mut fetch, &cur, &mut pages, sink).await?;
        let new_ids = sink.take(&raw, &mut seen);
        top_nxt = nxt.clone();
        if new_ids.is_empty() || !has_more {
            reached_end = !has_more;
            break;
        }
        if !a.known.is_empty() && new_ids.iter().all(|i| a.known.contains(i)) {
            overlapped = true;
            break;
        }
        cur = nxt;
        if pages % SAVE_EVERY == 0 {
            sink.flush(a.was_complete, a.saved_cursor, pages);
        }
        tokio::time::sleep(pause).await;
    }
    if reached_end || (a.was_complete && overlapped) {
        sink.flush(true, "", pages);
        return Ok(());
    }

    // Schritt 2
    cur = if a.saved_cursor.is_empty() { top_nxt.clone() } else { a.saved_cursor.to_string() };
    let mut retried = false;
    while !cur.is_empty() && pages < MAX_PAGES {
        let (raw, nxt, has_more) = page(&mut fetch, &cur, &mut pages, sink).await?;
        if raw.is_empty() && !a.saved_cursor.is_empty() && cur == a.saved_cursor && !retried {
            // Gemerkter Cursor gilt nicht mehr (z. B. nach Beeper-Neustart): dort weitermachen, wo Schritt 1 aufhörte
            retried = true;
            cur = if top_nxt != cur { top_nxt.clone() } else { String::new() };
            continue;
        }
        let new_ids = sink.take(&raw, &mut seen);
        if new_ids.is_empty() || !has_more {
            sink.flush(!has_more, if has_more { &cur } else { "" }, pages);
            return Ok(());
        }
        cur = nxt;
        if pages % SAVE_EVERY == 0 {
            sink.flush(false, &cur, pages);
        }
        tokio::time::sleep(pause).await;
    }
    sink.flush(false, &cur, pages);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn zeiten() {
        assert_eq!(ts(Some("2026-11-12T10:38:00Z")), 1_794_479_880.0);
        assert_eq!(ts(Some("")), 0.0);
        assert_eq!(ts(None), 0.0);
        assert_eq!(ts(Some("kaputt")), 0.0);
    }

    #[test]
    fn snaps_erkennen() {
        assert!(is_shaped_snap(&json!({"snap": true})));
        assert!(is_shaped_snap(&json!({"type": "notice"})));
        assert!(!is_shaped_snap(&json!({"type": "TEXT", "text": "hi"})));
        assert!(!is_shaped_snap(&json!({"type": "IMAGE", "text": "Bild", "files": []})));
        assert!(is_shaped_snap(&json!({"type": "IMAGE", "files": [{"name": "snap-123.jpg"}]})));
        assert!(!is_shaped_snap(&json!({"type": "IMAGE", "files": [{"name": "foto.jpg"}]})));
        // all() über nichts ist wahr: wie Python
        assert!(is_shaped_snap(&json!({"type": "VIDEO", "files": []})));
        assert!(is_shaped_snap(&json!({"type": "IMAGE"})));
        assert!(!is_shaped_snap(&json!("text")));
    }

    #[test]
    fn rohe_seite_ohne_reaktionen() {
        let r = raw(&json!({"items": [{"id": "1", "type": "TEXT"}, {"id": "2", "type": "reaction"}, "x"]}));
        assert_eq!(r.len(), 1);
    }

    /// Ersatz für Beeper: Seiten nach Cursor
    struct Fake {
        pages: HashMap<String, Value>,
        calls: Vec<String>,
    }

    impl Fake {
        fn new(list: &[(&str, &[&str], bool, &str)]) -> Self {
            let pages = list
                .iter()
                .map(|(cur, ids, more, oldest)| {
                    let items: Vec<Value> = ids.iter().map(|i| json!({"id": i, "type": "TEXT"})).collect();
                    (cur.to_string(), json!({"items": items, "hasMore": more, "oldestCursor": oldest}))
                })
                .collect();
            Self { pages, calls: vec![] }
        }
    }

    #[derive(Default)]
    struct Sink {
        buf: Vec<String>,
        flushes: Vec<(bool, String, i64)>,
    }

    impl PageSink for Sink {
        fn take(&mut self, raw: &[Value], seen: &mut HashSet<String>) -> Vec<String> {
            let ids: Vec<String> = raw.iter().map(|m| m["id"].as_str().unwrap().to_string()).filter(|i| seen.insert(i.clone())).collect();
            self.buf.extend(ids.clone());
            ids
        }
        fn flush(&mut self, complete: bool, cursor: &str, pages: i64) {
            self.flushes.push((complete, cursor.to_string(), pages));
        }
    }

    async fn run(fake: &mut Fake, known: &[&str], was_complete: bool, saved: &str, pages: i64) -> Sink {
        let known: HashSet<String> = known.iter().map(|s| s.to_string()).collect();
        let mut sink = Sink::default();
        let calls = std::cell::RefCell::new(vec![]);
        let pg = fake.pages.clone();
        let r: Result<(), String> = sync_pages(
            |cur: String| {
                calls.borrow_mut().push(cur.clone());
                let v = pg.get(&cur).cloned().ok_or(format!("keine Seite {cur}"));
                async move { v }
            },
            SyncArgs { known: &known, was_complete, saved_cursor: saved, pages, pause: 0.0 },
            &mut sink,
        )
        .await;
        fake.calls = calls.into_inner();
        r.unwrap();
        sink
    }

    #[tokio::test]
    async fn bis_zum_ende() {
        let mut f = Fake::new(&[("", &["5", "4"], true, "4"), ("4", &["3", "2"], true, "2"), ("2", &["1"], false, "1")]);
        let s = run(&mut f, &[], false, "", 0).await;
        assert_eq!(f.calls, ["", "4", "2"]);
        assert_eq!(s.buf, ["5", "4", "3", "2", "1"]);
        assert_eq!(s.flushes.last().unwrap(), &(true, String::new(), 3));
    }

    #[tokio::test]
    async fn ueberlappung_bei_kompletter_sicherung() {
        let mut f = Fake::new(&[("", &["9", "8"], true, "8"), ("8", &["7", "6"], true, "6"), ("6", &["5"], false, "5")]);
        let s = run(&mut f, &["7", "6", "5"], true, "", 0).await;
        assert_eq!(f.calls, ["", "8"]);
        assert_eq!(s.flushes.last().unwrap(), &(true, String::new(), 2));
    }

    #[tokio::test]
    async fn ueberlappung_bei_unvollstaendiger_sicherung_macht_ab_cursor_weiter() {
        // nicht komplett: nach der Überlappung ab dem gemerkten Cursor weiter zurück
        let mut f = Fake::new(&[("", &["9"], true, "9"), ("c1", &["2", "1"], false, "1")]);
        let s = run(&mut f, &["9", "8"], false, "c1", 0).await;
        assert_eq!(f.calls, ["", "c1"]);
        assert_eq!(s.buf, ["9", "2", "1"]);
        assert_eq!(s.flushes.last().unwrap(), &(true, String::new(), 2));
    }

    #[tokio::test]
    async fn veralteter_cursor_faellt_auf_schritt_eins_zurueck() {
        // Schritt 1 endet an der Überlappung (top_nxt = "8"); der gemerkte Cursor "alt" liefert nichts mehr
        let mut f = Fake::new(&[("", &["9"], true, "8"), ("8", &["8"], true, "7"), ("alt", &[], false, ""), ("7", &["6"], false, "6")]);
        let s = run(&mut f, &["9", "8"], false, "alt", 0).await;
        assert_eq!(f.calls, ["", "alt", "8", "7"]);
        assert_eq!(s.buf, ["9", "8", "6"]);
        assert_eq!(s.flushes.last().unwrap(), &(true, String::new(), 4));
    }

    #[tokio::test]
    async fn schritt_zwei_ohne_gemerkten_cursor_nimmt_den_von_schritt_eins() {
        // bekannte Nachrichten, aber noch nicht komplett und kein Cursor gemerkt: ab dem Cursor aus Schritt 1
        let mut f = Fake::new(&[("", &["9"], true, "8"), ("8", &["5"], false, "5")]);
        let s = run(&mut f, &["9"], false, "", 0).await;
        assert_eq!(f.calls, ["", "8"]);
        assert_eq!(s.flushes.last().unwrap(), &(true, String::new(), 2));
    }

    #[tokio::test]
    async fn zwischenspeichern_alle_fuenf_seiten() {
        let mut list: Vec<(String, Vec<String>, bool, String)> = vec![];
        for i in 0..12 {
            let cur = if i == 0 { String::new() } else { format!("c{i}") };
            list.push((cur, vec![format!("m{i}")], i < 11, format!("c{}", i + 1)));
        }
        let refs: Vec<(&str, Vec<&str>, bool, &str)> =
            list.iter().map(|(c, i, m, o)| (c.as_str(), i.iter().map(String::as_str).collect(), *m, o.as_str())).collect();
        let pages: Vec<(&str, &[&str], bool, &str)> = refs.iter().map(|(c, i, m, o)| (*c, i.as_slice(), *m, *o)).collect();
        let mut f = Fake::new(&pages);
        let s = run(&mut f, &[], false, "", 0).await;
        let zw: Vec<i64> = s.flushes.iter().filter(|x| !x.0).map(|x| x.2).collect();
        assert_eq!(zw, [5, 10]);
        assert_eq!(s.flushes.last().unwrap(), &(true, String::new(), 12));
    }

    #[tokio::test]
    async fn fehler_der_abfrage_geht_an_den_aufrufer() {
        let mut sink = Sink::default();
        let known = HashSet::new();
        let r: Result<(), String> = sync_pages(
            |_c: String| async { Err("weg".to_string()) },
            SyncArgs { known: &known, was_complete: false, saved_cursor: "", pages: 0, pause: 0.0 },
            &mut sink,
        )
        .await;
        assert_eq!(r, Err("weg".to_string()));
        assert!(sink.flushes.is_empty());
    }
}
