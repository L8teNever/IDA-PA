//! Snaps nur 30 Tage behalten, gespeicherte für immer.
//!
//! Snaps von anderen sichert der Dienst (`api::messages::keep_snaps`), damit sie im Chat bleiben, auch wenn Snapchat sie löscht. Damit
//! der Speicher nicht vollläuft, gilt hier:
//! - Jeder gesicherte Snap bekommt eine Zeile in `snap_keep` (Datei `src`, Chat, Nachricht).
//! - Die Frist beginnt erst, wenn der Chat gelesen ist (`seen` = Zeitpunkt des Markierens, nie der Nachricht): beim Gelesen-Markieren
//!   über die App oder automatisch (`api::read::beeper_read`) und, für ältere Snaps, wenn der Chat in der Liste ganz gelesen ist
//!   ([`apply_list`]). Ungelesene Snaps verschwinden nie.
//! - 30 Tage nach `seen` räumt [`run`] (stündlich) auf: Datei weg (`Store::drop_files`) und die Nachricht ganz aus dem Chat
//!   (`Store::hide`, wie „für mich löschen“) – keine „gelöscht“-Blase mit Bild mehr. Die Zeile bleibt mit `gone=1`, damit der Snap nicht
//!   wieder heruntergeladen wird.
//! - Gespeichert (`saved`, Knopf „Snap speichern“ im Menü der Nachricht) bleibt für immer; ebenso Snaps, die gemerkt (Lesezeichen) oder
//!   in einer Chat-Sicherung stehen. Speichern zurücknehmen startet die 30 Tage neu.
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::response::Response;
use rusqlite::{params, params_from_iter, OptionalExtension};
use serde_json::{json, Value};

use crate::api::{body_bool, check_ids, db, json_resp, ApiResult, Req};
use crate::error::ApiError;
use crate::state::Shared;
use crate::store::{Store, StoreResult};
use crate::util::{py_str, truthy};

/// so lange bleibt ein gelesener Snap
pub const KEEP_S: f64 = 30.0 * 24.0 * 3600.0;
/// so viele Snaps je Aufräum-Schritt (die Datenbank ist dabei kurz gesperrt)
const BATCH: usize = 25;
const START_S: u64 = 300;
const EVERY_S: u64 = 3600;

/// Snap-Datei einer Nachricht von anderen (SNAP-…, Bild oder Video)?
pub fn snap_file(f: &Value) -> Option<String> {
    let kind = f.get("kind").map(py_str).unwrap_or_default();
    let name = f.get("name").map(py_str).unwrap_or_default();
    let src = f.get("src").map(py_str).unwrap_or_default();
    ((kind == "image" || kind == "video") && name.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("SNAP-")) && !src.is_empty()).then_some(src)
}

/// Snap-Dateien einer (geformten) Nachricht: die Dateien selbst oder – gelöscht – was drinstand.
pub fn snap_files(m: &Value) -> Vec<String> {
    if m.get("mine").is_some_and(truthy) {
        return vec![];
    }
    let files = if m.get("deleted").is_some_and(truthy) { m.get("was").and_then(|w| w.get("files")) } else { m.get("files") };
    files.and_then(Value::as_array).map(|a| a.iter().filter_map(snap_file).collect()).unwrap_or_default()
}

/// Zustand eines Snaps für die App
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub saved: bool,
    pub seen: Option<f64>,
    pub gone: bool,
}

