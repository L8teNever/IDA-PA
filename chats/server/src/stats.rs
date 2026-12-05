//! Chat-Statistiken (Umbau von `chats/app/stats.py`): Antwortzeiten, Nachrichtenanteil, Gesprächsanfänge – automatisch für alle Chats
//! (außer `ida` und `untis:*`). Gerechnet wird mit der Bibliothek `ida_stats` (`chats/rust`), hier direkt aufgerufen statt über
//! ctypes/Hilfsprozess wie in Python (`stats_rs.py`). Ergebnisse samt Rohdaten liegen in `chat_stats_cache`; neu gerechnet wird erst,
//! wenn eine echte Nachricht dazukam. Gesicherte Chats (`kept_msgs`) werden direkt genutzt.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::response::Response;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::api::{check_ids, db, json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::history;
use crate::keep;
use crate::state::Shared;
use crate::store::{Store, StoreResult};
use crate::util::{head_chars, py_str, truthy};

/// Pause ab 6 Stunden ohne Nachricht = neues Gespräch
pub const CONVO_GAP_S: i64 = 6 * 3600;
/// Schutzfrist beim Hintergrund-Abgleich ohne neue Aktivität
const SYNC_STALE_S: f64 = 60.0;
/// Gesamt-Statistik während des Erstabgleichs höchstens so oft neu rechnen
const OVERVIEW_SYNC_TTL_S: f64 = 30.0;
/// Beeper-/v1/chats-Entdeckung für alle Chats höchstens alle 5 Min.
const DISCOVER_TTL_S: f64 = 300.0;

struct Job {
    pages: AtomicI64,
    error: Mutex<String>,
    done: AtomicBool,
}

/// Zustand des Moduls (`_jobs`, `_sync_sem`, `_bg_sem`, `_bg_pending`, `_bg_task`, `_last_discover`, `_known_units`).
pub struct Stats {
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    sync_sem: Semaphore,
    bg_sem: Semaphore,
    bg_pending: Mutex<Vec<String>>,
    bg_running: AtomicBool,
    last_discover: Mutex<f64>,
    known_units: Mutex<Vec<String>>,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            jobs: Mutex::new(HashMap::new()),
            sync_sem: Semaphore::new(2),
            bg_sem: Semaphore::new(1),
            bg_pending: Mutex::new(vec![]),
            bg_running: AtomicBool::new(false),
            last_discover: Mutex::new(0.0),
            known_units: Mutex::new(vec![]),
        }
    }
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn own(c: &str) -> bool {
    c == "ida" || c.starts_with("untis:") || c.starts_with("kept:")
}

fn uniq(v: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

fn ph(n: usize) -> String {
    vec!["?"; n].join(",")
}

fn ts(s: &str) -> f64 {
    history::ts(Some(s))
}

impl Stats {
    fn job(&self, cid: &str) -> Option<Arc<Job>> {
        lk(&self.jobs).get(cid).cloned()
    }
    fn running(&self, cid: &str) -> bool {
        self.job(cid).is_some_and(|j| !j.done.load(Ordering::SeqCst))
    }
}

// ---------------- Mitglieder, Dirty-Marken ----------------
pub fn members_for(st: &Shared, chat_id: &str) -> Vec<String> {
    if chat_id.is_empty() || chat_id == "ida" || chat_id.starts_with("untis:") {
        return vec![];
    }
    if let Some(orig) = chat_id.strip_prefix("kept:") {
        let subs: Vec<String> = {
            let c = st.store.db.lock();
            let mut q = match c.prepare("SELECT DISTINCT sub FROM kept_msgs WHERE chat=? AND sub!=''") {
                Ok(q) => q,
                Err(_) => return vec![orig.to_string()],
            };
            q.query_map([orig], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect()).unwrap_or_default()
        };
        return uniq(std::iter::once(orig.to_string()).chain(subs));
    }
    let m = crate::api::messages::group_members(st, chat_id);
    (if m.is_empty() { vec![chat_id.to_string()] } else { m }).into_iter().filter(|x| !own(x)).collect()
}

pub fn mark_dirty(s: &Store, chat_id: &str) {
    let _ = keep::stats_mark_dirty(s, chat_id);
}

pub fn touch_known_at(s: &Store, chat_id: &str, t: f64) {
    let _ = keep::stats_touch_known_at(s, chat_id, t);
}

pub fn invalidate_overview(s: &Store) {
    let _ = s.db.lock().execute("UPDATE chat_stats_cache SET dirty=1 WHERE chat='__overview__'", []);
}

pub fn on_chat_activity(s: &Store, chat_id: &str) {
    if !chat_id.is_empty() && chat_id != "ida" && !chat_id.starts_with("untis:") {
        mark_dirty(s, chat_id);
    }
}

type MsgRow = (String, String, f64, String, i64, String, String, String, i64, i64, i64);

fn upsert_rows(c: &Connection, rows: &[MsgRow]) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    for r in rows {
        tx.execute(
            "INSERT INTO chat_msgs (chat, id, ts, at, mine, sender_id, sender, reply_to, sys, deleted, snap)
               VALUES (?,?,?,?,?,?,?,?,?,?,?)
               ON CONFLICT (chat, id) DO UPDATE SET
                 ts=excluded.ts, at=excluded.at, mine=excluded.mine, sender_id=excluded.sender_id,
                 sender=excluded.sender, reply_to=excluded.reply_to, sys=excluded.sys, deleted=excluded.deleted,
                 snap=excluded.snap",
            params![r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8, r.9, r.10],
        )?;
    }
    tx.commit()
}

fn gs(m: &Value, k: &str) -> String {
    m.get(k).filter(|v| truthy(v)).map(py_str).unwrap_or_default()
}

