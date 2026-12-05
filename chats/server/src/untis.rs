//! WebUntis-Nachrichten als Chats (Umbau von `chats/app/untis.py`): pro Lehrkraft ein Chat (`untis:<schlüssel>`), darin ihre Nachrichten
//! und deine an sie. Schreiben antwortet auf ihre letzte (oder die genannte) Nachricht; gibt es keine, geht eine neue an sie.
//! Anmeldung in den Einstellungen (Schule, Benutzername, Passwort – nur in chats.db).
//!
//! Schnittstellen wie die WebUntis-Webseite (siehe Kopf von untis.py): JSON-RPC `authenticate` → JSESSIONID, `api/token/new` → JWT,
//! dann `api/rest/view/v1|v2/messages…`.
//!
//! Testanschluss: Mit der Umgebungsvariable `UNTIS_TEST_HTTP=1` gilt auch `127.0.0.1:<port>` als Untis-Server und die Verbindung läuft
//! über http (in Python biegen die Tests dafür `HOST` und `base_url` um). Im Betrieb ist sie nie gesetzt.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::response::Response;
use base64::Engine;
use futures_util::future::join_all;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::api::{bytes_resp, db, json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::hooks;
use crate::state::Shared;
use crate::util::{head_chars, py_int, py_str, py_strip, truthy};

pub const PREFIX: &str = "untis:";
const UA: &str = "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Mobile Safari/537.36";
const BLOB_CACHE: usize = 60 * 1024 * 1024;
const UPLOAD_MAX: usize = 50 * 1024 * 1024;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("gültiges Muster"))
}

fn test_http() -> bool {
    std::env::var("UNTIS_TEST_HTTP").is_ok_and(|v| v == "1")
}

fn host_ok(server: &str) -> bool {
    static H: OnceLock<Regex> = OnceLock::new();
    static T: OnceLock<Regex> = OnceLock::new();
    re(&H, r"^[a-z0-9-]+(\.[a-z0-9-]+)*\.webuntis\.com$").is_match(server) || (test_http() && re(&T, r"^127\.0\.0\.1:\d+$").is_match(server))
}

pub fn base_url(server: &str) -> String {
    format!("{}://{server}/WebUntis", if test_http() { "http" } else { "https" })
}

struct Sess {
    c: reqwest::Client,
    base: String,
    jwt: String,
    tenant: String,
    until: f64,
}

/// Zustand des Moduls (`_sess`, `_lock`, `_cache`, `_detail`, `_blobs`).
#[derive(Default)]
pub struct Untis {
    sess: tokio::sync::Mutex<Option<Arc<Sess>>>,
    cache: Mutex<HashMap<String, (Instant, Value)>>,
    detail: Mutex<HashMap<String, Value>>,
    blobs: Mutex<Vec<(String, Arc<Vec<u8>>)>>,
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn gs(m: &Value, k: &str) -> String {
    m.get(k).filter(|v| truthy(v)).map(py_str).unwrap_or_default()
}

fn gb(m: &Value, k: &str) -> bool {
    m.get(k).is_some_and(truthy)
}

fn err_name(e: &reqwest::Error) -> &'static str {
    if e.is_connect() {
        "ConnectError"
    } else if e.is_timeout() {
        "ReadTimeout"
    } else {
        "RemoteProtocolError"
    }
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

// ---------------- Anmeldedaten (chats.db) ----------------
pub async fn creds(st: &Shared) -> Option<Value> {
    let raw = db(st, |s| s.kv_get("untis_login")).await.ok()?;
    let c: Value = serde_json::from_str(if raw.is_empty() { "null" } else { &raw }).ok()?;
    (c.is_object() && gb(&c, "server") && gb(&c, "user")).then_some(c)
}

pub async fn enabled(st: &Shared) -> bool {
    creds(st).await.is_some()
}

fn off() -> ApiError {
    hooks::untis_off()
}

// ---------------- Sitzung ----------------
fn claims(jwt: &str) -> Value {
    let Some(p) = jwt.split('.').nth(1) else { return json!({}) };
    let p = p.trim_end_matches('=');
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(Value::is_object).unwrap_or(json!({}))
}

fn token(raw: &str) -> String {
    let t = py_strip(raw);
    if t.is_empty() || t.starts_with('<') {
        return String::new();
    }
    if t.starts_with('{') {
        let Ok(d) = serde_json::from_str::<Value>(t) else { return String::new() };
        return ["token", "accessToken", "access_token", "jwt"].iter().find(|k| gb(&d, k)).map(|k| py_str(&d[*k])).unwrap_or_default();
    }
    t.trim_matches('"').to_string()
}

fn exp_of(jwt: &str) -> f64 {
    claims(jwt).get("exp").filter(|v| truthy(v)).and_then(crate::util::py_float).unwrap_or_else(|| now() + 600.0) - 60.0
}

async fn new_jwt(c: &reqwest::Client, base: &str) -> String {
    match c.get(format!("{base}/api/token/new")).header("accept", "text/plain, application/json").send().await {
        Ok(r) if r.status().as_u16() == 200 => token(&r.text().await.unwrap_or_default()),
        _ => String::new(),
    }
}

/// Anmelden wie die Untis-Apps (JSON-RPC authenticate), dann den JWT für die REST-Schnittstelle holen.
async fn login(cr: &Value) -> ApiResult<Sess> {
    let (server, school) = (gs(cr, "server"), gs(cr, "school"));
    if !host_ok(&server) {
        return Err(ApiError::new(400, "Ungültiger Untis-Server"));
    }
    let base = base_url(&server);
    let jar = Arc::new(reqwest::cookie::Jar::default());
    let url: reqwest::Url = base.parse().map_err(|_| ApiError::new(400, "Ungültiger Untis-Server"))?;
    jar.add_cookie_str(&format!("schoolname=_{}", base64::engine::general_purpose::STANDARD.encode(school.as_bytes())), &url);
    let c = reqwest::Client::builder().timeout(Duration::from_secs(20)).user_agent(UA).cookie_provider(jar.clone()).build().map_err(ApiError::internal)?;
    let body = json!({"id": "chats", "method": "authenticate", "jsonrpc": "2.0",
        "params": {"user": cr.get("user").cloned().unwrap_or(Value::Null), "password": cr.get("password").cloned().unwrap_or(Value::Null), "client": "IDA-Chats"}});
    let r = c
        .post(format!("{base}/jsonrpc.do"))
        .query(&[("school", &school)])
        .json(&body)
        .send()
        .await
        .map_err(|e| ApiError::new(502, format!("WebUntis nicht erreichbar: {}", err_name(&e))))?;
    let code = r.status().as_u16();
    let is_json = r.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("application/json"));
    let d: Value = if is_json { r.json().await.map_err(|_| ApiError::new(502, "WebUntis nicht erreichbar: JSONDecodeError"))? } else { json!({}) };
    let sid = d.get("result").and_then(|x| x.get("sessionId")).filter(|v| truthy(v)).map(py_str);
    let Some(sid) = sid else {
        let msg = d.get("error").and_then(|e| e.get("message")).filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| format!("HTTP {code}"));
        return Err(ApiError::new(401, format!("WebUntis-Anmeldung abgelehnt: {msg}")));
    };
    jar.add_cookie_str(&format!("JSESSIONID={sid}"), &url);
    let jwt = new_jwt(&c, &base).await;
    if jwt.is_empty() {
        return Err(ApiError::new(401, "WebUntis: angemeldet, aber kein Zugang zu den Nachrichten bekommen"));
    }
    let cl = claims(&jwt);
    let tenant = ["tenant_id", "tenantId"].iter().find_map(|k| cl.get(*k).filter(|v| truthy(v)).map(py_str)).unwrap_or_default();
    Ok(Sess { c, base, until: exp_of(&jwt), jwt, tenant })
}

