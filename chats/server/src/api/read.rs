//! Gelesen/ungelesen, Archivieren, Anpinnen (api.py): Lesen über Beeper (auch Beeper-Sammelchats über die Chats dahinter), „gerade gelesen“
//! halten (`_read_hold`), Snapchat-Chats in Beeper Desktop öffnen (erst dann gilt ein Snap als geöffnet), danach auf den Park-Chat wechseln.
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::response::Response;
use futures_util::future::join_all;
use serde_json::{json, Value};

use super::list::{pinned, read_hold_s, PIN_MAX};
use super::messages::{fetch_messages, group_members, shape_messages};
use super::{body_bool, check_ids, db, json_resp, now, valid_id, ApiResult, Req};
use crate::error::ApiError;
use crate::hooks;
use crate::state::Shared;
use crate::util::{py_str, py_str_any, quote, truthy};

/// Netzwerke, bei denen "gelesen" allein nicht beim Absender ankommt
const OPEN_NETS: [&str; 1] = ["snapchat"];
/// so lange bleibt der Chat in Beeper Desktop offen, bevor der Park-Chat drankommt
const OPEN_HOLD_S: f64 = 4.0;
const SNAP_GRAB_LATER_S: f64 = 20.0;

fn path_q(chat_id: &str) -> String {
    format!("/v1/chats/{}", quote(chat_id))
}

/// Neueste Seite eines Chats holen, nur damit sie gemerkt ist (läuft im Hintergrund, siehe live.rs).
pub async fn archive(st: &Shared, chat_id: &str) -> ApiResult<()> {
    let mut subs = group_members(st, chat_id);
    if subs.is_empty() {
        subs = vec![chat_id.to_string()];
    }
    for sub in subs {
        if sub != "ida" && !sub.starts_with("untis:") && !sub.starts_with("kept:") {
            let d = fetch_messages(st, &sub, "", "before", true).await?;
            shape_messages(st, &d, &sub).await?;
        }
    }
    Ok(())
}

/// In Beeper archivieren bzw. zurückholen – bei zusammengeführten Chats alle.
pub async fn archive_chat(st: Shared, r: Req) -> ApiResult<Response> {
    let raw = r.raw();
    let _: Value = r.json()?; // Körper ist Pflicht (`Archive`)
    if !raw.is_object() {
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": raw}),
        ]));
    }
    let archived = body_bool(&raw, "archived", true)?;
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let mut ids = group_members(&st, &chat_id);
    if ids.is_empty() {
        ids = vec![chat_id.clone()];
    }
    for c in ids {
        if !c.starts_with("untis:") && c != "ida" {
            st.api.rest.call("POST", &format!("{}/archive", path_q(&c)), Some(&json!({"archived": archived}))).await?;
        }
    }
    let mut c = st.api.c();
    c.chats = None;
    c.search.clear();
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- Gelesen ----------------
fn clear_read_caches(st: &Shared, ids: &HashSet<String>) {
    let mut c = st.api.c();
    c.pins = None;
    c.chats = None;
    for i in ids {
        c.snap.remove(i);
    }
    c.subs.retain(|_, (_, v)| !v.as_ref().is_some_and(|v| v.iter().any(|x| x.get("id").is_some_and(|i| i.as_str().is_some_and(|s| ids.contains(s))))));
}

/// Bekannte Zeit der letzten Aktivität (aus der gemerkten Liste und der REST-Liste, egal wie alt).
fn known_at(st: &Shared, ids: &HashSet<String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(snap) = st.list.last() {
        for c in snap.get("items").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
            let cid = c.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            if ids.contains(&cid) && c.get("at").is_some_and(truthy) {
                out.insert(cid, py_str(&c["at"]));
            }
        }
    }
    if let Some((_, chats)) = st.api.c().chats.as_ref() {
        for c in chats {
            let at = c.get("lastActivity").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            if at.is_empty() {
                continue;
            }
            for k in [c.get("localChatID"), c.get("id")].into_iter().flatten().filter(|v| truthy(v)) {
                let k = py_str(k);
                if ids.contains(&k) && !out.contains_key(&k) {
                    out.insert(k, at.clone());
                }
            }
        }
    }
    out
}