/// Geformte Nachrichten für die Statistik merken (nach der Sicherung, die Vorrang hat; Snaps zählen nicht als Aktivität).
pub fn record_messages(s: &Store, chat_id: &str, items: &[Value]) -> StoreResult<()> {
    if chat_id.is_empty() || own(chat_id) || items.is_empty() {
        return Ok(());
    }
    if keep::record_messages(s, chat_id, items)? {
        return Ok(());
    }
    let b = |m: &Value, k: &str| i64::from(m.get(k).is_some_and(truthy));
    let rows: Vec<MsgRow> = items
        .iter()
        .filter_map(|m| {
            let mid = gs(m, "id");
            let t = ts(&gs(m, "at"));
            if mid.is_empty() || t <= 0.0 {
                return None;
            }
            Some((
                chat_id.to_string(),
                mid,
                t,
                head_chars(&gs(m, "at"), 40).to_string(),
                b(m, "mine"),
                head_chars(&gs(m, "sender_id"), 200).to_string(),
                head_chars(&gs(m, "sender"), 120).to_string(),
                head_chars(&gs(m, "reply_to"), 300).to_string(),
                b(m, "sys"),
                b(m, "deleted"),
                i64::from(history::is_shaped_snap(m)),
            ))
        })
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    let changed: Vec<MsgRow> = {
        let c = s.db.lock();
        let mut existing: HashMap<String, (f64, i64, String, i64, i64, i64)> = HashMap::new();
        for part in rows.chunks(400) {
            let sql = format!("SELECT id, ts, mine, reply_to, sys, deleted, snap FROM chat_msgs WHERE chat=? AND id IN ({})", ph(part.len()));
            let mut q = c.prepare(&sql)?;
            let args: Vec<&str> = std::iter::once(chat_id).chain(part.iter().map(|r| r.1.as_str())).collect();
            let got = q.query_map(params_from_iter(args), |r| {
                Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get::<_, Option<String>>(3)?.unwrap_or_default(), r.get(4)?, r.get(5)?, r.get(6)?)))
            })?;
            for g in got {
                let (k, v) = g?;
                existing.insert(k, v);
            }
        }
        let changed: Vec<MsgRow> = rows.into_iter().filter(|r| existing.get(&r.1) != Some(&(r.2, r.4, r.7.clone(), r.8, r.9, r.10))).collect();
        if !changed.is_empty() {
            upsert_rows(&c, &changed)?;
        }
        changed
    };
    if changed.is_empty() {
        return Ok(());
    }
    if changed.iter().any(|r| r.8 == 0 && r.9 == 0 && r.10 == 0) {
        mark_dirty(s, chat_id);
    } else {
        touch_known_at(s, chat_id, changed.iter().map(|r| r.2).fold(0.0, f64::max));
    }
    Ok(())
}

fn raw_to_rows(chat_id: &str, raw: &[Value]) -> Vec<MsgRow> {
    raw.iter()
        .filter(|m| m.is_object() && gs(m, "type").to_uppercase() != "REACTION")
        .filter_map(|m| {
            let mid = gs(m, "id");
            let at = gs(m, "timestamp");
            let t = ts(&at);
            if mid.is_empty() || t <= 0.0 {
                return None;
            }
            Some((
                chat_id.to_string(),
                mid,
                t,
                head_chars(&at, 40).to_string(),
                i64::from(m.get("isSender").is_some_and(truthy)),
                head_chars(&gs(m, "senderID"), 200).to_string(),
                head_chars(&gs(m, "senderName"), 120).to_string(),
                head_chars(&gs(m, "linkedMessageID"), 300).to_string(),
                i64::from(crate::api::shape::is_system(m)),
                i64::from(m.get("isDeleted").is_some_and(truthy)),
                i64::from(crate::api::shape::is_snap(m)),
            ))
        })
        .collect()
}

// ---------------- Rechnen (ida_stats) ----------------
fn pack(buf: &mut Vec<u8>, b: &[u8]) {
    buf.extend_from_slice(&(b.len() as u32).to_le_bytes());
    buf.extend_from_slice(b);
}

/// `stats_rs.compute` → (Statistik, Rohdaten-Blob)
pub fn compute(members: &[String], kept: &[(String, String)], msgs: &[(String, String, f64, String, i64, String)]) -> Result<(Value, Vec<u8>), String> {
    let mut buf = vec![];
    buf.extend_from_slice(&(members.len() as u32).to_le_bytes());
    for m in members {
        pack(&mut buf, m.as_bytes());
    }
    buf.extend_from_slice(&(kept.len() as u32).to_le_bytes());
    buf.extend_from_slice(&(msgs.len() as u32).to_le_bytes());
    for (data, sub) in kept {
        pack(&mut buf, sub.as_bytes());
        pack(&mut buf, data.as_bytes());
    }
    for (chat, id, t, at, mine, reply) in msgs {
        pack(&mut buf, chat.as_bytes());
        pack(&mut buf, id.as_bytes());
        buf.extend_from_slice(&t.to_le_bytes());
        pack(&mut buf, at.as_bytes());
        buf.push(u8::from(*mine != 0));
        pack(&mut buf, reply.as_bytes());
    }
    let res = ida_stats::compute_from_wire(&buf).ok_or("Rust ida_stats op=1 fehlgeschlagen")?;
    let n = u32::from_le_bytes(res.get(..4).ok_or("kurz")?.try_into().map_err(|_| "kurz")?) as usize;
    let j: Value = serde_json::from_slice(res.get(4..4 + n).ok_or("kurz")?).map_err(|e| e.to_string())?;
    Ok((j, res[4 + n..].to_vec()))
}

struct Unit {
    id: String,
    title: String,
    network: String,
    sub_nets: Vec<(String, String)>,
    raw: Vec<u8>,
}

fn overview(units: &[Unit]) -> Result<Value, String> {
    let mut buf = vec![];
    buf.extend_from_slice(&(units.len() as u32).to_le_bytes());
    for u in units {
        pack(&mut buf, u.id.as_bytes());
        pack(&mut buf, u.title.as_bytes());
        pack(&mut buf, u.network.as_bytes());
        buf.extend_from_slice(&(u.sub_nets.len() as u32).to_le_bytes());
        for (s, n) in &u.sub_nets {
            pack(&mut buf, s.as_bytes());
            pack(&mut buf, n.as_bytes());
        }
        pack(&mut buf, &u.raw);
    }
    let res = ida_stats::overview_from_wire(&buf).ok_or("Rust ida_stats op=2 fehlgeschlagen")?;
    serde_json::from_slice(&res).map_err(|e| e.to_string())
}