async fn session(st: &Shared, fresh: bool) -> ApiResult<Arc<Sess>> {
    let mut g = st.untis.sess.lock().await;
    let Some(cr) = creds(st).await else { return Err(off()) };
    if let Some(s) = g.as_ref() {
        if !fresh && now() < s.until {
            return Ok(s.clone());
        }
        if !fresh {
            // JWT abgelaufen: mit der Sitzung einen neuen holen, sonst neu anmelden
            let jwt = new_jwt(&s.c, &s.base).await;
            if !jwt.is_empty() {
                let n = Arc::new(Sess { c: s.c.clone(), base: s.base.clone(), until: exp_of(&jwt), jwt, tenant: s.tenant.clone() });
                *g = Some(n.clone());
                return Ok(n);
            }
        }
    }
    *g = None;
    let s = Arc::new(login(&cr).await?);
    *g = Some(s.clone());
    Ok(s)
}

enum Body {
    None,
    Form(Value, Vec<(String, Vec<u8>, String)>),
}

async fn rest(st: &Shared, method: &str, path: &str, body: &Body, timeout: Option<u64>) -> ApiResult<Value> {
    let mut retry = true;
    loop {
        let s = session(st, false).await?;
        let m = reqwest::Method::from_bytes(method.as_bytes()).map_err(ApiError::internal)?;
        let mut req =
            s.c.request(m, format!("{}/api/rest/view/{path}", s.base))
                .header("authorization", format!("Bearer {}", s.jwt))
                .header("accept", "application/json");
        if !s.tenant.is_empty() {
            req = req.header("tenant-id", &s.tenant);
        }
        if let Some(t) = timeout {
            req = req.timeout(Duration::from_secs(t));
        }
        if let Body::Form(r, files) = body {
            let mut form = reqwest::multipart::Form::new()
                .part("request", reqwest::multipart::Part::bytes(crate::util::dumps(r).into_bytes()).mime_str("application/json").map_err(ApiError::internal)?);
            for (name, data, ct) in files {
                form =
                    form.part("attachments", reqwest::multipart::Part::bytes(data.clone()).file_name(name.clone()).mime_str(ct).map_err(ApiError::internal)?);
            }
            req = req.multipart(form);
        }
        let r = req.send().await.map_err(|e| ApiError::new(502, format!("WebUntis nicht erreichbar: {}", err_name(&e))))?;
        let code = r.status().as_u16();
        if (code == 401 || code == 403) && retry {
            retry = false;
            session(st, true).await?;
            continue;
        }
        let bytes = r.bytes().await.map_err(|e| ApiError::new(502, format!("WebUntis nicht erreichbar: {}", err_name(&e))))?;
        if code >= 400 {
            let msg = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .filter(Value::is_object)
                .map(|d| {
                    let m = gs(&d, "errorMessage");
                    if !m.is_empty() {
                        m
                    } else {
                        d.get("validationErrors")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().map(|x| gs(x, "errorMessage")).collect::<Vec<_>>().join("; "))
                            .unwrap_or_default()
                    }
                })
                .unwrap_or_default();
            return Err(ApiError::new(502, format!("WebUntis: {}", if msg.is_empty() { format!("HTTP {code}") } else { msg })));
        }
        if bytes.is_empty() {
            return Ok(json!({}));
        }
        return Ok(serde_json::from_slice(&bytes).unwrap_or(json!({})));
    }
}

async fn get(st: &Shared, path: &str) -> ApiResult<Value> {
    rest(st, "GET", path, &Body::None, None).await
}

/// Wie `rest`, aber die rohen Bytes (Dateien).
async fn rest_raw(st: &Shared, path: &str) -> ApiResult<Vec<u8>> {
    let mut retry = true;
    loop {
        let s = session(st, false).await?;
        let mut req =
            s.c.get(format!("{}/api/rest/view/{path}", s.base)).header("authorization", format!("Bearer {}", s.jwt)).timeout(Duration::from_secs(120));
        if !s.tenant.is_empty() {
            req = req.header("tenant-id", &s.tenant);
        }
        let r = req.send().await.map_err(|e| ApiError::new(502, format!("WebUntis nicht erreichbar: {}", err_name(&e))))?;
        let code = r.status().as_u16();
        if (code == 401 || code == 403) && retry {
            retry = false;
            session(st, true).await?;
            continue;
        }
        if code >= 400 {
            return Err(ApiError::new(if code == 404 { 404 } else { 502 }, format!("WebUntis: Datei nicht abrufbar (HTTP {code})")));
        }
        return Ok(r.bytes().await.map_err(|e| ApiError::new(502, format!("WebUntis nicht erreichbar: {}", err_name(&e))))?.to_vec());
    }
}

// ---------------- Daten: Postfach, Gesendet, einzelne Nachrichten ----------------
fn cache_get(st: &Shared, key: &str, ttl: f64) -> Option<Value> {
    lk(&st.untis.cache).get(key).filter(|(t, _)| t.elapsed().as_secs_f64() < ttl).map(|(_, v)| v.clone())
}

fn cache_put(st: &Shared, key: &str, v: &Value) {
    lk(&st.untis.cache).insert(key.into(), (Instant::now(), v.clone()));
}

fn cache_pop(st: &Shared, key: &str) {
    lk(&st.untis.cache).remove(key);
}

fn objs(v: Option<&Value>) -> Vec<Value> {
    v.filter(|x| truthy(x)).and_then(Value::as_array).map(|a| a.iter().filter(|x| x.is_object()).cloned().collect()).unwrap_or_default()
}

async fn inbox(st: &Shared) -> ApiResult<Vec<Value>> {
    if let Some(v) = cache_get(st, "inbox", 20.0) {
        return Ok(objs(Some(&v)));
    }
    let d = get(st, "v1/messages").await?;
    let mut seen: Vec<Value> = vec![];
    let mut out = vec![];
    for m in objs(d.get("incomingMessages")).into_iter().chain(objs(d.get("readConfirmationMessages"))) {
        let id = m.get("id").cloned().unwrap_or(Value::Null);
        if !seen.contains(&id) {
            seen.push(id);
            out.push(m);
        }
    }
    cache_put(st, "inbox", &json!(out));
    Ok(out)
}

async fn sent(st: &Shared) -> ApiResult<Vec<Value>> {
    if let Some(v) = cache_get(st, "sent", 60.0) {
        return Ok(objs(Some(&v)));
    }
    let d = get(st, "v1/messages/sent").await?;
    let out: Vec<Value> = objs(d.get("sentMessages")).into_iter().take(40).collect();
    cache_put(st, "sent", &json!(out));
    Ok(out)
}

fn id_int(m: &Value) -> Option<i64> {
    m.get("id").and_then(py_int).map(|i| i as i64)
}

/// Ganze Nachricht (markiert eine empfangene als gelesen).
async fn detail(st: &Shared, mid: i64) -> ApiResult<Value> {
    let k = mid.to_string();
    if let Some(v) = lk(&st.untis.detail).get(&k) {
        return Ok(v.clone());
    }
    let d = get(st, &format!("v1/messages/{mid}")).await?;
    if d.is_object() {
        lk(&st.untis.detail).insert(k, d.clone());
        return Ok(d);
    }
    Ok(json!({}))
}