impl Store {
    /// Snaps merken (vorhandene Zeilen bleiben, wie sie sind).
    pub fn snap_track(&self, chat: &str, rows: &[(String, String)]) -> StoreResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let g = self.db.lock();
        let mut q = g.prepare("INSERT OR IGNORE INTO snap_keep (src, chat, mid) VALUES (?,?,?)")?;
        for (mid, src) in rows {
            q.execute(params![src, chat, mid])?;
        }
        Ok(())
    }

    /// Chat gelesen: für alle noch ungelesenen Snaps darin beginnt jetzt die Frist. Anzahl.
    pub fn snap_seen(&self, chat: &str, now: f64) -> StoreResult<usize> {
        Ok(self.db.lock().execute("UPDATE snap_keep SET seen=? WHERE chat=? AND seen IS NULL AND gone=0", params![now, chat])?)
    }

    /// Chats mit noch ungelesenen (Frist nicht begonnen) Snaps
    pub fn snap_pending_chats(&self) -> StoreResult<HashSet<String>> {
        let g = self.db.lock();
        let mut q = g.prepare("SELECT DISTINCT chat FROM snap_keep WHERE seen IS NULL AND gone=0")?;
        let it = q.query_map([], |r| r.get::<_, String>(0))?;
        Ok(it.collect::<Result<_, _>>()?)
    }

    /// {Nachrichten-ID: Zustand} (mehrere Dateien einer Nachricht: gespeichert, wenn eine gespeichert ist; früheste Frist)
    pub fn snap_states(&self, chat: &str, mids: &[String]) -> StoreResult<HashMap<String, State>> {
        let mut out: HashMap<String, State> = HashMap::new();
        if mids.is_empty() {
            return Ok(out);
        }
        let g = self.db.lock();
        let ph = vec!["?"; mids.len()].join(",");
        let mut q = g.prepare(&format!("SELECT mid, saved, seen, gone FROM snap_keep WHERE chat=? AND mid IN ({ph})"))?;
        let mut args: Vec<&str> = vec![chat];
        args.extend(mids.iter().map(String::as_str));
        let it = q.query_map(params_from_iter(args), |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0, r.get::<_, Option<f64>>(2)?, r.get::<_, i64>(3)? != 0)))?;
        for x in it {
            let (mid, saved, seen, gone) = x?;
            let e = out.entry(mid).or_insert(State { saved, seen, gone });
            e.saved |= saved;
            e.gone |= gone;
            e.seen = match (e.seen, seen) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        Ok(out)
    }

    /// Schon aufgeräumt? (dann nicht wieder sichern)
    pub fn snap_gone(&self, src: &str) -> StoreResult<bool> {
        let r: Option<i64> = self.db.lock().query_row("SELECT gone FROM snap_keep WHERE src=?", [src], |r| r.get(0)).optional()?;
        Ok(r == Some(1))
    }

    /// Speichern an/aus. Aus: Frist beginnt neu (sonst wäre ein alter Snap sofort weg). `false` = kein Snap zu dieser Nachricht bekannt.
    pub fn snap_save(&self, chat: &str, mid: &str, srcs: &[String], saved: bool, now: f64) -> StoreResult<bool> {
        let g = self.db.lock();
        for src in srcs {
            g.execute("INSERT OR IGNORE INTO snap_keep (src, chat, mid) VALUES (?,?,?)", params![src, chat, mid])?;
        }
        let n = if saved {
            g.execute("UPDATE snap_keep SET saved=1 WHERE chat=? AND mid=? AND gone=0", params![chat, mid])?
        } else {
            g.execute("UPDATE snap_keep SET saved=0, seen=CASE WHEN seen IS NULL THEN NULL ELSE ? END WHERE chat=? AND mid=? AND gone=0", params![now, chat, mid])?
        };
        Ok(n > 0)
    }

    /// Abgelaufen und nicht gespeichert, gemerkt oder in einer Chat-Sicherung: (src, chat, mid)
    pub fn snap_due(&self, now: f64, limit: usize) -> StoreResult<Vec<(String, String, String)>> {
        let g = self.db.lock();
        let mut q = g.prepare(
            "SELECT src, chat, mid FROM snap_keep WHERE gone=0 AND saved=0 AND seen IS NOT NULL AND seen <= ?
               AND NOT EXISTS (SELECT 1 FROM bookmarks b WHERE instr(b.msg, snap_keep.src) > 0)
               AND NOT EXISTS (SELECT 1 FROM kept_msgs k WHERE instr(k.data, snap_keep.src) > 0)
             ORDER BY seen LIMIT ?",
        )?;
        let it = q.query_map(params![now - KEEP_S, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(it.collect::<Result<_, _>>()?)
    }

    /// Einen Schritt aufräumen: Dateien weg, Nachrichten aus dem Chat, Zeilen als `gone` markieren. Anzahl Snaps.
    pub fn snap_sweep(&self, now: f64, limit: usize) -> StoreResult<usize> {
        let due = self.snap_due(now, limit)?;
        if due.is_empty() {
            return Ok(0);
        }
        let srcs: Vec<String> = due.iter().map(|d| d.0.clone()).collect();
        self.drop_files(&srcs)?;
        let mut done: HashSet<(String, String)> = HashSet::new();
        for (_, chat, mid) in &due {
            if done.insert((chat.clone(), mid.clone())) {
                self.hide(chat, mid)?;
            }
        }
        let g = self.db.lock();
        for src in &srcs {
            g.execute("UPDATE snap_keep SET gone=1 WHERE src=?", [src])?;
        }
        Ok(due.len())
    }
}

/// An die Nachrichten einer Seite: `snapkeep = {saved, until}` (until = ms, null solange ungelesen); dabei neue Snaps merken.
pub fn annotate(s: &Store, chat: &str, items: &mut [Value]) {
    let mut rows = vec![];
    for m in items.iter() {
        let mid = m.get("id").map(py_str).unwrap_or_default();
        rows.extend(snap_files(m).into_iter().map(|src| (mid.clone(), src)));
    }
    if rows.is_empty() {
        return;
    }
    if let Err(e) = s.snap_track(chat, &rows) {
        tracing::warn!(target: "ida.chats", "Snaps merken ging nicht: {e}");
        return;
    }
    let mids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect::<HashSet<_>>().into_iter().collect();
    let Ok(states) = s.snap_states(chat, &mids) else { return };
    for m in items.iter_mut() {
        let mid = m.get("id").map(py_str).unwrap_or_default();
        if let Some(st) = states.get(&mid).filter(|x| !x.gone) {
            let until = if st.saved { Value::Null } else { st.seen.map_or(Value::Null, |t| json!(((t + KEEP_S) * 1000.0) as i64)) };
            m["snapkeep"] = json!({"saved": st.saved, "until": until});
        }
    }
}

/// In `build_list`: ganz gelesene Chats (auch am Handy gelesen) – Frist ihrer noch ungelesenen Snaps beginnt jetzt.
pub fn apply_list(st: &Shared, items: &[Value]) {
    let Ok(pending) = st.store.snap_pending_chats() else { return };
    if pending.is_empty() {
        return;
    }
    let now = st.clock.now();
    for c in items {
        let id = c.get("id").map(py_str).unwrap_or_default();
        if !pending.contains(&id) || c.get("unread").is_some_and(truthy) || c.get("snaps").is_some_and(truthy) {
            continue;
        }
        let _ = st.store.snap_seen(&id, now);
    }
}

/// Stündlich aufräumen (erster Lauf nach 5 Minuten).
pub async fn run(st: Shared) {
    tokio::time::sleep(Duration::from_secs(START_S)).await;
    loop {
        let mut total = 0;
        loop {
            let now = st.clock.now();
            match db(&st, move |s| s.snap_sweep(now, BATCH)).await {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) => {
                    tracing::warn!(target: "ida.chats", "Snaps aufräumen ging nicht: {e}");
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if total > 0 {
            tracing::info!(target: "ida.chats", "{total} Snaps nach 30 Tagen entfernt");
        }
        tokio::time::sleep(Duration::from_secs(EVERY_S)).await;
    }
}

/// POST /chats/{chat_id}/snaps/{msg_id}/keep {"saved": true|false}: Snap speichern (bleibt) oder nicht mehr (30 Tage ab jetzt).
pub async fn keep(st: Shared, r: Req) -> ApiResult<Response> {
    let raw: Value = if r.body.is_empty() { json!({}) } else { r.json()? };
    let saved = body_bool(&raw, "saved", true)?;
    let (chat, mid) = (r.p("chat_id").to_string(), r.p("msg_id").to_string());
    check_ids(&[&chat, &mid])?;
    // Dateien der Nachricht aus dem Merkzettel (auch wenn sie in Snapchat schon gelöscht ist)
    let (c2, m2) = (chat.clone(), mid.clone());
    let files = db(&st, move |s| s.recall(&c2, std::slice::from_ref(&m2))).await?.remove(&mid).map(|k| k.files).unwrap_or(Value::Null);
    let list: Vec<Value> = files.as_array().cloned().unwrap_or_default();
    let srcs: Vec<String> = list.iter().filter_map(snap_file).collect();
    let now = st.clock.now();
    let (c3, m3, s3) = (chat.clone(), mid.clone(), srcs.clone());
    if !db(&st, move |s| s.snap_save(&c3, &m3, &s3, saved, now)).await? {
        return Err(ApiError::new(404, "Kein Snap zu dieser Nachricht gesichert"));
    }
    if saved {
        // noch nicht gesichert (Beeper hat ihn erst gerade geliefert): jetzt sichern
        for f in &list {
            let Some(src) = snap_file(f) else { continue };
            if !st.store.has_file(&src).unwrap_or(true) {
                crate::api::messages::save_snap_bg(&st, src, f.get("mime").map(py_str).unwrap_or_default());
            }
        }
    }
    Ok(json_resp(&json!({"ok": true, "saved": saved, "until": if saved { Value::Null } else { json!(((now + KEEP_S) * 1000.0) as i64) }})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(id: &str, src: &str) -> Value {
        json!({"id": id, "mine": false, "deleted": false, "files": [{"kind": "image", "name": "SNAP-1.jpg", "src": src, "mime": "image/jpeg"}]})
    }

    fn setup() -> Store {
        let s = Store::memory();
        s.save_file("mxc://a", b"bild-a", "image/jpeg").unwrap();
        s.save_file("mxc://b", b"bild-b", "image/jpeg").unwrap();
        s.save_file("mxc://c", b"bild-c", "image/jpeg").unwrap();
        s.remember("chat", &[snap("m1", "mxc://a"), snap("m2", "mxc://b"), snap("m3", "mxc://c")]).unwrap();
        let mut items = vec![snap("m1", "mxc://a"), snap("m2", "mxc://b"), snap("m3", "mxc://c")];
        annotate(&s, "chat", &mut items);
        assert_eq!(items[0]["snapkeep"], json!({"saved": false, "until": null}));
        s
    }

    const DAY: f64 = 86400.0;

    #[test]
    fn ungelesen_bleibt_fuer_immer() {
        let s = setup();
        assert_eq!(s.snap_sweep(1000.0 * DAY, 50).unwrap(), 0);
        assert!(s.has_file("mxc://a").unwrap());
    }

    #[test]
    fn gelesen_nach_30_tagen_ganz_weg() {
        let s = setup();
        let t0 = 100.0 * DAY;
        assert_eq!(s.snap_seen("chat", t0).unwrap(), 3);
        s.snap_save("chat", "m2", &[], true, t0).unwrap(); // gespeichert
        s.save_bookmark("chat", "m3", Some(&snap("m3", "mxc://c")), None).unwrap(); // gemerkt
        assert_eq!(s.snap_sweep(t0 + 29.0 * DAY, 50).unwrap(), 0, "vor Ablauf nichts");
        assert_eq!(s.snap_sweep(t0 + 31.0 * DAY, 50).unwrap(), 1);
        assert!(!s.has_file("mxc://a").unwrap(), "Datei weg");
        assert!(s.recall("chat", &["m1".into()]).unwrap()["m1"].hidden, "Nachricht weg");
        assert!(s.snap_gone("mxc://a").unwrap(), "nicht wieder sichern");
        assert!(s.has_file("mxc://b").unwrap() && s.has_file("mxc://c").unwrap(), "gespeichert und gemerkt bleiben");
        // erneutes Laden: kein Zustand mehr für die aufgeräumte Nachricht, gespeicherte zeigt „gespeichert“
        let mut items = vec![snap("m1", "mxc://a"), snap("m2", "mxc://b")];
        annotate(&s, "chat", &mut items);
        assert!(items[0].get("snapkeep").is_none());
        assert_eq!(items[1]["snapkeep"], json!({"saved": true, "until": null}));
    }

    #[test]
    fn nicht_mehr_speichern_frist_neu() {
        let s = setup();
        s.snap_seen("chat", 0.0).unwrap();
        s.snap_save("chat", "m1", &[], true, 0.0).unwrap();
        s.snap_save("chat", "m1", &[], false, 200.0 * DAY).unwrap();
        assert_eq!(s.snap_due(200.0 * DAY + DAY, 50).unwrap().iter().filter(|d| d.2 == "m1").count(), 0);
        assert_eq!(s.snap_due(231.0 * DAY, 50).unwrap().iter().filter(|d| d.2 == "m1").count(), 1);
        assert!(!s.snap_save("chat", "gibtsnicht", &[], true, 0.0).unwrap());
    }

    #[test]
    fn geloeschte_und_eigene() {
        let mut del = json!({"id": "d", "mine": false, "deleted": true, "files": [], "was": {"text": "", "files": [{"kind": "video", "name": "snap-2.mp4", "src": "mxc://v"}]}});
        assert_eq!(snap_files(&del), vec!["mxc://v"]);
        del["mine"] = json!(true);
        assert!(snap_files(&del).is_empty());
        let foto = json!({"id": "f", "files": [{"kind": "image", "name": "IMG_1.jpg", "src": "mxc://x"}]});
        assert!(snap_files(&foto).is_empty());
    }
}
