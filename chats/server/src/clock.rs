//! Injizierbare Uhr: Zeitabhängige Logik fragt hier statt direkt die Systemzeit, damit Tests sie verschieben können.
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Default)]
pub struct Clock {
    /// Verschiebung in Millisekunden (nur Tests setzen sie)
    offset_ms: Arc<AtomicI64>,
}

impl Clock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Unix-Zeit in Sekunden (wie `time.time()`).
    pub fn now(&self) -> f64 {
        let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        d.as_secs_f64() + self.offset_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    /// Die Uhr um `secs` Sekunden vorstellen (Tests).
    pub fn advance(&self, secs: f64) {
        self.offset_ms.fetch_add((secs * 1000.0) as i64, Ordering::Relaxed);
    }

    /// Aktuelle Zeit in Europe/Berlin (wie `datetime.now(ZoneInfo("Europe/Berlin"))`).
    pub fn now_berlin(&self) -> chrono::DateTime<chrono_tz::Tz> {
        let ms = (self.now() * 1000.0) as i64;
        let utc = chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default();
        utc.with_timezone(&chrono_tz::Europe::Berlin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vorstellen() {
        let c = Clock::new();
        let a = c.now();
        c.advance(100.0);
        assert!(c.now() - a >= 99.9);
    }
}
