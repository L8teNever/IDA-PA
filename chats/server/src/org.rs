//! Ordnung in der Chat-Liste – nur in IDA Chats, Beeper bleibt unberührt, gilt auf allen Geräten (org.py).
//!
//! - Sichtbarkeit pro Chat: "show" = immer auf der Startseite, "new" = nur solange ungelesene Nachrichten da sind, "hidden" = nie.
//! - Sichtbarkeit pro Netzwerk (z. B. alle Snapchat-Chats): "new" oder "hidden". Zusammengeführte Chats zählen nicht dazu.
//! - Eigene Listen (z. B. „Tagesmutter“) als Filter. Titel und Netzwerk eines Chats werden mitgemerkt.
//!
//! Benachrichtigungen ändert nichts davon – dafür gibt es Stummschalten.
use std::collections::{BTreeMap, HashSet};

use axum::response::Response;
use rand::RngCore;
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::char::canonical_combining_class;
use unicode_normalization::UnicodeNormalization;

use crate::api::list::{rest_chats, split_merged};
use crate::api::{check_ids, db, json_resp, ApiResult, Req};
use crate::difflib;
use crate::error::ApiError;
use crate::hooks;
use crate::state::Shared;
use crate::util::{head_chars, py_isalnum, py_isspace, py_split, py_strip, squash_ws, truthy, PyNum};

const CHAT_VIS: [&str; 3] = ["show", "new", "hidden"];
const NET_VIS: [&str; 2] = ["new", "hidden"];
const MAX_LABELS: i64 = 30;
const MAX_SUGG: usize = 20;
pub const SKIP_NETS: [&str; 4] = ["", "matrix", "beeper", "hungryserv"];
const NET_KEYS: [(&str, &str); 14] = [
    ("whatsapp", "whatsapp"),
    ("instagram", "instagram"),
    ("snapchat", "snapchat"),
    ("telegram", "telegram"),
    ("signal", "signal"),
    ("discord", "discord"),
    ("messenger", "messenger"),
    ("facebook", "messenger"),
    ("gmessages", "gmessages"),
    ("googlechat", "googlechat"),
    ("slack", "slack"),
    ("linkedin", "linkedin"),
    ("imessage", "imessage"),
    ("twitter", "x"),
];

fn net_ok(n: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^[a-z]{2,20}\n?$").expect("gültig")).is_match(n)
}

