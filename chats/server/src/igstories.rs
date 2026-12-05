//! Instagram-Storys (Umbau von `chats/app/igstories.py`, docs/IGSTORIES.md): die Instagram-Liste in IDA Chats – wie der Status bei
//! WhatsApp. Wer gerade eine Story hat, steht dort (und hat einen Ring ums Profilbild), die Storys landen aber NICHT im Chat. Im
//! Betrachter: liken, antworten (echte Story-Antwort) und Speichern – das legt die Story in den Chat mit der Person, nur hier in
//! IDA Chats (ig_saved).
//!
//! Den Kontakt zu Instagram hält der Dienst „igstories“ (`IGSTORIES_URL`): er merkt sich die Story-Leiste, holt die Storys einer
//! Person beim Antippen und liefert sie samt Bild/Video. Hier werden sie gesichert (chats.db, Dateien als igstory:<pk>.jpg/.mp4).
//! Die Tabellen legt `db.rs` beim Start an (ig_watch bleibt nur liegen, den Story-Modus pro Chat gibt es nicht mehr).
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use axum::response::Response;
use futures_util::StreamExt;
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::api::{bytes_resp, check_ids, json_resp, Req};
use crate::beeper::Param;
use crate::error::{ApiError, ApiResult};
use crate::state::Shared;
use crate::util::{dumps, py_int, py_str, truthy};
use crate::valid::{body_obj, bool_field, http_err_name, pattern_mismatch, query_int, str_field, str_list};

/// so oft fragt IDA Chats den Dienst nach Neuem (der Dienst selbst fragt Instagram viel seltener)
const SYNC_S: u64 = 60;
pub const PREFIX: &str = "igs:";

/// Zustand (`_watch_sent`, `_sync_lock`, `_ig_index`)
pub struct IgStories {
    watch_sent: Mutex<Option<String>>,
    sync_lock: tokio::sync::Mutex<()>,
    /// (wann gebaut, Instagram-Benutzername → Einzelchat)
    index: Mutex<Option<(f64, HashMap<String, String>)>>,
    /// Ausweichweg, wenn die Chatliste die Person nicht liefert: Benutzername → (wann gesucht, Chat oder leer), 5 Minuten gemerkt
    found: Mutex<HashMap<String, (f64, String)>>,
    /// Anzeigename aus der Story-Leiste (für die Suche nach dem Chat): Benutzername → Name
    names: Mutex<HashMap<String, String>>,
    http: reqwest::Client,
}

