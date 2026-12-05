//! Chats anonym exportieren (Umbau von `chats/app/export.py`, Einstellungen → „Chats exportieren“): ausgewählte Chats mit dem ganzen
//! Verlauf, so weit Beeper zurückreicht, als eine Datei. Statt Namen stehen „User 1“, „User 2“ … (dieselbe Person hat in allen Chats
//! dieselbe Nummer), Chats heißen „Chat 1“, „Chat 2“ … Namen im Text, Telefonnummern, E-Mail-Adressen und Links (bis auf die Domain)
//! werden ersetzt; Dateinamen, IDs und Pfade kommen nicht mit. Antworten zeigen, auf welche Nachricht (#Nummer) sie sich beziehen,
//! Reaktionen, von wem sie sind.
//!
//! Ein langer Verlauf braucht viele Seiten bei Beeper (Minuten) – darum läuft der Export als Auftrag im Hintergrund:
//! POST /export startet, GET /export/{id} zeigt den Fortschritt, GET /export/{id}/file liefert die fertige Datei.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use chrono::{TimeZone, Utc};
use fancy_regex::Regex as FRegex;
use rand::RngCore;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::api::{check_ids, json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::state::Shared;
use crate::util::{head_chars, py_str, truthy};

pub const MAX_CHATS: usize = 50;
/// Sicherung gegen endlose Seiten
const MAX_PER_CHAT: usize = 100_000;
const MAX_PAGES: usize = 20_000;
/// fertige Exporte bleiben eine Stunde abrufbar
const JOB_TTL: f64 = 3600.0;

const APPS: &[(&str, &str)] = &[
    ("whatsapp", "WhatsApp"),
    ("instagram", "Instagram"),
    ("instagramgo", "Instagram"),
    ("snapchat", "Snapchat"),
    ("telegram", "Telegram"),
    ("signal", "Signal"),
    ("gmessages", "SMS"),
    ("discord", "Discord"),
    ("facebook", "Messenger"),
    ("facebookgo", "Messenger"),
    ("messenger", "Messenger"),
    ("linkedin", "LinkedIn"),
    ("twitter", "X"),
    ("slack", "Slack"),
    ("googlechat", "Google Chat"),
    ("imessage", "iMessage"),
    ("matrix", "Matrix"),
];

fn kind_name(k: &str) -> &'static str {
    match k {
        "image" => "Bild",
        "video" => "Video",
        "audio" => "Audio",
        _ => "Datei",
    }
}

fn rx(p: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(p).expect("Muster"))
}
fn frx(p: &'static str, cell: &'static OnceLock<FRegex>) -> &'static FRegex {
    cell.get_or_init(|| FRegex::new(p).expect("Muster"))
}
static EMAIL: OnceLock<Regex> = OnceLock::new();
static URL: OnceLock<Regex> = OnceLock::new();
static PHONE: OnceLock<FRegex> = OnceLock::new();
static HANDLE: OnceLock<FRegex> = OnceLock::new();
static WS: OnceLock<Regex> = OnceLock::new();

/// Ein Export-Auftrag (`_jobs[jid]`).
#[derive(Default)]
struct Job {
    t: f64,
    state: String,
    chat: usize,
    chats: usize,
    msgs: usize,
    step: String,
    error: String,
    total: Option<usize>,
    name: String,
    ct: String,
    data: Vec<u8>,
}