/// Liegt ein noch nicht geöffneter Snap vom Gegenüber da (Bild/Video, in Beeper ungelesen)?
fn unread_snap(items: &[Value]) -> bool {
    items.iter().any(|m| {
        !m.get("isSender").is_some_and(truthy)
            && m.get("isUnread").is_some_and(truthy)
            && matches!(m.get("type").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_uppercase().as_str(), "IMAGE" | "VIDEO")
    })
}

/// (ID der neuesten Nachricht vom Gegenüber, Netzwerk des Chats, ungeöffneter Snap dabei?) – auf die ID zeigt die Lesebestätigung.
async fn newest_incoming(st: &Shared, chat_id: &str) -> ApiResult<(Option<String>, String, bool)> {
    let Ok(r) = st.api.rest.get(&format!("{}/messages", path_q(chat_id)), &[]).await else { return Ok((None, String::new(), false)) };
    let items: Vec<Value> = if r.status < 400 {
        let Some(d) = r.json() else { return Ok((None, String::new(), false)) };
        let d = d.as_object().ok_or_else(|| ApiError::internal("Nachrichten: kein Objekt"))?; // Python: AttributeError
        match d.get("items").filter(|v| truthy(v)) {
            None => vec![],
            Some(Value::Array(a)) if a.iter().all(Value::is_object) => a.clone(),
            Some(_) => return Err(ApiError::internal("Nachrichten: items unbrauchbar")),
        }
    } else {
        vec![]
    };
    let snap = unread_snap(&items);
    let net = items.iter().find(|m| m.get("accountID").is_some_and(truthy)).map(|m| py_str(&m["accountID"]).to_lowercase()).unwrap_or_default();
    for m in &items {
        if !m.get("isSender").is_some_and(truthy) && m.get("id").is_some_and(truthy) && valid_id(&py_str(&m["id"])) {
            return Ok((Some(py_str(&m["id"])), net, snap));
        }
    }
    Ok((None, net, snap))
}

/// Beeper-Sammelchat (mehrere Chats in Beeper zu einem verbunden, Feld „merge“): die Chats dahinter als (ID, noch ungelesen).
/// Auf dem Sammelchat selbst lässt Beeper „gelesen“ nicht zu (500, ohne Ungelesenes 404) – nur auf den Chats dahinter. Leer = normaler Chat.
async fn merged_parts(st: &Shared, chat_id: &str) -> ApiResult<Vec<(String, bool)>> {
    let Ok(r) = st.api.rest.get(&path_q(chat_id), &[]).await else { return Ok(vec![]) };
    let subs: Vec<String> = if r.status < 400 {
        let Some(d) = r.json() else { return Ok(vec![]) };
        let d = d.as_object().ok_or_else(|| ApiError::internal("Chat: kein Objekt"))?;
        match d.get("merge").filter(|v| truthy(v)) {
            None => vec![],
            Some(Value::Object(m)) => match m.get("chatIDs").filter(|v| truthy(v)) {
                None => vec![],
                Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
                Some(_) => return Err(ApiError::internal("Chat: chatIDs unbrauchbar")),
            },
            Some(_) => return Err(ApiError::internal("Chat: merge unbrauchbar")),
        }
    } else {
        vec![]
    };
    let part = |sid: String| async move {
        let d = match st.api.rest.get(&path_q(&sid), &[]).await {
            Ok(g) if g.status == 404 => return None, // Beeper kennt den Chat nicht mehr – nichts zu lesen
            Ok(g) if g.status < 400 => g.json().unwrap_or(json!({})),
            _ => json!({}),
        };
        // Weiß man es nicht, wird der Chat sicherheitshalber gelesen markiert
        let id = d.get("localChatID").filter(|v| truthy(v)).map_or_else(|| sid.clone(), py_str);
        let unread = !truthy(&d) || d.get("unreadCount").is_some_and(truthy) || d.get("isMarkedUnread").is_some_and(truthy);
        Some((id, unread))
    };
    Ok(join_all(subs.into_iter().map(part)).await.into_iter().flatten().collect())
}

