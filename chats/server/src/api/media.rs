//! Dateien: Bilder, Audio, Video (mit Bereichsanfragen), Sticker-Favoriten, Profilbilder (api.py: `/media`, `/video`, `/image`, `/stickers*`,
//! `/avatar*`).
use std::sync::Arc;
use std::sync::OnceLock;

use axum::response::Response;
use base64::Engine;
use futures_util::future::join_all;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{bytes_resp, check_ids, db, json_resp, ApiResult, Req};
use crate::beeper::{file_url, sniff, Param};
use crate::error::ApiError;
use crate::groupav;
use crate::state::Shared;
use crate::store::{sticker_id, MAX_STICKER};
use crate::util::{py_str, py_strip, quote};

const MEDIA_MAX: usize = 60 * 1024 * 1024; // größer wird nichts geholt
const MEDIA_CACHE: usize = 120 * 1024 * 1024; // so viel hält der Dienst im Speicher (zuletzt benutzte zuerst raus)
pub const RANGE_CHUNK: usize = 2 * 1024 * 1024;
const INFO_TTL: f64 = 3600.0;

macro_rules! re {
    ($pat:expr) => {{
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new($pat).expect("gültiges Muster"))
    }};
}

fn safe_mime(ct: &str) -> bool {
    re!(r"(?is)^(image/(png|jpe?g|gif|webp|avif|heic)|audio/[\w.+-]+|video/[\w.+-]+)(;.*)?$").is_match(ct)
}

pub fn check_src(src: &str) -> ApiResult<()> {
    if !(crate::api::shape::src_ok(src)
        || crate::api::shape::is_local(src)
        || src.starts_with("untis:")
        || src.starts_with("ida:")
        || re!(r"^voicepre:[0-9a-f]{16}$").is_match(src)
        || crate::whatsapp::vo_src_ok(src)
        || re!(r"^igstory:\d{1,30}\.(jpg|mp4)\n?$").is_match(src))
    {
        return Err(ApiError::new(400, "Ungültige Adresse"));
    }
    Ok(())
}

fn mime_part(mime: &str) -> String {
    py_strip(mime.split(';').next().unwrap_or("")).to_lowercase()
}

/// `fetch_media`: holt die Datei (gesicherte zuerst, sonst Ida/WebUntis, lokale bei Beeper über die REST-API, sonst über MCP).
pub async fn fetch_media(st: &Shared, src: &str, mime: &str) -> ApiResult<(Vec<u8>, String)> {
    let s2 = src.to_string();
    if let Some(saved) = db(st, move |s| s.load_file(&s2)).await? {
        return Ok(saved); // gesicherter Snap: bleibt, auch wenn Beeper ihn gelöscht hat
    }
    if src.starts_with("untis:") {
        let data = crate::untis::file_bytes(st, src).await?;
        let ct = if safe_mime(mime) { mime_part(mime) } else { Some(sniff(&data)).filter(|s| !s.is_empty()).unwrap_or("application/octet-stream").to_string() };
        return Ok((data, ct));
    }
    if crate::whatsapp::vo_src_ok(src) {
        return crate::whatsapp::viewonce_bytes(st, src).await;
    }
    if src.starts_with("ida:") {
        let data = crate::ida::file_bytes(st, src).await?;
        let ct = if safe_mime(mime) { mime_part(mime) } else { Some(sniff(&data)).filter(|s| !s.is_empty()).unwrap_or("application/octet-stream").to_string() };
        return Ok((data, ct));
    }
    if crate::api::shape::is_local(src) {
        // lokal bei Beeper: über die REST-API (assets/serve) holen
        if st.api.rest.base().is_empty() {
            return Err(ApiError::new(409, "Beeper ist nicht eingerichtet"));
        }
        let r = st.api.rest.get_with("/v1/assets/serve", &[("url", src.into())], Some(std::time::Duration::from_secs(120))).await?;
        if r.status != 200 || r.body.is_empty() {
            return Err(ApiError::new(404, "Keine Datei"));
        }
        let mut ct = mime_part(&r.content_type);
        if !safe_mime(&ct) {
            // Beeper sagt meist nur octet-stream: Typ aus der Nachricht oder aus den ersten Bytes
            ct = if safe_mime(mime) {
                mime_part(mime)
            } else {
                let s = sniff(&r.body);
                if s.is_empty() {
                    "application/octet-stream".into()
                } else {
                    s.into()
                }
            };
        }
        return Ok((r.body, ct));
    }
    let mime_ok = mime
        .split_once('/')
        .is_some_and(|(a, b)| !a.is_empty() && a.chars().all(|c| crate::util::is_word(c) || ".+-".contains(c)) && crate::util::word_run(b, ".+;= -", 1, 80));
    let args = json!({"srcURL": src, "mimeType": if mime_ok { json!(mime) } else { Value::Null }});
    let parts = st.api.beeper.content("get_attachment_image", args).await?;
    let part = parts.iter().find(|p| p.get("data").is_some_and(crate::util::truthy) && p.get("mimeType").is_some_and(crate::util::truthy));
    let Some(part) = part else { return Err(ApiError::new(404, "Keine Datei")) };
    let data = base64::engine::general_purpose::STANDARD.decode(py_str(&part["data"])).map_err(|_| ApiError::new(404, "Keine Datei"))?;
    Ok((data, py_str(&part["mimeType"])))
}

