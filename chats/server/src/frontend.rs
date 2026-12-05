//! Die App-Oberfläche ausliefern (der Oberflächen-Teil von main.py): Versions-Hash, `/s/{version}/…` mit langem Cache, `/icons`,
//! `index.html` mit eingesetzten Adressen, `/version`, `/manifest.webmanifest`, `/sw.js` und der SPA-Fallback.
//! Dateien werden wie Starlettes `StaticFiles` ausgeliefert (ETag, Last-Modified, 304, Range, 405 für Nicht-GET) – von Hand gebaut,
//! damit Statuscodes und Kopfzeilen bis ins Kleinste mit Python übereinstimmen (siehe parity/probe_frontend.py).
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use rand::RngCore;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

use crate::config::Settings;
use crate::error::ApiError;
use crate::util::{dumps_compact, py_int, py_strip};

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const ICONS_CACHE: &str = "public, max-age=86400";
const MAX_RANGES: usize = 100;

/// Alles, was Python beim Start der Oberfläche einmal ausrechnet.
pub struct Frontend {
    pub version: String,
    own: PathBuf,
    css: PathBuf,
    fonts: PathBuf,
    js: PathBuf,
    icons: PathBuf,
    /// `index.html` mit den eingesetzten Adressen (wird wie in Python einmal gelesen)
    index_html: String,
}

/// `html.escape(s, quote=True)`
pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// Alle Dateien unter `dir` (Namen als Teile relativ zu `dir`), wie `sorted(d.rglob("*"))` nur Dateien.
fn files_under(dir: &Path) -> Vec<Vec<String>> {
    fn walk(base: &Path, parts: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        let Ok(rd) = std::fs::read_dir(base) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let p = e.path();
            parts.push(name);
            match std::fs::metadata(&p) {
                Ok(m) if m.is_dir() => walk(&p, parts, out),
                Ok(m) if m.is_file() => out.push(parts.clone()),
                _ => {}
            }
            parts.pop();
        }
    }
    let mut out = vec![];
    walk(dir, &mut vec![], &mut out);
    // Python sortiert Path-Objekte nach ihren Teilen (nicht nach dem Text): „a/b“ kommt vor „a-b/x“
    out.sort();
    out
}

/// `frontend_version`: SHA-1 über Pfad und Inhalt aller Dateien, die ersten 10 Hex-Zeichen.
pub fn frontend_version(dirs: &[&Path]) -> String {
    let mut h = Sha1::new();
    for d in dirs {
        for parts in files_under(d) {
            h.update(parts.join("/").as_bytes());
            if let Ok(b) = std::fs::read(parts.iter().fold(d.to_path_buf(), |p, x| p.join(x))) {
                h.update(&b);
            }
        }
    }
    hex::encode(h.finalize())[..10].to_string()
}

/// Python `Path.read_text(encoding="utf8")`: Zeilenenden werden zu „\n“.
fn read_text(p: &Path) -> std::io::Result<String> {
    let s = String::from_utf8_lossy(&std::fs::read(p)?).into_owned();
    Ok(s.replace("\r\n", "\n").replace('\r', "\n"))
}

impl Frontend {
    /// Die Oberfläche laden; `None`, wenn `frontend/chats` fehlt (dann bleiben nur die API-Routen, wie in Python).
    pub fn load(s: &Settings) -> std::io::Result<Option<Self>> {
        let front = &s.frontend_dir;
        let (own, css, fonts, js) = (front.join("chats"), front.join("css"), front.join("fonts"), front.join("js").join("ui"));
        if !own.exists() {
            return Ok(None);
        }
        let version = frontend_version(&[&own, &css, &fonts, &js]);
        let mut index_html = read_text(&own.join("index.html"))?.replace("\"/static/", &format!("\"/s/{version}/"));
        let ida_pub = py_strip(&s.ida_public_url).trim_end_matches('/').to_string();
        if ida_pub.starts_with("https://") {
            // Adresse von IDA für Links aus der App (z. B. „Zur Routine“ bei Nachrichten von Agenten)
            index_html = index_html.replacen("</head>", &format!("<meta name=\"ida-url\" content=\"{}\">\n</head>", html_escape(&ida_pub)), 1);
        }
        let voice = py_strip(&s.voice_public_url).trim_end_matches('/').to_string();
        if voice.starts_with("https://") {
            // Mikrofon-Knopf: öffnet die Live-App und startet das Gespräch
            index_html = index_html.replace("id=\"voicebtn\" hidden", &format!("id=\"voicebtn\" href=\"{}/?start=1\"", html_escape(&voice)));
        }
        let icons = own.join("icons");
        Ok(Some(Self { version, own, css, fonts, js, icons, index_html }))
    }