async fn send_read(st: &Shared, chat_id: &str, mid: Option<&str>) -> ApiResult<()> {
    let body = match mid {
        Some(m) => json!({"messageID": m}),
        None => json!({}),
    };
    st.api.rest.call("POST", &format!("{}/read", path_q(chat_id)), Some(&body)).await?;
    Ok(())
}

/// In Beeper gelesen markieren – ausdrücklich bis zur neuesten Nachricht. Snapchat reicht das nicht: dort gilt ein Snap erst als geöffnet,
/// wenn der Chat in Beeper Desktop wirklich aufgeht, und zwar solange er noch ungelesen ist. Deshalb öffnet `open_in_beeper` den Chat ZUERST
/// und markiert erst danach als gelesen. `false` = wegen „Nur per Knopf“ übersprungen.
async fn read_chat(st: &Shared, chat_id: &str, snaps: bool) -> ApiResult<bool> {
    let (mid, net, snap) = newest_incoming(st, chat_id).await?;
    let open_net = OPEN_NETS.iter().any(|n| net.contains(n));
    // Einstellung „Snaps als gesehen markieren“: „button“ = nur über den Knopf am Snap (snaps=true). Sonst bleibt ein Chat mit ungeöffnetem
    // Snap in Beeper ungelesen – sonst gälte der Snap nie mehr als geöffnet und der Knopf ginge nicht mehr.
    if mid.is_some() && open_net && snap && !snaps && db(st, |s| s.pref_str("snap_seen", "open")).await? == "button" {
        return Ok(false);
    }
    if let (Some(m), true, true) = (&mid, st.settings.snap_open, open_net) {
        let (st2, c, m) = (st.clone(), chat_id.to_string(), m.clone());
        tokio::spawn(async move { open_in_beeper(&st2, &c, &m).await });
        return Ok(true);
    }
    send_read(st, chat_id, mid.as_deref()).await?;
    Ok(true)
}

/// In Beeper gelesen markieren. Ein Sammelchat von Beeper (mehrere Chats zu einem) wird über die Chats dahinter gelesen markiert, die noch
/// Ungelesenes haben; geht einer nicht, kommen die übrigen trotzdem dran, danach der erste Fehler. `false` = wegen „Nur per Knopf“ übersprungen.
pub async fn beeper_read(st: &Shared, chat_id: &str, snaps: bool) -> ApiResult<bool> {
    let mut todo = merged_parts(st, chat_id).await?;
    if todo.is_empty() {
        todo = vec![(chat_id.to_string(), true)];
    }
    let (mut did_any, mut had_unread) = (false, false);
    let mut errs = vec![];
    for (sub, unread) in todo {
        if !unread {
            continue;
        }
        had_unread = true;
        match read_chat(st, &sub, snaps).await {
            Ok(true) => {
                did_any = true;
                let (s2, now) = (sub.clone(), st.clock.now());
                let _ = db(st, move |s| s.snap_seen(&s2, now)).await; // gesicherte Snaps: 30 Tage ab jetzt (snapkeep.rs)
            }
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(target: "ida.chats", "Chat {sub} (Teil von {chat_id}) gelesen markieren fehlgeschlagen: {}", py_str_any(&e.detail));
                errs.push(e);
            }
        }
    }
    if let Some(e) = errs.into_iter().next() {
        return Err(e);
    }
    Ok(did_any || !had_unread)
}

