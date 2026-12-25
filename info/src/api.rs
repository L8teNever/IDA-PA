//! HTTP-API (axum). Übersicht der Pfade: docs/INFO.md → „API“.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use chrono::{NaiveDate, TimeZone};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast, Mutex, Notify};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::auth::{DeviceAuth, User};
use crate::config::Config;
use crate::db::{self, now_ms, Change, Report, Store, DAY, EVENT_MAX_AGE, MIN};
use crate::geo::Zone;
use crate::{geocode, offline, push};

pub struct Inner {
    pub cfg: Config,
    pub store: Store,
    pub http: reqwest::Client,
    pub jwks: Mutex<crate::auth::Jwks>,
    pub fcm_token: Mutex<Option<(Instant, String)>>,
    /// läuft gerade ein Download der Offline-Daten?
    pub job: Mutex<crate::offline::Job>,
    pub waiters: Mutex<HashMap<String, Arc<Notify>>>,
    pub events: broadcast::Sender<String>,
}

pub type AppState = Arc<Inner>;

pub fn state(cfg: Config, store: Store) -> AppState {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().expect("HTTP-Client");
    Arc::new(Inner {
        cfg,
        store,
        http,
        jwks: Mutex::new(Default::default()),
        fcm_token: Mutex::new(None),
        job: Mutex::new(Default::default()),
        waiters: Mutex::new(HashMap::new()),
        events: broadcast::channel(64).0,
    })
}

pub struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"detail": self.1}))).into_response()
    }
}

type R<T = Json<Value>> = Result<T, ApiError>;

fn index_html(fe: &std::path::Path) -> axum::response::Html<String> {
    let v = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let html = std::fs::read_to_string(fe.join("info/index.html")).unwrap_or_else(|e| {
        tracing::warn!("info/index.html fehlt: {e}");
        String::from("<!doctype html><title>IDA Info</title><p>Oberfläche fehlt.</p>")
    });
    axum::response::Html(html.replace("__V__", &v.to_string()))
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

fn not_found(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, msg.into())
}

pub fn router(st: AppState) -> Router {
    let fe = st.cfg.frontend_dir.clone();
    // Startseite mit Versionsnummer an CSS/JS („?v=…“): nach jedem Update lädt der Browser die neuen
    // Dateien, statt altes JavaScript mit neuem CSS zu mischen (so sah das iPad die Seite kaputt).
    let index = index_html(&fe);
    let no_cache = SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    let api = Router::new()
        .route("/health", get(|| async { Json(json!({"ok": true, "service": "info"})) }))
        // Handy
        .route("/device/pair", post(device_pair))
        .route("/device/report", post(device_report))
        .route("/device/zones", get(device_zones))
        .route("/device/fcm", put(device_fcm))
        .route("/device/config", get(device_config))
        // Website und IDA
        .route("/me", get(me))
        .route("/devices", get(devices))
        .route("/devices/{id}", patch(device_patch).delete(device_delete))
        .route("/pair-codes", post(pair_code))
        .route("/now", get(now))
        .route("/request", post(request))
        .route("/timeline", get(timeline))
        .route("/history", get(history))
        .route("/track", get(track))
        .route("/zones", get(zones).post(zone_create))
        .route("/zones/{id}", patch(zone_patch).delete(zone_delete))
        .route("/requests", get(requests))
        .route("/events", get(events))
        .route("/settings", get(settings).put(settings_put))
        .route("/offline", get(offline_status))
        .route("/offline/{what}", post(offline_start))
        .route("/map.pmtiles", get(map_tiles));
    Router::new()
        .nest("/api/v1", api)
        .route("/", get({ let h = index.clone(); move || { let h = h.clone(); async move { h } } }))
        .route("/info/", get({ let h = index.clone(); move || { let h = h.clone(); async move { h } } }))
        .route("/info/index.html", get(move || { let h = index.clone(); async move { h } }))
        .fallback_service(ServeDir::new(&fe))
        .layer(no_cache)
        .with_state(st)
}

// ---------------- Zeit ----------------
fn tz_fmt(st: &AppState, t: i64, f: &str) -> String {
    st.cfg.timezone.timestamp_millis_opt(t).single().map(|d| d.format(f).to_string()).unwrap_or_default()
}

fn day_start(st: &AppState, d: NaiveDate) -> i64 {
    st.cfg.timezone.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).earliest().map(|x| x.timestamp_millis()).unwrap_or(0)
}

fn today(st: &AppState) -> NaiveDate {
    chrono::Utc::now().with_timezone(&st.cfg.timezone).date_naive()
}

/// „heute“, „gestern“, JJJJ-MM-TT, TT.MM.(JJJJ) → Tag
fn parse_day(st: &AppState, s: &str) -> Option<NaiveDate> {
    let s = s.trim().to_lowercase();
    let t = today(st);
    match s.as_str() {
        "" | "heute" | "today" => return Some(t),
        "gestern" | "yesterday" => return t.pred_opt(),
        "vorgestern" => return t.pred_opt()?.pred_opt(),
        _ => {}
    }
    if let Ok(d) = NaiveDate::parse_from_str(&s, "%Y-%m-%d") {
        return Some(d);
    }
    if let Ok(d) = NaiveDate::parse_from_str(&s, "%d.%m.%Y") {
        return Some(d);
    }
    let s2 = format!("{}{}", s.trim_end_matches('.'), format_args!(".{}", t.format("%Y")));
    NaiveDate::parse_from_str(&s2, "%d.%m.%Y").ok()
}

/// Zeitpunkt: Millisekunden, RFC 3339, „JJJJ-MM-TTTHH:MM“ (Ortszeit) oder ein Tag (Anfang bzw. Ende).
fn parse_time(st: &AppState, s: &str, end: bool) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return Some(n);
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(d.timestamp_millis());
    }
    for f in ["%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(n) = chrono::NaiveDateTime::parse_from_str(s, f) {
            return st.cfg.timezone.from_local_datetime(&n).earliest().map(|x| x.timestamp_millis());
        }
    }
    let d = parse_day(st, s)?;
    Some(if end { day_start(st, d.succ_opt()?) - 1 } else { day_start(st, d) })
}

