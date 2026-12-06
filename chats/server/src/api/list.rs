//! Die Chatliste (api.py: `/chats`, Cache mit Generation, Beeper-Sammelchats, Snapchat-Systemzeilen, Labels/Pins/Sichtbarkeit sind Sache der
//! Seite bzw. von org.rs), `/chats/alive` und `/pins`.
use std::collections::{HashMap, HashSet};

use axum::response::Response;
use futures_util::future::join_all;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use super::messages::fetch_messages;
use super::shape::{self, gb, gs, preview, upper};
use super::{json_resp, now, ApiResult, Req};
use crate::beeper::Param;
use crate::error::ApiError;
use crate::hooks;
use crate::state::Shared;
use crate::store::MergeChat;
use crate::util::{dumps, head_chars, py_str, py_strip, truthy};

/// Sammelchats von Beeper haben selbst kein Netzwerk (Konto „matrix“, in der Liste leer).
pub const BEEPER_ONLY: [&str; 4] = ["", "matrix", "beeper", "hungryserv"];
const SEARCH_TTL: f64 = 30.0;
const ALIVE_TTL: f64 = 3600.0;
const NETS_TTL: f64 = 3600.0;
const READ_HOLD: f64 = 120.0;
pub const PIN_MAX: usize = 3;
const PINS_TTL: f64 = 60.0;

fn digits_id(id: &str) -> bool {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{1,12}$").expect("gültig")).is_match(id)
}

fn id_of(c: &Value) -> String {
    c.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default()
}

/// `sorted(items, key=lambda c: c.get("at") or "", reverse=True)` (stabil)
pub fn sort_by_at_desc(items: &mut [Value]) {
    items.sort_by(|a, b| gs(b, "at").cmp(gs(a, "at")));
}

// ---------------- Kanäle und nur-lesen (api._ro) ----------------
fn ro_map_loaded(st: &Shared) {
    if st.api.c().ro.is_some() {
        return;
    }
    let raw = st.store.kv_get("chat_ro").unwrap_or_default();
    let m: HashMap<String, String> = match serde_json::from_str::<Value>(if raw.is_empty() { "{}" } else { &raw }) {
        Ok(Value::Object(o)) => o.into_iter().filter(|(_, v)| matches!(v.as_str(), Some("c" | "r"))).map(|(k, v)| (k, py_str(&v))).collect(),
        _ => HashMap::new(),
    };
    st.api.c().ro.get_or_insert(m);
}

pub fn ro_of(st: &Shared, chat_id: &str) -> String {
    ro_map_loaded(st);
    st.api.c().ro.as_ref().and_then(|m| m.get(chat_id).cloned()).unwrap_or_default()
}

/// Kanal/nur-lesen aus Beepers Chat-Daten merken (und wieder vergessen, wenn Beeper es nicht mehr meldet).
pub fn note_ro(st: &Shared, chats: &[Value]) {
    ro_map_loaded(st);
    let mut changed = false;
    let mut snapshot = None;
    {
        let mut c = st.api.c();
        let mut m = c.ro.take().unwrap_or_default();
        for d in chats {
            let cid = [d.get("localChatID"), d.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
            if cid.is_empty() {
                continue;
            }
            let k = shape::ro_kind(d);
            if k == "c" {
                c.ro_title.insert(cid.clone(), py_strip(gs(d, "title")).to_string());
            }
            if m.get(&cid).map_or("", String::as_str) != k {
                if k.is_empty() {
                    m.remove(&cid);
                } else {
                    m.insert(cid, k.to_string());
                }
                changed = true;
            }
        }
        if changed {
            let mut o = serde_json::Map::new();
            for (k, v) in &m {
                o.insert(k.clone(), json!(v));
            }
            snapshot = Some(dumps(&Value::Object(o)));
        }
        c.ro = Some(m);
    }
    if let Some(s) = snapshot {
        let _ = st.store.kv_set("chat_ro", &s);
    }
}

/// Liste: „channel“/„read_only“ an die Chats; bei Kanälen ohne Absender in der Vorschau (der wäre der Bridge-Bot).
pub fn apply_ro(st: &Shared, items: &mut [Value]) {
    for c in items {
        let k = ro_of(st, &id_of(c));
        if k.is_empty() {
            continue;
        }
        c["read_only"] = json!(true);
        if k == "c" {
            c["channel"] = json!(true);
            if c.get("last").is_some_and(Value::is_object) {
                c["last"]["sender"] = json!("");
            }
        }
    }
}

// ---------------- REST-Liste von Beeper ----------------
/// Die neuesten 200 Chats aus der REST-API (Vorschau, Pins) – 5 s gemerkt, die Liste lädt oft hintereinander.
pub async fn rest_chats(st: &Shared) -> ApiResult<Vec<Value>> {
    if let Some((t, v)) = &st.api.c().chats {
        if now(st) - t < 5.0 {
            return Ok(v.clone());
        }
    }
    let r = st.api.rest.get("/v1/chats", &[("limit", Param::N(200))]).await?;
    if r.status != 200 {
        return Err(ApiError::new(502, "Beeper: Chats nicht lesbar"));
    }
    let items: Vec<Value> =
        r.json_or_empty().get("items").and_then(Value::as_array).map(|a| a.iter().filter(|c| c.is_object()).cloned().collect()).unwrap_or_default();
    st.api.c().chats = Some((now(st), items.clone()));
    note_ro(st, &items);
    Ok(items)
}

/// `rest_chats` mit lokaler ID als „id“; leer, wenn Beeper gerade nicht antwortet.
pub async fn rest_chats_safe(st: &Shared) -> Vec<Value> {
    match rest_chats(st).await {
        Ok(v) => v
            .into_iter()
            .filter(|c| c.get("id").is_some_and(truthy))
            .map(|mut c| {
                let id = [c.get("localChatID"), c.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
                c["id"] = json!(id);
                c
            })
            .collect(),
        Err(_) => vec![],
    }
}

// ---------------- Tote Chats ----------------
/// False nur, wenn Beeper den Chat sicher nicht mehr kennt (404) – bei Fehlern lieber behalten.
pub async fn chat_alive(st: &Shared, cid: &str) -> bool {
    if let Some((t, ok)) = st.api.c().alive.get(cid) {
        if now(st) - t < ALIVE_TTL {
            return *ok;
        }
    }
    let r = {
        let _p = st.api.nets_sem.acquire().await;
        st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(cid)), &[]).await
    };
    let Ok(r) = r else { return true };
    if r.status >= 500 {
        return true;
    }
    let ok = r.status != 404;
    let mut c = st.api.c();
    if c.alive.len() > 3000 {
        c.alive.clear();
    }
    c.alive.insert(cid.to_string(), (now(st), ok));
    ok
}

