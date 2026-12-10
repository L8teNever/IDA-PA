//! Nachrichten lesen (api.py: `/chats/{id}/messages`, gemerkte/gelöschte, Bearbeitungen, Reaktionen, gesehen, Transkripte), angepinnte
//! Nachrichten, Suche im Chat, Lesezeichen, zusammengeführte Chats als ein Verlauf.
use std::collections::{HashMap, HashSet};

use axum::response::Response;
use base64::engine::general_purpose::URL_SAFE;
use base64::Engine;
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::list::ro_of;
use super::media::fetch_media;
use super::shape::{self, gb, gs, message, upper};
use super::{check_ids, db, json_resp, now, ApiResult, Req};
use crate::beeper::Param;
use crate::error::ApiError;
use crate::hooks;
use crate::state::Shared;
use crate::util::{dumps_compact_ascii, head_chars, py_split, py_str, py_strip, truthy};

const OLDER_TTL: f64 = 600.0;
const CAPS_TTL: f64 = 3600.0;
pub const PIN_DAYS: i64 = 7; // WhatsApp lässt Pins standardmäßig 7 Tage stehen
const PIN_MAX_SHOWN: usize = 3;

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// Das Gedächtnis der Sticker-Kennungen (`_media_hash`) als Nachschlagefunktion für `message`.
pub fn hash_of(st: &Shared) -> impl Fn(&str) -> Option<String> + '_ {
    move |src| st.api.c().media_hash.get(&src.to_string()).cloned()
}

// ---------------- Fähigkeiten eines Chats (bearbeiten …) ----------------
/// Was ein Netzwerk kann, steht an jedem Chat (capabilities). 1 Stunde gemerkt.
pub async fn chat_caps(st: &Shared, chat_id: &str) -> Option<Value> {
    if chat_id.starts_with("untis:") || chat_id.starts_with("ida") {
        return None;
    }
    if let Some((t, v)) = st.api.c().caps.get(chat_id) {
        if now(st) - t < CAPS_TTL {
            return v.clone();
        }
    }
    let mut caps = None;
    let r = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(chat_id)), &[]).await.ok()?;
    if r.status == 200 {
        if let Some(d) = r.json().filter(Value::is_object) {
            let mut d2 = d.clone();
            if !d.get("localChatID").is_some_and(truthy) {
                d2["localChatID"] = json!(chat_id);
            }
            super::list::note_ro(st, &[d2]);
            if d.get("capabilities").is_some_and(Value::is_object) {
                caps = d.get("capabilities").cloned();
            }
        }
    }
    let mut c = st.api.c();
    if c.caps.len() > 2000 {
        c.caps.clear();
    }
    c.caps.insert(chat_id.to_string(), (now(st), caps.clone()));
    caps
}

/// Eigene bearbeitete Nachrichten in Netzwerken ohne Bearbeiten: edit_failed – die anderen sehen noch die alte Fassung.
pub async fn mark_failed_edits(st: &Shared, chat_id: &str, items: &mut [Value]) {
    let mine_edited = |m: &Value| gb(m, "mine") && gb(m, "edited") && !gb(m, "deleted");
    if !items.iter().any(mine_edited) {
        return;
    }
    if shape::caps_edit(chat_caps(st, chat_id).await.as_ref()) == Some(false) {
        for m in items.iter_mut().filter(|m| mine_edited(m)) {
            m["edit_failed"] = json!(true);
        }
    }
}

// ---------------- Nachrichten holen ----------------
/// Erst die REST-API von Beeper (JSON, ~100 ms), sonst über MCP (gleiche Daten, langsamer).
pub async fn fetch_messages(st: &Shared, chat_id: &str, cursor: &str, direction: &str, with_snaps: bool) -> ApiResult<Value> {
    let mut params: Vec<(&str, Param)> = vec![];
    if !cursor.is_empty() {
        params = vec![("cursor", cursor.into()), ("direction", direction.into())];
    }
    let mut d: Option<Value> = None;
    if let Ok(r) = st.api.rest.get(&format!("/v1/chats/{}/messages", crate::util::quote(chat_id)), &params).await {
        if r.status == 200 {
            if let Some(x) = r.json().filter(|x| x.is_object() && x.get("items").is_some()) {
                d = Some(x);
            }
        }
    }
    let mut d = match d {
        Some(d) => d,
        None => {
            let mut args = json!({"chatID": chat_id});
            if !cursor.is_empty() {
                args["cursor"] = json!(cursor);
                args["direction"] = json!(direction);
            }
            let text = st.api.beeper.text("list_messages", args).await?;
            serde_json::from_str(&text).map_err(|_| ApiError::new(502, "Beeper: unerwartete Antwort"))?
        }
    };
    if with_snaps {
        if let Some(items) = d.get_mut("items").and_then(Value::as_array_mut) {
            // Snaps zum einmal Ansehen: Beeper liefert sie ohne Anhang – Bild aus Beepers Datenbank (BEEPER_SSH, Phase 4)
            hooks::snapdb_fill(st, items).await;
            // WhatsApp-Einmalmedien: vom Dienst `whatsapp` sofort gesichert, hier als normale Bilder/Videos/Sprachnachrichten
            hooks::whatsapp_viewonce(st, chat_id, items).await;
        }
    }
    Ok(d)
}