    /// Alles, was keine API-Route ist (Python: die Mounts, `/version`, `/manifest.webmanifest`, `/sw.js` und der SPA-Fallback).
    pub async fn respond(&self, method: &Method, path: &str, headers: &HeaderMap) -> Response {
        let v = &self.version;
        // alles unter /s/<version>/: ändert sich eine Datei, ändert sich die Adresse – kein Cache liefert Altes
        let mounts: [(String, &Path, &str); 5] = [
            (format!("/s/{v}/shared/css/"), &self.css, IMMUTABLE),
            (format!("/s/{v}/shared/fonts/"), &self.fonts, IMMUTABLE),
            (format!("/s/{v}/shared/js/"), &self.js, IMMUTABLE),
            (format!("/s/{v}/"), &self.own, IMMUTABLE),
            ("/icons/".to_string(), &self.icons, ICONS_CACHE),
        ];
        for (prefix, dir, cache) in mounts {
            if let Some(rest) = path.strip_prefix(prefix.as_str()) {
                return static_file(dir, rest, cache, method, headers).await;
            }
        }
        match path {
            "/version" | "/manifest.webmanifest" | "/sw.js" if *method != Method::GET => ApiError::method_not_allowed("GET").into_response(),
            "/version" => json_response(&json!({"v": v}), "application/json", "no-store"),
            "/manifest.webmanifest" => json_response(&manifest(), "application/manifest+json", "no-cache"),
            "/sw.js" => match read_text(&self.own.join("sw.js")) {
                Ok(t) => text_response(t, "text/javascript; charset=utf-8", "no-cache"),
                Err(e) => ApiError::internal(format!("sw.js: {e}")).into_response(),
            },
            _ if *method != Method::GET => ApiError::method_not_allowed("GET").into_response(),
            _ => {
                let rest = path.strip_prefix('/').unwrap_or(path);
                if rest.starts_with("api/") || rest.starts_with("s/") {
                    return ApiError::new(404, "Nicht gefunden").into_response();
                }
                text_response(self.index_html.clone(), "text/html; charset=utf-8", "no-store")
            }
        }
    }
}

/// Die Manifest-Datei, Wortlaut wie in main.py
fn manifest() -> Value {
    let (icon, rev) = ("/icons", "?v=1");
    json!({
        "id": "/chats-app", "name": "IDA Chats", "short_name": "Chats", "description": "Deine Chats aus Beeper im IDA-Stil",
        "lang": "de", "start_url": "/", "scope": "/", "display": "standalone",
        "background_color": "#000000", "theme_color": "#000000", "categories": ["productivity"],
        "icons": [
            {"src": format!("{icon}/icon-192.png{rev}"), "sizes": "192x192", "type": "image/png", "purpose": "any"},
            {"src": format!("{icon}/icon-512.png{rev}"), "sizes": "512x512", "type": "image/png", "purpose": "any"},
            {"src": format!("{icon}/maskable-192.png{rev}"), "sizes": "192x192", "type": "image/png", "purpose": "maskable"},
            {"src": format!("{icon}/maskable-512.png{rev}"), "sizes": "512x512", "type": "image/png", "purpose": "maskable"},
        ],
    })
}

fn json_response(v: &Value, content_type: &str, cache: &str) -> Response {
    let mut r = Response::new(Body::from(dumps_compact(v)));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap_or(HeaderValue::from_static("application/json")));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_str(cache).unwrap_or(HeaderValue::from_static("no-cache")));
    r
}

fn text_response(body: String, content_type: &str, cache: &str) -> Response {
    let mut r = Response::new(Body::from(body));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap_or(HeaderValue::from_static("text/html; charset=utf-8")));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_str(cache).unwrap_or(HeaderValue::from_static("no-cache")));
    r
}

/// Python `mimetypes.guess_type` für die Endungen, die hier vorkommen können; `text/*` bekommt wie bei Starlette `; charset=utf-8`.
pub fn guess_content_type(path: &Path) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let t = match ext.as_str() {
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "html" | "htm" => "text/html",
        "txt" => "text/plain",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/vnd.microsoft.icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "wasm" => "application/wasm",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    };
    if t.starts_with("text/") {
        format!("{t}; charset=utf-8")
    } else {
        t.to_string()
    }
}