#[derive(Deserialize)]
struct Alive {
    #[serde(default)]
    ids: Value,
}

pub async fn chats_alive(st: Shared, r: Req) -> ApiResult<Response> {
    let body: Alive = r.json()?;
    let list: Vec<Value> = match body.ids {
        Value::Null => vec![],
        Value::Array(a) => a,
        other => {
            return Err(ApiError::validation(vec![json!({"type": "list_type", "loc": ["body", "ids"], "msg": "Input should be a valid list", "input": other})]))
        }
    };
    if list.len() > 100 {
        return Err(ApiError::len_out_of_range("List", &[json!("body"), json!("ids")], 100, list.len(), false, &json!(list)));
    }
    let mut strs: Vec<String> = vec![];
    for (i, v) in list.iter().enumerate() {
        match v.as_str() {
            Some(s) => strs.push(s.to_string()),
            None => {
                return Err(ApiError::validation(vec![
                    json!({"type": "string_type", "loc": ["body", "ids", i], "msg": "Input should be a valid string", "input": v}),
                ]))
            }
        }
    }
    let mut ids: Vec<String> = vec![];
    for i in &strs {
        if i.is_empty() || i == "ida" || i.starts_with("untis:") || i.starts_with("kept:") {
            continue;
        }
        let i: String = i.chars().take(300).collect();
        if !ids.contains(&i) {
            ids.push(i);
        }
    }
    let alive = join_all(ids.iter().map(|i| chat_alive(&st, i))).await;
    let gone: Vec<&String> = ids.iter().zip(alive).filter(|(_, ok)| !ok).map(|(i, _)| i).collect();
    Ok(json_resp(&json!({"gone": gone})))
}

// ---------------- Liste ----------------
pub async fn chats(st: Shared, r: Req) -> ApiResult<Response> {
    let q = r.qs("q");
    let unread = r.qbool("unread")?;
    let inbox = r.q("inbox").unwrap_or("primary").to_string();
    let cursor = r.qs("cursor");
    let first = py_strip(&q).is_empty() && !unread && inbox == "primary" && cursor.is_empty();
    if !first {
        return Ok(json_resp(&build_list(&st, &q, unread, &inbox, &cursor).await?));
    }
    if let Some(mut hit) = st.list.fresh(now(&st), None) {
        if let Some(items) = hit.get_mut("items").and_then(Value::as_array_mut) {
            hooks::whatsapp_apply_list(&st, items);
        }
        return Ok(json_resp(&hit));
    }
    match build_first_page(&st).await {
        Ok(out) => Ok(json_resp(&out)),
        Err(e) => match st.list.last() {
            // Beeper hakt gerade: lieber den letzten Stand als gar nichts
            Some(old) => Ok(json_resp(&old)),
            None => Err(e),
        },
    }
}

/// `snapshot(max_age)`: gemerkte erste Seite (Kopie), wenn sauber und jung genug; sonst `None`.
pub fn snapshot(st: &Shared, max_age: Option<f64>) -> Option<Value> {
    let mut hit = st.list.fresh(now(st), max_age)?;
    if let Some(items) = hit.get_mut("items").and_then(Value::as_array_mut) {
        hooks::whatsapp_apply_list(st, items);
    }
    Some(hit)
}

