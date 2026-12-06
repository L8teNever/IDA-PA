//! Benachrichtigungen aufs Handy (Umbau von `chats/app/push.py`): Web Push (VAPID, Verschlüsselung nach RFC 8291 „aes128gcm“) für
//! Browser, Firebase Cloud Messaging für die Android-App, Stummschalten, „automatisch gelesen“ und die Einstellungen für alle Geräte.
//! Die Lese-Hilfen (`mutes`, `muted`, `has_subs`, `autoread_of`, `pref_*`, `kv_*`) liegen in `store/kv.rs`.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::response::Response;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use futures_util::future::join_all;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use regex::Regex;
use rusqlite::params;
use serde_json::{json, Map, Value};

use crate::api::{db, json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::state::Shared;
use crate::store::{Store, StoreResult};
use crate::util::{py_str, truthy};

pub const FCM_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
pub const AUTOREAD: [&str; 2] = ["open", "always"];
pub const CHAT_AUTOREAD: [&str; 3] = ["open", "always", "off"];
/// Ein/Aus-Einstellungen mit Standardwert (Reihenfolge wie `push.PREFS`)
pub const PREFS: [(&str, bool); 8] = [
    ("snaps_quiet", false),
    ("snap_join", true),
    ("stt_local", false),
    ("stt_auto", false),
    ("mail_codes", false),
    ("auto_keep", false),
    ("wa_typing_push", true),
    ("auto_tidy", true),
];
/// Text-Einstellungen mit Standardwert (`push.STR_PREFS`)
pub const STR_PREFS: [(&str, &str); 3] = [("stt_cf", ""), ("snap_seen", "open"), ("keys", "")];
const MAX_JSON: usize = 20_000;

/// Zustand des Moduls (`_fcm_tok`, `_dismissed`, `_noted`).
pub struct Push {
    http: reqwest::Client,
    fcm_tok: Mutex<Option<(f64, String)>>,
    dismissed: Mutex<HashMap<String, f64>>,
    pub noted: Mutex<HashMap<String, f64>>,
}

impl Default for Push {
    fn default() -> Self {
        Self {
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default(),
            fcm_tok: Mutex::new(None),
            dismissed: Mutex::new(HashMap::new()),
            noted: Mutex::new(HashMap::new()),
        }
    }
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("gültiges Muster"))
}

// ---------------- Schlüssel (VAPID) ----------------
/// (öffentlicher Schlüssel für den Browser, privater Schlüssel als PEM) – beim ersten Gebrauch erzeugt.
pub fn keys(s: &Store) -> StoreResult<(String, String)> {
    use p256::pkcs8::{EncodePrivateKey, LineEnding};
    let (pubk, pem) = (s.kv_get("vapid_public")?, s.kv_get("vapid_private")?);
    if !pubk.is_empty() && !pem.is_empty() {
        return Ok((pubk, pem));
    }
    let key = p256::SecretKey::random(&mut rand::rngs::OsRng);
    let pubk = B64.encode(key.public_key().to_encoded_point(false).as_bytes());
    let pem = key.to_pkcs8_pem(LineEnding::LF).map(|p| p.to_string()).unwrap_or_default();
    s.kv_set("vapid_public", &pubk)?;
    s.kv_set("vapid_private", &pem)?;
    Ok((pubk, pem))
}

struct Sub {
    endpoint: String,
    p256dh: String,
    auth: String,
}