/// Starlette `os.path.normpath(os.path.join(*route_path.split("/")))`: leere und „.“-Teile fallen weg, „..“ hebt den Vorgänger auf.
/// Bleibt ein führendes „..“, liegt der Pfad außerhalb. `None` = außerhalb.
fn normalize(rest: &str) -> Option<Vec<&str>> {
    let mut out: Vec<&str> = vec![];
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            s => out.push(s),
        }
    }
    Some(out)
}

fn not_found() -> Response {
    ApiError::new(404, "Not Found").into_response()
}

struct Stat {
    size: u64,
    mtime: f64,
}

impl Stat {
    fn etag(&self) -> String {
        // md5 über „<mtime als Python-float>-<Größe>“
        use md5::{Digest as _, Md5};
        let base = format!("{:?}-{}", self.mtime, self.size);
        format!("\"{}\"", hex::encode(Md5::digest(base.as_bytes())))
    }

    fn last_modified(&self) -> String {
        let secs = self.mtime.floor() as i64;
        chrono::DateTime::from_timestamp(secs, 0).unwrap_or_default().format("%a, %d %b %Y %H:%M:%S GMT").to_string()
    }
}

fn rfc2822_ts(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc2822(s.trim()).ok().map(|d| d.timestamp())
}

/// Starlette `StaticFiles.is_not_modified`
fn is_not_modified(etag: &str, last_modified: &str, req: &HeaderMap) -> bool {
    if let Some(inm) = req.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if inm.split(',').any(|t| t.trim_matches(|c| c == ' ' || c == 'W' || c == '/') == etag) {
            return true;
        }
    }
    if let (Some(ims), Some(lm)) = (req.get(header::IF_MODIFIED_SINCE).and_then(|v| v.to_str().ok()).and_then(rfc2822_ts), rfc2822_ts(last_modified)) {
        if ims >= lm {
            return true;
        }
    }
    false
}

enum RangeError {
    Malformed(&'static str),
    NotSatisfiable(u64),
}

/// Starlette `FileResponse._parse_ranges`
fn parse_ranges(range: &str, size: u64) -> Vec<(i128, i128)> {
    let mut out = vec![];
    let size = i128::from(size);
    for part in range.split(',') {
        let part = part.trim();
        if part.is_empty() || part == "-" {
            continue;
        }
        let Some((s, e)) = part.split_once('-') else { continue };
        let (s, e) = (s.trim(), e.trim());
        let num = |x: &str| py_int(&Value::String(x.to_string()));
        let start = if s.is_empty() {
            match num(e) {
                Some(n) => (size - n).max(0),
                None => continue,
            }
        } else {
            match num(s) {
                Some(n) => n,
                None => continue,
            }
        };
        let end = if !s.is_empty() && !e.is_empty() {
            match num(e) {
                Some(n) if n < size => n + 1,
                Some(_) => size,
                None => continue,
            }
        } else {
            size
        };
        out.push((start, end));
    }
    out
}

/// Starlette `FileResponse._parse_range_header`
fn parse_range_header(h: &str, size: u64) -> Result<Vec<(u64, u64)>, RangeError> {
    let (units, range) = h.split_once('=').ok_or(RangeError::Malformed("Malformed range header."))?;
    if units.trim().to_lowercase() != "bytes" {
        return Err(RangeError::Malformed("Only support bytes range"));
    }
    if range.matches(',').count() + 1 > MAX_RANGES {
        return Ok(vec![]);
    }
    let mut ranges = parse_ranges(range, size);
    if ranges.is_empty() {
        return Err(RangeError::Malformed("Range header: range must be requested"));
    }
    if ranges.iter().any(|(s, _)| !(0..i128::from(size)).contains(s)) {
        return Err(RangeError::NotSatisfiable(size));
    }
    if ranges.iter().any(|(s, e)| s >= e) {
        return Err(RangeError::Malformed("Range header: start must be less than end"));
    }
    if ranges.len() > 1 {
        // überlappende Bereiche zusammenfassen
        ranges.sort();
        let mut merged: Vec<(i128, i128)> = vec![];
        for (s, e) in ranges {
            match merged.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => merged.push((s, e)),
            }
        }
        ranges = merged;
    }
    Ok(ranges.into_iter().map(|(s, e)| (s as u64, e as u64)).collect())
}