/// Erste Seite frisch von Beeper bauen und merken (Abgleich und App teilen sie).
pub async fn build_first_page(st: &Shared) -> ApiResult<Value> {
    let gen = st.list.generation();
    let out = build_list(st, "", false, "primary", "").await?;
    st.list.store(now(st), &out, gen);
    Ok(out)
}

pub async fn build_list(st: &Shared, q: &str, unread: bool, inbox: &str, cursor: &str) -> ApiResult<Value> {
    let query: String = py_strip(q).chars().take(100).collect();
    let mut args = json!({"limit": st.settings.page_size, "query": query, "unreadOnly": if unread { json!(true) } else { Value::Null },
                          "inbox": if ["primary", "low-priority", "archive"].contains(&inbox) { json!(inbox) } else { Value::Null }});
    if !cursor.is_empty() {
        args["cursor"] = json!(cursor.chars().take(300).collect::<String>());
        args["direction"] = json!("before");
    }
    let key = if query.is_empty() { String::new() } else { args.to_string() };
    let hit = if key.is_empty() { None } else { st.api.c().search.get(&key).filter(|h| now(st) - h.0 < SEARCH_TTL).cloned() };
    let (mut items, nxt) = match hit {
        Some((_, items, nxt)) => (items, nxt),
        None => {
            let text = st.api.beeper.text("search_chats", args).await?;
            let (items, nxt) = shape::parse_chats(&text);
            if !key.is_empty() {
                let mut c = st.api.c();
                if c.search.len() > 200 {
                    c.search.clear();
                }
                c.search.insert(key, (now(st), items.clone(), nxt.clone()));
            }
            (items, nxt)
        }
    };
    // Bis hierher hat Beeper geliefert (Reihenfolge nach letzter Aktivität). Danach rutschen manche Chats auf eine ältere Zeit
    // (Snapchat nur mit Snaps, gelöschte letzte Nachricht) – die App zeigt Älteres als edge erst, wenn die nächste Seite da ist.
    let edge = if nxt.is_some() { items.iter().map(|c| gs(c, "at")).filter(|a| !a.is_empty()).min().map(String::from) } else { None };
    let mut prev: HashMap<String, Value> = HashMap::new();
    if let Ok(rc) = rest_chats(st).await {
        for c in &rc {
            for k in [c.get("localChatID"), c.get("id")].into_iter().flatten().filter(|v| truthy(v)) {
                prev.insert(py_str(k), c.get("preview").cloned().unwrap_or(Value::Null));
            }
        }
    }
    for c in &mut items {
        let group = gs(c, "type") == "group";
        c["last"] = preview(prev.get(&id_of(c)), group)?;
    }
    let mut items = skip_deleted(st, items, &prev).await?;
    items = split_merged(st, items, true, true, None).await?;
    fill_nets(st, &mut items).await;
    if st.store.pref_flag("snaps_quiet", false).unwrap_or(false) {
        items = quiet_snaps(st, items).await?;
    }
    fill_kinds(st, &mut items).await;
    apply_read_hold(st, &mut items);
    apply_ro(st, &mut items);
    hooks::whatsapp_apply_list(st, &mut items);
    crate::autotidy::apply_list(st, &mut items);
    crate::snapkeep::apply_list(st, &items); // ganz gelesene Chats: Frist ihrer Snaps beginnt // Code-/Paket-Chats: nie „Unbeantwortet“, nach Ablauf ausgeblendet (app.js autoOf)
    if unread {
        items.retain(|c| c.get("unread").is_some_and(truthy));
    }
    // „Chat löschen“ (keep.py): ausgeblendet, bis eine neue Nachricht kommt; die Suche findet ihn aber (neu anschreiben)
    if q.is_empty() {
        match st.store.drop_hidden(items.clone()) {
            Ok(v) => items = v,
            Err(e) => tracing::warn!(target: "ida.chats", "Gelöschte Chats nicht lesbar: {e}"),
        }
    }
    Ok(json!({"items": items, "next": nxt, "edge": edge}))
}

