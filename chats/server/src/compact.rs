//! Platz sparen in chats.db, verlustfrei: Bilder, Videos und Sprachnachrichten sind schon komprimiert, ein Packer bringt dort nichts.
//! Was wirklich Platz frisst, sind gleiche Dateien, die mehrfach gesichert sind (weitergeleitet, in mehreren Chats). `Store::save_file`
//! legt neue Dateien darum nur einmal ab; hier wird der Altbestand nach und nach im Hintergrund nachgezogen (`Store::dedupe_files`).
//!
//! Gelöschte Daten lassen nur Lücken in der Datei. Einmal nachts (3–5 Uhr) wird die Datenbank darum mit VACUUM neu geschrieben und
//! dabei auf auto_vacuum=INCREMENTAL umgestellt; danach gibt incremental_vacuum frei gewordenen Platz in kleinen Schritten zurück,
//! ohne den Dienst lange aufzuhalten.
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Timelike;

use crate::clock::Clock;
use crate::store::{Store, StoreResult};

/// Dateien je Durchgang (höchstens 10 × 25 MB lesen, dann ist das Schloss wieder frei)
pub const BATCH: i64 = 10;
/// Pause zwischen zwei Durchgängen: der Server ist sonst schon gut beschäftigt
pub const PAUSE_S: f64 = 0.5;
/// erst ab so viel freiem Platz in der Datei lohnt das Neuschreiben
pub const VACUUM_MIN: i64 = 100 * 1024 * 1024;
/// incremental_vacuum: Seiten je Schritt
pub const STEP_PAGES: i64 = 2000;

/// Wartezeiten der Schleife (Python: feste Werte; hier einstellbar, damit Tests nicht 30 Minuten warten).
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// erst nach dem Start, wenn alles läuft
    pub start_delay: Duration,
    pub pause: Duration,
    pub interval: Duration,
    pub vacuum_min: i64,
}

impl Default for Timing {
    fn default() -> Self {
        Self { start_delay: Duration::from_secs(30), pause: Duration::from_secs_f64(PAUSE_S), interval: Duration::from_secs(1800), vacuum_min: VACUUM_MIN }
    }
}

/// `_free_bytes`: freie Seiten in der Datei mal Seitengröße
pub fn free_bytes(store: &Store) -> StoreResult<i64> {
    let g = store.db.lock();
    let free: i64 = g.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    let page: i64 = g.query_row("PRAGMA page_size", [], |r| r.get(0))?;
    Ok(free * page)
}

/// `_vacuum`: Datenbank neu schreiben und auf auto_vacuum=INCREMENTAL umstellen
pub fn vacuum(store: &Store) -> StoreResult<()> {
    let g = store.db.lock();
    let t = Instant::now();
    g.execute_batch("PRAGMA auto_vacuum=INCREMENTAL")?; // gilt erst nach dem VACUUM
    g.execute_batch("VACUUM")?;
    tracing::info!(target: "ida.chats.compact", "chats.db neu geschrieben (VACUUM) in {:.0} s", t.elapsed().as_secs_f64());
    Ok(())
}

/// `_incremental`: einen Schritt freien Platz zurückgeben; gibt die Zahl noch freier Seiten zurück, -1 = noch nicht umgestellt
pub fn incremental(store: &Store) -> StoreResult<i64> {
    let g = store.db.lock();
    let mode: i64 = g.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
    if mode != 2 {
        return Ok(-1);
    }
    g.execute_batch(&format!("PRAGMA incremental_vacuum({STEP_PAGES})"))?;
    Ok(g.query_row("PRAGMA freelist_count", [], |r| r.get(0))?)
}

/// Blockierende Arbeit abseits der Ereignisschleife; ein Panic wird zum Fehlertext (der Dienst läuft weiter).
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> StoreResult<T> + Send + 'static) -> Result<T, String> {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(format!("abgebrochen: {e}")),
    }
}

/// Der Anfang von `loop`: Index für gleiche Dateien anlegen, dann den Altbestand zusammenlegen. Gibt die Zahl geprüfter Dateien zurück.
pub async fn startup(store: &Arc<Store>, timing: Timing) -> Result<usize, String> {
    let t = Instant::now();
    let s = store.clone();
    blocking(move || s.index_files()).await?; // beim ersten Mal: liest einmal alle Dateien
    if t.elapsed().as_secs_f64() > 5.0 {
        tracing::info!(target: "ida.chats.compact", "Index für gleiche Dateien angelegt in {:.0} s", t.elapsed().as_secs_f64());
    }
    let mut done = 0;
    loop {
        let s = store.clone();
        let n = blocking(move || s.dedupe_files(BATCH)).await?;
        if n == 0 {
            break;
        }
        done += n;
        tokio::time::sleep(timing.pause).await;
    }
    if done > 0 {
        tracing::info!(target: "ida.chats.compact", "Gleiche Dateien zusammengelegt: {done} Dateien geprüft");
    }
    Ok(done)
}

