//! Gesicherte Chats (Umbau von `chats/app/keep.py`): der ganze Verlauf eines Chats samt Bildern, Videos und Sprachnachrichten liegt in
//! chats.db. Kennt Beeper den Chat nicht mehr, bleibt die Sicherung als eigener Chat „kept:<Chat-ID>“ (nur lesen), bis man sie löscht.
//! Lange Verläufe laufen inkrementell im Hintergrund (`history::sync_pages`).
//!
//! Dazu „Chat löschen“ (`POST /chats/{id}/hide`): in Beeper archivieren und hier ausblenden, bis eine neue Nachricht kommt.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use axum::response::Response;
use futures_util::future::join_all;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;

use crate::api::{bytes_resp, check_ids, db, json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::history;
use crate::hooks;
use crate::state::Shared;
use crate::store::{tkey, Store, StoreResult};
use crate::util::{dumps, head_chars, py_str, truthy};

pub const PREFIX: &str = "kept:";
/// Nachrichten pro Seite beim Lesen einer Sicherung
pub const PAGE: usize = 150;
/// höchstens 1 GB Dateien je Chat
pub const MAX_MEDIA_TOTAL: i64 = 1024 * 1024 * 1024;
const MEDIA_KINDS: [&str; 4] = ["image", "video", "audio", "file"];
/// ab wann ein bereits fertiger Chat beim Öffnen kurz nach neuen Nachrichten schaut
pub const SYNC_STALE_S: f64 = 60.0;

type Job = Arc<Mutex<Map<String, Value>>>;

/// Zustand des Moduls (`_jobs`, `_sync_sem`, `_auto_sem`, `_auto_task`, `_auto_pending`, `_auto_changed`).
pub struct Keep {
    /// in Reihenfolge des ersten Eintrags (wie ein Python-dict)
    jobs: Mutex<Vec<(String, Job)>>,
    sync_sem: Semaphore,
    auto_sem: Semaphore,
    auto: Mutex<AutoQueue>,
}

#[derive(Default)]
struct AutoQueue {
    pending: Vec<String>,
    changed: HashSet<String>,
    running: bool,
}

impl Default for Keep {
    fn default() -> Self {
        Self { jobs: Mutex::new(vec![]), sync_sem: Semaphore::new(2), auto_sem: Semaphore::new(1), auto: Mutex::new(AutoQueue::default()) }
    }
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Keep {
    fn get(&self, cid: &str) -> Option<Job> {
        lk(&self.jobs).iter().find(|(k, _)| k == cid).map(|(_, j)| j.clone())
    }
    fn set(&self, cid: &str, job: Job) {
        let mut g = lk(&self.jobs);
        match g.iter_mut().find(|(k, _)| k == cid) {
            Some(x) => x.1 = job,
            None => g.push((cid.to_string(), job)),
        }
    }
    fn remove(&self, cid: &str) {
        lk(&self.jobs).retain(|(k, _)| k != cid);
    }
    fn active(&self, cid: &str) -> bool {
        self.get(cid).is_some_and(|j| matches!(lk(&j).get("state").and_then(Value::as_str), Some("running" | "files")))
    }
}

fn jset(job: &Job, k: &str, v: Value) {
    lk(job).insert(k.into(), v);
}

fn jint(job: &Job, k: &str) -> i64 {
    lk(job).get(k).and_then(crate::util::py_int).unwrap_or(0) as i64
}

fn jbool(job: &Job, k: &str) -> bool {
    lk(job).get(k).is_some_and(truthy)
}

/// `_job_view`
pub fn job_view(st: &Shared, cid: &str) -> Value {
    match st.keep.get(cid) {
        Some(j) => Value::Object(lk(&j).iter().filter(|(k, _)| !k.starts_with('_')).map(|(k, v)| (k.clone(), v.clone())).collect()),
        None => json!({"state": "none"}),
    }
}

fn key(k: &str) -> ApiResult<String> {
    check_ids(&[k])?;
    Ok(k.to_string())
}

fn own(c: &str) -> bool {
    c == "ida" || c.starts_with("untis:") || c.starts_with(PREFIX)
}

fn uniq(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

fn ph(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// SQLite-Wert wie Python ihn liest (int, float, str, None).
fn col(r: &rusqlite::Row, i: usize) -> Value {
    use rusqlite::types::ValueRef;
    match r.get_ref(i) {
        Ok(ValueRef::Integer(n)) => json!(n),
        Ok(ValueRef::Real(f)) => json!(f),
        Ok(ValueRef::Text(t)) => json!(String::from_utf8_lossy(t)),
        Ok(ValueRef::Blob(b)) => json!(String::from_utf8_lossy(b)),
        _ => Value::Null,
    }
}

const ROW_COLS: &str = "id, title, network, type, about, saved, n, files, bytes, last, at";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let cid = py_str(&col(r, 0));
    let or = |i: usize, d: &str| Some(col(r, i)).filter(truthy).unwrap_or_else(|| json!(d));
    let last = col(r, 9);
    Ok(json!({"id": format!("{PREFIX}{cid}"), "orig": cid, "title": or(1, "Chat"), "network": or(2, ""), "type": or(3, "single"), "kept": true,
        "saved": col(r, 5), "n": col(r, 6), "files": col(r, 7), "bytes": col(r, 8), "last": if truthy(&last) { json!({"text": last}) } else { Value::Null },
        "at": or(10, ""), "unread": 0, "av": format!("{PREFIX}{cid}")}))
}

pub fn kept_list(s: &Store) -> StoreResult<Vec<Value>> {
    let c = s.db.lock();
    let mut q = c.prepare(&format!("SELECT {ROW_COLS} FROM kept ORDER BY at DESC"))?;
    let rows = q.query_map([], row)?.collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn any_in(s: &Store, table_col: &str, ids: &[String]) -> StoreResult<bool> {
    if ids.is_empty() {
        return Ok(false);
    }
    let c = s.db.lock();
    let sql = format!("SELECT 1 FROM {table_col} IN ({}) LIMIT 1", ph(ids.len()));
    Ok(c.query_row(&sql, params_from_iter(ids), |_| Ok(())).optional()?.is_some())
}

pub fn is_kept(s: &Store, cid: &str, members: &[String]) -> StoreResult<bool> {
    any_in(s, "kept WHERE id", &uniq(std::iter::once(cid.to_string()).chain(members.iter().cloned())))
}

pub fn is_skipped(s: &Store, cid: &str, members: &[String]) -> StoreResult<bool> {
    any_in(s, "kept_skip WHERE chat", &uniq(std::iter::once(cid.to_string()).chain(members.iter().cloned())))
}

pub fn unskip(s: &Store, cid: &str, members: &[String]) -> StoreResult<()> {
    let c = s.db.lock();
    for i in uniq(std::iter::once(cid.to_string()).chain(members.iter().cloned())) {
        c.execute("DELETE FROM kept_skip WHERE chat=?", [i])?;
    }
    Ok(())
}

/// `sync_state`: Stand der Sicherung der Teil-Chats (für die Statistik).
pub fn sync_state(st: &Shared, members: &[String], extra_ids: &[String]) -> StoreResult<Value> {
    if members.is_empty() {
        return Ok(json!({"complete": true, "syncing": false, "pages": 0, "error": ""}));
    }
    let rows: HashMap<String, (bool, i64)> = {
        let c = st.store.db.lock();
        let mut q = c.prepare(&format!("SELECT chat, complete, oldest_cursor, synced_at, pages FROM keep_sync WHERE chat IN ({})", ph(members.len())))?;
        let v = q
            .query_map(params_from_iter(members), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0) != 0, r.get::<_, Option<i64>>(4)?.unwrap_or(0)))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        v.into_iter().map(|(a, b, c)| (a, (b, c))).collect()
    };
    let check = uniq(members.iter().chain(extra_ids).cloned());
    let complete = members.iter().all(|m| rows.get(m).is_some_and(|r| r.0));
    let syncing = check.iter().any(|x| st.keep.active(x));
    let mut pages: i64 = members.iter().map(|m| rows.get(m).map_or(0, |r| r.1)).sum();
    for x in &check {
        if st.keep.active(x) {
            pages = pages.max(st.keep.get(x).map_or(0, |j| jint(&j, "pages")));
        }
    }
    let error = check
        .iter()
        .filter_map(|x| st.keep.get(x))
        .map(|j| lk(&j).get("error").filter(|e| truthy(e)).cloned())
        .find(Option::is_some)
        .flatten()
        .unwrap_or(json!(""));
    Ok(json!({"complete": complete, "syncing": syncing, "pages": pages, "error": error}))
}

fn kept_rows(c: &Connection, cid: &str, kids: &[String]) -> rusqlite::Result<HashMap<String, String>> {
    let mut out = HashMap::new();
    for part in kids.chunks(400) {
        let sql = format!("SELECT id, data FROM kept_msgs WHERE chat=? AND id IN ({})", ph(part.len()));
        let mut q = c.prepare(&sql)?;
        let args: Vec<&str> = std::iter::once(cid).chain(part.iter().map(String::as_str)).collect();
        for r in q.query_map(params_from_iter(args), |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))? {
            let (k, v) = r?;
            out.insert(k, v);
        }
    }
    Ok(out)
}

fn kid(m: &Value) -> String {
    format!("{}|{}", py_str(&m["chat"]), py_str(&m["id"]))
}

/// Gelöschte Nachrichten überschreiben keine bereits gesicherten Inhalte in kept_msgs.
fn preserve_deleted(c: &Connection, cid: &str, items: Vec<Value>) -> rusqlite::Result<Vec<Value>> {
    let del: Vec<String> = items.iter().filter(|m| m.get("deleted").is_some_and(truthy) && m.get("id").is_some_and(truthy)).map(kid).collect();
    if del.is_empty() {
        return Ok(items);
    }
    let old: HashMap<String, Value> = kept_rows(c, cid, &del)?.into_iter().filter_map(|(k, raw)| serde_json::from_str(&raw).ok().map(|v| (k, v))).collect();
    if old.is_empty() {
        return Ok(items);
    }
    Ok(items
        .into_iter()
        .map(|mut m| {
            let Some(o) = old.get(&kid(&m)) else { return m };
            let o_del = o.get("deleted").is_some_and(truthy);
            if m.get("deleted").is_some_and(truthy) && (!o_del || o.get("was").is_some_and(truthy)) && !m.get("was").is_some_and(truthy) {
                let was = if o_del {
                    o.get("was").cloned().unwrap_or(Value::Null)
                } else {
                    json!({"text": o.get("text").filter(|v| truthy(v)).cloned().unwrap_or(json!("")), "files": o.get("files").filter(|v| truthy(v)).cloned().unwrap_or(json!([]))})
                };
                if truthy(&was) && (was.get("text").is_some_and(truthy) || was.get("files").is_some_and(truthy)) {
                    m["was"] = was;
                }
            }
            m
        })
        .collect())
}

/// Doppelte Statistik-Zeilen in chat_msgs entfernen, sobald die Sicherung den Teil-Chat komplett hält.
fn cleanup_stats_dup(c: &Connection, sub: &str) {
    let _ = c.execute("DELETE FROM chat_msgs WHERE chat=?", [sub]);
    let _ = c.execute("DELETE FROM chat_stats_sync WHERE chat=?", [sub]);
}

#[derive(Clone, Default)]
pub struct Hint {
    title: String,
    net: String,
    typ: String,
    about_json: Option<String>,
}

fn update_kept_header(
    c: &Connection,
    cid: &str,
    h: &Hint,
    files_n: Option<i64>,
    total_bytes: Option<i64>,
    create_missing: bool,
    now: f64,
) -> rusqlite::Result<()> {
    type Cur = (Option<String>, Option<String>, Option<String>, Option<String>, Option<i64>, Option<i64>);
    let cur: Option<Cur> = c
        .query_row("SELECT title, network, type, about, files, bytes FROM kept WHERE id=?", [cid], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
        })
        .optional()?;
    if cur.is_none() && !create_missing {
        return Ok(());
    }
    let n: i64 = c.query_row("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", [cid], |r| r.get(0))?;
    let last: Option<(Option<String>, Option<String>)> =
        c.query_row("SELECT at, data FROM kept_msgs WHERE chat=? ORDER BY at DESC LIMIT 1", [cid], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let (mut last_at, mut last_txt) = (String::new(), String::new());
    if let Some((at, data)) = last {
        last_at = at.unwrap_or_default();
        let raw = data.filter(|d| !d.is_empty()).unwrap_or_else(|| "{}".into());
        if let Ok(lm) = serde_json::from_str::<Value>(&raw) {
            let t = lm.get("text").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| {
                match lm.get("files").and_then(Value::as_array).and_then(|a| a.first()) {
                    Some(f) => match f.get("kind").and_then(Value::as_str).unwrap_or("") {
                        "audio" => "🎤 Sprachnachricht",
                        "video" => "🎥 Video",
                        "image" => "📷 Foto",
                        _ => "📎 Datei",
                    }
                    .into(),
                    None => String::new(),
                }
            });
            last_txt = head_chars(&t, 200).to_string();
        }
    }
    let pick =
        |a: &str, b: Option<&Option<String>>| -> String { Some(a.to_string()).filter(|x| !x.is_empty()).or_else(|| b.cloned().flatten()).unwrap_or_default() };
    let mut title = pick(&h.title, cur.as_ref().map(|c| &c.0));
    if title.is_empty() {
        title = "Chat".into();
    }
    let net = pick(&h.net, cur.as_ref().map(|c| &c.1));
    let mut typ = pick(&h.typ, cur.as_ref().map(|c| &c.2));
    if typ.is_empty() {
        typ = "single".into();
    }
    let about = match &h.about_json {
        Some(a) => Some(a.clone()),
        None => cur.as_ref().map_or(Some("{}".into()), |c| c.3.clone()),
    };
    let files = files_n.unwrap_or_else(|| cur.as_ref().and_then(|c| c.4).unwrap_or(0));
    let bytes = total_bytes.unwrap_or_else(|| cur.as_ref().and_then(|c| c.5).unwrap_or(0));
    c.execute(
        "INSERT OR REPLACE INTO kept (id, title, network, type, about, saved, n, files, bytes, last, at) VALUES (?,?,?,?,?,?,?,?,?,?,?)",
        params![cid, title, net, typ, about, now, n, files, bytes, last_txt, last_at],
    )?;
    Ok(())
}