/// Lädt Rohzeilen aus `kept_msgs` + `chat_msgs` und rechnet.
fn compute_for_members(s: &Store, members: &[String]) -> Result<(Value, Vec<u8>), String> {
    if members.is_empty() {
        return compute(&[], &[], &[]);
    }
    let (kept, msgs) = {
        let c = s.db.lock();
        let p = ph(members.len());
        let args: Vec<&String> = members.iter().chain(members.iter()).collect();
        let mut q = c
            .prepare(&format!("SELECT data, CASE WHEN sub != '' THEN sub ELSE chat END FROM kept_msgs WHERE sub IN ({p}) OR chat IN ({p})"))
            .map_err(|e| e.to_string())?;
        let kept: Vec<(String, String)> = q
            .query_map(params_from_iter(args), |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<String>>(1)?.unwrap_or_default())))
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        let mut q = c
            .prepare(&format!("SELECT chat, id, ts, at, mine, reply_to FROM chat_msgs WHERE sys=0 AND deleted=0 AND snap=0 AND chat IN ({p})"))
            .map_err(|e| e.to_string())?;
        let msgs: Vec<_> = q
            .query_map(params_from_iter(members), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                ))
            })
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect();
        (kept, msgs)
    };
    compute(members, &kept, &msgs)
}

async fn acompute(st: &Shared, members: &[String]) -> ApiResult<(Value, Vec<u8>)> {
    let (s, m) = (st.store.clone(), members.to_vec());
    tokio::task::spawn_blocking(move || compute_for_members(&s, &m)).await.map_err(ApiError::internal)?.map_err(ApiError::internal)
}

fn newest_db_ts(s: &Store, members: &[String]) -> f64 {
    if members.is_empty() {
        return 0.0;
    }
    let c = s.db.lock();
    let p = ph(members.len());
    let two: Vec<&String> = members.iter().chain(members.iter()).collect();
    let k_at: Option<String> = c
        .query_row(&format!("SELECT MAX(at) FROM kept_msgs WHERE sub IN ({p}) OR (sub='' AND chat IN ({p}))"), params_from_iter(two), |r| r.get(0))
        .unwrap_or(None);
    let f = |sql: String| -> f64 { c.query_row(&sql, params_from_iter(members), |r| r.get::<_, Option<f64>>(0)).unwrap_or(None).unwrap_or(0.0) };
    let c_ts = f(format!("SELECT MAX(ts) FROM chat_msgs WHERE chat IN ({p})"));
    let ks = f(format!("SELECT MAX(newest_ts) FROM keep_sync WHERE chat IN ({p})"));
    let cs = f(format!("SELECT MAX(newest_ts) FROM chat_stats_sync WHERE chat IN ({p})"));
    history::ts(k_at.as_deref()).max(c_ts).max(ks).max(cs)
}

fn use_keep(st: &Shared, chat_id: &str, members: &[String]) -> bool {
    let s = &st.store;
    (s.pref_flag("auto_keep", false).unwrap_or(false) && !keep::is_skipped(s, chat_id, members).unwrap_or(false))
        || keep::is_kept(s, chat_id, members).unwrap_or(false)
}

/// `_sync_state`: Stand von Sicherung und Statistik-Abgleich zusammen.
pub fn sync_state(st: &Shared, chat_id: &str, members: &[String]) -> Value {
    if members.is_empty() {
        return json!({"complete": true, "syncing": false, "pages": 0, "error": ""});
    }
    let k = keep::sync_state(st, members, &[chat_id.to_string()]).unwrap_or(json!({"complete": false, "syncing": false, "pages": 0, "error": ""}));
    let uk = use_keep(st, chat_id, members);
    let rows: HashMap<String, (bool, i64)> = {
        let c = st.store.db.lock();
        c.prepare(&format!("SELECT chat, complete, pages FROM chat_stats_sync WHERE chat IN ({})", ph(members.len())))
            .and_then(|mut q| {
                q.query_map(params_from_iter(members), |r| {
                    Ok((r.get::<_, String>(0)?, (r.get::<_, Option<i64>>(1)?.unwrap_or(0) != 0, r.get::<_, Option<i64>>(2)?.unwrap_or(0))))
                })
                .map(|it| it.filter_map(Result::ok).collect())
            })
            .unwrap_or_default()
    };
    let s_complete = members.iter().all(|m| rows.get(m).is_some_and(|r| r.0));
    let s_syncing = members.iter().any(|m| st.stats.running(m));
    let s_pages: i64 = members.iter().map(|m| rows.get(m).map_or(0, |r| r.1).max(st.stats.job(m).map_or(0, |j| j.pages.load(Ordering::SeqCst)))).sum();
    let s_error = members.iter().filter_map(|m| st.stats.job(m)).map(|j| lk(&j.error).clone()).find(|e| !e.is_empty()).unwrap_or_default();
    let (kc, ks, kp, ke) = (k["complete"] == json!(true), k["syncing"] == json!(true), k["pages"].as_i64().unwrap_or(0), py_str(&k["error"]));
    let error = if ks || (uk && !s_syncing) {
        if ke.is_empty() {
            s_error
        } else {
            ke
        }
    } else if s_error.is_empty() {
        ke
    } else {
        s_error
    };
    json!({"complete": kc || s_complete, "syncing": ks || s_syncing, "pages": kp.max(s_pages), "error": error})
}

struct Cached {
    data: Value,
    raw: Vec<u8>,
    known_at_ts: f64,
    members: String,
    dirty: bool,
    computed_at: f64,
}