/// Eine Runde des Verkleinerns: bei genug freiem Platz zurückgeben, nachts (3–5 Uhr) einmal neu schreiben.
pub async fn shrink_round(store: &Arc<Store>, clock: &Clock, timing: Timing) -> Result<(), String> {
    let s = store.clone();
    let free = blocking(move || free_bytes(&s)).await?;
    if free >= timing.vacuum_min {
        let s = store.clone();
        let mut left = blocking(move || incremental(&s)).await?;
        if left < 0 && (3..5).contains(&clock.now_berlin().hour()) {
            tracing::info!(target: "ida.chats.compact", "chats.db: {:.0} MB frei in der Datei, schreibe sie neu", free as f64 / 1e6);
            let s = store.clone();
            blocking(move || vacuum(&s)).await?;
        }
        while left > 0 {
            // schon umgestellt: in kleinen Schritten zurückgeben
            tokio::time::sleep(timing.pause).await;
            let s = store.clone();
            left = blocking(move || incremental(&s)).await?;
        }
    }
    Ok(())
}

/// `loop`: läuft, bis die Aufgabe abgebrochen wird. Fehler und Panics werden geloggt, die Schleife macht nach derselben Pause weiter.
pub async fn run(store: Arc<Store>, clock: Clock) {
    run_with(store, clock, Timing::default()).await
}

pub async fn run_with(store: Arc<Store>, clock: Clock, timing: Timing) {
    tokio::time::sleep(timing.start_delay).await;
    if let Err(e) = startup(&store, timing).await {
        tracing::warn!(target: "ida.chats.compact", "Dateien zusammenlegen: {e}");
    }
    loop {
        if let Err(e) = shrink_round(&store, &clock, timing).await {
            tracing::warn!(target: "ida.chats.compact", "chats.db verkleinern: {e}");
        }
        tokio::time::sleep(timing.interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fast() -> Timing {
        Timing { start_delay: Duration::ZERO, pause: Duration::ZERO, interval: Duration::from_millis(10), vacuum_min: 0 }
    }

    #[tokio::test]
    async fn altbestand_wird_zusammengelegt() {
        let store = Arc::new(Store::memory());
        // Altbestand: gleiche Dateien ohne Hash, wie sie Python vor dem Dedup angelegt hat
        {
            let g = store.db.lock();
            for (src, data) in [("a", b"gleich".as_slice()), ("b", b"gleich"), ("c", b"anders")] {
                g.execute("INSERT INTO files (src, data, ct, at) VALUES (?,?,?,0)", rusqlite::params![src, data, "x/y"]).unwrap();
            }
        }
        assert_eq!(startup(&store, fast()).await.unwrap(), 3);
        assert_eq!(store.file_counts().unwrap(), (3, 1));
        assert_eq!(store.load_file("b").unwrap().unwrap().0, b"gleich");
        assert_eq!(store.load_file("a").unwrap().unwrap().0, b"gleich");
        // nichts mehr zu tun
        assert_eq!(startup(&store, fast()).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn verkleinern_stellt_nachts_um_und_gibt_dann_platz_zurueck() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path()).unwrap();
        let clock = Clock::new();
        let store = Arc::new(Store::new(db, clock.clone()));
        {
            let g = store.db.lock();
            for i in 0..40 {
                g.execute("INSERT INTO files (src, data, ct, at) VALUES (?,?,?,0)", rusqlite::params![format!("f{i}"), vec![i as u8; 100_000], "x/y"]).unwrap();
            }
            g.execute("DELETE FROM files", []).unwrap();
        }
        assert!(free_bytes(&store).unwrap() > 1_000_000);
        // tagsüber: nur nachsehen, nicht umschreiben
        let now = clock.now_berlin();
        let hour = now.hour() as f64;
        let to_noon = ((12.0 - hour) * 3600.0 - (now.minute() * 60) as f64 - now.second() as f64).rem_euclid(86400.0);
        clock.advance(to_noon);
        shrink_round(&store, &clock, fast()).await.unwrap();
        assert_eq!(incremental(&store).unwrap(), -1);
        // nachts um 4: neu schreiben, danach ist die Datei umgestellt und der Platz zurück
        clock.advance(16.0 * 3600.0);
        shrink_round(&store, &clock, fast()).await.unwrap();
        assert!(incremental(&store).unwrap() >= 0);
        shrink_round(&store, &clock, fast()).await.unwrap();
        assert!(free_bytes(&store).unwrap() < 1_000_000);
    }
}
