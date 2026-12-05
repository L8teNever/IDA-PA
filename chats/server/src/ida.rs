//! Chat „Ida“ (Umbau von `chats/app/ida.py`): ein eigener Chat in der Liste, in dem du direkt mit Ida (dem Haupt-Agenten von IDA)
//! schreibst. Dahinter steckt ein normaler IDA-Chat (beim ersten Senden angelegt, ID in `kv` unter `ida_chat`). Dazu kommen Idas
//! Benachrichtigungen an dich (IDA-Postfach) – sie stehen im selben Verlauf und melden sich am Handy wie eine Chat-Nachricht.
//! „An Ida schicken“ schickt ihr eine Nachricht mit dem Chat und den Nachrichten davor als Kontext.
//!
//! Die Routen stehen in der Tabelle vor denen von api.py: `/chats/ida/…` landet hier.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::response::Response;
use futures_util::StreamExt;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::api::{bytes_resp, db, json_resp, multipart_file, multipart_form, Req};
use crate::error::{ApiError, ApiResult};
use crate::hooks;
use crate::state::Shared;
use crate::util::{head_chars, py_int, py_str, py_strip, truthy};

pub const IDA: &str = "ida";
pub const PREFIX: &str = "ida:";

pub const CHAT_HINT: &str = "\n\n[Hinweis für dich: Falls dir zu genannten Personen, Gruppen, Lehrkräften oder Themen Kontext fehlt, \
schau selbstständig in deinem Gedächtnis (memory_search) und im Wiki (wiki_search, wiki_read) nach, ohne zu fragen. \
Speichere neue wichtige Erkenntnisse über Personen, Pläne oder Vorlieben im Gedächtnis (memory_save) bzw. Wiki (wiki_memory_save). \
Wenn es um einen Termin oder eine Verabredung geht, prüfe den Kalender (calendar_events / calendar_conflicts) und trage ihn ein oder frag kurz nach. \
Wenn du Simon eine Rückfrage stellst oder eine Auswahl anbietest, hänge ganz am Ende deiner Antwort \
[OPTIONEN: Ja, eintragen | Nein] (oder passende kurze Knöpfe, getrennt durch |) an, damit er direkt tippen kann.]";

/// Zustand des Moduls (`_c`, `_agent`, `_running` in Python).
pub struct Ida {
    client: reqwest::Client,
    /// ohne Gesamtzeitlimit: die Antwort von `/api/v1/chat` läuft so lange, wie Ida schreibt (httpx: `read=None`)
    stream: reqwest::Client,
    agent: Mutex<(f64, Option<Value>)>,
    /// läuft gerade eine Antwort? (seit wann)
    running: Mutex<HashMap<String, f64>>,
}

impl Default for Ida {
    fn default() -> Self {
        Self {
            client: reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default(),
            stream: reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).build().unwrap_or_default(),
            agent: Mutex::new((0.0, None)),
            running: Mutex::new(HashMap::new()),
        }
    }
}

impl Ida {
    fn is_running(&self) -> bool {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).contains_key(IDA)
    }
    fn set_running(&self, at: Option<f64>) {
        let mut g = self.running.lock().unwrap_or_else(|e| e.into_inner());
        match at {
            Some(t) => {
                g.insert(IDA.into(), t);
            }
            None => {
                g.remove(IDA);
            }
        }
    }
    /// Für Tests: gemerkten Agenten vergessen (`ida._agent.update(t=0.0, v=None)`).
    pub fn forget_agent(&self) {
        *self.agent.lock().unwrap_or_else(|e| e.into_inner()) = (0.0, None);
    }
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("gültiges Muster"))
}

pub fn enabled(st: &Shared) -> bool {
    !py_strip(&st.settings.ida_url).is_empty()
}

fn base(st: &Shared) -> String {
    st.settings.ida_url.trim_end_matches('/').to_string()
}

/// Name der httpx-Ausnahme, die Python in „Ida nicht erreichbar: …“ schreibt.
fn err_name(e: &reqwest::Error) -> &'static str {
    if e.is_builder() {
        "UnsupportedProtocol"
    } else if e.is_connect() {
        if e.is_timeout() {
            "ConnectTimeout"
        } else {
            "ConnectError"
        }
    } else if e.is_timeout() {
        "ReadTimeout"
    } else if e.is_body() || e.is_decode() {
        "ReadError"
    } else {
        "RemoteProtocolError"
    }
}

/// Adresse bei IDA. Ohne `IDA_URL` hat der httpx-Client keine Basis: die Anfrage scheitert wie in Python an der fehlenden Protokollangabe.
fn url(st: &Shared, path: &str) -> String {
    let b = base(st);
    if b.is_empty() {
        // ein ungültiger Ort → `is_builder()` → „UnsupportedProtocol“
        return format!("ida-ohne-adresse{path}");
    }
    format!("{b}{path}")
}

fn unreachable_err(e: &reqwest::Error) -> ApiError {
    ApiError::new(502, format!("Ida nicht erreichbar: {}", err_name(e)))
}

/// `ida(method, path, **kw)`: Anfrage an IDA, JSON zurück; Fehler wie in Python.
async fn call(st: &Shared, method: reqwest::Method, path: &str, query: &[(&str, String)]) -> ApiResult<Value> {
    if !enabled(st) {
        return Err(hooks::ida_off());
    }
    let r = st.ida.client.request(method, url(st, path)).query(query).send().await.map_err(|e| unreachable_err(&e))?;
    let code = r.status().as_u16();
    let text = r.text().await.map_err(|e| unreachable_err(&e))?;
    if code >= 400 {
        return Err(ApiError::new(if code >= 500 { 502 } else { code }, format!("Ida: {}", head_chars(&text, 200))));
    }
    serde_json::from_str(&text).map_err(ApiError::internal)
}

/// Der Haupt-Agent (Name, Bild) – 5 Minuten gemerkt.
pub async fn agent(st: &Shared) -> ApiResult<Value> {
    let now = st.clock.now();
    {
        let g = st.ida.agent.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = &g.1 {
            if now - g.0 < 300.0 {
                return Ok(v.clone());
            }
        }
    }
    let rows = call(st, reqwest::Method::GET, "/api/v1/agents", &[]).await?;
    let a = rows.as_array().and_then(|rs| rs.iter().find(|x| x.get("is_main").is_some_and(truthy)).or_else(|| rs.first())).cloned();
    let Some(a) = a.filter(truthy) else {
        return Err(ApiError::new(502, "Ida: kein Agent gefunden"));
    };
    *st.ida.agent.lock().unwrap_or_else(|e| e.into_inner()) = (now, Some(a.clone()));
    Ok(a)
}

