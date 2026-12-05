//! Kleinkram der Schnittstelle: health, Oberflächen-Einstellungen und Hintergrundbilder, App-Meldungen, Entwürfe, Chat-Info, Ereignisstrom (SSE).
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::body::Body;
use axum::response::Response;
use futures_util::future::join_all;
use futures_util::stream;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::list::{beeper_nets, BEEPER_ONLY};
use super::media::chat_info as chat_info_impl;
use super::messages::{chat_caps, group_members};
use super::shape::{caps_edit, gs, plain};
use super::{bytes_resp, check_ids, db, json_resp, now, ApiResult, Req};
use crate::beeper::Param;
use crate::error::ApiError;
use crate::hooks;
use crate::state::Shared;
use crate::util::{dumps, head_chars, py_int, py_str, py_strip, truthy};

pub use super::media::chat_info;

pub async fn health(_st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn ui_get(st: Shared, _r: Req) -> ApiResult<Response> {
    let v = db(&st, |s| s.ui_settings()).await?;
    Ok(json_resp(&v))
}

pub async fn ui_put(st: Shared, r: Req) -> ApiResult<Response> {
    #[derive(Deserialize)]
    struct UiIn {
        #[serde(default)]
        pv: Option<Value>,
        #[serde(default)]
        bg: Option<Value>,
    }
    let body: UiIn = r.json()?;
    let mut patch = Map::new();
    for (k, v) in [("pv", body.pv), ("bg", body.bg)] {
        if let Some(v) = v {
            if !v.is_object() {
                return Err(ApiError::not_dict(&[json!("body"), json!(k)], &v));
            }
            patch.insert(k.into(), v);
        }
    }
    let patch = Value::Object(patch);
    let out = db(&st, move |s| s.save_ui_settings(&patch)).await?;
    st.bus.publish(&json!({"type": "ui", "rev": out["rev"]}));
    Ok(json_resp(&out))
}

const BG_TYPES: [&str; 4] = ["image/jpeg", "image/png", "image/webp", "image/gif"];

pub async fn bg_image_put(st: Shared, r: Req) -> ApiResult<Response> {
    let file = super::multipart_file(&r, "file").await?;
    let ct = py_strip(file.content_type.as_deref().unwrap_or("").split(';').next().unwrap_or("")).to_lowercase();
    if !BG_TYPES.contains(&ct.as_str()) {
        return Err(ApiError::new(400, "Nur JPEG, PNG, WebP oder GIF"));
    }
    let data = file.data;
    if data.is_empty() {
        return Err(ApiError::new(400, "Leere Datei"));
    }
    if data.len() > crate::store::MAX_BG_IMAGE {
        return Err(ApiError::new(400, format!("Bild zu groß (max. {} MB)", crate::store::MAX_BG_IMAGE / (1024 * 1024))));
    }
    let id = db(&st, move |s| s.save_bg_image(&data, &ct)).await?;
    Ok(json_resp(&json!({"id": id})))
}

pub async fn bg_image_get(st: Shared, r: Req) -> ApiResult<Response> {
    let bid = r.p("bid").to_string();
    if !(bid.len() == 32 && bid.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))) {
        return Err(ApiError::new(400, "Ungültige Bild-ID"));
    }
    let Some((data, ct)) = db(&st, move |s| s.load_bg_image(&bid)).await? else { return Err(ApiError::new(404, "Bild nicht gefunden")) };
    Ok(bytes_resp(200, Some(&ct), &[("cache-control", "private, max-age=31536000, immutable".into()), ("x-content-type-options", "nosniff".into())], data))
}

