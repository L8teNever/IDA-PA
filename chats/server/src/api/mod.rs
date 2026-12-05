//! Schnittstelle der Chats-App: übersetzt die Beeper-Tools (MCP) für die Oberfläche (api.py).
//!
//! Routen: Python bindet die Router in fester Reihenfolge ein, und Starlette nimmt den ersten Treffer (ein voller Treffer von Pfad und
//! Methode gewinnt vor einem nur teilweisen, der zu 405 mit `Allow` führt). axum kann das nicht, darum bildet `route` genau das nach:
//! `routes_table.rs` hat alle Python-Routen in Reihenfolge, `dispatch` sucht darin. Noch nicht umgesetzte Routen (spätere Phasen)
//! stehen mit drin und antworten 501.
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::beeper::Rest;
use crate::config::Settings;
pub use crate::error::ApiResult;
use crate::error::{parse_body, ApiError};
use crate::mcp::Beeper;
use crate::state::Shared;
use cache::OMap;

pub mod cache;
pub mod link;
pub mod list;
pub mod media;
pub mod merges;
pub mod messages;
pub mod misc;
pub mod routes_table;
pub mod shape;

pub type BoxFut = Pin<Box<dyn Future<Output = ApiResult<Response>> + Send>>;
pub type Handler = fn(Shared, Req) -> BoxFut;

/// Eine Anfrage, wie die Handler sie brauchen: Pfadteile, Abfrage, Kopfzeilen, Körper.
pub struct Req {
    pub method: Method,
    pub params: HashMap<String, String>,
    pub query: Vec<(String, String)>,
    pub headers: HeaderMap,
    pub body: axum::body::Bytes,
}

impl Req {
    pub fn p(&self, k: &str) -> &str {
        self.params.get(k).map_or("", String::as_str)
    }

    /// Abfrageparameter (FastAPI: bei Doppelten gewinnt der letzte).
    pub fn q(&self, k: &str) -> Option<&str> {
        self.query.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }

    pub fn qs(&self, k: &str) -> String {
        self.q(k).unwrap_or("").to_string()
    }

    /// Pflichtparameter: fehlt er, 422 wie FastAPI.
    pub fn req_q(&self, k: &str) -> ApiResult<String> {
        self.q(k)
            .map(String::from)
            .ok_or_else(|| ApiError::validation(vec![json!({"type": "missing", "loc": ["query", k], "msg": "Field required", "input": null})]))
    }

    /// `x: bool = False` (pydantic: 1/true/on/yes/t/y und 0/false/off/no/f/n)
    pub fn qbool(&self, k: &str) -> ApiResult<bool> {
        match self.q(k) {
            None => Ok(false),
            Some(v) => match v.trim().to_lowercase().as_str() {
                "1" | "true" | "on" | "yes" | "t" | "y" => Ok(true),
                "0" | "false" | "off" | "no" | "f" | "n" => Ok(false),
                _ => Err(ApiError::validation(vec![
                    json!({"type": "bool_parsing", "loc": ["query", k], "msg": "Input should be a valid boolean, unable to interpret input", "input": v}),
                ])),
            },
        }
    }

    pub fn json<T: DeserializeOwned>(&self) -> ApiResult<T> {
        parse_body(&self.body)
    }