fn save_sync_row(c: &Connection, sub: &str, complete: bool, cursor: &str, pages: i64, now: f64) -> rusqlite::Result<()> {
    // ISO-Zeiten sortieren als Text richtig – SQLite liefert Min/Max direkt
    let (lo, hi): (Option<String>, Option<String>) =
        c.query_row("SELECT MIN(at), MAX(at) FROM kept_msgs WHERE sub=? AND at != ''", [sub], |r| Ok((r.get(0)?, r.get(1)?)))?;
    c.execute(
        "INSERT INTO keep_sync (chat, complete, oldest_cursor, oldest_ts, newest_ts, synced_at, pages)
           VALUES (?,?,?,?,?,?,?)
           ON CONFLICT (chat) DO UPDATE SET
             complete=excluded.complete, oldest_cursor=excluded.oldest_cursor,
             oldest_ts=excluded.oldest_ts, newest_ts=excluded.newest_ts,
             synced_at=excluded.synced_at, pages=excluded.pages",
        params![sub, complete as i64, cursor, history::ts(lo.as_deref()), history::ts(hi.as_deref()), now, pages],
    )?;
    Ok(())
}

// ---------------- Statistik-Anschluss (stats.mark_dirty / touch_known_at; nur SQL, die Statistik selbst kommt mit Phase 4) ----------------
fn stats_keys(s: &Store, chat_id: &str, overview: bool) -> StoreResult<Vec<String>> {
    let orig = chat_id.strip_prefix(PREFIX).unwrap_or(chat_id).to_string();
    let grp = s.group_of(&orig)?.filter(|g| !g.is_empty()).unwrap_or_else(|| orig.clone());
    let mut k = vec![chat_id.to_string(), orig.clone(), grp, format!("{PREFIX}{orig}")];
    if overview {
        k.push("__overview__".into());
    }
    Ok(uniq(k))
}