impl Default for IgStories {
    fn default() -> Self {
        Self {
            watch_sent: Mutex::new(None),
            sync_lock: tokio::sync::Mutex::new(()),
            index: Mutex::new(None),
            found: Mutex::new(HashMap::new()),
            names: Mutex::new(HashMap::new()),
            http: reqwest::Client::builder().timeout(Duration::from_secs(30)).build().unwrap_or_default(),
        }
    }
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn enabled(st: &Shared) -> bool {
    !st.settings.igstories_url.is_empty()
}

fn url(st: &Shared, path: &str) -> String {
    format!("{}{path}", st.settings.igstories_url.trim_end_matches('/'))
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn iso(ts: f64) -> String {
    chrono::DateTime::from_timestamp(ts.floor() as i64, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S.000Z").to_string()
}

fn num(v: Option<&Value>) -> f64 {
    v.filter(|x| truthy(x)).and_then(crate::util::py_float).unwrap_or(0.0)
}

fn list_id(st: &Shared, chat: &str) -> String {
    st.store.group_of(chat).ok().flatten().filter(|g| !g.is_empty()).unwrap_or_else(|| chat.to_string())
}

fn publish_chat(st: &Shared, chat: &str) {
    st.bus.publish(&json!({"type": "chat", "id": list_id(st, chat), "msgs": true}));
}

/// Eine Zeile aus ig_stories: (pk, at, got, state, data)
type Row = (String, String, f64, String, String);

fn rows(st: &Shared, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<Row> {
    let c = st.store.db.lock();
    let Ok(mut q) = c.prepare(sql) else { return vec![] };
    q.query_map(args, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map(|it| it.flatten().collect()).unwrap_or_default()
}

fn data_of(r: &Row) -> Value {
    serde_json::from_str(&r.4).unwrap_or_else(|_| json!({}))
}

// ---------------- Gespeicherte Storys im Verlauf ----------------
fn liked(st: &Shared, pk: &str) -> bool {
    st.store.db.lock().query_row("SELECT 1 FROM ig_likes WHERE pk=?", [pk], |_| Ok(())).optional().ok().flatten().is_some()
}

pub fn as_message(row: &Row, sender_id: &str, seen_ts: f64, liked: bool) -> Value {
    let (pk, at, got, state, _) = row;
    let s = data_of(row);
    let (img, vid) = (format!("igstory:{pk}.jpg"), format!("igstory:{pk}.mp4"));
    let pick = |k: &str| s.get(k).filter(|v| truthy(v)).cloned();
    let name = pick("full_name").or_else(|| pick("username")).unwrap_or_else(|| json!("Instagram"));
    let (w, h) = (pick("w").unwrap_or(Value::Null), pick("h").unwrap_or(Value::Null));
    let files = if s.get("kind").and_then(Value::as_str) == Some("video") && s.get("has_vid").is_some_and(truthy) {
        json!([{"src": vid, "kind": "video", "mime": "video/mp4", "name": format!("story-{pk}.mp4"), "size": 0, "duration": pick("duration").unwrap_or(json!(0)),
                "w": w, "h": h, "transcript": "", "sticker": false, "gif": false, "poster": if s.get("has_img").is_some_and(truthy) { json!(img) } else { Value::Null }}])
    } else {
        json!([{"src": img, "kind": "image", "mime": "image/jpeg", "name": format!("story-{pk}.jpg"), "size": 0, "duration": 0,
                "w": w, "h": h, "transcript": "", "sticker": false, "gif": false, "poster": null}])
    };
    let typ = if files[0]["kind"] == "video" { "VIDEO" } else { "IMAGE" };
    let caption: String = pick("caption").map(|c| py_str(&c)).unwrap_or_default().chars().take(500).collect();
    let expires = if s.get("expires_at").is_some_and(truthy) { iso(num(s.get("expires_at"))) } else { String::new() };
    json!({"read_by": [], "sender_id": sender_id, "id": format!("{PREFIX}{pk}"), "at": at, "mine": false, "unseen": *got > seen_ts,
           "sender": name, "type": typ, "sys": false, "poll": false, "text": "", "deleted": false, "edited": false, "reply_to": null,
           "reactions": [], "mentions": [], "at_me": false, "files": files, "links": [],
           "story": {"user": pick("username").unwrap_or(json!("")), "name": name, "pk": pk, "close": s.get("close").is_some_and(truthy),
                     "state": state, "liked": liked, "caption": caption, "tags": s.get("tags").cloned().unwrap_or(Value::Null), "expires": expires}})
}

fn saved_rows(st: &Shared, chat: &str, lo: &str, hi: &str) -> Vec<Row> {
    let mut q = String::from("SELECT s.pk, s.at, s.got, s.state, s.data FROM ig_saved v JOIN ig_stories s ON s.pk = v.pk WHERE v.chat=?");
    let mut args: Vec<&dyn rusqlite::ToSql> = vec![&chat];
    if !lo.is_empty() {
        q.push_str(" AND s.at >= ?");
        args.push(&lo);
    }
    if !hi.is_empty() {
        q.push_str(" AND s.at <= ?");
        args.push(&hi);
    }
    q.push_str(" ORDER BY s.at");
    rows(st, &q, &args)
}

/// {pk: Chat} der gespeicherten Storys unter `pks`
pub fn saved_pks(st: &Shared, pks: &[String]) -> HashMap<String, String> {
    if pks.is_empty() {
        return HashMap::new();
    }
    let c = st.store.db.lock();
    let sql = format!("SELECT pk, chat FROM ig_saved WHERE pk IN ({})", vec!["?"; pks.len()].join(","));
    let Ok(mut q) = c.prepare(&sql) else { return HashMap::new() };
    q.query_map(rusqlite::params_from_iter(pks.iter()), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map(|it| it.flatten().collect())
        .unwrap_or_default()
}

/// Gespeicherte Storys in eine Seite des Verlaufs mischen (Kopie – gemerkte Seiten bleiben unverändert). Nur was zeitlich in diese
/// Seite gehört: neueste Seite = ab ihrer ältesten Nachricht, letzte Seite = alles davor auch.
pub fn inject(st: &Shared, chat_id: &str, page: Value, first: bool) -> Value {
    if saved_rows(st, chat_id, "", "").is_empty() {
        return page;
    }
    let items: Vec<Value> = page.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let ats: Vec<String> = items.iter().filter(|m| m.get("at").is_some_and(truthy)).map(|m| py_str(&m["at"])).collect();
    let more = page.get("more").is_some_and(truthy);
    let lo = if more { ats.iter().min().cloned().unwrap_or_default() } else { String::new() };
    let hi = if first { String::new() } else { ats.iter().max().cloned().unwrap_or_default() };
    if more && ats.is_empty() {
        return page;
    }
    let found = saved_rows(st, chat_id, &lo, &hi);
    if found.is_empty() {
        return page;
    }
    let sender = items
        .iter()
        .find(|m| !m.get("mine").is_some_and(truthy) && m.get("sender_id").is_some_and(truthy))
        .map(|m| m["sender_id"].clone())
        .unwrap_or_else(|| json!(""));
    let have: HashSet<String> = items.iter().map(|m| m.get("id").map(py_str).unwrap_or_default()).collect();
    let extra: Vec<Value> = found
        .iter()
        .filter(|r| !have.contains(&format!("{PREFIX}{}", r.0)))
        .map(|r| {
            let mut m = as_message(r, sender.as_str().unwrap_or(""), 1e18, liked(st, &r.0));
            m["sender_id"] = sender.clone();
            m["story"]["saved"] = json!(true);
            m
        })
        .collect();
    if extra.is_empty() {
        return page;
    }
    let mut all = items;
    all.extend(extra);
    let key = |m: &Value| m.get("at").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
    all.sort_by_key(key);
    let mut out = page;
    out["items"] = Value::Array(all);
    out
}

fn viewed_pks(st: &Shared) -> HashSet<String> {
    let c = st.store.db.lock();
    let Ok(mut q) = c.prepare("SELECT pk FROM ig_viewed") else { return HashSet::new() };
    q.query_map([], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect()).unwrap_or_default()
}

/// Laufende Storys einer Person (online und nicht abgelaufen), älteste zuerst.
fn live(st: &Shared, username: &str) -> Vec<Row> {
    let now = st.clock.now();
    rows(st, "SELECT pk, at, got, state, data FROM ig_stories WHERE username=? AND state='live' ORDER BY at", &[&username])
        .into_iter()
        .filter(|r| num(data_of(r).get("expires_at")) > now)
        .collect()
}

// ---------------- Abgleich mit dem Dienst igstories ----------------
/// Fehler eines Dienst-Aufrufs: Verbindung (`HTTPError` ohne Antwort) oder Statuscode (`raise_for_status`).
#[derive(Debug)]
enum SvcErr {
    Http(reqwest::Error),
    Status(u16),
    Json,
}

impl std::fmt::Display for SvcErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SvcErr::Http(e) => write!(f, "{e}"),
            SvcErr::Status(s) => write!(f, "HTTP {s}"),
            SvcErr::Json => write!(f, "keine gültige JSON-Antwort"),
        }
    }
}

async fn get_json(st: &Shared, path: &str, query: &[(&str, String)], timeout: u64) -> Result<Value, SvcErr> {
    let r = st.igstories.http.get(url(st, path)).query(query).timeout(Duration::from_secs(timeout)).send().await.map_err(SvcErr::Http)?;
    if !r.status().is_success() {
        return Err(SvcErr::Status(r.status().as_u16()));
    }
    r.json().await.map_err(|_| SvcErr::Json)
}

/// Dem Dienst sagen: Story-Leiste merken, niemanden einzeln beobachten (Storys holt er erst beim Antippen).
async fn push_watch(st: &Shared) -> Result<(), SvcErr> {
    if lk(&st.igstories.watch_sent).as_deref() == Some("tray") {
        return Ok(());
    }
    let r = st.igstories.http.put(url(st, "/api/v1/watch")).json(&json!({"users": [], "tray": true})).send().await.map_err(SvcErr::Http)?;
    if !r.status().is_success() {
        return Err(SvcErr::Status(r.status().as_u16()));
    }
    *lk(&st.igstories.watch_sent) = Some("tray".into());
    Ok(())
}

fn meta(st: &Shared, k: &str) -> String {
    st.store
        .db
        .lock()
        .query_row("SELECT v FROM ig_meta WHERE k=?", [k], |r| r.get::<_, Option<String>>(0))
        .optional()
        .ok()
        .flatten()
        .flatten()
        .unwrap_or_default()
}

fn set_meta(st: &Shared, k: &str, v: &str) {
    let _ = st.store.db.lock().execute("INSERT OR REPLACE INTO ig_meta (k, v) VALUES (?, ?)", [k, v]);
}

/// Neue/geänderte Storys holen, Dateien sichern. Gibt die neu angekommenen zurück. Nie zweimal gleichzeitig.
async fn sync(st: &Shared) -> Result<Vec<Value>, SvcErr> {
    let _g = st.igstories.sync_lock.lock().await;
    let since = meta(st, "seq").trim().parse::<i64>().unwrap_or(0);
    let d = get_json(st, "/api/v1/stories", &[("since", since.to_string())], 30).await?;
    let mut top = d.get("seq").filter(|v| truthy(v)).and_then(py_int).map_or(since, |n| n as i64);
    let mut fresh = vec![];
    for s in d.get("items").and_then(Value::as_array).into_iter().flatten() {
        let pk = s.get("pk").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        if !digits(&pk) {
            continue;
        }
        let old: Option<String> = st.store.db.lock().query_row("SELECT state FROM ig_stories WHERE pk=?", [&pk], |r| r.get(0)).optional().ok().flatten();
        let mut missing = false;
        if old.is_none() {
            for (kind, ext, ct, flag) in [("image", "jpg", "image/jpeg", "has_img"), ("video", "mp4", "video/mp4", "has_vid")] {
                let src = format!("igstory:{pk}.{ext}");
                if !s.get(flag).is_some_and(truthy) || st.store.has_file(&src).unwrap_or(false) {
                    continue;
                }
                let got = st.igstories.http.get(url(st, &format!("/api/v1/media/{pk}/{kind}"))).timeout(Duration::from_secs(120)).send().await;
                match got {
                    Ok(m) if m.status().as_u16() == 200 => match m.bytes().await {
                        Ok(b) => {
                            let _ = st.store.save_file(&src, &b, ct);
                        }
                        Err(e) => {
                            tracing::info!(target: "ida.chats.igstories", "Story-Datei {src}: {e}");
                            missing = true;
                        }
                    },
                    Ok(m) if m.status().as_u16() >= 500 => missing = true,
                    Ok(_) => {}
                    Err(e) => {
                        tracing::info!(target: "ida.chats.igstories", "Story-Datei {src}: {e}");
                        missing = true;
                    }
                }
            }
        }
        if missing {
            // nicht ohne Bild/Video merken: beim nächsten Abgleich nochmal ab hier
            let seq = s.get("seq").filter(|v| truthy(v)).and_then(py_int).map_or(top, |n| n as i64);
            top = top.min(seq - 1);
            continue;
        }
        let at = iso(num(s.get("taken_at")));
        let state = s.get("state").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "live".into());
        let data = dumps(s);
        {
            let c = st.store.db.lock();
            let res = if old.is_some() {
                c.execute("UPDATE ig_stories SET state=?, data=? WHERE pk=?", params![state, data, pk])
            } else {
                let user = s.get("username").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase();
                c.execute(
                    "INSERT INTO ig_stories (pk, username, at, got, state, data) VALUES (?,?,?,?,?,?)",
                    params![pk, user, at, st.clock.now(), state, data],
                )
            };
            if let Err(e) = res {
                tracing::warn!(target: "ida.chats.igstories", "Story {pk} sichern: {e}");
            }
        }
        let mut f = s.clone();
        f["at"] = json!(at);
        match &old {
            None if state == "live" => fresh.push(f),
            Some(o) if Some(o.as_str()) != s.get("state").and_then(Value::as_str) => {
                f["_changed"] = json!(true);
                fresh.push(f);
            }
            _ => {}
        }
    }
    set_meta(st, "seq", &since.max(top).to_string());
    Ok(fresh)
}

/// Neue/geänderte Storys: Instagram-Liste neu laden; gespeicherte, deren Zustand sich ändert, im Chat nachziehen.
/// Keine Benachrichtigung und nichts ungelesen – Storys landen nicht von selbst im Chat.
fn announce(st: &Shared, stories: &[Value]) {
    if stories.is_empty() {
        return;
    }
    st.bus.publish(&json!({"type": "igtray"}));
    let changed: Vec<String> = stories.iter().filter(|s| s.get("_changed").is_some_and(truthy)).map(|s| s.get("pk").map(py_str).unwrap_or_default()).collect();
    let chats: BTreeSet<String> = saved_pks(st, &changed).into_values().collect();
    for chat in chats {
        publish_chat(st, &chat);
    }
}

/// Abgleich alle 60 s (nur gestartet, wenn `IGSTORIES_URL` gesetzt ist).
pub async fn run(st: Shared) {
    if !enabled(&st) {
        return;
    }
    loop {
        let res = async {
            push_watch(&st).await?;
            let fresh = sync(&st).await?;
            announce(&st, &fresh);
            Ok::<_, SvcErr>(())
        }
        .await;
        if let Err(e) = res {
            tracing::info!(target: "ida.chats.igstories", "Instagram-Storys: {e}");
        }
        tokio::time::sleep(Duration::from_secs(SYNC_S)).await;
    }
}

// ---------------- Auf eine Story antworten ----------------
pub fn is_story_id(mid: Option<&str>) -> bool {
    mid.is_some_and(|m| m.starts_with(PREFIX))
}

/// Story prüfen: gehört zur Person dieses Chats (chat = None: aus der Instagram-Liste, ohne Chat) und ist noch online.
fn live_story(st: &Shared, chat: Option<&str>, pk: &str, why: &str) -> ApiResult<Value> {
    if !digits(pk) {
        return Err(ApiError::new(400, "Ungültige Story"));
    }
    if !enabled(st) {
        return Err(ApiError::new(409, "Instagram-Storys sind nicht eingerichtet"));
    }
    let row: Option<(String, String)> =
        st.store.db.lock().query_row("SELECT state, data FROM ig_stories WHERE pk=?", [pk], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((state, data)) = row else { return Err(ApiError::new(404, "Story unbekannt")) };
    if let Some(c) = chat {
        if saved_pks(st, &[pk.to_string()]).get(pk).map(String::as_str) != Some(c) {
            return Err(ApiError::new(404, "Story gehört nicht zu diesem Chat"));
        }
    }
    let s: Value = serde_json::from_str(&data).unwrap_or_else(|_| json!({}));
    if state != "live" || num(s.get("expires_at")) <= st.clock.now() {
        return Err(ApiError::new(409, format!("Die Story ist nicht mehr online – {why}")));
    }
    if !digits(&s.get("user_pk").filter(|v| truthy(v)).map(py_str).unwrap_or_default()) {
        return Err(ApiError::new(409, "Zu dieser Story fehlt die Person"));
    }
    Ok(s)
}

async fn service_post(st: &Shared, path: &str, body: &Value, what: &str) -> ApiResult<Value> {
    let r = st
        .igstories
        .http
        .post(url(st, path))
        .json(body)
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|e| ApiError::new(502, format!("Instagram-Dienst nicht erreichbar: {e}")))?;
    let status = r.status().as_u16();
    let data: Value = r.json().await.unwrap_or(Value::Null);
    if status != 200 {
        let detail = data.get("detail").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "Ging nicht".into());
        return Err(ApiError::new(502, format!("{what}: {detail}")));
    }
    Ok(data)
}

/// Story liken oder das Like zurücknehmen – kommt bei Instagram als echtes Story-Herz an.
async fn like(st: &Shared, chat: Option<&str>, pk: &str, on: bool) -> ApiResult<bool> {
    let s = live_story(st, chat, pk, "liken geht nicht mehr")?;
    service_post(st, "/api/v1/like", &json!({"pk": pk, "user_pk": py_str(&s["user_pk"]), "on": on}), "Story-Like").await?;
    let c = st.store.db.lock();
    if on {
        c.execute("INSERT OR REPLACE INTO ig_likes (pk, ts) VALUES (?, ?)", params![pk, st.clock.now()])?;
    } else {
        c.execute("DELETE FROM ig_likes WHERE pk=?", [pk])?;
    }
    Ok(on)
}

/// Antwort auf eine Story: geht über den Dienst als echte Story-Antwort an Instagram (dort steht sie mit der Story darüber).
/// Beeper bekommt sie dann wie jede Instagram-Nachricht über die Brücke.
pub async fn reply(st: &Shared, chat: Option<&str>, mid: &str, text: &str) -> ApiResult<()> {
    let pk = mid.strip_prefix(PREFIX).unwrap_or(mid);
    let s = live_story(st, chat, pk, "darauf kann man nicht mehr antworten")?;
    let kind = if s.get("kind").and_then(Value::as_str) == Some("video") { "video" } else { "image" };
    let text: String = text.chars().take(2000).collect();
    service_post(st, "/api/v1/reply", &json!({"pk": pk, "user_pk": py_str(&s["user_pk"]), "text": text, "kind": kind}), "Story-Antwort").await?;
    Ok(())
}

// ---------------- Schnittstelle ----------------
/// POST /chats/{chat_id}/igstories/{pk}/like: gespeicherte Story im Chat liken (solange sie online ist).
pub async fn put_like(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let chat = str_field(&b, "chat", 0, 300, Some(""))?; // Unter-Chat bei zusammengeführten Chats
    let on = bool_field(&b, "on", true)?;
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let sub = if chat.is_empty() { chat_id.clone() } else { chat };
    if sub != chat_id && !crate::api::messages::group_members(&st, &chat_id).contains(&sub) {
        return Err(ApiError::new(400, "Chat gehört nicht dazu"));
    }
    let liked = like(&st, Some(&sub), r.p("pk"), on).await?;
    publish_chat(&st, &sub);
    Ok(json_resp(&json!({"ok": true, "liked": liked})))
}

/// POST /igstories/challenge: Bestätigungscode von Instagram (Mail/SMS) an den Dienst weitergeben.
pub async fn challenge(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let code = str_field(&b, "code", 4, 12, None)?;
    if !code.chars().all(crate::util::is_decimal) {
        return Err(pattern_mismatch("code", r"^\d+$", &code));
    }
    if !enabled(&st) {
        return Err(ApiError::new(409, "Instagram-Storys sind nicht eingerichtet"));
    }
    let resp = st.igstories.http.post(url(&st, "/api/v1/challenge")).json(&json!({"code": code})).send().await.map_err(ApiError::internal)?;
    let status = resp.status().as_u16();
    if status != 200 {
        let is_json = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").starts_with("application/json");
        let data: Value = resp.json().await.unwrap_or(Value::Null);
        let detail = if is_json { data.get("detail").cloned().unwrap_or_else(|| json!("Ging nicht")) } else { json!("Ging nicht") };
        let mut e = ApiError::new(status, "");
        e.detail = detail;
        return Err(e);
    }
    Ok(json_resp(&json!({"ok": true})))
}

/// GET /igstories/status
pub async fn status(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st) {
        return Ok(json_resp(&json!({"status": "aus", "error": "IGSTORIES_URL fehlt", "configured": false})));
    }
    Ok(json_resp(&match get_json(&st, "/api/v1/status", &[], 5).await {
        Ok(d) => d,
        Err(e) => json!({"status": "nicht erreichbar", "error": e.to_string().chars().take(200).collect::<String>(), "configured": false}),
    }))
}