fn plain(status: u16, body: &str, extra: Option<(&'static str, String)>) -> Response {
    let mut r = Response::new(Body::from(body.to_string()));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    r.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
    if let Some((k, v)) = extra {
        if let Ok(v) = HeaderValue::from_str(&v) {
            r.headers_mut().insert(HeaderName::from_static(k), v);
        }
    }
    r
}

/// Starlette `StaticFiles` + `Static` aus main.py: GET/HEAD, ETag, 304, Range; `cache-control` nur bei 200 und 206 (Fehler aus dem
/// Mount tragen keinen Cache-Kopf, 304 trägt `no-cache`).
async fn static_file(dir: &Path, rest: &str, cache: &str, method: &Method, req: &HeaderMap) -> Response {
    if *method != Method::GET && *method != Method::HEAD {
        return ApiError::method_not_allowed("GET, HEAD").into_response();
    }
    if rest.contains('\0') || rest.starts_with('\\') {
        return not_found();
    }
    let Some(parts) = normalize(rest) else { return not_found() };
    let joined = parts.iter().fold(dir.to_path_buf(), |p, x| p.join(x));
    let (dir, joined) = (dir.to_path_buf(), joined);
    let found = tokio::task::spawn_blocking(move || -> Result<Option<(PathBuf, Stat)>, std::io::Error> {
        let (Ok(real), Ok(base)) = (std::fs::canonicalize(&joined), std::fs::canonicalize(&dir)) else { return Ok(None) };
        if !real.starts_with(&base) {
            return Ok(None); // nicht aus dem Ordner ausbrechen lassen
        }
        let m = std::fs::metadata(&real)?;
        if !m.is_file() {
            return Ok(None);
        }
        let mtime = m.modified()?.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as f64 + f64::from(d.subsec_nanos()) * 1e-9).unwrap_or(0.0);
        Ok(Some((real, Stat { size: m.len(), mtime })))
    })
    .await;
    let (path, st) = match found {
        Ok(Ok(Some(x))) => x,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => return ApiError::new(401, "Unauthorized").into_response(),
        _ => return not_found(),
    };
    let (etag, lm) = (st.etag(), st.last_modified());
    let hv = |s: &str| HeaderValue::from_str(s).unwrap_or(HeaderValue::from_static(""));
    if is_not_modified(&etag, &lm, req) {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::NOT_MODIFIED;
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        r.headers_mut().insert(header::ETAG, hv(&etag));
        return r;
    }
    let ct = guess_content_type(&path);
    let mut base = HeaderMap::new();
    base.insert(header::CONTENT_TYPE, hv(&ct));
    base.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    base.insert(header::LAST_MODIFIED, hv(&lm));
    base.insert(header::ETAG, hv(&etag));
    base.insert(header::CACHE_CONTROL, hv(cache));
    let head_only = *method == Method::HEAD;
    let respond = |status: StatusCode, mut headers: HeaderMap, body: Vec<u8>| {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
        let mut r = Response::new(if head_only { Body::empty() } else { Body::from(body) });
        *r.status_mut() = status;
        *r.headers_mut() = headers;
        r
    };
    let head_len = |status: StatusCode, mut headers: HeaderMap, len: u64| {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        let mut r = Response::new(Body::empty());
        *r.status_mut() = status;
        *r.headers_mut() = headers;
        r
    };
    // Range gilt nur, wenn kein If-Range da ist oder er auf diese Fassung passt
    let http_range = req.get(header::RANGE).and_then(|v| v.to_str().ok());
    let if_range_ok = match req.get(header::IF_RANGE).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(r) => !r.starts_with("W/") && (r == lm || r == etag),
    };
    let ranges = match (http_range, if_range_ok) {
        (Some(h), true) => match parse_range_header(h, st.size) {
            Ok(r) => r,
            Err(RangeError::Malformed(msg)) => return plain(400, msg, None),
            Err(RangeError::NotSatisfiable(n)) => return plain(416, "", Some(("content-range", format!("bytes */{n}")))),
        },
        _ => vec![],
    };
    if ranges.is_empty() {
        if head_only {
            return head_len(StatusCode::OK, base, st.size);
        }
        return match tokio::fs::read(&path).await {
            Ok(b) => respond(StatusCode::OK, base, b),
            Err(_) => not_found(),
        };
    }
    let wanted = ranges.len();
    if wanted == 1 {
        let (s, e) = ranges[0];
        base.insert(header::CONTENT_RANGE, hv(&format!("bytes {s}-{}/{}", e - 1, st.size)));
        if head_only {
            return head_len(StatusCode::PARTIAL_CONTENT, base, e - s);
        }
        return match tokio::fs::read(&path).await {
            Ok(b) => respond(StatusCode::PARTIAL_CONTENT, base, b.get(s as usize..e as usize).unwrap_or_default().to_vec()),
            Err(_) => not_found(),
        };
    }
    // mehrere Bereiche: multipart/byteranges
    let mut tok = [0u8; 13];
    rand::thread_rng().fill_bytes(&mut tok);
    let boundary = hex::encode(tok);
    let data = if head_only { vec![] } else { tokio::fs::read(&path).await.unwrap_or_default() };
    let mut body: Vec<u8> = vec![];
    let mut total: u64 = 4 + boundary.len() as u64;
    for (s, e) in &ranges {
        let head = format!("--{boundary}\r\nContent-Type: {ct}\r\nContent-Range: bytes {s}-{}/{}\r\n\r\n", e - 1, st.size);
        total += head.len() as u64 + (e - s) + 2;
        if !head_only {
            body.extend_from_slice(head.as_bytes());
            body.extend_from_slice(data.get(*s as usize..*e as usize).unwrap_or_default());
            body.extend_from_slice(b"\r\n");
        }
    }
    body.extend_from_slice(format!("--{boundary}--").as_bytes());
    base.insert(header::CONTENT_TYPE, hv(&format!("multipart/byteranges; boundary={boundary}")));
    if head_only {
        return head_len(StatusCode::PARTIAL_CONTENT, base, total);
    }
    respond(StatusCode::PARTIAL_CONTENT, base, body)
}