/// Chat, auf den Beeper Desktop danach zurückspringt („Note to self“), damit im geöffneten Chat nicht jede weitere Nachricht von selbst
/// als gelesen/geöffnet gilt. BEEPER_PARK_CHAT legt ihn fest; sonst der eigene Notiz-Chat.
async fn park_chat(st: &Shared) -> String {
    if !st.settings.beeper_park_chat.is_empty() {
        return st.settings.beeper_park_chat.clone();
    }
    if let Some(p) = st.api.park.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return p;
    }
    let Ok(r) = st.api.rest.get("/v1/chats", &[("accountIDs", "matrix".into()), ("limit", 50i64.into())]).await else { return String::new() };
    let items: Vec<Value> = if r.status < 400 {
        match r.json() {
            Some(d) => d.get("items").and_then(Value::as_array).cloned().unwrap_or_default(),
            None => return String::new(),
        }
    } else {
        vec![]
    };
    let mut solo: Vec<&Value> = items
        .iter()
        .filter(|c| {
            c.get("type").and_then(Value::as_str) == Some("single")
                && c.get("participants").and_then(|p| p.get("items")).and_then(Value::as_array).map_or(0, Vec::len) <= 1
        })
        .collect();
    solo.sort_by_key(|c| c.get("title").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase() != "note to self");
    let id = solo.first().map(|c| c.get("localChatID").filter(|v| truthy(v)).or_else(|| c.get("id")).map(py_str).unwrap_or_default()).unwrap_or_default();
    *st.api.park.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.clone());
    id
}

/// Chat in Beeper Desktop öffnen (wie von Hand), solange er noch ungelesen ist – nur dann meldet Beeper den Snap als geöffnet.
/// Kurz offen lassen, dann gelesen markieren und auf den Park-Chat wechseln.
async fn open_in_beeper(st: &Shared, chat_id: &str, msg_id: &str) {
    {
        let _g = st.api.open_lock.lock().await; // Beeper Desktop zeigt nur einen Chat – nacheinander öffnen
        let opened = async {
            st.api.rest.call("POST", "/v1/focus", Some(&json!({"chatID": chat_id, "messageID": msg_id}))).await?;
            tokio::time::sleep(Duration::from_secs_f64(OPEN_HOLD_S)).await;
            // Kontrolle fürs Log: Steht der Chat jetzt schon auf 0 ungelesen, hat Beeper Desktop ihn wirklich geöffnet
            let r = st.api.rest.get(&path_q(chat_id), &[]).await?;
            let n = if r.status < 400 { r.json().and_then(|d| d.get("unreadCount").cloned()).unwrap_or(Value::Null) } else { Value::Null };
            tracing::info!(target: "ida.chats", "Chat {chat_id} in Beeper geöffnet – danach ungelesen: {} (0 = Beeper hat ihn selbst als geöffnet gemeldet)", py_str_any(&n));
            Ok::<_, ApiError>(())
        };
        if let Err(e) = opened.await {
            tracing::warn!(target: "ida.chats", "Chat {chat_id} in Beeper öffnen fehlgeschlagen: {}", py_str_any(&e.detail));
        }
        let after = async {
            send_read(st, chat_id, Some(msg_id)).await?; // auch wenn das Öffnen scheitert: gelesen wird immer markiert
            let park = park_chat(st).await;
            if !park.is_empty() && park != chat_id {
                st.api.rest.call("POST", "/v1/focus", Some(&json!({"chatID": park}))).await?;
            }
            Ok::<_, ApiError>(())
        };
        if let Err(e) = after.await {
            tracing::warn!(target: "ida.chats", "Chat {chat_id} gelesen markieren/parken fehlgeschlagen: {}", py_str_any(&e.detail));
        }
    }
    // Erst jetzt hat Beeper die Snaps samt Bild (SNAP-…): Chat laden, damit sie gesichert werden – einmal sofort, einmal etwas später
    let (st2, c) = (st.clone(), chat_id.to_string());
    tokio::spawn(async move {
        for wait in [0.0, SNAP_GRAB_LATER_S] {
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
            let _ = archive(&st2, &c).await;
        }
    });
}