/// Kurze Meldungen der App (z. B. Sprachaufnahme: Format, Größe, Fehler) – nur fürs Log, damit Fehler am Handy sichtbar werden.
pub async fn client_log(_st: Shared, r: Req) -> ApiResult<Response> {
    #[derive(Deserialize)]
    struct ClientLog {
        what: String,
        #[serde(default)]
        info: Option<Value>,
    }
    let body: ClientLog = r.json()?;
    if body.what.chars().count() > 60 {
        return Err(ApiError::str_too_long(&[json!("body"), json!("what")], 60, &json!(body.what)));
    }
    if let Some(i) = &body.info {
        if !i.is_object() {
            return Err(ApiError::not_dict(&[json!("body"), json!("info")], i));
        }
    }
    let info = head_chars(&dumps(&body.info.unwrap_or(json!({}))), 500).to_string();
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let what = RE.get_or_init(|| regex::Regex::new(r"[^\w .:-]").expect("gültig")).replace_all(&body.what, "").into_owned();
    tracing::info!(target: "ida.chats", "App: {} {info}", head_chars(&what, 60));
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn draft_list(st: Shared, _r: Req) -> ApiResult<Response> {
    let d = db(&st, |s| s.drafts()).await?;
    Ok(json_resp(&json!({"items": d})))
}

/// Entwürfe gesammelt sichern (beim Verlassen eines Chats oder wenn die App in den Hintergrund geht). Neuer gewinnt.
pub async fn draft_save(st: Shared, r: Req) -> ApiResult<Response> {
    #[derive(Deserialize)]
    struct Drafts {
        #[serde(default)]
        items: Map<String, Value>,
    }
    let body: Drafts = r.json()?;
    if body.items.len() > 200 {
        return Err(ApiError::len_out_of_range(
            "Dictionary",
            &[json!("body"), json!("items")],
            200,
            body.items.len(),
            false,
            &Value::Object(body.items.clone()),
        ));
    }
    for (k, v) in &body.items {
        if !v.is_object() {
            return Err(ApiError::not_dict(&[json!("body"), json!("items"), json!(k)], v));
        }
    }
    let items = body.items;
    let d = db(&st, move |s| s.save_drafts(&items)).await?;
    Ok(json_resp(&json!({"items": d})))
}

// ---------------- Info-Seite (wie "Kontaktinfo" bei WhatsApp) ----------------
async fn about_one(st: &Shared, chat_id: &str) -> ApiResult<Value> {
    if chat_id.starts_with("untis:") {
        return Err(hooks::untis_off()); // `untis.about_one` (Phase 3)
    }
    if chat_id == "ida" {
        return crate::ida::about_row(st).await;
    }
    let r = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(chat_id)), &[]).await?;
    if r.status != 200 {
        return Err(ApiError::new(if r.status == 404 { 404 } else { 502 }, "Chat nicht gefunden"));
    }
    let d = r.json().unwrap_or(Value::Null);
    let items = d.get("participants").filter(|v| truthy(v)).and_then(|p| p.get("items")).and_then(Value::as_array).cloned().unwrap_or_default();
    let or_empty = |p: &Value, k: &str| p.get(k).filter(|v| truthy(v)).cloned().unwrap_or(json!(""));
    let people: Vec<Value> = items
        .iter()
        .filter(|p| p.is_object() && p.get("id").is_some_and(truthy))
        .map(|p| {
            json!({"id": p["id"], "name": py_strip(gs(p, "fullName")), "phone": or_empty(p, "phoneNumber"), "username": or_empty(p, "username"), "email": or_empty(p, "email"),
                   "admin": p.get("isAdmin").is_some_and(truthy), "self": p.get("isSelf").is_some_and(truthy), "bot": p.get("isNetworkBot").is_some_and(truthy)})
        })
        .collect();
    let mut net = d.get("network").filter(|v| truthy(v)).or_else(|| d.get("accountID")).filter(|v| truthy(v)).cloned().unwrap_or(json!(""));
    if BEEPER_ONLY.contains(&py_str(d.get("accountID").filter(|v| truthy(v)).unwrap_or(&json!(""))).to_lowercase().as_str()) {
        let n = beeper_nets(st, chat_id).await;
        if !n.is_empty() {
            net = json!(n);
        }
    }
    let total = d.get("participants").filter(|v| truthy(v)).and_then(|p| p.get("total")).filter(|v| truthy(v)).and_then(py_int).unwrap_or(people.len() as i128);
    Ok(json!({"id": chat_id, "title": py_strip(gs(&d, "title")), "network": net,
              "description": head_chars(&plain(gs(&d, "description")), 2000), "type": or_empty(&d, "type"), "muted": d.get("isMuted").is_some_and(truthy),
              "archived": d.get("isArchived").is_some_and(truthy), "pinned": d.get("isPinned").is_some_and(truthy),
              "expiry": d.get("messageExpirySeconds").filter(|v| truthy(v)).cloned().unwrap_or(json!(0)),
              "can_edit": caps_edit(d.get("capabilities")) != Some(false), "total": total as i64, "people": people.into_iter().take(300).collect::<Vec<_>>()}))
}

