//! Link-Vorschau selbst holen (z. B. Snapchat: Beeper liefert dort keine). Holt Titel, Beschreibung und Bild aus den og:-Angaben der Seite.
//! Nur öffentliche Adressen (kein Heimnetz, kein Server-Inneres).
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use axum::response::Response;
use regex::Regex;
use serde_json::{json, Value};

use super::shape::plain;
use super::{bytes_resp, json_resp, now, ApiResult, Req};
use crate::error::ApiError;
use crate::pyhtml;
use crate::state::Shared;
use crate::util::{head_chars, py_strip};

pub const UA: &str = "Mozilla/5.0 (compatible; IDA-Chats-Linkvorschau; +facebookexternalhit/1.1)";
const OG_TTL: f64 = 6.0 * 3600.0;

fn v4_global(a: Ipv4Addr) -> bool {
    let o = a.octets();
    let n = u32::from(a);
    let in_net = |net: [u8; 4], bits: u32| (n >> (32 - bits)) == (u32::from(Ipv4Addr::from(net)) >> (32 - bits));
    // Python: `not in 100.64.0.0/10 and not is_private`; is_private ist diese Liste (Multicast 224/4 steht nicht darin)
    !(in_net([100, 64, 0, 0], 10)
        || in_net([0, 0, 0, 0], 8)
        || in_net([10, 0, 0, 0], 8)
        || in_net([127, 0, 0, 0], 8)
        || in_net([169, 254, 0, 0], 16)
        || in_net([172, 16, 0, 0], 12)
        || in_net([192, 0, 0, 0], 29)
        || in_net([192, 0, 0, 170], 31)
        || in_net([192, 0, 2, 0], 24)
        || in_net([192, 168, 0, 0], 16)
        || in_net([198, 18, 0, 0], 15)
        || in_net([198, 51, 100, 0], 24)
        || in_net([203, 0, 113, 0], 24)
        || in_net([240, 0, 0, 0], 4)
        || o == [255, 255, 255, 255])
}

fn v6_global(a: Ipv6Addr) -> bool {
    if let Some(v4) = a.to_ipv4_mapped() {
        return v4_global(v4);
    }
    let s = a.segments();
    let in_net = |net: [u16; 8], bits: u32| {
        let (x, y) = (u128::from(a), u128::from(Ipv6Addr::from(net)));
        (x >> (128 - bits)) == (y >> (128 - bits))
    };
    !(a.is_loopback()
        || a.is_unspecified()
        || in_net([0x100, 0, 0, 0, 0, 0, 0, 0], 64)
        || in_net([0x64, 0xff9b, 1, 0, 0, 0, 0, 0], 48)
        || (in_net([0x2001, 0, 0, 0, 0, 0, 0, 0], 23)
            && !(s == [0x2001, 1, 0, 0, 0, 0, 0, 1]
                || s == [0x2001, 1, 0, 0, 0, 0, 0, 2]
                || in_net([0x2001, 3, 0, 0, 0, 0, 0, 0], 32)
                || in_net([0x2001, 4, 0x112, 0, 0, 0, 0, 0], 48)
                || in_net([0x2001, 0x20, 0, 0, 0, 0, 0, 0], 28)
                || in_net([0x2001, 0x30, 0, 0, 0, 0, 0, 0], 28)))
        || in_net([0x2001, 0xdb8, 0, 0, 0, 0, 0, 0], 32)
        || in_net([0x2002, 0, 0, 0, 0, 0, 0, 0], 16)
        || in_net([0xfc00, 0, 0, 0, 0, 0, 0, 0], 7)
        || in_net([0xfe80, 0, 0, 0, 0, 0, 0, 0], 10))
}

/// `ip_address(x).is_global`
pub fn is_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => v4_global(a),
        IpAddr::V6(a) => v6_global(a),
    }
}

/// Öffentliche Adresse? Jede Anschrift, auf die der Name zeigt, muss öffentlich sein.
async fn public_url(u: &str) -> bool {
    let Ok(p) = reqwest::Url::parse(u) else { return false };
    let Some(host) = p.host_str().map(|h| h.trim_start_matches('[').trim_end_matches(']').to_string()) else { return false };
    if !matches!(p.scheme(), "http" | "https") || u.chars().count() > 2000 {
        return false;
    }
    let port = p.port_or_known_default().unwrap_or(80);
    let res = tokio::net::lookup_host((host.as_str(), port)).await;
    match res {
        Ok(addrs) => {
            let all: Vec<_> = addrs.collect();
            !all.is_empty() && all.iter().all(|a| is_global(a.ip()))
        }
        Err(_) => false,
    }
}

pub struct WebResp {
    pub content_type: String,
    pub url: reqwest::Url,
    pub body: Vec<u8>,
}

/// GET mit eigener Weiterleitung (jede Station wird geprüft) und Größenlimit.
pub async fn web_get(st: &Shared, u: &str, limit: usize) -> Option<WebResp> {
    let mut u = u.to_string();
    for _ in 0..5 {
        if !public_url(&u).await {
            return None;
        }
        let mut r = st.api.web.get(&u).send().await.ok()?;
        if r.status().is_redirection() {
            if let Some(loc) = r.headers().get("location").and_then(|v| v.to_str().ok()).filter(|l| !l.is_empty()) {
                u = r.url().join(loc).ok()?.to_string();
                continue;
            }
        }
        if r.status().as_u16() >= 400 {
            return None;
        }
        let content_type = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let url = r.url().clone();
        let mut buf: Vec<u8> = vec![];
        while let Ok(Some(chunk)) = r.chunk().await {
            buf.extend_from_slice(&chunk);
            if buf.len() > limit {
                break;
            }
        }
        buf.truncate(limit); // gelesener Anfang reicht
        return Some(WebResp { content_type, url, body: buf });
    }
    None
}

