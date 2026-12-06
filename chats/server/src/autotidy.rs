//! Code- und Paket-Chats aufräumen: SMS/Chats, die nur Bestätigungscodes oder Lieferinfos schicken (Bank, DHL, „Verify“ …).
//!
//! `build_list` ruft [`apply_list`] auf. Steht in der letzten Nachricht (nicht von dir) ein Code (`smartcopy::find_code`, dieselbe Regel
//! wie die Code-Leiste oben) oder eine Lieferinfo, bekommt der Chat `auto = {"kind": "code"|"paket"|"dienst", "until": ms}`. Die App
//! (`autoOf` in app.js) zeigt ihn dann nie unter „Unbeantwortet“ und blendet ihn nach `until` aus (zu finden unter „Ausgeblendet“;
//! „Immer zeigen“ geht vor). Solche Chats merkt sich der Dienst (kv `tidy_chats`): spätere Nachrichten ohne Code dort sind „dienst“.
//!
//! Echte Kontakte bleiben außen vor: Chats, in denen du je geschrieben hast (Statistik-Tabelle `chat_msgs` oder in der Liste gesehen,
//! kv `tidy_people`), Gruppen und zusammengeführte Chats werden nie aufgeräumt. Schreibst du in einem gemerkten Chat, fliegt er raus.
//! Abschalten: Einstellung `auto_tidy` (Einstellungen → Bestätigungscodes).
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use fancy_regex::Regex;
use serde_json::{json, Value};

use crate::smartcopy::find_code;
use crate::state::Shared;
use crate::store::Store;
use crate::util::{py_str, truthy};

/// so lange bleibt ein Code-Chat auf der Startseite (Codes gelten meist 5–10 Minuten)
pub const CODE_S: f64 = 10.0 * 60.0;
/// Lieferinfos und sonstige Nachrichten gemerkter Dienst-Chats: einen Tag
pub const INFO_S: f64 = 24.0 * 3600.0;
const MAX_STICKY: usize = 500;
const MAX_PEOPLE: usize = 5000;
/// wie oft die Statistik-Tabelle nach Chats mit eigenen Nachrichten gefragt wird
const MINE_TTL_S: f64 = 300.0;

fn paket_rx() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:\b(?:dhl|hermes|dpd|gls|ups|fedex|amazon|deutsche post|post ag|packstation|paketshop)\b.*\b(?:sendung|paket|zustell\w*|zugestellt|liefer\w*|abhol\w*|unterwegs|parcel|deliver\w*|shipment|tracking)|\b(?:ihre|deine|your)\s+(?:sendung|paket|lieferung|bestellung|parcel|package|delivery|order)\b.*\b(?:zugestellt|unterwegs|zustell\w*|abhol\w*|geliefert|versandt|verschickt|delivered|shipped|on its way|out for delivery)|\bsendungsnummer\b)",
        )
        .unwrap()
    })
}

/// Lieferinfo (DHL, Hermes, „Ihre Sendung wurde zugestellt“ …)?
pub fn is_paket(text: &str) -> bool {
    paket_rx().is_match(text).unwrap_or(false)
}

fn load_list(s: &Store, k: &str) -> Vec<String> {
    let v = s.kv_get(k).unwrap_or_default();
    serde_json::from_str::<Vec<String>>(&v).unwrap_or_default()
}

fn save_list(s: &Store, k: &str, v: &[String]) {
    if let Err(e) = s.kv_set(k, &serde_json::to_string(v).unwrap_or_default()) {
        tracing::warn!(target: "ida.chats", "Aufräumen: {k} nicht gespeichert: {e}");
    }
}

/// Chats mit mindestens einer eigenen Nachricht laut Statistik (5 Minuten zwischengespeichert)
fn mine_chats(st: &Shared) -> HashSet<String> {
    static CACHE: OnceLock<Mutex<(f64, HashSet<String>)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new((f64::MIN, HashSet::new())));
    let now = st.clock.now();
    {
        let c = cache.lock().unwrap_or_else(|e| e.into_inner());
        if now - c.0 < MINE_TTL_S {
            return c.1.clone();
        }
    }
    let set: HashSet<String> = {
        let db = st.store.db.lock();
        let read = || -> rusqlite::Result<HashSet<String>> {
            let mut q = db.prepare("SELECT DISTINCT chat FROM chat_msgs WHERE mine=1")?;
            let rows = q.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect()
        };
        read().unwrap_or_default()
    };
    *cache.lock().unwrap_or_else(|e| e.into_inner()) = (now, set.clone());
    set
}