fn cache_get(s: &Store, key: &str) -> Option<Cached> {
    let c = s.db.lock();
    type R = (String, Option<Vec<u8>>, Option<f64>, Option<String>, Option<i64>, Option<f64>);
    let r: R = c
        .query_row("SELECT data, raw, known_at_ts, members, dirty, computed_at FROM chat_stats_cache WHERE chat=?", [key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
        .optional()
        .ok()
        .flatten()?;
    let data: Value = serde_json::from_str(&r.0).ok().filter(Value::is_object)?;
    Some(Cached {
        data,
        raw: r.1.unwrap_or_default(),
        known_at_ts: r.2.unwrap_or(0.0),
        members: r.3.unwrap_or_default(),
        dirty: r.4.unwrap_or(0) != 0,
        computed_at: r.5.unwrap_or(0.0),
    })
}

#[allow(clippy::too_many_arguments)]
fn cache_put(s: &Store, key: &str, data: &Value, raw: &[u8], last_at: &str, last_ts: f64, known_at_ts: f64, members: &str, dirty: bool) {
    let _ = s.db.lock().execute(
        "INSERT INTO chat_stats_cache (chat, data, raw, last_at, last_ts, known_at_ts, members, dirty, computed_at)
           VALUES (?,?,?,?,?,?,?,?,?)
           ON CONFLICT (chat) DO UPDATE SET
             data=excluded.data, raw=excluded.raw, last_at=excluded.last_at, last_ts=excluded.last_ts,
             known_at_ts=MAX(chat_stats_cache.known_at_ts, excluded.known_at_ts),
             members=excluded.members, dirty=excluded.dirty, computed_at=excluded.computed_at",
        params![key, crate::util::dumps(data), raw, head_chars(last_at, 40), last_ts, known_at_ts, members, i64::from(dirty), s.clock.now()],
    );
}

fn sig(members: &[String]) -> String {
    let mut m = members.to_vec();
    m.sort();
    m.join(",")
}

/// Nach Abschluss eines Hintergrund-Abgleichs den gespeicherten Cache sofort aktualisieren (nur falls nötig).
pub async fn refresh_if_complete(st: &Shared, cid: &str) {
    if cid.is_empty() || own(cid) {
        return;
    }
    let target = st.store.group_of(cid).ok().flatten().filter(|g| !g.is_empty()).unwrap_or_else(|| cid.to_string());
    let members = members_for(st, &target);
    if members.is_empty() {
        return;
    }
    let s = sync_state(st, &target, &members);
    if s["complete"] != json!(true) || s["syncing"] == json!(true) {
        return;
    }
    let msig = sig(&members);
    let cached = cache_get(&st.store, &target);
    let newest = newest_db_ts(&st.store, &members);
    if let Some(c) = &cached {
        if !c.dirty && c.members == msig && !c.raw.is_empty() {
            if newest > c.known_at_ts + 0.001 {
                touch_known_at(&st.store, &target, newest);
            }
            return;
        }
    }
    let Ok((out, raw)) = acompute(st, &members).await else { return };
    let last_at = gs(&out, "last_at");
    let lt = ts(&last_at);
    cache_put(&st.store, &target, &out, &raw, &last_at, lt, lt.max(newest), &msig, false);
    invalidate_overview(&st.store);
}

// ---------------- Abgleich ----------------
struct Sink {
    store: Arc<Store>,
    cid: String,
    known: HashSet<String>,
    job: Arc<Job>,
    buf: Vec<MsgRow>,
    has_real: bool,
}

impl history::PageSink for Sink {
    fn take(&mut self, raw: &[Value], seen: &mut HashSet<String>) -> Vec<String> {
        let rows: Vec<MsgRow> = raw_to_rows(&self.cid, raw).into_iter().filter(|r| !seen.contains(&r.1)).collect();
        let mut ids = vec![];
        for r in rows {
            seen.insert(r.1.clone());
            if !self.known.contains(&r.1) && r.8 == 0 && r.9 == 0 && r.10 == 0 {
                self.has_real = true;
            }
            ids.push(r.1.clone());
            self.buf.push(r);
        }
        ids
    }
    fn flush(&mut self, complete: bool, cursor: &str, pages: i64) {
        if !self.buf.is_empty() {
            let max_ts = self.buf.iter().map(|r| r.2).fold(0.0, f64::max);
            let _ = upsert_rows(&self.store.db.lock(), &self.buf);
            self.buf.clear();
            if self.has_real {
                mark_dirty(&self.store, &self.cid);
            } else {
                touch_known_at(&self.store, &self.cid, max_ts);
            }
            self.has_real = false;
        }
        let c = self.store.db.lock();
        let (lo, hi): (Option<f64>, Option<f64>) =
            c.query_row("SELECT MIN(ts), MAX(ts) FROM chat_msgs WHERE chat=?", [&self.cid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((None, None));
        let _ = c.execute(
            "INSERT INTO chat_stats_sync (chat, complete, oldest_cursor, oldest_ts, newest_ts, synced_at, pages)
               VALUES (?,?,?,?,?,?,?)
               ON CONFLICT (chat) DO UPDATE SET
                 complete=excluded.complete, oldest_cursor=excluded.oldest_cursor,
                 oldest_ts=excluded.oldest_ts, newest_ts=excluded.newest_ts,
                 synced_at=excluded.synced_at, pages=excluded.pages",
            params![self.cid, i64::from(complete), cursor, lo.unwrap_or(0.0), hi.unwrap_or(0.0), self.store.clock.now(), pages],
        );
    }
    fn pages_done(&mut self, pages: i64) {
        self.job.pages.store(pages, Ordering::SeqCst);
    }
}

async fn sync_member(st: Shared, cid: String, job: Arc<Job>, bg: bool) {
    let res: ApiResult<()> = async {
        let _permit = if bg { st.stats.bg_sem.acquire().await } else { st.stats.sync_sem.acquire().await }.map_err(ApiError::internal)?;
        let c2 = cid.clone();
        let (srow, known) = db(&st, move |s| -> rusqlite::Result<_> {
            let c = s.db.lock();
            let srow: Option<(Option<i64>, Option<String>, Option<i64>)> = c
                .query_row("SELECT complete, oldest_cursor, pages FROM chat_stats_sync WHERE chat=?", [&c2], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            let mut q = c.prepare("SELECT id FROM chat_msgs WHERE chat=?")?;
            let known: HashSet<String> = q.query_map([&c2], |r| r.get::<_, String>(0))?.filter_map(Result::ok).collect();
            Ok((srow, known))
        })
        .await?;
        let was_complete = srow.as_ref().is_some_and(|r| r.0.unwrap_or(0) != 0) && !known.is_empty();
        let saved = srow.as_ref().and_then(|r| r.1.clone()).unwrap_or_default();
        let pages = srow.as_ref().and_then(|r| r.2).unwrap_or(0);
        job.pages.store(pages, Ordering::SeqCst);
        let mut sink = Sink { store: st.store.clone(), cid: cid.clone(), known: known.clone(), job: job.clone(), buf: vec![], has_real: false };
        let fetch = |cur: String| {
            let (st, cid) = (st.clone(), cid.clone());
            async move { crate::api::messages::fetch_messages(&st, &cid, &cur, "before", false).await }
        };
        history::sync_pages(
            fetch,
            history::SyncArgs { known: &known, was_complete, saved_cursor: &saved, pages, pause: if bg { 0.03 } else { 0.01 } },
            &mut sink,
        )
        .await
    }
    .await;
    if let Err(e) = res {
        let msg = if e.status.as_u16() == 404 {
            "Chat nicht mehr in Beeper".to_string()
        } else if e.detail.is_null() {
            "Internal Server Error".to_string()
        } else {
            head_chars(&crate::util::py_str_any(&e.detail), 200).to_string()
        };
        tracing::info!(target: "ida.chats.stats", "Statistik-Abgleich {cid}: {msg}");
        *lk(&job.error) = msg;
    }
    job.done.store(true, Ordering::SeqCst);
    refresh_if_complete(&st, &cid).await;
}

fn start_sync(st: &Shared, members: &[String], force: bool, bypass_stale: bool, bg: bool) {
    let now = st.clock.now();
    let states: HashMap<String, (bool, f64)> = {
        let c = st.store.db.lock();
        c.prepare(&format!("SELECT chat, complete, synced_at FROM chat_stats_sync WHERE chat IN ({})", ph(members.len())))
            .and_then(|mut q| {
                q.query_map(params_from_iter(members), |r| {
                    Ok((r.get::<_, String>(0)?, (r.get::<_, Option<i64>>(1)?.unwrap_or(0) != 0, r.get::<_, Option<f64>>(2)?.unwrap_or(0.0))))
                })
                .map(|it| it.filter_map(Result::ok).collect())
            })
            .unwrap_or_default()
    };
    for cid in members {
        if own(cid) || st.stats.running(cid) {
            continue;
        }
        let (complete, synced_at) = states.get(cid).copied().unwrap_or((false, 0.0));
        if !force && !bypass_stale && complete && now - synced_at < SYNC_STALE_S {
            continue;
        }
        let job = Arc::new(Job { pages: AtomicI64::new(0), error: Mutex::new(String::new()), done: AtomicBool::new(false) });
        lk(&st.stats.jobs).insert(cid.clone(), job.clone());
        tokio::spawn(sync_member(st.clone(), cid.clone(), job, bg));
    }
}

fn needs_initial_sync(st: &Shared, target: &str, members: &[String]) -> bool {
    if members.is_empty() {
        return false;
    }
    let s = sync_state(st, target, members);
    if s["syncing"] == json!(true) {
        return false;
    }
    if s["complete"] != json!(true) {
        return true;
    }
    // nur fehlende Ergebnisse vorberechnen; „dirty“ rechnet erst beim Öffnen neu
    cache_get(&st.store, target).is_none_or(|c| c.raw.is_empty())
}

async fn bg_worker(st: Shared) {
    loop {
        let uid = {
            let mut p = lk(&st.stats.bg_pending);
            if p.is_empty() {
                st.stats.bg_running.store(false, Ordering::SeqCst);
                return;
            }
            p.remove(0)
        };
        if uid.is_empty() || own(&uid) {
            continue;
        }
        let members = members_for(&st, &uid);
        if members.is_empty() || !needs_initial_sync(&st, &uid, &members) {
            continue;
        }
        let s = sync_state(&st, &uid, &members);
        if s["complete"] != json!(true) {
            if use_keep(&st, &uid, &members) {
                keep::start_sync(&st, &uid, false, false, true, false).await;
            } else {
                start_sync(&st, &members, false, false, true);
            }
            // warten, bis diese Einheit fertig ist, bevor der nächste Chat startet (schont Beeper & CPU)
            while members.iter().any(|m| st.stats.running(m)) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        } else {
            refresh_if_complete(&st, &uid).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Plant noch nicht vollständig erfasste Chats einmalig für den sanften Hintergrund-Abgleich ein.
pub fn auto_schedule(st: &Shared, chat_ids: &[String]) {
    let targets = uniq(
        chat_ids
            .iter()
            .filter(|x| !x.is_empty() && !own(x))
            .map(|x| st.store.group_of(x).ok().flatten().filter(|g| !g.is_empty()).unwrap_or_else(|| x.clone())),
    );
    {
        let mut k = lk(&st.stats.known_units);
        for t in &targets {
            if !k.contains(t) {
                k.push(t.clone());
            }
        }
    }
    if targets.is_empty() {
        return;
    }
    let (done_sync, done_cache, k_done) = {
        let c = st.store.db.lock();
        let set = |sql: &str| -> HashSet<String> {
            c.prepare(sql).and_then(|mut q| q.query_map([], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect())).unwrap_or_default()
        };
        (
            set("SELECT chat FROM chat_stats_sync WHERE complete=1"),
            set("SELECT chat FROM chat_stats_cache WHERE length(raw) > 0"),
            set("SELECT chat FROM keep_sync WHERE complete=1"),
        )
    };
    for t in targets {
        let members = members_for(st, &t);
        if members.is_empty() {
            continue;
        }
        if members.iter().all(|m| done_sync.contains(m) || k_done.contains(m)) && done_cache.contains(&t) {
            continue;
        }
        let mut p = lk(&st.stats.bg_pending);
        if !p.contains(&t) {
            p.push(t);
        }
    }
    if !lk(&st.stats.bg_pending).is_empty() && !st.stats.bg_running.swap(true, Ordering::SeqCst) {
        tokio::spawn(bg_worker(st.clone()));
    }
}

/// Einmaliger sanfter Hintergrund-Abgleich aller noch nicht erfassten Chats nach Serverstart.
pub async fn startup(st: Shared) {
    if st.settings.archive_poll_s <= 0.0 {
        return;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    let extra = discover_chats(&st, true).await;
    let units: Vec<String> = all_known_units(&st, &extra).into_iter().map(|u| u.0).collect();
    auto_schedule(&st, &units);
}

async fn kept_stats(st: &Shared, orig: &str) -> ApiResult<Value> {
    let (s, o) = (st.store.clone(), orig.to_string());
    tokio::task::spawn_blocking(move || kept_stats_sync(&s, &o)).await.map_err(ApiError::internal)?
}

fn kept_stats_sync(s: &Store, orig: &str) -> ApiResult<Value> {
    let key = format!("kept:{orig}");
    let sync_info = json!({"complete": true, "syncing": false, "pages": 0, "error": ""});
    if let Some(c) = cache_get(s, &key) {
        if !c.dirty && !c.raw.is_empty() {
            let mut d = c.data;
            d["enabled"] = json!(true);
            d["sync"] = sync_info;
            return Ok(d);
        }
    }
    let rows: Vec<(String, String)> = {
        let c = s.db.lock();
        let mut q = c.prepare("SELECT data, CASE WHEN sub != '' THEN sub ELSE chat END FROM kept_msgs WHERE chat=?")?;
        let v = q
            .query_map([orig], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<String>>(1)?.unwrap_or_default())))?
            .filter_map(Result::ok)
            .collect();
        v
    };
    let mut mems = uniq(rows.iter().map(|(_, sub)| if sub.is_empty() { orig.to_string() } else { sub.clone() }));
    if mems.is_empty() {
        mems = vec![orig.to_string()];
    }
    let (mut out, raw) = compute(&mems, &rows, &[]).map_err(ApiError::internal)?;
    let last_at = gs(&out, "last_at");
    let lt = ts(&last_at);
    cache_put(s, &key, &out, &raw, &last_at, lt, lt, &sig(&mems), false);
    out["enabled"] = json!(true);
    out["sync"] = sync_info;
    Ok(out)
}

/// Lokale Metadaten (Titel, Netzwerk) ohne Netzwerkabfragen.
fn meta_map(st: &Shared) -> HashMap<String, (String, String)> {
    let mut out: HashMap<String, (String, String)> = HashMap::new();
    let snap = st.list.last().unwrap_or(Value::Null);
    let or_chat = |v: String| if v.is_empty() { "Chat".to_string() } else { v };
    for c in snap.get("items").and_then(Value::as_array).into_iter().flatten() {
        let cid = gs(c, "id");
        if !cid.is_empty() {
            out.insert(cid, (or_chat(gs(c, "title")), gs(c, "network")));
        }
        for m in c.get("merged").and_then(Value::as_array).into_iter().flatten() {
            let mid = gs(m, "id");
            if !mid.is_empty() {
                let t = Some(gs(m, "title")).filter(|x| !x.is_empty()).unwrap_or_else(|| gs(c, "title"));
                let n = Some(gs(m, "network")).filter(|x| !x.is_empty()).unwrap_or_else(|| gs(c, "network"));
                out.entry(mid).or_insert((or_chat(t), n));
            }
        }
    }
    for k in keep::kept_list(&st.store).unwrap_or_default() {
        let orig = gs(&k, "orig");
        if !orig.is_empty() {
            out.entry(orig).or_insert((or_chat(gs(&k, "title")), gs(&k, "network")));
        }
    }
    let metas = st.store.metas().unwrap_or_default();
    let names = st.store.chat_names().unwrap_or_default();
    let groups = st.store.groups().unwrap_or_default();
    for (gid, mems) in &groups {
        let gname = metas.get(gid).map(|m| m.name.clone()).unwrap_or_default();
        let first_t = mems.iter().map(|m| m.title.clone()).find(|t| !t.is_empty()).unwrap_or_default();
        let nets = uniq(mems.iter().map(|m| m.network.clone()).filter(|n| !n.is_empty())).join("|");
        out.insert(gid.clone(), (or_chat([gname.clone(), first_t].into_iter().find(|t| !t.is_empty()).unwrap_or_default()), nets));
        for m in mems {
            if !m.id.is_empty() {
                let t = [names.get(&m.id).cloned().unwrap_or_default(), m.title.clone(), gname.clone()].into_iter().find(|t| !t.is_empty()).unwrap_or_default();
                out.insert(m.id.clone(), (or_chat(t), m.network.clone()));
            }
        }
    }
    for (cid, cname) in &names {
        if !cname.is_empty() && !groups.contains_key(cid) {
            let cur = out.get(cid).cloned().unwrap_or(("Chat".into(), String::new()));
            out.insert(cid.clone(), (cname.clone(), cur.1));
        }
    }
    out
}

/// Alle bekannten Chat-Einheiten (Gruppen + Einzelchats + gesicherte Chats).
fn all_known_units(st: &Shared, extra: &[String]) -> Vec<(String, Vec<String>)> {
    let mut cands: Vec<String> = lk(&st.stats.known_units).clone();
    let snap = st.list.last().unwrap_or(Value::Null);
    cands.extend(snap.get("items").and_then(Value::as_array).into_iter().flatten().map(|c| gs(c, "id")).filter(|x| !x.is_empty()));
    cands.extend(st.store.groups().unwrap_or_default().into_keys());
    cands.extend(keep::kept_list(&st.store).unwrap_or_default().iter().map(|k| gs(k, "orig")).filter(|x| !x.is_empty()));
    {
        let c = st.store.db.lock();
        let col = |sql: &str| -> Vec<String> {
            c.prepare(sql).and_then(|mut q| q.query_map([], |r| r.get::<_, String>(0)).map(|it| it.filter_map(Result::ok).collect())).unwrap_or_default()
        };
        cands.extend(col("SELECT DISTINCT chat FROM chat_msgs"));
        cands.extend(col("SELECT chat FROM chat_stats_sync"));
        cands.extend(
            col("SELECT chat FROM chat_stats_cache WHERE chat!='__overview__'").into_iter().map(|c| c.strip_prefix("kept:").map(String::from).unwrap_or(c)),
        );
        cands.extend(col("SELECT DISTINCT sub FROM kept_msgs WHERE sub!=''"));
    }
    cands.extend(extra.iter().cloned());
    let mut seen = HashSet::new();
    let mut units = vec![];
    for raw in cands {
        if raw.is_empty() || own(&raw) {
            continue;
        }
        let grp = st.store.group_of(&raw).ok().flatten().filter(|g| !g.is_empty()).unwrap_or(raw);
        if !seen.insert(grp.clone()) {
            continue;
        }
        let mems = members_for(st, &grp);
        if !mems.is_empty() {
            units.push((grp, mems));
        }
    }
    units
}

async fn discover_chats(st: &Shared, force: bool) -> Vec<String> {
    let now = st.clock.now();
    {
        let mut l = lk(&st.stats.last_discover);
        if !force && now - *l < DISCOVER_TTL_S {
            return vec![];
        }
        *l = now;
    }
    let chats = crate::api::list::rest_chats_safe(st).await;
    let ids: Vec<String> = chats.iter().filter(|c| c.get("id").is_some_and(truthy)).map(|c| py_str(&c["id"])).filter(|i| !own(i)).collect();
    let mut k = lk(&st.stats.known_units);
    for i in &ids {
        if !k.contains(i) {
            k.push(i.clone());
        }
    }
    ids
}

// ---------------- Routen ----------------
pub async fn list_enabled(st: Shared, _r: Req) -> ApiResult<Response> {
    let ids: Vec<String> = all_known_units(&st, &[]).into_iter().map(|u| u.0).collect();
    Ok(json_resp(&json!({"items": ids})))
}

pub async fn chat_stats_enable(st: Shared, r: Req) -> ApiResult<Response> {
    let b: Value = crate::error::parse_body(&r.body)?;
    match b.get("enabled") {
        None => return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body", "enabled"], "msg": "Field required", "input": b})])),
        Some(v) => {
            crate::api::lax_bool(v, &["body", "enabled"])?;
        }
    }
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    if chat_id == "ida" || chat_id.starts_with("untis:") {
        return Ok(json_resp(&json!({"supported": false})));
    }
    Ok(json_resp(&chat_stats_v(&st, &chat_id, true, "").await?))
}

fn empty_overview() -> Value {
    json!({"chats": 0, "total_chats": 0, "enabled": [], "syncing": false, "total": 0, "mine": 0, "other": 0, "mine_pct": 0.0, "other_pct": 0.0,
        "reply_mine": null, "reply_other": null,
        "starters": {"mine": 0, "other": 0, "total": 0, "mine_pct": 0.0, "other_pct": 0.0, "gap_hours": CONVO_GAP_S / 3600},
        "by_network": [], "chat_list": [], "first_at": "", "last_at": ""})
}

fn with(mut v: Value, enabled: &[String], syncing: bool) -> Value {
    v["enabled"] = json!(enabled);
    v["total_chats"] = json!(enabled.len());
    v["syncing"] = json!(syncing);
    v
}

/// Gesamt-Statistiken über alle Chats – in Rust aggregiert und in chats.db zwischengespeichert.
pub async fn stats_overview(st: Shared, r: Req) -> ApiResult<Response> {
    let sync = r.qbool("sync")?;
    let auto = sync || st.settings.archive_poll_s > 0.0;
    let mut extra = vec![];
    if auto {
        extra = discover_chats(&st, sync).await;
        if !extra.is_empty() {
            auto_schedule(&st, &extra);
        }
    }
    let units = all_known_units(&st, &extra);
    if auto {
        auto_schedule(&st, &units.iter().map(|u| u.0.clone()).collect::<Vec<_>>());
    }
    if units.is_empty() {
        return Ok(json_resp(&empty_overview()));
    }
    let mut parts: Vec<String> = units.iter().map(|(u, m)| format!("{u}:{}", sig(m))).collect();
    parts.sort();
    let unit_sig = parts.join(",");
    let ids: Vec<String> = units.iter().map(|u| u.0.clone()).collect();
    let bg = !lk(&st.stats.bg_pending).is_empty() || st.stats.bg_running.load(Ordering::SeqCst);
    let syncing = bg || units.iter().any(|(u, m)| sync_state(&st, u, m)["syncing"] == json!(true));
    if let Some(c) = cache_get(&st.store, "__overview__") {
        if !c.dirty && c.members == unit_sig && !syncing {
            return Ok(json_resp(&with(c.data, &ids, false)));
        }
        // während des (evtl. stundenlangen) Erstabgleichs nicht bei jeder Abfrage alles neu rechnen
        if syncing && !sync && st.clock.now() - c.computed_at < OVERVIEW_SYNC_TTL_S {
            return Ok(json_resp(&with(c.data, &ids, true)));
        }
    }
    let meta = meta_map(&st);
    let cache_rows: HashMap<String, (Vec<u8>, bool, String)> = {
        let c = st.store.db.lock();
        c.prepare("SELECT chat, raw, dirty, members FROM chat_stats_cache WHERE chat!='__overview__'")
            .and_then(|mut q| {
                q.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        (
                            r.get::<_, Option<Vec<u8>>>(1)?.unwrap_or_default(),
                            r.get::<_, Option<i64>>(2)?.unwrap_or(0) != 0,
                            r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        ),
                    ))
                })
                .map(|it| it.filter_map(Result::ok).collect())
            })
            .unwrap_or_default()
    };
    let mut rust_units = vec![];
    for (uid, mems) in &units {
        let msig = sig(mems);
        let kkey = format!("kept:{uid}");
        let hit = cache_rows.get(uid).or_else(|| cache_rows.get(&kkey));
        let raw = match hit {
            Some((raw, dirty, m)) if !dirty && !raw.is_empty() && (*m == msig || cache_rows.contains_key(&kkey)) => raw.clone(),
            _ => {
                let (out, raw) = acompute(&st, mems).await?;
                if out["total"].as_i64().unwrap_or(0) > 0 {
                    let s = sync_state(&st, uid, mems);
                    if s["complete"] == json!(true) && s["syncing"] != json!(true) {
                        let last_at = gs(&out, "last_at");
                        let lt = ts(&last_at);
                        cache_put(&st.store, uid, &out, &raw, &last_at, lt, lt.max(newest_db_ts(&st.store, mems)), &msig, false);
                    }
                    raw
                } else {
                    vec![]
                }
            }
        };
        if raw.is_empty() {
            continue;
        }
        let (title, network) = meta.get(uid).cloned().unwrap_or_default();
        let sub_nets = mems
            .iter()
            .map(|sub| {
                let n = meta.get(sub).map(|m| m.1.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| network.clone());
                let k = crate::org::net_key(&n);
                (sub.clone(), if k.is_empty() { "chat".to_string() } else { k })
            })
            .collect();
        rust_units.push(Unit { id: uid.clone(), title: if title.is_empty() { "Chat".into() } else { title }, network, sub_nets, raw });
    }
    let out = tokio::task::spawn_blocking(move || overview(&rust_units)).await.map_err(ApiError::internal)?.map_err(ApiError::internal)?;
    let last_at = gs(&out, "last_at");
    cache_put(&st.store, "__overview__", &out, &[], &last_at, ts(&last_at), ts(&last_at), &unit_sig, syncing);
    Ok(json_resp(&with(out, &ids, syncing)))
}

async fn chat_stats_v(st: &Shared, chat_id: &str, sync: bool, at: &str) -> ApiResult<Value> {
    if chat_id == "ida" || chat_id.starts_with("untis:") {
        return Ok(json!({"supported": false}));
    }
    if let Some(orig) = chat_id.strip_prefix("kept:") {
        return kept_stats(st, orig).await;
    }
    let members = members_for(st, chat_id);
    if members.is_empty() {
        return Ok(json!({"supported": false}));
    }
    let key = st.store.group_of(chat_id).ok().flatten().filter(|g| !g.is_empty()).unwrap_or_else(|| chat_id.to_string());
    let msig = sig(&members);
    let mut s = sync_state(st, chat_id, &members);
    let at_ts = ts(at);
    let cached = cache_get(&st.store, &key);
    let ok_cache = |c: &Cached| !c.dirty && c.members == msig && !c.raw.is_empty();
    let done = |s: &Value| s["complete"] == json!(true) && s["syncing"] != json!(true);
    if let Some(c) = &cached {
        if ok_cache(c) && done(&s) && (at_ts <= 0.0 || at_ts <= c.known_at_ts + 0.001) {
            let mut d = c.data.clone();
            d["enabled"] = json!(true);
            d["sync"] = s;
            return Ok(d);
        }
    }
    let newest = newest_db_ts(&st.store, &members);
    if sync && (s["complete"] != json!(true) || at_ts > newest + 0.001) {
        let bypass = at_ts > newest + 0.001;
        if use_keep(st, chat_id, &members) {
            keep::start_sync(st, chat_id, false, false, false, bypass).await;
        } else {
            start_sync(st, &members, false, bypass, false);
        }
        s = sync_state(st, chat_id, &members);
    }
    if let Some(c) = &cached {
        if ok_cache(c) && s["syncing"] == json!(true) {
            let mut d = c.data.clone();
            d["enabled"] = json!(true);
            d["sync"] = s;
            return Ok(d);
        }
    }
    let (mut out, raw) = acompute(st, &members).await?;
    let last_at = gs(&out, "last_at");
    let lt = ts(&last_at);
    if done(&s) {
        cache_put(&st.store, &key, &out, &raw, &last_at, lt, newest.max(lt).max(at_ts), &msig, false);
        invalidate_overview(&st.store);
    }
    out["enabled"] = json!(true);
    out["sync"] = s;
    Ok(out)
}

pub async fn chat_stats(st: Shared, r: Req) -> ApiResult<Response> {
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let (sync, at) = (r.qbool("sync")?, r.qs("at"));
    Ok(json_resp(&chat_stats_v(&st, &chat_id, sync, &at).await?))
}

/// Kompletten Verlauf eines Chats für Sicherung & Statistiken nachladen.
pub async fn chat_stats_sync(st: Shared, r: Req) -> ApiResult<Response> {
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    if chat_id == "ida" || chat_id.starts_with("untis:") {
        return Ok(json_resp(&json!({"supported": false})));
    }
    if let Some(orig) = chat_id.strip_prefix("kept:") {
        mark_dirty(&st.store, &chat_id);
        return Ok(json_resp(&kept_stats(&st, orig).await?));
    }
    let members = members_for(&st, &chat_id);
    if members.is_empty() {
        return Ok(json_resp(&json!({"supported": false})));
    }
    mark_dirty(&st.store, &chat_id);
    if st.store.pref_flag("auto_keep", false).unwrap_or(false) || keep::is_kept(&st.store, &chat_id, &members).unwrap_or(false) {
        let _ = keep::unskip(&st.store, &chat_id, &members);
        keep::start_sync(&st, &chat_id, true, false, false, false).await;
    } else {
        start_sync(&st, &members, true, false, false);
    }
    let (mut out, _) = acompute(&st, &members).await?;
    out["enabled"] = json!(true);
    out["sync"] = sync_state(&st, &chat_id, &members);
    Ok(json_resp(&out))
}