fn meta(page: &str, names: &[&str]) -> String {
    for n in names {
        let esc = regex::escape(n);
        for pat in [
            format!(r#"(?i)<meta[^>]+(?:property|name)=["']{esc}["'][^>]*content=["']([^"']*)"#),
            format!(r#"(?i)<meta[^>]+content=["']([^"']*)["'][^>]*(?:property|name)=["']{esc}["']"#),
        ] {
            if let Some(m) = Regex::new(&pat).ok().and_then(|re| re.captures(page)) {
                if !py_strip(&m[1]).is_empty() {
                    return py_strip(&pyhtml::unescape(&m[1])).to_string();
                }
            }
        }
    }
    String::new()
}

fn decode(body: &[u8], content_type: &str) -> String {
    let charset = content_type
        .to_lowercase()
        .split("charset=")
        .nth(1)
        .map(|c| c.split(';').next().unwrap_or("").trim().trim_matches('"').to_string())
        .unwrap_or_default();
    match charset.as_str() {
        "iso-8859-1" | "latin1" | "latin-1" | "windows-1252" | "us-ascii" | "ascii" => body.iter().map(|b| *b as char).collect(),
        _ => String::from_utf8_lossy(body).into_owned(),
    }
}

/// Vorschau zu einem Link: {title, summary, img, w, h}. img zeigt auf den Link selbst (wird über /link/img geladen).
pub async fn link_preview(st: Shared, r: Req) -> ApiResult<Response> {
    let url = py_strip(&r.req_q("url")?).to_string();
    let hit = st.api.c().og.get(&url).filter(|h| now(&st) - h.0 < OG_TTL).map(|h| h.1.clone());
    if let Some(h) = hit {
        return Ok(json_resp(&h));
    }
    let mut out = json!({"url": url, "title": "", "summary": "", "img": ""});
    let resp = web_get(&st, &url, 600_000).await;
    if let Some(w) = resp.filter(|_| true) {
        let ct = w.content_type.to_lowercase();
        if ct.contains("html") {
            let page = decode(&w.body, &w.content_type);
            let mut title = meta(&page, &["og:title", "twitter:title"]);
            if title.is_empty() {
                if let Some(m) = Regex::new(r"(?i)<title[^>]*>([^<]{1,300})").ok().and_then(|re| re.captures(&page)) {
                    title = py_strip(&pyhtml::unescape(&m[1])).to_string();
                }
            }
            out["title"] = json!(head_chars(&plain(&title), 200));
            out["summary"] = json!(head_chars(&plain(&meta(&page, &["og:description", "twitter:description", "description"])), 300));
            let img = meta(&page, &["og:image:secure_url", "og:image", "twitter:image", "twitter:image:src"]);
            if !img.is_empty() {
                out["img"] = json!(w.url.join(&img).map(|u| u.to_string()).unwrap_or_else(|_| img.clone()));
                for (k, n) in [("w", "og:image:width"), ("h", "og:image:height")] {
                    let v = meta(&page, &[n]);
                    out[k] = if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()) { json!(v.parse::<i64>().unwrap_or(0)) } else { Value::Null };
                }
            }
        } else if ct.starts_with("image/") {
            out["img"] = json!(url);
        }
    }
    let mut c = st.api.c();
    if c.og.len() > 2000 {
        c.og.clear();
    }
    c.og.insert(url, (now(&st), out.clone()));
    Ok(json_resp(&out))
}

pub async fn link_img(st: Shared, r: Req) -> ApiResult<Response> {
    let u = r.req_q("u")?;
    let hit = st.api.c().ogimg.get(&u).filter(|h| now(&st) - h.0 <= OG_TTL).map(|h| (h.1.clone(), h.2.clone()));
    let (data, ctype): (Arc<Vec<u8>>, String) = match hit {
        Some(h) => h,
        None => {
            let w = web_get(&st, &u, 8_000_000).await;
            let ctype = w.as_ref().map(|w| py_strip(w.content_type.split(';').next().unwrap_or("")).to_lowercase()).unwrap_or_default();
            let Some(w) = w.filter(|_| ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"].contains(&ctype.as_str())) else {
                return Err(ApiError::new(404, "Kein Bild"));
            };
            let data = Arc::new(w.body);
            let mut c = st.api.c();
            if c.ogimg.values().map(|x| x.1.len()).sum::<usize>() > 80_000_000 {
                c.ogimg.clear();
            }
            c.ogimg.insert(u, (now(&st), data.clone(), ctype.clone()));
            (data, ctype)
        }
    };
    Ok(bytes_resp(
        200,
        Some(&ctype),
        &[
            ("cache-control", "private, max-age=86400".into()),
            ("content-security-policy", "default-src 'none'".into()),
            ("x-content-type-options", "nosniff".into()),
        ],
        data.to_vec(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oeffentlich_wie_python() {
        for (ip, ok) in [
            ("8.8.8.8", true),
            ("127.0.0.1", false),
            ("10.1.2.3", false),
            ("192.168.1.1", false),
            ("100.64.1.1", false),
            ("169.254.1.1", false),
            ("172.31.0.1", false),
            ("224.0.0.1", true),
            ("::1", false),
            ("fe80::1", false),
            ("fd00::1", false),
            ("2606:4700::1111", true),
            ("::ffff:10.0.0.1", false),
        ] {
            assert_eq!(is_global(ip.parse().unwrap()), ok, "{ip}");
        }
    }
}