/// `state()`: alles für die Seite in einem Stück.
pub fn state(st: &Shared) -> Result<Value, rusqlite::Error> {
    let g = st.store.db.lock();
    let opt = |r: &rusqlite::Row<'_>, i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
    let chats: Vec<Value> = {
        let mut s = g.prepare("SELECT chat, mode, title, network FROM chat_vis")?;
        let rows = s.query_map([], |r| Ok(json!({"id": r.get::<_, String>(0)?, "mode": opt(r, 1)?, "title": opt(r, 2)?, "network": opt(r, 3)?})))?;
        rows.collect::<Result<_, _>>()?
    };
    let nets: serde_json::Map<String, Value> = {
        let mut s = g.prepare("SELECT net, mode FROM net_vis")?;
        let rows = s.query_map([], |r| Ok((r.get::<_, String>(0)?, opt(r, 1)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?.into_iter().map(|(k, v)| (k, json!(v))).collect()
    };
    let mut labels: Vec<(String, Value)> = {
        let mut s = g.prepare("SELECT id, name FROM labels ORDER BY pos, name")?;
        let rows = s.query_map([], |r| Ok((r.get::<_, String>(0)?, json!({"id": r.get::<_, String>(0)?, "name": opt(r, 1)?, "chats": []}))))?;
        rows.collect::<Result<_, _>>()?
    };
    {
        let mut s = g.prepare("SELECT label, chat, title, network FROM label_chats")?;
        let rows = s.query_map([], |r| Ok((r.get::<_, String>(0)?, json!({"id": r.get::<_, String>(1)?, "title": opt(r, 2)?, "network": opt(r, 3)?}))))?;
        for x in rows {
            let (lid, c) = x?;
            if let Some((_, l)) = labels.iter_mut().find(|(i, _)| *i == lid) {
                if let Some(a) = l["chats"].as_array_mut() {
                    a.push(c);
                }
            }
        }
    }
    Ok(json!({"chats": chats, "nets": nets, "labels": labels.into_iter().map(|x| x.1).collect::<Vec<_>>()}))
}

fn state_resp(st: &Shared) -> ApiResult<Response> {
    Ok(json_resp(&state(st)?))
}

pub async fn get_org(st: Shared, _r: Req) -> ApiResult<Response> {
    state_resp(&st)
}

pub async fn get_names(st: Shared, _r: Req) -> ApiResult<Response> {
    let names = db(&st, |s| s.chat_names()).await?;
    Ok(json_resp(&json!({"names": names})))
}

fn too_long(loc: &[&str], max: usize, input: &str) -> ApiError {
    let mut l: Vec<Value> = vec![json!("body")];
    l.extend(loc.iter().map(|x| json!(x)));
    ApiError::str_too_long(&l, max, &json!(input))
}

#[derive(Deserialize)]
struct NameIn {
    #[serde(default)]
    name: String,
}

pub async fn put_chat_name(st: Shared, r: Req) -> ApiResult<Response> {
    let body: NameIn = r.json()?;
    if body.name.chars().count() > 100 {
        return Err(too_long(&["name"], 100, &body.name));
    }
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let val = head_chars(py_strip(&squash_ws(&body.name)), 100).to_string();
    if st.store.groups()?.contains_key(&chat_id) {
        st.store.set_meta(&chat_id, &crate::store::MetaPatch { name: Some(val.clone()), ..Default::default() })?;
        hooks::stats_invalidate_overview(&st);
        st.bus.publish(&json!({"type": "merges"}));
        return Ok(json_resp(&json!({"ok": true, "id": chat_id, "name": val, "merged": true})));
    }
    let val = st.store.set_chat_name(&chat_id, &val)?;
    hooks::stats_invalidate_overview(&st);
    st.bus.publish(&json!({"type": "names"}));
    Ok(json_resp(&json!({"ok": true, "id": chat_id, "name": val, "merged": false, "names": st.store.chat_names()?})))
}

#[derive(Deserialize)]
struct Vis {
    #[serde(default)]
    mode: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    network: String,
}

fn vis_body(r: &Req) -> ApiResult<Vis> {
    let b: Vis = r.json()?;
    if b.title.chars().count() > 200 {
        return Err(too_long(&["title"], 200, &b.title));
    }
    if b.network.chars().count() > 60 {
        return Err(too_long(&["network"], 60, &b.network));
    }
    Ok(b)
}

pub async fn put_chat_vis(st: Shared, r: Req) -> ApiResult<Response> {
    let body = vis_body(&r)?;
    let chat_id = r.p("chat_id");
    check_ids(&[chat_id])?;
    if !body.mode.is_empty() && !CHAT_VIS.contains(&body.mode.as_str()) {
        return Err(ApiError::new(400, "Unbekannte Einstellung"));
    }
    {
        let g = st.store.db.lock();
        if body.mode.is_empty() {
            g.execute("DELETE FROM chat_vis WHERE chat=?", [chat_id])?;
        } else {
            g.execute("INSERT OR REPLACE INTO chat_vis (chat, mode, title, network) VALUES (?,?,?,?)", params![chat_id, body.mode, body.title, body.network])?;
        }
    }
    state_resp(&st)
}

pub async fn put_net_vis(st: Shared, r: Req) -> ApiResult<Response> {
    let body = vis_body(&r)?;
    let net = r.p("net");
    if !net_ok(net) {
        return Err(ApiError::new(400, "Unbekanntes Netzwerk"));
    }
    if !body.mode.is_empty() && !NET_VIS.contains(&body.mode.as_str()) {
        return Err(ApiError::new(400, "Unbekannte Einstellung"));
    }
    {
        let g = st.store.db.lock();
        if body.mode.is_empty() {
            g.execute("DELETE FROM net_vis WHERE net=?", [net])?;
        } else {
            g.execute("INSERT OR REPLACE INTO net_vis (net, mode) VALUES (?,?)", params![net, body.mode])?;
        }
    }
    state_resp(&st)
}

#[derive(Deserialize)]
struct LabelIn {
    name: String,
}

fn label_name(r: &Req) -> ApiResult<String> {
    let b: LabelIn = r.json()?;
    let n = b.name.chars().count();
    if n < 1 {
        return Err(ApiError::str_too_short(&[json!("body"), json!("name")], 1, &json!(b.name)));
    }
    if n > 40 {
        return Err(too_long(&["name"], 40, &b.name));
    }
    let name = py_strip(&squash_ws(&b.name)).to_string();
    if name.is_empty() {
        return Err(ApiError::new(400, "Name fehlt"));
    }
    Ok(name)
}

pub async fn add_label(st: Shared, r: Req) -> ApiResult<Response> {
    let name = label_name(&r)?;
    let lid = {
        let g = st.store.db.lock();
        if g.query_row("SELECT COUNT(*) FROM labels", [], |r| r.get::<_, i64>(0))? >= MAX_LABELS {
            return Err(ApiError::new(400, format!("Höchstens {MAX_LABELS} Listen")));
        }
        if g.query_row("SELECT 1 FROM labels WHERE lower(name)=lower(?)", [&name], |_| Ok(())).optional()?.is_some() {
            return Err(ApiError::new(409, "Diese Liste gibt es schon"));
        }
        let mut b = [0u8; 6];
        rand::thread_rng().fill_bytes(&mut b);
        let lid = hex::encode(b);
        let pos: i64 = g.query_row("SELECT COALESCE(MAX(pos), 0) + 1 FROM labels", [], |r| r.get(0))?;
        g.execute("INSERT INTO labels (id, name, pos) VALUES (?,?,?)", params![lid, name, pos])?;
        lid
    };
    let mut s = state(&st)?;
    s["created"] = json!(lid);
    Ok(json_resp(&s))
}

fn check_label(g: &rusqlite::Connection, lid: &str) -> ApiResult<()> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let ok = RE.get_or_init(|| regex::Regex::new(r"^[0-9a-f]{12}\n?$").expect("gültig")).is_match(lid)
        && g.query_row("SELECT 1 FROM labels WHERE id=?", [lid], |_| Ok(())).optional()?.is_some();
    if ok {
        Ok(())
    } else {
        Err(ApiError::new(404, "Liste nicht gefunden"))
    }
}

pub async fn rename_label(st: Shared, r: Req) -> ApiResult<Response> {
    let name = label_name(&r)?;
    let lid = r.p("lid");
    {
        let g = st.store.db.lock();
        check_label(&g, lid)?;
        if g.query_row("SELECT 1 FROM labels WHERE lower(name)=lower(?) AND id<>?", params![name, lid], |_| Ok(())).optional()?.is_some() {
            return Err(ApiError::new(409, "Diese Liste gibt es schon"));
        }
        g.execute("UPDATE labels SET name=? WHERE id=?", params![name, lid])?;
    }
    state_resp(&st)
}

pub async fn del_label(st: Shared, r: Req) -> ApiResult<Response> {
    let lid = r.p("lid");
    {
        let g = st.store.db.lock();
        check_label(&g, lid)?;
        g.execute("DELETE FROM labels WHERE id=?", [lid])?;
        g.execute("DELETE FROM label_chats WHERE label=?", [lid])?;
    }
    state_resp(&st)
}

#[derive(Deserialize)]
struct LabelChat {
    on: bool,
    #[serde(default)]
    title: String,
    #[serde(default)]
    network: String,
}

pub async fn label_chat(st: Shared, r: Req) -> ApiResult<Response> {
    let body: LabelChat = r.json()?;
    if body.title.chars().count() > 200 {
        return Err(too_long(&["title"], 200, &body.title));
    }
    if body.network.chars().count() > 60 {
        return Err(too_long(&["network"], 60, &body.network));
    }
    let (lid, chat_id) = (r.p("lid"), r.p("chat_id"));
    check_ids(&[chat_id])?;
    {
        let g = st.store.db.lock();
        check_label(&g, lid)?;
        if body.on {
            g.execute("INSERT OR REPLACE INTO label_chats (label, chat, title, network) VALUES (?,?,?,?)", params![lid, chat_id, body.title, body.network])?;
        } else {
            g.execute("DELETE FROM label_chats WHERE label=? AND chat=?", params![lid, chat_id])?;
        }
    }
    state_resp(&st)
}

// ---------------- Vorschläge zum Zusammenführen ----------------
// Dieselbe Person in mehreren Apps (z. B. „Luka“ in WhatsApp und „luka.m“ … bzw. „Luka Meier“ in Instagram): gleicher oder sehr ähnlicher Name,
// gleiche Art (Einzel-/Gruppenchat), verschiedene Netzwerke – pro Netzwerk höchstens ein Chat je Vorschlag. Chats, die schon zusammengeführt sind,
// und Paare, die du abgelehnt hast, kommen nicht mehr. Entscheiden tust immer du.

pub fn net_key(n: &str) -> String {
    let n = n.to_lowercase();
    NET_KEYS.iter().find(|(k, _)| n.contains(k)).map_or(n.clone(), |(_, v)| (*v).to_string())
}

/// „꧁☬Moro☬꧂“ → „moro“, „Lúka  Meier (Arbeit)“ → „luka meier“: nur Buchstaben/Ziffern, ohne Akzente, klein.
pub fn norm_name(t: &str) -> String {
    let t: String = t.chars().filter(|c| get_general_category(*c) != GeneralCategory::Format).collect();
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let t = RE.get_or_init(|| regex::Regex::new(r"\([^)]*\)|\[[^\]]*\]").expect("gültig")).replace_all(&t, " ").into_owned();
    let t: String = t.nfkd().filter(|c| canonical_combining_class(*c) == 0).collect();
    let t: String = t.to_lowercase().chars().map(|c| if c == '_' || !(py_isalnum(c) || py_isspace(c)) { ' ' } else { c }).collect();
    py_strip(&squash_ws(&t)).to_string()
}

#[derive(Clone)]
struct Cand {
    id: String,
    title: String,
    network: String,
    typ: String,
    norm: String,
}

/// Wie ähnlich sind zwei Namen? (Wert, Grund); 0 = gar nicht. Wie Python: „gar nicht“ ist die ganze Zahl `0`, sonst eine Gleitkommazahl.
pub fn score(a: &str, a_type: &str, b: &str) -> (PyNum, &'static str) {
    if a.chars().count() < 2 || b.chars().count() < 2 {
        return (PyNum::Int(0), "");
    }
    if a == b {
        return (PyNum::Float(1.0), "Gleicher Name");
    }
    if a.replace(' ', "") == b.replace(' ', "") {
        return (PyNum::Float(0.95), "Gleicher Name");
    }
    let r = difflib::ratio(a, b);
    if r >= 0.86 && a.chars().count().min(b.chars().count()) >= 4 {
        return (PyNum::Float(r * 0.9), "Ähnlicher Name");
    }
    let (ta, tb) = (py_split(a), py_split(b));
    // „Luka“ und „Luka Meier“: Vorname gleich, einer hat nur den Vornamen (nur Einzelchats – bei Gruppen zu ungenau)
    if let (Some(fa), Some(fb)) = (ta.first(), tb.first()) {
        if a_type != "group" && fa == fb && fa.chars().count() >= 3 && (ta.len() == 1 || tb.len() == 1) {
            return (PyNum::Float(0.7), "Gleicher Vorname");
        }
    }
    (PyNum::Int(0), "")
}

fn pair(a: &str, b: &str) -> (String, String) {
    if a < b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

/// chats: [{id, title, network, type}] → [{id, chats: [...], reason}] – stärkste Treffer zuerst.
pub fn suggest(chats: &[Value], grouped: &HashSet<String>, nope: &HashSet<(String, String)>) -> Vec<Value> {
    let mut items: Vec<Cand> = vec![];
    for c in chats {
        let net = net_key(c.get("network").and_then(Value::as_str).unwrap_or(""));
        let id = c.get("id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() || grouped.contains(id) || SKIP_NETS.contains(&net.as_str()) {
            continue;
        }
        let title = py_strip(c.get("title").and_then(Value::as_str).unwrap_or("")).to_string();
        let typ = c.get("type").filter(|v| truthy(v)).and_then(Value::as_str).unwrap_or("single").to_string();
        items.push(Cand { id: id.to_string(), norm: norm_name(&title), title, network: net, typ });
    }
    let mut pairs: Vec<(f64, &'static str, usize, usize)> = vec![];
    for (i, x) in items.iter().enumerate() {
        for (j, y) in items.iter().enumerate().skip(i + 1) {
            if x.network == y.network || x.typ != y.typ || nope.contains(&pair(&x.id, &y.id)) {
                continue;
            }
            let (s, why) = score(&x.norm, &x.typ, &y.norm);
            let s = s.as_f64();
            if s != 0.0 {
                pairs.push((s, why, i, j));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    struct G {
        chats: Vec<usize>,
        score: f64,
        reason: &'static str,
    }
    let mut where_: BTreeMap<usize, usize> = BTreeMap::new();
    let mut groups: Vec<G> = vec![];
    for (s, why, x, y) in pairs {
        let (gx, gy) = (where_.get(&x).copied(), where_.get(&y).copied());
        if gx.is_some() && gy.is_some() {
            continue;
        }
        if gx.is_none() && gy.is_none() {
            groups.push(G { chats: vec![x, y], score: s, reason: why });
            where_.insert(x, groups.len() - 1);
            where_.insert(y, groups.len() - 1);
            continue;
        }
        let (g, new) = match gx {
            Some(g) => (g, y),
            None => (gy.unwrap_or(0), x),
        };
        // dazu nur, wenn das Netzwerk noch fehlt und der Neue zu allen passt (und keiner davon abgelehnt ist)
        if groups[g].chats.iter().any(|m| items[*m].network == items[new].network) || groups[g].chats.len() >= 6 {
            continue;
        }
        let fits = groups[g].chats.iter().all(|m| {
            let (a, b) = (&items[*m], &items[new]);
            score(&a.norm, &a.typ, &b.norm).0.as_f64() != 0.0 && !nope.contains(&pair(&a.id, &b.id))
        });
        if fits {
            groups[g].chats.push(new);
            where_.insert(new, g);
        }
    }
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by(|a, b| {
        groups[*b].score.partial_cmp(&groups[*a].score).unwrap_or(std::cmp::Ordering::Equal).then(groups[*b].chats.len().cmp(&groups[*a].chats.len()))
    });
    order
        .into_iter()
        .take(MAX_SUGG)
        .map(|g| {
            let g = &groups[g];
            let mut ids: Vec<&str> = g.chats.iter().map(|m| items[*m].id.as_str()).collect();
            ids.sort_unstable();
            json!({"id": ids.join("|"), "reason": g.reason,
                   "chats": g.chats.iter().map(|m| { let c = &items[*m]; json!({"id": c.id, "title": c.title, "network": c.network, "type": c.typ}) }).collect::<Vec<_>>()})
        })
        .collect()
}

fn nopes(st: &Shared) -> Result<HashSet<(String, String)>, rusqlite::Error> {
    let g = st.store.db.lock();
    let mut s = g.prepare("SELECT a, b FROM merge_nope")?;
    let rows = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    rows.collect()
}

pub async fn merge_suggestions(st: Shared, _r: Req) -> ApiResult<Response> {
    let raw = rest_chats(&st).await?;
    let chats: Vec<Value> = raw
        .iter()
        .filter(|c| c.get("id").is_some_and(truthy) && !c.get("isArchived").is_some_and(truthy))
        .map(|c| {
            let id = [c.get("localChatID"), c.get("id")].into_iter().flatten().find(|v| truthy(v)).map(crate::util::py_str).unwrap_or_default();
            json!({"id": id, "title": c.get("title").filter(|v| truthy(v)).cloned().unwrap_or(json!("")),
                   "network": c.get("accountID").filter(|v| truthy(v)).or_else(|| c.get("network")).filter(|v| truthy(v)).cloned().unwrap_or(json!("")),
                   "type": c.get("type").filter(|v| truthy(v)).cloned().unwrap_or(json!("")), "at": c.get("lastActivity").filter(|v| truthy(v)).cloned().unwrap_or(json!("")),
                   "unread": c.get("unreadCount").filter(|v| truthy(v)).and_then(crate::util::py_int).unwrap_or(0)})
        })
        .collect();
    let chats = split_merged(&st, chats, false, false, None).await?; // Beeper-Sammelchats: die Chats dahinter vorschlagen, wie in der Liste
    let grouped: HashSet<String> = st.store.groups()?.values().flat_map(|g| g.iter().map(|m| m.id.clone())).collect();
    let nope = nopes(&st)?;
    Ok(json_resp(&json!({"items": suggest(&chats, &grouped, &nope)})))
}

#[derive(Deserialize)]
struct Nope {
    chats: Vec<String>,
}

pub async fn dismiss_suggestion(st: Shared, r: Req) -> ApiResult<Response> {
    let body: Nope = r.json()?;
    if body.chats.len() < 2 || body.chats.len() > 10 {
        let min = body.chats.len() < 2;
        return Err(ApiError::len_out_of_range("List", &[json!("body"), json!("chats")], if min { 2 } else { 10 }, body.chats.len(), min, &r.raw()["chats"]));
    }
    let refs: Vec<&str> = body.chats.iter().map(String::as_str).collect();
    check_ids(&refs)?;
    let mut ids: Vec<&str> = refs.clone();
    ids.sort_unstable();
    ids.dedup();
    {
        let mut g = st.store.db.lock();
        let tx = g.transaction()?;
        for (i, a) in ids.iter().enumerate() {
            for b in &ids[i + 1..] {
                let (x, y) = pair(a, b);
                tx.execute("INSERT OR IGNORE INTO merge_nope (a, b) VALUES (?, ?)", params![x, y])?;
            }
        }
        tx.commit()?;
    }
    Ok(json_resp(&json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namen_normalisieren() {
        assert_eq!(norm_name("꧁☬Moro☬꧂"), "moro");
        assert_eq!(norm_name("Lúka  Meier (Arbeit)"), "luka meier");
        assert_eq!(norm_name("a\u{200b}b_c"), "ab c");
        assert_eq!(net_key("WhatsApp.49"), "whatsapp");
        assert_eq!(net_key("twitter"), "x");
        assert_eq!(net_key("foo"), "foo");
    }

    #[test]
    fn aehnliche_namen() {
        assert_eq!(score("luka", "single", "luka"), (PyNum::Float(1.0), "Gleicher Name"));
        assert_eq!(score("luka", "single", "luka meier").1, "Gleicher Vorname");
        assert_eq!(score("luka", "group", "luka meier").0, PyNum::Int(0));
        assert_eq!(score("l", "single", "l").0, PyNum::Int(0));
    }
}