/// Chat in Beeper als gelesen markieren – damit auch in Beeper und (je nach Netzwerk) beim Absender.
pub async fn mark_read(st: Shared, r: Req) -> ApiResult<Response> {
    // `ReadBody | None`: ohne Körper (oder `null`) gelten die Standardwerte
    let raw: Value = if r.body.is_empty() { Value::Null } else { r.json()? };
    let (snaps_ok, req_at) = match &raw {
        Value::Null => (false, String::new()),
        Value::Object(_) => {
            let at = match raw.get("at") {
                None => String::new(),
                Some(Value::String(s)) if s.chars().count() <= 60 => s.clone(),
                Some(Value::String(s)) => return Err(ApiError::str_too_long(&[json!("body"), json!("at")], 60, &json!(s))),
                Some(other) => {
                    return Err(ApiError::validation(vec![
                        json!({"type": "string_type", "loc": ["body", "at"], "msg": "Input should be a valid string", "input": other}),
                    ]))
                }
            };
            (body_bool(&raw, "snaps", false)?, at)
        }
        other => {
            return Err(ApiError::validation(vec![
                json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": other}),
            ]))
        }
    };
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let mut members = group_members(&st, &chat_id);
    if members.is_empty() {
        members = vec![chat_id.clone()];
    }
    let mut errs: Vec<ApiError> = vec![];
    let mut read_ids: Vec<String> = vec![];
    for c in &members {
        // zusammengeführt: alle Chats der Gruppe – einer, der nicht geht, hält die anderen nicht auf
        let res = if let Some(key) = c.strip_prefix("untis:") {
            crate::untis::read_key(&st, key).await.map(|()| true)
        } else if c == "ida" {
            crate::ida::read(&st).await.map(|()| true)
        } else {
            beeper_read(&st, c, snaps_ok).await
        };
        match res {
            Ok(true) => read_ids.push(c.clone()),
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(target: "ida.chats", "Chat {c} gelesen markieren fehlgeschlagen: {}", py_str_any(&e.detail));
                errs.push(e);
            }
        }
    }
    if !read_ids.is_empty() {
        let all = read_ids.len() == members.len();
        let mut all_ids: HashSet<String> = read_ids.iter().cloned().collect();
        if all {
            all_ids.insert(chat_id.clone());
        }
        let mut probe = all_ids.clone();
        probe.insert(chat_id.clone());
        let known = known_at(&st, &probe);
        let exp = now(&st) + read_hold_s();
        let seen_at = {
            let mut c = st.api.c();
            for rid in &read_ids {
                let k = known.get(rid).cloned().unwrap_or_default();
                let m_at = if *rid == chat_id {
                    std::cmp::max(req_at.clone(), k)
                } else if k.is_empty() {
                    req_at.clone()
                } else {
                    k
                };
                c.read_hold.insert(rid.clone(), (m_at, exp, snaps_ok));
            }
            let max_hold = read_ids.iter().filter_map(|r| c.read_hold.get(r).map(|h| h.0.clone())).max().unwrap_or_default();
            let seen_at = [req_at.clone(), max_hold, known.get(&chat_id).cloned().unwrap_or_default()].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            if all && !c.read_hold.contains_key(&chat_id) {
                c.read_hold.insert(chat_id.clone(), (seen_at.clone(), exp, snaps_ok));
            }
            seen_at
        };
        clear_read_caches(&st, &all_ids);
        st.list.list_dirty();
        let mut pub_ids: Vec<String> = vec![];
        for i in if all { std::iter::once(chat_id.clone()).chain(read_ids.iter().cloned()).collect::<Vec<_>>() } else { read_ids.clone() } {
            if !pub_ids.contains(&i) {
                pub_ids.push(i);
            }
        }
        st.bus.publish(&json!({"type": "read", "id": chat_id, "ids": pub_ids, "at": seen_at, "snaps": snaps_ok}));
    }
    // Meldung am Handy weg
    let key = if group_members(&st, &chat_id).is_empty() {
        let c = chat_id.clone();
        db(&st, move |s| s.group_of(&c)).await?.filter(|g| !g.is_empty()).unwrap_or_else(|| chat_id.clone())
    } else {
        chat_id.clone()
    };
    let st2 = st.clone();
    tokio::spawn(async move { hooks::push_dismiss(&st2, &key).await });
    if let Some(e) = errs.into_iter().next() {
        return Err(e);
    }
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- Anpinnen ----------------
fn local_pins(st: &Shared) -> Vec<String> {
    let raw = st.store.kv_get("local_pins").unwrap_or_default();
    match serde_json::from_str::<Value>(if raw.is_empty() { "[]" } else { &raw }) {
        Ok(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => vec![],
    }
}

/// `json.dumps(list(dict.fromkeys(ids)))` (Python-Trenner „, “, alles außerhalb von ASCII als \uXXXX)
fn dumps_ids(ids: &[String]) -> String {
    let mut seen = vec![];
    for i in ids {
        if !seen.contains(i) {
            seen.push(i.clone());
        }
    }
    let s = crate::util::dumps(&json!(seen));
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut b = [0u16; 2];
            for u in c.encode_utf16(&mut b) {
                out.push_str(&format!("\\u{u:04x}"));
            }
        }
    }
    out
}