fn agent_name(a: &Value) -> String {
    a.get("name").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "Ida".into())
}

async fn kv(st: &Shared, k: &'static str) -> ApiResult<String> {
    Ok(db(st, move |s| s.kv_get(k)).await?)
}

async fn kv_set(st: &Shared, k: &'static str, v: String) -> ApiResult<()> {
    Ok(db(st, move |s| s.kv_set(k, &v)).await?)
}

pub async fn chat_id(st: &Shared) -> ApiResult<String> {
    kv(st, "ida_chat").await
}

async fn custom_avatar(st: &Shared) -> ApiResult<Option<(Vec<u8>, String)>> {
    use base64::Engine;
    let raw = kv(st, "ida_avatar").await?;
    if raw.is_empty() {
        return Ok(None);
    }
    let Ok(d) = serde_json::from_str::<Value>(&raw) else { return Ok(None) };
    let Some(data) = d.get("data").and_then(Value::as_str) else { return Ok(None) };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else { return Ok(None) };
    let mime = d.get("mime").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "image/png".into());
    Ok(Some((bytes, mime)))
}

// ---------------- Text: Idas Markdown wird lesbarer Klartext (die App zeigt keine Formatierung) ----------------
pub fn plain(t: &str) -> String {
    static R: [OnceLock<Regex>; 7] = [const { OnceLock::new() }; 7];
    let t = re(&R[0], r"```[a-z]*\n?").replace_all(t, "");
    let t = re(&R[1], r"(?m)^#{1,6}\s+").replace_all(&t, "");
    let t = re(&R[2], r"\*\*(.+?)\*\*|__(.+?)__").replace_all(&t, |c: &regex::Captures| c.get(1).or(c.get(2)).map_or("", |m| m.as_str()).to_string());
    let t = re(&R[3], r"`([^`\n]+)`").replace_all(&t, "$1");
    let t = re(&R[4], r"\[([^\]\n]+)\]\((https?://[^)\s]+)\)").replace_all(
        &t,
        |c: &regex::Captures| {
            if c[1] == c[2] {
                c[2].to_string()
            } else {
                format!("{} ({})", &c[1], &c[2])
            }
        },
    );
    let t = re(&R[5], r"(?m)^(\s*)[-*]\s+").replace_all(&t, "${1}• ");
    py_strip(&re(&R[6], r"\n{3,}").replace_all(&t, "\n\n")).to_string()
}

fn clean_user_text(t: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let mut t = py_strip(t).to_string();
    let hint = py_strip(CHAT_HINT);
    if t.contains(hint) {
        t = py_strip(&t.replace(CHAT_HINT, "").replace(hint, "")).to_string();
    }
    t = py_strip(&re(&R, r"\n*\[Hinweis für dich:[\s\S]*$").replace(&t, "")).to_string();
    const CTX: &str = "\n\n— Kontext für dich —";
    if t.starts_with("↪ Aus dem Chat ") && t.contains(CTX) {
        t = py_strip(t.split(CTX).next().unwrap_or("")).to_string();
    }
    t
}

fn opt_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"(?i)\[(?:OPTIONEN|BUTTONS|AUSWAHL)\s*:\s*([^\]]+)\]")
}

pub fn extract_options(t: &str) -> (String, Vec<String>) {
    let mut opts: Vec<String> = vec![];
    for m in opt_re().captures_iter(t) {
        for part in m[1].split('|') {
            let p = py_strip(part).trim_matches(|c| matches!(c, '„' | '“' | '"' | '\''));
            let p = head_chars(p, 60).to_string();
            if !p.is_empty() && !opts.contains(&p) {
                opts.push(p);
            }
        }
    }
    let cleaned = py_strip(&opt_re().replace_all(t, "")).to_string();
    if opts.is_empty() && cleaned.ends_with('?') {
        let last_line = cleaned.rsplit('\n').next().unwrap_or("").to_lowercase();
        const WORDS: [&str; 9] = ["soll ich", "möchtest du", "willst du", "eintragen", "anlegen", "speichern", "einrichten", "bestätigen", "passen"];
        if WORDS.iter().any(|w| last_line.contains(w)) {
            opts = vec!["Ja".into(), "Nein".into()];
        }
    }
    opts.truncate(4);
    (cleaned, opts)
}

fn file_id_ok(fid: &str) -> bool {
    (4..=64).contains(&fid.len()) && fid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn file_entry(f: &Value) -> Option<Value> {
    let fid = f.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
    if !file_id_ok(&fid) {
        return None;
    }
    let name = head_chars(&f.get("name").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "Datei".into()), 200).to_string();
    let mime = f
        .get("mime")
        .filter(|v| truthy(v))
        .map(py_str)
        .or_else(|| crate::util::guess_type(&name).map(String::from))
        .unwrap_or_else(|| "application/octet-stream".into());
    let kind = if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("video/") {
        "video"
    } else if mime.starts_with("audio/") {
        "audio"
    } else {
        "file"
    };
    let size = f.get("size").filter(|v| truthy(v)).and_then(py_int).unwrap_or(0);
    Some(json!({"src": format!("{PREFIX}{fid}"), "kind": kind, "mime": mime, "name": name, "size": size as i64,
                "duration": 0, "w": null, "h": null, "transcript": "", "sticker": false, "gif": mime == "image/gif", "poster": ""}))
}

const REF_KEYS: [&str; 11] = ["chat", "ansicht", "nachricht", "name", "von", "app", "zeit", "text", "titel", "anhang", "geloescht"];

