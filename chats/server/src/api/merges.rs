//! Zusammengeführte Chats (nur hier in IDA Chats, Beeper weiß davon nichts): Liste, Einstellungen, Zusammenführen, Auflösen, tote Chats
//! finden und ersetzen (api.py `/merges*`).
use std::collections::{HashMap, HashSet};

use axum::response::Response;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::list::{beeper_subs, chat_alive, fill_nets, rest_chats_safe};
use super::{check_ids, json_resp, ApiResult, Req};
use crate::beeper::Param;
use crate::difflib;
use crate::error::ApiError;
use crate::hooks;
use crate::org::{net_key, norm_name, score, SKIP_NETS};
use crate::state::Shared;
use crate::store::{MergeChat, MetaPatch};
use crate::util::{head_chars, py_str, py_strip, truthy};

fn digits_id(id: &str) -> bool {
    id.len() <= 12 && !id.is_empty() && id.chars().all(|c| c.is_ascii_digit())
}

fn mc_value(m: &MergeChat) -> Value {
    json!({"id": m.id, "title": m.title, "network": m.network})
}

#[derive(Deserialize, Serialize, Clone)]
struct MergeChatIn {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    network: String,
}

fn check_mc(c: &MergeChatIn, loc: &[Value]) -> ApiResult<()> {
    let at = |k: &str| {
        let mut l = loc.to_vec();
        l.push(json!(k));
        l
    };
    if c.id.is_empty() {
        return Err(ApiError::str_too_short(&at("id"), 1, &json!(c.id)));
    }
    if c.id.chars().count() > 300 {
        return Err(ApiError::str_too_long(&at("id"), 300, &json!(c.id)));
    }
    if c.title.chars().count() > 300 {
        return Err(ApiError::str_too_long(&at("title"), 300, &json!(c.title)));
    }
    if c.network.chars().count() > 100 {
        return Err(ApiError::str_too_long(&at("network"), 100, &json!(c.network)));
    }
    Ok(())
}

/// Beeper-Sammelchats unter diesen Gruppenmitgliedern durch die Chats dahinter ersetzen (store.replace_member). True = etwas geändert.
async fn expand_beeper_members(st: &Shared, ids: &[String]) -> ApiResult<bool> {
    let mut todo: Vec<String> = vec![];
    for i in ids {
        if digits_id(i) && !st.api.c().not_merged.contains(i) && !todo.contains(i) {
            todo.push(i.clone());
        }
    }
    if todo.is_empty() {
        return Ok(false);
    }
    let cur: HashMap<String, Value> = rest_chats_safe(st).await.into_iter().map(|c| (py_str(&c["id"]), c)).collect();
    let got = join_all(todo.iter().map(|i| {
        let c = cur.get(i);
        let at = c.and_then(|c| c.get("lastActivity")).cloned().unwrap_or(json!(""));
        let unread = c.and_then(|c| c.get("unreadCount")).cloned().unwrap_or(json!(0));
        let probe = json!({"id": i, "at": at, "unread": unread});
        async move { beeper_subs(st, &probe).await }
    }))
    .await;
    let mut changed = false;
    for (i, subs) in todo.iter().zip(got) {
        match subs {
            Some(subs) if !subs.is_empty() => {
                let new: Vec<MergeChat> =
                    subs.iter().map(|x| MergeChat { id: py_str(&x["id"]), title: py_str(&x["title"]), network: py_str(&x["network"]) }).collect();
                st.store.replace_member(i, &new)?;
                changed = true;
            }
            _ => {
                // sicher kein Sammelchat (bei einem Fehler steht nichts im Gedächtnis: nächstes Mal noch einmal)
                if st.api.c().subs.contains_key(i) {
                    st.api.c().not_merged.insert(i.clone());
                }
            }
        }
    }
    Ok(changed)
}