// ---------------- Snaps still ----------------
/// Eine Seite Nachrichten zum Zustand eines Snapchat-Chats (`_snap_state`); `None` = nicht lesbar oder leer.
async fn snap_state(st: &Shared, c: &Value) -> Option<Value> {
    let cid = id_of(c);
    let key = format!("{}|{}", gs(c, "at"), c.get("unread").filter(|v| truthy(v)).map_or_else(|| "0".into(), py_str)); // gelesen ändert die Zeit nicht, aber Beepers Zähler
    if let Some((k, v)) = st.api.c().snap.get(&cid) {
        if *k == key {
            return Some(v.clone());
        }
    }
    let d = {
        let _p = st.api.snap_sem.acquire().await;
        fetch_messages(st, &cid, "", "before", true).await.ok()?
    };
    let mut msgs: Vec<&Value> =
        d.get("items").and_then(Value::as_array).map(|a| a.iter().filter(|m| m.is_object() && upper(m, "type") != "REACTION").collect()).unwrap_or_default();
    msgs.sort_by(|a, b| gs(b, "timestamp").cmp(gs(a, "timestamp")));
    if msgs.is_empty() {
        return None;
    }
    let single = gs(c, "type") == "single";
    let real: Vec<&&Value> = msgs.iter().filter(|m| !shape::is_snap(m) && !(single && shape::is_member_noise(m))).collect();
    let at = match real.first() {
        Some(r) => r.get("timestamp").cloned().unwrap_or(Value::Null),
        None => msgs.last().and_then(|m| m.get("timestamp")).filter(|v| truthy(v)).cloned().unwrap_or(json!("")), // nur Snaps: hinter den ältesten geladenen
    };
    let unread = real.iter().filter(|m| gb(m, "isUnread") && !gb(m, "isSender")).count();
    // neue Snaps trotzdem anzeigen (leiser Hinweis in der Liste), nur ohne Meldung, Zähler und Hochrutschen
    let snaps = msgs.iter().filter(|m| gb(m, "isUnread") && !gb(m, "isSender") && shape::is_snap(m) && upper(m, "type") != "NOTICE").count();
    let state = json!({"at": at, "unread": unread, "snaps": snaps, "last": real.first().map(|m| (**m).clone())});
    let mut cache = st.api.c();
    if cache.snap.len() > 500 {
        cache.snap.clear();
    }
    cache.snap.insert(cid, (key, state.clone()));
    Some(state)
}

/// Snapchat-Chats auf ihre letzte echte Nachricht setzen (Zeit, Ungelesen, Vorschau) und die Liste danach neu sortieren.
async fn quiet_snaps(st: &Shared, mut items: Vec<Value>) -> ApiResult<Vec<Value>> {
    let idx: Vec<usize> = (0..items.len()).filter(|i| gs(&items[*i], "network").contains("snapchat")).collect();
    if idx.is_empty() {
        return Ok(items);
    }
    let states = join_all(idx.iter().map(|i| snap_state(st, &items[*i]))).await;
    for (i, state) in idx.into_iter().zip(states) {
        let Some(s) = state else { continue };
        let c = &mut items[i];
        let at = if s.get("at").is_some_and(truthy) { s["at"].clone() } else { c.get("at").cloned().unwrap_or(Value::Null) };
        c["at"] = at;
        c["unread"] = s["unread"].clone();
        c["snaps"] = s["snaps"].clone();
        if c.get("last").is_some() {
            let group = gs(c, "type") == "group";
            c["last"] = preview(s.get("last").filter(|v| !v.is_null()), group)?;
        }
    }
    sort_by_at_desc(&mut items);
    Ok(items)
}

// ---------------- Gelöschte letzte Nachricht ----------------
pub fn mark_gone(st: &Shared, chat_id: &str, msg_id: &str) {
    let mut c = st.api.c();
    if c.gone.len() > 500 {
        c.gone.clear();
    }
    c.gone.entry(chat_id.to_string()).or_default().insert(msg_id.to_string());
}

async fn before_gone(st: &Shared, chat_id: &str, pid: &str, single: bool) -> Option<Value> {
    let key = (chat_id.to_string(), pid.to_string());
    if let Some(v) = st.api.c().gone_fix.get(&key) {
        return v.clone();
    }
    let d = fetch_messages(st, chat_id, "", "before", true).await.ok()?;
    let gone = st.api.c().gone.get(chat_id).cloned().unwrap_or_default();
    let items = d.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let out = shape::last_shown(&items, &gone, single);
    let mut c = st.api.c();
    if c.gone_fix.len() > 500 {
        c.gone_fix.clear();
    }
    c.gone_fix.insert(key, out.clone());
    out
}

pub async fn skip_deleted(st: &Shared, mut items: Vec<Value>, prev: &HashMap<String, Value>) -> ApiResult<Vec<Value>> {
    static NOISE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let noise = NOISE.get_or_init(|| Regex::new(r"(?is)^.{1,120} (?:joined|was invited to|was removed from) the chat\.?$").expect("gültig"));
    let mut todo: Vec<(usize, String)> = vec![];
    for (i, c) in items.iter().enumerate() {
        let cid = id_of(c);
        let Some(p) = prev.get(&cid).filter(|p| p.is_object()) else { continue };
        if !p.get("id").is_some_and(truthy) {
            continue;
        }
        let pid = py_str(&p["id"]);
        let gone = st.api.c().gone.get(&cid).is_some_and(|g| g.contains(&pid));
        if gb(p, "isDeleted") || gone || (gs(c, "type") == "single" && noise.is_match(py_strip(gs(p, "text")))) {
            todo.push((i, pid));
        }
    }
    if todo.is_empty() {
        return Ok(items);
    }
    let got = join_all(todo.iter().map(|(i, pid)| {
        let cid = id_of(&items[*i]);
        let single = gs(&items[*i], "type") == "single";
        let pid = pid.clone();
        let st = st.clone();
        async move { before_gone(&st, &cid, &pid, single).await }
    }))
    .await;
    for ((i, _), m) in todo.into_iter().zip(got) {
        if let Some(m) = m {
            let c = &mut items[i];
            c["at"] = if m.get("timestamp").is_some_and(truthy) { m["timestamp"].clone() } else { c.get("at").cloned().unwrap_or(Value::Null) };
            let group = gs(c, "type") == "group";
            c["last"] = preview(Some(&m), group)?;
        }
    }
    sort_by_at_desc(&mut items);
    Ok(items)
}