/// `stats.mark_dirty`
pub fn stats_mark_dirty(s: &Store, chat_id: &str) -> StoreResult<()> {
    if chat_id.is_empty() {
        return Ok(());
    }
    let keys = stats_keys(s, chat_id, true)?;
    s.db.lock().execute(&format!("UPDATE chat_stats_cache SET dirty=1 WHERE chat IN ({})", ph(keys.len())), params_from_iter(&keys))?;
    Ok(())
}

/// `stats.touch_known_at`
pub fn stats_touch_known_at(s: &Store, chat_id: &str, ts: f64) -> StoreResult<()> {
    if chat_id.is_empty() || ts <= 0.0 {
        return Ok(());
    }
    let keys = stats_keys(s, chat_id, false)?;
    let mut args: Vec<rusqlite::types::Value> = vec![ts.into()];
    args.extend(keys.into_iter().map(rusqlite::types::Value::from));
    s.db.lock()
        .execute(&format!("UPDATE chat_stats_cache SET known_at_ts=MAX(known_at_ts, ?) WHERE chat IN ({})", ph(args.len() - 1)), params_from_iter(args))?;
    Ok(())
}

fn real_msg(m: &Value) -> bool {
    !m.get("sys").is_some_and(truthy) && !m.get("deleted").is_some_and(truthy) && !history::is_shaped_snap(m)
}

/// Gesehene Nachrichten direkt in kept_msgs sichern, wenn der Chat gesichert ist oder `auto_keep` an ist. `true`: kept_msgs hat sie
/// übernommen (kein zweites Speichern in chat_msgs nötig).
pub fn record_messages(s: &Store, chat_id: &str, items: &[Value]) -> StoreResult<bool> {
    if chat_id.is_empty() || own(chat_id) || items.is_empty() {
        return Ok(false);
    }
    let target = s.group_of(chat_id)?.filter(|g| !g.is_empty()).unwrap_or_else(|| chat_id.to_string());
    let auto = s.pref_flag("auto_keep", false)?;
    let members = [chat_id.to_string()];
    let already = is_kept(s, &target, &members)?;
    if !already && (!auto || is_skipped(s, &target, &members)?) {
        return Ok(false);
    }
    let clean: Vec<Value> = items
        .iter()
        .filter(|m| m.get("id").is_some_and(truthy) && m.get("at").is_some_and(truthy) && !m.get("typing").is_some_and(truthy))
        .map(|m| {
            let mut m = m.clone();
            m["chat"] = json!(chat_id);
            m
        })
        .collect();
    if clean.is_empty() {
        return Ok(true);
    }
    let (mut changed, mut changed_real, mut max_snap_ts) = (false, false, 0.0f64);
    {
        let c = s.db.lock();
        let clean = preserve_deleted(&c, &target, clean)?;
        let kids: Vec<String> = clean.iter().map(|m| format!("{chat_id}|{}", py_str(&m["id"]))).collect();
        let old = kept_rows(&c, &target, &kids)?;
        let mut to_write = vec![];
        for (m, k) in clean.iter().zip(&kids) {
            let raw = dumps(m);
            if old.get(k) != Some(&raw) {
                to_write.push((k.clone(), m.get("at").filter(|v| truthy(v)).map(py_str).unwrap_or_default(), raw));
                if real_msg(m) {
                    changed_real = true;
                } else {
                    max_snap_ts = max_snap_ts.max(history::ts(m.get("at").and_then(Value::as_str)));
                }
            }
        }
        if !to_write.is_empty() {
            changed = true;
            let tx = c.unchecked_transaction()?;
            for (k, at, raw) in &to_write {
                tx.execute("INSERT OR REPLACE INTO kept_msgs (chat, id, at, data, sub) VALUES (?,?,?,?,?)", params![target, k, at, raw, chat_id])?;
            }
            if already {
                update_kept_header(&tx, &target, &Hint::default(), None, None, false, s.clock.now())?;
            }
            tx.commit()?;
        }
    }
    if changed {
        let _ = if changed_real {
            stats_mark_dirty(s, chat_id)
        } else if max_snap_ts > 0.0 {
            stats_touch_known_at(s, chat_id, max_snap_ts)
        } else {
            Ok(())
        };
    }
    Ok(true)
}