/// Pfad aus der Anfrage wie ASGI ihn liefert: prozent-dekodiert.
pub fn decode_path(raw: &str) -> String {
    percent_decode_str(raw).decode_utf8_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normpath_wie_python() {
        assert_eq!(normalize("app.js"), Some(vec!["app.js"]));
        assert_eq!(normalize("/app.js"), Some(vec!["app.js"]));
        assert_eq!(normalize("a//b/./c"), Some(vec!["a", "b", "c"]));
        assert_eq!(normalize("a/../b"), Some(vec!["b"]));
        assert_eq!(normalize("../x"), None);
        assert_eq!(normalize(""), Some(vec![]));
    }

    #[test]
    fn bereiche() {
        let p = |h: &str| parse_range_header(h, 100);
        assert_eq!(p("bytes=0-9").ok(), Some(vec![(0, 10)]));
        assert_eq!(p("bytes=5-").ok(), Some(vec![(5, 100)]));
        assert_eq!(p("bytes=-5").ok(), Some(vec![(95, 100)]));
        assert_eq!(p("bytes=0-0,5-9").ok(), Some(vec![(0, 1), (5, 10)]));
        assert_eq!(p("bytes=0-5,3-9").ok(), Some(vec![(0, 10)]));
        assert_eq!(p("bytes=0-9999").ok(), Some(vec![(0, 100)]));
        assert!(matches!(p("bytes=100-"), Err(RangeError::NotSatisfiable(100))));
        assert!(matches!(p("bytes=9-3"), Err(RangeError::Malformed("Range header: start must be less than end"))));
        assert!(matches!(p("items=0-3"), Err(RangeError::Malformed("Only support bytes range"))));
        assert!(matches!(p("kaputt"), Err(RangeError::Malformed("Malformed range header."))));
        assert!(matches!(p("bytes=x-y"), Err(RangeError::Malformed("Range header: range must be requested"))));
    }

    #[test]
    fn nicht_veraendert() {
        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, HeaderValue::from_static("W/\"abc\", \"def\""));
        assert!(is_not_modified("\"def\"", "Thu, 01 Jan 1970 00:00:00 GMT", &h));
        assert!(!is_not_modified("\"xyz\"", "Thu, 01 Jan 1970 00:00:00 GMT", &h));
        let mut h = HeaderMap::new();
        h.insert(header::IF_MODIFIED_SINCE, HeaderValue::from_static("Fri, 02 Jan 1970 00:00:00 GMT"));
        assert!(is_not_modified("\"x\"", "Thu, 01 Jan 1970 00:00:00 GMT", &h));
    }

    #[test]
    fn inhaltstypen() {
        assert_eq!(guess_content_type(Path::new("a.js")), "text/javascript; charset=utf-8");
        assert_eq!(guess_content_type(Path::new("a.woff2")), "font/woff2");
        assert_eq!(guess_content_type(Path::new("a")), "application/octet-stream");
    }

    #[test]
    fn html_ersetzen() {
        assert_eq!(html_escape("a&b<c>\"d'"), "a&amp;b&lt;c&gt;&quot;d&#x27;");
    }
}