fn subs(s: &Store) -> StoreResult<Vec<Sub>> {
    let c = s.db.lock();
    let mut q = c.prepare("SELECT endpoint, p256dh, auth FROM push_subs")?;
    let rows = q
        .query_map([], |r| {
            Ok(Sub {
                endpoint: r.get(0)?,
                p256dh: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                auth: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn drop_subs(s: &Store, endpoints: &[String]) -> StoreResult<()> {
    let c = s.db.lock();
    for e in endpoints {
        c.execute("DELETE FROM push_subs WHERE endpoint=?", [e])?;
    }
    Ok(())
}

pub fn fcm_tokens(s: &Store) -> StoreResult<Vec<String>> {
    let c = s.db.lock();
    let mut q = c.prepare("SELECT token FROM fcm_tokens")?;
    let v = q.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

// ---------------- Stummschalten ----------------
pub fn mute(s: &Store, chat: &str, hours: f64) -> StoreResult<f64> {
    let until = if hours > 0.0 { s.clock.now() + hours * 3600.0 } else { 0.0 };
    s.db.lock().execute("INSERT OR REPLACE INTO mutes (chat, until) VALUES (?, ?)", params![chat, until])?;
    Ok(until)
}

pub fn unmute(s: &Store, chat: &str) -> StoreResult<()> {
    s.db.lock().execute("DELETE FROM mutes WHERE chat=?", [chat])?;
    Ok(())
}

pub fn set_autoread(s: &Store, chat: &str, mode: &str) -> StoreResult<()> {
    let c = s.db.lock();
    if CHAT_AUTOREAD.contains(&mode) {
        c.execute("INSERT OR REPLACE INTO autoread (chat, mode) VALUES (?, ?)", [chat, mode])?;
    } else {
        c.execute("DELETE FROM autoread WHERE chat=?", [chat])?;
    }
    Ok(())
}

pub fn set_net_autoread(s: &Store, net: &str, mode: &str) -> StoreResult<()> {
    let c = s.db.lock();
    if AUTOREAD.contains(&mode) {
        c.execute("INSERT OR REPLACE INTO autoread_net (net, mode) VALUES (?, ?)", [net, mode])?;
    } else {
        c.execute("DELETE FROM autoread_net WHERE net=?", [net])?;
    }
    Ok(())
}

// ---------------- Einstellungen (für alle Geräte gleich) ----------------
pub fn prefs(s: &Store) -> StoreResult<Value> {
    let mut o = Map::new();
    for (k, d) in PREFS {
        o.insert(k.into(), json!(s.pref_flag(k, d)?));
    }
    for (k, d) in STR_PREFS {
        o.insert(k.into(), json!(s.pref_str(k, d)?));
    }
    Ok(Value::Object(o))
}

pub fn set_prefs(s: &Store, new: &Map<String, Value>) -> StoreResult<Value> {
    let was_auto = if new.contains_key("stt_auto") { s.pref_flag("stt_auto", false)? } else { true };
    {
        let c = s.db.lock();
        let tx = c.unchecked_transaction()?;
        for (k, v) in new {
            if PREFS.iter().any(|(p, _)| p == k) {
                tx.execute("INSERT OR REPLACE INTO kv (k, v) VALUES (?, ?)", params![format!("pref_{k}"), if truthy(v) { "1" } else { "0" }])?;
            } else if STR_PREFS.iter().any(|(p, _)| p == k) {
                tx.execute("INSERT OR REPLACE INTO kv (k, v) VALUES (?, ?)", params![format!("pref_{k}"), py_str(v)])?;
            }
        }
        tx.commit()?;
    }
    if new.get("stt_auto").is_some_and(truthy) && !was_auto {
        // ab jetzt zählen neue Sprachnachrichten – der Rückstand von früher wird nicht umgewandelt
        s.kv_set("stt_auto_since", &(s.clock.now() as i64).to_string())?;
    }
    prefs(s)
}

// ---------------- Web Push ----------------
/// RFC 8291 (aes128gcm, ein Datensatz): Inhalt für ein Abo verschlüsseln.
fn encrypt(p256dh: &str, auth: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use hkdf::Hkdf;
    use sha2::Sha256;
    let ua_pub_raw = B64.decode(p256dh.trim_end_matches('=')).map_err(|e| e.to_string())?;
    let auth = B64.decode(auth.trim_end_matches('=')).map_err(|e| e.to_string())?;
    let ua_pub = p256::PublicKey::from_sec1_bytes(&ua_pub_raw).map_err(|e| e.to_string())?;
    let eph = p256::ecdh::EphemeralSecret::random(&mut rand::rngs::OsRng);
    let as_pub = eph.public_key().to_encoded_point(false);
    let shared = eph.diffie_hellman(&ua_pub);
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(&ua_pub_raw);
    info.extend_from_slice(as_pub.as_bytes());
    let mut ikm = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes()).expand(&info, &mut ikm).map_err(|e| e.to_string())?;
    let salt: [u8; 16] = rand::random();
    let hk = Hkdf::<Sha256>::new(Some(&salt), &ikm);
    let (mut cek, mut nonce) = ([0u8; 16], [0u8; 12]);
    hk.expand(b"Content-Encoding: aes128gcm\0", &mut cek).map_err(|e| e.to_string())?;
    hk.expand(b"Content-Encoding: nonce\0", &mut nonce).map_err(|e| e.to_string())?;
    let mut plain = data.to_vec();
    plain.push(2); // letzter Datensatz
    let cipher = aes_gcm::Aes128Gcm::new_from_slice(&cek).map_err(|e| e.to_string())?;
    let ct = cipher.encrypt(aes_gcm::Nonce::from_slice(&nonce), plain.as_slice()).map_err(|e| e.to_string())?;
    let mut out = salt.to_vec();
    out.extend_from_slice(&4096u32.to_be_bytes());
    out.push(as_pub.as_bytes().len() as u8);
    out.extend_from_slice(as_pub.as_bytes());
    out.extend_from_slice(&ct);
    Ok(out)
}

fn es256_jwt(pem: &str, claims: &Value) -> Result<String, String> {
    use p256::ecdsa::signature::Signer;
    use p256::pkcs8::DecodePrivateKey;
    let key = p256::ecdsa::SigningKey::from_pkcs8_pem(pem).map_err(|e| e.to_string())?;
    let head = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let body = B64.encode(serde_json::to_vec(claims).map_err(|e| e.to_string())?);
    let sig: p256::ecdsa::Signature = key.sign(format!("{head}.{body}").as_bytes());
    Ok(format!("{head}.{body}.{}", B64.encode(sig.to_bytes())))
}

/// Eine Meldung an ein Abo → HTTP-Status (0 = ging gar nicht).
async fn send_one(st: &Shared, sub: &Sub, data: &str, pem: &str, pubk: &str, subject: &str) -> u16 {
    let res: Result<u16, String> = async {
        let url = reqwest::Url::parse(&sub.endpoint).map_err(|e| e.to_string())?;
        let aud = format!("{}://{}", url.scheme(), url.host_str().unwrap_or("")) + &url.port().map(|p| format!(":{p}")).unwrap_or_default();
        let jwt = es256_jwt(pem, &json!({"aud": aud, "exp": st.clock.now() as i64 + 12 * 3600, "sub": subject}))?;
        let body = encrypt(&sub.p256dh, &sub.auth, data.as_bytes())?;
        let r = st
            .push
            .http
            .post(url)
            .header("authorization", format!("vapid t={jwt}, k={pubk}"))
            .header("content-encoding", "aes128gcm")
            .header("content-type", "application/octet-stream")
            .header("ttl", "3600")
            .header("urgency", "high") // Android stellt sofort zu, auch im Ruhemodus (wie bei WhatsApp)
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        Ok(r.status().as_u16())
    }
    .await;
    res.unwrap_or_else(|e| {
        tracing::error!(target: "chats.push", "Push fehlgeschlagen: {e}");
        0
    })
}

async fn send_web(st: &Shared, payload: &Value) -> usize {
    let Ok(lst) = db(st, subs).await else { return 0 };
    if lst.is_empty() {
        return 0;
    }
    let Ok((pubk, pem)) = db(st, keys).await else { return 0 };
    static HOST: OnceLock<Regex> = OnceLock::new();
    let url = st.settings.chats_public_url.trim_end_matches('/').to_string();
    let subject = if re(&HOST, r"^https://[\w.-]+$").is_match(&url) { url } else { "mailto:chats@localhost".into() }; // nur Adresse ohne Pfad gilt
    let data = crate::util::dumps(payload);
    let codes = join_all(lst.iter().map(|s| send_one(st, s, &data, &pem, &pubk, &subject))).await;
    let gone: Vec<String> = lst.iter().zip(&codes).filter(|(_, c)| matches!(c, 404 | 410)).map(|(s, _)| s.endpoint.clone()).collect();
    if !gone.is_empty() {
        let _ = db(st, move |s| drop_subs(s, &gone)).await;
    }
    codes.iter().filter(|c| (200..300).contains(*c)).count()
}

/// Meldung an alle angemeldeten Geräte (Browser per Web Push, Android-App per FCM); abgelaufene Abos fliegen raus. → Anzahl zugestellt.
pub async fn send(st: &Shared, payload: &Value) -> usize {
    send_web(st, payload).await + fcm_send(st, payload, None, true).await.unwrap_or(0)
}

// ---------------- Android-App: Firebase Cloud Messaging ----------------
fn kv_json(s: &Store, k: &str) -> StoreResult<Option<Value>> {
    let raw = s.kv_get(k)?;
    Ok(serde_json::from_str::<Value>(&raw).ok().filter(truthy))
}

pub fn fcm_client(s: &Store) -> StoreResult<Option<Value>> {
    kv_json(s, "fcm_client")
}

pub fn fcm_account(s: &Store) -> StoreResult<Option<Value>> {
    kv_json(s, "fcm_account")
}

fn bad_services() -> ApiError {
    ApiError::new(400, "Das ist keine google-services.json aus Firebase")
}

/// google-services.json → das, was die App zum Einrichten braucht. Nimmt die App mit passendem Paketnamen, sonst die erste.
pub fn parse_services(data: &Value, package: &str) -> ApiResult<Value> {
    let g = |v: &Value, k: &str| v.as_object().and_then(|o| o.get(k)).cloned().ok_or_else(bad_services);
    let info = g(data, "project_info")?;
    let clients = g(data, "client")?;
    let list = clients.as_array().ok_or_else(bad_services)?;
    let pkg_of = |x: &Value| -> ApiResult<Value> { g(&g(&g(x, "client_info")?, "android_client_info")?, "package_name") };
    let mut chosen = None;
    for x in list {
        if pkg_of(x)? == json!(package) {
            chosen = Some(x);
            break;
        }
    }
    let c = chosen.or(list.first()).ok_or_else(bad_services)?;
    let s = |v: Value| if let Value::String(x) = &v { x.clone() } else { crate::util::py_str_any(&v) };
    let key = g(c, "api_key")?.as_array().and_then(|a| a.first().cloned()).ok_or_else(bad_services)?;
    let out = json!({"project_id": s(g(&info, "project_id")?), "sender_id": s(g(&info, "project_number")?),
        "app_id": s(g(&g(c, "client_info")?, "mobilesdk_app_id")?), "api_key": s(g(&key, "current_key")?), "package": s(pkg_of(c)?)});
    if out.as_object().is_some_and(|o| o.values().any(|v| v.as_str().is_none_or(str::is_empty))) {
        return Err(ApiError::new(400, "In der google-services.json fehlen Angaben"));
    }
    Ok(out)
}

fn rsa_key(pem: &str) -> Option<rsa::RsaPrivateKey> {
    use rsa::pkcs1::DecodeRsaPrivateKey;
    use rsa::pkcs8::DecodePrivateKey;
    rsa::RsaPrivateKey::from_pkcs8_pem(pem).ok().or_else(|| rsa::RsaPrivateKey::from_pkcs1_pem(pem).ok())
}

pub fn check_account(data: &Value) -> ApiResult<Value> {
    let ok = |k: &str| data.get(k).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    if data.get("type") != Some(&json!("service_account")) || !["project_id", "private_key", "client_email"].iter().all(|k| ok(k)) {
        return Err(ApiError::new(400, "Das ist keine Schlüssel-Datei eines Dienstkontos (Firebase → Projekteinstellungen → Dienstkonten)"));
    }
    if rsa_key(data["private_key"].as_str().unwrap_or("")).is_none() {
        return Err(ApiError::new(400, "Der private Schlüssel in der Datei ist nicht lesbar"));
    }
    let token_uri = data.get("token_uri").filter(|v| truthy(v)).cloned().unwrap_or(json!("https://oauth2.googleapis.com/token"));
    Ok(json!({"project_id": data["project_id"], "private_key": data["private_key"], "client_email": data["client_email"], "token_uri": token_uri}))
}

/// Anmelde-JWT des Dienstkontos (RS256).
pub fn rs256_jwt(acc: &Value, now: i64) -> Result<String, String> {
    use rsa::signature::{SignatureEncoding, Signer};
    let key = rsa_key(acc["private_key"].as_str().unwrap_or("")).ok_or("Schlüssel nicht lesbar")?;
    let head = B64.encode(crate::util::dumps(&json!({"alg": "RS256", "typ": "JWT"})));
    let body = B64.encode(crate::util::dumps(&json!({"iss": acc["client_email"], "scope": FCM_SCOPE, "aud": acc["token_uri"], "iat": now, "exp": now + 3600})));
    let signer = rsa::pkcs1v15::SigningKey::<sha2::Sha256>::new(key);
    let sig = signer.sign(format!("{head}.{body}").as_bytes());
    Ok(format!("{head}.{body}.{}", B64.encode(sig.to_bytes())))
}

/// Zugriffstoken von Google (eine Stunde gültig, hier 50 Minuten gemerkt).
async fn fcm_access(st: &Shared, acc: &Value) -> Result<String, String> {
    let now = st.clock.now();
    if let Some((until, t)) = lk(&st.push.fcm_tok).clone() {
        if until > now {
            return Ok(t);
        }
    }
    let jwt = rs256_jwt(acc, now as i64)?;
    let uri = acc["token_uri"].as_str().unwrap_or("").to_string();
    let r = st
        .push
        .http
        .post(&uri)
        .form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", jwt.as_str())])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let code = r.status().as_u16();
    let text = r.text().await.unwrap_or_default();
    if code != 200 {
        return Err(format!("Google lehnt das Dienstkonto ab (HTTP {code}): {}", crate::util::head_chars(&text, 200)));
    }
    let tok =
        serde_json::from_str::<Value>(&text).ok().and_then(|v| v.get("access_token").and_then(Value::as_str).map(String::from)).ok_or("kein access_token")?;
    *lk(&st.push.fcm_tok) = Some((now + 3000.0, tok.clone()));
    Ok(tok)
}

/// Reservierte data-Schlüssel umbenennen (aus "from" wird "sender"), sonst weist FCM die ganze Meldung ab.
fn fcm_key(k: &str) -> String {
    if k == "from" {
        return "sender".into();
    }
    if k == "notification" || k == "message_type" || k.starts_with("google") || k.starts_with("gcm") {
        format!("x_{k}")
    } else {
        k.to_string()
    }
}

/// Meldung an die Android-Geräte (nur Daten; die App baut die Meldung selbst). Abgemeldete Geräte fliegen raus. → Anzahl zugestellt.
/// Mit `tokens` (Probemeldung) geht ein Fehler an den Aufrufer, sonst nur ins Log.
pub async fn fcm_send(st: &Shared, payload: &Value, tokens: Option<Vec<String>>, urgent: bool) -> Result<usize, String> {
    let explicit = tokens.is_some();
    let acc = db(st, fcm_account).await.ok().flatten();
    let toks = match tokens {
        Some(t) => t,
        None => db(st, fcm_tokens).await.unwrap_or_default(),
    };
    let Some(acc) = acc else { return Ok(0) };
    if toks.is_empty() {
        return Ok(0);
    }
    let data: Map<String, Value> =
        payload.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()).map(|(k, v)| (fcm_key(k), json!(crate::util::py_str_any(v)))).collect();
    let res: Result<(usize, Vec<String>), String> = async {
        let access = fcm_access(st, &acc).await?;
        let url = format!("https://fcm.googleapis.com/v1/projects/{}/messages:send", py_str(&acc["project_id"]));
        let prio = if urgent { "HIGH" } else { "NORMAL" };
        let codes = join_all(toks.iter().map(|t| {
            let body = json!({"message": {"token": t, "data": data, "android": {"priority": prio, "ttl": "3600s"}}});
            let (url, access) = (url.clone(), access.clone());
            async move {
                let r = st.push.http.post(url).header("authorization", format!("Bearer {access}")).json(&body).send().await.map_err(|e| e.to_string())?;
                let code = r.status().as_u16();
                if code != 200 && code != 404 {
                    tracing::warn!(target: "chats.push", "FCM-Antwort {code}: {}", crate::util::head_chars(&r.text().await.unwrap_or_default(), 300));
                }
                Ok::<u16, String>(code)
            }
        }))
        .await;
        let (mut ok, mut gone) = (0, vec![]);
        for (t, code) in toks.iter().zip(codes) {
            match code {
                Ok(200) => ok += 1,
                Ok(404) => gone.push(t.clone()), // UNREGISTERED: die App ist deinstalliert oder hat ein neues Token
                Ok(401 | 403) => {
                    *lk(&st.push.fcm_tok) = None;
                    tracing::warn!(target: "chats.push", "FCM lehnt ab (HTTP {}) – Dienstkonto und Projekt prüfen", code.unwrap_or(0));
                }
                Ok(c) if c >= 400 => tracing::warn!(target: "chats.push", "FCM: {c}"),
                Ok(_) => {}
                Err(e) => tracing::warn!(target: "chats.push", "FCM: {e}"),
            }
        }
        Ok((ok, gone))
    }
    .await;
    let (ok, gone) = match res {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!(target: "chats.push", "FCM fehlgeschlagen: {e}");
            if explicit {
                return Err(e);
            }
            (0, vec![])
        }
    };
    if !gone.is_empty() {
        let _ = db(st, move |s| -> StoreResult<()> {
            let c = s.db.lock();
            for t in &gone {
                c.execute("DELETE FROM fcm_tokens WHERE token=?", [t])?;
            }
            Ok(())
        })
        .await;
    }
    Ok(ok)
}

// ---------------- Meldung wieder weg, sobald der Chat gelesen ist ----------------
/// Stilles Signal an die Android-App: Meldung des Chats wegnehmen (höchstens einmal pro Minute und Chat).
pub async fn dismiss(st: &Shared, key: &str) {
    let now = st.clock.now();
    if key.is_empty() {
        return;
    }
    if lk(&st.push.dismissed).get(key).is_some_and(|t| now - t < 60.0) {
        return;
    }
    if db(st, fcm_tokens).await.map_or(true, |t| t.is_empty()) {
        return;
    }
    {
        let mut d = lk(&st.push.dismissed);
        d.insert(key.to_string(), now);
        d.retain(|_, t| now - *t <= 600.0);
    }
    if let Err(e) = fcm_send(st, &json!({"type": "dismiss", "chat": key}), None, false).await {
        tracing::debug!(target: "chats.push", "Meldung wegnehmen {key}: {e}");
    }
}

/// Neue Meldung raus: das nächste Gelesen muss sie wieder wegnehmen dürfen.
pub fn new_note(st: &Shared, key: &str) {
    lk(&st.push.dismissed).remove(key);
    lk(&st.push.noted).insert(key.to_string(), st.clock.now());
}

// ---------------- Schnittstelle ----------------
fn vloc(k: &str) -> Vec<Value> {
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

fn str_field(o: &Value, k: &str, min: usize, max: usize, default: Option<&str>) -> ApiResult<String> {
    match o.get(k) {
        None => {
            default.map(String::from).ok_or_else(|| ApiError::validation(vec![json!({"type": "missing", "loc": vloc(k), "msg": "Field required", "input": o})]))
        }
        Some(Value::String(s)) => {
            let n = s.chars().count();
            if n > max {
                return Err(ApiError::str_too_long(&vloc(k), max, &json!(s)));
            }
            if n < min {
                return Err(ApiError::str_too_short(&vloc(k), min, &json!(s)));
            }
            Ok(s.clone())
        }
        Some(v) => Err(ApiError::validation(vec![json!({"type": "string_type", "loc": vloc(k), "msg": "Input should be a valid string", "input": v})])),
    }
}

fn check_id(chat_id: &str) -> ApiResult<()> {
    if !(1..=300).contains(&chat_id.chars().count()) || !chat_id.chars().all(|c| crate::util::is_word(c) || "!:.@=+-".contains(c)) {
        return Err(ApiError::new(400, "Ungültige ID"));
    }
    Ok(())
}

pub async fn push_key(st: Shared, _r: Req) -> ApiResult<Response> {
    let (k, _) = db(&st, keys).await?;
    Ok(json_resp(&json!({"key": k})))
}

pub async fn subscribe(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let endpoint = str_field(&b, "endpoint", 0, 2000, None)?;
    let keys = match b.get("keys") {
        None => return Err(ApiError::validation(vec![json!({"type": "missing", "loc": vloc("keys"), "msg": "Field required", "input": b})])),
        Some(Value::Object(o)) => {
            let mut m = HashMap::new();
            for (k, v) in o {
                let Value::String(s) = v else {
                    return Err(ApiError::validation(vec![
                        json!({"type": "string_type", "loc": ["body", "keys", k], "msg": "Input should be a valid string", "input": v}),
                    ]));
                };
                m.insert(k.clone(), s.clone());
            }
            m
        }
        Some(v) => return Err(ApiError::not_dict(&vloc("keys"), v)),
    };
    let (p, a) = (keys.get("p256dh").cloned().unwrap_or_default(), keys.get("auth").cloned().unwrap_or_default());
    if !endpoint.starts_with("https://") || p.is_empty() || a.is_empty() {
        return Err(ApiError::new(400, "Ungültiges Push-Abo"));
    }
    let now = st.clock.now();
    db(&st, move |s| {
        s.db.lock().execute(
            "INSERT OR REPLACE INTO push_subs (endpoint, p256dh, auth, at) VALUES (?,?,?,?)",
            params![endpoint, crate::util::head_chars(&p, 200), crate::util::head_chars(&a, 100), now],
        )
    })
    .await?;
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn unsubscribe(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let endpoint = str_field(&b, "endpoint", 0, 2000, None)?;
    db(&st, move |s| drop_subs(s, &[endpoint])).await?;
    Ok(json_resp(&json!({"ok": true})))
}

/// Tastenkürzel: {aktion: Kombination}; Kombination aus Ctrl/Shift/Alt und einem Tastencode, leer = aus.
fn check_keys(raw: &str) -> ApiResult<()> {
    static K: OnceLock<Regex> = OnceLock::new();
    static V: OnceLock<Regex> = OnceLock::new();
    if raw.is_empty() {
        return Ok(());
    }
    let d: Value = serde_json::from_str(raw).map_err(|_| ApiError::new(400, "Tastenkürzel: kein gültiges JSON"))?;
    let ok = d.as_object().is_some_and(|o| {
        o.len() <= 60
            && o.iter().all(|(k, v)| {
                re(&K, r"^[a-z_]{1,20}$").is_match(k) && v.as_str().is_some_and(|v| re(&V, r"^((Ctrl|Shift|Alt)\+){0,3}[A-Za-z0-9]{1,20}$|^$").is_match(v))
            })
    });
    if !ok {
        return Err(ApiError::new(400, "Tastenkürzel ungültig"));
    }
    Ok(())
}

pub async fn get_prefs(st: Shared, _r: Req) -> ApiResult<Response> {
    let mut p = db(&st, prefs).await?;
    p["snap_open"] = json!(st.settings.snap_open); // nur lesen (SNAP_OPEN)
    p["mail_ok"] = json!(!st.settings.mail_url.is_empty());
    Ok(json_resp(&p))
}

fn pattern(k: &str, v: &str, pat: &'static str, cell: &'static OnceLock<Regex>) -> ApiResult<()> {
    if !re(cell, pat).is_match(v) {
        return Err(ApiError::validation(vec![
            json!({"type": "string_pattern_mismatch", "loc": vloc(k), "msg": format!("String should match pattern '{pat}'"), "input": v, "ctx": {"pattern": pat}}),
        ]));
    }
    Ok(())
}

pub async fn put_prefs(st: Shared, r: Req) -> ApiResult<Response> {
    static CF: OnceLock<Regex> = OnceLock::new();
    static SEEN: OnceLock<Regex> = OnceLock::new();
    let b = body_obj(&r)?;
    let mut new = Map::new();
    for (k, _) in PREFS {
        match b.get(k) {
            None | Some(Value::Null) => {}
            Some(v) => {
                new.insert(k.into(), json!(crate::api::lax_bool(v, &["body", k])?));
            }
        }
    }
    for (k, max) in [("stt_cf", 80), ("snap_seen", usize::MAX), ("keys", 4000)] {
        match b.get(k) {
            None | Some(Value::Null) => {}
            Some(_) => {
                let v = str_field(&b, k, 0, max, None)?;
                match k {
                    "stt_cf" => pattern(k, &v, r"^(@cf/[\w./-]+)?$", &CF)?,
                    "snap_seen" => pattern(k, &v, r"^(open|button)$", &SEEN)?,
                    _ => {}
                }
                new.insert(k.into(), json!(v));
            }
        }
    }
    if new.get("stt_local") == Some(&json!(true)) && st.settings.whisper_url.is_empty() {
        return Err(ApiError::new(409, "Der Whisper-Dienst ist nicht eingerichtet (WHISPER_URL)"));
    }
    if new.get("mail_codes") == Some(&json!(true)) && st.settings.mail_url.is_empty() {
        return Err(ApiError::new(409, "Der Mail-Dienst ist nicht eingerichtet (MAIL_URL)"));
    }
    if let Some(k) = new.get("keys").and_then(Value::as_str) {
        check_keys(k)?;
    }
    // Reihenfolge wie model_dump (Felder in Klassen-Reihenfolge)
    Ok(json_resp(&db(&st, move |s| set_prefs(s, &new)).await?))
}

async fn json_body(r: &Req) -> ApiResult<Value> {
    if r.body.len() > MAX_JSON {
        return Err(ApiError::new(413, "Datei zu groß"));
    }
    let d: Value = serde_json::from_slice(&r.body).map_err(|_| ApiError::new(400, "Das ist keine JSON-Datei"))?;
    if !d.is_object() {
        return Err(ApiError::new(400, "Das ist keine JSON-Datei"));
    }
    Ok(d)
}

async fn status_v(st: &Shared) -> ApiResult<Value> {
    let (c, a, n) = db(st, |s| -> StoreResult<_> { Ok((fcm_client(s)?, fcm_account(s)?, fcm_tokens(s)?.len())) }).await?;
    let g = |v: &Option<Value>, k: &str| v.as_ref().and_then(|x| x.get(k)).cloned().unwrap_or(json!(""));
    Ok(
        json!({"client": c.is_some(), "account": a.is_some(), "project": g(&c, "project_id"), "account_project": g(&a, "project_id"), "package": g(&c, "package"), "devices": n}),
    )
}

pub async fn fcm_status(st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(json_resp(&status_v(&st).await?))
}

pub async fn fcm_put_client(st: Shared, r: Req) -> ApiResult<Response> {
    let c = parse_services(&json_body(&r).await?, &st.settings.android_package)?;
    let v = crate::util::dumps(&c);
    db(&st, move |s| s.kv_set("fcm_client", &v)).await?;
    Ok(json_resp(&status_v(&st).await?))
}

pub async fn fcm_put_account(st: Shared, r: Req) -> ApiResult<Response> {
    let a = check_account(&json_body(&r).await?)?;
    let v = crate::util::dumps(&a);
    db(&st, move |s| s.kv_set("fcm_account", &v)).await?;
    *lk(&st.push.fcm_tok) = None;
    Ok(json_resp(&status_v(&st).await?))
}

pub async fn fcm_delete(st: Shared, _r: Req) -> ApiResult<Response> {
    db(&st, |s| -> StoreResult<()> {
        s.kv_set("fcm_client", "")?;
        s.kv_set("fcm_account", "")?;
        s.db.lock().execute("DELETE FROM fcm_tokens", [])?;
        Ok(())
    })
    .await?;
    *lk(&st.push.fcm_tok) = None;
    Ok(json_resp(&status_v(&st).await?))
}

pub async fn fcm_get_client(st: Shared, _r: Req) -> ApiResult<Response> {
    match db(&st, fcm_client).await? {
        Some(c) => Ok(json_resp(&c)),
        None => Err(ApiError::new(404, "Firebase ist noch nicht eingerichtet (Einstellungen → Android-App)")),
    }
}

fn token_of(r: &Req) -> ApiResult<String> {
    str_field(&body_obj(r)?, "token", 20, 4096, None)
}

pub async fn fcm_register(st: Shared, r: Req) -> ApiResult<Response> {
    let t = token_of(&r)?;
    let now = st.clock.now();
    db(&st, move |s| s.db.lock().execute("INSERT OR REPLACE INTO fcm_tokens (token, at) VALUES (?, ?)", params![t, now])).await?;
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn fcm_unregister(st: Shared, r: Req) -> ApiResult<Response> {
    let t = token_of(&r)?;
    db(&st, move |s| s.db.lock().execute("DELETE FROM fcm_tokens WHERE token=?", [t])).await?;
    Ok(json_resp(&json!({"ok": true})))
}

/// Probemeldung an genau dieses Gerät – zeigt, ob Firebase-Projekt, Dienstkonto und App zusammenpassen.
pub async fn fcm_test(st: Shared, r: Req) -> ApiResult<Response> {
    let t = token_of(&r)?;
    if db(&st, fcm_account).await?.is_none() {
        return Err(ApiError::new(400, "Der Schlüssel des Dienstkontos fehlt noch"));
    }
    let n = fcm_send(&st, &json!({"chat": "", "title": "Chats", "body": "So sieht eine Benachrichtigung aus.", "test": "1"}), Some(vec![t]), true)
        .await
        .map_err(|e| ApiError::new(502, format!("Senden ging nicht: {e}")))?;
    if n == 0 {
        return Err(ApiError::new(502, "Google hat die Meldung nicht angenommen – passen google-services.json und Dienstkonto zum selben Projekt?"));
    }
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn list_mutes(st: Shared, _r: Req) -> ApiResult<Response> {
    let m: Vec<(String, f64)> = db(&st, |s| -> StoreResult<_> {
        s.mutes()?;
        let c = s.db.lock();
        let mut q = c.prepare("SELECT chat, until FROM mutes")?;
        let v = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?.unwrap_or(0.0))))?.collect::<Result<Vec<_>, _>>()?;
        Ok(v)
    })
    .await?;
    Ok(json_resp(&json!({"items": m.iter().map(|(c, u)| json!({"id": c, "until": u})).collect::<Vec<_>>()})))
}

pub async fn set_mute(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let hours = match b.get("hours") {
        None => return Err(ApiError::validation(vec![json!({"type": "missing", "loc": vloc("hours"), "msg": "Field required", "input": b})])),
        Some(v) => {
            let h = match v {
                Value::Number(n) => n.as_f64().unwrap_or(0.0),
                Value::Bool(b) => f64::from(u8::from(*b)),
                Value::String(s) => crate::util::py_strip(s).parse::<f64>().map_err(|_| {
                    ApiError::validation(vec![json!({"type": "float_parsing", "loc": vloc("hours"), "msg": "Input should be a valid number, unable to parse string as a number", "input": v})])
                })?,
                _ => return Err(ApiError::validation(vec![json!({"type": "float_type", "loc": vloc("hours"), "msg": "Input should be a valid number", "input": v})])),
            };
            if h < 0.0 {
                return Err(ApiError::validation(vec![
                    json!({"type": "greater_than_equal", "loc": vloc("hours"), "msg": "Input should be greater than or equal to 0", "input": v, "ctx": {"ge": 0}}),
                ]));
            }
            if h > 8760.0 {
                return Err(ApiError::validation(vec![
                    json!({"type": "less_than_equal", "loc": vloc("hours"), "msg": "Input should be less than or equal to 8760", "input": v, "ctx": {"le": 8760}}),
                ]));
            }
            h
        }
    };
    let chat = r.p("chat_id").to_string();
    check_id(&chat)?;
    let c2 = chat.clone();
    let until = db(&st, move |s| mute(s, &c2, hours)).await?;
    Ok(json_resp(&json!({"id": chat, "until": if hours > 0.0 { json!(until) } else { json!(0) }})))
}

pub async fn del_mute(st: Shared, r: Req) -> ApiResult<Response> {
    let chat = r.p("chat_id").to_string();
    check_id(&chat)?;
    db(&st, move |s| unmute(s, &chat)).await?;
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn list_autoread(st: Shared, _r: Req) -> ApiResult<Response> {
    let (a, n) = db(&st, |s| -> StoreResult<_> {
        let c = s.db.lock();
        let mut q = c.prepare("SELECT chat, mode FROM autoread")?;
        let a = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?.collect::<Result<Vec<_>, _>>()?;
        let mut q = c.prepare("SELECT net, mode FROM autoread_net")?;
        let n = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?.collect::<Result<Vec<_>, _>>()?;
        Ok((a, n))
    })
    .await?;
    let nets: Map<String, Value> = n.into_iter().map(|(k, v)| (k, json!(v))).collect();
    Ok(json_resp(&json!({"items": a.iter().map(|(c, m)| json!({"id": c, "mode": m})).collect::<Vec<_>>(), "nets": nets})))
}

fn mode_of(r: &Req) -> ApiResult<String> {
    str_field(&body_obj(r)?, "mode", 0, 10, Some(""))
}

pub async fn put_autoread(st: Shared, r: Req) -> ApiResult<Response> {
    let mode = mode_of(&r)?;
    let chat = r.p("chat_id").to_string();
    check_id(&chat)?;
    if !mode.is_empty() && !CHAT_AUTOREAD.contains(&mode.as_str()) {
        return Err(ApiError::new(400, "Unbekannte Einstellung"));
    }
    let (c2, m2) = (chat.clone(), mode.clone());
    db(&st, move |s| set_autoread(s, &c2, &m2)).await?;
    Ok(json_resp(&json!({"id": chat, "mode": mode})))
}

pub async fn put_net_autoread(st: Shared, r: Req) -> ApiResult<Response> {
    static NET: OnceLock<Regex> = OnceLock::new();
    let mode = mode_of(&r)?;
    let net = r.p("net").to_string();
    if !re(&NET, r"^[a-z]{2,20}$").is_match(&net) {
        return Err(ApiError::new(400, "Unbekanntes Netzwerk"));
    }
    if !mode.is_empty() && !AUTOREAD.contains(&mode.as_str()) {
        return Err(ApiError::new(400, "Unbekannte Einstellung"));
    }
    let (n2, m2) = (net.clone(), mode.clone());
    db(&st, move |s| set_net_autoread(s, &n2, &m2)).await?;
    Ok(json_resp(&json!({"net": net, "mode": mode})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verschluesselung_laesst_sich_entschluesseln() {
        use aes_gcm::aead::{Aead, KeyInit};
        use hkdf::Hkdf;
        use sha2::Sha256;
        // Empfänger (Browser)
        let ua = p256::SecretKey::random(&mut rand::rngs::OsRng);
        let ua_pub = ua.public_key().to_encoded_point(false);
        let auth: [u8; 16] = rand::random();
        let body = encrypt(&B64.encode(ua_pub.as_bytes()), &B64.encode(auth), b"{\"x\": 1}").unwrap();
        let (salt, rest) = body.split_at(16);
        assert_eq!(&rest[..4], &4096u32.to_be_bytes());
        let idlen = rest[4] as usize;
        let as_pub = &rest[5..5 + idlen];
        let ct = &rest[5 + idlen..];
        let shared = p256::ecdh::diffie_hellman(ua.to_nonzero_scalar(), p256::PublicKey::from_sec1_bytes(as_pub).unwrap().as_affine());
        let mut info = b"WebPush: info\0".to_vec();
        info.extend_from_slice(ua_pub.as_bytes());
        info.extend_from_slice(as_pub);
        let mut ikm = [0u8; 32];
        Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes()).expand(&info, &mut ikm).unwrap();
        let hk = Hkdf::<Sha256>::new(Some(salt), &ikm);
        let (mut cek, mut nonce) = ([0u8; 16], [0u8; 12]);
        hk.expand(b"Content-Encoding: aes128gcm\0", &mut cek).unwrap();
        hk.expand(b"Content-Encoding: nonce\0", &mut nonce).unwrap();
        let plain = aes_gcm::Aes128Gcm::new_from_slice(&cek).unwrap().decrypt(aes_gcm::Nonce::from_slice(&nonce), ct).unwrap();
        assert_eq!(plain, b"{\"x\": 1}\x02");
    }

    #[test]
    fn dienstkonto_jwt_ist_gueltig_signiert() {
        use rsa::pkcs8::{EncodePrivateKey, LineEnding};
        use rsa::signature::Verifier;
        let key = rsa::RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).unwrap();
        let pem = key.to_pkcs8_pem(LineEnding::LF).unwrap().to_string();
        let acc = check_account(&json!({"type": "service_account", "project_id": "p", "private_key": pem, "client_email": "a@p"})).unwrap();
        assert_eq!(acc["token_uri"], "https://oauth2.googleapis.com/token");
        let jwt = rs256_jwt(&acc, 1000).unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        let sig = rsa::pkcs1v15::Signature::try_from(B64.decode(parts[2]).unwrap().as_slice()).unwrap();
        rsa::pkcs1v15::VerifyingKey::<sha2::Sha256>::new(key.to_public_key()).verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig).unwrap();
        let body: Value = serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!((body["scope"].as_str(), body["iat"].as_i64(), body["exp"].as_i64()), (Some(FCM_SCOPE), Some(1000), Some(4600)));
        assert!(check_account(&json!({"type": "service_account", "project_id": "p", "private_key": "x", "client_email": "a"})).is_err());
    }

    #[test]
    fn fcm_schluessel() {
        assert_eq!(fcm_key("from"), "sender");
        assert_eq!(fcm_key("google.x"), "x_google.x");
        assert_eq!(fcm_key("chat"), "chat");
    }
}