/// Nachrichten, auf die Ida mit chats_zeigen verweist (aus den Werkzeug-Teilen ihrer Antwort) – die Seite zeichnet sie als Zitat-Karten.
pub fn chat_refs(parts: Option<&Value>) -> Vec<Value> {
    let mut out = vec![];
    for p in parts.and_then(Value::as_array).into_iter().flatten() {
        let Some(o) = p.as_object() else { continue };
        let name = o.get("name").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        if !name.ends_with("chats_zeigen") || o.get("error").is_some_and(truthy) || !o.get("out").is_some_and(truthy) {
            continue;
        }
        let Some(Ok(d)) = o.get("out").and_then(Value::as_str).map(serde_json::from_str::<Value>) else { continue };
        let Some(r) = d.as_object().and_then(|d| d.get("verweis")).and_then(Value::as_object) else { continue };
        if !(r.get("chat").is_some_and(truthy) && r.get("nachricht").is_some_and(truthy)) {
            continue;
        }
        let mut m = Map::new();
        for k in REF_KEYS {
            match r.get(k) {
                None | Some(Value::Null) => {}
                Some(Value::String(s)) if s.is_empty() => {}
                Some(Value::String(s)) => {
                    m.insert(k.into(), json!(head_chars(s, 600)));
                }
                Some(v) => {
                    m.insert(k.into(), json!(truthy(v)));
                }
            }
        }
        out.push(Value::Object(m));
    }
    out.truncate(10);
    out
}

/// Gleiche Form wie `api.message()`, damit die Seite Ida-Nachrichten wie alle anderen zeichnet.
fn msg(mid: &str, at: &str, text: &str, mine: bool, sender: &str, extra: Vec<(&str, Value)>) -> Value {
    let mut m = json!({"id": mid, "at": at, "mine": mine, "sender": sender, "sender_id": if mine { "" } else { IDA }, "type": "TEXT", "text": text,
        "deleted": false, "edited": false, "reply_to": null, "reactions": [], "mentions": [], "at_me": false, "files": [], "links": [], "read_by": []});
    let o = m.as_object_mut().expect("Objekt");
    for (k, v) in extra {
        o.insert(k.into(), v);
    }
    m
}

/// IDA liefert Zeiten teils ohne Zone (UTC) – für die Sortierung neben den Meldungen einheitlich mit Z.
pub fn z(iso: Option<&Value>) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let mut s = iso.filter(|v| truthy(v)).map(py_str).unwrap_or_default();
    if let Some(x) = s.strip_suffix("+00:00") {
        s = format!("{x}Z");
    }
    if s.is_empty() || s.ends_with('Z') || re(&R, r"[+-]\d\d:\d\d$").is_match(&s) {
        s
    } else {
        s + "Z"
    }
}

fn gs(m: &Value, k: &str) -> String {
    m.get(k).filter(|v| truthy(v)).map(py_str).unwrap_or_default()
}

/// (Nachrichten des IDA-Chats, läuft gerade eine Antwort?)
pub async fn history(st: &Shared) -> ApiResult<(Vec<Value>, bool)> {
    let cid = chat_id(st).await?;
    if cid.is_empty() {
        return Ok((vec![], false));
    }
    let d = match call(st, reqwest::Method::GET, &format!("/api/v1/chats/{cid}"), &[]).await {
        Ok(d) => d,
        Err(e) if e.status.as_u16() == 404 => {
            kv_set(st, "ida_chat", String::new()).await?; // in IDA gelöscht: beim nächsten Senden neu anlegen
            return Ok((vec![], false));
        }
        Err(e) => return Err(e),
    };
    let name = agent_name(&agent(st).await?);
    let mut out = vec![];
    let mut last_kind = "chat";
    let all = d.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    for m in &all[all.len().saturating_sub(150)..] {
        let role = gs(m, "role");
        if role != "user" && role != "assistant" {
            continue;
        }
        let mine = role == "user";
        let raw_files =
            m.get("meta").and_then(Value::as_object).and_then(|x| x.get("files")).filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
        let files: Vec<Value> = raw_files.iter().filter(|f| f.is_object()).filter_map(file_entry).collect();
        let raw_text = py_strip(&gs(m, "text")).to_string();
        let refs = if mine { vec![] } else { chat_refs(m.get("parts")) };
        if raw_text.is_empty() && files.is_empty() && refs.is_empty() {
            continue;
        }
        let (text, opts, kind) = if mine {
            let text = clean_user_text(&raw_text);
            let kind = if text.starts_with("↪ Aus dem Chat ") { "forward" } else { "chat" };
            last_kind = kind;
            (text, vec![], kind)
        } else {
            let (t, o) = extract_options(&plain(&raw_text));
            (t, o, last_kind)
        };
        let mid = format!("c{}", m.get("id").map(py_str).unwrap_or_default());
        let typ = if files.is_empty() { "TEXT" } else { "MEDIA" };
        let mut extra = vec![("ida_kind", json!(kind)), ("files", json!(files)), ("type", json!(typ))];
        if !opts.is_empty() {
            extra.push(("options", json!(opts)));
        }
        if !refs.is_empty() {
            extra.push(("refs", json!(refs)));
        }
        out.push(msg(&mid, &z(m.get("at")), &text, mine, if mine { "" } else { &name }, extra));
    }
    Ok((out, d.get("running").is_some_and(truthy)))
}

/// Benachrichtigungen an dich aus dem IDA-Postfach (neueste zuerst) und wie viele davon ungelesen sind.
pub async fn notices(st: &Shared, limit: u32) -> ApiResult<(Vec<Value>, i64)> {
    let d = call(st, reqwest::Method::GET, "/api/v1/messages/inbox", &[("limit", limit.to_string())]).await?;
    let items =
        d.get("items").filter(|v| truthy(v)).and_then(Value::as_array).map(|a| a.iter().filter(|x| x.is_object()).cloned().collect()).unwrap_or_default();
    let unread = d.get("unread").filter(|v| truthy(v)).and_then(py_int).unwrap_or(0) as i64;
    Ok((items, unread))
}

pub fn notice_msg(n: &Value) -> Value {
    let title = py_strip(&gs(n, "title")).to_string();
    let raw = plain(&gs(n, "text"));
    let src = if !title.is_empty() && !raw.contains(&title) { format!("{title}\n{raw}") } else { raw };
    let (text, opts) = extract_options(&src);
    let from = n.get("from_name").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "Ida".into());
    let mut extra = vec![("notice", json!(true)), ("ida_kind", json!("notice"))];
    if !opts.is_empty() {
        extra.push(("options", json!(opts)));
    }
    msg(&format!("n{}", n.get("id").map(py_str).unwrap_or_default()), &z(n.get("at")), &text, false, &from, extra)
}

fn at_of(m: &Value) -> &str {
    m.get("at").and_then(Value::as_str).unwrap_or("")
}