fn remember_hash(st: &Shared, src: &str, data: &[u8], ct: &str) -> Option<String> {
    if src.is_empty() || !ct.starts_with("image/") || data.len() > MAX_STICKER {
        return None;
    }
    let sid = sticker_id(data);
    let mut c = st.api.c();
    c.media_hash.remove(&src.to_string());
    if c.media_hash.len() >= 5000 {
        c.media_hash.pop_first();
    }
    c.media_hash.set(src.to_string(), sid.clone());
    Some(sid)
}

/// Holt eine Datei (Bild, Audio, Video) von Beeper – per MCP (mxc://) oder REST (lokale Datei bei Beeper); im Speicher gemerkt.
pub async fn media_bytes(st: &Shared, src: &str, mime: &str) -> ApiResult<(Arc<Vec<u8>>, String)> {
    let hit = {
        let mut c = st.api.c();
        let key = src.to_string();
        let h = c.media.get(&key).cloned();
        if h.is_some() {
            c.media.touch(&key); // als zuletzt benutzt merken
        }
        h
    };
    if let Some((d, ct)) = hit {
        if !st.api.c().media_hash.contains(&src.to_string()) {
            remember_hash(st, src, &d, &ct);
        }
        return Ok((d, ct));
    }
    // dieselbe Datei nur einmal holen, verschiedene parallel
    let lock = st.api.media_locks.lock().unwrap_or_else(|e| e.into_inner()).entry(src.to_string()).or_default().clone();
    let _g = lock.lock().await;
    let again = st.api.c().media.get(&src.to_string()).cloned();
    if let Some(h) = again {
        return Ok(h);
    }
    let fetched = {
        let _gate = st.api.media_gate.acquire().await;
        fetch_media(st, src, mime).await
    };
    let (data, ct) = match fetched {
        Ok(x) => x,
        Err(e) => {
            st.api.media_locks.lock().unwrap_or_else(|e| e.into_inner()).remove(src);
            return Err(e);
        }
    };
    if data.len() > MEDIA_MAX {
        st.api.media_locks.lock().unwrap_or_else(|e| e.into_inner()).remove(src);
        return Err(ApiError::new(413, "Datei zu groß"));
    }
    let data = Arc::new(data);
    {
        let mut c = st.api.c();
        c.media.set(src.to_string(), (data.clone(), ct.clone()));
        c.media_size += data.len();
    }
    remember_hash(st, src, &data, &ct);
    {
        let mut c = st.api.c();
        while c.media_size > MEDIA_CACHE && c.media.len() > 1 {
            if let Some((_, (old, _))) = c.media.pop_first() {
                c.media_size = c.media_size.saturating_sub(old.len());
            }
        }
    }
    st.api.media_locks.lock().unwrap_or_else(|e| e.into_inner()).remove(src);
    Ok((data, ct))
}