/// Snapchat: geöffnet-Marken, Umfragen (beides aus Beepers Datenbank, Phase 4). WhatsApp: „gelesen“ aus „schreibt …“.
pub async fn add_receipts(st: &Shared, chat_id: &str, mut d: Value) -> Value {
    if let Some(items) = d.get_mut("items").and_then(Value::as_array_mut) {
        if items.iter().any(|m| m.is_object() && gb(m, "isSender") && gs(m, "accountID").contains("snapchat")) {
            hooks::snapdb_receipts(st, chat_id, items).await;
        }
        hooks::whatsapp_receipts(st, chat_id, items).await;
        let poll_ids: Vec<String> = items
            .iter()
            .filter(|m| m.is_object() && shape::is_poll(m) && !gb(m, "isDeleted"))
            .map(|m| m.get("id").map_or_else(|| "None".into(), py_str))
            .collect();
        if !poll_ids.is_empty() {
            // Antworten und Stimmen stehen nur in Beepers Datenbank (snapdb.polls): ohne die gibt es nichts anzuhängen
            let got: HashMap<String, Value> = hooks::snapdb_polls(st, &poll_ids).await.into_iter().collect();
            if !got.is_empty() {
                let people = super::media::chat_info(st, chat_id).await.ok().and_then(|i| i.get("people").cloned()).unwrap_or(json!({}));
                for m in items.iter_mut().filter(|m| m.is_object() && shape::is_poll(m) && !gb(m, "isDeleted")) {
                    if let Some(p) = got.get(&m.get("id").map_or_else(|| "None".into(), py_str)) {
                        m["_poll"] = hooks::snapdb_shape_poll(p, &people);
                    }
                }
            }
        }
    }
    d
}

/// Eine Seite Beeper-Nachrichten für die Oberfläche.
pub async fn shape_messages(st: &Shared, d: &Value, chat_id: &str) -> ApiResult<Value> {
    let raw: Vec<&Value> = d.get("items").and_then(Value::as_array).map(|a| a.iter().filter(|m| upper(m, "type") != "REACTION").collect()).unwrap_or_default();
    let me: HashSet<String> = raw.iter().filter(|m| gb(m, "isSender") && gb(m, "senderID")).map(|m| py_str(&m["senderID"])).collect();
    let names: HashMap<String, String> = raw
        .iter()
        .filter(|m| gb(m, "senderID") && gb(m, "senderName") && !gb(m, "isSender"))
        .map(|m| (py_str(&m["senderID"]), py_str(&m["senderName"])))
        .collect();
    let hash = hash_of(st);
    let mut items: Vec<Value> = raw.iter().map(|m| message(m, &me, &names, &hash)).collect::<Result<_, _>>()?;
    items.reverse(); // Beeper liefert neueste zuerst; die Seite will alt → neu
    {
        // Sprachnachrichten: gespeicherten Text einsetzen, Beepers eigenen sichern (stt.py)
        let store = st.store.clone();
        let mut tmp = std::mem::take(&mut items);
        let (res, back) = tokio::task::spawn_blocking(move || (store.sync_transcripts(&mut tmp), tmp)).await.unwrap_or_else(|_| (Ok(()), vec![]));
        items = back;
        if let Err(e) = res {
            tracing::warn!(target: "ida.chats", "Umwandlungen nicht lesbar: {e}");
            // der Merkzettel darf das Laden nie verhindern
        }
    }
    if !chat_id.is_empty() {
        items = keep_deleted(st, chat_id, items).await;
        {
            let store = st.store.clone();
            let cid = chat_id.to_string();
            let mut tmp = std::mem::take(&mut items);
            let (res, back) = tokio::task::spawn_blocking(move || (store.mark_agent_sent(&cid, &mut tmp), tmp)).await.unwrap_or_else(|_| (Ok(()), vec![]));
            items = back;
            if let Err(e) = res {
                tracing::warn!(target: "ida.chats", "Agent-Markierung nicht lesbar: {e}");
                // darf das Laden nie verhindern
            }
        }
        let (c2, it2) = (chat_id.to_string(), items.clone());
        db(st, move |s| hooks::stats_record_messages(s, &c2, &it2)).await; // Sicherung (keep), Statistik in Phase 4
        crate::stt::after_messages(st, chat_id, &mut items).await;
    }
    Ok(
        json!({"items": items, "more": gb(d, "hasMore"), "oldest": d.get("oldestCursor").cloned().unwrap_or(Value::Null), "newest": d.get("newestCursor").cloned().unwrap_or(Value::Null)}),
    )
}

