//! Wer darf? Oberfläche und API: Cloudflare Access (JWT geprüft, wenn ACCESS_TEAM + ACCESS_AUD gesetzt) oder IDA mit Bearer-Token.
//! Das Handy (/api/v1/device/*) meldet sich nur mit seinem Geräteschlüssel an – dort steht kein Cloudflare Access davor.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::extract::FromRequestParts;
use axum::http::{request::Parts, HeaderMap, Method, StatusCode};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;

use crate::api::{ApiError, AppState};

#[derive(Default)]
pub struct Jwks {
    at: Option<Instant>,
    team: String,
    keys: HashMap<String, DecodingKey>,
}

#[derive(Deserialize)]
struct JwkSet {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kid: String,
    #[serde(default)]
    n: String,
    #[serde(default)]
    e: String,
}

#[derive(Deserialize)]
struct Claims {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    common_name: Option<String>,
}

pub fn bearer(h: &HeaderMap) -> Option<String> {
    let v = h.get("authorization")?.to_str().ok()?;
    let (k, t) = v.split_once(' ')?;
    k.eq_ignore_ascii_case("bearer").then(|| t.trim().to_string()).filter(|t| !t.is_empty())
}

fn cookie(h: &HeaderMap, name: &str) -> Option<String> {
    for v in h.get_all("cookie") {
        for part in v.to_str().ok()?.split(';') {
            if let Some((k, val)) = part.trim().split_once('=') {
                if k == name {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

/// Vergleich in konstanter Zeit.
pub fn same(a: &str, b: &str) -> bool {
    use sha2::{Digest, Sha256};
    let (x, y) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    x.iter().zip(y.iter()).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0 && !a.is_empty()
}

async fn verify_access(st: &AppState, token: &str) -> Option<String> {
    let cfg = &st.cfg;
    let kid = decode_header(token).ok()?.kid?;
    let key = {
        let mut j = st.jwks.lock().await;
        let stale = j.at.map(|t| t.elapsed() > Duration::from_secs(3600)).unwrap_or(true) || j.team != cfg.access_team;
        if stale || !j.keys.contains_key(&kid) {
            let url = format!("https://{}.cloudflareaccess.com/cdn-cgi/access/certs", cfg.access_team);
            match st.http.get(&url).timeout(Duration::from_secs(10)).send().await {
                Ok(r) => match r.json::<JwkSet>().await {
                    Ok(set) => {
                        j.keys = set.keys.into_iter().filter_map(|k| DecodingKey::from_rsa_components(&k.n, &k.e).ok().map(|d| (k.kid, d))).collect();
                        j.at = Some(Instant::now());
                        j.team = cfg.access_team.clone();
                    }
                    Err(e) => tracing::warn!("Access-Schlüssel unlesbar: {e}"),
                },
                Err(e) => tracing::warn!("Access-Schlüssel nicht erreichbar: {e}"),
            }
        }
        j.keys.get(&kid).cloned()?
    };
    let mut v = Validation::new(Algorithm::RS256);
    v.set_audience(&[cfg.access_aud.as_str()]);
    v.set_issuer(&[format!("https://{}.cloudflareaccess.com", cfg.access_team)]);
    match decode::<Claims>(token, &key, &v) {
        Ok(d) => Some(d.claims.email.or(d.claims.common_name).unwrap_or_else(|| "access".into())),
        Err(e) => {
            tracing::info!("Access-JWT abgelehnt: {e}");
            None
        }
    }
}

pub fn secured(st: &AppState) -> bool {
    let c = &st.cfg;
    !c.ida_token.is_empty() || (!c.access_team.is_empty() && !c.access_aud.is_empty()) || c.allow_open
}

/// Name des Aufrufers oder None (= nicht erlaubt).
pub async fn who(st: &AppState, h: &HeaderMap) -> Option<String> {
    let c = &st.cfg;
    if let Some(b) = bearer(h) {
        if !c.ida_token.is_empty() && same(&b, &c.ida_token) {
            return Some("ida".into());
        }
    }
    let tok = h.get("cf-access-jwt-assertion").and_then(|v| v.to_str().ok()).map(String::from).or_else(|| cookie(h, "CF_Authorization"));
    if !c.access_team.is_empty() && !c.access_aud.is_empty() {
        if let Some(t) = tok {
            if let Some(w) = verify_access(st, &t).await {
                return Some(w);
            }
        }
    }
    // Kopfzeilen von Cloudflare werden NICHT ungeprüft geglaubt (wer Port 8097 erreicht, könnte sie fälschen) –
    // Browser kommen nur mit geprüftem Access-JWT rein. ALLOW_OPEN=1 nur zum Testen.
    c.allow_open.then(|| "lokal".into())
}

/// Origin (falls gesendet) = diese Seite: Host-Kopfzeile oder die öffentliche Adresse.
fn origin_ok(st: &AppState, h: &HeaderMap) -> bool {
    let Some(o) = h.get("origin").and_then(|v| v.to_str().ok()) else { return true };
    let o = o.split("://").last().unwrap_or("").trim_end_matches('/').to_lowercase();
    let host = h.get("host").and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    let public = st.cfg.public_url.split("://").last().unwrap_or("").trim_end_matches('/').to_lowercase();
    o == host || (!public.is_empty() && o == public)
}

/// Angemeldeter Nutzer (Browser) oder IDA.
pub struct User(pub String);

impl FromRequestParts<AppState> for User {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        match who(st, &parts.headers).await {
            Some(w) => {
                if w != "ida" && parts.method != Method::GET && !origin_ok(st, &parts.headers) {
                    return Err(ApiError(StatusCode::FORBIDDEN, "Fremde Seite".into()));
                }
                Ok(User(w))
            }
            None if st.cfg.access_team.is_empty() || st.cfg.access_aud.is_empty() => Err(ApiError(
                if secured(st) { StatusCode::UNAUTHORIZED } else { StatusCode::SERVICE_UNAVAILABLE },
                "Die Website braucht INFO_ACCESS_TEAM + INFO_ACCESS_AUD (Cloudflare Access) in der .env – ohne bleibt sie zu.".into(),
            )),
            None if !secured(st) => Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "Info ist noch nicht abgesichert – INFO_IDA_TOKEN bzw. INFO_ACCESS_TEAM + INFO_ACCESS_AUD in der .env setzen.".into(),
            )),
            None => Err(ApiError(StatusCode::UNAUTHORIZED, "Nicht angemeldet".into())),
        }
    }
}

/// Gekoppeltes Handy (Bearer = Geräteschlüssel) → Geräte-id.
pub struct DeviceAuth(pub String);

impl FromRequestParts<AppState> for DeviceAuth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let secret = bearer(&parts.headers).ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "Geräteschlüssel fehlt".into()))?;
        st.store.device_by_secret(&secret).map(DeviceAuth).ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "Gerät unbekannt – neu koppeln".into()))
    }
}