fn merged(a: &Value, b: &Value) -> Value {
    let mut o = a.as_object().cloned().unwrap_or_default();
    for (k, v) in b.as_object().into_iter().flatten() {
        o.insert(k.clone(), v.clone());
    }
    Value::Object(o)
}

/// Gesendete mit Empfängern (die Liste allein nennt sie nicht); Abruf hat keine Nebenwirkung.
async fn sent_details(st: &Shared) -> ApiResult<Vec<Value>> {
    let items = sent(st).await?;
    let sem = tokio::sync::Semaphore::new(4);
    let got = join_all(items.iter().map(|m| async {
        let _p = sem.acquire().await.ok()?;
        let id = id_int(m)?;
        detail(st, id).await.ok().map(|d| merged(m, &d))
    }))
    .await;
    Ok(got.into_iter().flatten().collect())
}

// ---------------- Lehrkräfte ----------------
/// Stabiler Schlüssel aus dem Namen.
pub fn key_of(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    static R: OnceLock<Regex> = OnceLock::new();
    let n: String = name.nfkd().filter(char::is_ascii).collect::<String>().to_lowercase();
    let k = re(&R, r"[^a-z0-9]+").replace_all(&n, "-").trim_matches('-').to_string();
    let k = head_chars(&k, 80).to_string();
    if k.is_empty() {
        "unbekannt".into()
    } else {
        k
    }
}

/// Alle Personen aus einer Antwort, egal wie verschachtelt (Gruppen mit persons/recipients).
fn people(x: &Value, out: &mut Vec<Value>, group_type: &Value) {
    match x {
        Value::Array(a) => a.iter().for_each(|y| people(y, out, group_type)),
        Value::Object(o) => {
            let gt = if o.get("teachers").is_some_and(Value::is_array) { o.get("type").cloned().unwrap_or(Value::Null) } else { group_type.clone() };
            if o.get("displayName").is_some_and(truthy)
                && ["personId", "id", "userId"].iter().any(|k| o.get(*k).is_some_and(truthy))
                && o.get("type") != Some(&json!("GROUP"))
            {
                let mut p = o.clone();
                p.insert("_gt".into(), gt.clone());
                out.push(Value::Object(p));
            }
            for k in ["teachers", "persons", "recipients", "groupRecipients", "data", "items", "users"] {
                if let Some(v) = o.get(k) {
                    people(v, out, &gt);
                }
            }
        }
        _ => {}
    }
}

/// Kürzel → voller Fachname aus WebUntis (z. B. AT → Angewandte Technik).
async fn subjects(st: &Shared) -> ApiResult<Map<String, Value>> {
    if let Some(v) = cache_get(st, "subjects", 86400.0) {
        return Ok(v.as_object().cloned().unwrap_or_default());
    }
    let s = session(st, false).await?;
    let school = creds(st).await.map(|c| gs(&c, "school")).unwrap_or_default();
    let body = json!({"id": "sub", "method": "getSubjects", "params": {}, "jsonrpc": "2.0"});
    let res: Vec<Value> = match s.c.post(format!("{}/jsonrpc.do", s.base)).query(&[("school", &school)]).json(&body).send().await {
        Ok(r) if r.status().as_u16() == 200 => {
            r.json::<Value>().await.ok().and_then(|d| d.get("result").filter(|v| truthy(v)).and_then(Value::as_array).cloned()).unwrap_or_default()
        }
        _ => vec![],
    };
    let out: Map<String, Value> = res
        .iter()
        .filter(|x| x.is_object() && gb(x, "name"))
        .map(|x| (py_strip(&py_str(&x["name"])).to_string(), json!(py_strip(&gs(x, "longName")))))
        .collect();
    cache_put(st, "subjects", &Value::Object(out.clone()));
    Ok(out)
}

fn format_tags(tags: &[String], smap: &Map<String, Value>) -> Vec<String> {
    let mut out = vec![];
    for raw in tags {
        let t = py_strip(raw);
        if t.is_empty() {
            continue;
        }
        if t == "KL" {
            out.push("KL (Klassenlehrkraft)".into());
            continue;
        }
        let (base, rest) = t.split_once(' ').unwrap_or((t, ""));
        let long = [smap.get(t), smap.get(base)].into_iter().flatten().map(py_str).find(|l| !l.is_empty());
        match long {
            Some(l) if l.to_lowercase() != base.to_lowercase() => out.push(if rest.is_empty() { format!("{t} ({l})") } else { format!("{base} ({l}) {rest}") }),
            _ => out.push(t.to_string()),
        }
    }
    out
}

async fn teachers(st: &Shared) -> ApiResult<Vec<Value>> {
    if let Some(v) = cache_get(st, "teachers", 3600.0) {
        return Ok(objs(Some(&v)));
    }
    let mut raw = vec![];
    for path in ["v1/messages/recipients/static/teachers", "v1/messages/recipients/static/persons"] {
        match get(st, path).await {
            Ok(d) => people(&d, &mut raw, &json!("")),
            Err(e) if !e.detail.is_null() => continue,
            Err(e) => return Err(e),
        }
        if !raw.is_empty() {
            break;
        }
    }
    let smap = subjects(st).await?;
    let mut out: Vec<(String, Value)> = vec![];
    for p in &raw {
        let name = py_str(&p["displayName"]);
        let k = key_of(&name);
        let tags: Vec<String> = p
            .get("tags")
            .filter(|v| truthy(v))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|x| py_strip(&py_str(x)).to_string())
            .filter(|x| !x.is_empty())
            .collect();
        let idx = match out.iter().position(|(kk, _)| *kk == k) {
            Some(i) => i,
            None => {
                let pid = ["personId", "id", "userId"]
                    .iter()
                    .find_map(|f| p.get(*f).filter(|v| truthy(v)).cloned())
                    .unwrap_or_else(|| p.get("userId").cloned().unwrap_or(Value::Null));
                let sub = ["subtitle", "className"].iter().find_map(|f| p.get(*f).filter(|v| truthy(v)).cloned()).unwrap_or(json!(""));
                out.push((k.clone(), json!({"key": k, "name": py_strip(&name), "pid": pid, "sub": sub, "tags": [], "subjects": [], "class_teacher": false})));
                out.len() - 1
            }
        };
        let e = &mut out[idx].1;
        for tg in &tags {
            let arr = e["tags"].as_array_mut().expect("Liste");
            if !arr.contains(&json!(tg)) {
                arr.push(json!(tg));
            }
        }
        if p.get("_gt") == Some(&json!("CLASS_TEACHERS")) || tags.iter().any(|t| t == "KL") {
            e["class_teacher"] = json!(true);
        }
    }
    let mut list: Vec<Value> = out
        .into_iter()
        .map(|(_, mut e)| {
            let tags: Vec<String> = e["tags"].as_array().into_iter().flatten().map(py_str).collect();
            e["subjects"] = json!(format_tags(&tags, &smap));
            if !truthy(&e["sub"]) && !tags.is_empty() {
                e["sub"] = json!(tags.join(", "));
            }
            e
        })
        .collect();
    list.sort_by_key(|t| py_str(&t["name"]).to_lowercase());
    cache_put(st, "teachers", &json!(list));
    Ok(list)
}

fn sender(m: &Value) -> String {
    py_strip(&m.get("sender").map(|s| gs(s, "displayName")).unwrap_or_default()).to_string()
}