/// Merkt sich alle Nachrichten; bei gelöschten hängt es an, was vorher drinstand („was“), bei bearbeiteten die früheren Fassungen („prev“).
/// Für mich Gelöschtes fällt raus.
pub async fn keep_deleted(st: &Shared, chat_id: &str, mut items: Vec<Value>) -> Vec<Value> {
    let ids: Vec<String> = items.iter().filter(|m| gb(m, "id")).map(|m| py_str(&m["id"])).collect();
    let edited_ids: Vec<String> = items.iter().filter(|m| gb(m, "id") && gb(m, "edited")).map(|m| py_str(&m["id"])).collect();
    let live: Vec<Value> = items.iter().filter(|m| !gb(m, "deleted")).cloned().collect();
    let cid = chat_id.to_string();
    let got = db(st, move |s| -> Result<_, crate::store::StoreError> {
        let known = s.recall(&cid, &ids)?;
        s.remember(&cid, &live)?;
        let past = s.history(&cid, &edited_ids)?;
        Ok((known, past))
    })
    .await;
    let Ok((known, past)) = got else { return items }; // der Merkzettel darf das Laden nie verhindern
    keep_snaps(st, &items);
    let mut out = vec![];
    for mut m in std::mem::take(&mut items) {
        let key = m.get("id").map_or_else(|| "None".into(), py_str);
        let k = known.get(&key);
        if k.is_some_and(|k| k.hidden) {
            continue;
        }
        let deleted = gb(&m, "deleted");
        if let Some(p) = past.get(&key).filter(|p| !p.is_empty()) {
            if !deleted {
                m["prev"] = json!(p); // frühere Fassungen einer bearbeiteten Nachricht, älteste zuerst
            }
        }
        if !deleted && !gb(&m, "files") && !gb(&m, "text") {
            if let Some(k) = k.filter(|k| truthy(&k.files)) {
                if all_saved(st, &k.files) {
                    m["files"] = k.files.clone(); // Snap: Beeper hat die Datei inzwischen entfernt – gesichert ist sie noch (keep_snaps)
                }
            }
        }
        if deleted {
            let (text, files) = match k.filter(|k| !k.text.is_empty() || truthy(&k.files)) {
                Some(k) => (json!(k.text), k.files.clone()),
                None => (m["text"].clone(), m["files"].clone()),
            };
            m["was"] = if truthy(&text) || truthy(&files) { json!({"text": text, "files": files}) } else { Value::Null };
            m["text"] = json!("");
            m["files"] = json!([]);
        }
        out.push(m);
    }
    // Snaps: merken, Frist/gespeichert an die Nachricht (snapkeep.rs)
    let cid = chat_id.to_string();
    db(st, move |s| {
        crate::snapkeep::annotate(s, &cid, &mut out);
        out
    })
    .await
}

fn all_saved(st: &Shared, files: &Value) -> bool {
    let Some(a) = files.as_array() else { return false };
    a.iter().all(|f| f.get("src").is_some_and(truthy) && st.store.has_file(&py_str(&f["src"])).unwrap_or(false))
}

/// Snaps von anderen mit Datei (SNAP-…, nur nach dem Öffnen in Beeper Desktop vorhanden): im Hintergrund sichern (store.save_file).
fn keep_snaps(st: &Shared, items: &[Value]) {
    static SNAP_FILE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = SNAP_FILE.get_or_init(|| regex::Regex::new(r"(?i)^SNAP-").expect("gültig"));
    for m in items {
        if gb(m, "mine") || gb(m, "deleted") {
            continue;
        }
        for f in m.get("files").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
            let src = gs(f, "src").to_string();
            let kind = gs(f, "kind");
            if (kind == "image" || kind == "video") && re.is_match(gs(f, "name")) && !src.is_empty() {
                if st.api.c().snap_saving.contains(&src) {
                    continue;
                }
                match st.store.has_file(&src) {
                    Ok(false) => {}
                    _ => continue,
                }
                if st.store.snap_gone(&src).unwrap_or(true) {
                    continue; // nach 30 Tagen aufgeräumt: nicht wieder herunterladen
                }
                st.api.c().snap_saving.insert(src.clone());
                let (st2, mime) = (st.clone(), gs(f, "mime").to_string());
                tokio::spawn(async move { save_snap(st2, src, mime).await });
            }
        }
    }
}

/// Snap im Hintergrund sichern („Snap speichern“, wenn er noch nicht gesichert ist).
pub fn save_snap_bg(st: &Shared, src: String, mime: String) {
    if !st.api.c().snap_saving.insert(src.clone()) {
        return;
    }
    tokio::spawn(save_snap(st.clone(), src, mime));
}

async fn save_snap(st: Shared, src: String, mime: String) {
    let res = async {
        let (data, ct) = fetch_media(&st, &src, &mime).await?;
        let (s2, src2) = (st.clone(), src.clone());
        let n = data.len();
        db(&s2, move |s| s.save_file(&src2, &data, &ct)).await.map_err(ApiError::from)?;
        Ok::<usize, ApiError>(n)
    }
    .await;
    match res {
        Ok(n) => tracing::info!(target: "ida.chats", "Snap gesichert ({n} Bytes)"),
        Err(e) => tracing::info!(target: "ida.chats", "Snap sichern ging nicht: {}", e.detail), // nächster Versuch beim nächsten Laden
    }
    st.api.c().snap_saving.remove(&src);
}

