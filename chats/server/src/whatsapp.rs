//! WhatsApp-Status und Online-Status (Umbau von `chats/app/whatsapp.py`, docs/WHATSAPP.md): Der Dienst „whatsapp“ (`WHATSAPP_URL`)
//! hängt als verknüpftes Gerät an deinem WhatsApp und liefert die Status deiner Kontakte und wer gerade online ist. Hier wird das
//! den Chats zugeordnet:
//!
//! - Ring ums Profilbild (Chatliste und Kopf), solange jemand einen Status hat – grün = neu, grau = alles gesehen. „Gesehen“ merkt
//!   sich nur IDA Chats; WhatsApp und die Person erfahren davon nichts.
//! - „online“ bzw. „zuletzt online …“ neben dem Namen, „angekommen“ (Zustellbestätigung) neben der Uhrzeit.
//! - „schreibt …“ / „nimmt Audio auf …“ in der Chatliste und im offenen Chat (nur Einzelchats), per Long-Poll (GET /typing?wait=…)
//!   ohne Verzögerung; mit angemeldetem Handy und Einstellung „wa_typing_push“ (Standard an) dazu eine Benachrichtigung.
//! - Anmeldung per QR-Code in den Einstellungen.
//!
//! Zuordnung: Beeper nennt WhatsApp-Kontakte „@whatsapp_lid-<LID>:beeper.local“ (oder „@whatsapp_<Nummer>:…“) und gibt die
//! Telefonnummer mit. Der Dienst kennt beide Kennungen; gesucht wird über LID und Nummer.
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::response::Response;
use regex::Regex;
use rusqlite::params;
use serde_json::{json, Map, Value};

use crate::api::{bytes_resp, json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::state::Shared;
use crate::util::{py_float, py_int, py_str, truthy};
use crate::valid::{body_obj, http_err_name, query_float, str_list};

/// so oft holt IDA Chats Status und Online-Status beim Dienst
const SYNC_S: f64 = 30.0;
/// solange die App offen ist: Online-Status alle paar Sekunden lokal abfragen (~3 ms, kein WhatsApp-Verkehr)
const PRESENCE_S: f64 = 3.0;
/// so oft wird die Zuordnung Chat → WhatsApp-Kennung neu gebaut
const MAP_S: f64 = 300.0;
/// Status ohne passenden Chat: so lange nicht erneut bei Beeper suchen
const MISS_S: f64 = 3600.0;
/// höchstens so viele Suchen pro Abgleich
const FIND_MAX: usize = 5;
/// Dienst hakt: so lange warten, bevor „schreibt …“ wieder abgefragt wird
const TYPING_ERR_S: f64 = 5.0;
/// Dienst kennt /typing noch nicht (altes Image): so lange nicht erneut fragen
const TYPING_OLD_S: f64 = 300.0;
/// pro Chat und Art höchstens alle so viele Sekunden eine Meldung „schreibt …“
const TYPING_NOTE_S: f64 = 60.0;
/// höchstens so ein Zeitraum auf einmal (Online-Zeiten)
const ONLINE_MAX_S: f64 = 92.0 * 86400.0;
/// so weit vor dem Zeitraum nachsehen, ob die Person da schon online war
const LOOKBACK_S: f64 = 86400.0;

/// so lange gilt, welche Chats hinter einem Beeper-Sammelchat stecken
const SUBS_S: f64 = 1800.0;

/// Zustand (`_state`, `_typing`, `_typing_note`, `_titles`, `_extra`, `_extra_info`, `_miss`)
#[derive(Default)]
struct Inner {
    /// Listen-ID → [Kennungen] (Reihenfolge wie eingefügt)
    map: Map<String, Value>,
    jids: Vec<String>,
    map_at: f64,
    statuses: Vec<Value>,
    presence: Map<String, Value>,
    last_pres: Option<Map<String, Value>>,
    watch: String,
    delivered_since: i64,
    delivered: Map<String, Value>,
    last_dlv: Option<Map<String, Value>>,
    /// wann jemand zuletzt in einem Einzelchat geschrieben/aufgenommen hat (WA-Kennung → Unix-Sekunden), dauerhaft in `wa_typed`
    typed: HashMap<String, f64>,
    typed_loaded: bool,
    last_typed: Option<Map<String, Value>>,
    /// Chats außerhalb der neuesten 200, die erst über einen Status gefunden wurden
    extra: Map<String, Value>,
    /// Name und Netzwerk dieser Chats (für die Liste „Status“)
    extra_info: HashMap<String, Value>,
    miss: HashMap<String, f64>,
    titles: HashMap<String, String>,
    /// Beeper-Sammelchat → (geholt um, WhatsApp-Chats dahinter)
    subs: HashMap<String, (f64, Vec<Sub>)>,
    typing_seq: Option<Value>,
    typing_items: Map<String, Value>,
    typing_ttl: Value,
    typing_last: Map<String, Value>,
    note_last: HashMap<String, String>,
    note_sent: HashMap<(String, String), f64>,
    note_shown: HashMap<String, f64>,
    /// gesicherte Einmal-Medien (GET /viewonce) und wann zuletzt geholt
    vo: Vec<Value>,
    vo_at: f64,
}

pub struct WhatsApp {
    s: Mutex<Inner>,
    http: reqwest::Client,
}

impl Default for WhatsApp {
    fn default() -> Self {
        Self {
            s: Mutex::new(Inner { typing_ttl: json!(25), ..Default::default() }),
            http: reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default(),
        }
    }
}

fn lk(st: &Shared) -> std::sync::MutexGuard<'_, Inner> {
    st.whatsapp.s.lock().unwrap_or_else(|e| e.into_inner())
}

fn enabled(st: &Shared) -> bool {
    !st.settings.whatsapp_url.is_empty()
}

fn req(st: &Shared, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    let r = st.whatsapp.http.request(method, format!("{}{path}", st.settings.whatsapp_url.trim_end_matches('/')));
    if st.settings.whatsapp_token.is_empty() {
        r
    } else {
        r.header("authorization", format!("Bearer {}", st.settings.whatsapp_token))
    }
}

/// Fehler beim Dienst: keine Verbindung (`HTTPError`) oder Statuscode (`raise_for_status`)
#[derive(Debug)]
enum WaErr {
    Http(reqwest::Error),
    Status(u16),
    Json,
}

impl std::fmt::Display for WaErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WaErr::Http(e) => write!(f, "{e}"),
            WaErr::Status(s) => write!(f, "HTTP {s}"),
            WaErr::Json => write!(f, "keine gültige JSON-Antwort"),
        }
    }
}

async fn call_json(rb: reqwest::RequestBuilder) -> Result<Value, WaErr> {
    let r = rb.send().await.map_err(WaErr::Http)?;
    if !r.status().is_success() {
        return Err(WaErr::Status(r.status().as_u16()));
    }
    r.json().await.map_err(|_| WaErr::Json)
}

fn seen_ids(st: &Shared) -> HashSet<String> {
    let c = st.store.db.lock();
    let Ok(mut q) = c.prepare("SELECT id FROM wa_seen") else { return HashSet::new() };
    q.query_map([], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect()).unwrap_or_default()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().map(py_str).collect()).unwrap_or_default()
}

fn num(v: Option<&Value>) -> f64 {
    v.filter(|x| truthy(x)).and_then(py_float).unwrap_or(0.0)
}

// ---------------- Zuordnung Chat → WhatsApp-Kennungen ----------------
/// WhatsApp-Kennungen (LID und/oder Nummer) des Gegenübers in einem Beeper-Einzelchat und die JID fürs Abo des Online-Status.
pub fn ids_of(chat: &Value) -> (Vec<String>, String) {
    static WA_ID: OnceLock<Regex> = OnceLock::new();
    let re = WA_ID.get_or_init(|| Regex::new(r"^@whatsapp_(lid-)?([0-9]{5,20}):").expect("Muster"));
    if chat.get("type").and_then(Value::as_str) != Some("single") {
        return (vec![], String::new());
    }
    for p in chat.pointer("/participants/items").and_then(Value::as_array).into_iter().flatten() {
        if !p.is_object() || p.get("isSelf").is_some_and(truthy) {
            continue;
        }
        let pid = p.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let Some(m) = re.captures(&pid) else { continue };
        let id = m[2].to_string();
        let mut ids = vec![id.clone()];
        let phone = p.get("phoneNumber").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let num: String = phone.chars().filter(|c| crate::util::is_decimal(*c)).collect();
        if !num.is_empty() && !ids.contains(&num) {
            ids.push(num);
        }
        let jid = if m.get(1).is_some() { format!("{id}@lid") } else { format!("{id}@s.whatsapp.net") };
        return (ids, jid);
    }
    (vec![], String::new())
}

fn add(st: &Shared, m: &mut Map<String, Value>, cid: &str, ids: &[String]) {
    let grp = st.store.group_of(cid).ok().flatten().filter(|g| !g.is_empty()).unwrap_or_else(|| cid.to_string());
    let mut keys = vec![cid.to_string()];
    if grp != cid {
        keys.push(grp);
    }
    for key in keys {
        let lst = m.entry(key).or_insert_with(|| json!([]));
        if let Some(a) = lst.as_array_mut() {
            for i in ids {
                if !a.iter().any(|x| x == i) {
                    a.push(json!(i));
                }
            }
        }
    }
}