fn recips(m: &Value) -> Vec<String> {
    let mut out = vec![];
    let x = json!([
        m.get("recipientPersons").filter(|v| truthy(v)).cloned().unwrap_or(json!([])),
        m.get("recipients").filter(|v| truthy(v)).cloned().unwrap_or(json!([]))
    ]);
    people(&x, &mut out, &json!(""));
    out.iter().map(|p| py_strip(&py_str(&p["displayName"])).to_string()).collect()
}

/// WebUntis liefert deutsche Ortszeit ohne Zone → UTC mit Z (wie Beeper).
pub fn when(m: &Value) -> String {
    use chrono::TimeZone;
    static OFF: OnceLock<Regex> = OnceLock::new();
    let s = m.get("sentDateTime").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
    let s2 = s.replace('Z', "+00:00");
    let Some(ts) = crate::util::iso_to_ts(&s2) else { return s };
    let fmt = "%Y-%m-%dT%H:%M:%S.000Z";
    let has_zone = s2.len() > 10 && re(&OFF, r"[+-]\d\d(:?\d\d(:?\d\d(\.\d+)?)?)?$").is_match(&s2[10..]);
    let utc = chrono::DateTime::from_timestamp(ts.floor() as i64, 0).unwrap_or_default();
    if has_zone {
        return utc.format(fmt).to_string();
    }
    // nackte Zeit: iso_to_ts hat sie als UTC gelesen – als Berliner Ortszeit deuten (bei Doppeldeutigkeit die frühere, wie fold=0)
    let naive = utc.naive_utc();
    match chrono_tz::Europe::Berlin.from_local_datetime(&naive).earliest() {
        Some(d) => d.with_timezone(&chrono::Utc).format(fmt).to_string(),
        None => (utc - chrono::Duration::hours(2)).format(fmt).to_string(),
    }
}

fn content(m: &Value) -> String {
    let c = match m.get("content") {
        Some(Value::Null) | None => gs(m, "contentPreview"),
        Some(v) => py_str(v),
    };
    let t = if c.contains('<') { crate::api::shape::plain(&c) } else { c };
    py_strip(&crate::pyhtml::unescape(&t)).to_string()
}

fn storage_id_ok(s: &str) -> bool {
    (8..=80).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn file(src: String, name: &str) -> Value {
    let name = head_chars(py_strip(if name.is_empty() { "Datei" } else { name }), 200).to_string();
    let mime = crate::util::guess_type(&name).unwrap_or("application/octet-stream");
    let kind = ["image", "video", "audio"].into_iter().find(|k| mime.starts_with(&format!("{k}/"))).unwrap_or("file");
    json!({"src": src, "kind": kind, "mime": mime, "name": name, "size": 0, "duration": 0, "w": null, "h": null,
        "transcript": "", "sticker": false, "gif": mime == "image/gif", "poster": ""})
}

/// Anhänge einer ganzen Nachricht → (Dateien zum Anzeigen, OneDrive-Links).
fn files_of(m: &Value) -> (Vec<Value>, Vec<Value>) {
    let mut files: Vec<Value> = m
        .get("storageAttachments")
        .filter(|v| truthy(v))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|a| a.is_object() && storage_id_ok(&gs(a, "id")))
        .map(|a| file(format!("untis:s:{}", gs(a, "id")), &gs(a, "name")))
        .collect();
    if let (Some(b), Some(id)) = (m.get("blobAttachment").filter(|b| b.is_object()), m.get("id").filter(|v| truthy(v)).and_then(py_int)) {
        files.push(file(format!("untis:b:{id}"), &gs(b, "name")));
    }
    let mut links = vec![];
    for a in m.get("attachments").filter(|v| truthy(v)).and_then(Value::as_array).into_iter().flatten() {
        if !a.is_object() {
            continue;
        }
        let u = ["url", "downloadUrl", "webUrl"].iter().map(|k| gs(a, k)).find(|x| !x.is_empty()).unwrap_or_default();
        if u.to_lowercase().starts_with("https://") {
            let title = head_chars(&Some(gs(a, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "OneDrive-Datei".into()), 200).to_string();
            links.push(json!({"url": u, "title": title, "summary": "OneDrive", "img": "", "w": null, "h": null}));
        }
    }
    links.truncate(3);
    (files, links)
}

fn reply_prefix(s: &str, antwort: bool) -> bool {
    static A: OnceLock<Regex> = OnceLock::new();
    static B: OnceLock<Regex> = OnceLock::new();
    if antwort {
        re(&A, r"(?i)^(aw|re|antwort)\s*:").is_match(s)
    } else {
        re(&B, r"(?i)^(aw|re)\s*:").is_match(s)
    }
}

fn text_of(m: &Value, known: bool) -> String {
    let sub = py_strip(&gs(m, "subject")).to_string();
    let mut body = content(m);
    if !sub.is_empty() && !reply_prefix(&sub, true) && !head_chars(&body, sub.chars().count() + 5).contains(&sub) {
        body = if body.is_empty() { sub } else { format!("{sub}\n\n{body}") };
    }
    if !known && gb(m, "hasAttachments") {
        // nur die Liste, nicht die ganze Nachricht: Anhang bekannt, aber nicht welcher
        body.push_str("\n📎 Anhang (in WebUntis öffnen)");
    }
    py_strip(&body).to_string()
}

fn msg(m: &Value, mine: bool, name: &str, extra: Vec<(&str, Value)>) -> Value {
    let (files, links) = files_of(m);
    let known = !files.is_empty() || !links.is_empty() || ["storageAttachments", "blobAttachment", "attachments"].iter().any(|k| m.get(*k).is_some());
    let mut o = json!({"id": format!("u{}", m.get("id").map(py_str).unwrap_or_default()), "at": when(m), "mine": mine, "sender": if mine { "" } else { name },
        "sender_id": "", "type": if files.is_empty() { "TEXT" } else { "MEDIA" }, "text": text_of(m, known), "deleted": gb(m, "isRevoked"), "edited": false,
        "reply_to": null, "reactions": [], "mentions": [], "at_me": false, "files": files, "links": links, "read_by": []});
    for (k, v) in extra {
        o[k] = v;
    }
    o
}

// ---------------- Chats (Liste) ----------------
/// Ein Chat pro Lehrkraft mit Nachrichten (von ihr oder an sie).
pub async fn rows(st: &Shared) -> ApiResult<Vec<Value>> {
    static WS: OnceLock<Regex> = OnceLock::new();
    let mut by: Vec<(String, Value)> = vec![];
    let mut add = |name: &str, m: &Value, mine: bool, unread: bool| {
        let k = key_of(name);
        let i = match by.iter().position(|(kk, _)| *kk == k) {
            Some(i) => i,
            None => {
                by.push((k.clone(), json!({"id": format!("{PREFIX}{k}"), "title": name, "network": "untis", "type": "single", "untis": true, "unread": 0, "at": "", "last": null, "muted": false})));
                by.len() - 1
            }
        };
        let r = &mut by[i].1;
        if unread {
            r["unread"] = json!(r["unread"].as_i64().unwrap_or(0) + 1);
        }
        let at = when(m);
        if at.as_str() >= r["at"].as_str().unwrap_or("") {
            r["at"] = json!(at);
            let prev = Some(gs(m, "contentPreview")).filter(|x| !x.is_empty()).unwrap_or_else(|| content(m));
            let joined = re(&WS, r"\s+").replace_all(&format!("{} – {prev}", gs(m, "subject")), " ").to_string();
            let full = format!("{}{joined}", if gb(m, "hasAttachments") { "📎 " } else { "" });
            let text = head_chars(&full, 140).trim_matches(|c| c == ' ' || c == '–').to_string();
            r["last"] = json!({"text": text, "mine": mine, "sender": "", "at": at});
        }
    };
    for m in inbox(st).await? {
        let s = sender(&m);
        if !s.is_empty() {
            add(&s, &m, false, !gb(&m, "isMessageRead"));
        }
    }
    for m in sent_details(st).await? {
        for n in recips(&m).iter().take(3) {
            add(n, &m, true, false);
        }
    }
    let mut out: Vec<Value> = by.into_iter().map(|(_, v)| v).collect();
    out.sort_by(|a, b| b["at"].as_str().unwrap_or("").cmp(a["at"].as_str().unwrap_or("")));
    Ok(out)
}

async fn teacher(st: &Shared, key: &str) -> ApiResult<Option<Value>> {
    Ok(teachers(st).await?.into_iter().find(|t| t["key"] == json!(key)))
}

/// (Nachrichten alt → neu, Name der Lehrkraft, ihre empfangenen Nachrichten mit Inhalt)
async fn thread(st: &Shared, key: &str) -> ApiResult<(Vec<Value>, String, Vec<Value>)> {
    let mut name = String::new();
    let mut items: Vec<(String, Value)> = vec![];
    let mut got = vec![];
    let set = |items: &mut Vec<(String, Value)>, k: String, v: Value, overwrite: bool| match items.iter().position(|(kk, _)| *kk == k) {
        Some(i) if overwrite => items[i].1 = v,
        Some(_) => {}
        None => items.push((k, v)),
    };
    for m in inbox(st).await? {
        if key_of(&sender(&m)) != key {
            continue;
        }
        name = sender(&m);
        let d = match id_int(&m) {
            Some(id) => match detail(st, id).await {
                Ok(x) => merged(&m, &x), // liest den ganzen Text (und markiert sie in WebUntis als gelesen)
                Err(e) if !e.detail.is_null() => m.clone(),
                Err(e) => return Err(e),
            },
            None => m.clone(),
        };
        let can_reply = d.get("isReplyAllowed").is_none_or(truthy);
        set(&mut items, py_str(&d["id"]), msg(&d, false, &name, vec![("subject", json!(gs(&d, "subject"))), ("can_reply", json!(can_reply))]), true);
        for h in d.get("replyHistory").filter(|v| truthy(v)).and_then(Value::as_array).into_iter().flatten() {
            if h.is_object() && gb(h, "id") {
                let mine = key_of(&sender(h)) != key;
                set(&mut items, py_str(&h["id"]), msg(h, mine, &name, vec![]), false);
            }
        }
        got.push(d);
    }
    for m in sent_details(st).await? {
        let rs = recips(&m);
        if let Some(n) = rs.iter().find(|n| key_of(n) == key) {
            if name.is_empty() {
                name = n.clone();
            }
            set(&mut items, py_str(&m["id"]), msg(&m, true, &name, vec![]), false);
        }
    }
    if name.is_empty() {
        name = teacher(st, key).await?.map_or(key.to_string(), |t| py_str(&t["name"]));
    }
    let mut out: Vec<Value> = items
        .into_iter()
        .map(|(_, mut m)| {
            m["sender"] = json!(if m["mine"] == json!(true) { "" } else { name.as_str() });
            m
        })
        .collect();
    out.sort_by(|a, b| a["at"].as_str().unwrap_or("").cmp(b["at"].as_str().unwrap_or("")));
    Ok((out, name, got))
}

pub fn check_key(key: &str) -> ApiResult<()> {
    if !(1..=80).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        return Err(ApiError::new(400, "Ungültige ID"));
    }
    Ok(())
}