// ---------------- Zusammengeführte Chats: ein Verlauf ----------------
pub fn group_members(st: &Shared, chat_id: &str) -> Vec<String> {
    match st.store.groups() {
        Ok(g) => g.get(chat_id).map(|m| m.iter().map(|c| c.id.clone()).collect()).unwrap_or_default(),
        Err(_) => vec![],
    }
}

pub fn enc(d: &Map<String, Value>) -> String {
    URL_SAFE.encode(dumps_compact_ascii(&Value::Object(d.clone())))
}

pub fn dec(c: &str) -> Map<String, Value> {
    let Ok(raw) = URL_SAFE.decode(c.as_bytes()) else { return Map::new() };
    match serde_json::from_slice::<Value>(&raw) {
        Ok(Value::Object(o)) => o.into_iter().map(|(k, v)| (k, json!(py_str(&v)))).collect(),
        _ => Map::new(),
    }
}

/// Eine Seite (der Form von `shape_messages`) mit Chat-Teil der Zusammenführung.
/// `Err` nur, wo Python nicht `HTTPException` wirft (dann scheitert die ganze Anfrage, wie dort).
async fn page_of(st: &Shared, c: &str, cursor: &str, first: bool) -> ApiResult<Option<Value>> {
    if let Some(key) = c.strip_prefix("untis:") {
        return match crate::untis::messages_page(st, key, head_chars(cursor, 300)).await {
            Ok(p) => Ok(Some(p)),
            Err(e) if !e.detail.is_null() => Ok(None), // HTTPException: „keine Seite“
            Err(e) => Err(e),
        };
    }
    let Ok(d) = fetch_messages(st, c, cursor, "before", true).await else { return Ok(None) };
    let d = add_receipts(st, c, d).await;
    let mut p = shape_messages(st, &d, c).await?;
    let mut its = arr(&p, "items");
    mark_failed_edits(st, c, &mut its).await;
    p["items"] = Value::Array(its);
    Ok(Some(hooks::igstories_inject(st, c, p, first)))
}

/// Alle Chats der Gruppe als ein Verlauf. Jede Nachricht trägt ihren Chat ("chat") und die echte ID ("mid"); "id" ist chat~id, weil IDs nur
/// pro Chat eindeutig sind. Der Cursor merkt sich pro Chat, wie weit zurück geladen ist.
pub async fn group_messages(st: &Shared, members: &[String], cursor: &str) -> ApiResult<Value> {
    let cur: Map<String, Value> =
        if cursor.is_empty() { members.iter().map(|c| (c.clone(), json!(""))).collect() } else { dec(&cursor.chars().take(8000).collect::<String>()) };
    let todo: Vec<&String> = members.iter().filter(|c| cur.contains_key(*c)).collect();
    let mut pages: Vec<(String, Option<Value>)> = join_all(todo.iter().map(|c| async {
        let c = (*c).clone();
        let cu: String = py_str(&cur[&c]).chars().take(300).collect();
        let first = py_str(&cur[&c]).is_empty();
        page_of(st, &c, &cu, first).await.map(|p| (c, p))
    }))
    .await
    .into_iter()
    .collect::<ApiResult<_>>()?;
    if !pages.is_empty() && pages.iter().all(|(_, p)| p.is_none()) {
        return Err(ApiError::new(502, "Beeper: Chats nicht lesbar"));
    }
    // Lücken vermeiden: Jede App liefert ihre neueste Seite. Hat eine App noch ältere Seiten, reicht ihr Verlauf erst bis zu ihrer ältesten
    // geladenen Nachricht (Grenze). Ältere Nachrichten anderer Apps stünden sonst über dieser Lücke – es sähe so aus, als fehlten Nachrichten.
    // Solche älteren Nachrichten kommen erst beim Weiterblättern: der Cursor der App setzt bei ihrer ältesten gezeigten Nachricht an.
    let at_of = |m: &Value| m.get("at").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
    let edge = pages
        .iter()
        .filter_map(|(_, p)| p.as_ref())
        .filter(|p| gb(p, "more") && gb(p, "oldest") && !arr(p, "items").is_empty())
        .map(|p| arr(p, "items").iter().map(at_of).min().unwrap_or_default())
        .max()
        .unwrap_or_default();
    if !edge.is_empty() {
        for (c, p) in pages.iter_mut() {
            let Some(p) = p else { continue };
            let its = arr(p, "items");
            if its.is_empty() {
                continue;
            }
            // Eingemischte Instagram-Storys haben keinen Cursor (sk). Liegen sie zeitlich bei den abgeschnittenen Nachrichten, kommen sie mit deren
            // Seite wieder (inject nimmt deren Zeitraum) – blieben sie hier, stünden sie ganz oben, und alles Weitergeblätterte landete darunter.
            let cut = its.iter().filter(|m| gb(m, "sk") && at_of(m) < edge).map(at_of).max().unwrap_or_default();
            let keep: Vec<Value> = its
                .iter()
                .filter(|m| {
                    at_of(m) >= edge || (!gb(m, "sk") && (!m.get("id").map_or("".into(), py_str).starts_with("igs:") || (!cut.is_empty() && at_of(m) > cut)))
                })
                .cloned()
                .collect();
            if keep.len() == its.len() {
                continue;
            }
            let ks: Vec<String> = keep.iter().filter(|m| gb(m, "sk")).map(|m| py_str(&m["sk"])).collect();
            p["more"] = json!(true);
            p["oldest"] = match ks.iter().min_by_key(|k| (k.chars().count(), (*k).clone())) {
                Some(k) => json!(k),
                None => cur.get(c.as_str()).cloned().unwrap_or(json!("")),
            };
            p["items"] = Value::Array(keep);
        }
    }
    let mut items: Vec<Value> = vec![];
    let mut nxt = Map::new();
    for (c, p) in &pages {
        let Some(p) = p else { continue };
        for mut m in arr(p, "items") {
            let mid = m.get("id").cloned().unwrap_or(Value::Null);
            m["chat"] = json!(c);
            m["id"] = json!(format!("{c}~{}", py_str(&mid)));
            m["mid"] = mid;
            if gb(&m, "reply_to") {
                m["reply_to"] = json!(format!("{c}~{}", py_str(&m["reply_to"])));
            }
            items.push(m);
        }
        let oldest = p.get("oldest").cloned().unwrap_or(Value::Null);
        if gb(p, "more") && (truthy(&oldest) || oldest == json!("")) {
            nxt.insert(c.clone(), if truthy(&oldest) { oldest } else { json!("") });
        }
    }
    items.sort_by_key(at_of);
    // Bearbeiten je Chat (zusammengeführt kann ein Teil z. B. Snapchat sein, das gar nicht bearbeiten kann); chat_caps ist 1 h gemerkt
    let with_page: Vec<&String> = pages.iter().filter(|(_, p)| p.is_some()).map(|(c, _)| c).collect();
    let caps = join_all(with_page.iter().map(|c| chat_caps(st, c))).await;
    let mut edit_by = Map::new();
    for (c, cp) in with_page.iter().zip(caps) {
        if let Some(r) = shape::edit_rule(cp.as_ref()) {
            edit_by.insert((*c).clone(), r);
        }
    }
    Ok(
        json!({"items": items, "more": !nxt.is_empty(), "oldest": if nxt.is_empty() { Value::Null } else { json!(enc(&nxt)) }, "newest": Value::Null, "edit_by": edit_by}),
    )
}