#[derive(Deserialize, Default)]
pub struct RangeQ {
    #[serde(default)]
    device: String,
    #[serde(default)]
    day: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    keys: String,
    #[serde(default)]
    limit: Option<usize>,
}

fn range(st: &AppState, q: &RangeQ, default_ms: i64) -> R<(i64, i64)> {
    let now = now_ms();
    if !q.day.is_empty() {
        let d = parse_day(st, &q.day).ok_or_else(|| bad("day: JJJJ-MM-TT, heute oder gestern"))?;
        return Ok((day_start(st, d), day_start(st, d.succ_opt().unwrap()) - 1));
    }
    let to = if q.to.is_empty() { now } else { parse_time(st, &q.to, true).ok_or_else(|| bad("to: ungültig"))? };
    let from = if q.from.is_empty() { to - default_ms } else { parse_time(st, &q.from, false).ok_or_else(|| bad("from: ungültig"))? };
    if from > to {
        return Err(bad("from liegt nach to"));
    }
    if to - from > 400 * DAY {
        return Err(bad("Zeitraum: höchstens 400 Tage"));
    }
    Ok((from, to))
}

fn device_of(st: &AppState, key: &str) -> R<db::Device> {
    st.store.device(key).ok_or_else(|| not_found(if key.is_empty() { "Noch kein Handy gekoppelt (Geräte → Koppeln)".to_string() } else { format!("Gerät „{key}“ nicht gefunden") }))
}

// ---------------- Texte ----------------
fn ago(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    match s {
        0..=59 => "gerade eben".into(),
        60..=3599 => format!("vor {} Min", s / 60),
        3600..=86_399 => format!("vor {} Std", s / 3600),
        _ => format!("vor {} Tagen", s / 86_400),
    }
}

pub fn activity_text(a: &str) -> &'static str {
    match a {
        "auto" => "fährt Auto",
        "fahrrad" => "fährt Fahrrad",
        "gehen" => "ist zu Fuß unterwegs",
        "laufen" => "läuft",
        "still" => "ist ruhig",
        "schlafen" => "schläft",
        _ => "",
    }
}

fn zone_names(st: &AppState, ids: &[String]) -> Vec<String> {
    let zs = st.store.zones();
    ids.iter().filter_map(|id| zs.iter().find(|z| &z.id == id).map(|z| z.name.clone())).collect()
}