/// Ein WhatsApp-Chat hinter einem Beeper-Sammelchat
#[derive(Clone)]
struct Sub {
    id: String,
    title: String,
    ids: Vec<String>,
}

/// Die WhatsApp-Chats hinter einem Beeper-Sammelchat; leer = kein Sammelchat (oder gerade nicht lesbar). Beeper führt ihn zusätzlich zu den
/// Chats dahinter, die Liste zeigt nur diese. Ohne das Auflösen käme „schreibt …“ doppelt: einmal für ihn, einmal für den echten Chat.
/// Nicht über `list::beeper_subs`: das lädt Nachrichten und käme darüber wieder hierher.
async fn behind(st: &Shared, c: &Value, cid: &str) -> Vec<Sub> {
    let acc = c.get("accountID").filter(|v| truthy(v)).or_else(|| c.get("network")).filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase();
    if !c.get("merge").is_some_and(truthy) && !crate::api::list::BEEPER_ONLY.contains(&acc.as_str()) {
        return vec![];
    }
    let now = st.clock.now();
    let old = lk(st).subs.get(cid).cloned();
    if let Some((_, v)) = old.as_ref().filter(|(t, _)| now - t < SUBS_S) {
        return v.clone();
    }
    let get = |id: String| async move {
        let r = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(&id)), &[]).await.ok()?;
        match r.status {
            200 => Some(r.json_or_empty()),
            404 => Some(json!({})), // Beeper kennt ihn nicht mehr
            _ => None,
        }
    };
    let found: Option<Vec<Sub>> = async {
        let top = get(cid.to_string()).await?;
        let mut out = vec![];
        for id in top.pointer("/merge/chatIDs").map(strs).unwrap_or_default() {
            let d = get(id).await?;
            let (ids, _) = ids_of(&d);
            if !ids.is_empty() {
                let text = |k: &str| d.get(k).filter(|v| truthy(v)).map(py_str);
                out.push(Sub { id: text("localChatID").or_else(|| text("id")).unwrap_or_default(), title: text("title").unwrap_or_default(), ids });
            }
        }
        Some(out)
    }
    .await;
    match found {
        Some(v) => {
            lk(st).subs.insert(cid.to_string(), (now, v.clone()));
            v
        }
        None => old.map(|(_, v)| v).unwrap_or_default(), // Beeper hakt: der letzte Stand, beim nächsten Mal noch einmal
    }
}

/// {Listen-ID: [Kennungen]} für die neuesten 200 Chats (zusammengeführte auch unter ihrer Gruppen-ID); merkt sich die Abo-JIDs.
async fn build_map(st: &Shared) -> Map<String, Value> {
    let chats = crate::api::list::rest_chats_safe(st).await;
    let mut out = Map::new();
    let mut jids = HashSet::new();
    let mut titles = vec![];
    let mut merged = HashSet::new(); // Beeper-Sammelchats: nie selbst eintragen
    for c in &chats {
        let (ids, jid) = ids_of(c);
        if ids.is_empty() {
            continue;
        }
        jids.insert(jid);
        let cid = py_str(&c["id"]);
        let subs = behind(st, c, &cid).await;
        if !subs.is_empty() {
            for x in subs {
                add(st, &mut out, &x.id, &x.ids);
                if !x.title.is_empty() {
                    titles.push((x.id, x.title));
                }
            }
            merged.insert(cid);
            continue;
        }
        add(st, &mut out, &cid, &ids);
        if c.get("title").is_some_and(truthy) {
            titles.push((cid, py_str(&c["title"])));
        }
    }
    let mut jids: Vec<String> = jids.into_iter().collect();
    jids.sort();
    let extra = {
        let mut s = lk(st);
        s.titles.extend(titles);
        s.jids = jids;
        s.extra.clone()
    };
    for (cid, ids) in extra.iter().filter(|(cid, _)| !merged.contains(*cid)) {
        add(st, &mut out, cid, &strs(ids));
    }
    out
}

/// WhatsApp-Einzelchat zu einer Kennung über Beepers Teilnehmersuche; geprüft über die Teilnehmer des Chats.
async fn find_chat(st: &Shared, num: &str) -> ApiResult<Option<(String, Vec<String>)>> {
    let text = st.api.beeper.text("search_chats", json!({"query": num, "scope": "participants", "type": "single", "limit": 10})).await?;
    let (items, _) = crate::api::shape::parse_chats(&text);
    for c in items {
        if !py_str(&c["network"]).starts_with("whatsapp") {
            continue;
        }
        let cid = py_str(&c["id"]);
        let r = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(&cid)), &[]).await?;
        if r.status != 200 {
            continue;
        }
        let (ids, _) = ids_of(&r.json_or_empty());
        if ids.iter().any(|i| i == num) {
            let title = c.get("title").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!(""));
            let network = c.get("network").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!(""));
            lk(st).extra_info.insert(cid.clone(), json!({"title": title, "network": network}));
            return Ok(Some((cid, ids)));
        }
    }
    Ok(None)
}

/// Status von Leuten, deren Chat nicht unter den neuesten 200 ist (z. B. lange nicht geschrieben): Chat suchen und merken.
async fn resolve_missing(st: &Shared) {
    let (mut known, statuses) = {
        let s = lk(st);
        let known: HashSet<String> = s.map.values().flat_map(strs).collect();
        (known, s.statuses.clone())
    };
    let now = st.clock.now();
    let mut tries = 0;
    for x in &statuses {
        let ids = x.get("ids").filter(|v| truthy(v)).map(strs).unwrap_or_default();
        if ids.is_empty() || ids.iter().any(|i| known.contains(i)) {
            continue;
        }
        for num in &ids {
            if tries >= FIND_MAX {
                return;
            }
            if now - lk(st).miss.get(num).copied().unwrap_or(-MISS_S) < MISS_S {
                continue;
            }
            tries += 1;
            let hit = match find_chat(st, num).await {
                Ok(h) => h,
                Err(e) => {
                    // Beeper hakt: später nochmal
                    tracing::info!(target: "ida.chats.whatsapp", "WhatsApp-Chat suchen: {}", py_str(&e.detail));
                    None
                }
            };
            let Some((cid, found)) = hit else {
                lk(st).miss.insert(num.clone(), now);
                continue;
            };
            let mut s = lk(st);
            s.extra.insert(cid.clone(), json!(found));
            let mut m = std::mem::take(&mut s.map);
            drop(s);
            add(st, &mut m, &cid, &found);
            lk(st).map = m;
            known.extend(found);
            break;
        }
    }
}

// ---------------- Abgleich ----------------
fn presence_for(s: &Inner, ids: &[String]) -> Option<Value> {
    let mut best: Option<&Value> = None;
    for i in ids {
        if let Some(p) = s.presence.get(i).filter(|p| truthy(p)) {
            if best.is_none_or(|b| num(p.get("at")) > num(b.get("at"))) {
                best = Some(p);
            }
        }
    }
    let b = best?;
    Some(json!({"online": b.get("online").is_some_and(truthy), "last_seen": b.get("last_seen").cloned().unwrap_or(Value::Null)}))
}

/// Bis wann meine Nachrichten in diesem Einzelchat angekommen sind ({at, since}); at = None: noch keine Bestätigung seit `since`.
fn delivered_for(s: &Inner, ids: &[String]) -> Option<Value> {
    if s.delivered_since == 0 {
        return None;
    }
    let at = ids.iter().filter_map(|i| s.delivered.get(i).filter(|t| truthy(t))).filter_map(py_int).max();
    Some(json!({"at": at.map(|a| a as i64), "since": s.delivered_since}))
}

fn statuses_for(s: &Inner, ids: &[String], now: f64) -> Vec<Value> {
    let want: HashSet<&String> = ids.iter().collect();
    let cut = now - 24.0 * 3600.0;
    let mut out: Vec<Value> =
        s.statuses.iter().filter(|x| x.get("ids").map(strs).unwrap_or_default().iter().any(|i| want.contains(i)) && num(x.get("at")) > cut).cloned().collect();
    out.sort_by(|a, b| num(a.get("at")).total_cmp(&num(b.get("at"))));
    out
}

fn typing_for(s: &Inner, ids: &[String], now: f64) -> Option<Value> {
    let ttl = num(Some(&s.typing_ttl));
    let cut = now - if ttl > 0.0 { ttl } else { 25.0 };
    let mut best: Option<&Value> = None;
    for i in ids {
        if let Some(t) = s.typing_items.get(i).filter(|t| truthy(t)) {
            if num(t.get("at")) >= cut && best.is_none_or(|b| num(t.get("at")) > num(b.get("at"))) {
                best = Some(t);
            }
        }
    }
    best.map(|b| json!({"state": b.get("state").cloned().unwrap_or(Value::Null), "at": b.get("at").cloned().unwrap_or(Value::Null)}))
}