pub async fn messages(st: Shared, r: Req) -> ApiResult<Response> {
    let chat_id = r.p("chat_id").to_string();
    let cursor = r.qs("cursor");
    let direction = r.q("direction").unwrap_or("before").to_string();
    let members = group_members(&st, &chat_id);
    if !members.is_empty() {
        return Ok(json_resp(&group_messages(&st, &members, if direction == "before" { &cursor } else { "" }).await?));
    }
    let direction = if direction == "after" { "after" } else { "before" };
    let cur300: String = cursor.chars().take(300).collect();
    let key = (!cursor.is_empty() && direction == "before").then(|| (chat_id.clone(), cur300.clone()));
    if let Some(k) = &key {
        let hit = st.api.c().older.get(k).filter(|h| now(&st) - h.0 < OLDER_TTL).map(|h| h.1.clone());
        if let Some(h) = hit {
            return Ok(json_resp(&hooks::igstories_inject(&st, &chat_id, h, false)));
            // ältere Seiten ändern sich kaum: "Ältere laden" kommt dann sofort
        }
    }
    let d = add_receipts(&st, &chat_id, fetch_messages(&st, &chat_id, &cur300, direction, true).await?).await;
    let mut out = shape_messages(&st, &d, &chat_id).await?;
    let mut its = arr(&out, "items");
    mark_failed_edits(&st, &chat_id, &mut its).await;
    let caps = chat_caps(&st, &chat_id).await;
    out["can_edit"] = json!(shape::caps_edit(caps.as_ref()) != Some(false)); // die Seite bietet „Bearbeiten“ nur an, wo das Netzwerk es kann
    out["edit"] = shape::edit_rule(caps.as_ref()).unwrap_or(Value::Null); // … und nur, solange Zeit und Anzahl es noch erlauben
    let k = ro_of(&st, &chat_id);
    if !k.is_empty() {
        // chat_caps hat den Chat gerade (oder vor < 1 h) gelesen
        out["read_only"] = json!(true);
        if k == "c" {
            // Kanal: Absender ist der Bridge-Bot – stattdessen der Kanal selbst
            out["channel"] = json!(true);
            let name = st.api.c().ro_title.get(&chat_id).cloned().unwrap_or_default();
            for m in its.iter_mut() {
                if !gb(m, "mine") && !gb(m, "sys") {
                    m["sender"] = json!(name);
                }
            }
        }
    }
    out["items"] = Value::Array(its);
    if let Some(k) = key {
        let mut c = st.api.c();
        if c.older.len() > 400 {
            c.older.clear();
        }
        c.older.insert(k, (now(&st), out.clone()));
    }
    let first = cursor.is_empty() && direction == "before";
    Ok(json_resp(&hooks::igstories_inject(&st, &chat_id, out, first)))
}