/// Wurde ein Chat früher einzeln gesichert und ist jetzt Teil einer Gruppe: bestehende Nachrichten übernehmen.
fn adopt_sub(c: &Connection, cid: &str, sub: &str) -> rusqlite::Result<()> {
    if c.query_row("SELECT 1 FROM kept_msgs WHERE sub=? AND chat!=? LIMIT 1", [sub, cid], |_| Ok(())).optional()?.is_none() {
        return Ok(());
    }
    c.execute("INSERT OR IGNORE INTO kept_msgs (chat, id, at, data, sub) SELECT ?, id, at, data, sub FROM kept_msgs WHERE sub=? AND chat!=?", [cid, sub, cid])?;
    Ok(())
}

struct Sink {
    store: Arc<Store>,
    job: Job,
    cid: String,
    sub: String,
    hint: Hint,
    buf: Vec<Value>,
    fetched: Vec<Value>,
}

impl Sink {
    fn msgs(&self) {
        let base = jint(&self.job, "msgs_base");
        jset(&self.job, "msgs", json!(base + self.fetched.len() as i64));
    }
    fn write(&mut self, complete: bool, cursor: &str, pages: i64) -> rusqlite::Result<()> {
        let c = self.store.db.lock();
        let tx = c.unchecked_transaction()?;
        if !self.buf.is_empty() {
            let safe = preserve_deleted(&tx, &self.cid, std::mem::take(&mut self.buf))?;
            for m in &safe {
                tx.execute(
                    "INSERT OR REPLACE INTO kept_msgs (chat, id, at, data, sub) VALUES (?,?,?,?,?)",
                    params![
                        self.cid,
                        format!("{}|{}", self.sub, py_str(&m["id"])),
                        m.get("at").filter(|v| truthy(v)).map(py_str).unwrap_or_default(),
                        dumps(m),
                        self.sub
                    ],
                )?;
            }
        }
        let now = self.store.clock.now();
        save_sync_row(&tx, &self.sub, complete, cursor, pages, now)?;
        update_kept_header(&tx, &self.cid, &self.hint, None, None, true, now)?;
        if complete {
            cleanup_stats_dup(&tx, &self.sub);
        }
        tx.commit()
    }
}

impl history::PageSink for Sink {
    fn take(&mut self, raw: &[Value], seen: &mut HashSet<String>) -> Vec<String> {
        let mut out = vec![];
        for m in raw {
            let mid = m.get("id").filter(|v| truthy(v)).map(py_str);
            let Some(mid) = mid else { continue };
            if m.get("typing").is_some_and(truthy) || seen.contains(&mid) {
                continue;
            }
            seen.insert(mid.clone());
            let mut m = m.clone();
            m["chat"] = json!(self.sub);
            out.push(mid);
            self.buf.push(m.clone());
            self.fetched.push(m);
        }
        self.msgs();
        out
    }
    fn flush(&mut self, complete: bool, cursor: &str, pages: i64) {
        if let Err(e) = self.write(complete, cursor, pages) {
            tracing::warn!(target: "ida.chats.keep", "Sicherung {} speichern: {e}", self.cid);
        }
        self.msgs();
    }
    fn pages_done(&mut self, pages: i64) {
        jset(&self.job, "pages", json!(pages));
    }
}

/// Fehlende Nachrichten eines Teil-Chats inkrementell abrufen (erst Neues bis Überlappung, dann ältere Seiten ab Cursor).
async fn fetch_incremental(st: &Shared, cid: &str, sub: &str, job: &Job, hint: &Hint) -> ApiResult<Vec<Value>> {
    let (c2, s2) = (cid.to_string(), sub.to_string());
    let (srow, known) = db(st, move |s| -> rusqlite::Result<_> {
        let c = s.db.lock();
        adopt_sub(&c, &c2, &s2)?;
        let srow: Option<(Option<i64>, Option<String>, Option<i64>)> =
            c.query_row("SELECT complete, oldest_cursor, pages FROM keep_sync WHERE chat=?", [&s2], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let mut q = c.prepare("SELECT id FROM kept_msgs WHERE chat=? AND sub=?")?;
        let known: HashSet<String> = q
            .query_map([&c2, &s2], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .map(|m| m.split_once('|').map_or(m.clone(), |(_, b)| b.to_string()))
            .collect();
        Ok((srow, known))
    })
    .await?;
    let was_complete = srow.as_ref().is_some_and(|r| r.0.unwrap_or(0) != 0) && !known.is_empty();
    let saved_cursor = if srow.is_some() && !was_complete { srow.as_ref().and_then(|r| r.1.clone()).unwrap_or_default() } else { String::new() };
    let pages = if srow.is_some() && !known.is_empty() { srow.as_ref().and_then(|r| r.2).unwrap_or(0) } else { 0 };
    jset(job, "pages", json!(pages));
    let mut sink = Sink { store: st.store.clone(), job: job.clone(), cid: cid.into(), sub: sub.into(), hint: hint.clone(), buf: vec![], fetched: vec![] };
    let fetch = |cur: String| {
        let (st, sub) = (st.clone(), sub.to_string());
        async move {
            let d = crate::api::messages::fetch_messages(&st, &sub, &cur, "before", true).await?;
            let shaped = crate::api::messages::shape_messages(&st, &d, "").await?;
            Ok::<_, ApiError>(
                json!({"items": shaped["items"], "hasMore": d.get("hasMore").cloned().unwrap_or(Value::Null), "oldestCursor": d.get("oldestCursor").cloned().unwrap_or(Value::Null)}),
            )
        }
    };
    history::sync_pages(fetch, history::SyncArgs { known: &known, was_complete, saved_cursor: &saved_cursor, pages, pause: 0.02 }, &mut sink).await?;
    Ok(sink.fetched)
}

fn collect_media_srcs(items: &[Value]) -> Vec<(String, String)> {
    let files = || items.iter().flat_map(|m| m.get("files").and_then(Value::as_array).into_iter().flatten());
    let gs = |f: &Value, k: &str| f.get(k).filter(|v| truthy(v)).map(py_str);
    let mut srcs: Vec<(String, String)> = files()
        .filter(|f| f.get("kind").and_then(Value::as_str).is_some_and(|k| MEDIA_KINDS.contains(&k)))
        .filter_map(|f| gs(f, "src").map(|s| (s, gs(f, "mime").unwrap_or_default())))
        .collect();
    srcs.extend(files().filter_map(|f| gs(f, "poster").map(|p| (p, "image/jpeg".to_string()))));
    let mut seen = HashSet::new();
    srcs.into_iter()
        .filter(|(s, _)| {
            let k = tkey(s);
            !k.is_empty() && seen.insert(k)
        })
        .collect()
}

fn members_of(st: &Shared, cid: &str) -> Vec<String> {
    let m = crate::api::messages::group_members(st, cid);
    let m = if m.is_empty() { vec![cid.to_string()] } else { m };
    m.into_iter().filter(|x| !own(x)).collect()
}

/// `export.chat_meta`
async fn chat_meta(st: &Shared, cid: &str) -> Value {
    match st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(cid)), &[]).await {
        Ok(r) if r.status == 200 => r.json().filter(Value::is_object).unwrap_or(json!({})),
        _ => json!({}),
    }
}