/// Aktueller Stand als JSON, mit einem Satz für Ida.
fn now_json(st: &AppState, d: &db::Device) -> Value {
    let now = now_ms();
    let last = &d.last;
    let states = db::last_states(last);
    let zids: Vec<String> = last["zones"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    let zn = zone_names(st, &zids);
    let zs = st.store.zones();
    let zones: Vec<Value> = zids.iter().filter_map(|id| zs.iter().find(|z| &z.id == id)).map(|z| json!({"id": z.id, "name": z.name, "since": last["zones_since"]})).collect();
    let pos = last["pos"].clone();
    let (plat, plon) = (pos["lat"].as_f64(), pos["lon"].as_f64());
    let place = zn.first().cloned().or_else(|| plat.zip(plon).and_then(|(a, b)| geocode::place_at(&st.store, a, b)));
    let mut parts: Vec<String> = vec![];
    if let Some(p) = &place {
        let since = last["zones_since"].as_i64().filter(|_| !zn.is_empty()).map(|t| format!(" seit {}", tz_fmt(st, t, if now - t > DAY { "%d.%m. %H:%M" } else { "%H:%M" }))).unwrap_or_default();
        parts.push(format!("{} {p}{since}", if zn.is_empty() { "bei" } else { "in" }));
    }
    if let Some((a, t)) = states.get("activity") {
        let txt = activity_text(a);
        if !txt.is_empty() {
            parts.push(format!("{txt} seit {}", tz_fmt(st, *t, "%H:%M")));
        }
    }
    if let Some((m, t)) = states.get("dnd") {
        let txt = match m.as_str() {
            "wichtig" => "nur Wichtiges",
            "wecker" => "nur Wecker",
            "still" => "komplett still",
            _ => "",
        };
        if !txt.is_empty() {
            parts.push(format!("Nicht stören an ({txt}) seit {}", tz_fmt(st, *t, "%H:%M")));
        }
    }
    if let Some((b, _)) = states.get("battery") {
        let ch = states.get("charging").map(|x| x.0 == "on").unwrap_or(false);
        parts.push(format!("Akku {b} %{}", if ch { ", lädt" } else { "" }));
    }
    // Alter der Daten = neueste Messung (eine nachgereichte Warteschlange macht sie nicht frisch)
    let seen = last["data_t"].as_i64().filter(|t| *t > 0).unwrap_or(d.last_seen.unwrap_or(0));
    let satz = if seen == 0 {
        format!("{}: noch keine Daten", d.name)
    } else {
        format!("{} ({}): {}", d.name, ago(now - seen), if parts.is_empty() { "keine Details".into() } else { parts.join(" · ") })
    };
    let st_json: serde_json::Map<String, Value> = states.iter().map(|(k, (v, t))| (k.clone(), json!({"v": v, "t": t}))).collect();
    json!({
        "device": {"id": d.id, "name": d.name, "last_seen": d.last_seen, "app_version": d.app_version, "push": d.push},
        "pos": pos, "place": place, "zones": zones, "states": st_json,
        "alter_sec": if seen > 0 { json!((now - seen) / 1000) } else { Value::Null },
        "data_t": if seen > 0 { json!(seen) } else { Value::Null },
        "satz": satz,
    })
}

// ---------------- Handy ----------------
#[derive(Deserialize)]
struct PairBody {
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    fcm_token: Option<String>,
}

async fn device_pair(State(st): State<AppState>, Json(b): Json<PairBody>) -> R {
    let (id, secret) = st.store.pair(&b.code, &b.name, b.fcm_token.as_deref(), now_ms()).ok_or_else(|| ApiError(StatusCode::FORBIDDEN, "Code ungültig oder abgelaufen".into()))?;
    tracing::info!("Gerät gekoppelt: {id}");
    let _ = st.events.send(json!({"type": "devices"}).to_string());
    Ok(Json(json!({"device_id": id, "secret": secret, "zones_version": st.store.zones_version(), "fresh_sec": st.cfg.fresh_sec, "fcm": push::client(&st)})))
}

/// Was die App beim Start/nach einem Update braucht (Firebase-Verbindungsdaten können später dazukommen).
async fn device_config(State(st): State<AppState>, DeviceAuth(dev): DeviceAuth) -> R {
    let name = st.store.device(&dev).map(|d| d.name).unwrap_or_default();
    Ok(Json(json!({"device_id": dev, "name": name, "zones_version": st.store.zones_version(), "fresh_sec": st.cfg.fresh_sec, "fcm": push::client(&st)})))
}

async fn device_report(State(st): State<AppState>, DeviceAuth(dev): DeviceAuth, Json(rep): Json<Report>) -> R {
    let req = rep.request_id.clone();
    let now = now_ms();
    let res = st.store.report(&dev, rep, now);
    if let Some(rid) = req {
        if st.store.request_device(&rid).as_deref() == Some(dev.as_str()) {
            if let Some(n) = st.waiters.lock().await.get(&rid) {
                n.notify_one();
            } else {
                st.store.finish_request(&rid, "beantwortet (spät)", "");
            }
        }
    }
    let recent: Vec<Change> = res.changes.iter().filter(|c| c.t >= now - EVENT_MAX_AGE).cloned().collect();
    if !recent.is_empty() {
        notify_ida(&st, &dev, recent);
    }
    let _ = st.events.send(json!({"type": "report", "device": dev, "changes": res.changes.len()}).to_string());
    Ok(Json(json!({"ok": true, "points": res.points, "states": res.states, "changes": res.changes.len(), "zones_version": res.zones_version})))
}

/// Wechsel an IDA (Auslöser für Routinen). Läuft im Hintergrund, Fehler landen nur im Log.
fn notify_ida(st: &AppState, dev: &str, changes: Vec<Change>) {
    if st.cfg.ida_webhook_url.is_empty() || st.cfg.ida_token.is_empty() {
        return;
    }
    let Some(d) = st.store.device(dev) else { return };
    let summary = now_json(st, &d);
    let st = st.clone();
    tokio::spawn(async move {
        let body = json!({"type": "change", "device": {"id": d.id, "name": d.name}, "changes": changes, "now": summary});
        match st.http.post(&st.cfg.ida_webhook_url).bearer_auth(&st.cfg.ida_token).json(&body).timeout(Duration::from_secs(15)).send().await {
            Ok(r) if !r.status().is_success() => tracing::warn!("IDA nimmt Wechsel nicht an: HTTP {}", r.status()),
            Err(e) => tracing::warn!("IDA nicht erreichbar: {e}"),
            _ => {}
        }
    });
}

async fn device_zones(State(st): State<AppState>, DeviceAuth(_): DeviceAuth) -> R {
    Ok(Json(json!({"version": st.store.zones_version(), "zones": st.store.zones()})))
}

#[derive(Deserialize)]
struct FcmBody {
    token: String,
}

async fn device_fcm(State(st): State<AppState>, DeviceAuth(dev): DeviceAuth, Json(b): Json<FcmBody>) -> R {
    if b.token.len() > 4096 {
        return Err(bad("Token zu lang"));
    }
    st.store.set_fcm(&dev, &b.token);
    Ok(Json(json!({"ok": true})))
}

// ---------------- Website und IDA ----------------
async fn me(State(st): State<AppState>, User(who): User) -> R {
    Ok(Json(json!({
        "who": who, "public_url": st.cfg.public_url, "devices": st.store.devices().len(),
        "push": push::account(&st).is_some(), "map": offline::map_info(&st),
        "timezone": st.cfg.timezone.name(), "keep_exact_days": st.cfg.keep_exact_days,
    })))
}

async fn devices(State(st): State<AppState>, User(_): User) -> R {
    Ok(Json(json!({"devices": st.store.devices()})))
}

#[derive(Deserialize)]
struct DevicePatch {
    name: String,
}

async fn device_patch(State(st): State<AppState>, User(_): User, Path(id): Path<String>, Json(b): Json<DevicePatch>) -> R {
    if !st.store.rename_device(&id, &b.name) {
        return Err(not_found("Gerät nicht gefunden (oder Name leer)"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn device_delete(State(st): State<AppState>, User(_): User, Path(id): Path<String>) -> R {
    if !st.store.delete_device(&id) {
        return Err(not_found("Gerät nicht gefunden"));
    }
    let _ = st.events.send(json!({"type": "devices"}).to_string());
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize, Default)]
struct PairCodeBody {
    #[serde(default)]
    name: String,
}

async fn pair_code(State(st): State<AppState>, User(_): User, body: Option<Json<PairCodeBody>>) -> R {
    let name = body.map(|b| b.0.name).unwrap_or_default();
    let (code, exp) = st.store.create_pair_code(name.trim(), now_ms());
    // Inhalt des QR-Codes: die App liest Adresse und Code daraus
    let qr = format!("idainfo://pair?url={}&code={code}", st.cfg.public_url);
    Ok(Json(json!({"code": code, "expires": exp, "url": st.cfg.public_url, "qr": qr})))
}

#[derive(Deserialize, Default)]
struct DevQ {
    #[serde(default)]
    device: String,
}

async fn now(State(st): State<AppState>, User(_): User, Query(q): Query<DevQ>) -> R {
    let d = device_of(&st, &q.device)?;
    Ok(Json(now_json(&st, &d)))
}

#[derive(Deserialize, Default)]
struct RequestBody {
    #[serde(default)]
    device: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    by: String,
    #[serde(default)]
    wait_sec: Option<u64>,
}

/// „Jetzt abfragen“: frische Daten ohne Wecken, sonst stille Push-Nachricht und bis zu 30 s warten.
async fn request(State(st): State<AppState>, User(who): User, body: Option<Json<RequestBody>>) -> R {
    let b = body.map(|b| b.0).unwrap_or_default();
    let d = device_of(&st, &b.device)?;
    let by = if b.by.trim().is_empty() { who.clone() } else { format!("{who}:{}", b.by.trim()) };
    let mut level = match b.level.trim().to_lowercase().as_str() {
        "" | "grob" => "grob",
        "normal" => "normal",
        "genau" => "genau",
        _ => return Err(bad("level: grob, normal oder genau")),
    };
    let mut notes: Vec<String> = vec![];
    if level != "grob" && by.contains("routine") {
        level = "grob";
        notes.push("Routinen dürfen nur „grob“ abfragen".into());
    }
    let now = now_ms();
    if level == "genau" {
        let lp = st.store.last_precise(&d.id);
        let next = lp + st.cfg.precise_every_sec * 1000;
        if now < next {
            level = "normal";
            notes.push(format!("„genau“ erst wieder ab {} (Akku-Bremse) – frage „normal“", tz_fmt(&st, next, "%H:%M")));
        }
    }
    let age = now - d.last["data_t"].as_i64().filter(|t| *t > 0).unwrap_or(d.last_seen.unwrap_or(0));
    if level != "genau" && age <= st.cfg.fresh_sec * 1000 {
        return Ok(Json(json!({"fresh": true, "woke": false, "level": level, "note": notes.join("; "), "now": now_json(&st, &d)})));
    }
    let Some(token) = st.store.fcm_token(&d.id) else {
        notes.push("Das Handy hat kein Push-Token – letzter bekannter Stand".into());
        return Ok(Json(json!({"fresh": false, "woke": false, "level": level, "note": notes.join("; "), "now": now_json(&st, &d)})));
    };
    let id = db::random_id(12);
    let exp = (now / 1000 + 120).to_string();
    let hash = st.store.secret_hash(&d.id).unwrap_or_default();
    let sig = push::sign(&hash, &format!("{id}|{level}|{exp}"));
    st.store.add_request(&id, &d.id, &by, level, "gesendet", "");
    let waiter = Arc::new(Notify::new());
    st.waiters.lock().await.insert(id.clone(), waiter.clone());
    let sent = push::send(&st, &token, &[("t", "req".into()), ("id", id.clone()), ("level", level.into()), ("exp", exp), ("sig", sig)]).await;
    let delivered = matches!(sent, Ok(true));
    let answered = match sent {
        Ok(true) => {
            if level == "genau" {
                st.store.set_last_precise(&d.id, now);
            }
            let wait = b.wait_sec.unwrap_or(st.cfg.request_wait_sec).min(st.cfg.request_wait_sec.max(1)).min(60);
            tokio::time::timeout(Duration::from_secs(wait), waiter.notified()).await.is_ok()
        }
        Ok(false) => {
            notes.push("Push-Token ist abgelaufen – App einmal öffnen".into());
            st.store.finish_request(&id, "fehler", "Token ungültig");
            false
        }
        Err(e) => {
            notes.push(e.clone());
            st.store.finish_request(&id, "fehler", &e);
            false
        }
    };
    st.waiters.lock().await.remove(&id);
    if delivered {
        st.store.finish_request(&id, if answered { "beantwortet" } else { "keine Antwort" }, "");
        if !answered {
            notes.push(format!("Keine Antwort in {} s (Handy aus oder ohne Netz?) – letzter bekannter Stand", st.cfg.request_wait_sec));
        }
    }
    let d = device_of(&st, &d.id)?;
    Ok(Json(json!({"fresh": answered, "woke": delivered, "level": level, "request_id": id, "note": notes.join("; "), "now": now_json(&st, &d)})))
}

async fn timeline(State(st): State<AppState>, User(_): User, Query(q): Query<RangeQ>) -> R {
    let d = device_of(&st, &q.device)?;
    let (from, to) = range(&st, &q, DAY)?;
    let now = now_ms();
    let segs = st.store.timeline(&d.id, from, to, now);
    let zones = st.store.zones();
    let zname = |id: &Option<String>| id.as_ref().and_then(|i| zones.iter().find(|z| &z.id == i).map(|z| z.name.clone()));
    let name_at = |lat: f64, lon: f64, stored: Option<String>| -> String {
        if let Some(s) = stored.filter(|s| !s.is_empty()) {
            return s;
        }
        geocode::place_at(&st.store, lat, lon).unwrap_or_else(|| format!("{lat:.4}, {lon:.4}"))
    };
    let mut out: Vec<Value> = vec![];
    let names: Vec<String> = segs.iter().map(|(s, p)| zname(&s.zone_id).unwrap_or_else(|| name_at(s.lat, s.lon, p.clone()))).collect();
    for (i, (s, _)) in segs.iter().enumerate() {
        let mut v = json!({
            "kind": s.kind, "start": s.start, "end": s.end, "open": s.open, "lat": s.lat, "lon": s.lon,
            "von": tz_fmt(&st, s.start, "%d.%m. %H:%M"), "bis": if s.open { "jetzt".into() } else { tz_fmt(&st, s.end, "%d.%m. %H:%M") },
            "minuten": (s.end - s.start) / MIN,
        });
        if s.kind == "stay" {
            v["ort"] = json!(names[i]);
            v["zone_id"] = json!(s.zone_id);
        } else {
            let from_name = if i > 0 && segs[i - 1].0.kind == "stay" { names[i - 1].clone() } else { s.from.map(|p| name_at(p[0], p[1], None)).unwrap_or_default() };
            let to_name = if i + 1 < segs.len() && segs[i + 1].0.kind == "stay" { names[i + 1].clone() } else { s.to.map(|p| name_at(p[0], p[1], None)).unwrap_or_default() };
            v["aktivitaet"] = json!(s.activity);
            v["km"] = json!((s.distance_m / 100.0).round() / 10.0);
            v["meter"] = json!(s.distance_m.round());
            v["von_ort"] = json!(from_name);
            v["nach_ort"] = json!(to_name);
            v["from"] = json!(s.from);
            v["to"] = json!(s.to);
            // auf die Straße gelegt (roads.rs) – fehlt das, zeigt die Oberfläche die Punkte wie bisher
            if let Some(r) = (!s.open).then(|| st.store.route(&d.id, s.start, s.end)).flatten() {
                v["route"] = json!(r);
            }
        }
        out.push(v);
    }
    Ok(Json(json!({"device": d.id, "from": from, "to": to, "segments": out})))
}

async fn history(State(st): State<AppState>, User(_): User, Query(q): Query<RangeQ>) -> R {
    let d = device_of(&st, &q.device)?;
    let (from, to) = range(&st, &q, DAY)?;
    let all = st.store.state_keys(&d.id);
    let keys: Vec<String> = if q.keys.trim().is_empty() { all.clone() } else { q.keys.split(',').map(|k| k.trim().to_lowercase()).filter(|k| all.contains(k)).collect() };
    let zones = st.store.zones();
    let mut series = serde_json::Map::new();
    for k in &keys {
        let mut rows = st.store.states(&d.id, k, from, to);
        if k == "activity" {
            // wie Zeitleiste und Karte; die Auslöser für Routinen bleiben bei den echten Meldungen des Handys
            let pts: Vec<crate::timeline::Pt> = st.store.positions(&d.id, from - crate::db::HOUR, to, 0).into_iter().map(|x| x.0).collect();
            rows = crate::timeline::clean_acts(&pts, &rows);
            // wie vorher: nur der Stand direkt vor `from`, dann die Wechsel im Zeitraum
            let skip = rows.iter().rposition(|(t, _)| *t < from).unwrap_or(0);
            rows.drain(..skip);
        }
        let vals: Vec<Value> = rows
            .iter()
            .map(|(t, v)| {
                let label = if k == "zone" {
                    let n: Vec<String> = v.split(',').filter(|s| !s.is_empty()).filter_map(|id| zones.iter().find(|z| z.id == id).map(|z| z.name.clone())).collect();
                    if n.is_empty() { "unterwegs".to_string() } else { n.join(", ") }
                } else {
                    v.clone()
                };
                json!({"t": t, "v": v, "label": label, "zeit": tz_fmt(&st, *t, "%d.%m. %H:%M")})
            })
            .collect();
        series.insert(k.clone(), Value::Array(vals));
    }
    Ok(Json(json!({"device": d.id, "from": from, "to": to, "keys": all, "series": series})))
}

async fn track(State(st): State<AppState>, User(_): User, Query(q): Query<RangeQ>) -> R {
    let d = device_of(&st, &q.device)?;
    let (from, to) = range(&st, &q, DAY)?;
    let pts = st.store.positions(&d.id, from, to, q.limit.unwrap_or(5000).clamp(10, 20_000));
    // dieselbe bereinigte Aktivität wie die Zeitleiste (kein „Auto“ im Zimmer, Fahrt endet beim Parken)
    let plain: Vec<crate::timeline::Pt> = pts.iter().map(|x| x.0).collect();
    let acts = crate::timeline::clean_acts(&plain, &st.store.states(&d.id, "activity", from, to));
    let mut ai = 0usize;
    let out: Vec<Value> = pts
        .iter()
        .enumerate()
        .map(|(i, (p, speed, src))| {
            while ai + 1 < acts.len() && acts[ai + 1].0 <= p.t {
                ai += 1;
            }
            let a = acts.get(ai).filter(|x| x.0 <= p.t).map(|x| x.1.clone());
            // Laut Aktivität ruhig, aber der Punkt ist klar woanders als der vorige: Android hat die Bewegung
            // (noch) nicht erkannt. Dann zählt das Tempo – sonst steht ein gelaufener Weg als „Ruhig“ da.
            let guess = i.checked_sub(1).map(|j| &pts[j].0).and_then(|q| moved_by_speed(q, p));
            let (a, guessed) = match (a.as_deref(), guess) {
                (None | Some("still" | "unbekannt" | "schlafen"), Some(g)) => (Some(g.to_string()), true),
                _ => (a, false),
            };
            json!({"t": p.t, "lat": p.lat, "lon": p.lon, "acc": p.acc, "speed": speed, "src": src, "a": a, "geschaetzt": guessed})
        })
        .collect();
    Ok(Json(json!({"device": d.id, "from": from, "to": to, "points": out})))
}

/// Bewegung zwischen zwei Punkten nach Tempo – nur wenn die Strecke größer ist als die Ungenauigkeit beider Punkte.
fn moved_by_speed(a: &crate::timeline::Pt, b: &crate::timeline::Pt) -> Option<&'static str> {
    let d = crate::geo::distance(a.lat, a.lon, b.lat, b.lon);
    let noise = (a.acc.unwrap_or(30.0) + b.acc.unwrap_or(30.0)).max(40.0);
    let secs = (b.t - a.t) as f64 / 1000.0;
    if d < noise || secs <= 0.0 || secs > 3600.0 {
        return None;
    }
    let kmh = d / secs * 3.6;
    Some(match kmh {
        k if k < 2.0 => return None,
        k if k > 25.0 => "auto",
        k if k > 12.0 => "fahrrad",
        _ => "gehen",
    })
}

async fn zones(State(st): State<AppState>, User(_): User) -> R {
    Ok(Json(json!({"version": st.store.zones_version(), "zones": st.store.zones()})))
}

#[derive(Deserialize, Default)]
struct ZoneBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    lat: Option<f64>,
    #[serde(default)]
    lon: Option<f64>,
    #[serde(default)]
    radius: Option<f64>,
    #[serde(default)]
    points: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    address: Option<String>,
}

async fn apply_zone(st: &AppState, mut z: Zone, b: ZoneBody) -> R<Zone> {
    if let Some(v) = b.name {
        z.name = v;
    }
    if let Some(v) = b.kind {
        z.kind = v;
    }
    if let Some(v) = b.color {
        z.color = v;
    }
    if let Some(v) = b.icon {
        z.icon = v;
    }
    if let Some(v) = b.radius {
        z.radius = v;
    }
    if let Some(v) = b.points {
        z.points = v;
        if b.lat.is_none() && b.address.is_none() && z.kind != "circle" {
            z.kind = "polygon".into();
        }
    }
    match (b.lat, b.lon, b.address.as_deref().map(str::trim).filter(|s| !s.is_empty())) {
        (Some(a), Some(o), _) => {
            z.lat = a;
            z.lon = o;
        }
        (None, None, Some(addr)) => {
            let (a, o, name) = geocode::search(&st.store, addr).map_err(bad)?;
            z.lat = a;
            z.lon = o;
            if z.name.trim().is_empty() {
                z.name = name;
            }
            if z.kind.is_empty() || z.kind == "polygon" && z.points.len() < 3 {
                z.kind = "circle".into();
            }
        }
        (None, None, None) => {}
        _ => return Err(bad("lat und lon nur zusammen")),
    }
    if z.kind == "circle" && z.radius == 0.0 {
        z.radius = 100.0;
    }
    Ok(z)
}

/// Bereiche geändert: Handys per stiller Nachricht neu laden lassen (best effort).
fn zones_changed(st: &AppState) {
    let _ = st.events.send(json!({"type": "zones"}).to_string());
    let st = st.clone();
    tokio::spawn(async move {
        if push::account(&st).is_none() {
            return;
        }
        let v = st.store.zones_version().to_string();
        for d in st.store.devices() {
            if let Some(t) = st.store.fcm_token(&d.id) {
                if let Err(e) = push::send(&st, &t, &[("t", "zones".into()), ("version", v.clone())]).await {
                    tracing::info!("Bereiche an {}: {e}", d.name);
                }
            }
        }
    });
}

async fn zone_create(State(st): State<AppState>, User(who): User, Json(b): Json<ZoneBody>) -> R {
    let base = Zone { id: String::new(), name: String::new(), color: String::new(), icon: String::new(), kind: "circle".into(), lat: f64::NAN, lon: f64::NAN, radius: 0.0, points: vec![] };
    if b.lat.is_none() && b.address.is_none() && b.points.as_ref().map(|p| p.len() < 3).unwrap_or(true) {
        return Err(bad("Ort fehlt: lat+lon, address oder points (Fläche)"));
    }
    let z = apply_zone(&st, base, b).await?;
    let z = st.store.save_zone(z, &who).map_err(bad)?;
    zones_changed(&st);
    Ok(Json(json!({"ok": true, "zone": z})))
}

async fn zone_patch(State(st): State<AppState>, User(who): User, Path(id): Path<String>, Json(b): Json<ZoneBody>) -> R {
    let z = st.store.zone(&id).ok_or_else(|| not_found("Bereich nicht gefunden"))?;
    let z = apply_zone(&st, z, b).await?;
    let z = st.store.save_zone(z, &who).map_err(bad)?;
    zones_changed(&st);
    Ok(Json(json!({"ok": true, "zone": z})))
}

async fn zone_delete(State(st): State<AppState>, User(_): User, Path(id): Path<String>) -> R {
    let z = st.store.zone(&id).ok_or_else(|| not_found("Bereich nicht gefunden"))?;
    st.store.delete_zone(&z.id);
    zones_changed(&st);
    Ok(Json(json!({"ok": true, "deleted": z.name})))
}

async fn requests(State(st): State<AppState>, User(_): User) -> R {
    Ok(Json(json!({"requests": st.store.requests(200)})))
}

async fn events(State(st): State<AppState>, User(_): User) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = st.events.subscribe();
    let s = tokio_stream::wrappers::BroadcastStream::new(rx).filter_map(|m| async move { m.ok().map(|d| Ok(Event::default().data(d))) });
    Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(25)))
}