    /// Der Körper als JSON-Wert (für Fehlermeldungen, die den gesendeten Wert zeigen); fehlt er oder ist kaputt, `Null`.
    pub fn raw(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    pub fn header(&self, k: &str) -> &str {
        self.headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
}

/// JSON-Antwort wie FastAPI (`application/json`, kompakt, UTF-8).
pub fn json_resp(v: &Value) -> Response {
    let body = serde_json::to_vec(v).unwrap_or_else(|_| b"null".to_vec());
    let mut r = Response::new(Body::from(body));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

/// Antwort mit Typ, Kopfzeilen und Körper (`Response(data, media_type=…, headers=…)`).
pub fn bytes_resp(status: u16, ctype: Option<&str>, headers: &[(&str, String)], body: Vec<u8>) -> Response {
    let mut r = Response::new(Body::from(body));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    if let Some(c) = ctype {
        // Starlette hängt bei text/* „; charset=utf-8“ an
        let c = if c.starts_with("text/") && !c.contains("charset") { format!("{c}; charset=utf-8") } else { c.to_string() };
        if let Ok(v) = HeaderValue::from_str(&c) {
            r.headers_mut().insert(header::CONTENT_TYPE, v);
        }
    }
    for (k, v) in headers {
        if let (Ok(k), Ok(v)) = (header::HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
            r.headers_mut().insert(k, v);
        }
    }
    r
}

/// Ein blockierender Datenbankaufruf (Store ist synchron) auf dem Blocking-Pool.
pub async fn db<T: Send + 'static>(st: &Shared, f: impl FnOnce(&crate::store::Store) -> T + Send + 'static) -> T {
    let store = st.store.clone();
    match tokio::task::spawn_blocking(move || f(&store)).await {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

/// `check_ids`
pub fn check_ids(ids: &[&str]) -> ApiResult<()> {
    for i in ids {
        if !valid_id(i) {
            return Err(ApiError::new(400, "Ungültige ID"));
        }
    }
    Ok(())
}

/// `^[\w!:.@=+$-]{1,300}$` (Python: `$` passt auch vor einem abschließenden Zeilenumbruch)
pub fn valid_id(i: &str) -> bool {
    crate::util::word_run(i, "!:.@=+$-", 1, 300)
}

/// Daten mit Medientyp im Speicher.
pub type Bytes = (Arc<Vec<u8>>, String);

/// Alles, was Python als Modul-Variable des Moduls api hält (Zwischenspeicher mit den gleichen Fristen und Obergrenzen).
#[derive(Default)]
pub struct Caches {
    /// `_search_cache`: Suchbegriff → (Zeit, Chats, nächster Cursor); nur Suchen, die normale Liste bleibt frisch
    pub search: HashMap<String, (f64, Vec<Value>, Option<String>)>,
    pub alive: HashMap<String, (f64, bool)>,
    /// `_chats_cache`: die neuesten 200 Chats aus der REST-API, 5 s
    pub chats: Option<(f64, Vec<Value>)>,
    pub nets: HashMap<String, (f64, String)>,
    pub subs: HashMap<String, (String, Option<Vec<Value>>)>,
    pub last: HashMap<String, (String, Option<Value>)>,
    pub kinds: HashMap<(String, String), Value>,
    pub snap: HashMap<String, (String, Value)>,
    /// `_gone`: Chat → hier gelöschte Nachrichten-IDs
    pub gone: HashMap<String, HashSet<String>>,
    pub gone_fix: HashMap<(String, String), Option<Value>>,
    pub older: HashMap<(String, String), (f64, Value)>,
    pub caps: HashMap<String, (f64, Option<Value>)>,
    pub ro: Option<HashMap<String, String>>,
    pub ro_title: HashMap<String, String>,
    pub info: OMap<String, (f64, Value)>,
    pub avatars: OMap<String, Option<Bytes>>,
    pub media: OMap<String, (Arc<Vec<u8>>, String)>,
    pub media_size: usize,
    pub media_hash: OMap<String, String>,
    pub og: HashMap<String, (f64, Value)>,
    pub ogimg: HashMap<String, (f64, Arc<Vec<u8>>, String)>,
    pub not_merged: HashSet<String>,
    /// `_read_hold`: Chat → (at, läuft ab, Snaps mitgelesen)
    pub read_hold: HashMap<String, (String, f64, bool)>,
    pub pins: Option<(f64, Vec<Value>)>,
    pub communities: Option<(f64, Vec<Value>)>,
    /// `_snap_saving`: Snaps, die gerade im Hintergrund gesichert werden
    pub snap_saving: HashSet<String>,
}

pub struct Api {
    /// MCP-Sitzung zu Beeper (`api.beeper()`)
    pub beeper: Beeper,
    pub rest: Rest,
    /// `_nets_sem`, `_snap_sem`, `_media_gate`: Beeper nicht überrennen
    pub nets_sem: Semaphore,
    pub snap_sem: Semaphore,
    pub media_gate: Semaphore,
    c: Mutex<Caches>,
    /// `_media_locks`: dieselbe Datei nur einmal holen, verschiedene parallel
    pub media_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Link-Vorschau: eigene Anfragen ohne automatische Weiterleitung (jede Station wird geprüft)
    pub web: reqwest::Client,
    pub comm_lock: tokio::sync::Mutex<()>,
    /// läuft schon ein Hintergrund-Neuaufbau der Communities?
    pub comm_busy: AtomicBool,
    /// `RANGE_CHUNK`: so viel wird bei „ab hier bis Ende“ höchstens geschickt (2 MB; Tests stellen es kleiner)
    range_chunk: std::sync::atomic::AtomicUsize,
}

impl Api {
    pub fn new(s: &Settings) -> Self {
        Self {
            beeper: Beeper::new(&s.beeper_mcp_url, &s.beeper_mcp_token),
            rest: Rest::new(s),
            nets_sem: Semaphore::new(6),
            snap_sem: Semaphore::new(6),
            media_gate: Semaphore::new(6),
            c: Mutex::new(Caches::default()),
            media_locks: Mutex::new(HashMap::new()),
            web: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(8))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(link::UA)
                .default_headers({
                    let mut h = HeaderMap::new();
                    h.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("de,en;q=0.8"));
                    h
                })
                .build()
                .unwrap_or_default(),
            comm_lock: tokio::sync::Mutex::new(()),
            comm_busy: AtomicBool::new(false),
            range_chunk: std::sync::atomic::AtomicUsize::new(media::RANGE_CHUNK),
        }
    }

    pub fn range_chunk(&self) -> usize {
        self.range_chunk.load(Ordering::Relaxed)
    }

    pub fn set_range_chunk(&self, n: usize) {
        self.range_chunk.store(n, Ordering::Relaxed);
    }

    /// Zwischenspeicher sperren (nie über `.await` halten).
    pub fn c(&self) -> MutexGuard<'_, Caches> {
        self.c.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// ---------------- Routen ----------------
fn segments(path: &str) -> Vec<&str> {
    path.trim_start_matches('/').split('/').collect()
}

/// Passt ein Muster (`/api/v1/chats/{chat_id}/messages`, auch `untis:{key}`) auf den Pfad? Parameter sind `[^/]+`.
fn match_pattern(pattern: &str, path: &str) -> Option<HashMap<String, String>> {
    let (ps, xs) = (segments(pattern), segments(path));
    if ps.len() != xs.len() {
        return None;
    }
    let mut out = HashMap::new();
    for (p, x) in ps.iter().zip(&xs) {
        match p.find('{') {
            None if p == x => {}
            None => return None,
            Some(i) => {
                let name = p[i + 1..].trim_end_matches('}');
                let rest = x.strip_prefix(&p[..i])?;
                if rest.is_empty() {
                    return None;
                }
                out.insert(name.to_string(), rest.to_string());
            }
        }
    }
    Some(out)
}

/// Zuordnung (Modul, Funktion) → Handler der Phase 2a. Alles andere antwortet 501 (siehe `docs/CHATS-RUST-ROUTEN.md`).
fn handler(module: &str, name: &str) -> Option<Handler> {
    macro_rules! h {
        ($f:path) => {
            Some((|s: Shared, r: Req| -> BoxFut { Box::pin($f(s, r)) }) as Handler)
        };
    }
    match (module, name) {
        ("communities", "list_communities") => h!(crate::communities::list_communities),
        ("api", "health") => h!(misc::health),
        ("api", "chats_alive") => h!(list::chats_alive),
        ("api", "chats") => h!(list::chats),
        ("api", "messages") => h!(messages::messages),
        ("api", "message_pins") => h!(messages::message_pins),
        ("api", "search_chat") => h!(messages::search_chat),
        ("api", "bookmark_list") => h!(messages::bookmark_list),
        ("api", "chat_bookmarks") => h!(messages::chat_bookmarks),
        ("api", "bookmark_save") => h!(messages::bookmark_save),
        ("api", "bookmark_delete") => h!(messages::bookmark_delete),
        ("api", "merges") => h!(merges::merges),
        ("api", "merge_settings") => h!(merges::merge_settings),
        ("api", "merge") => h!(merges::merge),
        ("api", "unmerge") => h!(merges::unmerge),
        ("api", "dead_merges") => h!(merges::dead_merges),
        ("api", "replace_dead_merges") => h!(merges::replace_dead_merges),
        ("api", "ui_get") => h!(misc::ui_get),
        ("api", "ui_put") => h!(misc::ui_put),
        ("api", "bg_image_put") => h!(misc::bg_image_put),
        ("api", "bg_image_get") => h!(misc::bg_image_get),
        ("api", "media") => h!(media::media),
        ("api", "ig_video") => h!(media::ig_video),
        ("api", "image") => h!(media::image),
        ("api", "pins") => h!(list::pins),
        ("api", "client_log") => h!(misc::client_log),
        ("api", "draft_list") => h!(misc::draft_list),
        ("api", "draft_save") => h!(misc::draft_save),
        ("api", "sticker_list") => h!(media::sticker_list),
        ("api", "sticker_add") => h!(media::sticker_add),
        ("api", "sticker_check") => h!(media::sticker_check),
        ("api", "sticker_file") => h!(media::sticker_file),
        ("api", "sticker_del") => h!(media::sticker_del),
        ("api", "about") => h!(misc::about),
        ("api", "avatar") => h!(media::avatar),
        ("api", "own_avatars") => h!(media::own_avatars),
        ("api", "put_own_avatar") => h!(media::put_own_avatar),
        ("api", "delete_own_avatar") => h!(media::delete_own_avatar),
        ("api", "stream") => h!(misc::stream),
        ("api", "link_preview") => h!(link::link_preview),
        ("api", "link_img") => h!(link::link_img),
        ("org", "get_org") => h!(crate::org::get_org),
        ("org", "get_names") => h!(crate::org::get_names),
        ("org", "put_chat_name") => h!(crate::org::put_chat_name),
        ("org", "put_chat_vis") => h!(crate::org::put_chat_vis),
        ("org", "put_net_vis") => h!(crate::org::put_net_vis),
        ("org", "add_label") => h!(crate::org::add_label),
        ("org", "rename_label") => h!(crate::org::rename_label),
        ("org", "del_label") => h!(crate::org::del_label),
        ("org", "label_chat") => h!(crate::org::label_chat),
        ("org", "merge_suggestions") => h!(crate::org::merge_suggestions),
        ("org", "dismiss_suggestion") => h!(crate::org::dismiss_suggestion),
        _ => None,
    }
}

/// In welcher Phase die Route umgesetzt wird (für die 501-Antwort der noch fehlenden).
fn phase_of(module: &str, name: &str) -> &'static str {
    match module {
        "ida" | "untis" | "keep" => "Phase 3",
        "igstories" | "whatsapp" | "birthdays" => "Phase 5",
        "stats" | "schedule" | "stt" | "smartcopy" | "mailcodes" | "push" | "export" => "Phase 4",
        _ => {
            let _ = name;
            "Phase 2b"
        }
    }
}

pub enum Routed {
    /// ein Handler und die Pfadparameter
    Hit(&'static str, &'static str, HashMap<String, String>),
    /// Pfad passt, Methode nicht: erlaubte Methode des ersten Teiltreffers
    Wrong(&'static str),
    None,
}

/// Starlette: der erste volle Treffer gewinnt; gibt es nur Teiltreffer, zählt der erste (405 mit dessen Methode).
pub fn route(method: &Method, path: &str) -> Routed {
    let mut partial: Option<&'static str> = None;
    for (module, m, pattern, name) in routes_table::ROUTES {
        if let Some(params) = match_pattern(pattern, path) {
            if m == &method.as_str() {
                return Routed::Hit(module, name, params);
            }
            partial.get_or_insert(m);
        }
    }
    // Die Oberfläche (`/{path:path}`, nur GET, kommt in Python nach allen Routern) trifft jeden GET voll: ein GET, der nur eine andere Methode
    // trifft (z. B. GET /merges/abc), endet dort mit 404 statt mit 405
    if method == Method::GET {
        return Routed::None;
    }
    partial.map_or(Routed::None, Routed::Wrong)
}

/// Eine Anfrage unter `/api/v1/…` bearbeiten, für die `route` einen Treffer oder einen Teiltreffer gefunden hat.
pub async fn dispatch(st: Shared, req: axum::extract::Request, path: &str) -> Response {
    let method = req.method().clone();
    let (module, name, params) = match route(&method, path) {
        Routed::Hit(m, n, p) => (m, n, p),
        Routed::Wrong(allow) => return ApiError::method_not_allowed(allow).into_response(),
        Routed::None => return ApiError::new(404, "Nicht gefunden").into_response(),
    };
    let query: Vec<(String, String)> = req.uri().query().map(|q| form_urlencoded::parse(q.as_bytes()).into_owned().collect()).unwrap_or_default();
    let headers = req.headers().clone();
    let body = match axum::body::to_bytes(req.into_body(), 256 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return ApiError::new(413, "Anfrage zu groß").into_response(),
    };
    let r = Req { method, params, query, headers, body };
    let res = match handler(module, name) {
        Some(h) => h(st, r).await,
        None => Err(ApiError::new(501, format!("Noch nicht umgesetzt ({}: {module}.{name})", phase_of(module, name)))),
    };
    res.unwrap_or_else(IntoResponse::into_response)
}

/// Alle Zeitangaben der Zwischenspeicher kommen von der injizierbaren Uhr.
pub fn now(st: &Shared) -> f64 {
    st.clock.now()
}

/// Eine hochgeladene Datei aus einer `multipart/form-data`-Anfrage (FastAPI `UploadFile`).
pub struct UploadedFile {
    pub data: Vec<u8>,
    pub content_type: Option<String>,
    pub filename: Option<String>,
}

/// Das Formularfeld `field` als Datei lesen; fehlt es, 422 wie FastAPI („Field required“ am Körper).
pub async fn multipart_file(r: &Req, field: &str) -> ApiResult<UploadedFile> {
    let missing = || ApiError::validation(vec![json!({"type": "missing", "loc": ["body", field], "msg": "Field required", "input": null})]);
    let ct = r.header("content-type");
    let boundary = multer::parse_boundary(ct).map_err(|_| missing())?;
    let body = r.body.clone();
    let mut mp = multer::Multipart::new(futures_util::stream::once(async move { Ok::<_, std::convert::Infallible>(body) }), boundary);
    while let Some(f) = mp.next_field().await.map_err(|_| missing())? {
        if f.name() == Some(field) {
            let content_type = f.content_type().map(|m| m.to_string());
            let filename = f.file_name().map(String::from);
            let data = f.bytes().await.map_err(|_| missing())?.to_vec();
            return Ok(UploadedFile { data, content_type, filename });
        }
    }
    Err(missing())
}