fn sort_at(v: &mut [Value]) {
    v.sort_by(|a, b| at_of(a).cmp(at_of(b)));
}

/// Die Zeile für die Chat-Liste.
pub async fn row(st: &Shared) -> ApiResult<Value> {
    let a = agent(st).await?;
    let (msgs, running) = history(st).await?;
    let (ns, unread_n) = notices(st, 20).await?;
    let mut all: Vec<Value> = msgs.iter().cloned().chain(ns.iter().map(notice_msg)).collect();
    sort_at(&mut all);
    let seen = kv(st, "ida_seen").await?;
    let unread = unread_n + msgs.iter().filter(|m| m["mine"] != json!(true) && at_of(m) > seen.as_str()).count() as i64;
    let last = all.last();
    let last_txt = last.map_or(String::new(), |l| {
        let t = gs(l, "text");
        if !t.is_empty() {
            t
        } else {
            l.get("files").and_then(Value::as_array).and_then(|f| f.first()).map(|f| format!("📎 {}", gs(f, "name"))).unwrap_or_default()
        }
    });
    static WS: OnceLock<Regex> = OnceLock::new();
    let muted = db(st, |s| s.muted(IDA)).await?;
    Ok(json!({"id": IDA, "title": agent_name(&a), "network": "ida", "type": "single", "ida": true, "unread": unread, "running": running,
        "at": last.map_or("", at_of), "muted": muted,
        "last": last.map(|l| json!({"text": head_chars(&re(&WS, r"\s+").replace_all(&last_txt, " "), 140), "mine": l["mine"], "sender": "", "at": l["at"]}))}))
}

/// `resolve_local_pin("ida")` aus api.py: die angepinnte Zeile (ohne IDA: keine; IDA meldet einen Fehler: eine leere Zeile).
pub async fn local_pin(st: &Shared) -> Option<Value> {
    if !enabled(st) {
        return None;
    }
    match row(st).await {
        Ok(mut r) => {
            r["pinned"] = json!(true);
            Some(r)
        }
        Err(e) if !e.detail.is_null() => {
            let muted = db(st, |s| s.muted(IDA)).await.unwrap_or(false);
            Some(
                json!({"id": IDA, "title": "Ida", "network": "ida", "type": "single", "ida": true, "at": "", "unread": 0, "muted": muted, "pinned": true, "last": null}),
            )
        }
        Err(_) => None,
    }
}

pub async fn ida_row(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st) {
        return Ok(json_resp(&json!({"on": false})));
    }
    Ok(json_resp(&match row(&st).await {
        Ok(r) => json!({"on": true, "chat": r}),
        Err(e) if !e.detail.is_null() => json!({"on": true, "chat": null, "error": e.detail}),
        Err(e) => return Err(e),
    }))
}

pub async fn ida_messages(st: Shared, r: Req) -> ApiResult<Response> {
    let empty = json!({"items": [], "more": false, "oldest": null, "newest": null});
    if !r.qs("cursor").is_empty() {
        return Ok(json_resp(&empty)); // alles kommt auf einer Seite
    }
    let (msgs, running) = history(&st).await?;
    let (ns, _) = notices(&st, 60).await?;
    let mut items: Vec<Value> = msgs.into_iter().chain(ns.iter().map(notice_msg)).collect();
    sort_at(&mut items);
    if running || st.ida.is_running() {
        let at = items.last().map_or(String::new(), |m| at_of(m).to_string());
        let name = agent_name(&agent(&st).await?);
        items.push(msg("typing", &at, "Ida schreibt …", false, &name, vec![("typing", json!(true))]));
    }
    Ok(json_resp(&json!({"items": items, "more": false, "oldest": null, "newest": null})))
}