// ---------------- Angepinnte Nachrichten ----------------
pub async fn message_pins(st: Shared, r: Req) -> ApiResult<Response> {
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let members = group_members(&st, &chat_id);
    let after = chrono::DateTime::from_timestamp_millis((now(&st) * 1000.0) as i64).unwrap_or_default() - chrono::Duration::days(PIN_DAYS);
    let after = after.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let grouped = !members.is_empty();
    let chats: Vec<String> = if grouped { members } else { vec![chat_id.clone()] };
    let st2 = &st;
    let after = &after;
    let parts = join_all(chats.iter().map(|c| async move {
        if c.starts_with("untis:") || c == "ida" {
            return Ok(vec![]);
        }
        let params: Vec<(&str, Param)> = vec![
            ("query", "pinned".into()),
            ("chatIDs", Param::List(vec![c.clone()])),
            ("dateAfter", after.as_str().into()),
            ("limit", Param::N(20)),
            ("excludeLowPriority", "false".into()),
        ];
        let hits: Vec<Value> = match st2.api.rest.get("/v1/messages/search", &params).await {
            Ok(r) if r.status == 200 => match r.json() {
                Some(j) => arr(&j, "items"),
                None => return Ok(vec![]),
            },
            Ok(_) => vec![],
            Err(_) => return Ok(vec![]),
        };
        let mut notes: Vec<&Value> = hits
            .iter()
            .filter(|m| {
                m.is_object()
                    && upper(m, "type") == "NOTICE"
                    && regex::Regex::new(r"(?i)^pinned a message\.?$").is_ok_and(|re| re.is_match(py_strip(gs(m, "text"))))
                    && super::valid_id(&m.get("linkedMessageID").filter(|v| truthy(v)).map(py_str).unwrap_or_default())
            })
            .collect();
        notes.sort_by(|a, b| gs(b, "timestamp").cmp(gs(a, "timestamp")));
        let (mut out, mut done): (Vec<Value>, HashSet<String>) = (vec![], HashSet::new());
        for n in notes {
            let lid = py_str(&n["linkedMessageID"]);
            if !done.insert(lid.clone()) {
                continue;
            }
            let raw = match st2.api.rest.get(&format!("/v1/chats/{}/messages/{}", crate::util::quote(c), crate::util::quote(&lid)), &[]).await {
                Ok(r) if r.status == 200 => r.json(),
                _ => None,
            };
            let Some(raw) = raw.filter(|r| r.is_object() && !gb(r, "isDeleted")) else { continue };
            let me: HashSet<String> = if gb(&raw, "isSender") && gb(&raw, "senderID") { [py_str(&raw["senderID"])].into() } else { HashSet::new() };
            let hash = hash_of(st2);
            let mut x = message(&raw, &me, &HashMap::new(), &hash)?;
            if grouped {
                let mid = x["id"].clone();
                x["chat"] = json!(c);
                x["id"] = json!(format!("{c}~{}", py_str(&mid)));
                x["mid"] = mid;
            }
            x["pinned_at"] = n.get("timestamp").cloned().unwrap_or(Value::Null);
            x["pinned_by"] = n.get("senderName").filter(|v| truthy(v)).cloned().unwrap_or(json!(""));
            out.push(x);
            if out.len() >= PIN_MAX_SHOWN {
                break;
            }
        }
        Ok(out)
    }))
    .await
    .into_iter()
    .collect::<ApiResult<Vec<_>>>()?;
    let mut items: Vec<Value> = parts.into_iter().flatten().collect();
    items.sort_by(|a, b| gs(b, "pinned_at").cmp(gs(a, "pinned_at")));
    items.truncate(PIN_MAX_SHOWN);
    Ok(json_resp(&json!({"items": items, "days": PIN_DAYS})))
}

// ---------------- Suche im Chat ----------------
const MEDIA_KINDS: [&str; 4] = ["image", "video", "link", "file"];

fn iso_ok(v: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})\n?$").expect("gültig")).is_match(v)
}