/// Zustand des Moduls (`export._jobs`).
#[derive(Default)]
pub struct Export {
    jobs: Mutex<HashMap<String, Arc<Mutex<Job>>>>,
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct ExportReq {
    chats: Vec<String>,
    days: i64,
    json: bool,
    me: bool,
}

fn py_capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

/// „whatsapp.49151…“ → „WhatsApp“ (die Nummer bleibt draußen)
pub fn app_name(acc: &str) -> String {
    let low = acc.to_lowercase();
    let k = low.split('.').next().unwrap_or("");
    if let Some((_, n)) = APPS.iter().find(|(a, _)| *a == k) {
        return (*n).to_string();
    }
    if !k.is_empty() && !crate::api::list::BEEPER_ONLY.contains(&k) {
        py_capitalize(k)
    } else {
        "Chat".into()
    }
}

/// ISO-Zeit → „TT.MM.JJJJ HH:MM“ in Europe/Berlin; unlesbar: wie sie ist (leer: „?“).
pub fn local(ts: &str) -> String {
    let t = crate::history::ts(Some(ts));
    if t <= 0.0 && !ts.starts_with("1970-01-01") {
        return if ts.is_empty() { "?".into() } else { ts.to_string() };
    }
    let secs = t.floor() as i64;
    let nanos = ((t - t.floor()) * 1e9) as u32;
    match Utc.timestamp_opt(secs, nanos).single() {
        Some(d) => d.with_timezone(&chrono_tz::Europe::Berlin).format("%d.%m.%Y %H:%M").to_string(),
        None => ts.to_string(),
    }
}

fn dur(s: &Value) -> String {
    let f = match s {
        Value::Number(n) => n.as_f64(),
        Value::String(x) => x.trim().parse::<f64>().ok(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    };
    let Some(f) = f.filter(|f| f.is_finite()) else { return String::new() };
    let s = f.round_ties_even() as i64;
    if s > 0 {
        format!(" {}:{:02}", s / 60, s % 60)
    } else {
        String::new()
    }
}

fn domain(u: &str) -> String {
    let rest = match u.find("://") {
        Some(i) => &u[i + 3..],
        None => u,
    };
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = host_port.rsplit_once('@').map_or(host_port, |(_, h)| h);
    let host = if let Some(v6) = host_port.strip_prefix('[') { v6.split(']').next().unwrap_or("") } else { host_port.split(':').next().unwrap_or("") };
    let h = host.to_lowercase();
    let h = h.strip_prefix("www.").unwrap_or(&h).to_string();
    if h.is_empty() {
        "?".into()
    } else {
        h
    }
}

/// Vergibt die Decknamen: dieselbe ID (oder derselbe Name) bekommt im ganzen Export dieselbe Nummer.
struct Anon {
    me_label: String,
    n: usize,
    ids: HashMap<String, String>,
    /// kleingeschriebener Name/Namensteil → Deckname
    names: HashMap<String, String>,
    rx: (usize, Option<FRegex>),
}

impl Anon {
    fn new(me_label: Option<&str>) -> Self {
        // ohne „Ich“ ist „User 1“ fest für dich reserviert
        Self {
            me_label: me_label.unwrap_or("User 1").to_string(),
            n: if me_label.is_some() { 0 } else { 1 },
            ids: HashMap::new(),
            names: HashMap::new(),
            rx: (0, None),
        }
    }

    fn me(&mut self, ids: &[&str]) -> String {
        for i in ids {
            if !i.is_empty() {
                self.ids.insert((*i).to_string(), self.me_label.clone());
            }
        }
        self.me_label.clone()
    }

    fn get(&mut self, key: &str) -> String {
        let key = if key.is_empty() { "?" } else { key };
        if let Some(v) = self.ids.get(key) {
            return v.clone();
        }
        self.n += 1;
        let v = format!("User {}", self.n);
        self.ids.insert(key.to_string(), v.clone());
        v
    }

    /// `ids.get(k)` mit Pythons Wahrheitswert (fehlend oder leer → None)
    fn known(&self, k: &str) -> Option<String> {
        self.ids.get(k).filter(|v| !v.is_empty()).cloned()
    }

    /// Namen einer Person merken, damit er im Text ersetzt wird – ganz und jeder Teil ab 3 Buchstaben (Vorname, Nachname).
    fn name(&mut self, full: &str, label: &str) {
        let full = crate::api::shape::plain(full);
        let full = full.trim();
        static NUM: OnceLock<Regex> = OnceLock::new();
        static SPLIT: OnceLock<Regex> = OnceLock::new();
        let low = full.to_lowercase();
        if full.is_empty() || ["me", "du", "ich"].contains(&low.as_str()) || rx(r"^[+\d\s\-()]+$", &NUM).is_match(full) {
            return;
        }
        self.names.entry(low).or_insert_with(|| label.to_string());
        for part in rx(r"[\s_.,]+", &SPLIT).split(full) {
            if part.chars().count() >= 3 && !part.chars().all(|c| c.is_numeric()) {
                self.names.entry(part.to_lowercase()).or_insert_with(|| label.to_string());
            }
        }
    }

    fn scrub(&mut self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let t = rx(r"(?i)\b(?:https?://|www\.)[^\s<>\x22']+", &URL).replace_all(text, |c: &regex::Captures| format!("[Link: {}]", domain(&c[0]))).into_owned();
        let t = rx(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+", &EMAIL).replace_all(&t, "[E-Mail]").into_owned();
        let mut t = frx(r"(?<![\w+])\+?\d[\d \-/().]{6,}\d(?!\w)", &PHONE).replace_all(&t, "[Nummer]").into_owned();
        if !self.names.is_empty() {
            if self.rx.0 != self.names.len() {
                // nur neu bauen, wenn Namen dazugekommen sind
                let mut words: Vec<&String> = self.names.keys().collect();
                words.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then_with(|| a.cmp(b)));
                let alt = words.iter().map(|w| fancy_regex::escape(w)).collect::<Vec<_>>().join("|");
                self.rx = (self.names.len(), FRegex::new(&format!(r"(?i)(?<!\w)@?({alt})(?!\w)")).ok());
            }
            if let Some(r) = &self.rx.1 {
                let names = &self.names;
                t = r.replace_all(&t, |c: &fancy_regex::Captures| names.get(&c[1].to_lowercase()).cloned().unwrap_or_else(|| "[Name]".into())).into_owned();
            }
        }
        // übrige @Benutzernamen
        frx(r"(?<![\w@])@[\w.]{2,40}", &HANDLE).replace_all(&t, "@[Name]").into_owned()
    }
}

fn gs(m: &Value, k: &str) -> String {
    m.get(k).filter(|v| truthy(v)).map(py_str).unwrap_or_default()
}

async fn chat_meta(st: &Shared, cid: &str) -> Value {
    match st.api.rest.get(&format!("/v1/chats/{}", crate::util::quote(cid)), &[]).await {
        Ok(r) if r.status == 200 => r.json().filter(Value::is_object).unwrap_or_else(|| json!({})),
        _ => json!({}),
    }
}

/// Den ganzen Verlauf eines Chats Seite für Seite (neueste zuerst), bis Beeper keine älteren mehr hat oder `since` erreicht ist.
async fn all_messages(st: &Shared, cid: &str, since: &str, job: &Mutex<Job>) -> ApiResult<Vec<Value>> {
    let (mut out, mut seen, mut cur, mut pages): (Vec<Value>, HashSet<String>, String, usize) = (vec![], HashSet::new(), String::new(), 0);
    while pages < MAX_PAGES && out.len() < MAX_PER_CHAT {
        let d = crate::api::messages::fetch_messages(st, cid, &cur, "before", true).await?;
        pages += 1;
        let items: Vec<&Value> = d.get("items").and_then(Value::as_array).into_iter().flatten().filter(|m| m.is_object()).collect();
        let new: Vec<Value> = items.into_iter().filter(|m| m.get("id").is_some_and(truthy) && !seen.contains(&py_str(&m["id"]))).cloned().collect();
        if new.is_empty() {
            break;
        }
        for m in &new {
            seen.insert(py_str(&m["id"]));
        }
        lk(job).msgs += new.len();
        let oldest = new.iter().map(|m| gs(m, "timestamp")).min().unwrap_or_default();
        out.extend(new);
        let nxt = gs(&d, "oldestCursor");
        if !d.get("hasMore").is_some_and(truthy) || nxt.is_empty() || nxt == cur || (!since.is_empty() && !oldest.is_empty() && oldest.as_str() < since) {
            break;
        }
        cur = nxt;
    }
    Ok(out.into_iter().filter(|m| since.is_empty() || gs(m, "timestamp").as_str() >= since).collect())
}

fn participants(x: &Value) -> Vec<&Value> {
    x.get("participants").filter(|v| truthy(v)).and_then(|p| p.get("items")).and_then(Value::as_array).into_iter().flatten().collect()
}

async fn export_chat(st: &Shared, cid: &str, label: &str, anon: &mut Anon, since: &str, job: &Mutex<Job>) -> ApiResult<Value> {
    let mut members = crate::api::messages::group_members(st, cid);
    if members.is_empty() {
        members = vec![cid.to_string()];
    }
    members.retain(|m| !m.starts_with("untis:") && m != "ida");
    if members.is_empty() {
        return Ok(json!({"chat": label, "app": "", "type": "", "skipped": "WebUntis- und Ida-Chats sind nicht dabei", "messages": []}));
    }
    let metas: Vec<Value> = futures_util::future::join_all(members.iter().map(|m| chat_meta(st, m))).await;
    let single = metas.iter().all(|x| {
        let t = gs(x, "type");
        t.is_empty() || t == "single"
    });
    // zusammengeführter Einzelchat: dieselbe Person in jeder App
    let other: Option<String> = (members.len() > 1 && single).then(|| format!("grp:{cid}"));
    let mut apps: Vec<String> = vec![];
    for x in &metas {
        let a = app_name(&gs(x, "accountID"));
        if !apps.contains(&a) {
            apps.push(a);
        }
    }
    for x in &metas {
        // Teilnehmer vorab: so werden auch Namen von Leuten ersetzt, die nie selbst schreiben
        for p in participants(x) {
            if !p.is_object() || !p.get("id").is_some_and(truthy) {
                continue;
            }
            let pid = py_str(&p["id"]);
            let lab = if p.get("isSelf").is_some_and(truthy) { anon.me(&[&pid]) } else { anon.get(other.as_deref().unwrap_or(&pid)) };
            anon.ids.entry(pid).or_insert_with(|| lab.clone());
            for k in ["fullName", "username", "nickname"] {
                anon.name(&gs(p, k), &lab);
            }
        }
        if single && other.is_none() {
            let others: Vec<&Value> = participants(x).into_iter().filter(|p| p.is_object() && !p.get("isSelf").is_some_and(truthy)).collect();
            if others.len() == 1 {
                let lab = anon.ids.get(&others[0].get("id").map(py_str).unwrap_or_else(|| "None".into())).cloned().unwrap_or_else(|| "[Name]".into());
                anon.name(&gs(x, "title"), &lab);
            }
        }
    }

    let mut raw: Vec<(String, Value)> = vec![];
    for m in &members {
        {
            let mut j = lk(job);
            j.step = format!("{label}: {} Nachrichten", j.msgs);
        }
        match all_messages(st, m, since, job).await {
            Ok(v) => raw.extend(v.into_iter().map(|x| (m.clone(), x))),
            Err(e) => tracing::info!(target: "ida.chats.export", "Export {m}: {}", crate::util::py_str_any(&e.detail)),
        }
    }
    raw.retain(|(_, m)| gs(m, "type").to_uppercase() != "REACTION" && !crate::api::shape::is_system(m));
    raw.sort_by_key(|a| gs(&a.1, "timestamp"));

    // erst alle Namen kennen, dann den Text ersetzen
    let whos: Vec<String> = raw
        .iter()
        .map(|(_, m)| {
            let sid = gs(m, "senderID");
            if m.get("isSender").is_some_and(truthy) {
                let me = anon.me_label.clone();
                anon.name(&gs(m, "senderName"), &me);
                return anon.me(&[&sid]);
            }
            let lab = match anon.known(&sid) {
                Some(l) => l,
                None => {
                    let key = match (&other, sid.is_empty()) {
                        (Some(o), _) => o.clone(),
                        (None, false) => sid.clone(),
                        (None, true) => format!("name:{}", Some(gs(m, "senderName")).filter(|s| !s.is_empty()).unwrap_or_else(|| "?".into())),
                    };
                    anon.get(&key)
                }
            };
            anon.ids.entry(sid).or_insert_with(|| lab.clone());
            anon.name(&gs(m, "senderName"), &lab);
            lab
        })
        .collect();
    let mut shaped: Vec<Value> = {
        let hash = crate::api::messages::hash_of(st);
        let none = HashSet::new();
        let nn = HashMap::new();
        raw.iter().map(|(_, m)| crate::api::shape::message(m, &none, &nn, &hash)).collect::<Result<_, _>>()?
    };
    // gespeicherte Umwandlungen der Sprachnachrichten
    if let Err(e) = st.store.sync_transcripts(&mut shaped) {
        tracing::info!(target: "ida.chats.export", "Umwandlungen nicht lesbar: {e}");
    }
    let mut num: HashMap<(String, String), usize> = HashMap::new();
    for (i, (c, m)) in raw.iter().enumerate() {
        if let Some(id) = m.get("id").filter(|v| !v.is_null()) {
            num.insert((c.clone(), py_str(id)), i + 1);
        }
    }
    let mut out = vec![];
    for (i, (((c, m), s), w)) in raw.iter().zip(&shaped).zip(&whos).enumerate() {
        let deleted = s.get("deleted").is_some_and(truthy);
        let mut files = vec![];
        if !deleted {
            for f in s.get("files").and_then(Value::as_array).into_iter().flatten() {
                let mut o = Map::new();
                o.insert("kind".into(), f.get("kind").cloned().unwrap_or(Value::Null));
                if let Some(d) = f.get("duration").filter(|v| truthy(v)) {
                    let secs = d.as_i64().or_else(|| d.as_f64().map(|x| x.trunc() as i64)).unwrap_or(0);
                    o.insert("seconds".into(), json!(secs));
                }
                if f.get("transcript").is_some_and(truthy) {
                    o.insert("transcript".into(), json!(anon.scrub(&py_str(&f["transcript"]))));
                }
                files.push(Value::Object(o));
            }
        }
        let rid = gs(m, "linkedMessageID");
        let mut reacts = vec![];
        for r in m.get("reactions").and_then(Value::as_array).into_iter().flatten() {
            if !r.is_object() {
                continue;
            }
            let k = ["reactionKey", "emoji", "key"].iter().map(|k| r.get(*k)).find(|v| v.is_some_and(truthy)).flatten();
            let Some(k) = k else { continue };
            let pid = gs(r, "participantID");
            let from = if r.get("isSender").is_some_and(truthy) {
                anon.me_label.clone()
            } else {
                match anon.known(&pid) {
                    Some(l) => l,
                    None => {
                        let key = other.clone().unwrap_or_else(|| if pid.is_empty() { "?".into() } else { pid.clone() });
                        anon.get(&key)
                    }
                }
            };
            reacts.push(json!({"key": k, "from": from}));
        }
        let text = if deleted { String::new() } else { anon.scrub(&gs(s, "text")) };
        let key = (c.clone(), rid.clone());
        let mut o = json!({"n": i + 1, "at": gs(m, "timestamp"), "from": w, "text": text, "files": files,
            "reply_to": if rid.is_empty() { Value::Null } else { num.get(&key).map_or(Value::Null, |n| json!(n)) },
            "reply_old": !rid.is_empty() && !num.contains_key(&key),
            "reactions": reacts, "edited": s.get("edited").cloned().unwrap_or(Value::Null), "deleted": s.get("deleted").cloned().unwrap_or(Value::Null)});
        if members.len() > 1 {
            // zusammengeführt: über welche App die Nachricht kam
            let idx = members.iter().position(|x| x == c).unwrap_or(0);
            o["app"] = json!(app_name(&gs(&metas[idx], "accountID")));
        }
        out.push(o);
    }
    Ok(json!({"chat": label, "app": apps.join(", "), "type": if single { "Einzelchat" } else { "Gruppe" }, "messages": out}))
}

fn body(m: &Value) -> String {
    if m["deleted"].as_bool().unwrap_or(false) || truthy(&m["deleted"]) {
        return "[gelöscht]".into();
    }
    let mut parts = vec![];
    for f in m["files"].as_array().into_iter().flatten() {
        let kind = f["kind"].as_str().unwrap_or("");
        let tag = if kind == "audio" && f.get("transcript").is_some() { "Sprachnachricht" } else { kind_name(kind) };
        let tr = f.get("transcript").filter(|v| truthy(v)).map(py_str);
        parts.push(format!("[{tag}{}]", dur(f.get("seconds").unwrap_or(&Value::Null))) + &tr.map(|t| format!(" „{t}“")).unwrap_or_default());
    }
    let t = m["text"].as_str().unwrap_or("");
    if !t.is_empty() {
        parts.push(t.to_string());
    }
    let s = parts.join(" ");
    if s.is_empty() {
        "[leer]".into()
    } else {
        s
    }
}

fn to_text(chats: &[Value], days: i64, me: bool, now: &str) -> String {
    let mut out = vec![
        format!("Anonymer Chat-Export – erstellt {now}{}", if days > 0 { format!(", letzte {days} Tage") } else { ", ganzer Verlauf".into() }),
        format!(
            "{}, alle anderen „User 2“, „User 3“ … – dieselbe Person hat in allen Chats dieselbe Nummer.",
            if me { "Du heißt „Ich“" } else { "Du bist „User 1“" }
        ),
        "Namen, Telefonnummern, E-Mail-Adressen und Links (bis auf die Domain) sind ersetzt. „↩ #12“ heißt: Antwort auf Nachricht 12.".into(),
        String::new(),
    ];
    let dash = |s: &Value| -> String {
        let s = s.as_str().unwrap_or("");
        if s.is_empty() {
            "–".into()
        } else {
            s.to_string()
        }
    };
    for c in chats {
        let ms: Vec<&Value> = c["messages"].as_array().into_iter().flatten().collect();
        let span = match (ms.first(), ms.last()) {
            (Some(a), Some(b)) => {
                let (x, y) = (local(a["at"].as_str().unwrap_or("")), local(b["at"].as_str().unwrap_or("")));
                format!(" ({} – {})", head_chars(&x, 10), head_chars(&y, 10))
            }
            _ => String::new(),
        };
        out.push(String::new());
        out.push(format!("=== {} · {} · {} · {} Nachrichten{span} ===", py_str(&c["chat"]), dash(&c["app"]), dash(&c["type"]), ms.len()));
        out.push(String::new());
        if c.get("skipped").is_some_and(truthy) {
            out.push(format!("({})", py_str(&c["skipped"])));
        }
        let by_n: HashMap<i64, &Value> = ms.iter().filter_map(|m| m["n"].as_i64().map(|n| (n, *m))).collect();
        for m in &ms {
            let mut re_ = String::new();
            if let Some(t) = m["reply_to"].as_i64().filter(|n| *n != 0).and_then(|n| by_n.get(&n)) {
                let q = rx(r"\s+", &WS).replace_all(&body(t), " ").into_owned();
                let cut = head_chars(&q, 60);
                re_ = format!(" ↩ #{} ({}: „{cut}{}“)", t["n"], py_str(&t["from"]), if q.chars().count() > 60 { "…" } else { "" });
            } else if m["reply_old"].as_bool().unwrap_or(false) {
                re_ = " ↩ (auf eine ältere Nachricht)".into();
            }
            let app = m.get("app").filter(|v| truthy(v)).map(|a| format!(" ({})", py_str(a))).unwrap_or_default();
            let edited = truthy(&m["edited"]) && !truthy(&m["deleted"]);
            out.push(format!(
                "#{} [{}]{app} {}{re_}: {}{}",
                m["n"],
                local(m["at"].as_str().unwrap_or("")),
                py_str(&m["from"]),
                body(m),
                if edited { " (bearbeitet)" } else { "" }
            ));
            let rs = m["reactions"].as_array().cloned().unwrap_or_default();
            if !rs.is_empty() {
                out.push(format!(
                    "    Reaktionen: {}",
                    rs.iter().map(|r| format!("{} {}", py_str(&r["key"]), py_str(&r["from"]))).collect::<Vec<_>>().join(", ")
                ));
            }
        }
    }
    out.join("\n") + "\n"
}

/// `json.dumps(..., ensure_ascii=False, indent=1)`
fn dumps_indent1(v: &Value) -> String {
    let mut buf = vec![];
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    let _ = serde::Serialize::serialize(v, &mut ser);
    String::from_utf8(buf).unwrap_or_default()
}

async fn run(st: Shared, job: Arc<Mutex<Job>>, req: ExportReq) {
    let res: ApiResult<()> = async {
        let now_utc = st.clock.now();
        let since = if req.days > 0 {
            let t = now_utc - (req.days as f64) * 86400.0;
            Utc.timestamp_opt(t.floor() as i64, 0).single().map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
        } else {
            String::new()
        };
        let mut anon = Anon::new(req.me.then_some("Ich"));
        let mut chats = vec![];
        for (i, cid) in req.chats.iter().enumerate() {
            lk(&job).chat = i + 1;
            chats.push(export_chat(&st, cid, &format!("Chat {}", i + 1), &mut anon, &since, &job).await?);
        }
        let nb = st.clock.now_berlin();
        let stamp = nb.format("%Y-%m-%d").to_string();
        let (data, name, ct) = if req.json {
            let created = nb.format("%Y-%m-%dT%H:%M:%S%:z").to_string();
            let d = json!({"created": created, "days": if req.days > 0 { json!(req.days) } else { Value::Null },
                "note": "Anonym: User 1, User 2 … statt Namen; reply_to = Nummer (n) der Nachricht, auf die geantwortet wurde",
                "chats": chats});
            (dumps_indent1(&d), format!("chats-anonym-{stamp}.json"), "application/json; charset=utf-8")
        } else {
            (to_text(&chats, req.days, req.me, &nb.format("%d.%m.%Y %H:%M").to_string()), format!("chats-anonym-{stamp}.txt"), "text/plain; charset=utf-8")
        };
        let total = chats.iter().map(|c| c["messages"].as_array().map_or(0, Vec::len)).sum();
        let mut j = lk(&job);
        j.name = name;
        j.ct = ct.into();
        j.data = data.into_bytes();
        j.state = "done".into();
        j.step = "Fertig".into();
        j.total = Some(total);
        Ok(())
    }
    .await;
    if let Err(e) = res {
        // im Fortschritt zeigen statt still abbrechen
        let msg = if e.detail.is_null() { "Internal Server Error".to_string() } else { crate::util::py_str_any(&e.detail) };
        tracing::warn!(target: "ida.chats.export", "Export ging nicht: {msg}");
        let mut j = lk(&job);
        j.state = "error".into();
        j.error = head_chars(&msg, 300).to_string();
    }
}

fn clean(st: &Shared) {
    let now = st.clock.now();
    lk(&st.export.jobs).retain(|_, j| now - lk(j).t <= JOB_TTL);
}

fn view(jid: &str, j: &Job) -> Value {
    json!({"id": jid, "state": j.state, "chat": j.chat, "chats": j.chats, "msgs": j.msgs, "step": j.step, "error": j.error,
        "total": j.total, "name": j.name, "size": j.data.len()})
}

// ---------------- Prüfen wie pydantic (ExportReq) ----------------
fn vloc(k: &str) -> Value {
    json!(["body", k])
}

fn parse_req(r: &Req) -> ApiResult<ExportReq> {
    let b: Value = crate::error::parse_body(&r.body)?;
    if !b.is_object() {
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": b}),
        ]));
    }
    let mut errs: Vec<Value> = vec![];
    let mut chats = vec![];
    match b.get("chats") {
        None => errs.push(json!({"type": "missing", "loc": vloc("chats"), "msg": "Field required", "input": b})),
        Some(Value::Array(a)) => {
            let mut ok = true;
            for (i, x) in a.iter().enumerate() {
                match x {
                    Value::String(s) => chats.push(s.clone()),
                    _ => {
                        ok = false;
                        errs.push(json!({"type": "string_type", "loc": ["body", "chats", i], "msg": "Input should be a valid string", "input": x}));
                    }
                }
            }
            if ok && (a.is_empty() || a.len() > MAX_CHATS) {
                let min = a.is_empty();
                let e = ApiError::len_out_of_range("List", &[json!("body"), json!("chats")], if min { 1 } else { MAX_CHATS }, a.len(), min, &b["chats"]);
                errs.extend(e.detail.as_array().cloned().unwrap_or_default());
            }
        }
        Some(v) => errs.push(json!({"type": "list_type", "loc": vloc("chats"), "msg": "Input should be a valid list", "input": v})),
    }
    let mut days = 0i64;
    if let Some(v) = b.get("days") {
        let n = match v {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0 && f.is_finite()).map(|f| f as i64)),
            Value::Bool(x) => Some(i64::from(*x)),
            Value::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        };
        match n {
            None => {
                let (t, msg) = match v {
                    Value::Number(_) => ("int_from_float", "Input should be a valid integer, got a number with a fractional part"),
                    Value::String(_) => ("int_parsing", "Input should be a valid integer, unable to parse string as an integer"),
                    _ => ("int_type", "Input should be a valid integer"),
                };
                errs.push(json!({"type": t, "loc": vloc("days"), "msg": msg, "input": v}));
            }
            Some(n) if n < 0 => errs.push(
                json!({"type": "greater_than_equal", "loc": vloc("days"), "msg": "Input should be greater than or equal to 0", "input": v, "ctx": {"ge": 0}}),
            ),
            Some(n) if n > 36500 => errs.push(
                json!({"type": "less_than_equal", "loc": vloc("days"), "msg": "Input should be less than or equal to 36500", "input": v, "ctx": {"le": 36500}}),
            ),
            Some(n) => days = n,
        }
    }
    let mut as_json = false;
    if let Some(v) = b.get("format") {
        match v {
            Value::String(s) if s == "txt" || s == "json" => as_json = s == "json",
            Value::String(_) => errs
                .push(json!({"type": "string_pattern_mismatch", "loc": vloc("format"), "msg": "String should match pattern '^(txt|json)$'", "input": v,
                "ctx": {"pattern": "^(txt|json)$"}})),
            _ => errs.push(json!({"type": "string_type", "loc": vloc("format"), "msg": "Input should be a valid string", "input": v})),
        }
    }
    let mut me = false;
    if let Some(v) = b.get("me") {
        match crate::api::lax_bool(v, &["body", "me"]) {
            Ok(x) => me = x,
            Err(e) => errs.extend(e.detail.as_array().cloned().unwrap_or_default()),
        }
    }
    if !errs.is_empty() {
        return Err(ApiError::validation(errs));
    }
    Ok(ExportReq { chats, days, json: as_json, me })
}

