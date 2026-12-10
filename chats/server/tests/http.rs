//! Oberfläche und `health` über den echten Router (ohne Netz) und über das gestartete Binary.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::response::Response;
use ida_chats::app;
use ida_chats::clock::Clock;
use ida_chats::config::Settings;
use ida_chats::db::Db;
use ida_chats::frontend::{frontend_version, Frontend};
use ida_chats::state::{AppState, Shared};
use ida_chats::store::Store;
use tower::ServiceExt;

/// Eine kleine Oberfläche in einem Temp-Ordner
fn make_frontend(root: &Path) {
    let w = |p: &str, c: &str| {
        let f = root.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, c).unwrap();
    };
    w("chats/index.html", "<html><head><title>Chats</title>\r\n<link href=\"/static/app.css\"></head><body><a id=\"voicebtn\" hidden></a><script src=\"/static/app.js\"></script></body></html>");
    w("chats/app.js", "console.log(1);\n");
    w("chats/app.css", "body{}\n");
    w("chats/sw.js", "// sw\r\nself.x = 1;\r\n");
    w("chats/icons/icon-192.png", "PNG");
    w("css/tokens.css", ":root{}\n");
    w("fonts/f.woff2", "WOFF");
    w("js/ui/dom.js", "export {}\n");
    // Namen, bei denen die Sortierreihenfolge zählt (Python sortiert nach Pfadteilen, nicht nach Text)
    w("chats/a/b.js", "1");
    w("chats/a-b/x.js", "2");
    w("chats/B.js", "3");
    w("chats/a.js", "4");
}

fn state(root: &Path, data: &Path, extra: &[(&str, &str)]) -> Shared {
    let mut vars: std::collections::HashMap<String, String> =
        [("frontend_dir", root.to_str().unwrap()), ("data_dir", data.to_str().unwrap())].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    for (k, v) in extra {
        vars.insert(k.to_string(), v.to_string());
    }
    let settings = Arc::new(Settings::from_map(&vars).unwrap());
    let clock = Clock::new();
    let store = Arc::new(Store::new(Db::open(&settings.data_dir).unwrap(), clock.clone()));
    let frontend = Frontend::load(&settings).unwrap();
    Arc::new(AppState::new(settings, store, clock, frontend))
}

async fn req(st: &Shared, method: Method, path: &str, headers: &[(&str, &str)]) -> (Response, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app::router(st.clone()).oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = to_bytes(body, 1 << 24).await.unwrap().to_vec();
    (Response::from_parts(parts, Body::empty()), bytes)
}

