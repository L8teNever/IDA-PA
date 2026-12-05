//! Später senden (Umbau von `chats/app/schedule.py`): Nachrichten, die der Dienst zur gewählten Zeit abschickt (Tabelle `scheduled`),
//! auch wenn die App zu ist. „Nur senden, wenn ich bis dahin nichts geschrieben habe“: Hat der Nutzer inzwischen selbst etwas in den Chat
//! geschickt, wird sie nicht gesendet (Status `skipped`) und bleibt sichtbar, bis er sie verwirft oder neu plant.
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use axum::response::Response;
use rusqlite::{params, params_from_iter};
use serde_json::{json, Value};

use crate::api::send::{send_plain, Mention};
use crate::api::{check_ids, db, json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::state::Shared;
use crate::store::{Store, StoreResult};
use crate::util::{py_str, py_strip, truthy};

/// so oft schaut der Takt nach Fälligem
pub const TICK_S: u64 = 10;
/// später als das nach der Zeit: nicht mehr senden (Dienst war aus) – „verpasst“
pub const GRACE_S: f64 = 30.0 * 60.0;
/// ging das Senden schief: nach so vielen Sekunden noch einmal
pub const RETRY_S: f64 = 30.0;
pub const MAX_TRIES: i64 = 3;
/// nicht Gesendetes (verpasst, übersprungen, fehlgeschlagen) bleibt so lange sichtbar
pub const KEEP_S: f64 = 3.0 * 86400.0;
pub const MAX_PENDING: usize = 50;
const OWN_SENT_WINDOW_S: f64 = 180.0;

/// `_busy`: gerade in Arbeit (Takt und „Jetzt senden“ nicht doppelt)
#[derive(Default)]
pub struct Schedule {
    busy: Mutex<HashSet<String>>,
}

impl Schedule {
    fn take(&self, id: &str) -> bool {
        self.busy.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string())
    }
    fn release(&self, id: &str) {
        self.busy.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    pub chat: String,
    pub target: String,
    pub text: String,
    pub reply_to: String,
    pub mentions: String,
    pub due: f64,
    pub created: f64,
    pub silent: bool,
    pub status: String,
    pub note: String,
    pub tries: i64,
    pub done: f64,
}

const COLS: &str = "id, chat, target, text, reply_to, mentions, due, created, silent, status, note, tries, done";

fn rows(s: &Store, filter: &str, args: Vec<rusqlite::types::Value>) -> StoreResult<Vec<Row>> {
    let c = s.db.lock();
    let mut q = c.prepare(&format!("SELECT {COLS} FROM scheduled {filter} ORDER BY due"))?;
    let v = q
        .query_map(params_from_iter(args), |r| {
            Ok(Row {
                id: r.get(0)?,
                chat: r.get(1)?,
                target: r.get(2)?,
                text: r.get(3)?,
                reply_to: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                mentions: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                due: r.get(6)?,
                created: r.get(7)?,
                silent: r.get::<_, Option<i64>>(8)?.unwrap_or(0) != 0,
                status: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
                note: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
                tries: r.get::<_, Option<i64>>(11)?.unwrap_or(0),
                done: r.get::<_, Option<f64>>(12)?.unwrap_or(0.0),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

async fn get(st: &Shared, sid: &str) -> ApiResult<Row> {
    let s2 = sid.to_string();
    db(st, move |s| rows(s, "WHERE id = ?", vec![s2.into()])).await?.into_iter().next().ok_or_else(|| ApiError::new(404, "Geplante Nachricht nicht gefunden"))
}

fn iso(ts: f64) -> String {
    chrono::DateTime::from_timestamp(ts.floor() as i64, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn public(r: &Row) -> Value {
    let mentions: Value = serde_json::from_str(if r.mentions.is_empty() { "[]" } else { &r.mentions }).unwrap_or(json!([]));
    json!({"id": r.id, "chat": r.chat, "target": r.target, "text": r.text, "reply_to": if r.reply_to.is_empty() { Value::Null } else { json!(r.reply_to) },
        "mentions": mentions, "at": iso(r.due), "created": iso(r.created), "silent": r.silent, "status": r.status, "note": r.note})
}

fn changed(st: &Shared, chat: &str) {
    st.bus.publish(&json!({"type": "sched", "id": chat})); // offene Fenster laden die Liste neu
}

pub fn parse_at(s: &str) -> ApiResult<f64> {
    crate::util::iso_to_ts(py_strip(s)).ok_or_else(|| ApiError::new(400, "Ungültige Zeit"))
}

fn check_when(st: &Shared, ts: f64) -> ApiResult<()> {
    let now = st.clock.now();
    if ts < now + 5.0 {
        return Err(ApiError::new(400, "Die Zeit liegt schon in der Vergangenheit"));
    }
    if ts > now + 366.0 * 86400.0 {
        return Err(ApiError::new(400, "Höchstens ein Jahr im Voraus"));
    }
    Ok(())
}

// ---------------- Prüfen wie pydantic ----------------
fn loc(k: &str) -> Vec<Value> {
    vec![json!("body"), json!(k)]
}

fn body_obj(r: &Req) -> ApiResult<Value> {
    let v: Value = crate::error::parse_body(&r.body)?;
    if !v.is_object() {
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": v}),
        ]));
    }
    Ok(v)
}

/// Text-Feld; `Ok(None)` = fehlt bzw. null (bei optionalen Feldern), `required` → „Field required“.
fn opt_str(o: &Value, k: &str, min: usize, max: usize, required: bool, nullable: bool) -> ApiResult<Option<String>> {
    match o.get(k) {
        None if required => Err(ApiError::validation(vec![json!({"type": "missing", "loc": loc(k), "msg": "Field required", "input": o})])),
        None => Ok(None),
        Some(Value::Null) if nullable => Ok(None),
        Some(Value::String(s)) => {
            let n = s.chars().count();
            if n > max {
                return Err(ApiError::str_too_long(&loc(k), max, &json!(s)));
            }
            if n < min {
                return Err(ApiError::str_too_short(&loc(k), min, &json!(s)));
            }
            Ok(Some(s.clone()))
        }
        Some(v) => Err(ApiError::validation(vec![json!({"type": "string_type", "loc": loc(k), "msg": "Input should be a valid string", "input": v})])),
    }
}

fn opt_bool(o: &Value, k: &str) -> ApiResult<Option<bool>> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => crate::api::lax_bool(v, &["body", k]).map(Some),
    }
}

fn mentions_of(o: &Value) -> ApiResult<Vec<Mention>> {
    let Some(v) = o.get("mentions") else { return Ok(vec![]) };
    let Value::Array(a) = v else {
        return Err(ApiError::validation(vec![json!({"type": "list_type", "loc": loc("mentions"), "msg": "Input should be a valid list", "input": v})]));
    };
    if a.len() > 50 {
        return Err(ApiError::len_out_of_range("List", &loc("mentions"), 50, a.len(), false, v));
    }
    let mut out = vec![];
    for (i, m) in a.iter().enumerate() {
        let at = |k: &str| vec![json!("body"), json!("mentions"), json!(i), json!(k)];
        if !m.is_object() {
            return Err(ApiError::validation(vec![
                json!({"type": "model_attributes_type", "loc": ["body", "mentions", i], "msg": "Input should be a valid dictionary or object to extract fields from", "input": m}),
            ]));
        }
        let f = |k: &str, max: usize| -> ApiResult<String> {
            match m.get(k) {
                None => Err(ApiError::validation(vec![json!({"type": "missing", "loc": at(k), "msg": "Field required", "input": m})])),
                Some(Value::String(s)) if s.chars().count() > max => Err(ApiError::str_too_long(&at(k), max, &json!(s))),
                Some(Value::String(s)) => Ok(s.clone()),
                Some(x) => Err(ApiError::validation(vec![json!({"type": "string_type", "loc": at(k), "msg": "Input should be a valid string", "input": x})])),
            }
        };
        out.push(Mention { id: f("id", 300)?, name: f("name", 120)? });
    }
    Ok(out)
}

// ---------------- Routen ----------------
pub async fn create(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let text = opt_str(&b, "text", 1, 8000, true, false)?.unwrap_or_default();
    let at = opt_str(&b, "at", 0, 40, true, false)?.unwrap_or_default();
    let target = opt_str(&b, "target", 0, 300, false, false)?.unwrap_or_default();
    let reply_to = opt_str(&b, "reply_to", 0, 300, false, true)?;
    let silent = opt_bool(&b, "silent")?.unwrap_or(false);
    let mentions = mentions_of(&b)?;
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    if chat_id == "ida" || chat_id.starts_with("untis:") {
        return Err(ApiError::new(400, "Für diesen Chat geht „Später senden“ nicht"));
    }
    let members = crate::api::messages::group_members(&st, &chat_id);
    let target = if !target.is_empty() { target } else { members.first().cloned().unwrap_or_else(|| chat_id.clone()) };
    check_ids(&[&target])?;
    if (!members.is_empty() && !members.contains(&target)) || (members.is_empty() && target != chat_id) || target == "ida" || target.starts_with("untis:") {
        return Err(ApiError::new(400, "Ungültiger Chat zum Senden"));
    }
    if let Some(x) = reply_to.as_deref().filter(|x| !x.is_empty()) {
        check_ids(&[x])?;
    }
    let text = py_strip(&text).to_string();
    if text.is_empty() {
        return Err(ApiError::new(400, "Leere Nachricht"));
    }
    let due = parse_at(&at)?;
    check_when(&st, due)?;
    let pending = db(&st, |s| rows(s, "WHERE status = 'pending'", vec![])).await?.len();
    if pending >= MAX_PENDING {
        return Err(ApiError::new(400, format!("Höchstens {MAX_PENDING} geplante Nachrichten")));
    }
    let sid = hex::encode(rand::random::<[u8; 6]>());
    let ms: Vec<Value> =
        mentions.iter().filter(|m| !m.name.is_empty() && text.contains(&format!("@{}", m.name))).map(|m| json!({"id": m.id, "name": m.name})).collect();
    let (s2, c2, now) = (sid.clone(), chat_id.clone(), st.clock.now());
    let ms = crate::util::dumps(&ms);
    db(&st, move |s| {
        s.db.lock().execute(
            "INSERT INTO scheduled (id, chat, target, text, reply_to, mentions, due, created, silent) VALUES (?,?,?,?,?,?,?,?,?)",
            params![s2, c2, target, text, reply_to.unwrap_or_default(), ms, due, now, silent as i64],
        )
    })
    .await?;
    changed(&st, &chat_id);
    Ok(json_resp(&public(&get(&st, &sid).await?)))
}

/// Alles, was noch aussteht oder nicht gesendet wurde. Gesendetes sind jetzt normale Nachrichten.
pub async fn list_scheduled(st: Shared, _r: Req) -> ApiResult<Response> {
    let v = db(&st, |s| rows(s, "WHERE status != 'sent'", vec![])).await?;
    Ok(json_resp(&json!({"items": v.iter().map(public).collect::<Vec<_>>()})))
}

pub async fn edit(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let at = opt_str(&b, "at", 0, 40, false, true)?;
    let silent = opt_bool(&b, "silent")?;
    let text = opt_str(&b, "text", 1, 8000, false, true)?;
    let sid = r.p("sid").to_string();
    check_ids(&[&sid])?;
    let row = get(&st, &sid).await?;
    if row.status == "sent" {
        return Err(ApiError::new(409, "Schon gesendet"));
    }
    let mut sets: Vec<(&str, rusqlite::types::Value)> = vec![];
    if let Some(at) = at {
        let ts = parse_at(&at)?;
        check_when(&st, ts)?;
        let created = if row.status != "pending" { st.clock.now() } else { row.created };
        sets.extend([
            ("due", ts.into()),
            ("status", "pending".to_string().into()),
            ("note", String::new().into()),
            ("tries", 0i64.into()),
            ("created", created.into()),
        ]);
    } else if row.status != "pending" {
        return Err(ApiError::new(400, "Bitte eine neue Zeit wählen"));
    }
    if let Some(s) = silent {
        sets.push(("silent", (s as i64).into()));
    }
    if let Some(t) = text {
        let t = py_strip(&t).to_string();
        if t.is_empty() {
            return Err(ApiError::new(400, "Leere Nachricht"));
        }
        sets.push(("text", t.into()));
    }
    if !sets.is_empty() {
        let s2 = sid.clone();
        db(&st, move |s| set(s, &s2, sets)).await?;
    }
    changed(&st, &row.chat);
    Ok(json_resp(&public(&get(&st, &sid).await?)))
}

fn set(s: &Store, sid: &str, kw: Vec<(&str, rusqlite::types::Value)>) -> StoreResult<()> {
    let cols = kw.iter().map(|(k, _)| format!("{k} = ?")).collect::<Vec<_>>().join(", ");
    let mut args: Vec<rusqlite::types::Value> = kw.into_iter().map(|(_, v)| v).collect();
    args.push(sid.to_string().into());
    s.db.lock().execute(&format!("UPDATE scheduled SET {cols} WHERE id = ?"), params_from_iter(args))?;
    Ok(())
}

pub async fn send_now(st: Shared, r: Req) -> ApiResult<Response> {
    let sid = r.p("sid").to_string();
    check_ids(&[&sid])?;
    let row = get(&st, &sid).await?;
    if row.status == "sent" {
        return Err(ApiError::new(409, "Schon gesendet"));
    }
    if !st.schedule.take(&sid) {
        return Err(ApiError::new(409, "Wird gerade gesendet"));
    }
    let res = async {
        deliver(&st, &row).await?;
        let now = st.clock.now();
        let s2 = sid.clone();
        db(&st, move |s| set(s, &s2, vec![("status", "sent".to_string().into()), ("note", String::new().into()), ("done", now.into())])).await?;
        Ok::<(), ApiError>(())
    }
    .await;
    st.schedule.release(&sid);
    res?;
    changed(&st, &row.chat);
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn remove(st: Shared, r: Req) -> ApiResult<Response> {
    let sid = r.p("sid").to_string();
    check_ids(&[&sid])?;
    let row = get(&st, &sid).await?;
    db(&st, move |s| s.db.lock().execute("DELETE FROM scheduled WHERE id = ?", [&sid])).await?;
    changed(&st, &row.chat);
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- Senden und der Takt ----------------
/// Über denselben Weg wie jede Nachricht aus der App.
async fn deliver(st: &Shared, r: &Row) -> ApiResult<()> {
    let ms: Vec<Value> = serde_json::from_str(if r.mentions.is_empty() { "[]" } else { &r.mentions }).unwrap_or_default();
    let mentions: Vec<Mention> = ms.iter().map(|m| Mention { id: py_str(&m["id"]), name: py_str(&m["name"]) }).collect();
    let reply = Some(r.reply_to.as_str()).filter(|x| !x.is_empty());
    send_plain(st, &r.target, &r.text, reply, &mentions).await.map(|_| ())
}

fn ts_of(v: Option<&Value>) -> f64 {
    v.map(py_str).and_then(|s| crate::util::iso_to_ts(&s.replace('Z', "+00:00"))).unwrap_or(0.0)
}

/// Hat der Nutzer seit dem Planen selbst etwas in diesen Chat geschickt? Reaktionen, Hinweise und das, was dieser Takt schon aus Geplantem
/// gesendet hat, zählen nicht. Kann man es nicht prüfen, kommt ein Fehler (dann später noch einmal) – lieber nicht senden als zu viel.
async fn wrote_meanwhile(st: &Shared, r: &Row) -> ApiResult<bool> {
    let m = crate::api::messages::group_members(st, &r.chat);
    let chats: Vec<String> = (if m.is_empty() { vec![r.target.clone()] } else { m }).into_iter().filter(|c| c != "ida" && !c.starts_with("untis:")).collect();
    let (c2, since) = (r.chat.clone(), r.created - 5.0);
    let ours = db(st, move |s| rows(s, "WHERE chat = ? AND status = 'sent' AND done >= ?", vec![c2.into(), since.into()])).await?;
    for c in chats {
        let d = crate::api::messages::fetch_messages(st, &c, "", "before", true).await?;
        for m in d.get("items").and_then(Value::as_array).into_iter().flatten() {
            let typ = m.get("type").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_uppercase();
            if !m.get("isSender").is_some_and(truthy)
                || typ == "REACTION"
                || typ == "NOTICE"
                || !(m.get("text").is_some_and(truthy) || m.get("attachments").is_some_and(truthy))
            {
                continue;
            }
            let ts = ts_of(m.get("timestamp"));
            if ts <= r.created + 3.0 {
                continue;
            }
            let txt = py_strip(&m.get("text").filter(|v| truthy(v)).map(py_str).unwrap_or_default()).to_string();
            if ours.iter().any(|o| py_strip(&o.text) == txt && (o.done - ts).abs() <= OWN_SENT_WINDOW_S) {
                continue;
            }
            return Ok(true);
        }
    }
    Ok(false)
}

async fn mark(st: &Shared, r: &Row, status: &str, note: &str) {
    let (id, status, note, now) = (r.id.clone(), status.to_string(), note.to_string(), st.clock.now());
    let _ = db(st, move |s| set(s, &id, vec![("status", status.into()), ("note", note.into()), ("done", now.into())])).await;
    changed(st, &r.chat);
}

async fn retry(st: &Shared, r: &Row, now: f64, why: &str) {
    let tries = r.tries + 1;
    let id = r.id.clone();
    if tries >= MAX_TRIES {
        tracing::warn!(target: "chats.schedule", "Später senden: {} nach {tries} Versuchen aufgegeben: {why}", r.id);
        let _ = db(st, move |s| set(s, &id, vec![("tries", tries.into())])).await;
        return mark(st, r, "failed", &format!("Senden ging nicht: {}", crate::util::head_chars(why, 160))).await;
    }
    let _ = db(st, move |s| set(s, &id, vec![("tries", tries.into()), ("due", (now + RETRY_S).into())])).await;
}

pub async fn run_one(st: &Shared, r: &Row, now: f64) {
    if !st.schedule.take(&r.id) {
        return;
    }
    if now - r.due > GRACE_S {
        mark(st, r, "missed", "Zur geplanten Zeit lief der Dienst nicht – nicht gesendet").await;
    } else {
        let res = async {
            if r.silent && wrote_meanwhile(st, r).await? {
                return Ok(false);
            }
            deliver(st, r).await.map(|()| true)
        }
        .await;
        match res {
            Ok(true) => mark(st, r, "sent", "").await,
            Ok(false) => mark(st, r, "skipped", "Du hast in der Zwischenzeit selbst geschrieben – nicht gesendet").await,
            Err(e) => {
                let why = if e.detail.is_null() { "Internal Server Error".to_string() } else { crate::util::py_str_any(&e.detail) };
                retry(st, r, now, &why).await;
            }
        }
    }
    st.schedule.release(&r.id);
}

pub async fn run_due(st: &Shared, now: f64) -> ApiResult<()> {
    for r in db(st, move |s| rows(s, "WHERE status = 'pending' AND due <= ?", vec![now.into()])).await? {
        run_one(st, &r, now).await;
    }
    Ok(())
}

pub fn purge(s: &Store, now: f64) -> StoreResult<()> {
    s.db.lock().execute("DELETE FROM scheduled WHERE status != 'pending' AND done > 0 AND done < ?", [now - KEEP_S])?;
    Ok(())
}

pub async fn run(st: Shared) {
    let mut last_clean = 0.0;
    loop {
        let now = st.clock.now();
        if let Err(e) = run_due(&st, now).await {
            tracing::error!(target: "chats.schedule", "Später senden: Durchlauf fehlgeschlagen: {}", crate::util::py_str_any(&e.detail));
        }
        if now - last_clean > 3600.0 {
            last_clean = now;
            let _ = db(&st, move |s| purge(s, now)).await;
        }
        tokio::time::sleep(Duration::from_secs(TICK_S)).await;
    }
}