// ---------------- Schnittstelle für die Seite ----------------
async fn status_v(st: &Shared) -> Value {
    match creds(st).await {
        None => json!({"on": false}),
        Some(c) => {
            json!({"on": true, "user": c["user"], "school": c.get("school_name").filter(|v| truthy(v)).unwrap_or(&c["school"]), "school_login": c["school"], "server": c["server"]})
        }
    }
}

pub async fn status(st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(json_resp(&status_v(&st).await))
}

/// Schulsuche wie in den Untis-Apps (öffentliches Verzeichnis).
pub async fn schools(_st: Shared, r: Req) -> ApiResult<Response> {
    let q = head_chars(py_strip(&r.qs("q")), 80).to_string();
    if q.chars().count() < 3 {
        return Ok(json_resp(&json!({"items": []})));
    }
    let c = reqwest::Client::builder().timeout(Duration::from_secs(10)).user_agent(UA).build().map_err(ApiError::internal)?;
    let body = json!({"id": "1", "method": "searchSchool", "params": [{"search": q}], "jsonrpc": "2.0"});
    let unreachable = || ApiError::new(502, "Untis-Schulsuche nicht erreichbar");
    let d: Value =
        c.post("https://mobile.webuntis.com/ms/schoolquery2").json(&body).send().await.map_err(|_| unreachable())?.json().await.map_err(|_| unreachable())?;
    if gb(&d, "error") {
        return Ok(json_resp(&json!({"items": [], "hint": "Zu viele Treffer – genauer suchen (z. B. Ort dazu)"})));
    }
    let mut out = vec![];
    for s in d.get("result").and_then(|r| r.get("schools")).filter(|v| truthy(v)).and_then(Value::as_array).into_iter().flatten() {
        let server = gs(s, "server").split('/').next().unwrap_or("").to_string();
        if host_ok(&server) {
            let name = s.get("displayName").filter(|v| truthy(v)).or_else(|| s.get("loginName")).cloned().unwrap_or(Value::Null);
            out.push(json!({"name": name, "school": s.get("loginName").cloned().unwrap_or(Value::Null), "server": server, "address": s.get("address").filter(|v| truthy(v)).cloned().unwrap_or(json!(""))}));
        }
    }
    out.truncate(30);
    Ok(json_resp(&json!({"items": out})))
}

fn field(o: &Value, k: &str, max: usize, default: Option<&str>) -> ApiResult<String> {
    match o.get(k) {
        None => default
            .map(String::from)
            .ok_or_else(|| ApiError::validation(vec![json!({"type": "missing", "loc": ["body", k], "msg": "Field required", "input": o})])),
        Some(Value::String(s)) if s.chars().count() > max => Err(ApiError::str_too_long(&[json!("body"), json!(k)], max, &json!(s))),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) => Err(ApiError::validation(vec![json!({"type": "string_type", "loc": ["body", k], "msg": "Input should be a valid string", "input": v})])),
    }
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

fn clear(st: &Shared) {
    lk(&st.untis.cache).clear();
    lk(&st.untis.detail).clear();
}

pub async fn connect(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let server = field(&b, "server", 120, None)?;
    let school = field(&b, "school", 120, None)?;
    let school_name = field(&b, "school_name", 200, Some(""))?;
    let user = field(&b, "user", 120, None)?;
    let password = field(&b, "password", 200, None)?;
    let server = py_strip(&server).to_lowercase();
    let server = server.strip_prefix("https://").unwrap_or(&server).split('/').next().unwrap_or("").to_string();
    let cr = json!({"server": server, "school": py_strip(&school), "school_name": py_strip(&school_name), "user": py_strip(&user), "password": password});
    let s = login(&cr).await?; // Fehler gehen als Meldung an die Seite
    *st.untis.sess.lock().await = Some(Arc::new(s));
    let raw = crate::util::dumps(&cr);
    db(&st, move |s| -> crate::store::StoreResult<()> {
        s.kv_set("untis_login", &raw)?;
        s.kv_set("untis_seen", "")
    })
    .await?;
    clear(&st);
    st.bus.publish(&json!({"type": "list"}));
    Ok(json_resp(&status_v(&st).await))
}

