//! Stille Push-Nachrichten ans Handy über Firebase Cloud Messaging (HTTP v1). Nur `data`, keine sichtbare Meldung.
//! Das Dienstkonto (Schlüssel-Datei aus Firebase → Projekteinstellungen → Dienstkonten) liegt nur in info.db (kv `fcm_account`).

use std::time::{Duration, Instant};

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;

use crate::api::AppState;

const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub project_id: String,
    pub private_key: String,
    pub client_email: String,
    #[serde(default = "token_uri")]
    pub token_uri: String,
}

fn token_uri() -> String {
    "https://oauth2.googleapis.com/token".into()
}

/// Prüft eine hochgeladene Schlüssel-Datei.
pub fn parse_account(v: &Value) -> Result<Account, String> {
    if v["type"].as_str() != Some("service_account") {
        return Err("Das ist keine Schlüssel-Datei eines Dienstkontos (Firebase → Projekteinstellungen → Dienstkonten)".into());
    }
    let a: Account = serde_json::from_value(v.clone()).map_err(|_| "In der Datei fehlen project_id, private_key oder client_email".to_string())?;
    if a.project_id.is_empty() || a.client_email.is_empty() {
        return Err("In der Datei fehlen Angaben".into());
    }
    jsonwebtoken::EncodingKey::from_rsa_pem(a.private_key.as_bytes()).map_err(|_| "Der private Schlüssel ist nicht lesbar".to_string())?;
    Ok(a)
}

pub fn account(st: &AppState) -> Option<Account> {
    st.store.kv("fcm_account").and_then(|s| serde_json::from_str(&s).ok())
}

/// Verbindungsdaten für die App (aus der google-services.json). Stehen nicht in der APK – die App bekommt sie beim Koppeln.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Client {
    pub project_id: String,
    pub sender_id: String,
    pub app_id: String,
    pub api_key: String,
    pub package: String,
}

/// google-services.json → [Client]. Nimmt die App, deren Paketname mit `.info` endet (IDA Info), sonst die erste.
pub fn parse_client(v: &Value) -> Result<Client, String> {
    let err = || "Das ist keine google-services.json aus Firebase (Projekteinstellungen → Meine Apps → Android)".to_string();
    let info = v.get("project_info").ok_or_else(err)?;
    let clients = v["client"].as_array().filter(|a| !a.is_empty()).ok_or_else(err)?;
    let pkg = |c: &Value| c["client_info"]["android_client_info"]["package_name"].as_str().unwrap_or("").to_string();
    let c = clients.iter().find(|c| pkg(c).ends_with(".info")).unwrap_or(&clients[0]);
    let s = |x: &Value| x.as_str().unwrap_or("").to_string();
    let out = Client {
        project_id: s(&info["project_id"]),
        sender_id: s(&info["project_number"]),
        app_id: s(&c["client_info"]["mobilesdk_app_id"]),
        api_key: s(&c["api_key"][0]["current_key"]),
        package: pkg(c),
    };
    if out.project_id.is_empty() || out.sender_id.is_empty() || out.app_id.is_empty() || out.api_key.is_empty() {
        return Err("In der google-services.json fehlen Angaben".into());
    }
    Ok(out)
}

pub fn client(st: &AppState) -> Option<Client> {
    st.store.kv("fcm_client").and_then(|s| serde_json::from_str(&s).ok())
}

#[derive(Serialize)]
struct Grant<'a> {
    iss: &'a str,
    scope: &'a str,
    aud: &'a str,
    iat: i64,
    exp: i64,
}