async fn settings(State(st): State<AppState>, User(_): User) -> R {
    let acc = push::account(&st);
    Ok(Json(json!({
        "fcm_account": acc.as_ref().map(|a| json!({"project_id": a.project_id, "client_email": a.client_email})),
        "fcm_client": push::client(&st).map(|c| json!({"project_id": c.project_id, "package": c.package})),
        "public_url": st.cfg.public_url, "keep_exact_days": st.cfg.keep_exact_days,
        "keep_days": st.cfg.keep_days, "fresh_sec": st.cfg.fresh_sec, "precise_every_sec": st.cfg.precise_every_sec,
        "webhook": !st.cfg.ida_webhook_url.is_empty() && !st.cfg.ida_token.is_empty(),
    })))
}

/// Nur die mitgeschickten Felder ändern sich: `fcm_account` (Schlüssel-Datei des Dienstkontos) und `fcm_client` (google-services.json),
/// jeweils null zum Entfernen.
async fn settings_put(State(st): State<AppState>, User(_): User, Json(b): Json<Value>) -> R {
    if let Some(v) = b.get("fcm_account") {
        if v.is_null() {
            st.store.kv_set("fcm_account", "");
        } else {
            let a = push::parse_account(v).map_err(bad)?;
            st.store.kv_set("fcm_account", &serde_json::to_string(&a).unwrap());
        }
        *st.fcm_token.lock().await = None;
    }
    if let Some(v) = b.get("fcm_client") {
        if v.is_null() {
            st.store.kv_set("fcm_client", "");
        } else {
            let c = push::parse_client(v).map_err(bad)?;
            if let Some(a) = push::account(&st).filter(|a| a.project_id != c.project_id) {
                return Err(bad(format!("google-services.json gehört zu „{}“, das Dienstkonto zu „{}“ – beides muss aus demselben Firebase-Projekt sein", c.project_id, a.project_id)));
            }
            st.store.kv_set("fcm_client", &serde_json::to_string(&c).unwrap());
        }
    }
    Ok(Json(json!({"ok": true})))
}