/// `ida_read`: gelesen merken, IDA-Postfach gelesen, Meldung am Handy weg, Liste live.
pub async fn read(st: &Shared) -> ApiResult<()> {
    let at = format!("{}.999999Z", chrono::DateTime::from_timestamp(st.clock.now() as i64, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S"));
    kv_set(st, "ida_seen", at).await?;
    if let Err(e) = call(st, reqwest::Method::POST, "/api/v1/messages/read-all", &[]).await {
        tracing::info!(target: "ida.chats", "Ida gelesen: {}", py_str(&e.detail));
    }
    let st2 = st.clone();
    tokio::spawn(async move { hooks::push_dismiss(&st2, IDA).await });
    st.bus.publish(&json!({"type": "chat", "id": IDA, "title": "Ida", "new": false, "unread": 0}));
    Ok(())
}

pub async fn ida_read(st: Shared, _r: Req) -> ApiResult<Response> {
    read(&st).await?;
    Ok(json_resp(&json!({"ok": true})))
}

async fn ida_link(st: &Shared) -> ApiResult<String> {
    let b = py_strip(&st.settings.ida_public_url).trim_end_matches('/').to_string();
    if b.is_empty() {
        return Ok(String::new());
    }
    let cid = chat_id(st).await?;
    Ok(if cid.is_empty() { b } else { format!("{b}/chats/{cid}") })
}

/// `ida_about()["chats"][0]` (auch für `/chats/ida/about` aus api.py)
pub async fn about_row(st: &Shared) -> ApiResult<Value> {
    let a = agent(st).await?;
    let about = a.get("description").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "Deine persönliche Assistentin in IDA".into());
    Ok(json!({"id": IDA, "title": agent_name(&a), "network": "ida", "group": false, "people": [], "about": about, "ida": true,
        "custom_avatar": custom_avatar(st).await?.is_some(), "ida_url": ida_link(st).await?}))
}

pub async fn ida_about(st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(json_resp(&json!({"chats": [about_row(&st).await?]})))
}

pub async fn ida_avatar(st: Shared, _r: Req) -> ApiResult<Response> {
    if let Some((data, mime)) = custom_avatar(&st).await? {
        return Ok(bytes_resp(200, Some(&mime), &[("cache-control", "private, no-cache".into()), ("x-content-type-options", "nosniff".into())], data));
    }
    if let Ok(a) = agent(&st).await {
        if a.get("avatar").is_some_and(truthy) {
            let id = a.get("id").map(py_str).unwrap_or_default();
            if let Ok(r) = st.ida.client.get(url(&st, &format!("/api/v1/agents/{id}/avatar"))).send().await {
                if r.status().as_u16() == 200 {
                    let ct = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("image/png").to_string();
                    if let Ok(b) = r.bytes().await {
                        return Ok(bytes_resp(
                            200,
                            Some(&ct),
                            &[("cache-control", "private, max-age=3600".into()), ("x-content-type-options", "nosniff".into())],
                            b.to_vec(),
                        ));
                    }
                }
            }
        }
    }
    Ok(bytes_resp(404, None, &[("cache-control", "private, max-age=600".into())], vec![]))
}

pub async fn put_ida_avatar(st: Shared, r: Req) -> ApiResult<Response> {
    use base64::Engine;
    let f = multipart_file(&r, "file").await?;
    if f.data.is_empty() || f.data.len() > 5 * 1024 * 1024 {
        return Err(ApiError::new(400, "Bild fehlt oder ist größer als 5 MB"));
    }
    let ct = f.content_type.unwrap_or_default();
    let mime = if ["image/png", "image/jpeg", "image/webp", "image/gif"].contains(&ct.as_str()) { ct } else { "image/png".into() };
    let v = crate::util::dumps(&json!({"mime": mime, "data": base64::engine::general_purpose::STANDARD.encode(&f.data)}));
    kv_set(&st, "ida_avatar", v).await?;
    st.bus.publish(&json!({"type": "list"}));
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn delete_ida_avatar(st: Shared, _r: Req) -> ApiResult<Response> {
    kv_set(&st, "ida_avatar", String::new()).await?;
    st.bus.publish(&json!({"type": "list"}));
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- Dateien im Ida-Chat (Upload & Anzeige) ----------------
pub async fn file_bytes(st: &Shared, src: &str) -> ApiResult<Vec<u8>> {
    let fid = src.strip_prefix(PREFIX).unwrap_or(src);
    if !file_id_ok(fid) {
        return Err(ApiError::new(400, "Ungültige Datei-ID"));
    }
    let r = st.ida.client.get(url(st, &format!("/api/v1/files/{fid}"))).timeout(Duration::from_secs(60)).send().await.map_err(|e| unreachable_err(&e))?;
    let code = r.status().as_u16();
    if code >= 400 {
        return Err(ApiError::new(if code == 404 { 404 } else { 502 }, "Datei in IDA nicht gefunden"));
    }
    Ok(r.bytes().await.map_err(|e| unreachable_err(&e))?.to_vec())
}

pub async fn ida_file(st: Shared, r: Req) -> ApiResult<Response> {
    static MIME: OnceLock<Regex> = OnceLock::new();
    static BAD: OnceLock<Regex> = OnceLock::new();
    let src = r.req_q("src")?;
    let (mime, name) = (r.qs("mime"), r.qs("name"));
    if !src.starts_with(PREFIX) {
        return Err(ApiError::new(400, "Ungültige Quelle"));
    }
    let data = file_bytes(&st, &src).await?;
    let ctype = if re(&MIME, r"^[\w.+-]+/[\w.+-]+$").is_match(&mime) {
        mime
    } else {
        Some(&name).filter(|n| !n.is_empty()).and_then(|n| crate::util::guess_type(n)).unwrap_or("application/octet-stream").to_string()
    };
    let safe = re(&BAD, r"[\x00-\x1f\\/]").replace_all(&name, "_");
    Ok(crate::api::media::bytes_response(&st, &r, &data, &ctype, head_chars(&safe, 200)))
}

pub async fn ida_upload(st: Shared, r: Req) -> ApiResult<Response> {
    let form = multipart_form(&r).await;
    let Some(file) = form.files.get("file") else {
        return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body", "file"], "msg": "Field required", "input": null})]));
    };
    if !enabled(&st) {
        return Err(ApiError::new(404, "Ida ist hier nicht verbunden"));
    }
    if file.data.is_empty() {
        return Err(ApiError::new(400, "Leere Datei"));
    }
    if file.data.len() > 25 * 1024 * 1024 {
        return Err(ApiError::new(413, "Datei zu groß (max. 25 MB)"));
    }
    let fname = head_chars(file.filename.as_deref().filter(|n| !n.is_empty()).unwrap_or("datei"), 200).to_string();
    let mime = form.text("mime", "");
    let ctype_raw = [Some(mime.as_str()).filter(|m| !m.is_empty()), file.content_type.as_deref().filter(|m| !m.is_empty()), crate::util::guess_type(&fname)]
        .into_iter()
        .flatten()
        .next()
        .unwrap_or("application/octet-stream");
    let ctype = py_strip(ctype_raw.split(';').next().unwrap_or("")).to_string();
    let info = upload(&st, &fname, file.data.clone(), &ctype).await?;
    let caption = form.text("caption", "");
    let text = Some(py_strip(&caption).to_string()).filter(|c| !c.is_empty()).unwrap_or_else(|| format!("Datei: {fname}"));
    start(&st, &text, vec![info.get("id").map(py_str).unwrap_or_default()], true).await?;
    Ok(json_resp(&json!({"ok": true, "file": info})))
}

/// Datei zu IDA hochladen (`POST /api/v1/uploads?any=true`); Antwort von IDA (mit `id`).
pub async fn upload(st: &Shared, fname: &str, data: Vec<u8>, ctype: &str) -> ApiResult<Value> {
    let n = data.len();
    let part = reqwest::multipart::Part::bytes(data).file_name(fname.to_string()).mime_str(ctype).map_err(ApiError::internal)?;
    let form = reqwest::multipart::Form::new().part("file", part);
    let r = match st.ida.client.post(url(st, "/api/v1/uploads")).query(&[("any", "true")]).multipart(form).timeout(Duration::from_secs(60)).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(target: "chats.ida", "Datei an Ida nicht gesendet ({ctype}, {n} Bytes): IDA nicht erreichbar ({})", err_name(&e));
            return Err(unreachable_err(&e));
        }
    };
    let code = r.status().as_u16();
    let text = r.text().await.map_err(|e| unreachable_err(&e))?;
    if code >= 400 {
        tracing::warn!(target: "chats.ida", "Datei an Ida nicht gesendet ({ctype}, {n} Bytes): HTTP {code} {}", head_chars(&text, 200));
        return Err(ApiError::new(if code >= 500 { 502 } else { code }, format!("Ida-Upload: {}", head_chars(&text, 200))));
    }
    serde_json::from_str(&text).map_err(ApiError::internal)
}

/// Datei beim Weiterleiten an Ida hochladen (api.py `forward`): Netzfehler wie in Python als 500, Ablehnung durch IDA zählt einfach nicht.
pub async fn upload_lax(st: &Shared, fname: &str, data: Vec<u8>, ctype: &str) -> ApiResult<Option<String>> {
    let part = reqwest::multipart::Part::bytes(data).file_name(fname.to_string()).mime_str(ctype).map_err(ApiError::internal)?;
    let form = reqwest::multipart::Form::new().part("file", part);
    let r = st
        .ida
        .client
        .post(url(st, "/api/v1/uploads"))
        .query(&[("any", "true")])
        .multipart(form)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(ApiError::internal)?;
    if r.status().as_u16() >= 400 {
        return Ok(None);
    }
    let v: Value = r.json().await.map_err(ApiError::internal)?;
    Ok(Some(v.get("id").map(py_str).ok_or_else(|| ApiError::internal("Ida-Upload ohne id"))?))
}

// ---------------- Senden: an den IDA-Chat; die Antwort läuft in IDA weiter, auch wenn die App zu ist ----------------
type Lines = std::pin::Pin<Box<dyn futures_util::Stream<Item = Result<String, reqwest::Error>> + Send>>;

/// Zeilen eines gestreamten Körpers (`aiter_lines`).
fn lines(r: reqwest::Response) -> Lines {
    use std::task::Poll;
    let mut body = r.bytes_stream();
    let mut buf: Vec<u8> = vec![];
    let mut done = false;
    let text = |mut ln: Vec<u8>| {
        if ln.last() == Some(&b'\r') {
            ln.pop();
        }
        String::from_utf8_lossy(&ln).into_owned()
    };
    Box::pin(futures_util::stream::poll_fn(move |cx| loop {
        if let Some(i) = buf.iter().position(|&b| b == b'\n') {
            let mut ln: Vec<u8> = buf.drain(..=i).collect();
            ln.pop();
            return Poll::Ready(Some(Ok(text(ln))));
        }
        if done {
            return Poll::Ready((!buf.is_empty()).then(|| Ok(text(std::mem::take(&mut buf)))));
        }
        match body.poll_next_unpin(cx) {
            Poll::Ready(Some(Ok(b))) => buf.extend_from_slice(&b),
            Poll::Ready(Some(Err(e))) => return Poll::Ready(Some(Err(e))),
            Poll::Ready(None) => done = true,
            Poll::Pending => return Poll::Pending,
        }
    }))
}

/// Schickt den Text an Ida und kehrt zurück, sobald IDA die Nachricht angenommen hat; die Antwort verfolgt `follow`.
pub async fn start(st: &Shared, text: &str, files: Vec<String>, with_hint: bool) -> ApiResult<()> {
    let mut first_try = true;
    loop {
        let cid = chat_id(st).await?;
        let full = format!("{text}{}", if with_hint && !text.contains(CHAT_HINT) { CHAT_HINT } else { "" });
        let mut body = if !cid.is_empty() {
            json!({"chat_id": cid, "text": full})
        } else {
            json!({"agent_id": agent(st).await?.get("id").cloned().unwrap_or(Value::Null), "text": full})
        };
        if !files.is_empty() {
            body["files"] = json!(files);
        }
        let r = st.ida.stream.post(url(st, "/api/v1/chat")).json(&body).send().await.map_err(|e| unreachable_err(&e))?;
        let code = r.status().as_u16();
        if code >= 400 {
            let detail = String::from_utf8_lossy(&r.bytes().await.unwrap_or_default()).into_owned();
            if code == 404 && !cid.is_empty() && first_try {
                // Chat in IDA gelöscht: einmal mit neuem Chat (Python: Rekursion; dort endet sie, weil cid dann leer ist)
                kv_set(st, "ida_chat", String::new()).await?;
                first_try = false;
                continue;
            }
            return Err(ApiError::new(502, format!("Ida: {}", head_chars(&detail, 200))));
        }
        let mut ls = lines(r);
        let first: Value = match ls.next().await {
            Some(Ok(l)) => serde_json::from_str(&l).map_err(|_| ApiError::new(502, "Ida: unerwartete Antwort"))?,
            _ => return Err(ApiError::new(502, "Ida: unerwartete Antwort")),
        };
        if let Some(new) = first.get("chat").filter(|v| truthy(v)).and_then(|c| c.get("id")).filter(|v| truthy(v)).map(py_str) {
            if new != cid {
                kv_set(st, "ida_chat", new).await?;
            }
        }
        st.ida.set_running(Some(st.clock.now()));
        st.bus.publish(&json!({"type": "chat", "id": IDA, "title": "Ida", "new": false}));
        let st2 = st.clone();
        tokio::spawn(async move { follow(st2, ls).await });
        return Ok(());
    }
}

async fn follow(st: Shared, mut ls: Lines) {
    let (mut ok, mut err) = (true, String::new());
    while let Some(l) = ls.next().await {
        match l {
            Ok(l) => {
                let Ok(ev) = serde_json::from_str::<Value>(&l) else { continue };
                if let Some(d) = ev.as_object().and_then(|o| o.get("done")) {
                    ok = d.get("ok").is_some_and(truthy);
                    err = d.get("error").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
                }
            }
            Err(e) => {
                tracing::info!(target: "chats.ida", "Ida-Antwort abgerissen: {e}");
                break;
            }
        }
    }
    st.ida.set_running(None);
    st.bus.publish(&json!({"type": "chat", "id": IDA, "title": "Ida", "new": true}));
    if st.bus.count() == 0 {
        notify_answer(&st, ok, &err).await; // App nirgends offen: Antwort als Meldung
    }
}

async fn push_allowed(st: &Shared) -> bool {
    db(st, |s| Ok::<_, crate::store::StoreError>(s.has_subs()? && !s.muted(IDA)?)).await.unwrap_or(false)
}

async fn notify_answer(st: &Shared, ok: bool, err: &str) {
    if !push_allowed(st).await {
        return;
    }
    let res: ApiResult<()> = async {
        let (msgs, _) = history(st).await?;
        let last = msgs.iter().rev().find(|m| m["mine"] != json!(true));
        static WS: OnceLock<Regex> = OnceLock::new();
        let body = match (ok, last) {
            (true, Some(l)) => head_chars(&re(&WS, r"\s+").replace_all(&gs(l, "text"), " "), 300).to_string(),
            (false, _) => format!("Antwort ging nicht: {}", head_chars(err, 200)),
            (true, None) => "Neue Antwort".into(),
        };
        let name = agent_name(&agent(st).await?);
        hooks::push_new_note(st, IDA);
        hooks::push_send(st, &json!({"chat": IDA, "from": IDA, "title": name, "body": body, "unread": 1, "at": last.map_or("", at_of), "av": IDA})).await?;
        Ok(())
    }
    .await;
    if let Err(e) = res {
        tracing::warn!(target: "chats.ida", "Push für Ida: {}", py_str(&e.detail));
    }
}

/// Text eines Feldes wie pydantic (`str = Field(default, max_length=…)`); `None` als Vorgabe = Pflichtfeld.
fn field_str(o: &Value, loc: &[&str], k: &str, max: usize, default: Option<&str>) -> ApiResult<String> {
    let mut l: Vec<Value> = loc.iter().map(|x| json!(x)).collect();
    l.push(json!(k));
    match o.get(k) {
        None => default.map(String::from).ok_or_else(|| ApiError::validation(vec![json!({"type": "missing", "loc": l, "msg": "Field required", "input": o})])),
        Some(Value::String(s)) => {
            if s.chars().count() > max {
                return Err(ApiError::str_too_long(&l, max, &json!(s)));
            }
            Ok(s.clone())
        }
        Some(v) => Err(ApiError::validation(vec![json!({"type": "string_type", "loc": l, "msg": "Input should be a valid string", "input": v})])),
    }
}

fn body_obj(r: &Req) -> ApiResult<Value> {
    if r.body.is_empty() {
        return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body"], "msg": "Field required", "input": null})]));
    }
    let v: Value = crate::error::parse_body(&r.body)?;
    if !v.is_object() {
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": v}),
        ]));
    }
    Ok(v)
}