/// Datei ausliefern: Bilder/Audio/Video direkt (mit Bereichsanfragen), alles andere nur als Download.
pub fn bytes_response(st: &Shared, req: &Req, data: &[u8], ctype: &str, name: &str) -> Response {
    let ctype = if safe_mime(ctype) { ctype } else { "application/octet-stream" }; // alles andere (HTML, SVG …) nur als Download, nie im Browser ausführen
    let mut headers: Vec<(&str, String)> = vec![
        ("cache-control", "private, max-age=86400".into()),
        ("content-security-policy", "default-src 'none'".into()),
        ("x-content-type-options", "nosniff".into()),
        ("accept-ranges", "bytes".into()),
    ];
    if ctype == "application/octet-stream" {
        let mut v = "attachment".to_string();
        if !name.is_empty() {
            v += &format!("; filename*=UTF-8''{}", percent_encoding::utf8_percent_encode(name, &SLASH_SAFE));
        }
        headers.push(("content-disposition", v));
    }
    let hdr = req.header("range");
    if let Some(c) = re!(r"^bytes=(\d*)-(\d*)\n?$").captures(hdr) {
        let (a, b) = (c.get(1).map_or("", |m| m.as_str()), c.get(2).map_or("", |m| m.as_str()));
        if !a.is_empty() || !b.is_empty() {
            let n = data.len() as i128;
            let big = |s: &str| s.parse::<i128>().unwrap_or(i128::MAX / 4);
            let (start, mut end) = if !a.is_empty() { (big(a), if b.is_empty() { n - 1 } else { big(b) }) } else { ((n - big(b)).max(0), n - 1) };
            if !a.is_empty() && b.is_empty() {
                // „ab hier bis Ende“: nur ein Stück. Sonst schickt jede Anfrage des Players den Rest eines großen Videos (58 MB) durch den
                // Tunnel, er bricht ab, fragt neu – und das Video lädt nie
                end = start + st.api.range_chunk() as i128 - 1;
            }
            end = end.min(n - 1);
            if start > end {
                return bytes_resp(416, None, &[("content-range", format!("bytes */{n}"))], vec![]);
            }
            headers.push(("content-range", format!("bytes {start}-{end}/{n}")));
            return bytes_resp(206, Some(ctype), &headers, data[start as usize..=end as usize].to_vec());
        }
    }
    bytes_resp(200, Some(ctype), &headers, data.to_vec())
}

/// `quote(s)` (Python-Standard: `/` bleibt)
const SLASH_SAFE: percent_encoding::AsciiSet = percent_encoding::NON_ALPHANUMERIC.remove(b'_').remove(b'.').remove(b'-').remove(b'~').remove(b'/');

pub async fn media(st: Shared, r: Req) -> ApiResult<Response> {
    let src = r.req_q("src")?;
    let mime = r.qs("mime");
    check_src(&src)?;
    let (data, ctype) = media_bytes(&st, &src, &mime).await?;
    Ok(bytes_response(&st, &r, &data, &ctype, ""))
}

pub async fn image(st: Shared, r: Req) -> ApiResult<Response> {
    let src = r.req_q("src")?;
    check_src(&src)?;
    let (data, ctype) = media_bytes(&st, &src, "").await?;
    Ok(bytes_response(&st, &r, &data, &ctype, ""))
}

/// Instagram-Reel/Video direkt als MP4 ausliefern (ohne die Instagram-Web-Oberfläche darum herum).
pub async fn ig_video(st: Shared, r: Req) -> ApiResult<Response> {
    let url = r.req_q("url")?;
    let Some(m) = re!(r"(?i)^https?://(?:www\.)?instagram\.com/(?:reel|reels|p|tv)/([A-Za-z0-9_-]{5,40})").captures(py_strip(&url)) else {
        return Err(ApiError::new(400, "Kein unterstützter Video-Link"));
    };
    let code = m[1].to_string();
    let key = format!("ig:{code}");
    if !st.api.c().media.contains(&key) {
        let _gate = st.api.media_gate.acquire().await;
        let err = |_| ApiError::new(502, "Video nicht erreichbar");
        let first = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(ApiError::internal)?;
        let resp =
            first.get(format!("https://kkinstagram.com/reel/{code}/")).header("user-agent", "TelegramBot (like TwitterBot)").send().await.map_err(err)?;
        let loc = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        if !loc.to_lowercase().starts_with("https://") {
            return Err(ApiError::new(404, "Video nicht direkt abrufbar"));
        }
        let second = reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build().map_err(ApiError::internal)?;
        let v = second.get(&loc).send().await.map_err(err)?;
        let status = v.status().as_u16();
        let body = v.bytes().await.map_err(err)?.to_vec();
        if status >= 400 || body.is_empty() {
            return Err(ApiError::new(404, "Video nicht ladbar"));
        }
        if body.len() <= MEDIA_MAX {
            st.api.c().media.set(key.clone(), (Arc::new(body), "video/mp4".into()));
        } else {
            return Ok(bytes_response(&st, &r, &body, "video/mp4", &format!("{code}.mp4")));
        }
    }
    let (data, ctype) = st.api.c().media.get(&key).cloned().unwrap_or_default();
    Ok(bytes_response(&st, &r, &data, &ctype, &format!("{code}.mp4")))
}