/// An den Dienst durchreichen; Fehlertexte kommen 1:1 an. Den Inhalt (Profil mit privatem Schlüssel, Sitzungs-Cookie) nie loggen
/// oder speichern – er geht nur an den Dienst.
async fn forward(st: &Shared, method: reqwest::Method, path: &str, body: Option<Value>) -> ApiResult<Response> {
    if !enabled(st) {
        return Err(ApiError::new(409, "Instagram-Storys sind nicht eingerichtet"));
    }
    let mut req = st.igstories.http.request(method, url(st, path)).timeout(Duration::from_secs(60));
    if let Some(b) = &body {
        req = req.json(b);
    }
    let r = req.send().await.map_err(|e| ApiError::new(502, format!("Instagram-Dienst nicht erreichbar: {}", http_err_name(&e))))?;
    let status = r.status().as_u16();
    let data: Value = r.json().await.ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
    if status != 200 {
        let code = if matches!(status, 400 | 404 | 409) { status } else { 502 };
        return Err(ApiError::new(code, data.get("detail").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "Ging nicht".into())));
    }
    Ok(json_resp(&data))
}

/// POST /igstories/login: von Hand neu anmelden (Einstellungen → Instagram). Von selbst meldet sich der Dienst nie neu an.
pub async fn login(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let sessionid = str_field(&b, "sessionid", 0, 400, Some(""))?;
    let username = str_field(&b, "username", 0, 100, Some(""))?;
    let password = str_field(&b, "password", 0, 200, Some(""))?;
    let body = json!({"sessionid": crate::util::py_strip(&sessionid), "username": crate::util::py_strip(&username), "password": password});
    forward(&st, reqwest::Method::POST, "/api/v1/login", Some(body)).await
}