pub async fn disconnect(st: Shared, _r: Req) -> ApiResult<Response> {
    db(&st, |s| s.kv_set("untis_login", "")).await?;
    *st.untis.sess.lock().await = None;
    clear(&st);
    st.bus.publish(&json!({"type": "list"}));
    Ok(json_resp(&json!({"on": false})))
}

pub async fn chats(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st).await {
        return Ok(json_resp(&json!({"on": false, "items": []})));
    }
    Ok(json_resp(&match rows(&st).await {
        Ok(items) => json!({"on": true, "items": items}),
        Err(e) if !e.detail.is_null() => json!({"on": true, "items": [], "error": e.detail}),
        Err(e) => return Err(e),
    }))
}

/// Alle Lehrkräfte, denen du schreiben darfst – für die Suche (neuer Chat).
pub async fn teacher_list(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st).await {
        return Ok(json_resp(&json!({"items": []})));
    }
    let items = match teachers(&st).await {
        Ok(ts) => ts.iter().map(|t| json!({"id": format!("{PREFIX}{}", py_str(&t["key"])), "title": t["name"], "network": "untis", "type": "single", "untis": true, "unread": 0, "at": ""})).collect(),
        Err(e) if !e.detail.is_null() => vec![],
        Err(e) => return Err(e),
    };
    Ok(json_resp(&json!({"items": items})))
}

/// `untis.messages(key, cursor, direction)`: eine Seite (alles auf einer).
pub async fn messages_page(st: &Shared, key: &str, cursor: &str) -> ApiResult<Value> {
    check_key(key)?;
    if !cursor.is_empty() {
        return Ok(json!({"items": [], "more": false, "oldest": null, "newest": null}));
    }
    let (items, _, got) = thread(st, key).await?;
    if got.iter().any(|g| !gb(g, "isMessageRead")) {
        // gerade gelesen: Liste und Zähler frisch
        cache_pop(st, "inbox");
        st.bus.publish(&json!({"type": "chat", "id": format!("{PREFIX}{key}"), "title": "", "new": false, "unread": 0}));
    }
    Ok(json!({"items": items, "more": false, "oldest": null, "newest": null}))
}

pub async fn messages(st: Shared, r: Req) -> ApiResult<Response> {
    Ok(json_resp(&messages_page(&st, r.p("key"), &r.qs("cursor")).await?))
}

/// Suche in einem Untis-Chat (api.py `search_all`): neueste zuerst, höchstens 20.
pub async fn search(st: &Shared, chat: &str, q: &str, kinds: &[String], start: &str, end: &str) -> ApiResult<Vec<Value>> {
    let d = messages_page(st, chat.strip_prefix(PREFIX).unwrap_or(chat), "").await?;
    let ql = py_strip(q).to_lowercase();
    let has = |k: &str| kinds.iter().any(|x| x == k);
    let mut hits = vec![];
    for m in d["items"].as_array().into_iter().flatten().rev() {
        let text = gs(m, "text");
        if !ql.is_empty() && !text.to_lowercase().contains(&ql) {
            continue;
        }
        let fs: Vec<Value> = m.get("files").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default();
        let kind = |f: &Value| f.get("kind").and_then(Value::as_str).map(str::to_string);
        if !kinds.is_empty()
            && !((has("image") && fs.iter().any(|f| kind(f).as_deref() == Some("image")))
                || (has("video") && fs.iter().any(|f| kind(f).as_deref() == Some("video")))
                || (has("file") && fs.iter().any(|f| !matches!(kind(f).as_deref(), Some("image" | "video"))))
                || (has("link") && (gb(m, "links") || text.contains("http"))))
        {
            continue;
        }
        let at = gs(m, "at");
        if (!start.is_empty() && at.as_str() < start) || (!end.is_empty() && at.as_str() > end) {
            continue;
        }
        let mut h = m.clone();
        h["chat"] = json!(chat);
        hits.push(h);
    }
    hits.truncate(20);
    Ok(hits)
}

/// `untis.read(key)`: ungelesene Nachrichten der Lehrkraft öffnen (= gelesen).
pub async fn read_key(st: &Shared, key: &str) -> ApiResult<()> {
    check_key(key)?;
    for m in inbox(st).await? {
        if key_of(&sender(&m)) == key && !gb(&m, "isMessageRead") {
            if let Some(id) = id_int(&m) {
                if let Err(e) = detail(st, id).await {
                    if e.detail.is_null() {
                        return Err(e);
                    }
                }
            }
        }
    }
    cache_pop(st, "inbox");
    let (st2, cid) = (st.clone(), format!("{PREFIX}{key}"));
    tokio::spawn(async move { hooks::push_dismiss(&st2, &cid).await });
    Ok(())
}

pub async fn read(st: Shared, r: Req) -> ApiResult<Response> {
    read_key(&st, r.p("key")).await?;
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn about_one(st: &Shared, key: &str) -> ApiResult<Value> {
    check_key(key)?;
    let on = enabled(st).await;
    let t = if on { teacher(st, key).await? } else { None };
    let name = match &t {
        Some(t) => py_str(&t["name"]),
        None if on => thread(st, key).await?.1,
        None => key.to_string(),
    };
    let c = creds(st).await.unwrap_or(json!({}));
    let subs = t.as_ref().and_then(|t| t.get("subjects")).filter(|v| truthy(v)).cloned().unwrap_or(json!([]));
    let subs_txt = subs.as_array().into_iter().flatten().map(py_str).collect::<Vec<_>>().join(", ");
    let name = if name.is_empty() { key.to_string() } else { name };
    let (server, school) = (gs(&c, "server"), gs(&c, "school"));
    let web = if !server.is_empty() && !school.is_empty() { format!("https://{server}/WebUntis/?school={school}#/basic/messages") } else { String::new() };
    let pid = t.as_ref().and_then(|t| t.get("pid")).filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| key.to_string());
    Ok(json!({"id": format!("{PREFIX}{key}"), "title": name, "network": "untis", "group": false, "untis": true,
        "subjects": subs, "class_teacher": t.as_ref().is_some_and(|t| gb(t, "class_teacher")),
        "school": Some(gs(&c, "school_name")).filter(|s| !s.is_empty()).unwrap_or(school),
        "web_url": web,
        "people": [{"id": pid, "name": name, "user": subs_txt, "phone": "", "email": "", "admin": false}]}))
}

pub async fn about(st: Shared, r: Req) -> ApiResult<Response> {
    Ok(json_resp(&json!({"chats": [about_one(&st, r.p("key")).await?]})))
}

pub async fn avatar(_st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(bytes_resp(404, None, &[("cache-control", "private, max-age=86400".into())], vec![]))
}

/// `resolve_local_pin` für Untis-Chats.
pub async fn local_pin(st: &Shared, cid: &str) -> Option<Value> {
    if !enabled(st).await {
        return None;
    }
    let key = cid.strip_prefix(PREFIX).unwrap_or(cid);
    let muted = db(st, {
        let c = cid.to_string();
        move |s| s.muted(&c)
    })
    .await
    .unwrap_or(false);
    let plain_row = |title: String| json!({"id": cid, "title": title, "network": "untis", "type": "single", "untis": true, "at": "", "unread": 0, "muted": muted, "pinned": true, "last": null});
    let res: ApiResult<Value> = async {
        for mut r in rows(st).await? {
            if r["id"] == json!(cid) {
                r["pinned"] = json!(true);
                return Ok(r);
            }
        }
        let t = teacher(st, key).await?;
        Ok(plain_row(t.map_or(key.to_string(), |t| py_str(&t["name"]))))
    }
    .await;
    match res {
        Ok(v) => Some(v),
        Err(e) if !e.detail.is_null() => Some(plain_row(key.to_string())),
        Err(_) => None,
    }
}