fn h(r: &Response, k: &str) -> String {
    r.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

#[tokio::test]
async fn health_wie_python() {
    let (tmp, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    make_frontend(tmp.path());
    let st = state(tmp.path(), data.path(), &[]);
    let (r, b) = req(&st, Method::GET, "/api/v1/health", &[]).await;
    assert_eq!((r.status(), h(&r, "content-type"), b.as_slice()), (StatusCode::OK, "application/json".into(), br#"{"ok":true}"#.as_slice()));
    // FastAPI nimmt für @router.get kein HEAD an
    for m in [Method::HEAD, Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
        let (r, b) = req(&st, m.clone(), "/api/v1/health", &[]).await;
        assert_eq!(r.status(), 405, "{m}");
        assert_eq!(h(&r, "allow"), "GET");
        if m != Method::HEAD {
            assert_eq!(b, br#"{"detail":"Method Not Allowed"}"#);
        }
    }
}

#[tokio::test]
async fn oberflaeche_wie_python() {
    let (tmp, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    make_frontend(tmp.path());
    let st = state(tmp.path(), data.path(), &[("ida_public_url", " https://ida.example/// "), ("voice_public_url", "https://live.example/x&y/")]);
    let ver = st.frontend.as_ref().unwrap().version.clone();
    assert_eq!(ver.len(), 10);

    let (r, b) = req(&st, Method::GET, "/chat/1", &[]).await;
    let html = String::from_utf8(b).unwrap();
    assert_eq!((r.status(), h(&r, "cache-control"), h(&r, "content-type")), (StatusCode::OK, "no-store".into(), "text/html; charset=utf-8".into()));
    assert!(html.contains(&format!("href=\"/s/{ver}/app.css\"")) && !html.contains("/static/"));
    assert!(html.contains("<meta name=\"ida-url\" content=\"https://ida.example\">\n</head>"), "{html}");
    assert!(html.contains("id=\"voicebtn\" href=\"https://live.example/x&amp;y/?start=1\""), "{html}");
    assert!(!html.contains('\r'));
    // ohne IDA-/Live-Adresse bleibt es, wie es ist
    let st2 = state(tmp.path(), data.path(), &[("ida_public_url", "http://unsicher")]);
    let (_, b) = req(&st2, Method::GET, "/", &[]).await;
    let html = String::from_utf8(b).unwrap();
    assert!(!html.contains("ida-url") && html.contains("id=\"voicebtn\" hidden"));

    let (r, b) = req(&st, Method::GET, "/version", &[]).await;
    assert_eq!(
        (h(&r, "cache-control"), h(&r, "content-type"), String::from_utf8(b).unwrap()),
        ("no-store".into(), "application/json".into(), format!("{{\"v\":\"{ver}\"}}"))
    );
    let (r, b) = req(&st, Method::GET, "/manifest.webmanifest", &[]).await;
    assert_eq!((h(&r, "content-type"), h(&r, "cache-control")), ("application/manifest+json".into(), "no-cache".into()));
    let m: serde_json::Value = serde_json::from_slice(&b).unwrap();
    assert_eq!((m["short_name"].as_str(), m["display"].as_str(), m["icons"].as_array().map(Vec::len)), (Some("Chats"), Some("standalone"), Some(4)));
    assert_eq!(m["icons"][2]["src"], "/icons/maskable-192.png?v=1");
    let (r, b) = req(&st, Method::GET, "/sw.js", &[]).await;
    assert_eq!(
        (h(&r, "content-type"), h(&r, "cache-control"), b.as_slice()),
        ("text/javascript; charset=utf-8".into(), "no-cache".into(), b"// sw\nself.x = 1;\n".as_slice())
    );

    // Dateien: langer Cache, ETag, 304, Bereiche
    let (r, b) = req(&st, Method::GET, &format!("/s/{ver}/app.js"), &[]).await;
    assert_eq!(
        (r.status(), h(&r, "cache-control"), h(&r, "content-type"), h(&r, "accept-ranges"), b.as_slice()),
        (
            StatusCode::OK,
            "public, max-age=31536000, immutable".into(),
            "text/javascript; charset=utf-8".into(),
            "bytes".into(),
            b"console.log(1);\n".as_slice()
        )
    );
    let etag = h(&r, "etag");
    assert!(etag.starts_with('"') && etag.len() == 34 && !h(&r, "last-modified").is_empty());
    let (r, b) = req(&st, Method::GET, &format!("/s/{ver}/app.js"), &[("if-none-match", &etag)]).await;
    assert_eq!((r.status(), h(&r, "cache-control"), h(&r, "etag"), b.len()), (StatusCode::NOT_MODIFIED, "no-cache".into(), etag.clone(), 0));
    let (r, b) = req(&st, Method::GET, &format!("/s/{ver}/app.js"), &[("range", "bytes=0-6")]).await;
    assert_eq!((r.status(), h(&r, "content-range"), b.as_slice()), (StatusCode::PARTIAL_CONTENT, "bytes 0-6/16".into(), b"console".as_slice()));
    let (r, b) = req(&st, Method::GET, &format!("/s/{ver}/app.js"), &[("range", "bytes=0-1,4-5")]).await;
    assert_eq!(r.status(), 206);
    assert!(h(&r, "content-type").starts_with("multipart/byteranges; boundary="));
    assert_eq!(h(&r, "content-length"), b.len().to_string());
    let (r, _) = req(&st, Method::GET, &format!("/s/{ver}/app.js"), &[("range", "bytes=99-")]).await;
    assert_eq!((r.status(), h(&r, "content-range")), (StatusCode::RANGE_NOT_SATISFIABLE, "bytes */16".into()));
    let (r, b) = req(&st, Method::GET, &format!("/s/{ver}/app.js"), &[("range", "items=1-2")]).await;
    assert_eq!((r.status(), b.as_slice()), (StatusCode::BAD_REQUEST, b"Only support bytes range".as_slice()));
    let (r, b) = req(&st, Method::HEAD, &format!("/s/{ver}/app.js"), &[]).await;
    assert_eq!((r.status(), h(&r, "content-length"), b.len()), (StatusCode::OK, "16".into(), 0));
    // die gemeinsamen Ordner und die Icons
    for (p, ct, cache) in [
        (format!("/s/{ver}/shared/css/tokens.css"), "text/css; charset=utf-8", "public, max-age=31536000, immutable"),
        (format!("/s/{ver}/shared/fonts/f.woff2"), "font/woff2", "public, max-age=31536000, immutable"),
        (format!("/s/{ver}/shared/js/dom.js"), "text/javascript; charset=utf-8", "public, max-age=31536000, immutable"),
        (format!("/s/{ver}//a/b.js"), "text/javascript; charset=utf-8", "public, max-age=31536000, immutable"),
        ("/icons/icon-192.png".to_string(), "image/png", "public, max-age=86400"),
    ] {
        let (r, _) = req(&st, Method::GET, &p, &[]).await;
        assert_eq!((r.status(), h(&r, "content-type"), h(&r, "cache-control")), (StatusCode::OK, ct.into(), cache.into()), "{p}");
    }
    // Fehler im Mount: JSON „Not Found“ ohne Cache-Kopf; falsche Version und alles andere unter /s/ und /api/: „Nicht gefunden“
    for p in [
        format!("/s/{ver}/nichtda.js"),
        format!("/s/{ver}/"),
        format!("/s/{ver}/a"),
        format!("/s/{ver}/%2e%2e/index.html"),
        format!("/s/{ver}/a%00b"),
        "/icons/".to_string(),
        "/icons/x.png".to_string(),
    ] {
        let (r, b) = req(&st, Method::GET, &p, &[]).await;
        assert_eq!((r.status(), h(&r, "cache-control"), b.as_slice()), (StatusCode::NOT_FOUND, "".into(), br#"{"detail":"Not Found"}"#.as_slice()), "{p}");
    }
    for p in ["/s/0000000000/app.js", "/s/x", "/s/", &format!("/s/{ver}"), "/api/nope", "/api/", "/api/v1/gibtsnicht"] {
        // /api/v1/chats ist seit Phase 2a eine Route
        let (r, b) = req(&st, Method::GET, p, &[]).await;
        assert_eq!((r.status(), b.as_slice()), (StatusCode::NOT_FOUND, br#"{"detail":"Nicht gefunden"}"#.as_slice()), "{p}");
    }
    // /icons ohne Schrägstrich ist keine Mount-Adresse: es greift der SPA-Fallback
    let (r, _) = req(&st, Method::GET, "/icons", &[]).await;
    assert_eq!(r.status(), 200);
    // andere Methoden: 405 mit Allow
    for (m, p, allow) in [
        (Method::POST, "/".to_string(), "GET"),
        (Method::HEAD, "/version".to_string(), "GET"),
        (Method::PUT, "/api/nope".to_string(), "GET"),
        (Method::POST, format!("/s/{ver}/app.js"), "GET, HEAD"),
        (Method::DELETE, "/icons/icon-192.png".to_string(), "GET, HEAD"),
    ] {
        let (r, b) = req(&st, m.clone(), &p, &[]).await;
        assert_eq!((r.status(), h(&r, "allow")), (StatusCode::METHOD_NOT_ALLOWED, allow.into()), "{m} {p}");
        if m != Method::HEAD {
            assert_eq!(b, br#"{"detail":"Method Not Allowed"}"#);
        }
    }
}

#[tokio::test]
async fn ohne_oberflaeche_gibt_es_nur_die_api() {
    let (tmp, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let st = state(tmp.path(), data.path(), &[]);
    assert!(st.frontend.is_none());
    let (r, b) = req(&st, Method::GET, "/", &[]).await;
    assert_eq!((r.status(), b.as_slice()), (StatusCode::NOT_FOUND, br#"{"detail":"Not Found"}"#.as_slice()));
    let (r, _) = req(&st, Method::GET, "/api/v1/health", &[]).await;
    assert_eq!(r.status(), 200);
}

/// Neu in Rust: „Zusammenfassen“ – Grenzen, ohne IDA, Weitergabe an IDA und „kein Modell frei“
#[tokio::test]
async fn neue_nachrichten_zusammenfassen() {
    use serde_json::{json, Value};
    const PATH: &str = "/api/v1/korrektur/zusammenfassung";
    async fn post(st: &Shared, body: Value) -> (u16, Value) {
        let rq = Request::post(PATH).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
        let r = app::router(st.clone()).oneshot(rq).await.unwrap();
        (r.status().as_u16(), serde_json::from_slice(&to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap())
    }
    // Ersatz für IDA: gibt zurück, was ankam; bei „voll“ ist kein Modell frei
    let ida = axum::Router::new().route(
        PATH,
        axum::routing::post(|body: String| async move {
            let b: Value = serde_json::from_str(&body).unwrap();
            let ok = b["name"] != "voll";
            json!({"ok": ok, "kurz": b["neu"][0]["at"], "punkte": [{"text": b["neu"][0]["who"], "nr": [1]}], "fragen": [{"text": b["me"], "nr": []}], "model": "Haiku"}).to_string()
        }),
    );
    let lis = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", lis.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(lis, ida).await.unwrap() });

    let (tmp, data, data2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    make_frontend(tmp.path());
    let st = state(tmp.path(), data.path(), &[("ida_url", &url)]);
    let ohne = state(tmp.path(), data2.path(), &[("ida_url", "")]);
    let m = json!({"who": "Ferit", "at": "Do., 09:41", "text": "Treffen um 18 Uhr"});

    let (_, b) = req(&st, Method::GET, PATH, &[]).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap(), json!({"zusammenfassung": true}));
    let (_, b) = req(&ohne, Method::GET, PATH, &[]).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap(), json!({"zusammenfassung": false}));

    let (s, d) = post(&st, json!({"name": "Gruppe", "me": "Simon", "neu": [m]})).await;
    assert_eq!((s, d), (200, json!({"kurz": "Do., 09:41", "punkte": [{"text": "Ferit", "nr": [1]}], "fragen": [{"text": "Simon", "nr": []}], "model": "Haiku"})));
    assert_eq!(post(&st, json!({"name": "voll", "neu": [m]})).await.0, 503);
    assert_eq!(post(&ohne, json!({"neu": [m]})).await.0, 409);
    assert_eq!(post(&st, json!({"neu": []})).await.0, 400);
    assert_eq!(post(&st, json!({"neu": vec![m.clone(); 201]})).await.0, 422);
    assert_eq!(post(&st, json!({"neu": [{"text": "x".repeat(1001)}]})).await.0, 422);
}

#[tokio::test]
async fn spaeter_antworten_und_warten() {
    use serde_json::{json, Value};
    async fn put(st: &Shared, id: &str, body: Value) -> (u16, Value) {
        let rq = Request::put(format!("/api/v1/chats/{id}/flag")).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
        let r = app::router(st.clone()).oneshot(rq).await.unwrap();
        (r.status().as_u16(), serde_json::from_slice(&to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null))
    }
    let (tmp, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    make_frontend(tmp.path());
    let st = state(tmp.path(), data.path(), &[]);
    let (_, b) = req(&st, Method::GET, "/api/v1/flags", &[]).await;
    assert_eq!(serde_json::from_slice::<Value>(&b).unwrap(), json!({"items": []}));
    let (s, d) = put(&st, "!a:beeper.local", json!({"kind": "later", "title": "Ferit", "network": "whatsapp"})).await;
    assert_eq!((s, d["items"][0]["id"].clone(), d["items"][0]["kind"].clone(), d["items"][0]["title"].clone()), (200, json!("!a:beeper.local"), json!("later"), json!("Ferit")));
    assert!(d["items"][0]["at"].as_f64().unwrap() > 0.0);
    // dieselbe Chat-ID wechselt die Liste, statt doppelt drin zu stehen
    let (_, d) = put(&st, "!a:beeper.local", json!({"kind": "wait", "text": "Kommst du morgen?"})).await;
    assert_eq!((d["items"].as_array().unwrap().len(), d["items"][0]["kind"].clone(), d["items"][0]["text"].clone()), (1, json!("wait"), json!("Kommst du morgen?")));
    assert_eq!(put(&st, "!a:beeper.local", json!({"kind": "bald"})).await.0, 400);
    assert_eq!(put(&st, "a%20b", json!({"kind": "later"})).await.0, 400);
    let (_, d) = put(&st, "!a:beeper.local", json!({"kind": ""})).await;
    assert_eq!(d, json!({"items": []}));
}

#[tokio::test]
async fn aenderungen_machen_die_liste_ungueltig() {
    let (tmp, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    make_frontend(tmp.path());
    let st = state(tmp.path(), data.path(), &[]);
    st.list.clean.store(true, Ordering::SeqCst);
    let gen = || st.list.generation.load(Ordering::SeqCst);
    req(&st, Method::GET, "/api/v1/chats", &[]).await;
    req(&st, Method::POST, "/api/v1/ui", &[]).await;
    req(&st, Method::POST, "/api/v1/chats/abc/name", &[]).await;
    req(&st, Method::POST, "/version", &[]).await;
    assert_eq!((gen(), st.list.clean.load(Ordering::SeqCst)), (0, true));
    req(&st, Method::POST, "/api/v1/chats/abc/send", &[]).await;
    assert_eq!((gen(), st.list.clean.load(Ordering::SeqCst)), (2, false)); // vorher und nachher
    req(&st, Method::DELETE, "/api/v1/chats/abc/pin", &[]).await;
    assert_eq!(gen(), 4);
}

#[test]
fn versions_hash_wie_python() {
    let Some(python) = ["CHATS_PYTHON"]
        .iter()
        .find_map(|k| std::env::var(k).ok())
        .or_else(|| Path::new("/data/projects/.venv-chats/bin/python").exists().then(|| "/data/projects/.venv-chats/bin/python".to_string()))
    else {
        eprintln!("ÜBERSPRUNGEN: kein Python gefunden (CHATS_PYTHON setzen)");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    make_frontend(tmp.path());
    let f = tmp.path();
    let mine = frontend_version(&[&f.join("chats"), &f.join("css"), &f.join("fonts"), &f.join("js/ui")]);
    let code = "import sys; from pathlib import Path; from app.main import frontend_version as v; f = Path(sys.argv[1]); print(v(f/'chats', f/'css', f/'fonts', f/'js'/'ui'))";
    let chats = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let out = Command::new(&python)
        .current_dir(&chats)
        .env("DATA_DIR", tmp.path().join("d"))
        .env("PYTHONPATH", &chats)
        .args(["-c", code, f.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), mine);
    // und die echte Oberfläche des Repos
    let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../frontend");
    let mine = frontend_version(&[&real.join("chats"), &real.join("css"), &real.join("fonts"), &real.join("js/ui")]);
    let out = Command::new(&python)
        .current_dir(&chats)
        .env("DATA_DIR", tmp.path().join("d"))
        .env("PYTHONPATH", &chats)
        .args(["-c", code, real.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), mine);
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn http_get(port: u16, path: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}

#[test]
fn binary_startet_und_liefert_die_oberflaeche() {
    let (tmp, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    make_frontend(tmp.path());
    let port = free_port();
    let child = Command::new(env!("CARGO_BIN_EXE_ida-chats"))
        .args(["--host", "127.0.0.1", "--port", &port.to_string()])
        .env("FRONTEND_DIR", tmp.path())
        .env("DATA_DIR", data.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _server = Server(child);
    let mut up = false;
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            up = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(up, "Server kam nicht hoch");
    let r = http_get(port, "/api/v1/health");
    assert!(r.starts_with("HTTP/1.1 200") && r.ends_with("{\"ok\":true}"), "{r}");
    let r = http_get(port, "/");
    assert!(r.starts_with("HTTP/1.1 200") && r.contains("<title>Chats</title>"), "{r}");
    // Healthcheck des Binarys selbst
    let ok = Command::new(env!("CARGO_BIN_EXE_ida-chats")).args(["--health", &port.to_string()]).status().unwrap();
    assert!(ok.success());
    // chats.db liegt im Datenordner
    assert!(data.path().join("chats.db").exists());
    drop(_server);
    let down = Command::new(env!("CARGO_BIN_EXE_ida-chats")).args(["--health", &port.to_string()]).status().unwrap();
    assert!(!down.success());
}

#[test]
fn falsche_einstellung_beendet_mit_fehler() {
    let out = Command::new(env!("CARGO_BIN_EXE_ida-chats")).env("LIVE_WS", "vielleicht").env("DATA_DIR", tempfile::tempdir().unwrap().path()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("live_ws"));
}

/// „Warte auf Antwort“: Lesebestätigung wird einmal gemeldet, der Chat bleibt auf der Liste, bis eine Antwort kam.
#[tokio::test]
async fn warten_meldet_gelesen() {
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let iso = |plus: i64| (chrono::Utc::now() + chrono::Duration::seconds(plus)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let own = |seen: Value| json!({"id": "1", "type": "TEXT", "text": "Kommst du?", "isSender": true, "senderID": "@me:x", "timestamp": iso(-60), "seen": seen});
    let msgs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![own(json!({}))]));
    let m2 = msgs.clone();
    let beeper = axum::Router::new()
        .route("/v1/chats/{id}/messages", axum::routing::get(move || async move { json!({"items": *m2.lock().unwrap(), "hasMore": false}).to_string() }))
        .route("/v1/chats", axum::routing::get(|| async { json!({"items": [{"id": "c1", "type": "single"}], "hasMore": false}).to_string() }));
    let lis = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", lis.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(lis, beeper).await.unwrap() });

    let (tmp, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    make_frontend(tmp.path());
    let st = state(tmp.path(), data.path(), &[("beeper_api_url", &url), ("beeper_mcp_token", "tok")]);
    let rq = Request::put("/api/v1/chats/c1/flag").header("content-type", "application/json").body(Body::from(r#"{"kind":"wait","title":"Max"}"#)).unwrap();
    assert_eq!(app::router(st.clone()).oneshot(rq).await.unwrap().status(), 200);
    let item = || ida_chats::flags::items(&st).unwrap().first().cloned().unwrap_or(Value::Null);
    let noted = || st.push.noted.lock().unwrap().remove("c1").is_some();

    ida_chats::flags::round(&st, &mut HashMap::new()).await;
    assert_eq!((item()["read_msg"].clone(), noted()), (json!(0.0), false)); // geprüft, ungelesen
    *msgs.lock().unwrap() = vec![own(json!({"@max:x": iso(5)}))];
    ida_chats::flags::round(&st, &mut HashMap::new()).await;
    assert!(noted() && item()["read_at"].as_f64().unwrap() > 0.0 && item()["kind"] == "wait"); // gemeldet, bleibt stehen
    ida_chats::flags::round(&st, &mut HashMap::new()).await;
    assert!(!noted()); // nur einmal
    msgs.lock().unwrap().push(json!({"id": "2", "type": "TEXT", "text": "Ja", "isSender": false, "senderID": "@max:x", "timestamp": iso(10)}));
    ida_chats::flags::round(&st, &mut HashMap::new()).await;
    assert!(!noted() && item()["kind"] == "wait"); // Antwort da: die App zeigt sie, bis der Chat geöffnet wird
    msgs.lock().unwrap().push(json!({"id": "3", "type": "TEXT", "text": "Gut", "isSender": true, "senderID": "@me:x", "timestamp": iso(20)}));
    ida_chats::flags::round(&st, &mut HashMap::new()).await;
    assert_eq!(item(), Value::Null); // woanders schon zurückgeschrieben: heraus
}