// ---------------- Beeper-Sammelchats ----------------
/// „konto1|konto2“ eines Beeper-Sammelchats, sonst „“ (kein Sammelchat / nicht gefunden).
pub async fn beeper_nets(st: &Shared, chat_id: &str) -> String {
    if let Some((t, v)) = st.api.c().nets.get(chat_id) {
        if now(st) - t < if v.is_empty() { 600.0 } else { NETS_TTL } {
            return v.clone();
        }
    }
    let out = {
        let _p = st.api.nets_sem.acquire().await;
        let Ok(r) = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(chat_id)), &[]).await else { return String::new() };
        let subs: Vec<String> = if r.status < 400 {
            let Some(j) = r.json() else { return String::new() };
            j.get("merge")
                .filter(|v| truthy(v))
                .and_then(|m| m.get("chatIDs"))
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default()
        } else {
            vec![]
        };
        let accs = join_all(subs.iter().map(|sid| async move {
            let g = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(sid)), &[]).await?;
            let acc =
                if g.status < 400 { g.json().and_then(|j| j.get("accountID").filter(|v| truthy(v)).map(py_str)).unwrap_or_default() } else { String::new() };
            Ok::<String, ApiError>(acc.to_lowercase())
        }))
        .await;
        let mut nets: Vec<String> = vec![];
        for a in accs {
            match a {
                Ok(a) if !a.is_empty() && !BEEPER_ONLY.contains(&a.as_str()) => {
                    if !nets.contains(&a) {
                        nets.push(a);
                    }
                }
                Ok(_) => {}
                Err(_) => return String::new(), // nicht merken: beim nächsten Mal noch einmal versuchen
            }
        }
        nets.join("|")
    };
    let mut c = st.api.c();
    if c.nets.len() > 2000 {
        c.nets.clear();
    }
    c.nets.insert(chat_id.to_string(), (now(st), out.clone()));
    out
}

/// Setzt bei Beeper-Sammelchats ohne eigenes Netzwerk die Konten der Chats dahinter (siehe `beeper_nets`).
pub async fn fill_nets(st: &Shared, items: &mut [Value]) {
    let idx: Vec<usize> =
        (0..items.len()).filter(|i| BEEPER_ONLY.contains(&gs(&items[*i], "network").to_lowercase().as_str()) && digits_id(&id_of(&items[*i]))).collect();
    let ids: Vec<String> = idx.iter().map(|i| id_of(&items[*i])).collect();
    let nets = join_all(ids.iter().map(|id| beeper_nets(st, id))).await;
    for (i, n) in idx.into_iter().zip(nets) {
        if !n.is_empty() {
            items[i]["network"] = json!(n);
        }
    }
}

pub fn maybe_merged(c: &Value) -> bool {
    BEEPER_ONLY.contains(&gs(c, "network").to_lowercase().as_str()) && digits_id(&id_of(c))
}

/// Letzte Nachricht eines Unterchats (für die Vorschau) – Beeper liefert sie dort nicht mit.
pub(crate) async fn sub_last(st: &Shared, sid: &str, at: &str) -> Option<Value> {
    if let Some((a, v)) = st.api.c().last.get(sid) {
        if a == at {
            return v.clone();
        }
    }
    let d = fetch_messages(st, sid, "", "before", true).await.ok()?;
    let out = shape::last_shown(d.get("items").and_then(Value::as_array).map_or(&[], Vec::as_slice), &HashSet::new(), false);
    let mut c = st.api.c();
    if c.last.len() > 1000 {
        c.last.clear();
    }
    c.last.insert(sid.to_string(), (at.to_string(), out.clone()));
    out
}