// ---------------- Offline-Daten (Karte, Ortsnamen) ----------------
async fn offline_status(State(st): State<AppState>, User(_): User) -> R {
    Ok(Json(offline::status(&st).await))
}

async fn offline_start(State(st): State<AppState>, User(_): User, Path(what): Path<String>) -> R {
    offline::start(&st, &what).await.map_err(bad)?;
    Ok(Json(json!({"ok": true})))
}

/// Die Karten-Datei – der Browser holt sich per Range-Anfrage nur die Stücke, die er gerade braucht.
async fn map_tiles(State(st): State<AppState>, User(_): User, req: axum::extract::Request) -> Response {
    let f = offline::map_file(&st);
    if !f.exists() {
        return not_found("Noch keine Karte geladen (Geräte → Offline-Karte)").into_response();
    }
    use tower::ServiceExt;
    ServeFile::new(f).oneshot(req).await.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;

    #[test]
    fn speed_guess_only_beyond_noise() {
        use crate::timeline::Pt;
        let p = |t: i64, lat: f64, acc: f64| Pt { t, lat, lon: 9.4, acc: Some(acc) };
        // 120 m in 90 s ≈ 4,8 km/h → gehen
        assert_eq!(moved_by_speed(&p(0, 48.8760, 15.0), &p(90_000, 48.87708, 15.0)), Some("gehen"));
        // nur GPS-Zittern innerhalb der Ungenauigkeit → nichts
        assert_eq!(moved_by_speed(&p(0, 48.8760, 40.0), &p(60_000, 48.87650, 40.0)), None);
        // 3 km in 5 Min → auto
        assert_eq!(moved_by_speed(&p(0, 48.8760, 20.0), &p(300_000, 48.9030, 20.0)), Some("auto"));
    }
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn app() -> (Router, AppState) {
        let dir = std::env::temp_dir();
        let st = state(Config::test(&dir), Store::memory());
        (router(st.clone()), st)
    }

    async fn call(app: &Router, method: &str, path: &str, auth: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(path);
        if let Some(a) = auth {
            b = b.header("authorization", format!("Bearer {a}"));
        }
        let req = match body {
            Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())).unwrap(),
            None => b.body(Body::empty()).unwrap(),
        };
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn auth_required() {
        let (app, _) = app();
        assert_eq!(call(&app, "GET", "/api/v1/health", None, None).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/v1/now", None, None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", "/api/v1/now", Some("falsch"), None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&app, "GET", "/api/v1/now", Some("ida-secret"), None).await.0, StatusCode::NOT_FOUND, "noch kein Gerät");
        assert_eq!(call(&app, "POST", "/api/v1/device/report", Some("ida-secret"), Some(json!({}))).await.0, StatusCode::UNAUTHORIZED, "IDA ist kein Gerät");
        // gefälschte Cloudflare-Kopfzeilen helfen nicht (ohne geprüftes Access-JWT kein Browser-Zugang)
        let req = Request::builder().uri("/api/v1/now").header("cf-access-authenticated-user-email", "x@y.z").header("cookie", "CF_Authorization=abc").body(Body::empty()).unwrap();
        assert_eq!(app.clone().oneshot(req).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn pair_report_now_timeline_zones() {
        let (app, _) = app();
        let ida = Some("ida-secret");
        let (s, code) = call(&app, "POST", "/api/v1/pair-codes", ida, Some(json!({"name": "Pixel"}))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(code["qr"].as_str().unwrap().starts_with("idainfo://pair?url=https://info.example.com&code="));
        let (s, p) = call(&app, "POST", "/api/v1/device/pair", None, Some(json!({"code": code["code"]}))).await;
        assert_eq!(s, StatusCode::OK, "{p}");
        let secret = p["secret"].as_str().unwrap().to_string();
        // Bereich anlegen (IDA)
        let (s, z) = call(&app, "POST", "/api/v1/zones", ida, Some(json!({"name": "Schule", "lat": 48.0, "lon": 9.0, "radius": 150}))).await;
        assert_eq!(s, StatusCode::OK, "{z}");
        let (s, _) = call(&app, "POST", "/api/v1/zones", ida, Some(json!({"name": "Ohne Ort"}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (_, dz) = call(&app, "GET", "/api/v1/device/zones", Some(&secret), None).await;
        assert_eq!(dz["zones"].as_array().unwrap().len(), 1);
        assert_eq!(dz["version"], 1);
        // Handy meldet
        let t = now_ms();
        let rep = json!({"points": [{"t": t - 30 * MIN, "lat": 48.0, "lon": 9.0, "acc": 12}],
                         "state": {"t": t - 30 * MIN, "activity": "still", "battery": 80, "charging": true}, "app_version": "0.1"});
        let (s, r) = call(&app, "POST", "/api/v1/device/report", Some(&secret), Some(rep)).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        assert_eq!(r["points"], 1);
        let (_, n) = call(&app, "GET", "/api/v1/now", ida, None).await;
        assert_eq!(n["place"], "Schule");
        let satz = n["satz"].as_str().unwrap();
        assert!(satz.contains("in Schule seit") && satz.contains("Akku 80 %, lädt"), "{satz}");
        // alte Messung (vor 30 Min) ist nicht frisch, auch wenn sie gerade erst ankam
        let (_, rq) = call(&app, "POST", "/api/v1/request", ida, Some(json!({"level": "grob"}))).await;
        assert_eq!(rq["fresh"], false);
        // neue Messung (gleicher Akkustand, gerade eben) → frisch, kein Wecken
        call(&app, "POST", "/api/v1/device/report", Some(&secret), Some(json!({"states": [{"t": now_ms(), "key": "battery", "value": 80}]}))).await;
        let (_, rq) = call(&app, "POST", "/api/v1/request", ida, Some(json!({"level": "grob"}))).await;
        assert_eq!(rq["fresh"], true);
        assert_eq!(rq["woke"], false);
        // Zeitleiste und Verlauf
        let (s, tl) = call(&app, "GET", "/api/v1/timeline?day=heute", ida, None).await;
        assert_eq!(s, StatusCode::OK, "{tl}");
        let (_, h) = call(&app, "GET", "/api/v1/history?keys=zone,battery", ida, None).await;
        assert_eq!(h["series"]["zone"][0]["label"], "Schule");
        assert_eq!(h["series"]["battery"][0]["v"], "80");
        let (_, tr) = call(&app, "GET", "/api/v1/track", ida, None).await;
        assert_eq!(tr["points"][0]["a"], "still");
        // Bereich umbenennen und löschen
        let zid = z["zone"]["id"].as_str().unwrap();
        let (s, _) = call(&app, "PATCH", &format!("/api/v1/zones/{zid}"), ida, Some(json!({"name": "BK Winnenden", "radius": 200}))).await;
        assert_eq!(s, StatusCode::OK);
        let (_, n) = call(&app, "GET", "/api/v1/now", ida, None).await;
        assert_eq!(n["place"], "BK Winnenden");
        let (s, d) = call(&app, "DELETE", "/api/v1/zones/bk%20winnenden", ida, None).await;
        assert_eq!(s, StatusCode::OK, "{d}");
        // Gerät entfernen → Schlüssel gilt nicht mehr
        let dev = p["device_id"].as_str().unwrap();
        assert_eq!(call(&app, "DELETE", &format!("/api/v1/devices/{dev}"), ida, None).await.0, StatusCode::OK);
        assert_eq!(call(&app, "GET", "/api/v1/device/zones", Some(&secret), None).await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn request_without_push_returns_last_state() {
        let (app, st) = app();
        let (code, _) = st.store.create_pair_code("", now_ms());
        let (_, secret) = st.store.pair(&code, "Handy", None, now_ms()).unwrap();
        let old = now_ms() - 60 * MIN;
        call(&app, "POST", "/api/v1/device/report", Some(&secret), Some(json!({"points": [{"t": old, "lat": 48.0, "lon": 9.0}]}))).await;
        // last_seen ist „jetzt“ (Meldung kam gerade) – künstlich altern lassen
        st.store.c().execute("UPDATE devices SET last_seen=?1", [old]).unwrap();
        let (_, r) = call(&app, "POST", "/api/v1/request", Some("ida-secret"), Some(json!({"level": "genau", "by": "routine:abc"}))).await;
        assert_eq!(r["woke"], false);
        assert_eq!(r["level"], "grob", "Routinen nur grob");
        assert!(r["note"].as_str().unwrap().contains("kein Push-Token"), "{r}");
    }

    #[test]
    fn days() {
        let st = state(Config::test(&std::env::temp_dir()), Store::memory());
        let t = today(&st);
        assert_eq!(parse_day(&st, "heute"), Some(t));
        assert_eq!(parse_day(&st, "2026-11-30"), NaiveDate::from_ymd_opt(2026, 11, 30));
        assert_eq!(parse_day(&st, "30.11.2026"), NaiveDate::from_ymd_opt(2026, 11, 30));
        assert!(parse_day(&st, "quatsch").is_none());
        let a = parse_time(&st, "2026-11-30", false).unwrap();
        let b = parse_time(&st, "2026-11-30", true).unwrap();
        assert_eq!(b - a, DAY - 1);
        assert_eq!(parse_time(&st, "2026-11-30T08:00", false).unwrap() - a, 8 * 60 * MIN);
    }

    #[tokio::test]
    async fn fcm_client_for_the_app() {
        let (app, st) = app();
        let ida = Some("ida-secret");
        let (_, code) = call(&app, "POST", "/api/v1/pair-codes", ida, None).await;
        let (_, p) = call(&app, "POST", "/api/v1/device/pair", None, Some(json!({"code": code["code"], "name": "Pixel"}))).await;
        assert!(p["fcm"].is_null(), "noch keine google-services.json");
        let secret = p["secret"].as_str().unwrap().to_string();
        // Dienstkonto liegt schon (wie hochgeladen) – ein Upload nur der google-services.json darf es nicht löschen
        st.store.kv_set("fcm_account", &json!({"project_id": "ida", "private_key": "x", "client_email": "a@b"}).to_string());
        let gs = |proj: &str| json!({"project_info": {"project_id": proj, "project_number": "42"},
            "client": [{"client_info": {"mobilesdk_app_id": "1:42:android:ab", "android_client_info": {"package_name": "com.x.chats.info"}}, "api_key": [{"current_key": "AIza"}]}]});
        let (s, _) = call(&app, "PUT", "/api/v1/settings", ida, Some(json!({"fcm_client": gs("anderes")}))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "anderes Firebase-Projekt als das Dienstkonto");
        let (s, r) = call(&app, "PUT", "/api/v1/settings", ida, Some(json!({"fcm_client": gs("ida")}))).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        assert!(push::account(&st).is_some(), "Dienstkonto ist noch da");
        let (s, c) = call(&app, "GET", "/api/v1/device/config", Some(&secret), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!((c["fcm"]["app_id"].as_str(), c["fcm"]["sender_id"].as_str(), c["name"].as_str()), (Some("1:42:android:ab"), Some("42"), Some("Pixel")));
        let (s, _) = call(&app, "GET", "/api/v1/device/config", Some("falsch"), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (_, set) = call(&app, "GET", "/api/v1/settings", ida, None).await;
        assert_eq!(set["fcm_client"]["package"], "com.x.chats.info");
        call(&app, "PUT", "/api/v1/settings", ida, Some(json!({"fcm_client": null}))).await;
        let (_, c) = call(&app, "GET", "/api/v1/device/config", Some(&secret), None).await;
        assert!(c["fcm"].is_null());
        assert!(push::account(&st).is_some());
    }
}