pub async fn ida_send(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let text = field_str(&b, &["body"], "text", 20_000, None)?;
    if let Some(v) = b.get("reply_to").filter(|v| !v.is_null()) {
        let Value::String(s) = v else {
            return Err(ApiError::validation(vec![
                json!({"type": "string_type", "loc": ["body", "reply_to"], "msg": "Input should be a valid string", "input": v}),
            ]));
        };
        if s.chars().count() > 300 {
            return Err(ApiError::str_too_long(&[json!("body"), json!("reply_to")], 300, v));
        }
    }
    if let Some(v) = b.get("mentions").filter(|v| !v.is_array()) {
        return Err(ApiError::validation(vec![json!({"type": "list_type", "loc": ["body", "mentions"], "msg": "Input should be a valid list", "input": v})]));
    }
    let text = py_strip(&text);
    if text.is_empty() {
        return Err(ApiError::new(400, "Leere Nachricht"));
    }
    start(&st, text, vec![], true).await?;
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- „An Ida schicken“: Nachricht mit Kontext aus einem anderen Chat ----------------
struct Line {
    who: String,
    text: String,
    at: String,
    mine: bool,
}

fn parse_line(v: &Value, loc: &[&str]) -> ApiResult<Line> {
    if !v.is_object() {
        let l: Vec<Value> = loc.iter().map(|x| json!(x)).collect();
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": l, "msg": "Input should be a valid dictionary or object to extract fields from", "input": v}),
        ]));
    }
    let mine = match v.get("mine") {
        None => false,
        Some(m) => {
            let mut l: Vec<&str> = loc.to_vec();
            l.push("mine");
            crate::api::lax_bool(m, &l)?
        }
    };
    Ok(Line {
        who: field_str(v, loc, "who", 120, Some(""))?,
        text: field_str(v, loc, "text", 4000, Some(""))?,
        at: field_str(v, loc, "at", 40, Some(""))?,
        mine,
    })
}