/// PUT /igstories/vpn: WireGuard-Profil nach Hause (Instagram sieht dann die Heim-IP statt der des Servers).
pub async fn put_vpn(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let conf = str_field(&b, "conf", 20, 20000, None)?;
    forward(&st, reqwest::Method::PUT, "/api/v1/vpn", Some(json!({"conf": conf}))).await
}

/// DELETE /igstories/vpn
pub async fn del_vpn(st: Shared, _r: Req) -> ApiResult<Response> {
    forward(&st, reqwest::Method::DELETE, "/api/v1/vpn", None).await
}

// ---------------- Instagram-Liste ----------------
fn user_ok(u: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[a-z0-9._]{1,40}\z").expect("Muster")).is_match(u)
}

/// Instagram-Benutzername → Einzelchat in Beeper (aus der ganzen Chatliste, 5 Minuten gemerkt; `fresh`: 30 s).
async fn chat_index(st: &Shared, fresh: bool) -> ApiResult<HashMap<String, String>> {
    if let Some((t, idx)) = lk(&st.igstories.index).as_ref() {
        if st.clock.now() - t < if fresh { 30.0 } else { 300.0 } {
            return Ok(idx.clone());
        }
    }
    let mut idx: HashMap<String, String> = HashMap::new();
    let mut cur: Option<String> = None;
    for _ in 0..25 {
        let mut params: Vec<(&str, Param)> = vec![("limit", Param::N(200))];
        if let Some(c) = &cur {
            params.push(("cursor", c.clone().into()));
            params.push(("direction", "before".into()));
        }
        let r = st.api.rest.get("/v1/chats", &params).await?;
        if r.status != 200 {
            break;
        }
        let d = r.json_or_empty();
        let items = d.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        for c in &items {
            let net = [c.get("accountID"), c.get("network")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
            if !c.is_object() || c.get("type").and_then(Value::as_str) != Some("single") || !net.to_lowercase().contains("instagram") {
                continue;
            }
            let id = [c.get("localChatID"), c.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_else(|| "None".into());
            for p in c.pointer("/participants/items").and_then(Value::as_array).into_iter().flatten() {
                if p.is_object() && !p.get("isSelf").is_some_and(truthy) && p.get("username").is_some_and(truthy) {
                    idx.entry(py_str(&p["username"]).to_lowercase().trim_start_matches('@').to_string()).or_insert_with(|| id.clone());
                }
            }
        }
        cur = d.get("oldestCursor").filter(|v| truthy(v)).map(py_str);
        if !d.get("hasMore").is_some_and(truthy) || items.is_empty() || cur.is_none() {
            break;
        }
    }
    *lk(&st.igstories.index) = Some((st.clock.now(), idx.clone()));
    Ok(idx)
}

/// Instagram-Einzelchat, in dem jemand anderes als du genau diesen Benutzernamen hat → Chat-ID.
fn ig_chat_with(c: &Value, username: &str) -> Option<String> {
    let net = [c.get("accountID"), c.get("network")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
    if c.get("type").and_then(Value::as_str) != Some("single") || !net.to_lowercase().contains("instagram") {
        return None;
    }
    let hit = c.pointer("/participants/items").and_then(Value::as_array).into_iter().flatten().any(|p| {
        !p.get("isSelf").is_some_and(truthy) && p.get("username").is_some_and(|v| truthy(v) && py_str(v).to_lowercase().trim_start_matches('@') == username)
    });
    if !hit {
        return None;
    }
    [c.get("localChatID"), c.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str)
}

/// Ausweichweg für Personen, die Beepers Chatliste beim Blättern nicht mitliefert: Beepers Chat-Suche nach Anzeigename und
/// Benutzername (die Suche geht nur über den Titel). Treffer zählen nur, wenn es ein Instagram-Einzelchat mit genau dieser Person ist.
async fn search_chat(st: &Shared, username: &str) -> String {
    if let Some((t, chat)) = lk(&st.igstories.found).get(username) {
        if st.clock.now() - t < 300.0 {
            return chat.clone();
        }
    }
    let name = lk(&st.igstories.names).get(username).cloned().unwrap_or_default();
    let mut queries: Vec<String> = vec![];
    for q in [name.trim().to_string(), username.to_string()] {
        if !q.is_empty() && !queries.contains(&q) {
            queries.push(q);
        }
    }
    let mut chat = String::new();
    for q in queries {
        let params: Vec<(&str, Param)> = vec![("query", q.into()), ("limit", Param::N(20))];
        let Ok(r) = st.api.rest.get("/v1/chats/search", &params).await else { break };
        if r.status != 200 {
            break;
        }
        let d = r.json_or_empty();
        if let Some(id) = d.get("items").and_then(Value::as_array).into_iter().flatten().find_map(|c| ig_chat_with(c, username)) {
            chat = id;
            break;
        }
    }
    lk(&st.igstories.found).insert(username.to_string(), (st.clock.now(), chat.clone()));
    chat
}

/// Chat mit der Person: zuerst die ganze Chatliste (`fresh`: höchstens 30 s alt), dann ein beobachteter Chat (ig_watch), zuletzt
/// Beepers Suche. Leer = es gibt (für Beeper auffindbar) keinen Instagram-Chat mit der Person.
async fn find_chat(st: &Shared, username: &str, fresh: bool) -> String {
    let idx = match chat_index(st, fresh).await {
        Ok(i) => i,
        Err(e) => {
            tracing::info!(target: "ida.chats.igstories", "Instagram-Chats: {}", py_str(&e.detail));
            HashMap::new()
        }
    };
    if let Some(c) = idx.get(username) {
        return c.clone();
    }
    let watched: Option<String> =
        st.store.db.lock().query_row("SELECT chat FROM ig_watch WHERE username=? LIMIT 1", [username], |r| r.get(0)).optional().ok().flatten();
    if let Some(c) = watched.filter(|c| !c.is_empty()) {
        return c;
    }
    if fresh {
        lk(&st.igstories.found).remove(username);
    }
    search_chat(st, username).await
}

async fn chat_for(st: &Shared, username: &str) -> String {
    find_chat(st, username, false).await
}

/// GET /igstories/tray: wer gerade Storys hat – neue (noch nicht angesehen) zuerst, dann die neuesten. pks = schon geholte,
/// laufende Storys der Person, viewed = davon in IDA Chats angesehen; known = die neueste davon (ist latest neuer, fehlt eine).
pub async fn tray(st: Shared, _r: Req) -> ApiResult<Response> {
    let mut svc = json!({});
    if enabled(&st) {
        match get_json(&st, "/api/v1/tray", &[], 10).await {
            Ok(d) => svc = d,
            Err(e) => tracing::info!(target: "ida.chats.igstories", "Story-Leiste: {e}"),
        }
    }
    let viewed = viewed_pks(&st);
    let mut order: Vec<String> = vec![];
    let mut items: HashMap<String, Value> = HashMap::new();
    for t in svc.get("items").and_then(Value::as_array).into_iter().flatten() {
        let u = t.get("username").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase();
        let pk = t.get("pk").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        if u.is_empty() || !digits(&pk) {
            continue;
        }
        let rs = live(&st, &u);
        let data: Vec<Value> = rs.iter().map(data_of).collect();
        let latest = t.get("latest").filter(|v| truthy(v)).and_then(py_int).unwrap_or(0) as i64;
        let known = data.iter().map(|x| x.get("taken_at").filter(|v| truthy(v)).and_then(py_int).unwrap_or(0) as i64).max().unwrap_or(0);
        let it = json!({"user_pk": pk, "username": u, "name": t.get("full_name").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!(u)),
            "latest": latest, "close": t.get("close").is_some_and(truthy) || data.iter().any(|x| x.get("close").is_some_and(truthy)),
            "seen_ig": t.get("seen").is_some_and(truthy),
            "av": if t.get("has_pic").is_some_and(truthy) { format!("/api/v1/igstories/avatar/{pk}") } else { String::new() },
            "pks": rs.iter().map(|r| r.0.clone()).collect::<Vec<_>>(),
            "viewed": rs.iter().filter(|r| viewed.contains(&r.0)).map(|r| r.0.clone()).collect::<Vec<_>>(), "known": known});
        if let Some(n) = t.get("full_name").filter(|v| truthy(v)).map(py_str) {
            lk(&st.igstories.names).insert(u.clone(), n);
        }
        if !items.contains_key(&u) {
            order.push(u.clone());
        }
        items.insert(u, it);
    }
    let mut idx = if items.is_empty() {
        HashMap::new()
    } else {
        chat_index(&st, false).await.unwrap_or_else(|e| {
            tracing::info!(target: "ida.chats.igstories", "Instagram-Chats: {}", py_str(&e.detail));
            HashMap::new()
        })
    };
    // Wen die Chatliste nicht liefert (z. B. ältere oder archivierte Chats): beobachtete Chats und Beepers Suche, je 4 gleichzeitig
    let missing: Vec<String> = order.iter().filter(|u| !idx.contains_key(*u)).cloned().collect();
    let st2 = st.clone();
    let more: Vec<(String, String)> = futures_util::stream::iter(missing)
        .map(|u| {
            let st = st2.clone();
            async move {
                let c = find_chat(&st, &u, false).await;
                (u, c)
            }
        })
        .buffer_unordered(4)
        .collect()
        .await;
    idx.extend(more.into_iter().filter(|(_, c)| !c.is_empty()));
    let mut out: Vec<Value> = order
        .into_iter()
        .filter_map(|u| {
            let mut it = items.remove(&u)?;
            let chat = idx.get(&u).cloned().unwrap_or_default();
            it["list_id"] = json!(if chat.is_empty() { String::new() } else { list_id(&st, &chat) });
            it["chat"] = json!(chat);
            Some(it)
        })
        .collect();
    out.sort_by_key(|x| (x["seen_ig"].as_bool().unwrap_or(false), -x["latest"].as_i64().unwrap_or(0)));
    let at = svc.get("at").filter(|v| truthy(v)).and_then(py_int).unwrap_or(0) as i64;
    Ok(json_resp(&json!({"enabled": enabled(&st), "at": at, "items": out})))
}

/// POST /igstories/viewed: Storys als angesehen merken – auf allen Geräten. Instagram und die Person erfahren davon nichts.
pub async fn mark_viewed(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let pks: BTreeSet<String> = str_list(&b, "pks", 1000)?.into_iter().filter(|p| digits(p) && p.len() <= 30).collect();
    let have = viewed_pks(&st);
    let new: Vec<&String> = pks.iter().filter(|p| !have.contains(*p)).collect();
    if !new.is_empty() {
        let now = st.clock.now();
        let c = st.store.db.lock();
        for p in new {
            c.execute("INSERT OR IGNORE INTO ig_viewed (pk, ts) VALUES (?, ?)", params![p, now])?;
        }
        c.execute("DELETE FROM ig_viewed WHERE ts < ?", [now - 3.0 * 86400.0])?;
        // Storys laufen nach 24 Std. ab
    }
    Ok(json_resp(&json!({"ok": true})))
}

/// POST /igstories/seen: Storys bei Instagram als gesehen markieren (Knopf „Als gesehen markieren“ im Betrachter). Anders als
/// /viewed erfährt Instagram davon: die Person sieht dich bei den Zuschauern. Auch in IDA Chats gelten sie dann als angesehen.
pub async fn mark_seen(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let pks: BTreeSet<String> = str_list(&b, "pks", 50)?.into_iter().collect();
    if pks.is_empty() {
        return Err(ApiError::new(400, "Keine Story angegeben"));
    }
    let mut items: Vec<Value> = vec![];
    for pk in &pks {
        let s = live_story(&st, None, pk, "als gesehen markieren geht nicht mehr")?;
        items.push(json!({"pk": pk, "user_pk": py_str(&s["user_pk"])}));
    }
    service_post(&st, "/api/v1/seen", &json!({"items": items}), "Als gesehen markieren").await?;
    let now = st.clock.now();
    {
        let c = st.store.db.lock();
        for p in &pks {
            c.execute("INSERT OR IGNORE INTO ig_viewed (pk, ts) VALUES (?, ?)", params![p, now])?;
        }
    }
    Ok(json_resp(&json!({"ok": true, "seen": pks.into_iter().collect::<Vec<_>>()})))
}

/// GET /igstories/avatar/{pk}
pub async fn avatar(st: Shared, r: Req) -> ApiResult<Response> {
    let pk = r.p("pk");
    if !digits(pk) || pk.len() > 30 || !enabled(&st) {
        return Err(ApiError::new(404, "Kein Profilbild"));
    }
    let resp = st
        .igstories
        .http
        .get(url(&st, &format!("/api/v1/avatar/{pk}")))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| ApiError::new(502, "Instagram-Dienst nicht erreichbar"))?;
    if resp.status().as_u16() != 200 {
        return Err(ApiError::new(404, "Kein Profilbild"));
    }
    let body = resp.bytes().await.map_err(|_| ApiError::new(502, "Instagram-Dienst nicht erreichbar"))?.to_vec();
    Ok(bytes_resp(200, Some("image/jpeg"), &[("cache-control", "private, max-age=86400".into())], body))
}

async fn user_out(st: &Shared, u: &str, rs: &[Row]) -> Value {
    let chat = chat_for(st, u).await;
    let sv = saved_pks(st, &rs.iter().map(|r| r.0.clone()).collect::<Vec<_>>());
    let items: Vec<Value> = rs
        .iter()
        .map(|r| {
            let mut m = as_message(r, "", 0.0, liked(st, &r.0));
            if sv.contains_key(&r.0) {
                m["story"]["saved"] = json!(true);
            }
            m["chat"] = json!(chat);
            m
        })
        .collect();
    json!({"chat": chat, "items": items})
}

/// GET /igstories/user/{user_pk}?username=…&latest=…: laufende Storys einer Person für den Betrachter. Der Dienst holt sie bei
/// Instagram (wie das Antippen in der App, ohne „gesehen“). latest = neueste Story laut Leiste: ist sie schon da, kommt alles sofort.
pub async fn user_stories(st: Shared, r: Req) -> ApiResult<Response> {
    let username = r.req_q("username")?;
    let latest = query_int(&r, "latest", 0)?;
    let user_pk = r.p("user_pk").to_string();
    let u = username.to_lowercase().trim_start_matches('@').to_string();
    if !digits(&user_pk) || user_pk.len() > 30 || !user_ok(&u) {
        return Err(ApiError::new(400, "Ungültig"));
    }
    if !enabled(&st) {
        return Err(ApiError::new(409, "Instagram-Storys sind nicht eingerichtet"));
    }
    let rs = live(&st, &u);
    let known = rs.iter().map(|r| data_of(r).get("taken_at").filter(|v| truthy(v)).and_then(py_int).unwrap_or(0) as i64).max().unwrap_or(0);
    if !rs.is_empty() && latest != 0 && known >= latest {
        // schon vorgeladen (Runde im Dienst) und nichts Neueres in der Leiste: sofort zeigen
        return Ok(json_resp(&user_out(&st, &u, &rs).await));
    }
    let res = st.igstories.http.post(url(&st, &format!("/api/v1/user/{user_pk}"))).timeout(Duration::from_secs(120)).send().await;
    match res {
        Ok(resp) if resp.status().as_u16() != 200 => {
            let data: Value = resp.json().await.unwrap_or(Value::Null);
            let detail = data.get("detail").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "Ging nicht".into());
            if rs.is_empty() {
                return Err(ApiError::new(502, format!("Storys: {detail}")));
            }
        }
        Ok(_) => match sync(&st).await {
            Ok(fresh) => announce(&st, &fresh),
            Err(e) if rs.is_empty() => {
                let name = match &e {
                    SvcErr::Http(h) => http_err_name(h),
                    SvcErr::Status(_) => "HTTPStatusError",
                    SvcErr::Json => return Err(ApiError::internal(e)),
                };
                return Err(ApiError::new(502, format!("Instagram-Dienst nicht erreichbar: {name}")));
            }
            Err(_) => {}
        },
        Err(e) if rs.is_empty() => return Err(ApiError::new(502, format!("Instagram-Dienst nicht erreichbar: {}", http_err_name(&e)))),
        Err(_) => {}
    }
    let now_rows = live(&st, &u);
    Ok(json_resp(&user_out(&st, &u, &now_rows).await))
}