/// `merges()` als Wert (auch für `/merges/replace`).
async fn merges_value(st: &Shared) -> ApiResult<Value> {
    let mut groups = st.store.groups()?;
    // Beeper-Sammelchats in einer Gruppe (von früher oder aus einem alten Eintrag am Handy): an ihrer Stelle die Chats dahinter, sonst käme ihr
    // Verlauf doppelt. Am gespeicherten Netzwerk erkennt man sie nicht sicher – darum jeden noch unbekannten Chat einmal bei Beeper nachsehen.
    let all: Vec<String> = groups.values().flat_map(|ms| ms.iter().map(|m| m.id.clone())).collect();
    if expand_beeper_members(st, &all).await? {
        groups = st.store.groups()?;
    }
    let meta = st.store.metas()?;
    let noreply = st.store.noreply()?;
    let mut flat: Vec<Value> = groups.values().flat_map(|ms| ms.iter().map(mc_value)).collect();
    fill_nets(st, &mut flat).await; // gespeichert ist ggf. noch „“ von einem Beeper-Sammelchat
    let mut pos = 0;
    let mut items = vec![];
    for (g, ms) in &groups {
        let chats: Vec<Value> = flat[pos..pos + ms.len()].to_vec();
        pos += ms.len();
        let m = meta.get(g).cloned().unwrap_or(crate::store::Meta { name: String::new(), avatar: String::new(), send: String::new() });
        let ro: Vec<&str> = ms.iter().filter(|c| noreply.contains(&c.id)).map(|c| c.id.as_str()).collect();
        items.push(json!({"id": g, "chats": chats, "name": m.name, "avatar": m.avatar, "send": m.send, "noreply": ro}));
    }
    Ok(json!({"items": items}))
}

pub async fn merges(st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(json_resp(&merges_value(&st).await?))
}

#[derive(Deserialize)]
struct MergeMeta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    avatar: Option<String>,
    #[serde(default)]
    send: Option<String>,
    /// Chats, die nur mitgelesen werden (darüber wird nicht geantwortet); `None` = unverändert
    #[serde(default)]
    noreply: Option<Vec<String>>,
}

pub async fn merge_settings(st: Shared, r: Req) -> ApiResult<Response> {
    let body: MergeMeta = r.json()?;
    for (k, v, max) in [("name", &body.name, 100), ("avatar", &body.avatar, 300), ("send", &body.send, 300)] {
        if let Some(v) = v {
            if v.chars().count() > max {
                return Err(ApiError::str_too_long(&[json!("body"), json!(k)], max, &json!(v)));
            }
        }
    }
    let grp = r.p("grp");
    let groups = st.store.groups()?;
    let Some(g) = groups.get(grp) else { return Err(ApiError::new(404, "Keine zusammengeführten Chats")) };
    let ids: HashSet<&str> = g.iter().map(|m| m.id.as_str()).collect();
    for v in [&body.avatar, &body.send].into_iter().flatten() {
        if !v.is_empty() && !ids.contains(v.as_str()) {
            return Err(ApiError::new(400, "Chat gehört nicht dazu"));
        }
    }
    if let Some(ro) = &body.noreply {
        if ro.iter().any(|v| !ids.contains(v.as_str())) {
            return Err(ApiError::new(400, "Chat gehört nicht dazu"));
        }
        if ids.iter().all(|i| ro.iter().any(|v| v == i)) {
            return Err(ApiError::new(400, "Über mindestens einen Chat muss man antworten können"));
        }
        if body.send.as_deref().is_some_and(|s| ro.iter().any(|v| v == s)) {
            return Err(ApiError::new(400, "Über diesen Chat wird nur mitgelesen"));
        }
    }
    st.store.set_meta(grp, &MetaPatch { name: body.name.as_deref().map(|n| py_strip(n).to_string()), avatar: body.avatar.clone(), send: body.send.clone() })?;
    if let Some(ro) = &body.noreply {
        st.store.set_noreply(grp, ro)?;
    }
    hooks::stats_invalidate_overview(&st);
    st.bus.publish(&json!({"type": "merges"}));
    Ok(json_resp(&json!({"ok": true})))
}

#[derive(Deserialize)]
struct MergeIn {
    chats: Vec<MergeChatIn>,
}

pub async fn merge(st: Shared, r: Req) -> ApiResult<Response> {
    let body: MergeIn = r.json()?;
    if body.chats.len() < 2 || body.chats.len() > 10 {
        let min = body.chats.len() < 2;
        return Err(ApiError::len_out_of_range("List", &[json!("body"), json!("chats")], if min { 2 } else { 10 }, body.chats.len(), min, &r.raw()["chats"]));
    }
    for (i, c) in body.chats.iter().enumerate() {
        check_mc(c, &[json!("body"), json!("chats"), json!(i)])?;
    }
    let ids: Vec<&str> = body.chats.iter().map(|c| c.id.as_str()).collect();
    check_ids(&ids)?;
    let chats: Vec<MergeChat> = body.chats.iter().map(|c| MergeChat { id: c.id.clone(), title: c.title.clone(), network: c.network.clone() }).collect();
    let grp = st.store.merge(&chats)?;
    let owned: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    expand_beeper_members(&st, &owned).await?; // ein Beeper-Sammelchat kommt als die Chats dahinter in die Gruppe
    hooks::stats_invalidate_overview(&st);
    let id = st.store.group_of(&grp)?.filter(|g| !g.is_empty()).unwrap_or(grp);
    Ok(json_resp(&json!({"ok": true, "id": id})))
}