pub async fn pin(st: Shared, r: Req) -> ApiResult<Response> {
    let raw = r.raw();
    let _: Value = r.json()?;
    if !raw.is_object() {
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": raw}),
        ]));
    }
    let Some(p) = raw.get("pinned") else {
        return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body", "pinned"], "msg": "Field required", "input": raw})]));
    };
    let pinned_now = super::lax_bool(p, &["body", "pinned"])?;
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let cur_pins = pinned(&st).await?;
    if pinned_now && !cur_pins.iter().any(|c| c.get("id").map(py_str).as_deref() == Some(chat_id.as_str())) && cur_pins.len() >= PIN_MAX {
        return Err(ApiError::new(400, format!("Höchstens {PIN_MAX} Chats anpinnen")));
    }
    if chat_id == "ida" || chat_id.starts_with("untis:") {
        let mut cur = local_pins(&st);
        if pinned_now && !cur.contains(&chat_id) {
            cur.push(chat_id.clone());
        } else if !pinned_now {
            if let Some(i) = cur.iter().position(|x| *x == chat_id) {
                cur.remove(i);
            }
        }
        let v = dumps_ids(&cur);
        db(&st, move |s| s.kv_set("local_pins", &v)).await?;
        st.api.c().pins = None;
        return Ok(json_resp(&json!({"ok": true})));
    }
    st.api.rest.call("PATCH", &path_q(&chat_id), Some(&json!({"isPinned": pinned_now}))).await?;
    let mut c = st.api.c();
    c.pins = None;
    c.chats = None;
    Ok(json_resp(&json!({"ok": true})))
}

/// Chat in Beeper wieder als ungelesen markieren (optional ab einer bestimmten Nachricht).
pub async fn mark_unread(st: Shared, r: Req) -> ApiResult<Response> {
    // `Unread | None`: ohne Körper (oder `null`) nur den Chat als ungelesen markieren
    let raw: Value = if r.body.is_empty() { Value::Null } else { r.json()? };
    let mid: Option<String> = match &raw {
        Value::Null => None,
        Value::Object(o) => match o.get("message_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(other) => {
                return Err(ApiError::validation(vec![
                    json!({"type": "string_type", "loc": ["body", "message_id"], "msg": "Input should be a valid string", "input": other}),
                ]))
            }
        },
        other => {
            return Err(ApiError::validation(vec![
                json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": other}),
            ]))
        }
    };
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let mid = mid.filter(|m| !m.is_empty());
    if let Some(m) = &mid {
        check_ids(&[m])?;
    }
    let body = match &mid {
        Some(m) => json!({"messageID": m}),
        None => json!({}),
    };
    let chat = st.api.rest.call("POST", &format!("{}/unread", path_q(&chat_id)), Some(&body)).await?;
    // `isinstance(n, int)`: ganze Zahl (in Python auch True/False)
    let n = chat.get("unreadCount").filter(|v| v.is_i64() || v.is_u64() || v.is_boolean()).cloned();
    let mut ids = vec![chat_id.clone()];
    for m in group_members(&st, &chat_id) {
        if !ids.contains(&m) {
            ids.push(m);
        }
    }
    {
        let mut c = st.api.c();
        for i in &ids {
            c.read_hold.remove(i);
        }
    }
    clear_read_caches(&st, &ids.iter().cloned().collect());
    st.list.list_dirty();
    st.bus.publish(&json!({"type": "unread", "id": chat_id, "ids": ids, "unread": n.clone().unwrap_or(json!(1))}));
    Ok(json_resp(&json!({"ok": true, "unread": n})))
}
