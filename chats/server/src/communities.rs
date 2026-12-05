//! WhatsApp-Communities. Beeper liefert über seine API nur die einzelnen Gruppen einer Community, nicht die Community selbst. In Beeper
//! Desktops Datenbank steht sie aber als Matrix-Space mit ihren Gruppen (m.space.child) – `snapdb.spaces()` liest das per BEEPER_SSH.
//!
//! GET /communities → {"items": [{"id": "comm:…", "title", "chats": [{"id", "title"}], "announce"}]}. Die App fasst damit die Gruppen einer
//! Community in der Liste zu einer Zeile zusammen; Antippen zeigt die Gruppen, eine Gruppe antippen öffnet sie. „announce“ ist die
//! Ankündigungsgruppe (heißt wie die Community) und liefert das Bild. Höchstens alle 10 Minuten neu gelesen; der letzte Stand liegt in
//! kv „communities“, damit die Liste auch ohne Windows-VM (oder nach einem Neustart) gleich da ist.
//!
//! Nicht dazu gehören die Spaces, die Beeper selbst je Konto anlegt („WhatsApp (+49…)“, alle Chats des Kontos) und „Direct Messages“.
use std::collections::HashMap;
use std::sync::atomic::Ordering;

use axum::response::Response;
use futures_util::future::join_all;
use regex::Regex;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

use crate::api::list::rest_chats;
use crate::api::{json_resp, now, ApiResult, Req};
use crate::hooks;
use crate::state::Shared;
use crate::util::{dumps, py_str, py_strip, truthy};

const TTL: f64 = 600.0;
const MAX_ROOMS: usize = 60; // mehr Gruppen hat eine echte Community kaum – so groß sind nur Beepers Konto-Spaces

fn cid(space: &str) -> String {
    format!("comm:{}", &hex::encode(Sha1::digest(space.as_bytes()))[..12])
}

/// Der gemerkte letzte Stand (kv „communities“).
pub fn saved(st: &Shared) -> Vec<Value> {
    let raw = st.store.kv_get("communities").unwrap_or_default();
    match serde_json::from_str::<Value>(if raw.is_empty() { "[]" } else { &raw }) {
        Ok(Value::Array(a)) => a,
        _ => vec![],
    }
}

/// Matrix-Raum-ID → {"id": lokale Chat-ID, "title"} (erst aus Beepers Chatliste, sonst einzeln nachgefragt).
async fn local_ids(st: &Shared, rooms: &[String]) -> HashMap<String, Value> {
    let mut out: HashMap<String, Value> = HashMap::new();
    match rest_chats(st).await {
        Ok(cs) => {
            for c in cs {
                let id = py_str(c.get("id").unwrap_or(&Value::Null));
                if rooms.contains(&id) && c.get("localChatID").is_some_and(truthy) {
                    out.insert(
                        id,
                        json!({"id": py_str(&c["localChatID"]), "title": py_strip(&py_str(c.get("title").filter(|v| truthy(v)).unwrap_or(&json!("")))) }),
                    );
                }
            }
        }
        Err(e) => tracing::info!(target: "chats.communities", "Chatliste für Communities nicht lesbar: {}", e.detail),
    }
    let missing: Vec<&String> = rooms.iter().filter(|r| !out.contains_key(*r)).collect();
    let sem = tokio::sync::Semaphore::new(6);
    let sem = &sem;
    let got = join_all(missing.iter().map(|room| async move {
        let _p = sem.acquire().await;
        let r = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(room)), &[]).await.ok()?;
        let d = if r.status == 200 { r.json()? } else { json!({}) };
        if d.is_object() && d.get("localChatID").is_some_and(truthy) {
            Some((
                (*room).clone(),
                json!({"id": py_str(&d["localChatID"]), "title": py_strip(&py_str(d.get("title").filter(|v| truthy(v)).unwrap_or(&json!("")))) }),
            ))
        } else {
            None
        }
    }))
    .await;
    out.extend(got.into_iter().flatten());
    out
}

/// Aus den Matrix-Spaces die Communities bauen.
pub async fn build_from(st: &Shared, spaces: &Value) -> Vec<Value> {
    let account = Regex::new(r"^.+ \(.+\)$").expect("gültig");
    let Some(sp) = spaces.as_object().filter(|s| !s.is_empty()) else { return vec![] };
    let sp: Vec<(&String, &Value)> = sp
        .iter()
        .filter(|(_, v)| {
            let n = v["rooms"].as_array().map_or(0, Vec::len);
            let title = py_str(&v["title"]);
            n > 1 && n <= MAX_ROOMS && !account.is_match(&title) && title != "Direct Messages"
        })
        .collect();
    let mut rooms: Vec<String> = sp.iter().flat_map(|(_, v)| v["rooms"].as_array().cloned().unwrap_or_default()).map(|r| py_str(&r)).collect();
    rooms.sort();
    rooms.dedup();
    let ids = local_ids(st, &rooms).await;
    let mut items = vec![];
    for (sid, v) in sp {
        let chats: Vec<Value> = v["rooms"].as_array().cloned().unwrap_or_default().iter().filter_map(|r| ids.get(&py_str(r)).cloned()).collect();
        if chats.len() < 2 {
            continue;
        }
        let t = py_str(&v["title"]);
        let title = if t.is_empty() { py_str(&chats[0]["title"]) } else { t };
        let ann = chats.iter().find(|c| py_str(&c["title"]) == title).map(|c| py_str(&c["id"])).unwrap_or_default();
        items.push(json!({"id": cid(sid), "title": title, "chats": chats, "announce": ann}));
    }
    items.sort_by_key(|x| py_str(&x["title"]).to_lowercase());
    items
}

async fn build(st: &Shared) -> Vec<Value> {
    let sp = hooks::snapdb_spaces(st).await;
    build_from(st, &sp).await
}

/// `communities(force)`: höchstens alle 10 Minuten neu gelesen; ohne Ergebnis (Windows-VM nicht erreichbar): der letzte Stand.
pub async fn communities(st: &Shared, force: bool) -> Vec<Value> {
    let fresh = |st: &Shared| st.api.c().communities.as_ref().filter(|(t, _)| now(st) - t < TTL).map(|(_, v)| v.clone());
    if !force {
        if let Some(v) = fresh(st) {
            return v;
        }
    }
    let _g = st.api.comm_lock.lock().await;
    if !force {
        if let Some(v) = fresh(st) {
            return v;
        }
    }
    let mut items = build(st).await;
    if !items.is_empty() {
        let _ = st.store.kv_set("communities", &dumps(&items));
    } else {
        items = saved(st); // Windows-VM gerade nicht erreichbar: letzter Stand
    }
    st.api.c().communities = Some((now(st), items.clone()));
    items
}

pub async fn list_communities(st: Shared, _r: Req) -> ApiResult<Response> {
    if st.api.c().communities.is_none() {
        // erster Aufruf nach dem Start: sofort den gemerkten Stand, frisch im Hintergrund
        let items = saved(&st);
        if !items.is_empty() {
            if !st.api.comm_busy.swap(true, Ordering::SeqCst) {
                let st2 = st.clone();
                tokio::spawn(async move {
                    communities(&st2, false).await;
                    st2.api.comm_busy.store(false, Ordering::SeqCst);
                });
            }
            return Ok(json_resp(&json!({"items": items})));
        }
    }
    Ok(json_resp(&json!({"items": communities(&st, false).await})))
}