pub async fn unmerge(st: Shared, r: Req) -> ApiResult<Response> {
    let grp = r.p("grp").to_string();
    let chat = r.qs("chat");
    let mut ids = vec![grp.as_str()];
    if !chat.is_empty() {
        ids.push(&chat);
    }
    check_ids(&ids)?;
    let res = st.store.split(&grp, if chat.is_empty() { None } else { Some(chat.as_str()) })?;
    hooks::stats_invalidate_overview(&st);
    Ok(json_resp(&json!({"ok": true, "id": res})))
}

// ---------------- Tote Zusammenführungen ----------------
/// Aktuelle Chats aus Beeper holen – erst die letzten 200, dazu pro betroffener App bis zu 200, damit ältere Snapchat-/Signal-Chats nicht fehlen.
async fn live_for_dead(st: &Shared, need_nets: &HashSet<String>) -> Vec<Value> {
    let mut by: Vec<Value> = vec![];
    let mut pos: HashMap<String, usize> = HashMap::new();
    let mut add = |c: &Value| {
        if !c.is_object() || !c.get("id").is_some_and(truthy) {
            return;
        }
        let cid = [c.get("localChatID"), c.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
        let row = json!({"id": cid, "title": py_strip(&c.get("title").filter(|v| truthy(v)).map(py_str).unwrap_or_default()),
                         "network": c.get("accountID").filter(|v| truthy(v)).or_else(|| c.get("network")).map(py_str).unwrap_or_default(),
                         "type": c.get("type").filter(|v| truthy(v)).cloned().unwrap_or(json!("")), "at": c.get("lastActivity").filter(|v| truthy(v)).cloned().unwrap_or(json!("")),
                         "archived": c.get("isArchived").is_some_and(truthy)});
        match pos.get(&cid) {
            None => {
                pos.insert(cid, by.len());
                by.push(row);
            }
            Some(&i) => {
                if py_str(&row["at"]) > py_str(&by[i]["at"]) {
                    by[i] = row;
                }
            }
        }
    };
    for c in rest_chats_safe(st).await {
        add(&c);
    }
    if !need_nets.is_empty() {
        let accs: Vec<String> = match st.api.rest.get("/v1/accounts", &[]).await {
            Ok(r) => {
                let raw = if r.status == 200 { r.json() } else { Some(json!([])) };
                match raw {
                    Some(raw) => {
                        let list = match &raw {
                            Value::Object(o) => o.get("items").filter(|v| truthy(v)).and_then(Value::as_array).cloned().unwrap_or_default(),
                            Value::Array(a) => a.clone(),
                            _ => vec![],
                        };
                        list.iter()
                            .filter(|a| {
                                a.is_object()
                                    && need_nets.contains(&net_key(
                                        &[a.get("accountID"), a.get("network"), a.get("id")]
                                            .into_iter()
                                            .flatten()
                                            .find(|v| truthy(v))
                                            .map(py_str)
                                            .unwrap_or_default(),
                                    ))
                            })
                            .map(|a| [a.get("accountID"), a.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default())
                            .collect()
                    }
                    None => vec![],
                }
            }
            Err(_) => vec![],
        };
        let chunks = join_all(accs.iter().filter(|a| !a.is_empty()).map(|aid| async move {
            let _p = st.api.nets_sem.acquire().await;
            match st.api.rest.get("/v1/chats", &[("accountIDs", Param::List(vec![aid.clone()])), ("limit", Param::N(200))]).await {
                Ok(ra) if ra.status == 200 => {
                    ra.json().and_then(|j| j.get("items").and_then(Value::as_array).cloned()).unwrap_or_default().into_iter().filter(Value::is_object).collect()
                }
                _ => Vec::<Value>::new(),
            }
        }))
        .await;
        for chunk in chunks {
            for c in chunk {
                add(&c);
            }
        }
    }
    by
}

fn round3(x: f64) -> f64 {
    format!("{x:.3}").parse().unwrap_or(x)
}

pub async fn dead_merges(st: Shared, r: Req) -> ApiResult<Response> {
    let fresh = r.qbool("fresh")?;
    let groups = st.store.groups()?;
    if groups.is_empty() {
        return Ok(json_resp(&json!({"items": []})));
    }
    let meta = st.store.metas()?;
    // fill_nets verändert die gespeicherten Einträge (Netzwerk eines Beeper-Sammelchats): auf Kopien als Werte
    let mut flat: Vec<Value> = groups.values().flat_map(|ms| ms.iter().map(mc_value)).collect();
    fill_nets(&st, &mut flat).await;
    let mut pos = 0;
    let mut gm: Vec<(String, Vec<Value>)> = vec![];
    for (g, ms) in &groups {
        gm.push((g.clone(), flat[pos..pos + ms.len()].to_vec()));
        pos += ms.len();
    }
    let need_nets: HashSet<String> = gm
        .iter()
        .flat_map(|(_, ms)| ms.iter())
        .map(|m| net_key(&py_str(&m["network"])))
        .filter(|k| !k.is_empty() && !SKIP_NETS.contains(&k.as_str()))
        .collect();
    let live = live_for_dead(&st, &need_nets).await;
    let live_by: HashMap<String, &Value> = live.iter().map(|c| (py_str(&c["id"]), c)).collect();

    let mut member_ids: Vec<String> = vec![];
    for (_, ms) in &gm {
        for m in ms {
            let id = py_str(&m["id"]);
            if id != "ida" && !id.starts_with("untis:") && !id.starts_with("kept:") && !member_ids.contains(&id) {
                member_ids.push(id);
            }
        }
    }
    let check: Vec<String> = member_ids.into_iter().filter(|m| !live_by.contains_key(m)).collect();
    if fresh {
        let mut c = st.api.c();
        for m in &check {
            c.alive.remove(m);
        }
    }
    let alive_res = join_all(check.iter().map(|m| chat_alive(&st, m))).await;
    let mut alive: HashMap<String, bool> = live_by.keys().map(|k| (k.clone(), true)).collect();
    alive.extend(check.iter().cloned().zip(alive_res));

    let all_grouped: HashSet<String> = gm.iter().flat_map(|(_, ms)| ms.iter().map(|m| py_str(&m["id"]))).collect();
    struct P<'a> {
        c: &'a Value,
        net: String,
        norm: String,
    }
    let pool: Vec<P> = live
        .iter()
        .filter(|c| !all_grouped.contains(&py_str(&c["id"])) && !c["archived"].as_bool().unwrap_or(false))
        .map(|c| P { c, net: net_key(&py_str(&c["network"])), norm: norm_name(&py_str(&c["title"])) })
        .collect();

    let mut items: Vec<Value> = vec![];
    for (grp, ms) in &gm {
        let dead: Vec<&Value> = ms.iter().filter(|m| alive.get(&py_str(&m["id"])).is_some_and(|a| !a)).collect();
        if dead.is_empty() {
            continue;
        }
        let live_ms: Vec<&Value> = ms.iter().filter(|m| alive.get(&py_str(&m["id"])).copied().unwrap_or(true)).collect();
        let live_nets: HashSet<String> = live_ms.iter().map(|m| net_key(&py_str(&m["network"]))).filter(|k| !SKIP_NETS.contains(&k.as_str())).collect();
        let gname = meta.get(grp).map(|m| m.name.clone()).unwrap_or_default();
        let mtype = live_ms.iter().find_map(|m| live_by.get(&py_str(&m["id"])).map(|c| py_str(&c["type"])).filter(|t| !t.is_empty())).unwrap_or_default();
        let grp_title = if !gname.is_empty() {
            gname.clone()
        } else {
            live_ms
                .iter()
                .map(|m| py_str(&m["title"]))
                .find(|t| !t.is_empty())
                .or_else(|| ms.iter().map(|m| py_str(&m["title"])).find(|t| !t.is_empty()))
                .unwrap_or_else(|| grp.clone())
        };
        for m in dead {
            let wnet = net_key(&py_str(&m["network"]));
            let wnet_real = !wnet.is_empty() && !SKIP_NETS.contains(&wnet.as_str());
            let already = wnet_real && live_nets.contains(&wnet);
            let mut refs: Vec<(String, f64)> = vec![];
            let onorm = norm_name(&py_str(&m["title"]));
            if onorm.chars().count() >= 2 {
                refs.push((onorm, 1.0));
            }
            for alt in std::iter::once(gname.clone()).chain(live_ms.iter().map(|x| py_str(&x["title"]))) {
                let an = norm_name(&alt);
                if an.chars().count() >= 2 && refs.iter().all(|r| an != r.0) {
                    refs.push((an, 0.95));
                }
            }
            let mut cands: Vec<Value> = vec![];
            if !refs.is_empty() {
                for p in &pool {
                    if p.norm.chars().count() < 2 {
                        continue;
                    }
                    if wnet_real && p.net != wnet {
                        continue;
                    }
                    let ctype = py_str(&p.c["type"]);
                    if !mtype.is_empty() && !ctype.is_empty() && ctype != mtype {
                        continue;
                    }
                    let mut best_s = 0.0f64;
                    for (rnorm, w) in &refs {
                        let mut s = score(rnorm, if mtype.is_empty() { "single" } else { &mtype }, &p.norm).0.as_f64();
                        if s == 0.0 {
                            let ra = difflib::ratio(rnorm, &p.norm);
                            if ra >= 0.65 && rnorm.chars().count().min(p.norm.chars().count()) >= 4 {
                                s = ra * 0.85;
                            }
                        }
                        best_s = best_s.max(s * w);
                    }
                    if best_s >= 0.45 {
                        cands.push(json!({"id": p.c["id"], "title": p.c["title"], "network": p.c["network"], "at": p.c["at"], "score": round3(best_s)}));
                    }
                }
                cands.sort_by(|a, b| {
                    let (sa, sb) = (a["score"].as_f64().unwrap_or(0.0), b["score"].as_f64().unwrap_or(0.0));
                    sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal).then_with(|| py_str(&b["at"]).cmp(&py_str(&a["at"])))
                });
                cands.truncate(5);
            }
            let best = if already { Value::Null } else { cands.first().filter(|c| c["score"].as_f64().unwrap_or(0.0) >= 0.6).cloned().unwrap_or(Value::Null) };
            items.push(json!({"grp": grp, "group_name": grp_title, "old": m, "best": best, "candidates": cands, "already": already}));
        }
    }
    Ok(json_resp(&json!({"items": items})))
}