fn ids_in(v: &Value) -> Vec<String> {
    strs(v)
}

/// Einmalig die gespeicherten Tipp-Zeitpunkte (`wa_typed`) aus `chats.db` laden.
fn ensure_typed_loaded(st: &Shared) {
    if lk(st).typed_loaded {
        return;
    }
    let rows: Vec<(String, f64)> = {
        let c = st.store.db.lock();
        c.prepare("SELECT id, at FROM wa_typed")
            .ok()
            .and_then(|mut q| q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))).ok().map(|it| it.flatten().collect()))
            .unwrap_or_default()
    };
    let mut s = lk(st);
    for (id, at) in rows {
        let e = s.typed.entry(id).or_insert(0.0);
        if at > *e {
            *e = at;
        }
    }
    s.typed_loaded = true;
}

/// Wann die Person zuletzt in diesem Einzelchat geschrieben oder eine Sprachnachricht aufgenommen hat (Unix-Sekunden).
fn typed_at_for(s: &Inner, ids: &[String]) -> Option<f64> {
    ids.iter().filter_map(|i| s.typed.get(i).copied()).filter(|t| *t > 0.0).reduce(f64::max)
}

/// Neue Tipp-Zeitpunkte sofort an offene Apps, damit „Gesendet“ direkt zu „Gesehen“ wechselt.
fn publish_typed(st: &Shared) {
    let evt = {
        let mut s = lk(st);
        let mut cur = Map::new();
        for (cid, ids) in &s.map {
            if let Some(at) = typed_at_for(&s, &ids_in(ids)) {
                cur.insert(cid.clone(), json!(at as i64));
            }
        }
        let prev = s.last_typed.replace(cur.clone());
        match prev {
            Some(prev) if st.bus.count() > 0 => {
                let diff: Map<String, Value> = cur.into_iter().filter(|(k, v)| prev.get(k) != Some(v)).collect();
                (!diff.is_empty()).then(|| json!({"type": "wa_typed", "items": diff}))
            }
            _ => None,
        }
    };
    if let Some(e) = evt {
        st.bus.publish(&e);
    }
}

/// Neuere Tipp-Zeitpunkte je WhatsApp-Kennung im Speicher und in `wa_typed` merken.
fn record_typed(st: &Shared, entries: &[(String, f64)]) {
    if entries.is_empty() {
        return;
    }
    ensure_typed_loaded(st);
    let max_at = st.clock.now() + 60.0;
    let changed: Vec<(String, f64)> = {
        let mut s = lk(st);
        let mut out = vec![];
        for (id, at) in entries {
            if id.is_empty() || *at <= 0.0 || *at > max_at {
                continue;
            }
            let e = s.typed.entry(id.clone()).or_insert(0.0);
            if *at > *e {
                *e = *at;
                out.push((id.clone(), *at));
            }
        }
        out
    };
    if !changed.is_empty() {
        let c = st.store.db.lock();
        for (id, at) in &changed {
            let _ = c.execute("INSERT INTO wa_typed (id, at) VALUES (?, ?) ON CONFLICT(id) DO UPDATE SET at = MAX(at, excluded.at)", params![id, at]);
        }
        drop(c);
        publish_typed(st);
    }
}

/// Neue Zustellbestätigungen („angekommen“) sofort an offene Apps.
fn publish_delivered(st: &Shared) {
    let evt = {
        let mut s = lk(st);
        let mut cur = Map::new();
        for (cid, ids) in &s.map {
            if let Some(v) = delivered_for(&s, &ids_in(ids)) {
                cur.insert(cid.clone(), v);
            }
        }
        let prev = s.last_dlv.replace(cur.clone());
        match prev {
            Some(prev) if st.bus.count() > 0 => {
                let diff: Map<String, Value> = cur.into_iter().filter(|(k, v)| prev.get(k) != Some(v)).collect();
                (!diff.is_empty()).then(|| json!({"type": "delivered", "items": diff}))
            }
            _ => None,
        }
    };
    if let Some(e) = evt {
        st.bus.publish(&e);
    }
}