async fn access_token(st: &AppState, acc: &Account) -> Result<String, String> {
    let mut cache = st.fcm_token.lock().await;
    if let Some((until, tok)) = cache.as_ref() {
        if Instant::now() < *until {
            return Ok(tok.clone());
        }
    }
    let now = chrono::Utc::now().timestamp();
    let key = jsonwebtoken::EncodingKey::from_rsa_pem(acc.private_key.as_bytes()).map_err(|e| e.to_string())?;
    let jwt = jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256),
        &Grant { iss: &acc.client_email, scope: SCOPE, aud: &acc.token_uri, iat: now, exp: now + 3600 },
        &key,
    )
    .map_err(|e| e.to_string())?;
    let r = st
        .http
        .post(&acc.token_uri)
        .form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", jwt.as_str())])
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("Google nicht erreichbar: {e}"))?;
    let status = r.status();
    let body: Value = r.json().await.unwrap_or(json!({}));
    let tok = body["access_token"].as_str().filter(|_| status.is_success()).ok_or_else(|| format!("Google lehnt das Dienstkonto ab (HTTP {status})"))?;
    *cache = Some((Instant::now() + Duration::from_secs(3000), tok.to_string()));
    Ok(tok.to_string())
}

/// Schickt eine stille Nachricht. Ok(true) = zugestellt, Ok(false) = Token ungültig (App neu koppeln/öffnen).
pub async fn send(st: &AppState, token: &str, data: &[(&str, String)]) -> Result<bool, String> {
    let acc = account(st).ok_or("Push ist nicht eingerichtet (Geräte → Push: Schlüssel-Datei des Firebase-Dienstkontos hochladen)")?;
    let access = access_token(st, &acc).await?;
    let data: serde_json::Map<String, Value> = data.iter().map(|(k, v)| (k.to_string(), Value::String(v.clone()))).collect();
    let url = format!("https://fcm.googleapis.com/v1/projects/{}/messages:send", acc.project_id);
    let r = st
        .http
        .post(&url)
        .bearer_auth(&access)
        .json(&json!({"message": {"token": token, "data": data, "android": {"priority": "HIGH", "ttl": "120s"}}}))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("FCM nicht erreichbar: {e}"))?;
    match r.status().as_u16() {
        200 => Ok(true),
        404 => Ok(false),
        401 | 403 => {
            *st.fcm_token.lock().await = None;
            Err("FCM lehnt ab – Dienstkonto und Firebase-Projekt prüfen".into())
        }
        s => Err(format!("FCM antwortet {s}: {}", r.text().await.unwrap_or_default().chars().take(200).collect::<String>())),
    }
}

/// Unterschrift einer Anfrage: HMAC-SHA256 mit dem SHA-256 des Geräteschlüssels (das Handy kennt den Schlüssel, der Server nur den Hash).
pub fn sign(secret_hash: &str, msg: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret_hash.as_bytes()).expect("HMAC");
    m.update(msg.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_is_stable() {
        let h = crate::db::sha256_hex("geheim");
        assert_eq!(sign(&h, "a|grob|1"), sign(&h, "a|grob|1"));
        assert_ne!(sign(&h, "a|grob|1"), sign(&h, "a|genau|1"));
        assert_eq!(sign(&h, "x").len(), 64);
    }

    #[test]
    fn rejects_wrong_files() {
        assert!(parse_account(&json!({"type": "authorized_user"})).is_err());
        assert!(parse_account(&json!({"type": "service_account", "project_id": "p", "client_email": "a@b", "private_key": "kaputt"})).is_err());
    }

    #[test]
    fn google_services() {
        let app = |pkg: &str, id: &str| json!({"client_info": {"mobilesdk_app_id": id, "android_client_info": {"package_name": pkg}}, "api_key": [{"current_key": "AIza"}]});
        let v = json!({"project_info": {"project_id": "ida", "project_number": "123"}, "client": [app("com.x.chats", "1:123:android:a"), app("com.x.chats.info", "1:123:android:b")]});
        let c = parse_client(&v).unwrap();
        assert_eq!((c.app_id.as_str(), c.sender_id.as_str(), c.package.as_str()), ("1:123:android:b", "123", "com.x.chats.info"));
        let v = json!({"project_info": {"project_id": "ida", "project_number": "123"}, "client": [app("com.x.chats", "1:123:android:a")]});
        assert_eq!(parse_client(&v).unwrap().app_id, "1:123:android:a", "nur eine App: die nehmen");
        assert!(parse_client(&json!({"type": "service_account"})).is_err());
    }
}