/// Bytes eines Untis-Anhangs: `untis:s:<speicher-id>` oder `untis:b:<nachricht>`.
pub async fn file_bytes(st: &Shared, src: &str) -> ApiResult<Vec<u8>> {
    if let Some((_, d)) = lk(&st.untis.blobs).iter().find(|(k, _)| k == src) {
        return Ok(d.to_vec());
    }
    let rest_part = src.strip_prefix(PREFIX).unwrap_or(src);
    let (kind, rf) = rest_part.split_once(':').unwrap_or((rest_part, ""));
    let data = if kind == "s" && storage_id_ok(rf) {
        let d = get(st, &format!("v1/messages/{rf}/attachmentstorageurl")).await?;
        let url = if d.is_object() { gs(&d, "downloadUrl") } else { String::new() };
        let lu = url.to_lowercase();
        if url.is_empty() || !(lu.starts_with("https://") || lu.starts_with("http://")) {
            return Err(ApiError::new(404, "WebUntis: Anhang nicht gefunden"));
        }
        let c = reqwest::Client::builder().timeout(Duration::from_secs(120)).build().map_err(ApiError::internal)?;
        let mut req = c.get(&url);
        for x in d.get("additionalHeaders").filter(|v| truthy(v)).and_then(Value::as_array).into_iter().flatten() {
            if x.is_object() && gb(x, "key") && x.get("value").is_some_and(|v| !v.is_null()) && gs(x, "key") != "host" {
                req = req.header(gs(x, "key"), py_str(&x["value"]));
            }
        }
        let r = req.send().await.map_err(|e| ApiError::new(502, format!("Anhang nicht erreichbar: {}", err_name(&e))))?;
        let code = r.status().as_u16();
        if code >= 400 {
            return Err(ApiError::new(502, format!("Anhang nicht abrufbar (HTTP {code})")));
        }
        r.bytes().await.map_err(|e| ApiError::new(502, format!("Anhang nicht erreichbar: {}", err_name(&e))))?.to_vec()
    } else if kind == "b" && !rf.is_empty() && rf.chars().all(|c| c.is_ascii_digit()) {
        let n: i128 = rf.parse().map_err(|_| ApiError::new(400, "Ungültiger Anhang"))?;
        rest_raw(st, &format!("v1/messages/{n}/attachment")).await?
    } else {
        return Err(ApiError::new(400, "Ungültiger Anhang"));
    };
    let mut b = lk(&st.untis.blobs);
    while !b.is_empty() && b.iter().map(|(_, v)| v.len()).sum::<usize>() + data.len() > BLOB_CACHE {
        b.remove(0);
    }
    if data.len() <= BLOB_CACHE / 3 {
        b.push((src.to_string(), Arc::new(data.clone())));
    }
    Ok(data)
}