/// Die Chats hinter einem Beeper-Sammelchat als eigene Listeneinträge; `None` = kein Sammelchat oder nicht lesbar (dann bleibt er).
pub async fn beeper_subs(st: &Shared, c: &Value) -> Option<Vec<Value>> {
    let cid = id_of(c);
    let key = format!("{}|{}", gs(c, "at"), c.get("unread").filter(|v| truthy(v)).map_or_else(|| "0".into(), py_str));
    if let Some((k, v)) = st.api.c().subs.get(&cid) {
        if *k == key {
            return v.clone().filter(|v| !v.is_empty());
        }
    }
    let out: Option<Vec<Value>> = async {
        let r = {
            let _p = st.api.nets_sem.acquire().await;
            st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(&cid)), &[]).await.ok()?
        };
        let top = if r.status < 400 { r.json()? } else { json!({}) };
        let ids: Vec<String> = top
            .get("merge")
            .filter(|v| truthy(v))
            .and_then(|m| m.get("chatIDs"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return Some(None);
        }
        let got = join_all(ids.iter().map(|sid| async move {
            let g = {
                let _p = st.api.nets_sem.acquire().await;
                st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(sid)), &[]).await
            }?;
            if g.status == 404 {
                return Ok(None); // verwaister Chat, den Beeper nicht mehr kennt
            }
            if g.status >= 400 {
                return Err(ApiError::new(502, "Beeper: Chat nicht lesbar"));
            }
            Ok(g.json())
        }))
        .await;
        let mut subs: Vec<Value> = vec![];
        for g in got {
            match g {
                Ok(Some(d)) if d.is_object() && d.get("id").is_some_and(truthy) => subs.push(d),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
        let pv = top.get("preview").filter(|p| p.is_object());
        let mut out = vec![];
        for d in &subs {
            let at = gs(d, "lastActivity").to_string();
            let did = py_str(&d["id"]);
            let last = match pv {
                Some(p) if p.get("chatID").map(py_str).as_deref() == Some(did.as_str()) && p.get("chatID").is_some_and(truthy) => Some(p.clone()),
                _ => {
                    let lid = d.get("localChatID").filter(|v| truthy(v)).map_or_else(|| did.clone(), py_str);
                    sub_last(st, &lid, &at).await
                }
            };
            let title = py_strip(gs(d, "title"));
            let unread = d.get("unreadCount").filter(|v| truthy(v)).and_then(crate::util::py_int).unwrap_or(0);
            out.push(json!({"id": d.get("localChatID").filter(|v| truthy(v)).map_or_else(|| did.clone(), py_str),
                            "title": if title.is_empty() { c.get("title").filter(|v| truthy(v)).cloned().unwrap_or(json!("")) } else { json!(title) },
                            "network": d.get("accountID").filter(|v| truthy(v)).or_else(|| d.get("network")).map(py_str).unwrap_or_default().to_lowercase(),
                            "type": d.get("type").filter(|v| truthy(v)).or_else(|| c.get("type")).filter(|v| truthy(v)).cloned().unwrap_or(json!("")),
                            "at": at, "unread": if unread != 0 { json!(unread) } else if gb(d, "isMarkedUnread") { json!(1) } else { json!(0) },
                            "muted": gb(d, "isMuted"), "_last": last.unwrap_or(Value::Null), "beeper_merged": cid}));
        }
        Some(if out.is_empty() { None } else { Some(out) })
    }
    .await?;
    let mut cache = st.api.c();
    if cache.subs.len() > 500 {
        cache.subs.clear();
    }
    cache.subs.insert(cid, (key, out.clone()));
    out
}

fn adopted(st: &Shared) -> std::collections::BTreeSet<String> {
    let raw = st.store.kv_get("beeper_adopted").unwrap_or_default();
    match serde_json::from_str::<Value>(if raw.is_empty() { "[]" } else { &raw }) {
        Ok(Value::Array(a)) => a.iter().map(py_str).collect(),
        _ => Default::default(),
    }
}