/// Änderungen im Online-Status direkt an alle offenen Apps schicken, ohne Beeper oder die ganze Liste neu zu laden.
fn publish_presence(st: &Shared) {
    publish_delivered(st);
    publish_typed(st);
    let evt = {
        let mut s = lk(st);
        let mut cur = Map::new();
        for (cid, ids) in &s.map {
            if let Some(p) = presence_for(&s, &ids_in(ids)) {
                cur.insert(cid.clone(), p);
            }
        }
        let prev = s.last_pres.replace(cur.clone());
        match prev {
            Some(prev) if st.bus.count() > 0 => {
                let mut diff: Map<String, Value> = cur.iter().filter(|(k, v)| prev.get(*k) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect();
                for k in prev.keys() {
                    if !cur.contains_key(k) {
                        diff.insert(k.clone(), json!({"online": false, "last_seen": null}));
                    }
                }
                (!diff.is_empty()).then(|| json!({"type": "presence", "items": diff}))
            }
            _ => None,
        }
    };
    if let Some(e) = evt {
        st.bus.publish(&e);
    }
}

/// Antwort von GET /presence übernehmen: Online-Status, Zustellbestätigungen und Tipp-Zeitpunkte.
fn take_presence(st: &Shared, d: &Value) {
    {
        let mut s = lk(st);
        s.presence = d.get("items").and_then(Value::as_object).cloned().unwrap_or_default();
        if let Some(dl) = d.get("delivered").and_then(Value::as_object) {
            s.delivered_since = dl.get("since").filter(|v| truthy(v)).and_then(py_int).unwrap_or(0) as i64;
            s.delivered = dl.get("items").and_then(Value::as_object).cloned().unwrap_or_default();
        }
    }
    if let Some(ty) = d.get("typed").and_then(Value::as_object) {
        let entries: Vec<(String, f64)> = ty.iter().filter_map(|(k, v)| py_float(v).filter(|t| *t > 0.0).map(|t| (k.clone(), t))).collect();
        record_typed(st, &entries);
    }
}

/// Nur den Online-Status beim lokalen Dienst holen (~3 ms) und Änderungen sofort an die App melden.
async fn sync_presence(st: &Shared) -> Result<(), WaErr> {
    if lk(st).map.is_empty() {
        return Ok(());
    }
    let d = call_json(req(st, reqwest::Method::GET, "/presence")).await?;
    take_presence(st, &d);
    publish_presence(st);
    Ok(())
}

async fn sync(st: &Shared) -> Result<(), WaErr> {
    let now = st.clock.now();
    let stale = {
        let s = lk(st);
        now - s.map_at > MAP_S || s.map.is_empty()
    };
    if stale {
        let m = build_map(st).await;
        let mut s = lk(st);
        s.map = m;
        s.map_at = now;
    }
    let (jids, watch) = {
        let s = lk(st);
        (s.jids.clone(), s.watch.clone())
    };
    let sig = jids.join(",");
    if sig != watch {
        call_json(req(st, reqwest::Method::PUT, "/watch").json(&json!({"jids": jids}))).await?;
        lk(st).watch = sig;
    }
    let d = call_json(req(st, reqwest::Method::GET, "/statuses")).await?;
    lk(st).statuses = d.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    resolve_missing(st).await;
    let d = call_json(req(st, reqwest::Method::GET, "/presence")).await?;
    take_presence(st, &d);
    publish_presence(st);
    Ok(())
}

/// Abgleich (nur gestartet, wenn `WHATSAPP_URL` gesetzt ist): alle 30 s alles, solange eine App offen ist alle 3 s den Online-Status.
pub async fn run(st: Shared) {
    if !enabled(&st) {
        return;
    }
    let mut last_full: Option<Instant> = None;
    loop {
        let full = last_full.is_none_or(|t| t.elapsed().as_secs_f64() >= SYNC_S) || lk(&st).map.is_empty();
        let res = if full {
            let r = sync(&st).await;
            if r.is_ok() {
                // wie Python: nur ein gelungener Abgleich zählt, sonst beim nächsten Takt gleich nochmal
                last_full = Some(Instant::now());
            }
            r
        } else if st.bus.count() > 0 {
            sync_presence(&st).await
        } else {
            Ok(())
        };
        if let Err(e) = res {
            tracing::info!(target: "ida.chats.whatsapp", "WhatsApp: {e}");
        }
        let open_before = st.bus.count() > 0;
        let end = Instant::now() + Duration::from_secs_f64(if open_before { PRESENCE_S } else { SYNC_S });
        while Instant::now() < end && (st.bus.count() > 0) == open_before {
            let left = end.saturating_duration_since(Instant::now()).as_secs_f64();
            tokio::time::sleep(Duration::from_secs_f64(left.clamp(0.05, 1.5))).await;
        }
    }
}

// ---------------- „schreibt …“ ----------------
/// Wer gerade schreibt, als Ereignis „typing“ an die offenen Apps: {Chat-ID: {state, at} oder None (aufgehört)}.
fn publish_typing(st: &Shared) -> Map<String, Value> {
    let now = st.clock.now();
    let (cur, evt) = {
        let mut s = lk(st);
        let mut cur = Map::new();
        for (cid, ids) in &s.map {
            if let Some(t) = typing_for(&s, &ids_in(ids), now) {
                cur.insert(cid.clone(), t);
            }
        }
        let prev = std::mem::replace(&mut s.typing_last, cur.clone());
        let mut diff: Map<String, Value> = cur.iter().filter(|(k, v)| prev.get(*k) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect();
        for k in prev.keys() {
            if !cur.contains_key(k) {
                diff.insert(k.clone(), Value::Null);
            }
        }
        let evt = (!diff.is_empty() && st.bus.count() > 0).then(|| json!({"type": "typing", "ttl": s.typing_ttl, "items": diff}));
        (cur, evt)
    };
    if let Some(e) = evt {
        st.bus.publish(&e);
    }
    cur
}

fn notify_wanted(st: &Shared) -> bool {
    st.store.has_subs().unwrap_or(false) && crate::push::prefs(&st.store).ok().is_none_or(|p| p.get("wa_typing_push").is_none_or(truthy))
}

fn note_key(st: &Shared, chat: &str) -> String {
    st.store.group_of(chat).ok().flatten().filter(|g| !g.is_empty()).unwrap_or_else(|| chat.to_string())
}

fn title_of(st: &Shared, key: &str, cid: &str) -> String {
    let meta = if key != cid { st.store.metas().ok().and_then(|m| m.get(key).map(|x| x.name.clone())).unwrap_or_default() } else { String::new() };
    if !meta.is_empty() {
        return meta;
    }
    let name = st.store.chat_name(cid).unwrap_or_default();
    if !name.is_empty() {
        return name;
    }
    let s = lk(st);
    s.titles
        .get(cid)
        .filter(|t| !t.is_empty())
        .cloned()
        .or_else(|| s.extra_info.get(cid).and_then(|i| i.get("title")).filter(|t| truthy(t)).map(py_str))
        .unwrap_or_else(|| "WhatsApp".into())
}

/// Benachrichtigung, sobald jemand anfängt zu schreiben oder aufzunehmen (Wechsel auf „audio“ meldet sich neu). Eine pro Chat unter
/// dem Schlüssel der Chat-Meldung: die echte Nachricht ersetzt sie danach. Hört die Person auf, ohne zu schicken, wird sie in der
/// Android-App wieder weggenommen. Stummgeschaltete Chats bleiben still.
async fn notify_typing(st: &Shared, cur: &Map<String, Value>) {
    let now = st.clock.now();
    let mut by_key: Vec<(String, String, String)> = vec![]; // (Meldeschlüssel, echter Chat, state)
    for (cid, t) in cur {
        let key = note_key(st, cid);
        let state = t.get("state").map(py_str).unwrap_or_default();
        match by_key.iter_mut().find(|(k, _, _)| *k == key) {
            Some(x) if cid != &key => *x = (key, cid.clone(), state),
            Some(_) => {}
            None => by_key.push((key, cid.clone(), state)),
        }
    }
    let prev = std::mem::replace(&mut lk(st).note_last, by_key.iter().map(|(k, _, s)| (k.clone(), s.clone())).collect());
    let mutes = st.store.mutes().unwrap_or_default();
    for (key, cid, state) in &by_key {
        let grp = st.store.group_of(cid).ok().flatten().filter(|g| !g.is_empty());
        let muted = mutes.contains_key(cid) || grp.is_some_and(|g| mutes.contains_key(&g));
        let before = prev.get(key).map(String::as_str);
        if before == Some(state.as_str()) || muted || (state == "typing" && before == Some("audio")) {
            continue;
        }
        {
            let mut s = lk(st);
            if now - s.note_sent.get(&(key.clone(), state.clone())).copied().unwrap_or(0.0) < TYPING_NOTE_S {
                continue;
            }
            s.note_sent.insert((key.clone(), state.clone()), now);
        }
        crate::push::new_note(st, key);
        let noted = st.push.noted.lock().unwrap_or_else(|e| e.into_inner()).get(key).copied().unwrap_or(now);
        lk(st).note_shown.insert(key.clone(), noted);
        let body = if state == "audio" { "🎤 nimmt Audio auf …" } else { "schreibt …" };
        let av = if key != cid { st.store.metas().ok().and_then(|m| m.get(key).map(|x| x.avatar.clone())).unwrap_or_default() } else { String::new() };
        let title: String = title_of(st, key, cid).chars().take(80).collect();
        let at = chrono::DateTime::from_timestamp(now.floor() as i64, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let av = if av.is_empty() { key.clone() } else { av };
        crate::push::send(st, &json!({"chat": key, "from": cid, "title": title, "body": body, "unread": 0, "at": at, "av": av})).await;
    }
    let gone: Vec<(String, f64)> = {
        let mut s = lk(st);
        let keys: Vec<String> = s.note_shown.keys().filter(|k| !by_key.iter().any(|(b, _, _)| b == *k)).cloned().collect();
        keys.into_iter().filter_map(|k| s.note_shown.remove(&k).map(|at| (k, at))).collect()
    };
    for (key, at) in gone {
        let noted = st.push.noted.lock().unwrap_or_else(|e| e.into_inner()).get(&key).copied().unwrap_or(0.0);
        if noted <= at {
            // keine echte Nachricht hinterher: „schreibt …“ wegnehmen
            crate::push::dismiss(st, &key).await;
        }
    }
    lk(st).note_sent.retain(|_, t| now - *t <= 3600.0);
}

/// Einmal beim Dienst nachfragen; mit Stand wartet der Dienst, bis sich etwas ändert (höchstens ~25 s).
async fn sync_typing(st: &Shared) -> Result<(), WaErr> {
    let seq = lk(st).typing_seq.clone();
    let path = match &seq {
        Some(s) => format!("/typing?wait={}", py_str(s)),
        None => "/typing".into(),
    };
    let d = call_json(req(st, reqwest::Method::GET, &path).timeout(Duration::from_secs(40))).await?;
    let typed_entries: Vec<(String, f64)> = {
        let mut s = lk(st);
        s.typing_seq = d.get("seq").filter(|v| !v.is_null()).cloned();
        s.typing_items = d.get("items").and_then(Value::as_object).cloned().unwrap_or_default();
        s.typing_ttl = d.get("ttl").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!(25));
        let now = st.clock.now();
        s.typing_items
            .iter()
            .filter(|(_, v)| v.get("state").is_some_and(truthy))
            .map(|(k, v)| {
                let at = num(v.get("at"));
                (k.clone(), if at > 0.0 { at } else { now })
            })
            .collect()
    };
    record_typed(st, &typed_entries);
    let cur = publish_typing(st);
    if notify_wanted(st) {
        notify_typing(st, &cur).await;
    } else {
        lk(st).note_last.clear();
    }
    Ok(())
}

/// Nur solange eine App offen ist oder Meldungen gewünscht sind: „schreibt …“ live mitlesen (Long-Poll, kein WhatsApp-Verkehr).
pub async fn typing_run(st: Shared) {
    if !enabled(&st) {
        return;
    }
    loop {
        let mut pause = 1.0;
        let have_map = !lk(&st).map.is_empty();
        if (st.bus.count() > 0 || notify_wanted(&st)) && have_map {
            match sync_typing(&st).await {
                Ok(()) => pause = 0.0,
                Err(WaErr::Status(404)) => pause = TYPING_OLD_S,
                Err(e) => {
                    tracing::info!(target: "ida.chats.whatsapp", "WhatsApp „schreibt“: {e}");
                    pause = TYPING_ERR_S;
                }
            }
        } else {
            let mut s = lk(&st);
            if !s.typing_last.is_empty() {
                // alle Apps zu und keine Meldungen gewünscht: vergessen, damit beim Öffnen nichts Altes stehen bleibt
                s.typing_seq = None;
                s.typing_items.clear();
                s.typing_last.clear();
                s.note_last.clear();
            }
        }
        if pause > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(pause)).await;
        }
    }
}

/// Ring („wa“: Anzahl, alles gesehen?), Online-Status, Zustellung („wa_dlv“) und Tipp-Zeit („wa_typed“) an die Chats der Liste hängen.
pub fn apply_list(st: &Shared, items: &mut [Value]) {
    if !enabled(st) {
        return;
    }
    ensure_typed_loaded(st);
    let has_statuses = {
        let s = lk(st);
        if s.map.is_empty() {
            return;
        }
        !s.statuses.is_empty()
    };
    let seen = if has_statuses { seen_ids(st) } else { HashSet::new() };
    let now = st.clock.now();
    let s = lk(st);
    for c in items.iter_mut() {
        let Some(o) = c.as_object_mut() else { continue };
        let cid = o.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let Some(ids) = s.map.get(&cid).map(ids_in).filter(|i| !i.is_empty()) else { continue };
        let sts = statuses_for(&s, &ids, now);
        let pr = presence_for(&s, &ids);
        match delivered_for(&s, &ids) {
            Some(dl) => {
                o.insert("wa_dlv".into(), dl);
            }
            None => {
                o.remove("wa_dlv");
            }
        }
        match typed_at_for(&s, &ids) {
            Some(t) => {
                o.insert("wa_typed".into(), json!(t as i64));
            }
            None => {
                o.remove("wa_typed");
            }
        }
        if !sts.is_empty() || pr.is_some() {
            let mut wa = Map::new();
            wa.insert("n".into(), json!(sts.len()));
            wa.insert("seen".into(), json!(sts.iter().all(|x| seen.contains(&x.get("id").map(py_str).unwrap_or_default()))));
            if let Some(Value::Object(p)) = pr {
                wa.extend(p);
            }
            o.insert("wa".into(), Value::Object(wa));
        } else {
            o.remove("wa");
        }
    }
}