// ---------------- Einzelchat mit einem Gruppenmitglied (Gruppeninfo → Mitglied antippen) ----------------
// Beeper kann nicht nach Teilnehmern suchen; die ganze Chatliste (alle Seiten, ~1 s für 500 Chats) gibt aber zu jedem Einzelchat
// den Gegenüber. Daraus ein Verzeichnis Konto + Person → Chat, 5 Minuten gemerkt (bei einem Fehltreffer frühestens nach 30 s neu).
async fn dm_index(st: &Shared, fresh: bool) -> ApiResult<Vec<(String, String, String)>> {
    let t = now(st);
    let hit = st.api.c().dm_index.as_ref().filter(|(at, _)| t - at < if fresh { 30.0 } else { 300.0 }).map(|(_, v)| v.clone());
    if let Some(v) = hit {
        return Ok(v);
    }
    let mut idx: Vec<(String, String, String)> = vec![];
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut cur: Option<String> = None;
    for _ in 0..25 {
        let mut kw: Vec<(&str, Param)> = vec![("limit", Param::N(200))];
        if let Some(c) = &cur {
            kw.push(("cursor", c.as_str().into()));
            kw.push(("direction", "before".into()));
        }
        let r = st.api.rest.get("/v1/chats", &kw).await?;
        if r.status != 200 {
            return Err(ApiError::new(502, "Beeper: Chats nicht lesbar"));
        }
        // Python: `r.json()` – kein JSON bzw. kein Objekt scheitert dort mit einer Ausnahme (500)
        let d = r.json().filter(Value::is_object).ok_or_else(|| ApiError::internal("dm_index: keine JSON-Antwort"))?;
        for c in d.get("items").filter(|v| truthy(v)).and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
            if !(c.is_object() && c.get("type").and_then(Value::as_str) == Some("single")) {
                continue;
            }
            let people = c.get("participants").filter(|v| truthy(v)).and_then(|p| p.get("items")).filter(|v| truthy(v)).and_then(Value::as_array);
            for p in people.map_or(&[][..], Vec::as_slice) {
                if p.is_object() && p.get("id").is_some_and(truthy) && !p.get("isSelf").is_some_and(truthy) {
                    let acc = c.get("accountID").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
                    let key = (acc, py_str(&p["id"]));
                    if seen.insert(key.clone()) {
                        let chat = c.get("localChatID").filter(|v| truthy(v)).or_else(|| c.get("id")).map(py_str).unwrap_or_else(|| "None".into());
                        idx.push((key.0, key.1, chat));
                    }
                }
            }
        }
        cur = d.get("oldestCursor").filter(|v| truthy(v)).map(py_str);
        let has_items = d.get("items").is_some_and(truthy);
        if !d.get("hasMore").is_some_and(truthy) || !has_items || cur.is_none() {
            break;
        }
    }
    st.api.c().dm_index = Some((now(st), idx.clone()));
    Ok(idx)
}