async fn save(st: Shared, cid: String, job: Job) {
    let sem = if jbool(&job, "auto") { &st.keep.auto_sem } else { &st.keep.sync_sem };
    let res: ApiResult<()> = async {
        let _permit = sem.acquire().await.map_err(ApiError::internal)?;
        let meta = chat_meta(&st, &cid).await;
        let members = members_of(&st, &cid);
        if members.is_empty() {
            jset(&job, "state", json!("done"));
            jset(&job, "msgs", json!(0));
            return Ok(());
        }
        let gm = |k: &str| meta.get(k).filter(|v| truthy(v)).map(py_str);
        let mut title = gm("title").unwrap_or_default();
        let mut net = gm("accountID").or_else(|| gm("network")).unwrap_or_default();
        let c2 = cid.clone();
        let (group, mname, cname) = db(&st, move |s| -> StoreResult<_> {
            Ok((s.groups()?.get(&c2).cloned(), s.metas()?.get(&c2).map(|m| m.name.clone()).unwrap_or_default(), s.chat_name(&c2)?))
        })
        .await?;
        if let Some(g) = group.filter(|g| !g.is_empty()) {
            // zusammengeführt: eigener Name, sonst die Namen der Chats dahinter
            title = [mname, title]
                .into_iter()
                .find(|t| !t.is_empty())
                .unwrap_or_else(|| uniq(g.iter().map(|m| m.title.clone()).filter(|t| !t.is_empty())).join(" + "));
            net = uniq(g.iter().map(|m| m.network.clone()).filter(|t| !t.is_empty())).join("|");
        } else if !cname.is_empty() {
            title = cname;
        }
        let about = match crate::api::misc::about_chats(&st, &cid).await {
            Ok(a) => a,
            Err(e) if !e.detail.is_null() => json!({"chats": []}),
            Err(e) => return Err(e),
        };
        let group_chat = meta.get("type").and_then(Value::as_str) == Some("group")
            || about.get("chats").and_then(Value::as_array).is_some_and(|cs| cs.iter().any(|x| x.get("group").is_some_and(truthy)));
        let hint = Hint { title, net, typ: if group_chat { "group" } else { "single" }.into(), about_json: Some(dumps(&about)) };

        let c2 = cid.clone();
        let base: i64 = db(&st, move |s| s.db.lock().query_row("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", [&c2], |r| r.get(0))).await?;
        jset(&job, "msgs_base", json!(base));
        let mut all_fetched: Vec<Value> = vec![];
        let mut errors: Vec<String> = vec![];
        for sub in &members {
            match fetch_incremental(&st, &cid, sub, &job, &hint).await {
                Ok(got) => all_fetched.extend(got),
                Err(e) if !e.detail.is_null() => {
                    let msg = if e.status.as_u16() == 404 { "Chat nicht mehr in Beeper".to_string() } else { py_str(&e.detail) };
                    tracing::info!(target: "ida.chats.keep", "Sichern {cid} ({sub}): {msg}");
                    errors.push(msg);
                }
                Err(e) => return Err(e),
            }
        }
        if !errors.is_empty() && errors.len() == members.len() {
            return Err(ApiError::new(502, errors[0].clone()));
        }
        if let Some(e) = errors.first() {
            jset(&job, "error", json!(e));
        }

        // Dateien sichern (auch die eigenen): danach gehen sie ohne Beeper
        let (c2, manual) = (cid.clone(), jbool(&job, "manual"));
        let (prev_files, prev_bytes, stored, total_msgs) = db(&st, move |s| -> rusqlite::Result<_> {
            let c = s.db.lock();
            let prev: Option<(Option<i64>, Option<i64>)> =
                c.query_row("SELECT files, bytes FROM kept WHERE id=?", [&c2], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            let stored: Option<Vec<Value>> = if manual {
                // Manuelles Sichern prüft alle gespeicherten Nachrichten auf evtl. fehlende Dateien
                let mut q = c.prepare("SELECT data FROM kept_msgs WHERE chat=?")?;
                let v = q.query_map([&c2], |r| r.get::<_, String>(0))?.filter_map(Result::ok).filter_map(|raw| serde_json::from_str(&raw).ok()).collect();
                Some(v)
            } else {
                None
            };
            let n: i64 = c.query_row("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", [&c2], |r| r.get(0))?;
            Ok((prev.and_then(|p| p.0).unwrap_or(0), prev.and_then(|p| p.1).unwrap_or(0), stored, n))
        })
        .await?;
        let srcs = collect_media_srcs(stored.as_deref().unwrap_or(&all_fetched));
        jset(&job, "state", json!("files"));
        jset(&job, "msgs", json!(total_msgs));
        jset(&job, "files_total", json!(srcs.len()));
        jset(&job, "files_done", json!(0));
        let (mut total, mut added_bytes, mut added_files) = (prev_bytes, 0i64, 0i64);
        for (src, mime) in &srcs {
            jset(&job, "files_done", json!(jint(&job, "files_done") + 1));
            if total > MAX_MEDIA_TOTAL {
                jset(&job, "skipped", json!(jint(&job, "skipped") + 1));
                continue;
            }
            let s2 = src.clone();
            let r: ApiResult<bool> = async {
                if db(&st, move |s| s.has_file(&s2)).await? {
                    return Ok(false);
                }
                let (data, ct) = crate::api::media::fetch_media(&st, src, mime).await?;
                let (s3, n) = (src.clone(), data.len() as i64);
                db(&st, move |s| s.save_file(&s3, &data, &ct)).await?;
                total += n;
                added_bytes += n;
                Ok(true)
            }
            .await;
            match r {
                Ok(true) => added_files += 1,
                Ok(false) => {}
                Err(e) => {
                    // eine Datei, die nicht geht, hält die Sicherung nicht auf
                    jset(&job, "skipped", json!(jint(&job, "skipped") + 1));
                    tracing::info!(target: "ida.chats.keep", "Datei für Sicherung {cid} nicht geholt: {}", py_str(&e.detail));
                }
            }
        }
        let av = format!("kept-av:{cid}");
        let av2 = av.clone();
        if manual || !db(&st, move |s| s.has_file(&av2)).await.unwrap_or(false) {
            // Profilbild
            let who = if members.len() == 1 { cid.clone() } else { members[0].clone() };
            if let Ok(info) = crate::api::media::chat_info(&st, &who).await {
                if let Some(img) = info.get("img").filter(|v| truthy(v)).map(py_str) {
                    if let Ok(Some((data, ct))) = crate::api::media::avatar_bytes(&st, &img).await {
                        let _ = db(&st, move |s| s.save_file(&av, &data, &ct)).await;
                    }
                }
            }
        }
        let final_files = (prev_files + added_files).max(srcs.len() as i64 - jint(&job, "skipped"));
        let final_bytes = prev_bytes + added_bytes;
        let (c2, h2) = (cid.clone(), hint.clone());
        let n: i64 = db(&st, move |s| -> rusqlite::Result<i64> {
            let c = s.db.lock();
            update_kept_header(&c, &c2, &h2, Some(final_files), Some(final_bytes), true, s.clock.now())?;
            c.query_row("SELECT COUNT(*) FROM kept_msgs WHERE chat=?", [&c2], |r| r.get(0))
        })
        .await?;
        jset(&job, "state", json!("done"));
        jset(&job, "msgs", json!(n));
        tracing::info!(target: "ida.chats.keep", "Chat {cid} gesichert: {n} Nachrichten, {added_files} neue Dateien ({added_bytes} Bytes)");
        if !all_fetched.is_empty() {
            let has_real = all_fetched.iter().any(real_msg);
            let max_ts = all_fetched.iter().map(|m| history::ts(m.get("at").and_then(Value::as_str))).fold(0.0, f64::max);
            let c2 = cid.clone();
            let _ = db(&st, move |s| {
                if has_real {
                    stats_mark_dirty(s, &c2)
                } else if max_ts > 0.0 {
                    stats_touch_known_at(s, &c2, max_ts)
                } else {
                    Ok(())
                }
            })
            .await;
        }
        hooks::stats_refresh_if_complete(&st, &cid).await;
        Ok(())
    }
    .await;
    if let Err(e) = res {
        let d = if e.detail.is_null() { "Internal Server Error".to_string() } else { py_str(&e.detail) };
        tracing::warn!(target: "ida.chats.keep", "Chat {cid} sichern fehlgeschlagen: {d}");
        jset(&job, "state", json!("error"));
        jset(&job, "error", json!(head_chars(&d, 300)));
    }
}

async fn fresh_enough(st: &Shared, cid: &str, members: &[String]) -> bool {
    let (c2, m2) = (cid.to_string(), members.to_vec());
    let now = st.clock.now();
    db(st, move |s| -> rusqlite::Result<bool> {
        let c = s.db.lock();
        let has_kept = c.query_row("SELECT 1 FROM kept WHERE id=?", [&c2], |_| Ok(())).optional()?.is_some();
        let mut q = c.prepare(&format!("SELECT chat, complete, synced_at FROM keep_sync WHERE chat IN ({})", ph(m2.len())))?;
        let states: HashMap<String, (bool, f64)> = q
            .query_map(params_from_iter(&m2), |r| {
                Ok((r.get::<_, String>(0)?, (r.get::<_, Option<i64>>(1)?.unwrap_or(0) != 0, r.get::<_, Option<f64>>(2)?.unwrap_or(0.0))))
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(has_kept && m2.iter().all(|m| states.get(m).is_some_and(|(ok, t)| *ok && now - t < SYNC_STALE_S)))
    })
    .await
    .unwrap_or(false)
}

fn new_job(st: &Shared, manual: bool, auto: bool) -> Job {
    Arc::new(Mutex::new(
        json!({"state": "running", "msgs": 0, "pages": 0, "started": st.clock.now(), "manual": manual, "auto": auto}).as_object().cloned().unwrap_or_default(),
    ))
}

/// Sicherung/Abgleich für einen Chat (oder eine Zusammenführung) starten, sofern nicht schon aktuell oder aktiv.
pub async fn start_sync(st: &Shared, cid: &str, force: bool, manual: bool, auto: bool, bypass_stale: bool) -> Value {
    if cid.is_empty() || own(cid) {
        return json!({"state": "none"});
    }
    let members = members_of(st, cid);
    if members.is_empty() {
        return json!({"state": "none"});
    }
    if st.keep.active(cid) || members.iter().any(|m| st.keep.active(m)) {
        return job_view(st, cid);
    }
    if !force && !bypass_stale && fresh_enough(st, cid, &members).await {
        return job_view(st, cid);
    }
    let job = new_job(st, manual, auto);
    st.keep.set(cid, job.clone());
    tokio::spawn(save(st.clone(), cid.to_string(), job));
    job_view(st, cid)
}

async fn auto_worker(st: Shared) {
    loop {
        let next = {
            let mut q = lk(&st.keep.auto);
            if q.pending.is_empty() {
                q.running = false;
                return;
            }
            if !st.store.pref_flag("auto_keep", false).unwrap_or(false) {
                q.pending.clear();
                q.changed.clear();
                q.running = false;
                return;
            }
            let cid = q.pending.remove(0);
            let changed = q.changed.remove(&cid);
            (cid, changed)
        };
        let (cid, is_changed) = next;
        if cid.is_empty() || own(&cid) {
            continue;
        }
        let members = members_of(&st, &cid);
        let (c2, m2) = (cid.clone(), members.clone());
        if members.is_empty() || db(&st, move |s| is_skipped(s, &c2, &m2)).await.unwrap_or(false) {
            continue;
        }
        if st.keep.active(&cid) || members.iter().any(|m| st.keep.active(m)) {
            continue;
        }
        if !is_changed && fresh_enough(&st, &cid, &members).await {
            continue;
        }
        let job = new_job(&st, false, true);
        st.keep.set(&cid, job.clone());
        save(st.clone(), cid, job).await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Aktive Chats im Hintergrund automatisch sichern (geänderte zuerst, danach fehlende von der Startseite).
pub fn auto_schedule(st: &Shared, changed: &[String], all_top: &[String]) {
    if !st.store.pref_flag("auto_keep", false).unwrap_or(false) {
        return;
    }
    let target = |x: &String| st.store.group_of(x).ok().flatten().filter(|g| !g.is_empty()).unwrap_or_else(|| x.clone());
    let t_changed = uniq(changed.iter().filter(|x| !x.is_empty() && !own(x)).map(target));
    let t_all = uniq(all_top.iter().filter(|x| !x.is_empty() && !own(x)).map(target));
    let start = {
        let mut q = lk(&st.keep.auto);
        for t in t_changed {
            q.changed.insert(t.clone());
            if !q.pending.contains(&t) {
                q.pending.insert(0, t);
            }
        }
        for t in t_all {
            if !q.pending.contains(&t) {
                q.pending.push(t);
            }
        }
        let go = !q.pending.is_empty() && !q.running;
        if go {
            q.running = true;
        }
        go
    };
    if start {
        tokio::spawn(auto_worker(st.clone()));
    }
}

async fn alive(st: &Shared, cid: &str, live_ids: &HashSet<String>) -> bool {
    let m = crate::api::messages::group_members(st, cid);
    let members = if m.is_empty() { vec![cid.to_string()] } else { m };
    if members.iter().any(|m| live_ids.contains(m)) {
        return true;
    }
    join_all(members.iter().map(|m| crate::api::list::chat_alive(st, m))).await.into_iter().any(|x| x)
}

/// Alle Sicherungen; gone = Beeper kennt den Chat nicht mehr (dann steht die Sicherung in der Chatliste).
pub async fn list_kept(st: Shared, _r: Req) -> ApiResult<Response> {
    let mut items = db(&st, kept_list).await?;
    let snap = st.list.last().unwrap_or(Value::Null);
    let live_ids: HashSet<String> =
        snap.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(|c| c.get("id").filter(|v| truthy(v)).map(py_str)).collect();
    let ok = join_all(items.iter().map(|c| {
        let orig = py_str(&c["orig"]);
        let (st, live) = (&st, &live_ids);
        async move { alive(st, &orig, live).await }
    }))
    .await;
    for (c, ok) in items.iter_mut().zip(ok) {
        c["gone"] = json!(!ok);
    }
    let ids: Vec<String> = lk(&st.keep.jobs).iter().map(|(k, _)| k.clone()).collect();
    let jobs: Map<String, Value> = ids.iter().map(|k| (k.clone(), job_view(&st, k))).collect();
    Ok(json_resp(&json!({"items": items, "jobs": jobs})))
}

pub async fn start(st: Shared, r: Req) -> ApiResult<Response> {
    let cid = key(r.p("chat_id"))?;
    if own(&cid) {
        return Err(ApiError::new(400, "Dieser Chat lässt sich nicht sichern"));
    }
    let members = members_of(&st, &cid);
    let (c2, m2) = (cid.clone(), members.clone());
    db(&st, move |s| unskip(s, &c2, &m2)).await?;
    Ok(json_resp(&start_sync(&st, &cid, true, true, false, false).await))
}

pub async fn job(st: Shared, r: Req) -> ApiResult<Response> {
    let cid = key(r.p("chat_id"))?;
    let mut v = job_view(&st, &cid);
    let c2 = cid.clone();
    let kept = db(&st, move |s| s.db.lock().query_row(&format!("SELECT {ROW_COLS} FROM kept WHERE id=?"), [&c2], row).optional()).await?;
    v["kept"] = kept.unwrap_or(Value::Null);
    Ok(json_resp(&v))
}

fn file_srcs(raw: &str) -> Vec<String> {
    let Ok(m) = serde_json::from_str::<Value>(raw) else { return vec![] };
    m.get("files")
        .filter(|v| truthy(v))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|f| ["src", "poster"].into_iter().filter_map(move |k| f.get(k).filter(|v| truthy(v)).map(py_str)))
        .collect()
}

pub async fn delete(st: Shared, r: Req) -> ApiResult<Response> {
    let p = r.p("chat_id");
    let cid = key(p.strip_prefix(PREFIX).unwrap_or(p))?;
    let members = members_of(&st, &cid);
    let (c2, now) = (cid.clone(), st.clock.now());
    db(&st, move |s| -> rusqlite::Result<()> {
        let c = s.db.lock();
        let srcs: HashSet<String> = {
            let mut q = c.prepare("SELECT data FROM kept_msgs WHERE chat=?")?;
            let v: Vec<String> = q.query_map([&c2], |r| r.get::<_, String>(0))?.filter_map(Result::ok).collect();
            v.iter().flat_map(|raw| file_srcs(raw)).collect()
        };
        let all = uniq(std::iter::once(c2.clone()).chain(members));
        let tx = c.unchecked_transaction()?;
        tx.execute("DELETE FROM kept_msgs WHERE chat=?", [&c2])?;
        tx.execute("DELETE FROM kept WHERE id=?", [&c2])?;
        for m in &all {
            tx.execute("DELETE FROM keep_sync WHERE chat=?", [m])?;
        }
        for m in &all {
            tx.execute("INSERT OR REPLACE INTO kept_skip (chat, at) VALUES (?,?)", params![m, now])?;
        }
        tx.commit()?;
        // Dateien nur wegwerfen, wenn sie keine andere Sicherung braucht; gesicherte Snaps (SNAP-…) bleiben für den Chat selbst
        let keep: HashSet<String> = {
            let mut q = c.prepare("SELECT data FROM kept_msgs")?;
            let v: Vec<String> = q.query_map([], |r| r.get::<_, String>(0))?.filter_map(Result::ok).collect();
            v.iter().flat_map(|raw| file_srcs(raw)).collect()
        };
        drop(c);
        let mut drop_list: Vec<String> = srcs.difference(&keep).filter(|s| !s.to_uppercase().contains("SNAP-")).cloned().collect();
        drop_list.push(format!("kept-av:{c2}"));
        s.drop_files(&drop_list).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        let _ = stats_mark_dirty(s, &c2);
        Ok(())
    })
    .await?;
    st.keep.remove(&cid);
    st.bus.publish(&json!({"type": "list"}));
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn messages(st: Shared, r: Req) -> ApiResult<Response> {
    let cid = key(r.p("key"))?;
    let (cursor, direction) = (r.qs("cursor"), r.q("direction").unwrap_or("before").to_string());
    let rows: Vec<String> = db(&st, move |s| -> rusqlite::Result<Vec<String>> {
        let c = s.db.lock();
        let lim = (PAGE + 1) as i64;
        if direction == "after" && !cursor.is_empty() {
            return Ok(vec![]);
        }
        let (sql, args): (&str, Vec<rusqlite::types::Value>) = if !cursor.is_empty() {
            ("SELECT data FROM kept_msgs WHERE chat=? AND at < ? ORDER BY at DESC LIMIT ?", vec![cid.into(), cursor.into(), lim.into()])
        } else {
            ("SELECT data FROM kept_msgs WHERE chat=? ORDER BY at DESC LIMIT ?", vec![cid.into(), lim.into()])
        };
        let mut q = c.prepare(sql)?;
        let v = q.query_map(params_from_iter(args), |r| r.get::<_, String>(0))?.collect();
        v
    })
    .await?;
    let more = rows.len() > PAGE;
    let mut items: Vec<Value> = rows.iter().take(PAGE).map(|raw| serde_json::from_str(raw).map_err(ApiError::internal)).collect::<ApiResult<_>>()?;
    items.reverse();
    for m in &mut items {
        m["kept"] = json!(true);
    }
    let oldest = if more { items.first().map_or(Value::Null, |m| m["at"].clone()) } else { Value::Null };
    Ok(json_resp(&json!({"items": items, "more": more, "oldest": oldest, "newest": null})))
}

/// Suche in einer Sicherung (Text, Medienart, Zeitraum), neueste zuerst.
pub fn search(s: &Store, cid: &str, q: &str, kinds: &[String], start: &str, end: &str, limit: usize) -> StoreResult<Vec<Value>> {
    let ql = crate::util::py_strip(q).to_lowercase();
    let rows: Vec<String> = {
        let c = s.db.lock();
        let mut st = c.prepare("SELECT data FROM kept_msgs WHERE chat=? AND at >= ? AND (? = '' OR at <= ?) ORDER BY at DESC")?;
        let v = st.query_map(params![cid, start, end, end], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        v
    };
    let has = |k: &str| kinds.iter().any(|x| x == k);
    let mut hits = vec![];
    for raw in rows {
        let Ok(mut m) = serde_json::from_str::<Value>(&raw) else { continue };
        let fs: Vec<Value> = m.get("files").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
        let text = m.get("text").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let kind = |f: &Value| f.get("kind").and_then(Value::as_str).map(str::to_string);
        if !ql.is_empty()
            && !text.to_lowercase().contains(&ql)
            && !fs.iter().any(|f| f.get("name").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase().contains(&ql))
        {
            continue;
        }
        if !kinds.is_empty()
            && !((has("image") && fs.iter().any(|f| kind(f).as_deref() == Some("image")))
                || (has("video") && fs.iter().any(|f| kind(f).as_deref() == Some("video")))
                || (has("file") && fs.iter().any(|f| !matches!(kind(f).as_deref(), Some("image" | "video"))))
                || (has("link") && (m.get("links").is_some_and(truthy) || text.contains("http"))))
        {
            continue;
        }
        m["chat"] = json!(format!("{PREFIX}{cid}"));
        m["kept"] = json!(true);
        hits.push(m);
        if hits.len() >= limit {
            break;
        }
    }
    Ok(hits)
}

pub async fn read(_st: Shared, r: Req) -> ApiResult<Response> {
    key(r.p("key"))?;
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn about(st: Shared, r: Req) -> ApiResult<Response> {
    let cid = key(r.p("key"))?;
    let raw: Option<Option<String>> = db(&st, move |s| s.db.lock().query_row("SELECT about FROM kept WHERE id=?", [&cid], |r| r.get(0)).optional()).await?;
    let Some(raw) = raw else { return Err(ApiError::new(404, "Keine Sicherung")) };
    let d: Value = serde_json::from_str(raw.as_deref().filter(|s| !s.is_empty()).unwrap_or("{}")).map_err(ApiError::internal)?;
    Ok(json_resp(&json!({"chats": d.get("chats").filter(|v| truthy(v)).cloned().unwrap_or(json!([])), "kept": true})))
}

pub async fn pins(_st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(json_resp(&json!({"items": []})))
}

pub async fn avatar(st: Shared, r: Req) -> ApiResult<Response> {
    let k = format!("kept-av:{}", key(r.p("key"))?);
    match db(&st, move |s| s.load_file(&k)).await? {
        Some((data, ct)) => {
            Ok(bytes_resp(200, Some(&ct), &[("cache-control", "private, max-age=86400".into()), ("x-content-type-options", "nosniff".into())], data))
        }
        None => Ok(bytes_resp(404, None, &[("cache-control", "private, max-age=3600".into())], vec![])),
    }
}

// ---------------- Chat löschen (in der App ausblenden + in Beeper archivieren) ----------------
/// Beeper kann keine Chats löschen: archivieren und hier ausblenden, bis etwas Neueres als `at` kommt.
pub async fn hide(st: Shared, r: Req) -> ApiResult<Response> {
    let raw: Value = crate::error::parse_body(&r.body)?;
    if !raw.is_object() {
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": raw}),
        ]));
    }
    let at_in = match raw.get("at") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => {
            return Err(ApiError::validation(vec![json!({"type": "string_type", "loc": ["body", "at"], "msg": "Input should be a valid string", "input": v})]))
        }
    };
    let cid = key(r.p("chat_id"))?;
    if own(&cid) {
        return Err(ApiError::new(400, "Dieser Chat lässt sich so nicht löschen"));
    }
    let at = Some(head_chars(&at_in, 40).to_string()).filter(|a| !a.is_empty()).unwrap_or_else(|| {
        // ohne Zeit: ab jetzt, sonst bliebe er für immer weg
        chrono::DateTime::from_timestamp(st.clock.now() as i64, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S.000Z").to_string()
    });
    let m = crate::api::messages::group_members(&st, &cid);
    let members = if m.is_empty() { vec![cid.clone()] } else { m };
    let all = uniq(std::iter::once(cid.clone()).chain(members.iter().cloned()));
    db(&st, move |s| -> StoreResult<()> {
        for c in &all {
            s.hide_chat(c, &at)?; // zusammengeführt: die Liste vom Dienst kennt nur die Chats dahinter
        }
        Ok(())
    })
    .await?;
    for c in &members {
        if let Err(e) = st.api.rest.call("POST", &format!("/v1/chats/{}/archive", crate::util::quote(c)), Some(&json!({"archived": true}))).await {
            tracing::info!(target: "ida.chats.keep", "Chat {c} archivieren beim Löschen ging nicht: {}", py_str(&e.detail));
        }
    }
    st.list.list_dirty();
    st.bus.publish(&json!({"type": "list"}));
    Ok(json_resp(&json!({"ok": true})))
}