/// Was Beeper zusammengeführt hat, wird einmalig auch in der App zusammengeführt (eigene Gruppe, Name des Beeper-Chats) – danach
/// gehört es dir. Steckt einer der Chats schon in einer deiner Gruppen, kommen die anderen dort dazu.
pub fn adopt_beeper_merges(st: &Shared, found: &[(String, String, Vec<Value>)]) {
    let mut done = adopted(st);
    let new: Vec<&(String, String, Vec<Value>)> = found.iter().filter(|(k, _, v)| !done.contains(k) && v.len() >= 2).collect();
    if new.is_empty() {
        return;
    }
    for (bid, title, subs) in new {
        let res: Result<(), crate::store::StoreError> = (|| {
            let fresh = !subs.iter().any(|x| st.store.group_of(&id_of(x)).ok().flatten().is_some_and(|g| !g.is_empty()));
            let chats: Vec<MergeChat> =
                subs.iter().map(|x| MergeChat { id: id_of(x), title: gs(x, "title").to_string(), network: gs(x, "network").to_string() }).collect();
            let grp = st.store.merge(&chats)?;
            if fresh && !title.is_empty() {
                st.store.set_meta(&grp, &crate::store::MetaPatch { name: Some(head_chars(title, 100).to_string()), ..Default::default() })?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                done.insert(bid.clone());
            }
            Err(e) => tracing::warn!(target: "ida.chats", "Beeper-Sammelchat {bid} übernehmen: {e}"), // dann beim nächsten Mal
        }
    }
    let _ = st.store.kv_set("beeper_adopted", &dumps(&done.into_iter().collect::<Vec<_>>()));
    st.list.list_dirty();
    st.bus.publish(&json!({"type": "merges"}));
}

/// Beeper-Sammelchats in der Liste durch die Chats dahinter ersetzen (doppelte raus, mit `sort` neu nach Aktivität sortiert).
/// `with_last`: Vorschau („last“) der Unterchats mitliefern; `extra`: Felder, die jeder Unterchat zusätzlich bekommt (z. B. pinned).
pub async fn split_merged(st: &Shared, items: Vec<Value>, with_last: bool, sort: bool, extra: Option<&Value>) -> ApiResult<Vec<Value>> {
    let todo: Vec<&Value> = items.iter().filter(|c| maybe_merged(c)).collect();
    if todo.is_empty() {
        return Ok(items);
    }
    let ids: Vec<String> = todo.iter().map(|c| id_of(c)).collect();
    let subs = join_all(todo.iter().map(|c| beeper_subs(st, c))).await;
    let got: HashMap<String, Option<Vec<Value>>> = ids.iter().cloned().zip(subs).collect();
    if !got.values().any(|v| v.as_ref().is_some_and(|v| !v.is_empty())) {
        return Ok(items);
    }
    let found: Vec<(String, String, Vec<Value>)> = todo
        .iter()
        .filter_map(|c| got.get(&id_of(c)).and_then(|v| v.clone()).filter(|v| !v.is_empty()).map(|v| (id_of(c), gs(c, "title").to_string(), v)))
        .collect();
    adopt_beeper_merges(st, &found);
    let mut out: Vec<Value> = vec![];
    let mut seen: HashSet<String> = HashSet::new();
    for c in &items {
        let list: Vec<Value> = match got.get(&id_of(c)).and_then(|v| v.clone()).filter(|v| !v.is_empty()) {
            Some(v) => v,
            None => vec![c.clone()],
        };
        for mut x in list {
            let xid = id_of(&x);
            if !seen.insert(xid) {
                continue;
            }
            let last = x.as_object_mut().and_then(|o| o.remove("_last"));
            if x.get("beeper_merged").is_some() {
                if with_last {
                    let group = gs(&x, "type") == "group";
                    x["last"] = preview(last.as_ref(), group)?;
                }
                if let (Some(e), Some(o)) = (extra.and_then(Value::as_object), x.as_object_mut()) {
                    o.extend(e.clone());
                }
            }
            out.push(x);
        }
    }
    if sort {
        sort_by_at_desc(&mut out);
    }
    Ok(out)
}

// ---------------- Vorschau ohne Text ----------------
/// Einmal die Nachricht nachschlagen und merken (Nachrichten-ID ändert sich nicht): Art der Nachricht, bei Reaktionen Emoji und worauf.
async fn kind_of(st: &Shared, chat_id: &str, mid: &str) -> Value {
    let key = (chat_id.to_string(), mid.to_string());
    if let Some(h) = st.api.c().kinds.get(&key) {
        return h.clone();
    }
    let d = {
        let _p = st.api.nets_sem.acquire().await;
        match fetch_messages(st, chat_id, "", "before", true).await {
            Ok(d) => d,
            Err(_) => return json!({}),
        }
    };
    let items: Vec<&Value> = d.get("items").and_then(Value::as_array).map(|a| a.iter().filter(|m| m.is_object()).collect()).unwrap_or_default();
    let mut by: HashMap<String, &Value> = HashMap::new();
    for m in &items {
        by.insert(m.get("id").map_or_else(|| "None".into(), py_str), m);
    }
    let Some(m) = by.get(mid) else { return json!({}) }; // nicht merken: steckt vielleicht im nächsten Abruf
    let t = upper(m, "type");
    let mut out = json!({"kind": shape::kind_name(&t)});
    if t == "REACTION" {
        let to = by.get(&m.get("linkedMessageID").filter(|v| truthy(v)).map(py_str).unwrap_or_default());
        out = json!({"kind": "reaction", "emoji": "", "to": ""});
        if let Some(to) = to {
            let txt = py_strip(&crate::util::squash_ws(&shape::plain(gs(to, "text")))).to_string();
            let txt = head_chars(&txt, 60).to_string();
            out["to"] = json!(if txt.is_empty() { shape::kind_name(&upper(to, "type")).to_string() } else { txt });
            let who = m.get("senderID");
            for r in to.get("reactions").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
                if r.is_object() && r.get("participantID") == who && r.get("emoji").is_none_or(truthy) {
                    out["emoji"] = json!(head_chars(&r.get("reactionKey").filter(|v| truthy(v)).map(py_str).unwrap_or_default(), 16));
                }
            }
        }
    }
    let mut c = st.api.c();
    if c.kinds.len() > 2000 {
        c.kinds.clear();
    }
    c.kinds.insert(key, out.clone());
    out
}