/// Nachrichten eines Chats suchen. media: image/video/link/file (Komma), start/end: ISO-Zeit (z. B. ein Tag), only: ein Chat der
/// Zusammenführung. Pro Chat höchstens 20 je Seite; cursor gilt pro Chat (bei Zusammenführung zusammen kodiert). bm=1: nur gemerkte.
pub async fn search_chat(st: Shared, r: Req) -> ApiResult<Response> {
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    let (q, media, start, end, only, cursor, bm) = (r.qs("q"), r.qs("media"), r.qs("start"), r.qs("end"), r.qs("only"), r.qs("cursor"), r.qs("bm"));
    let mut ids = group_members(&st, &chat_id);
    if ids.is_empty() {
        ids = vec![chat_id.clone()];
    }
    if !only.is_empty() {
        if !ids.contains(&only) {
            return Err(ApiError::new(400, "Chat gehört nicht dazu"));
        }
        ids = vec![only];
    }
    let kinds: Vec<String> = media.split(',').filter(|k| MEDIA_KINDS.contains(k)).map(String::from).collect();
    for v in [&start, &end] {
        if !v.is_empty() && !iso_ok(v) {
            return Err(ApiError::new(400, "Ungültiges Datum"));
        }
    }
    if bm == "1" || bm == "true" {
        return Ok(json_resp(&json!({"items": bookmark_hits(&st, &ids, &q, &kinds, &start, &end, false), "next": ""})));
    }
    let qs = py_strip(&q).to_string();
    let mut base: Vec<(&str, Param)> = vec![("limit", Param::N(20)), ("excludeLowPriority", "false".into())];
    if !qs.is_empty() {
        base.push(("query", head_chars(&qs, 100).into()));
    }
    if !kinds.is_empty() {
        base.push(("mediaTypes", Param::List(kinds.clone())));
    }
    for (k, v) in [("dateAfter", &start), ("dateBefore", &end)] {
        if !v.is_empty() {
            base.push((k, v.as_str().into()));
        }
    }
    if qs.is_empty() && kinds.is_empty() && start.is_empty() && end.is_empty() {
        return Ok(json_resp(&json!({"items": [], "next": ""})));
    }
    let curs = if cursor.is_empty() { Map::new() } else { dec(&cursor) };
    let todo: Vec<&String> = ids.iter().filter(|c| cursor.is_empty() || curs.get(*c).is_some_and(truthy)).collect();
    let (st2, base2, curs2) = (&st, &base, &curs);
    let (kinds2, start2, end2, qs2) = (&kinds, &start, &end, &qs);
    let got: Vec<ApiResult<(String, Value)>> = join_all(todo.iter().map(|c| async move {
        let c = (*c).clone();
        if let Some(key) = c.strip_prefix("kept:") {
            // gesicherter Chat: in der Sicherung suchen
            let (k, q, kinds, start, end) = (key.to_string(), qs2.to_string(), kinds2.clone(), start2.to_string(), end2.to_string());
            let hits = db(st2, move |s| crate::keep::search(s, &k, &q, &kinds, &start, &end, 40)).await?;
            return Ok((c.clone(), json!({"_untis_items": hits})));
        }
        if c.starts_with("untis:") {
            return Ok((c.clone(), json!({"_untis_items": crate::untis::search(st2, &c, qs2, kinds2, start2, end2).await?})));
        }
        let mut params: Vec<(&str, Param)> = base2.clone();
        params.push(("chatIDs", Param::List(vec![c.clone()])));
        if let Some(cu) = curs2.get(&c).filter(|v| truthy(v)) {
            params.push(("cursor", head_chars(&py_str(cu), 300).into()));
            params.push(("direction", "before".into()));
        }
        let r = st2.api.rest.get("/v1/messages/search", &params).await?;
        if r.status != 200 {
            return Err(ApiError::new(502, "Beeper: Suche ging nicht"));
        }
        Ok((c, r.json().unwrap_or(Value::Null)))
    }))
    .await;
    let (mut items, mut nxt) = (vec![], Map::new());
    let hash = hash_of(&st);
    for g in got {
        let (c, d) = g?;
        if d.get("_untis_items").is_some() {
            items.extend(arr(&d, "_untis_items"));
            continue;
        }
        let raw: Vec<Value> = arr(&d, "items").into_iter().filter(|m| m.is_object() && upper(m, "type") != "REACTION").collect();
        let me: HashSet<String> = raw.iter().filter(|m| gb(m, "isSender") && gb(m, "senderID")).map(|m| py_str(&m["senderID"])).collect();
        for m in &raw {
            let mut x = message(m, &me, &HashMap::new(), &hash)?;
            x["chat"] = json!(c);
            items.push(x);
        }
        if gb(&d, "hasMore") && gb(&d, "oldestCursor") {
            nxt.insert(c, d["oldestCursor"].clone());
        }
    }
    items.sort_by(|a, b| gs(b, "at").cmp(gs(a, "at"))); // neueste zuerst
    if !qs.is_empty() && cursor.is_empty() {
        // gemerkte, die nur über ihre Notiz passen, vorne dazu (nur auf der ersten Seite)
        let have: HashSet<(String, String)> =
            items.iter().map(|x| (py_str(x.get("chat").unwrap_or(&Value::Null)), py_str(x.get("id").unwrap_or(&Value::Null)))).collect();
        let mut extra: Vec<Value> =
            bookmark_hits(&st, &ids, &q, &kinds, &start, &end, true).into_iter().filter(|x| !have.contains(&(py_str(&x["chat"]), py_str(&x["id"])))).collect();
        extra.extend(items);
        items = extra;
    }
    Ok(json_resp(&json!({"items": items, "next": if nxt.is_empty() { String::new() } else { enc(&nxt) }})))
}