/// Trägt bei eigenen WhatsApp-Nachrichten ohne echte Lesebestätigung „gelesen“ ein, wenn die Person danach geschrieben oder
/// eine Sprachnachricht aufgenommen hat (erkannt über `_seen_via: {id: "typing"}`). Echte Bestätigungen bleiben unverändert.
pub fn apply_typed_receipts(items: &mut [Value], typed_at: f64, fallback_id: &str) {
    if typed_at <= 0.0 {
        return;
    }
    let me: HashSet<String> = items
        .iter()
        .filter(|m| m.is_object() && m.get("isSender").is_some_and(truthy) && m.get("senderID").is_some_and(truthy))
        .map(|m| py_str(&m["senderID"]))
        .collect();
    let other = items
        .iter()
        .find_map(|m| {
            if !m.is_object() || m.get("isSender").is_some_and(truthy) {
                return None;
            }
            let sid = m.get("senderID").filter(|v| truthy(v)).map(py_str)?;
            (!me.contains(&sid)).then_some(sid)
        })
        .unwrap_or_else(|| fallback_id.to_string());
    if other.is_empty() {
        return;
    }
    let iso = chrono::DateTime::from_timestamp(typed_at as i64, 0)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    for m in items.iter_mut() {
        if !m.is_object()
            || !m.get("isSender").is_some_and(truthy)
            || m.get("isDeleted").is_some_and(truthy)
            || !gstr(m, "accountID").to_lowercase().contains("whatsapp")
        {
            continue;
        }
        let already = m
            .get("seen")
            .and_then(Value::as_object)
            .is_some_and(|s| s.iter().any(|(u, t)| !me.contains(u) && truthy(t)));
        if already {
            continue;
        }
        let Some(sent) = crate::util::iso_to_ts(gstr(m, "timestamp")) else { continue };
        if sent.floor() > typed_at {
            continue;
        }
        let mut seen = m.get("seen").and_then(Value::as_object).cloned().unwrap_or_default();
        seen.insert(other.clone(), json!(iso));
        m["seen"] = Value::Object(seen);
        let mut via = m.get("_seen_via").and_then(Value::as_object).cloned().unwrap_or_default();
        via.insert(other.clone(), json!("typing"));
        m["_seen_via"] = Value::Object(via);
    }
}

/// WhatsApp: eigene Nachrichten als gelesen markieren, wenn die Person danach geschrieben hat (auch bei abgeschalteter Lesebestätigung).
pub async fn apply_receipts(st: &Shared, chat_id: &str, items: &mut [Value]) {
    if !enabled(st) {
        return;
    }
    let has_wa_mine = items.iter().any(|m| {
        m.is_object()
            && m.get("isSender").is_some_and(truthy)
            && !m.get("isDeleted").is_some_and(truthy)
            && gstr(m, "accountID").to_lowercase().contains("whatsapp")
    });
    if !has_wa_mine {
        return;
    }
    ensure_typed_loaded(st);
    if lk(st).typed.is_empty() {
        return;
    }
    let mut ids = lk(st).map.get(chat_id).map(ids_in).unwrap_or_default();
    if ids.is_empty() {
        ids = ids_for(st, chat_id).await;
    }
    if ids.is_empty() {
        return;
    }
    let Some(typed_at) = typed_at_for(&lk(st), &ids) else { return };
    let fallback = format!("@whatsapp_{}:beeper.local", ids[0]);
    apply_typed_receipts(items, typed_at, &fallback);
}

// ---------------- Einmal-Medien (View-Once) ----------------
/// so lange gilt die Liste der gesicherten Einmal-Medien als frisch
const VO_S: f64 = 10.0;
/// so weit dürfen Beeper-Nachricht und WhatsApp-Paket zeitlich auseinanderliegen (Sekunden)
const VO_DT: f64 = 15.0;

/// Quelle eines gesicherten Einmal-Mediums: `wavo:<Name>.(jpg|mp4|ogg)`
pub fn vo_src_ok(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\Awavo:[A-Za-z0-9]{1,64}\.(jpg|mp4|ogg)\n?\z").expect("Muster")).is_match(s)
}

/// Bytes und Typ eines Einmal-Mediums vom WhatsApp-Dienst
pub async fn viewonce_bytes(st: &Shared, src: &str) -> ApiResult<(Vec<u8>, String)> {
    let name = src.trim_end().strip_prefix("wavo:").unwrap_or("");
    if !enabled(st) || !vo_src_ok(src) {
        return Err(ApiError::new(404, "Keine Datei"));
    }
    let resp = req(st, reqwest::Method::GET, &format!("/viewonce/{name}")).send().await.map_err(ApiError::internal)?;
    if resp.status().as_u16() != 200 {
        return Err(ApiError::new(404, "Keine Datei"));
    }
    let data = resp.bytes().await.map_err(ApiError::internal)?;
    let ct = if name.ends_with(".mp4") {
        "video/mp4"
    } else if name.ends_with(".ogg") {
        "audio/ogg"
    } else {
        "image/jpeg"
    };
    Ok((data.to_vec(), ct.into()))
}

fn gstr<'a>(m: &'a Value, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

/// WhatsApp-Kennung (LID oder Nummer) aus einer Beeper-Absender-ID „@whatsapp_lid-123:…“
fn sender_wa_id(sid: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^@whatsapp_(?:lid-)?([0-9]{5,20}):").expect("Muster"));
    re.captures(sid).map(|c| c[1].to_string())
}

/// Kann diese Beeper-Nachricht ein Einmal-Medium sein? WhatsApp, ohne Anhang, nicht gelöscht, und ein Platzhalter statt echtem Text.
fn vo_candidate(m: &Value) -> bool {
    if !m.is_object() || !gstr(m, "accountID").to_lowercase().contains("whatsapp") || m.get("isDeleted").is_some_and(truthy) {
        return false;
    }
    if m.get("attachments").is_some_and(truthy) {
        return false;
    }
    let t = gstr(m, "type").to_uppercase();
    let text = gstr(m, "text").to_lowercase();
    match t.as_str() {
        "IMAGE" | "VIDEO" | "AUDIO" | "VOICE" | "UNKNOWN" | "FILE" => true,
        "TEXT" | "" => {
            text.trim().is_empty()
                || ["once", "einmal", "view", "ansehen", "öffnen", "photo", "foto", "video", "voice", "sprach", "audio"].iter().any(|w| text.contains(w))
        }
        _ => false,
    }
}

/// Zu welchem Einmal-Medium gehört die Nachricht? Absender (empfangen) bzw. Chat (eigene) müssen passen, Art und Zeit auch.
/// Das nächste noch freie Paket gewinnt.
fn vo_pick<'a>(m: &Value, chat_ids: &[String], vo: &'a [Value], used: &HashSet<String>) -> Option<&'a Value> {
    let ts = crate::util::iso_to_ts(gstr(m, "timestamp"))?;
    let mine = m.get("isSender").is_some_and(truthy);
    let sender = sender_wa_id(gstr(m, "senderID"));
    let want = match gstr(m, "type").to_uppercase().as_str() {
        "IMAGE" => Some("image"),
        "VIDEO" => Some("video"),
        "AUDIO" | "VOICE" => Some("audio"),
        _ => None,
    };
    vo.iter()
        .filter(|v| !used.contains(gstr(v, "id")))
        .filter(|v| v.get("from_me").is_some_and(truthy) == mine)
        .filter(|v| want.is_none_or(|w| gstr(v, "kind") == w))
        .filter(|v| {
            let ids = strs(v.get("ids").unwrap_or(&Value::Null));
            if mine {
                ids.iter().any(|i| chat_ids.contains(i))
            } else {
                sender.as_ref().is_some_and(|s| ids.contains(s))
            }
        })
        .map(|v| (v, (num(v.get("at")) - ts).abs()))
        .filter(|(_, d)| *d <= VO_DT)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(v, _)| v)
}