// ---------------- Sticker ----------------
#[derive(Deserialize)]
struct StickerAdd {
    src: String,
    #[serde(default)]
    mime: String,
}

fn sticker_id_ok(s: &str) -> bool {
    re!(r"^[0-9a-f]{32}\n?$").is_match(s)
}

pub async fn sticker_list(st: Shared, _r: Req) -> ApiResult<Response> {
    let items = db(&st, |s| s.stickers()).await?;
    Ok(json_resp(&json!({"items": items})))
}

pub async fn sticker_add(st: Shared, r: Req) -> ApiResult<Response> {
    let body: StickerAdd = r.json()?;
    for (k, v, max) in [("src", &body.src, 4000), ("mime", &body.mime, 120)] {
        if v.chars().count() > max {
            return Err(ApiError::str_too_long(&[json!("body"), json!(k)], max, &json!(v)));
        }
    }
    check_src(&body.src)?;
    let (data, ct) = media_bytes(&st, &body.src, &body.mime).await?;
    if !ct.starts_with("image/") {
        return Err(ApiError::new(415, "Das ist kein Bild-Sticker"));
    }
    if data.len() > MAX_STICKER {
        return Err(ApiError::new(413, "Sticker zu groß"));
    }
    let (d2, ct2, src) = (data.clone(), ct.clone(), body.src.clone());
    let (already, id) = db(&st, move |s| -> Result<_, crate::store::StoreError> {
        let already = s.has_sticker(&sticker_id(&d2))?;
        Ok((already, s.add_sticker(&d2, &ct2, &src)?))
    })
    .await?;
    Ok(json_resp(&json!({"ok": true, "id": id, "already": already})))
}

/// Prüft per SHA-256, ob ein Sticker (auch mit anderer Beeper-Quelle) schon in den Favoriten liegt.
pub async fn sticker_check(st: Shared, r: Req) -> ApiResult<Response> {
    let src = r.req_q("src")?;
    let mime = r.qs("mime");
    check_src(&src)?;
    let known = st.api.c().media_hash.get(&src).cloned();
    let sid = match known {
        Some(s) => Some(s),
        None => {
            let (data, ct) = media_bytes(&st, &src, &mime).await?;
            if !ct.starts_with("image/") || data.len() > MAX_STICKER {
                return Ok(json_resp(&json!({"id": null, "favorite": false})));
            }
            remember_hash(&st, &src, &data, &ct)
        }
    };
    let fav = match &sid {
        Some(s) => st.store.has_sticker(s)?,
        None => false,
    };
    Ok(json_resp(&json!({"id": sid, "favorite": fav})))
}

pub async fn sticker_file(st: Shared, r: Req) -> ApiResult<Response> {
    let sid = r.p("sid").to_string();
    let got = if sticker_id_ok(&sid) { db(&st, move |s| s.sticker(&sid)).await? } else { None };
    let Some((data, ct)) = got else { return Err(ApiError::new(404, "Sticker nicht gefunden")) };
    Ok(bytes_response(&st, &r, &data, &ct, ""))
}