// ---------------- Lesezeichen ----------------
fn kind_ok(m: &Value, kinds: &[String]) -> bool {
    let fs = arr(m, "files");
    let has = |k: &str| kinds.iter().any(|x| x == k);
    kinds.is_empty()
        || (has("image") && fs.iter().any(|f| gs(f, "kind") == "image"))
        || (has("video") && fs.iter().any(|f| gs(f, "kind") == "video"))
        || (has("file") && fs.iter().any(|f| !matches!(gs(f, "kind"), "image" | "video")))
        || (has("link") && (gb(m, "links") || gs(m, "text").contains("http")))
}

/// Gemerkte Nachrichten dieser Chats als Suchtreffer (wie /search: id = echte ID, chat daneben), mit `bookmark` (Notiz). Jedes Wort des
/// Suchbegriffs muss in Text, Dateiname oder Notiz vorkommen; `notes_only`: mindestens eins nur in der Notiz.
pub fn bookmark_hits(st: &Shared, ids: &[String], q: &str, kinds: &[String], start: &str, end: &str, notes_only: bool) -> Vec<Value> {
    let lower = q.to_lowercase();
    let words: Vec<&str> = py_split(&lower).into_iter().take(10).collect();
    let mut out = vec![];
    for b in st.store.bookmarks(Some(ids), true).unwrap_or_default() {
        let mut m = b.get("msg").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
        if !m.is_object() {
            continue;
        }
        if m.get("files").is_none() {
            m["files"] = json!([]);
        }
        if m.get("reactions").is_none() {
            m["reactions"] = json!([]);
        }
        let at = if gb(&m, "at") { m["at"].clone() } else { b["at"].clone() };
        m["chat"] = b["chat"].clone();
        m["id"] = b["id"].clone();
        m["at"] = at.clone();
        m["bookmark"] = json!({"note": b["note"], "saved": b["saved"]});
        if let Some(o) = m.as_object_mut() {
            o.remove("mid");
        }
        let note = py_str(&b["note"]).to_lowercase();
        let mut parts = vec![m.get("text").filter(|v| truthy(v)).map(py_str).unwrap_or_default()];
        parts.extend(arr(&m, "files").iter().filter(|f| f.is_object()).map(|f| f.get("name").filter(|v| truthy(v)).map(py_str).unwrap_or_default()));
        let body = parts.join(" ").to_lowercase();
        if !words.is_empty() && !words.iter().all(|w| body.contains(w) || note.contains(w)) {
            continue;
        }
        if notes_only && !words.iter().any(|w| note.contains(w) && !body.contains(w)) {
            continue;
        }
        let at_s = if truthy(&at) { py_str(&at) } else { String::new() };
        if !kind_ok(&m, kinds) || (!start.is_empty() && at_s.as_str() < start) || (!end.is_empty() && at_s.as_str() > end) {
            continue;
        }
        out.push(m);
    }
    out
}

pub async fn bookmark_list(st: Shared, _r: Req) -> ApiResult<Response> {
    let items = db(&st, |s| s.bookmarks(None, false)).await?;
    Ok(json_resp(&json!({"items": items})))
}

pub async fn chat_bookmarks(st: Shared, r: Req) -> ApiResult<Response> {
    check_ids(&[r.p("chat_id")])?;
    let mut ids = group_members(&st, r.p("chat_id"));
    if ids.is_empty() {
        ids = vec![r.p("chat_id").to_string()];
    }
    Ok(json_resp(&json!({"items": bookmark_hits(&st, &ids, "", &[], "", "", false)})))
}

#[derive(Deserialize)]
struct Bookmark {
    #[serde(default)]
    msg: Option<Value>,
    #[serde(default)]
    note: Option<String>,
}

pub async fn bookmark_save(st: Shared, r: Req) -> ApiResult<Response> {
    let body: Bookmark = r.json()?;
    if let Some(m) = &body.msg {
        if !m.is_object() {
            return Err(ApiError::not_dict(&[json!("body"), json!("msg")], m));
        }
    }
    if let Some(n) = &body.note {
        if n.chars().count() > crate::store::MAX_NOTE {
            return Err(ApiError::str_too_long(&[json!("body"), json!("note")], crate::store::MAX_NOTE, &json!(n)));
        }
    }
    check_ids(&[r.p("chat_id"), r.p("msg_id")])?;
    if body.msg.is_none() && body.note.is_none() {
        return Err(ApiError::new(400, "Nichts zu speichern"));
    }
    let msg = body.msg.map(|m| {
        Value::Object(
            m.as_object()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|(k, _)| !["pending", "pendingFile", "progress", "bookmark"].contains(&k.as_str()))
                .collect(),
        )
    });
    let (c, m, note) = (r.p("chat_id").to_string(), r.p("msg_id").to_string(), body.note);
    let out = db(&st, move |s| s.save_bookmark(&c, &m, msg.as_ref(), note.as_deref())).await?;
    Ok(json_resp(&out))
}

pub async fn bookmark_delete(st: Shared, r: Req) -> ApiResult<Response> {
    check_ids(&[r.p("chat_id"), r.p("msg_id")])?;
    let (c, m) = (r.p("chat_id").to_string(), r.p("msg_id").to_string());
    db(&st, move |s| s.del_bookmark(&c, &m)).await?;
    Ok(json_resp(&json!({"ok": true})))
}