/// Hängt gesicherte Einmal-Medien als normale Anhänge an die Platzhalter-Nachrichten von WhatsApp.
pub async fn viewonce_fill(st: &Shared, chat_id: &str, items: &mut [Value]) {
    if !enabled(st) || !items.iter().any(vo_candidate) {
        return;
    }
    let stale = st.clock.now() - lk(st).vo_at > VO_S;
    if stale {
        match call_json(req(st, reqwest::Method::GET, "/viewonce")).await {
            Ok(d) => {
                let list = d.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
                let mut s = lk(st);
                s.vo = list;
                s.vo_at = st.clock.now();
            }
            Err(e) => {
                tracing::warn!(target: "ida.chats", "WhatsApp-Einmalmedien: {e}");
                lk(st).vo_at = st.clock.now();
            }
        }
    }
    let vo = lk(st).vo.clone();
    if vo.is_empty() {
        return;
    }
    let chat_ids = ids_for(st, chat_id).await;
    let mut used: HashSet<String> = HashSet::new();
    // Nachrichten kommen neueste zuerst; jedes Paket nur einmal vergeben
    for m in items.iter_mut().filter(|m| vo_candidate(m)) {
        let Some(v) = vo_pick(m, &chat_ids, &vo, &used).cloned() else { continue };
        used.insert(gstr(&v, "id").to_string());
        let (kind, ty, mime, ext) = match gstr(&v, "kind") {
            "video" => ("video", "VIDEO", "video/mp4", "mp4"),
            "audio" => ("audio", "VOICE", "audio/ogg", "ogg"),
            _ => ("image", "IMAGE", "image/jpeg", "jpg"),
        };
        let src = format!("wavo:{}", gstr(&v, "file").split('.').next().unwrap_or(""));
        let src = format!("{src}.{ext}");
        if !vo_src_ok(&src) {
            continue;
        }
        let mut a = json!({
            "id": src, "srcURL": src, "type": if kind == "image" { "img" } else { kind }, "mimeType": mime,
            "fileName": format!("einmal-{}.{ext}", gstr(&v, "id")),
        });
        if kind == "audio" {
            a["isVoiceNote"] = json!(true);
        }
        m["attachments"] = json!([a]);
        m["type"] = json!(ty);
        m["text"] = json!(gstr(&v, "text"));
    }
}

// ---------------- API für die Oberfläche ----------------
fn media_url(name: &str) -> String {
    format!("/api/v1/whatsapp/media/{name}")
}

/// WhatsApp-Kennungen zu einem Chat – auch für ältere Einzelchats außerhalb der neuesten 200.
async fn ids_for(st: &Shared, chat_id: &str) -> Vec<String> {
    let mut ids = lk(st).map.get(chat_id).map(ids_in).unwrap_or_default();
    if ids.is_empty() {
        let m = build_map(st).await;
        let mut s = lk(st);
        s.map = m;
        s.map_at = st.clock.now();
        ids = s.map.get(chat_id).map(ids_in).unwrap_or_default();
    }
    if ids.is_empty() && !chat_id.is_empty() && chat_id.chars().all(|c| c.is_ascii_digit()) {
        // älterer Einzelchat außerhalb der neuesten 200: Kennungen direkt aus seinen Teilnehmern
        if let Ok(r) = st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(chat_id)), &[]).await {
            if r.status == 200 {
                let d = r.json_or_empty();
                ids = ids_of(&d).0;
                if !ids.is_empty() {
                    let title = d.get("title").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
                    lk(st).extra_info.insert(chat_id.to_string(), json!({"title": title, "network": "whatsapp"}));
                }
            }
        }
        if !ids.is_empty() {
            let mut m = {
                let mut s = lk(st);
                s.extra.insert(chat_id.to_string(), json!(ids));
                std::mem::take(&mut s.map)
            };
            add(st, &mut m, chat_id, &ids);
            lk(st).map = m;
        }
    }
    ids
}

/// GET /chats/{chat_id}/whatsapp: Status (zum Ansehen) und Online-Status eines Chats; frisch beim Dienst nachgefragt.
pub async fn chat_info(st: Shared, r: Req) -> ApiResult<Response> {
    if !enabled(&st) {
        return Ok(json_resp(&json!({"items": [], "presence": null})));
    }
    let ids = ids_for(&st, r.p("chat_id")).await;
    if ids.is_empty() {
        return Ok(json_resp(&json!({"items": [], "presence": null, "typing": null, "delivered": null, "typed": null})));
    }
    if let Ok(resp) = req(&st, reqwest::Method::GET, "/presence").send().await {
        if resp.status().as_u16() == 200 {
            if let Ok(d) = resp.json::<Value>().await {
                take_presence(&st, &d);
                publish_presence(&st);
            }
        }
    }
    ensure_typed_loaded(&st);
    let seen = seen_ids(&st);
    let now = st.clock.now();
    let s = lk(&st);
    let items: Vec<Value> = statuses_for(&s, &ids, now)
        .iter()
        .map(|x| {
            let id = x.get("id").cloned().unwrap_or(Value::Null);
            let file = x.get("file").filter(|v| truthy(v)).map(py_str);
            json!({"id": id, "at": x.get("at").cloned().unwrap_or(Value::Null), "kind": x.get("kind").cloned().unwrap_or(Value::Null),
                   "text": x.get("text").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!("")),
                   "name": x.get("name").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!("")),
                   "url": file.map(|f| media_url(&f)).unwrap_or_default(), "seen": seen.contains(&py_str(&id))})
        })
        .collect();
    Ok(json_resp(&json!({"items": items, "presence": presence_for(&s, &ids), "typing": typing_for(&s, &ids, now), "delivered": delivered_for(&s, &ids), "typed": typed_at_for(&s, &ids).map(|t| t as i64)})))
}

// ---------------- Online-Zeiten (Grafik in der Kontaktinfo) ----------------
fn clip(xs: &[[f64; 2]], frm: f64, to: f64) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = vec![];
    for [a, b] in xs {
        let (a, b) = (a.max(frm), b.min(to));
        if b > a {
            match out.last_mut() {
                Some(l) if a <= l[1] => l[1] = l[1].max(b),
                _ => out.push([a, b]),
            }
        }
    }
    out
}

/// Aus dem Verlauf des Dienstes (Wechsel {t, on} und Marken up/down) die Online-Zeiten im Zeitraum frm–to rechnen.
/// online: [[von, bis], …]; untracked: Zeiten, in denen der Dienst nicht mitverfolgt hat – dort ist unbekannt, ob die Person online
/// war. Online-Zeiten enden spätestens an einer Marke „down“.
pub fn online_spans(items: &[Value], first: Option<f64>, frm: f64, to: f64) -> Value {
    let mut online: Vec<[f64; 2]> = vec![];
    let mut gaps: Vec<[f64; 2]> = vec![];
    let mut tracking = first.is_some_and(|f| f <= frm - LOOKBACK_S);
    let mut gap_from = if tracking { None } else { Some(frm - LOOKBACK_S) };
    let mut on_from: Option<f64> = None;
    let mut sorted: Vec<&Value> = items.iter().collect();
    let key = |x: &Value| (num(x.get("t")), if x.get("down").is_some_and(truthy) { 0 } else { 1 });
    sorted.sort_by(|a, b| {
        let (ka, kb) = (key(a), key(b));
        ka.0.total_cmp(&kb.0).then(ka.1.cmp(&kb.1))
    });
    let close_on = |on_from: &mut Option<f64>, online: &mut Vec<[f64; 2]>, t: f64| {
        if let Some(f) = on_from.take() {
            online.push([f, t]);
        }
    };
    for it in sorted {
        let t = num(it.get("t"));
        if it.get("down").is_some_and(truthy) {
            close_on(&mut on_from, &mut online, t);
            if tracking || gap_from.is_none() {
                gap_from = Some(t);
            }
            tracking = false;
            continue;
        }
        if !tracking {
            // up oder ein Wechsel: ab hier wird mitverfolgt
            if let Some(g) = gap_from.take() {
                gaps.push([g, t]);
            }
            tracking = true;
        }
        if it.get("up").is_some_and(truthy) {
            continue;
        }
        if it.get("on").is_some_and(truthy) {
            if on_from.is_none() {
                on_from = Some(t);
            }
        } else {
            close_on(&mut on_from, &mut online, t);
        }
    }
    close_on(&mut on_from, &mut online, to);
    if let Some(g) = gap_from {
        gaps.push([g, to]);
    }
    let on = clip(&online, frm, to);
    let total: f64 = on.iter().map(|[a, b]| b - a).sum();
    json!({"online": on, "untracked": clip(&gaps, frm, to), "total": total.round_ties_even() as i64})
}

