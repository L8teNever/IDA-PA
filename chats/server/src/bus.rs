//! Live-Updates an die offenen Fenster (Server-Sent Events, ein Prozess, im Speicher).
//! Wie bus.py: jede Anmeldung hat eine Warteschlange für 100 Ereignisse; ist sie voll, wird der Abonnent verworfen (nicht blockiert).
//! `count()` sagt den Loops, ob die App irgendwo offen ist.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;
use tokio::sync::mpsc;

const QUEUE: usize = 100;

#[derive(Default)]
struct Inner {
    next: u64,
    subs: HashMap<u64, mpsc::Sender<Value>>,
}

#[derive(Clone, Default)]
pub struct Bus(Arc<Mutex<Inner>>);

/// Eine Anmeldung; beim Wegwerfen meldet sie sich ab (wie `unsubscribe` im `finally` von Python).
pub struct Subscription {
    id: u64,
    bus: Bus,
    pub rx: mpsc::Receiver<Value>,
}

impl Bus {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn subscribe(&self) -> Subscription {
        let (tx, rx) = mpsc::channel(QUEUE);
        let mut g = self.lock();
        g.next += 1;
        let id = g.next;
        g.subs.insert(id, tx);
        Subscription { id, bus: self.clone(), rx }
    }

    fn unsubscribe(&self, id: u64) {
        self.lock().subs.remove(&id);
    }

    /// An alle verteilen; wer nicht mehr mitkommt (Warteschlange voll) oder weg ist, fliegt raus.
    pub fn publish(&self, evt: &Value) {
        let mut g = self.lock();
        g.subs.retain(|_, tx| tx.try_send(evt.clone()).is_ok());
    }

    pub fn count(&self) -> usize {
        self.lock().subs.len()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.bus.unsubscribe(self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn verteilen_und_zaehlen() {
        let bus = Bus::new();
        assert_eq!(bus.count(), 0);
        let mut a = bus.subscribe();
        let b = bus.subscribe();
        assert_eq!(bus.count(), 2);
        bus.publish(&json!({"t": "x"}));
        assert_eq!(a.rx.recv().await, Some(json!({"t": "x"})));
        drop(b);
        assert_eq!(bus.count(), 1);
    }

    #[tokio::test]
    async fn volle_warteschlange_wirft_abonnent_raus() {
        let bus = Bus::new();
        let _slow = bus.subscribe();
        for i in 0..QUEUE {
            bus.publish(&json!(i));
        }
        assert_eq!(bus.count(), 1);
        bus.publish(&json!("zu viel"));
        assert_eq!(bus.count(), 0);
    }
}