/// Kern ohne Datenbank (testbar): setzt `auto` an den Einträgen, pflegt die gemerkten Listen. Rückgabe: (people geändert, sticky geändert).
pub fn tidy(items: &mut [Value], people: &mut Vec<String>, known_mine: &HashSet<String>, sticky: &mut Vec<String>) -> (bool, bool) {
    let (mut p_changed, mut s_changed) = (false, false);
    for c in items.iter_mut() {
        if c.get("type").map(py_str).as_deref() == Some("group") || c.get("merged").is_some_and(truthy) {
            continue;
        }
        let Some(last) = c.get("last").filter(|l| l.is_object()).cloned() else { continue };
        let id = c.get("id").map(py_str).unwrap_or_default();
        if id.is_empty() || id == "ida" || id.starts_with("untis:") {
            continue;
        }
        if last.get("mine").is_some_and(truthy) {
            // du hast geschrieben: ein echter Kontakt, nie aufräumen
            if !people.contains(&id) {
                people.push(id.clone());
                if people.len() > MAX_PEOPLE {
                    people.drain(..people.len() - MAX_PEOPLE);
                }
                p_changed = true;
            }
            if let Some(i) = sticky.iter().position(|x| *x == id) {
                sticky.remove(i);
                s_changed = true;
            }
            continue;
        }
        if known_mine.contains(&id) || people.contains(&id) {
            continue;
        }
        let text = last.get("text").map(py_str).unwrap_or_default();
        let kind = if !text.is_empty() && !find_code(&text).is_empty() {
            "code"
        } else if is_paket(&text) {
            "paket"
        } else if sticky.contains(&id) {
            "dienst"
        } else {
            continue;
        };
        if kind != "dienst" && !sticky.contains(&id) {
            sticky.push(id.clone());
            if sticky.len() > MAX_STICKY {
                sticky.drain(..sticky.len() - MAX_STICKY);
            }
            s_changed = true;
        }
        let at_s = [last.get("at"), c.get("at")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
        let at = crate::history::ts(Some(&at_s));
        if at == 0.0 {
            continue;
        }
        let until = at + if kind == "code" { CODE_S } else { INFO_S };
        c["auto"] = json!({"kind": kind, "until": (until * 1000.0) as i64});
    }
    (p_changed, s_changed)
}

/// In `build_list`: Code-/Paket-Chats markieren (siehe Modul-Text).
pub fn apply_list(st: &Shared, items: &mut [Value]) {
    if !st.store.pref_flag("auto_tidy", true).unwrap_or(true) {
        return;
    }
    let mut people = load_list(&st.store, "tidy_people");
    let mut sticky = load_list(&st.store, "tidy_chats");
    let mine = mine_chats(st);
    let (p, s) = tidy(items, &mut people, &mine, &mut sticky);
    if p {
        save_list(&st.store, "tidy_people", &people);
    }
    if s {
        save_list(&st.store, "tidy_chats", &sticky);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, text: &str, mine: bool) -> Value {
        json!({"id": id, "type": "single", "at": "2026-12-06T10:00:00.000Z", "last": {"text": text, "mine": mine, "sender": "", "at": "2026-12-06T10:00:00.000Z"}})
    }

    #[test]
    fn erkennt_codes_und_pakete() {
        let mut items = vec![
            chat("bank", "Ihr Bestätigungscode lautet 482913. Nicht weitergeben.", false),
            chat("dhl", "DHL: Ihre Sendung 00340434 wird heute zwischen 10 und 13 Uhr zugestellt.", false),
            chat("max", "kommst du heute noch vorbei?", false),
            json!({"id": "grp", "type": "group", "last": {"text": "Code: 123456", "mine": false, "at": "2026-12-06T10:00:00Z"}}),
        ];
        let (mut people, mut sticky) = (vec![], vec![]);
        let (_, s) = tidy(&mut items, &mut people, &HashSet::new(), &mut sticky);
        assert!(s);
        assert_eq!(items[0]["auto"]["kind"], "code");
        let t0 = crate::history::ts(Some("2026-12-06T10:00:00.000Z"));
        assert_eq!(items[0]["auto"]["until"], ((t0 + CODE_S) * 1000.0) as i64);
        assert_eq!(items[1]["auto"]["kind"], "paket");
        assert!(items[2].get("auto").is_none());
        assert!(items[3].get("auto").is_none(), "Gruppen nie");
        assert_eq!(sticky, vec!["bank", "dhl"]);
    }

    #[test]
    fn echte_kontakte_bleiben() {
        // Freund, dem du schon geschrieben hast (laut Statistik oder schon gesehen): sein „WLAN-Code“ räumt nichts auf
        let mut items = vec![chat("anna", "Der WLAN-Code ist 48291734", false), chat("tom", "Code: 5521", false)];
        let mut people = vec!["tom".to_string()];
        let mine: HashSet<String> = ["anna".to_string()].into();
        let mut sticky = vec![];
        tidy(&mut items, &mut people, &mine, &mut sticky);
        assert!(items.iter().all(|c| c.get("auto").is_none()));
        assert!(sticky.is_empty());
    }

    #[test]
    fn gemerkt_und_wieder_raus() {
        let mut sticky = vec!["bank".to_string()];
        let mut people = vec![];
        // spätere Nachricht ohne Code: bleibt ein Dienst-Chat
        let mut items = vec![chat("bank", "Ihre Zahlung von 20,00 EUR wurde ausgeführt.", false)];
        tidy(&mut items, &mut people, &HashSet::new(), &mut sticky);
        assert_eq!(items[0]["auto"]["kind"], "dienst");
        // du schreibst dort: raus aus der Liste, ab jetzt ein Kontakt
        let mut items = vec![chat("bank", "Danke!", true)];
        let (p, s) = tidy(&mut items, &mut people, &HashSet::new(), &mut sticky);
        assert!(p && s && sticky.is_empty() && people == ["bank"]);
        assert!(items[0].get("auto").is_none());
        let mut items = vec![chat("bank", "Code: 123456", false)];
        tidy(&mut items, &mut people, &HashSet::new(), &mut sticky);
        assert!(items[0].get("auto").is_none());
    }

    #[test]
    fn paket_regel() {
        assert!(is_paket("Hermes: Ihr Paket ist unterwegs"));
        assert!(is_paket("Your package has been delivered"));
        assert!(is_paket("Deine Bestellung wurde verschickt"));
        assert!(!is_paket("Ich hol das Paket morgen ab"));
        assert!(!is_paket("ups sorry"));
    }
}