#[derive(Deserialize, Serialize)]
struct DeadOp {
    grp: String,
    old: String,
    #[serde(default)]
    new: Option<MergeChatIn>,
}

#[derive(Deserialize)]
struct DeadReplace {
    ops: Vec<DeadOp>,
}

pub async fn replace_dead_merges(st: Shared, r: Req) -> ApiResult<Response> {
    let body: DeadReplace = r.json()?;
    if body.ops.is_empty() || body.ops.len() > 100 {
        let min = body.ops.is_empty();
        return Err(ApiError::len_out_of_range("List", &[json!("body"), json!("ops")], if min { 1 } else { 100 }, body.ops.len(), min, &r.raw()["ops"]));
    }
    for (i, op) in body.ops.iter().enumerate() {
        for (k, v) in [("grp", &op.grp), ("old", &op.old)] {
            let loc = [json!("body"), json!("ops"), json!(i), json!(k)];
            if v.is_empty() {
                return Err(ApiError::str_too_short(&loc, 1, &json!(v)));
            }
            if v.chars().count() > 300 {
                return Err(ApiError::str_too_long(&loc, 300, &json!(v)));
            }
        }
        if let Some(n) = &op.new {
            check_mc(n, &[json!("body"), json!("ops"), json!(i), json!("new")])?;
        }
    }
    let mut ids: Vec<&str> = body.ops.iter().map(|o| o.grp.as_str()).collect();
    ids.extend(body.ops.iter().map(|o| o.old.as_str()));
    ids.extend(body.ops.iter().filter_map(|o| o.new.as_ref().map(|n| n.id.as_str())));
    check_ids(&ids)?;
    let ops: Vec<Value> = body.ops.iter().map(|o| serde_json::to_value(o).unwrap_or(Value::Null)).collect();
    let res = st.store.replace_dead(&ops)?;
    {
        let mut c = st.api.c();
        for cid in &res.touched {
            c.alive.remove(cid);
            c.older.retain(|k, _| &k.0 != cid);
        }
        c.chats = None;
    }
    st.list.list_dirty();
    hooks::stats_invalidate_overview(&st);
    st.bus.publish(&json!({"type": "merges"}));
    st.bus.publish(&json!({"type": "org"}));
    if res.ui {
        st.bus.publish(&json!({"type": "ui", "rev": st.store.ui_settings()?["rev"]}));
    }
    let mut out = json!({"ok": true});
    if let (Some(o), Value::Object(m)) = (out.as_object_mut(), merges_value(&st).await?) {
        o.extend(m);
    }
    Ok(json_resp(&out))
}

#[allow(dead_code)]
fn unused(_: &str) -> String {
    head_chars("", 0).to_string()
}