/// GET /chats/{chat_id}/whatsapp/online?from=…&to=…: wann die Person im Zeitraum online war (Unix-Sekunden).
pub async fn online_history(st: Shared, r: Req) -> ApiResult<Response> {
    let frm = query_float(&r, "from", None)?;
    let to = query_float(&r, "to", None)?;
    if !enabled(&st) {
        return Err(ApiError::new(409, "WhatsApp ist nicht eingerichtet"));
    }
    let to = to.min(st.clock.now());
    if to <= frm || to - frm > ONLINE_MAX_S {
        return Err(ApiError::new(400, "Ungültiger Zeitraum"));
    }
    let ids = ids_for(&st, r.p("chat_id")).await;
    if ids.is_empty() {
        return Err(ApiError::new(404, "Kein WhatsApp-Einzelchat"));
    }
    let q = [("ids", ids.join(",")), ("from", ((frm - LOOKBACK_S) as i64).to_string()), ("to", (to as i64 + 1).to_string())];
    let resp = req(&st, reqwest::Method::GET, "/presence/history")
        .query(&q)
        .send()
        .await
        .map_err(|e| ApiError::new(502, format!("WhatsApp-Dienst nicht erreichbar: {}", http_err_name(&e))))?;
    match resp.status().as_u16() {
        404 => return Err(ApiError::new(409, "Der WhatsApp-Dienst ist noch nicht aktualisiert")),
        200 => {}
        _ => return Err(ApiError::new(502, "WhatsApp-Dienst: Verlauf ging nicht")),
    }
    let d: Value = resp.json().await.map_err(ApiError::internal)?;
    let first = d.get("first").cloned().unwrap_or(Value::Null);
    let items = d.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out = Map::new();
    out.insert("from".into(), json!(frm));
    out.insert("to".into(), json!(to));
    out.insert("first".into(), first.clone());
    if let Value::Object(o) = online_spans(&items, py_float(&first), frm, to) {
        out.extend(o);
    }
    Ok(json_resp(&Value::Object(out)))
}

/// GET /whatsapp/chats: Liste „Status“ – alle Chats, deren Person gerade einen Status hat (auch ältere außerhalb der neuesten 200).
pub async fn status_chats(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st) || lk(&st).map.is_empty() || lk(&st).statuses.is_empty() {
        return Ok(json_resp(&json!({"items": []})));
    }
    let seen = seen_ids(&st);
    let now = st.clock.now();
    let s = lk(&st);
    let mut out: Vec<Value> = vec![];
    for (cid, ids) in &s.map {
        let sts = statuses_for(&s, &ids_in(ids), now);
        if sts.is_empty() {
            continue;
        }
        let at = sts.iter().map(|x| num(x.get("at"))).fold(f64::MIN, f64::max);
        let mut o = Map::new();
        o.insert("id".into(), json!(cid));
        o.insert("n".into(), json!(sts.len()));
        o.insert("seen".into(), json!(sts.iter().all(|x| seen.contains(&x.get("id").map(py_str).unwrap_or_default()))));
        o.insert("at".into(), json!(at));
        if let Some(Value::Object(i)) = s.extra_info.get(cid) {
            o.extend(i.clone());
        }
        out.push(Value::Object(o));
    }
    out.sort_by(|a, b| {
        let k = |x: &Value| (x["seen"].as_bool().unwrap_or(false), -x["at"].as_f64().unwrap_or(0.0));
        let (ka, kb) = (k(a), k(b));
        ka.0.cmp(&kb.0).then(ka.1.total_cmp(&kb.1))
    });
    Ok(json_resp(&json!({"items": out})))
}

/// POST /whatsapp/seen
pub async fn mark_seen(st: Shared, r: Req) -> ApiResult<Response> {
    let b = body_obj(&r)?;
    let ids = str_list(&b, "ids", 200)?;
    let now = st.clock.now();
    let c = st.store.db.lock();
    for i in ids.iter().filter(|i| !i.is_empty()) {
        let i: String = i.chars().take(120).collect();
        c.execute("INSERT OR IGNORE INTO wa_seen (id, ts) VALUES (?, ?)", params![i, now])?;
    }
    c.execute("DELETE FROM wa_seen WHERE ts < ?", [now - 3.0 * 86400.0])?;
    Ok(json_resp(&json!({"ok": true})))
}

fn media_name_ok(n: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A[A-Za-z0-9]{1,64}\.(jpg|mp4)\n?\z").expect("Muster")).is_match(n)
}

/// GET /whatsapp/media/{name}
pub async fn media(st: Shared, r: Req) -> ApiResult<Response> {
    let name = r.p("name").to_string();
    if !enabled(&st) || !media_name_ok(&name) {
        return Err(ApiError::new(404, "Nicht gefunden"));
    }
    let resp = req(&st, reqwest::Method::GET, &format!("/media/{name}")).send().await.map_err(ApiError::internal)?;
    if resp.status().as_u16() != 200 {
        return Err(ApiError::new(404, "Status nicht mehr da"));
    }
    let data = resp.bytes().await.map_err(ApiError::internal)?;
    let ct = if name.ends_with(".mp4") { "video/mp4" } else { "image/jpeg" };
    Ok(crate::api::media::bytes_response(&st, &r, &data, ct, ""))
}

/// GET /whatsapp/status: Anmeldestand für die Einstellungen.
pub async fn status(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st) {
        return Ok(json_resp(&json!({"configured": false, "state": "aus"})));
    }
    let off = || json!({"configured": true, "state": "fehler", "error": "Dienst whatsapp nicht erreichbar"});
    let resp = match req(&st, reqwest::Method::GET, "/status").send().await {
        Ok(r) => r,
        Err(_) => return Ok(json_resp(&off())),
    };
    if resp.status().as_u16() == 401 {
        return Ok(json_resp(&json!({"configured": true, "state": "fehler", "error": "WHATSAPP_TOKEN passt nicht"})));
    }
    let Ok(d) = resp.json::<Value>().await else { return Ok(json_resp(&off())) };
    let g = |k: &str| d.get(k).cloned().unwrap_or(Value::Null);
    let or_empty = |k: &str| d.get(k).filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!(""));
    Ok(json_resp(&json!({"configured": true, "state": g("state"), "me": or_empty("me"), "error": or_empty("error"), "qr": d.get("qr").is_some_and(truthy),
                         "qr_expires": g("qr_expires"), "statuses": g("statuses"), "watching": g("watching")})))
}

/// GET /whatsapp/qr.svg
pub async fn qr(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st) {
        return Err(ApiError::new(404, "aus"));
    }
    let resp = req(&st, reqwest::Method::GET, "/qr.svg").send().await.map_err(ApiError::internal)?;
    if resp.status().as_u16() != 200 {
        return Err(ApiError::new(404, "Gerade kein QR-Code"));
    }
    let body = resp.bytes().await.map_err(ApiError::internal)?.to_vec();
    Ok(bytes_resp(
        200,
        Some("image/svg+xml"),
        &[("cache-control", "no-store".into()), ("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'".into())],
        body,
    ))
}

/// POST /whatsapp/login
pub async fn login(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st) {
        return Err(ApiError::new(400, "WHATSAPP_URL fehlt"));
    }
    let resp = req(&st, reqwest::Method::POST, "/login").send().await.map_err(ApiError::internal)?;
    match resp.status().as_u16() {
        409 => Err(ApiError::new(409, "Schon angemeldet")),
        s if (200..300).contains(&s) => Ok(json_resp(&json!({"ok": true}))),
        s => Err(ApiError::internal(format!("WhatsApp-Anmeldung: HTTP {s}"))),
    }
}