/// POST /igstories/story/{pk}/like: Story aus der Instagram-Liste liken (ohne Chat).
pub async fn story_like(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let on = bool_field(&b, "on", true)?;
    let liked = like(&st, None, r.p("pk"), on).await?;
    Ok(json_resp(&json!({"ok": true, "liked": liked})))
}

/// POST /igstories/story/{pk}/reply: auf eine Story aus der Instagram-Liste antworten – als echte Story-Antwort an Instagram.
pub async fn story_reply(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let text = str_field(&b, "text", 1, 2000, None)?;
    reply(&st, None, &format!("{PREFIX}{}", r.p("pk")), crate::util::py_strip(&text)).await?;
    Ok(json_resp(&json!({"ok": true})))
}

/// POST /igstories/story/{pk}/save: Story speichern – erscheint im Chat mit der Person (nur hier), auch nach Ablauf. on=false nimmt
/// sie wieder raus.
pub async fn story_save(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let on = bool_field(&b, "on", true)?;
    let body_chat = str_field(&b, "chat", 0, 300, Some(""))?;
    let pk = r.p("pk").to_string();
    if !digits(&pk) || pk.len() > 30 {
        return Err(ApiError::new(400, "Ungültige Story"));
    }
    let user: Option<String> = st.store.db.lock().query_row("SELECT username FROM ig_stories WHERE pk=?", [&pk], |r| r.get(0)).optional()?;
    let Some(user) = user else { return Err(ApiError::new(404, "Story unbekannt")) };
    if !on {
        let old: Option<String> = {
            let c = st.store.db.lock();
            let old = c.query_row("SELECT chat FROM ig_saved WHERE pk=?", [&pk], |r| r.get(0)).optional()?;
            c.execute("DELETE FROM ig_saved WHERE pk=?", [&pk])?;
            old
        };
        if let Some(o) = &old {
            publish_chat(&st, o);
        }
        return Ok(json_resp(&json!({"ok": true, "saved": false, "chat": old.unwrap_or_default()})));
    }
    if !body_chat.is_empty() {
        check_ids(&[&body_chat])?;
    }
    let mut chat = if body_chat.is_empty() { chat_for(&st, &user).await } else { body_chat };
    if chat.is_empty() {
        chat = find_chat(&st, &user, true).await;
    }
    if chat.is_empty() {
        return Err(ApiError::new(409, format!("Kein Instagram-Chat mit @{user} – Speichern geht erst, wenn es einen Chat mit der Person gibt")));
    }
    st.store.db.lock().execute("INSERT OR REPLACE INTO ig_saved (pk, chat, ts) VALUES (?, ?, ?)", params![pk, chat, st.clock.now()])?;
    st.api.c().older.retain(|k, _| k.0 != chat); // gemerkte ältere Seiten: Story neu einmischen
    publish_chat(&st, &chat);
    let lid = list_id(&st, &chat);
    Ok(json_resp(&json!({"ok": true, "saved": true, "chat": chat, "list_id": lid})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pk: &str, at: &str, data: Value) -> Row {
        (pk.into(), at.into(), 100.0, "live".into(), data.to_string())
    }

    #[test]
    fn nachricht_aus_story() {
        let r = row(
            "31",
            "2026-11-12T10:00:00.000Z",
            json!({"username": "mel", "kind": "video", "has_vid": true, "has_img": true, "w": 1080, "h": 1920,
                                                               "duration": 5.5, "caption": "x".repeat(600), "expires_at": 1794490000.7, "close": 1}),
        );
        let m = as_message(&r, "@mel:x", 50.0, true);
        assert_eq!(m["id"], "igs:31");
        assert_eq!(m["type"], "VIDEO");
        assert_eq!(m["sender"], "mel");
        assert_eq!(m["unseen"], true);
        assert_eq!(m["files"][0]["src"], "igstory:31.mp4");
        assert_eq!(m["files"][0]["poster"], "igstory:31.jpg");
        assert_eq!(m["files"][0]["duration"], 5.5);
        assert_eq!(m["story"]["caption"].as_str().unwrap().chars().count(), 500);
        assert_eq!(m["story"]["close"], true);
        assert_eq!(m["story"]["liked"], true);
        assert_eq!(m["story"]["expires"], "2026-11-12T13:26:40.000Z");
        let m = as_message(&row("32", "a", json!({"full_name": "Mel W", "kind": "video"})), "", 1e18, false);
        assert_eq!(m["type"], "IMAGE");
        assert_eq!(m["files"][0]["w"], Value::Null);
        assert_eq!(m["story"]["expires"], "");
        assert_eq!(m["sender"], "Mel W");
        assert_eq!(m["unseen"], false);
        assert!(is_story_id(Some("igs:1")) && !is_story_id(Some("1")) && !is_story_id(None));
        assert!(user_ok("mel.wiesel_80") && !user_ok("Mel") && !user_ok("a\n"));
    }
}