fn line(x: &Line) -> String {
    let who = if x.mine {
        "Simon"
    } else if x.who.is_empty() {
        "?"
    } else {
        &x.who
    };
    let t = head_chars(&x.at, 16).replace('T', " ");
    let text = py_strip(&x.text);
    format!("[{t}] {who}: {}", if text.is_empty() { "(Anhang ohne Text)" } else { text })
}

pub fn forward_text(b: &Value) -> ApiResult<String> {
    let chat_id = field_str(b, &["body"], "chat_id", 300, None)?;
    let title = field_str(b, &["body"], "title", 200, Some(""))?;
    let network = field_str(b, &["body"], "network", 60, Some(""))?;
    let group = match b.get("group") {
        None => false,
        Some(v) => crate::api::lax_bool(v, &["body", "group"])?,
    };
    let Some(m) = b.get("message") else {
        return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body", "message"], "msg": "Field required", "input": b})]));
    };
    let message = parse_line(m, &["body", "message"])?;
    let before_raw = match b.get("before") {
        None => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(v) => {
            return Err(ApiError::validation(vec![json!({"type": "list_type", "loc": ["body", "before"], "msg": "Input should be a valid list", "input": v})]))
        }
    };
    let mut before = vec![];
    for (i, x) in before_raw.iter().enumerate() {
        let is = i.to_string();
        before.push(parse_line(x, &["body", "before", &is])?);
    }
    if before.len() > 20 {
        return Err(ApiError::len_out_of_range("List", &[json!("body"), json!("before")], 20, before.len(), false, &b["before"]));
    }
    let note = field_str(b, &["body"], "note", 2000, Some(""))?;
    let net = if network.is_empty() { String::new() } else { format!(" über {network}") };
    let title = if title.is_empty() { &chat_id } else { &title };
    let mut out = vec![format!("↪ Aus dem Chat „{title}“{net}{}:", if group { " (Gruppe)" } else { "" }), String::new(), line(&message)];
    if !py_strip(&note).is_empty() {
        out.extend([String::new(), py_strip(&note).to_string()]);
    }
    out.extend([
        String::new(),
        "— Kontext für dich —".into(),
        format!("Chat-ID: {chat_id}"),
        "Wichtig: Schau bei unbekannten Personen, Gruppen, Lehrkräften oder Themen zuerst in deinem Gedächtnis (memory_search) und im Wiki (wiki_search, wiki_read) nach und speichere wichtige neue Infos dort (memory_save, wiki_memory_save). \
Geht es um einen Termin oder eine Frist, prüfe direkt den Kalender (calendar_events / calendar_conflicts) und trage ihn ein oder frag kurz nach (mit [OPTIONEN: Ja, eintragen | Nein] am Ende).".into(),
    ]);
    if !before.is_empty() {
        out.push("Nachrichten davor:".into());
        out.extend(before.iter().map(line));
    }
    Ok(out.join("\n"))
}

