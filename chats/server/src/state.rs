//! Gemeinsamer Zustand: alles, was Python als Modul-Variable hält (Einstellungen, Datenbank, Bus, Uhr, Listen-Zustand, Beeper-Clients, Zwischenspeicher).
//! Wächst mit jeder Phase (Typing-Status, …); alles hinter `Arc` und Schlössern, nichts als Global.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::api::Api;
use crate::bus::Bus;
use crate::clock::Clock;
use crate::config::Settings;
use crate::frontend::Frontend;
use crate::store::Store;

/// Die gemerkte erste Seite der Chatliste (`api._snap`): Zeit des Baus und die Liste.
#[derive(Default)]
struct Snap {
    t: f64,
    out: Option<Value>,
}

/// Zustand der gemerkten Chatliste (`api._snap`): Ein Abruf, der während einer Änderung baut, darf nicht als frisch gelten –
/// darum zählt jede Änderung eine Generation hoch.
#[derive(Default)]
pub struct ListState {
    pub generation: AtomicU64,
    pub clean: AtomicBool,
    snap: Mutex<Snap>,
    /// `SNAP_MAX_AGE` als Bits eines f64 (setzt die Live-Schleife, Phase 2b); 0 = Abgleich läuft nicht, immer frisch bauen
    max_age: AtomicU64,
}

impl ListState {
    /// `api.list_dirty`: beim nächsten Abruf die Liste frisch bauen.
    pub fn list_dirty(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.clean.store(false, Ordering::SeqCst);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn set_max_age(&self, secs: f64) {
        self.max_age.store(secs.to_bits(), Ordering::SeqCst);
    }

    pub fn max_age(&self) -> f64 {
        f64::from_bits(self.max_age.load(Ordering::SeqCst))
    }

    fn snap(&self) -> std::sync::MutexGuard<'_, Snap> {
        self.snap.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `snapshot()` ohne WhatsApp-Ring: gemerkte erste Seite (Kopie), wenn sauber und jung genug (`max_age`; `None` = `SNAP_MAX_AGE`).
    pub fn fresh(&self, now: f64, max_age: Option<f64>) -> Option<Value> {
        let age = max_age.unwrap_or_else(|| self.max_age());
        let s = self.snap();
        match &s.out {
            Some(out) if self.clean.load(Ordering::SeqCst) && age > 0.0 && now - s.t < age => Some(out.clone()),
            _ => None,
        }
    }

    /// Der letzte gemerkte Stand, egal wie alt (wenn Beeper hakt).
    pub fn last(&self) -> Option<Value> {
        self.snap().out.clone()
    }

    /// `_snap.update(t=…, out=…, clean=gen == _snap["gen"])` nach einem Bau, der bei Generation `gen` begann.
    pub fn store(&self, now: f64, out: &Value, gen: u64) {
        let mut s = self.snap();
        s.t = now;
        s.out = Some(out.clone());
        self.clean.store(self.generation() == gen, Ordering::SeqCst);
    }
}

pub struct AppState {
    pub settings: Arc<Settings>,
    pub store: Arc<Store>,
    pub bus: Bus,
    pub clock: Clock,
    pub list: ListState,
    pub api: Api,
    /// Chat „Ida“ (`ida._c`, `_agent`, `_running`)
    pub ida: crate::ida::Ida,
    /// Gesicherte Chats (`keep._jobs`, Warteschlange der automatischen Sicherung)
    pub keep: crate::keep::Keep,
    /// WebUntis (`untis._sess`, Zwischenspeicher)
    pub untis: crate::untis::Untis,
    /// Push (`push._fcm_tok`, `_dismissed`, `_noted`)
    pub push: crate::push::Push,
    /// Später senden (`schedule._busy`)
    pub schedule: crate::schedule::Schedule,
    /// Sprachnachrichten als Text (`stt._flight`, `_fail`, `_gate`)
    pub stt: crate::stt::Stt,
    /// Statistik (`stats._jobs`, `_bg_pending`, …)
    pub stats: crate::stats::Stats,
    /// Anonymer Export (`export._jobs`)
    pub export: crate::export::Export,
    /// Smart Copy (`smartcopy._cache`)
    pub smartcopy: crate::smartcopy::SmartCopy,
    /// Codes aus Mails und Chats (`mailcodes._codes`, `_seen`)
    pub mailcodes: crate::mailcodes::MailCodes,
    /// Geburtstage (`birthdays._contacts`, `_chats`)
    pub birthdays: crate::birthdays::Birthdays,
    /// Beepers Datenbank per SSH (`snapdb._hit`, `_rcpt`, `_poll` …)
    pub snapdb: crate::snapdb::SnapDb,
    /// Instagram-Storys (`igstories._watch_sent`, `_sync_lock`, `_ig_index`)
    pub igstories: crate::igstories::IgStories,
    /// WhatsApp-Status, online, „schreibt …“ (`whatsapp._state`, `_typing`, `_typing_note` …)
    pub whatsapp: crate::whatsapp::WhatsApp,
    /// Live-Kanal zu Beeper (`live.ws_up`, `live._poke`)
    pub live: crate::live::Live,
    /// `None`, wenn `frontend/chats` fehlt (dann gibt es wie in Python keine Oberflächen-Routen)
    pub frontend: Option<Frontend>,
}

impl AppState {
    pub fn new(settings: Arc<Settings>, store: Arc<Store>, clock: Clock, frontend: Option<Frontend>) -> Self {
        let api = Api::new(&settings);
        Self {
            settings,
            store,
            bus: Bus::new(),
            clock,
            list: ListState::default(),
            api,
            ida: crate::ida::Ida::default(),
            keep: crate::keep::Keep::default(),
            untis: crate::untis::Untis::default(),
            push: crate::push::Push::default(),
            schedule: crate::schedule::Schedule::default(),
            stt: crate::stt::Stt::default(),
            stats: crate::stats::Stats::default(),
            export: crate::export::Export::default(),
            smartcopy: crate::smartcopy::SmartCopy::default(),
            mailcodes: crate::mailcodes::MailCodes::default(),
            birthdays: crate::birthdays::Birthdays::default(),
            snapdb: crate::snapdb::SnapDb::default(),
            igstories: crate::igstories::IgStories::default(),
            whatsapp: crate::whatsapp::WhatsApp::default(),
            live: crate::live::Live::default(),
            frontend,
        }
    }
}

pub type Shared = Arc<AppState>;