/// Anhang einer Untis-Nachricht (Bild, PDF, …) – über den Dienst, die App hat keinen WebUntis-Zugang.
pub async fn file_route(st: Shared, r: Req) -> ApiResult<Response> {
    static MIME: OnceLock<Regex> = OnceLock::new();
    static BAD: OnceLock<Regex> = OnceLock::new();
    let src = r.req_q("src")?;
    let (mime, name) = (r.qs("mime"), r.qs("name"));
    if !src.starts_with(PREFIX) || src.chars().count() > 120 {
        return Err(ApiError::new(400, "Ungültiger Anhang"));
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

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

fn to_html(text: &str) -> String {
    format!("<p>{}</p>", text.split('\n').map(html_escape).collect::<Vec<_>>().join("<br>"))
}

pub async fn send(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let text = field(&b, "text", 20_000, None)?;
    let reply_to = match b.get("reply_to") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.chars().count() > 40 => return Err(ApiError::str_too_long(&[json!("body"), json!("reply_to")], 40, &json!(s))),
        Some(Value::String(s)) => Some(s.clone()),
        Some(v) => {
            return Err(ApiError::validation(vec![
                json!({"type": "string_type", "loc": ["body", "reply_to"], "msg": "Input should be a valid string", "input": v}),
            ]))
        }
    };
    if let Some(v) = b.get("mentions").filter(|v| !v.is_array()) {
        return Err(ApiError::validation(vec![json!({"type": "list_type", "loc": ["body", "mentions"], "msg": "Input should be a valid list", "input": v})]));
    }
    let key = r.p("key").to_string();
    check_key(&key)?;
    let text = py_strip(&text).to_string();
    if text.is_empty() {
        return Err(ApiError::new(400, "Leere Nachricht"));
    }
    Ok(json_resp(&deliver(&st, &key, &text, reply_to.as_deref(), vec![]).await?))
}

/// Datei(en) an die Lehrkraft – als Anhang einer Antwort oder neuen Nachricht.
pub async fn upload(st: Shared, r: Req) -> ApiResult<Response> {
    let missing = || ApiError::validation(vec![json!({"type": "missing", "loc": ["body", "file"], "msg": "Field required", "input": null})]);
    let boundary = multer::parse_boundary(r.header("content-type")).map_err(|_| missing())?;
    let body = r.body.clone();
    let mut mp = multer::Multipart::new(futures_util::stream::once(async move { Ok::<_, std::convert::Infallible>(body) }), boundary);
    let mut uploads: Vec<(String, Vec<u8>, String)> = vec![];
    let mut form = crate::api::Form::default();
    while let Ok(Some(f)) = mp.next_field().await {
        let fname = f.name().unwrap_or("").to_string();
        let ct = f.content_type().map(|m| m.to_string());
        let file_name = f.file_name().map(String::from);
        let Ok(data) = f.bytes().await else { break };
        if fname == "file" && file_name.is_some() {
            uploads.push((file_name.unwrap_or_default(), data.to_vec(), ct.unwrap_or_default()));
        } else {
            form.fields.insert(fname, String::from_utf8_lossy(&data).into_owned());
        }
    }
    if uploads.is_empty() {
        return Err(missing());
    }
    form.flag("voice")?;
    form.float("duration")?;
    let key = r.p("key").to_string();
    check_key(&key)?;
    static BAD: OnceLock<Regex> = OnceLock::new();
    let (mut files, mut total) = (vec![], 0usize);
    for (name, data, ct) in uploads.into_iter().take(10) {
        total += data.len();
        if total > UPLOAD_MAX {
            return Err(ApiError::new(413, "Dateien zu groß (zusammen höchstens 50 MB)"));
        }
        if !data.is_empty() {
            let n = head_chars(&re(&BAD, r"[\\/\x00-\x1f]").replace_all(if name.is_empty() { "datei" } else { &name }, "_"), 200).to_string();
            let n = if n.is_empty() { "datei".to_string() } else { n };
            let ct = if ct.is_empty() { "application/octet-stream".to_string() } else { ct };
            files.push((n, data, py_strip(ct.split(';').next().unwrap_or("")).to_lowercase()));
        }
    }
    if files.is_empty() {
        return Err(ApiError::new(400, "Leere Datei"));
    }
    let text = head_chars(py_strip(&form.text("text", "")), 20_000).to_string();
    let reply_to = Some(form.text("reply_to", "")).filter(|x| !x.is_empty());
    Ok(json_resp(&deliver(&st, &key, &text, reply_to.as_deref(), files).await?))
}

/// Antwort auf ihre (letzte oder genannte) Nachricht oder – gibt es keine – neue Nachricht; optional mit Dateien.
pub async fn deliver(st: &Shared, key: &str, text: &str, reply_to: Option<&str>, files: Vec<(String, Vec<u8>, String)>) -> ApiResult<Value> {
    static RID: OnceLock<Regex> = OnceLock::new();
    let (items, name, got) = thread(st, key).await?;
    let mut target: Option<Value> = None;
    if let Some(rt) = reply_to.filter(|r| re(&RID, r"^u\d+$").is_match(r)) {
        // „Antworten“ auf eine bestimmte Nachricht
        let rid: i128 = rt[1..].parse().map_err(|_| ApiError::new(400, "Ungültige ID"))?;
        target = got.iter().find(|g| g.get("id").and_then(py_int) == Some(rid)).cloned().or_else(|| {
            let sub = items.iter().find(|m| m["id"] == json!(rt)).map(|m| m.get("subject").cloned().unwrap_or(Value::Null)).unwrap_or(json!(""));
            Some(json!({"id": rid as i64, "subject": sub}))
        });
    } else if !got.is_empty() {
        // sonst auf ihre letzte Nachricht, wenn sie Antworten erlaubt
        let mut last = &got[0];
        for g in &got[1..] {
            if when(g) > when(last) {
                last = g;
            }
        }
        if last.get("isReplyAllowed").is_none_or(truthy) {
            target = Some(last.clone());
        }
    }
    let content = if text.is_empty() { String::new() } else { to_html(text) };
    let n_files = files.len();
    let how = if let Some(t) = target {
        let tid = py_str(&t["id"]);
        let mut sub = py_strip(&gs(&t, "subject")).to_string();
        if let Ok(form) = get(st, &format!("v1/messages/{tid}/reply-form")).await {
            let fs = if form.is_object() { gs(&form, "subject") } else { String::new() };
            if !fs.is_empty() {
                sub = fs;
            }
        }
        if !sub.is_empty() && !reply_prefix(&sub, false) {
            sub = format!("AW: {sub}");
        }
        let req = json!({"subject": if sub.is_empty() { "AW:".to_string() } else { sub }, "content": content});
        rest(st, "POST", &format!("v2/messages/{tid}/reply"), &Body::Form(req, files), Some(300)).await?;
        "reply"
    } else {
        // noch nichts von ihr: neue Nachricht, Betreff = Anfang des Textes
        let t = teacher(st, key).await?;
        let Some(pid) = t.as_ref().and_then(|t| t.get("pid")).filter(|v| truthy(v)).cloned() else {
            return Err(ApiError::new(400, format!("{name}: in WebUntis nicht als Empfänger erlaubt")));
        };
        let mut first = py_strip(text.split('\n').next().unwrap_or("")).to_string();
        if first.is_empty() {
            first = files.first().map(|f| f.0.clone()).unwrap_or_default();
        }
        let sub = if first.chars().count() <= 80 { first } else { format!("{}…", head_chars(&first, 77).trim_end()) };
        let req = json!({"subject": sub, "content": content, "recipientOption": "TEACHER", "recipientPersonIds": [pid], "recipientGroupIds": [],
            "requestConfirmation": false, "copyToStudent": false, "forbidReply": false});
        rest(st, "POST", "v2/messages", &Body::Form(req, files), Some(300)).await?;
        "new"
    };
    cache_pop(st, "sent");
    st.bus.publish(&json!({"type": "chat", "id": format!("{PREFIX}{key}"), "title": name, "new": false}));
    Ok(json!({"ok": true, "how": how, "files": n_files}))
}

// ---------------- Neue Nachrichten melden ----------------
/// Alle 2 Minuten (App offen: 30 s) ins Postfach schauen; Neues live an die App und als Meldung ans Handy.
pub async fn run(st: Shared) {
    static WS: OnceLock<Regex> = OnceLock::new();
    loop {
        let mut wait = if st.bus.count() > 0 { 30 } else { 120 };
        if enabled(&st).await {
            let res: ApiResult<()> = async {
                cache_pop(&st, "inbox");
                let items = inbox(&st).await?;
                let raw = db(&st, |s| s.kv_get("untis_seen")).await?;
                let (seen, first): (Vec<Value>, bool) = match serde_json::from_str::<Value>(if raw.is_empty() { "null" } else { &raw }) {
                    Ok(v) => (v.as_array().cloned().unwrap_or_default(), raw.is_empty()),
                    Err(_) => (vec![], true),
                };
                let fresh: Vec<&Value> = items.iter().filter(|m| !seen.contains(m.get("id").unwrap_or(&Value::Null)) && !gb(m, "isMessageRead")).collect();
                let ids: Vec<Value> = items.iter().map(|m| m.get("id").cloned().unwrap_or(Value::Null)).take(300).collect();
                let v = crate::util::dumps(&ids);
                db(&st, move |s| s.kv_set("untis_seen", &v)).await?;
                if !fresh.is_empty() && !first {
                    for m in fresh {
                        let snd = sender(m);
                        let cid = format!("{PREFIX}{}", key_of(&snd));
                        let name = if snd.is_empty() { "WebUntis".to_string() } else { snd };
                        st.bus.publish(&json!({"type": "chat", "id": cid, "title": name, "new": true}));
                        let c2 = cid.clone();
                        if db(&st, move |s| -> crate::store::StoreResult<bool> { Ok(s.has_subs()? && !s.muted(&c2)?) }).await.unwrap_or(false) {
                            hooks::push_new_note(&st, &cid);
                            let body = re(&WS, r"\s+").replace_all(&format!("{} – {}", gs(m, "subject"), gs(m, "contentPreview")), " ").trim_matches(|c| c == ' ' || c == '–').to_string();
                            let body = head_chars(&body, 300).to_string();
                            hooks::push_send(&st, &json!({"chat": cid, "from": cid, "title": head_chars(&format!("{name} (Untis)"), 80), "body": if body.is_empty() { "Neue Nachricht".to_string() } else { body },
                                "unread": 1, "at": when(m), "av": cid}))
                            .await?;
                        }
                    }
                }
                Ok(())
            }
            .await;
            if let Err(e) = res {
                tracing::info!(target: "chats.untis", "WebUntis-Postfach: {}", py_str(&e.detail));
                wait = 300;
            }
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schluessel_und_zeit() {
        assert_eq!(key_of("Müller Anna"), "muller-anna");
        assert_eq!(key_of("  "), "unbekannt");
        assert_eq!(when(&json!({"sentDateTime": "2026-11-16T09:00:00"})), "2026-11-16T08:00:00.000Z");
        assert_eq!(when(&json!({"sentDateTime": "2026-07-16T09:00:00"})), "2026-07-16T07:00:00.000Z");
        assert_eq!(when(&json!({"sentDateTime": "2026-11-16T09:00:00Z"})), "2026-11-16T09:00:00.000Z");
        assert_eq!(when(&json!({"sentDateTime": "kaputt"})), "kaputt");
        assert_eq!(to_html("Mach ich <morgen>\nDanke"), "<p>Mach ich &lt;morgen&gt;<br>Danke</p>");
    }

    #[test]
    fn faecher() {
        let smap: Map<String, Value> = [("PROJ".to_string(), json!("Projektarbeit"))].into_iter().collect();
        assert_eq!(format_tags(&["PROJ (BK2T)".into(), "KL".into(), "X".into()], &smap), vec!["PROJ (Projektarbeit) (BK2T)", "KL (Klassenlehrkraft)", "X"]);
    }
}