pub async fn ida_forward(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let text = forward_text(&b)?;
    start(&st, &text, vec![], true).await?;
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- Meldungen aus dem IDA-Postfach ans Handy (und live in die offene App) ----------------
/// Alle 20 s (App offen) bzw. 60 s: neue Benachrichtigungen an dich? Dann live Bescheid geben und (App zu) am Handy melden.
pub async fn run(st: Shared) {
    if !enabled(&st) {
        return;
    }
    let mut last = kv(&st, "ida_notice").await.unwrap_or_default();
    loop {
        let wait = if st.bus.count() > 0 { 20 } else { 60 };
        let res: ApiResult<()> = async {
            let (items, _) = notices(&st, 10).await?;
            let newest = items.iter().map(|x| z(x.get("at"))).max().unwrap_or_default();
            if !newest.is_empty() && newest > last {
                if !last.is_empty() {
                    // nicht beim allerersten Start alte Meldungen noch mal schicken
                    st.bus.publish(&json!({"type": "chat", "id": IDA, "title": "Ida", "new": true}));
                    if st.bus.count() == 0 && push_allowed(&st).await {
                        for n in items.iter().filter(|x| z(x.get("at")) > last).rev() {
                            hooks::push_new_note(&st, IDA);
                            let title = [gs(n, "title"), gs(n, "from_name")].into_iter().find(|t| !t.is_empty()).unwrap_or_else(|| "Ida".into());
                            hooks::push_send(
                                &st,
                                &json!({"chat": IDA, "from": IDA, "title": head_chars(&title, 120), "body": head_chars(&plain(&gs(n, "text")), 300),
                                "unread": 1, "at": z(n.get("at")), "av": IDA}),
                            )
                            .await?;
                        }
                    }
                }
                last = newest;
                kv_set(&st, "ida_notice", last.clone()).await?;
            }
            Ok(())
        }
        .await;
        if let Err(e) = res {
            tracing::debug!(target: "chats.ida", "Ida-Postfach: {}", py_str(&e.detail));
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_wird_klartext() {
        assert_eq!(plain("## Hallo\n**Simon**, wie kann ich helfen?\n- Punkt"), "Hallo\nSimon, wie kann ich helfen?\n• Punkt");
        assert_eq!(plain("[x](https://a.b) [https://c.d](https://c.d) `code`\n\n\n\nEnde"), "x (https://a.b) https://c.d code\n\nEnde");
    }

    #[test]
    fn optionen() {
        assert_eq!(
            extract_options("Soll ich den Termin eintragen?\n[OPTIONEN: Ja, eintragen | „Nein“]"),
            ("Soll ich den Termin eintragen?".into(), vec!["Ja, eintragen".into(), "Nein".into()])
        );
        assert_eq!(extract_options("Hallo\nSoll ich?").1, vec!["Ja".to_string(), "Nein".into()]);
        assert!(extract_options("Wie geht's?").1.is_empty());
    }

    #[test]
    fn text_des_nutzers() {
        assert_eq!(clean_user_text(&format!("Hi Ida{CHAT_HINT}")), "Hi Ida");
        assert_eq!(clean_user_text("Hi Ida\n\n[Hinweis für dich: ...]"), "Hi Ida");
        assert_eq!(clean_user_text("↪ Aus dem Chat „M“:\n\nx\n\n— Kontext für dich —\nChat-ID: x"), "↪ Aus dem Chat „M“:\n\nx");
    }

    #[test]
    fn zeiten_mit_zone() {
        assert_eq!(z(Some(&json!("2026-11-16T10:00:00"))), "2026-11-16T10:00:00Z");
        assert_eq!(z(Some(&json!("2026-11-16T10:00:00+00:00"))), "2026-11-16T10:00:00Z");
        assert_eq!(z(Some(&json!("2026-11-16T10:00:00+01:00"))), "2026-11-16T10:00:00+01:00");
        assert_eq!(z(None), "");
    }

    #[test]
    fn verweise() {
        let v = json!({"chat": "s1", "ansicht": "w1", "nachricht": "8", "von": "Luka", "app": "Snapchat", "zeit": "2026-11-29 21:30", "text": "x".repeat(900),
            "link": "https://chats.example.com/chat/s1?m=8", "geheim": "nicht übernehmen"});
        let parts = json!([{"t": "text", "text": "Hier:"},
            {"name": "mcp__ida__chats_zeigen", "out": serde_json::to_string(&json!({"verweis": v})).unwrap()},
            {"name": "mcp__ida__chats_zeigen", "error": true, "out": "{}"},
            {"name": "mcp__ida__chats_lesen", "out": serde_json::to_string(&json!({"verweis": v})).unwrap()},
            {"name": "chats_zeigen", "out": "kein json"}]);
        let refs = chat_refs(Some(&parts));
        assert_eq!(refs.len(), 1);
        let r = &refs[0];
        assert_eq!((r["chat"].as_str(), r["nachricht"].as_str(), r["text"].as_str().map(|t| t.chars().count())), (Some("s1"), Some("8"), Some(600)));
        assert!(r.get("geheim").is_none() && r.get("link").is_none());
        assert!(chat_refs(None).is_empty() && chat_refs(Some(&json!("x"))).is_empty());
    }

    #[test]
    fn weiterleiten_text() {
        let b = json!({"chat_id": "!abc:beeper.local", "title": "Moro", "network": "Snapchat", "message": {"who": "Moro", "text": "Kommst du morgen?", "at": "2026-11-16T14:03:00Z"},
            "before": [{"who": "", "text": "Hey", "at": "2026-11-16T14:01:00Z", "mine": true}]});
        let t = forward_text(&b).unwrap();
        assert!(t.starts_with("↪ Aus dem Chat „Moro“ über Snapchat:") && t.contains("[2026-11-16 14:03] Moro: Kommst du morgen?"));
        assert!(t.contains("Chat-ID: !abc:beeper.local") && t.contains("[2026-11-16 14:01] Simon: Hey"));
    }
}