fn token_urlsafe(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

// ---------------- Routen ----------------
pub async fn start(st: Shared, r: Req) -> ApiResult<Response> {
    let req = parse_req(&r)?;
    for c in &req.chats {
        check_ids(&[c])?;
    }
    clean(&st);
    let (jid, job) = {
        let mut jobs = lk(&st.export.jobs);
        if jobs.values().filter(|j| lk(j).state == "running").count() >= 2 {
            return Err(ApiError::new(429, "Es laufen schon zwei Exporte – warte kurz"));
        }
        let jid = token_urlsafe(12);
        let job =
            Arc::new(Mutex::new(Job { t: st.clock.now(), state: "running".into(), chats: req.chats.len(), step: "Startet …".into(), ..Default::default() }));
        jobs.insert(jid.clone(), job.clone());
        (jid, job)
    };
    let v = view(&jid, &lk(&job));
    tokio::spawn(run(st.clone(), job, req));
    Ok(json_resp(&v))
}

pub async fn status(st: Shared, r: Req) -> ApiResult<Response> {
    let jid = r.p("jid");
    let j = lk(&st.export.jobs).get(jid).cloned();
    let Some(j) = j else { return Err(ApiError::new(404, "Export nicht gefunden (abgelaufen?)")) };
    let v = view(jid, &lk(&j));
    Ok(json_resp(&v))
}

pub async fn file(st: Shared, r: Req) -> ApiResult<Response> {
    let inline = r.qbool("inline")?;
    let j = lk(&st.export.jobs).get(r.p("jid")).cloned();
    let Some(j) = j.filter(|j| lk(j).state == "done") else { return Err(ApiError::new(404, "Export nicht fertig oder abgelaufen")) };
    let j = lk(&j);
    let disp = if inline { "inline" } else { "attachment" };
    let mut resp = j.data.clone().into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&j.ct).unwrap_or(HeaderValue::from_static("application/octet-stream")));
    if let Ok(v) = HeaderValue::from_str(&format!("{disp}; filename=\"{}\"", j.name)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decknamen_und_text() {
        let mut a = Anon::new(None);
        let l = a.get("@luka:x");
        assert_eq!(l, "User 2");
        a.name("Luka Berger", &l);
        let t = a.scrub("Ja Luka, ruf an: +49 151 2345678 oder luka@mail.de, https://www.youtube.com/watch?v=abc @someone");
        assert_eq!(t, "Ja User 2, ruf an: [Nummer] oder [E-Mail], [Link: youtube.com] @[Name]");
        assert_eq!(a.get(""), "User 3");
        assert_eq!(a.get("?"), "User 3");
    }

    #[test]
    fn app_und_zeit() {
        assert_eq!(app_name("whatsapp.4915199"), "WhatsApp");
        assert_eq!(app_name("FOOBAR"), "Foobar");
        assert_eq!(app_name("beeper"), "Chat");
        assert_eq!(app_name(""), "Chat");
        assert_eq!(local("2026-11-12T10:40:00Z"), "12.11.2026 11:40");
        assert_eq!(local(""), "?");
        assert_eq!(local("kaputt"), "kaputt");
        assert_eq!(dur(&json!(75)), " 1:15");
        assert_eq!(dur(&json!(0)), "");
        assert_eq!(dur(&json!(2.5)), " 0:02");
        assert_eq!(domain("https://User@WWW.Example.com:8080/x"), "example.com");
        assert_eq!(domain("www.x.de/a"), "x.de");
    }
}