pub async fn sticker_del(st: Shared, r: Req) -> ApiResult<Response> {
    let sid = r.p("sid").to_string();
    if !sticker_id_ok(&sid) {
        return Err(ApiError::new(404, "Sticker nicht gefunden"));
    }
    db(&st, move |s| s.del_sticker(&sid)).await?;
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- Profilbilder (REST-API von Beeper Desktop; das MCP liefert keine Bilder) ----------------
pub async fn chat_info(st: &Shared, chat_id: &str) -> ApiResult<Value> {
    if let Some((t, v)) = st.api.c().info.get(&chat_id.to_string()) {
        if super::now(st) - t < INFO_TTL {
            return Ok(v.clone());
        }
    }
    let r = st.api.rest.get(&format!("/v1/chats/{}", quote(chat_id)), &[]).await?;
    let info = if r.status != 200 {
        json!({"img": "", "people": {}})
    } else {
        let d = r.json().unwrap_or(Value::Null);
        let mut people = serde_json::Map::new();
        let items =
            d.get("participants").filter(|v| crate::util::truthy(v)).and_then(|p| p.get("items")).and_then(Value::as_array).cloned().unwrap_or_default();
        for p in items.iter().filter(|p| p.get("id").is_some_and(crate::util::truthy)) {
            people.insert(
                py_str(&p["id"]),
                json!({"name": p.get("fullName").filter(|v| crate::util::truthy(v)).cloned().unwrap_or(json!("")), "img": file_url(p.get("imgURL").and_then(Value::as_str)),
                       "self": p.get("isSelf").is_some_and(crate::util::truthy)}),
            );
        }
        let mut img = file_url(d.get("imgURL").and_then(Value::as_str));
        if img.is_empty() && d.get("type").and_then(Value::as_str) == Some("single") {
            // Einzelchat: Bild der anderen Person
            img = people
                .values()
                .find(|p| !p["self"].as_bool().unwrap_or(false) && !p["img"].as_str().unwrap_or("").is_empty())
                .map(|p| py_str(&p["img"]))
                .unwrap_or_default();
        }
        json!({"img": img, "people": people, "group": d.get("type").and_then(Value::as_str) == Some("group")})
    };
    let mut c = st.api.c();
    if c.info.len() > 1000 {
        c.info.pop_first();
    }
    c.info.set(chat_id.to_string(), (super::now(st), info.clone()));
    Ok(info)
}

pub async fn avatar_bytes(st: &Shared, url: &str) -> ApiResult<Option<(Arc<Vec<u8>>, String)>> {
    if let Some(h) = st.api.c().avatars.get(&url.to_string()) {
        return Ok(h.clone());
    }
    let r = st.api.rest.get("/v1/assets/serve", &[("url", Param::S(url.to_string()))]).await?;
    let mut out = None;
    if r.status == 200 && r.body.len() < 5 * 1024 * 1024 {
        let ct = sniff(&r.body);
        if !ct.is_empty() {
            out = Some((Arc::new(r.body), ct.to_string()));
        }
    }
    let mut c = st.api.c();
    if c.avatars.len() > 800 {
        c.avatars.pop_first();
    }
    c.avatars.set(url.to_string(), out.clone());
    Ok(out)
}

/// Gruppe ohne eigenes Bild: die Mitglieder (Profilbild oder Buchstabe) dicht in einem großen Kreis (groupav, SVG mit eingebetteten Bildern).
async fn group_collage(st: &Shared, info: &Value, seed: &str) -> Option<(Vec<u8>, String)> {
    let people: Vec<(String, Value)> = info["people"]
        .as_object()?
        .iter()
        .filter(|(_, p)| !p["self"].as_bool().unwrap_or(false))
        .take(groupav::MAX_PEOPLE)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if people.is_empty() {
        return None;
    }
    let got = join_all(people.iter().map(|(_, p)| async move {
        let img = py_str(&p["img"]);
        if img.is_empty() {
            None
        } else {
            avatar_bytes(st, &img).await.ok().flatten()
        }
    }))
    .await;
    let members: Vec<groupav::Member> = people
        .iter()
        .zip(got)
        .map(|((pid, p), g)| groupav::Member {
            key: pid.clone(),
            name: py_str(&p["name"]),
            img: g.filter(|g| g.0.len() < 400 * 1024).map(|(d, ct)| (d.to_vec(), ct)),
        })
        .collect();
    Some((groupav::render(&members, seed), "image/svg+xml".into()))
}

fn avatar_id_ok(s: &str) -> bool {
    crate::util::word_run(s, "!:.@=+-", 1, 300)
}

/// Profilbild eines Chats (Gruppenbild bzw. Bild der anderen Person) oder – mit user – eines Gruppenmitglieds.
pub async fn avatar(st: Shared, r: Req) -> ApiResult<Response> {
    let chat_id = r.p("chat_id").to_string();
    let user = r.qs("user");
    if !avatar_id_ok(&chat_id) || user.chars().count() > 300 {
        return Err(ApiError::new(400, "Ungültige ID"));
    }
    if user.is_empty() {
        let c = chat_id.clone();
        if let Some((data, ct)) = db(&st, move |s| s.chat_avatar(&c)).await? {
            // eigenes Bild geht vor Beeper
            return Ok(bytes_resp(
                200,
                Some(&ct),
                &[("cache-control", "private, max-age=31536000, immutable".into()), ("x-content-type-options", "nosniff".into())],
                data,
            ));
        }
    }
    let info = chat_info(&st, &chat_id).await?;
    let url = if user.is_empty() { py_str(&info["img"]) } else { info["people"].get(&user).and_then(|p| p.get("img")).map(py_str).unwrap_or_default() };
    let mut got: Option<(Vec<u8>, String)> = if url.is_empty() { None } else { avatar_bytes(&st, &url).await?.map(|(d, ct)| (d.to_vec(), ct)) };
    if got.is_none() && user.is_empty() && info.get("group").is_some_and(crate::util::truthy) {
        got = group_collage(&st, &info, &chat_id).await;
    }
    match got {
        None => Ok(bytes_resp(404, None, &[("cache-control", "private, max-age=3600".into())], vec![])),
        Some((data, ct)) => {
            Ok(bytes_resp(200, Some(&ct), &[("cache-control", "private, max-age=86400".into()), ("x-content-type-options", "nosniff".into())], data))
        }
    }
}

const AV_MIME: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

fn own_av_id(chat_id: &str) -> ApiResult<()> {
    if !avatar_id_ok(chat_id) || chat_id == "ida" || chat_id.starts_with("ida:") || chat_id.starts_with("untis:") || chat_id.starts_with("kept:") {
        return Err(ApiError::new(400, "Für diesen Chat geht kein eigenes Bild"));
    }
    Ok(())
}

pub async fn own_avatars(st: Shared, _r: Req) -> ApiResult<Response> {
    let a = db(&st, |s| s.chat_avatars()).await?;
    Ok(json_resp(&json!({"avatars": a})))
}

pub async fn put_own_avatar(st: Shared, r: Req) -> ApiResult<Response> {
    let file = super::multipart_file(&r, "file").await?;
    let chat_id = r.p("chat_id").to_string();
    own_av_id(&chat_id)?;
    let data = file.data;
    if data.is_empty() || data.len() > 5 * 1024 * 1024 {
        return Err(ApiError::new(400, "Bild fehlt oder ist größer als 5 MB"));
    }
    let mime = file.content_type.filter(|c| AV_MIME.contains(&c.as_str())).unwrap_or_else(|| "image/jpeg".into());
    let c = chat_id.clone();
    let avatars = db(&st, move |s| -> Result<_, crate::store::StoreError> {
        s.set_chat_avatar(&c, Some(&data), &mime)?;
        s.chat_avatars()
    })
    .await?;
    st.bus.publish(&json!({"type": "avatars"}));
    Ok(json_resp(&json!({"ok": true, "avatars": avatars})))
}

pub async fn delete_own_avatar(st: Shared, r: Req) -> ApiResult<Response> {
    let chat_id = r.p("chat_id").to_string();
    own_av_id(&chat_id)?;
    let avatars = db(&st, move |s| -> Result<_, crate::store::StoreError> {
        s.set_chat_avatar(&chat_id, None, "")?;
        s.chat_avatars()
    })
    .await?;
    st.bus.publish(&json!({"type": "avatars"}));
    Ok(json_resp(&json!({"ok": true, "avatars": avatars})))
}

#[allow(dead_code)]
fn _unused() {
    let _ = check_ids(&[]);
}