/// Vorschauen ohne Text ergänzen (kind, bei Reaktionen emoji/to) – siehe `kind_of`.
pub async fn fill_kinds(st: &Shared, items: &mut [Value]) {
    let idx: Vec<usize> = (0..items.len()).filter(|i| items[*i].get("last").is_some_and(|l| l.is_object() && l.get("_mid").is_some_and(truthy))).collect();
    let keys: Vec<(String, String)> = idx.iter().map(|i| (id_of(&items[*i]), py_str(&items[*i]["last"]["_mid"]))).collect();
    let got = join_all(keys.iter().map(|(c, m)| kind_of(st, c, m))).await;
    for (i, g) in idx.into_iter().zip(got) {
        if let Some(last) = items[i]["last"].as_object_mut() {
            last.remove("_mid");
            if let Some(g) = g.as_object() {
                for (k, v) in g {
                    if truthy(v) {
                        last.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    for c in items.iter_mut() {
        if let Some(l) = c.get_mut("last").and_then(Value::as_object_mut) {
            l.remove("_mid"); // übrige (z. B. Sammelchats) ohne interne ID ausliefern
        }
    }
}

// ---------------- Gerade gelesen ----------------
/// Hält kürzlich gelesene Chats auf 0 ungelesen, bis Beeper nachzieht oder etwas Neueres kommt.
pub fn apply_read_hold(st: &Shared, items: &mut [Value]) {
    let mut c = st.api.c();
    if c.read_hold.is_empty() {
        return;
    }
    let t = now(st);
    for it in items {
        let cid = id_of(it);
        let Some((at_hold, exp, snaps_ok)) = c.read_hold.get(&cid).cloned() else { continue };
        let cur_at = gs(it, "at");
        if t > exp || (!at_hold.is_empty() && cur_at > at_hold.as_str()) {
            c.read_hold.remove(&cid);
            continue;
        }
        if !it.get("unread").is_some_and(truthy) && (!snaps_ok || !it.get("snaps").is_some_and(truthy)) {
            c.read_hold.remove(&cid);
            continue;
        }
        it["unread"] = json!(0);
        if snaps_ok && it.get("snaps").is_some() {
            it["snaps"] = json!(0);
        }
    }
}

/// Dauer, die ein gelesener Chat auf 0 gehalten wird (für 2b: `mark_read`).
pub const fn read_hold_s() -> f64 {
    READ_HOLD
}

// ---------------- Angepinnte Chats ----------------
fn local_pins(st: &Shared) -> Vec<String> {
    let raw = st.store.kv_get("local_pins").unwrap_or_default();
    match serde_json::from_str::<Value>(if raw.is_empty() { "[]" } else { &raw }) {
        Ok(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => vec![],
    }
}

/// Angepinnte Chats aus der REST-Liste von Beeper + lokale Pins (Ida, WebUntis).
pub async fn pinned(st: &Shared) -> ApiResult<Vec<Value>> {
    let cached = st.api.c().pins.as_ref().filter(|(t, _)| now(st) - t < PINS_TTL).map(|(_, v)| v.clone());
    if let Some(mut out) = cached {
        hooks::whatsapp_apply_list(st, &mut out);
        return Ok(out);
    }
    // lokale Pins (Ida, WebUntis): `resolve_local_pin` ist Sache von ida/untis (Phase 3) – ohne die Module gibt es keine
    let mut loc: Vec<Value> = vec![];
    for c in local_pins(st) {
        if let Some(r) = resolve_local_pin(st, &c).await {
            loc.push(r);
        }
    }
    let b_pins: Vec<Value> = match rest_chats(st).await {
        Ok(rc) => rc
            .iter()
            .filter(|c| gb(c, "isPinned") && c.get("id").is_some_and(truthy))
            .map(|c| {
                // Die Chatliste (MCP) nutzt die lokale ID ("66736"), REST die Matrix-ID – lokal nehmen, sonst steht der Chat doppelt da
                let id = [c.get("localChatID"), c.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
                let unread = c.get("unreadCount").filter(|v| truthy(v)).and_then(crate::util::py_int).unwrap_or(0);
                let last = preview(c.get("preview"), gs(c, "type") == "group")?;
                Ok(json!({"id": id, "title": py_strip(gs(c, "title")), "network": c.get("accountID").filter(|v| truthy(v)).or_else(|| c.get("network")).map(py_str).unwrap_or_default().to_lowercase(),
                       "type": c.get("type").filter(|v| truthy(v)).cloned().unwrap_or(json!("")), "at": c.get("lastActivity").filter(|v| truthy(v)).cloned().unwrap_or(json!("")),
                       "unread": unread, "muted": gb(c, "isMuted"), "pinned": true, "last": last}))
            })
            .collect::<ApiResult<_>>()?,
        Err(_) => vec![],
    };
    let b_pins = split_merged(st, b_pins, true, false, Some(&json!({"pinned": true}))).await?;
    let seen: HashSet<String> = loc.iter().map(id_of).collect();
    let mut out: Vec<Value> = loc.into_iter().chain(b_pins.into_iter().filter(|x| !seen.contains(&id_of(x)))).take(PIN_MAX).collect();
    fill_nets(st, &mut out).await;
    fill_kinds(st, &mut out).await;
    apply_read_hold(st, &mut out);
    apply_ro(st, &mut out);
    hooks::whatsapp_apply_list(st, &mut out);
    st.api.c().pins = Some((now(st), out.clone()));
    Ok(out)
}

/// `resolve_local_pin`: Zeile für einen lokal angepinnten Chat (Ida, WebUntis).
async fn resolve_local_pin(st: &Shared, cid: &str) -> Option<Value> {
    if cid == "ida" {
        return crate::ida::local_pin(st).await;
    }
    if cid.starts_with("untis:") {
        return crate::untis::local_pin(st, cid).await;
    }
    None
}

pub async fn pins(st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(json_resp(&json!({"items": pinned(&st).await?, "max": PIN_MAX})))
}