/// POST /whatsapp/logout
pub async fn logout(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st) {
        return Err(ApiError::new(400, "WHATSAPP_URL fehlt"));
    }
    let resp = req(&st, reqwest::Method::POST, "/logout").send().await.map_err(ApiError::internal)?;
    if !resp.status().is_success() {
        return Err(ApiError::internal(format!("WhatsApp-Abmeldung: HTTP {}", resp.status().as_u16())));
    }
    {
        let mut s = lk(&st);
        s.statuses.clear();
        s.presence.clear();
    }
    publish_presence(&st);
    lk(&st).last_pres = None;
    Ok(json_resp(&json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LID: &str = "188686687809777";
    const PN: &str = "4917652206200";

    fn chat(pid: &str, typ: &str) -> Value {
        json!({"id": "!1:beeper.local", "localChatID": "1", "type": typ,
               "participants": {"items": [{"id": pid, "phoneNumber": "+49 176 52206200", "isSelf": false}, {"id": "@me:beeper.com", "isSelf": true}]}})
    }

    #[test]
    fn kennungen() {
        assert_eq!(ids_of(&chat(&format!("@whatsapp_lid-{LID}:beeper.local"), "single")), (vec![LID.to_string(), PN.to_string()], format!("{LID}@lid")));
        assert_eq!(ids_of(&chat(&format!("@whatsapp_{PN}:beeper.local"), "single")), (vec![PN.to_string()], format!("{PN}@s.whatsapp.net")));
        assert_eq!(ids_of(&chat("@instagramgo_5:beeper.local", "single")), (vec![], String::new()));
        assert_eq!(ids_of(&chat(&format!("@whatsapp_lid-{LID}:beeper.local"), "group")), (vec![], String::new()));
        assert!(media_name_ok("3EB0AA.jpg") && !media_name_ok("../x.jpg") && !media_name_ok("a.png"));
    }

    #[test]
    fn einmal_medien() {
        assert!(vo_src_ok("wavo:3EB0AA.jpg") && vo_src_ok("wavo:A1.ogg") && vo_src_ok("wavo:A1.mp4"));
        assert!(!vo_src_ok("wavo:../x.jpg") && !vo_src_ok("wavo:a.png") && !vo_src_ok("wavo:.jpg") && !vo_src_ok("x:a.jpg"));
        assert_eq!(sender_wa_id("@whatsapp_lid-1234567:beeper.local").as_deref(), Some("1234567"));
        assert_eq!(sender_wa_id("@whatsapp_491701234567:beeper.local").as_deref(), Some("491701234567"));
        assert_eq!(sender_wa_id("@snapchat_x:beeper.local"), None);

        let msg = |ty: &str, text: &str, ts: &str, mine: bool| {
            json!({"accountID": "whatsapp", "type": ty, "text": text, "timestamp": ts, "isSender": mine, "senderID": "@whatsapp_lid-1234567:beeper.local"})
        };
        assert!(vo_candidate(&msg("IMAGE", "", "2026-12-05T20:00:00Z", false)));
        assert!(vo_candidate(&msg("TEXT", "Einmal-Foto geöffnet", "2026-12-05T20:00:00Z", false)));
        assert!(!vo_candidate(&msg("TEXT", "Hallo, wie gehts?", "2026-12-05T20:00:00Z", false)));
        let mut mit = msg("IMAGE", "", "2026-12-05T20:00:00Z", false);
        mit["attachments"] = json!([{"srcURL": "mxc://x/y"}]);
        assert!(!vo_candidate(&mit));

        let at = crate::util::iso_to_ts("2026-12-05T20:00:00Z").expect("Zeit") as i64;
        let vo = vec![
            json!({"id": "A", "ids": ["1234567"], "from_me": false, "kind": "image", "at": at + 3, "file": "A.jpg"}),
            json!({"id": "B", "ids": ["1234567"], "from_me": false, "kind": "image", "at": at + 1, "file": "B.jpg"}),
            json!({"id": "C", "ids": ["999999"], "from_me": false, "kind": "image", "at": at, "file": "C.jpg"}),
            json!({"id": "D", "ids": ["1234567"], "from_me": true, "kind": "video", "at": at, "file": "D.mp4"}),
        ];
        let used = HashSet::new();
        // der zeitlich nächste Treffer vom selben Absender; fremder Absender und eigene Pakete zählen nicht
        let m = msg("IMAGE", "", "2026-12-05T20:00:00Z", false);
        assert_eq!(vo_pick(&m, &[], &vo, &used).map(|v| gstr(v, "id")), Some("B"));
        let mut used = HashSet::new();
        used.insert("B".to_string());
        assert_eq!(vo_pick(&m, &[], &vo, &used).map(|v| gstr(v, "id")), Some("A"));
        // zu weit weg
        assert!(vo_pick(&msg("IMAGE", "", "2026-12-05T21:00:00Z", false), &[], &vo, &HashSet::new()).is_none());
        // Art muss passen
        assert!(vo_pick(&msg("VIDEO", "", "2026-12-05T20:00:00Z", false), &[], &vo, &HashSet::new()).is_none());
        // eigene: über die Chat-Kennungen
        let mine = msg("VIDEO", "", "2026-12-05T20:00:00Z", true);
        assert_eq!(vo_pick(&mine, &["1234567".to_string()], &vo, &HashSet::new()).map(|v| gstr(v, "id")), Some("D"));
        assert!(vo_pick(&mine, &["555".to_string()], &vo, &HashSet::new()).is_none());
    }

    /// dieselben Fälle wie test_online_spans in Python
    #[test]
    fn online_zeiten() {
        let d = 86400.0;
        let (frm, to) = (10.0 * d, 11.0 * d);
        let items = vec![
            json!({"t": frm - 100.0, "ids": [LID], "on": true}),
            json!({"t": frm + 50.0, "on": false}),
            json!({"t": frm + 1000.0, "on": true}),
            json!({"t": frm + 1030.0, "on": true}),
            json!({"t": frm + 1100.0, "on": false}),
            json!({"t": frm + 2000.0, "on": true}),
            json!({"t": frm + 2100.0, "down": true}),
            json!({"t": frm + 2500.0, "up": true}),
            json!({"t": frm + 3000.0, "on": true}),
        ];
        let r = online_spans(&items, Some(0.0), frm, to);
        assert_eq!(r["online"], json!([[frm, frm + 50.0], [frm + 1000.0, frm + 1100.0], [frm + 2000.0, frm + 2100.0], [frm + 3000.0, to]]));
        assert_eq!(r["untracked"], json!([[frm + 2100.0, frm + 2500.0]]));
        assert_eq!(r["total"], json!((50.0 + 100.0 + 100.0 + (to - frm - 3000.0)) as i64));
        let r = online_spans(&[json!({"t": frm + 500.0, "down": true}), json!({"t": frm + 600.0, "up": true})], Some(frm), frm, to);
        assert_eq!(r["online"], json!([]));
        assert_eq!(r["untracked"], json!([[frm, frm + 600.0]]));
        assert_eq!(online_spans(&[], None, frm, to)["untracked"], json!([[frm, to]]));
    }

    #[test]
    fn gelesen_ueber_schreibt() {
        let other = format!("@whatsapp_lid-{LID}:beeper.local");
        let t_typed = crate::util::iso_to_ts("2026-12-10T16:04:00Z").expect("Zeit");
        let mut items = vec![
            // 1. eigene WA-Nachricht vor „schreibt“ ohne Lesebestätigung → gelesen über „schreibt“
            json!({"id": "m1", "accountID": "whatsapp", "type": "TEXT", "text": "Hey", "isSender": true, "senderID": "@me:x", "timestamp": "2026-12-10T16:03:00Z", "seen": {}}),
            // 2. eigene WA-Nachricht danach → bleibt ungelesen
            json!({"id": "m2", "accountID": "whatsapp", "type": "TEXT", "text": "Noch was", "isSender": true, "senderID": "@me:x", "timestamp": "2026-12-10T16:05:00Z", "seen": {}}),
            // 3. eigene WA-Nachricht mit echter Lesebestätigung → bleibt unverändert
            json!({"id": "m3", "accountID": "whatsapp", "type": "TEXT", "text": "Alt", "isSender": true, "senderID": "@me:x", "timestamp": "2026-12-10T15:00:00Z", "seen": {other.clone(): "2026-12-10T15:01:00Z"}}),
            // 4. Instagram-Nachricht vor „schreibt“ → unberührt
            json!({"id": "m4", "accountID": "instagramgo", "type": "TEXT", "text": "IG", "isSender": true, "senderID": "@me:x", "timestamp": "2026-12-10T16:00:00Z", "seen": {}}),
            // 5. fremde Nachricht liefert Absender-ID und Namen
            json!({"id": "m0", "accountID": "whatsapp", "type": "TEXT", "text": "Hi", "isSender": false, "senderID": other.clone(), "senderName": "Leonhard", "timestamp": "2026-12-10T14:00:00Z"}),
        ];
        apply_typed_receipts(&mut items, t_typed, &format!("@whatsapp_{PN}:beeper.local"));

        let me: HashSet<String> = ["@me:x".to_string()].into_iter().collect();
        let names: HashMap<String, String> = [(other.clone(), "Leonhard".to_string())].into_iter().collect();

        let r1 = crate::api::shape::seen_by(&items[0], &me, &names);
        assert_eq!(r1, vec![json!({"id": other, "name": "Leonhard", "at": "2026-12-10T16:04:00Z", "via": "typing"})]);

        assert!(crate::api::shape::seen_by(&items[1], &me, &names).is_empty());

        let r3 = crate::api::shape::seen_by(&items[2], &me, &names);
        assert_eq!(r3, vec![json!({"id": other, "name": "Leonhard", "at": "2026-12-10T15:01:00Z"})]);

        assert!(crate::api::shape::seen_by(&items[3], &me, &names).is_empty());

        // Auch ohne fremde Nachricht im Verlauf: Fallback-ID greift
        let mut only_mine = vec![json!({"id": "m5", "accountID": "whatsapp", "type": "TEXT", "text": "Solo", "isSender": true, "senderID": "@me:x", "timestamp": "2026-12-10T16:04:00.500Z"})];
        apply_typed_receipts(&mut only_mine, t_typed, &format!("@whatsapp_{PN}:beeper.local"));
        let r5 = crate::api::shape::seen_by(&only_mine[0], &me, &HashMap::new());
        assert_eq!(r5.len(), 1);
        assert_eq!(r5[0]["via"], json!("typing"));
        assert_eq!(r5[0]["at"], json!("2026-12-10T16:04:00Z"));

        // Zusammenspiel mit „Warte auf Antwort“: Tipp-Signal löst Gelesen-Meldung aus
        let flag_at = crate::util::iso_to_ts("2026-12-10T16:03:30Z").expect("Zeit");
        let msgs: Vec<(String, Value)> = vec![("c1".into(), items[4].clone()), ("c1".into(), items[0].clone())];
        assert_eq!(
            crate::flags::decide(&msgs, flag_at, Some(0.0), t_typed + 10.0),
            crate::flags::Step::Read {
                msg: crate::util::iso_to_ts("2026-12-10T16:03:00Z").expect("Zeit"),
                at: t_typed,
                who: "Leonhard".into(),
                text: "Hey".into(),
                chat: "c1".into(),
                tell: true,
            }
        );
    }
}