/// Der Einzelchat mit einem Mitglied der Gruppe chat_id (gleiches Konto, also gleiche App) – 404, wenn es keinen gibt.
pub async fn dm_of(st: Shared, r: Req) -> ApiResult<Response> {
    let chat_id = r.p("chat_id").to_string();
    let user = r.req_q("user")?;
    let g = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(&chat_id)), &[]).await?;
    let acc = if g.status == 200 {
        let d = g.json().filter(Value::is_object).ok_or_else(|| ApiError::internal("dm_of: keine JSON-Antwort"))?;
        d.get("accountID").filter(|v| truthy(v)).map(py_str).unwrap_or_default()
    } else {
        String::new()
    };
    for fresh in [false, true] {
        let idx = dm_index(&st, fresh).await?;
        let hit = idx.iter().find(|(a, u, _)| *a == acc && *u == user).or_else(|| idx.iter().find(|(_, u, _)| *u == user)).map(|x| x.2.clone());
        if let Some(h) = hit.filter(|h| !h.is_empty()) {
            return Ok(json_resp(&json!({"id": h})));
        }
    }
    Err(ApiError::new(404, "Noch kein Einzelchat mit dieser Person"))
}

/// Kontakt- bzw. Gruppeninfo; bei zusammengeführten Chats eine Info pro Chat.
pub async fn about(st: Shared, r: Req) -> ApiResult<Response> {
    Ok(json_resp(&about_chats(&st, r.p("chat_id")).await?))
}

/// `api.about(chat_id)`: Kontakt- bzw. Gruppeninfo; bei zusammengeführten Chats eine Info pro Chat.
pub async fn about_chats(st: &Shared, chat_id: &str) -> ApiResult<Value> {
    let chat_id = chat_id.to_string();
    check_ids(&[&chat_id])?;
    let st = st.clone();
    let mut ids = group_members(&st, &chat_id);
    if ids.is_empty() {
        ids = vec![chat_id.clone()];
    }
    let got = join_all(ids.iter().map(|c| about_one(&st, c))).await;
    let chats: Vec<Value> = got.into_iter().filter_map(Result::ok).collect();
    if chats.is_empty() {
        return Err(ApiError::new(502, "Beeper: Info nicht lesbar"));
    }
    Ok(json!({"chats": chats}))
}

/// Server-Sent Events: {"type": "chat", "id", "title", "new"} wenn sich ein Chat geändert hat, {"type": "list"} bei Sammeländerungen.
pub async fn stream(st: Shared, _r: Req) -> ApiResult<Response> {
    let sub = st.bus.subscribe();
    // Zustand: (Anmeldung, schon „retry“ gesendet?). Beim Wegwerfen des Stroms meldet sich die Anmeldung ab (wie das `finally` in Python).
    let body = stream::unfold((sub, false), |(mut sub, started)| async move {
        if !started {
            return Some((Ok::<_, std::convert::Infallible>(axum::body::Bytes::from_static(b"retry: 3000\n\n")), (sub, true)));
        }
        let chunk = match tokio::time::timeout(Duration::from_secs(20), sub.rx.recv()).await {
            Err(_) => b": ping\n\n".to_vec(),
            Ok(Some(evt)) => format!("data: {}\n\n", dumps(&evt)).into_bytes(),
            Ok(None) => return None,
        };
        Some((Ok(axum::body::Bytes::from(chunk)), (sub, true)))
    });
    let mut resp = Response::new(Body::from_stream(body));
    let h = resp.headers_mut();
    h.insert("content-type", "text/event-stream; charset=utf-8".parse().map_err(ApiError::internal)?);
    h.insert("cache-control", "no-cache".parse().map_err(ApiError::internal)?);
    h.insert("x-accel-buffering", "no".parse().map_err(ApiError::internal)?);
    Ok(resp)
}

#[allow(dead_code)]
async fn unused(st: &Shared) {
    let _ = chat_info_impl(st, "").await;
    let _ = chat_caps(st, "").await;
    let _: HashMap<String, String> = HashMap::new();
}
