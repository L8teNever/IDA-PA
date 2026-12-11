//! Geburtstage und besondere Tage aus Google Kontakte (Umbau von `chats/app/birthdays.py`; Dienst "google", Werkzeug
//! `google_kontakte_besondere_tage`).
//!
//! Zuordnung Kontakt → Chat (nur Einzelchats aus Beeper):
//! 1. Telefonnummer (WhatsApp, SMS, Signal …) – ganze Nummer, sonst die letzten 9 Ziffern, wenn das eindeutig ist
//! 2. E-Mail
//! 3. Name: Chatname oder Name des Gegenübers gleich dem Kontaktnamen bzw. Spitznamen – nur, wenn kein anderer Kontakt so heißt
//!
//! Zusammengeführte Chats ordnet die Seite selbst zu (ein Treffer in einem Chat der Gruppe gilt für die Gruppe).
//! Kontakte 6 Stunden gemerkt, die Chatliste 10 Minuten. „Heute“ gilt in Europe/Berlin.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use axum::response::Response;
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Map, Value};

use crate::api::{json_resp, Req};
use crate::beeper::Param;
use crate::error::ApiResult;
use crate::state::Shared;
use crate::util::{is_decimal, is_word, py_int, py_repr, py_str, py_strip, truthy};

const TOOL: &str = "google_kontakte_besondere_tage";
const CONTACTS_TTL: f64 = 6.0 * 3600.0;
const RETRY_TTL: f64 = 600.0;
const CHATS_TTL: f64 = 600.0;
/// Alle Kontakte (Name, Nummern, E-Mails, resource_name) – für „Kontakt bearbeiten“
const LIST_TOOL: &str = "google_kontakte_liste";

/// Zustand (`_contacts`, `_chats`, `_lock`)
pub struct Birthdays {
    /// (gültig bis, Kontakte)
    contacts: Mutex<Option<(f64, Vec<Value>)>>,
    /// (wann geholt, Einzelchats)
    chats: Mutex<Option<(f64, Vec<Value>)>>,
    /// (gültig bis, alle Kontakte)
    links: Mutex<Option<(f64, Vec<Value>)>>,
    lock: tokio::sync::Mutex<()>,
    http: reqwest::Client,
}

impl Default for Birthdays {
    fn default() -> Self {
        Self {
            contacts: Mutex::new(None),
            chats: Mutex::new(None),
            links: Mutex::new(None),
            lock: tokio::sync::Mutex::new(()),
            http: reqwest::Client::builder().timeout(Duration::from_secs(60)).build().unwrap_or_default(),
        }
    }
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn enabled(st: &Shared) -> bool {
    !st.settings.google_api_url.is_empty()
}

/// Python `str.casefold()` für die Fälle, in denen es sich von `to_lowercase` unterscheidet (ß/ẞ → ss, ς → σ, ſ → s …).
pub fn casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            'ſ' => out.push('s'),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' | 'ﬆ' => out.push_str("st"),
            'İ' => out.push_str("i\u{307}"),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// +49 176 1234567, 0049…, 0176… → 491761234567
pub fn phone_key(p: &str) -> String {
    let mut d: String = p.chars().filter(|c| is_decimal(*c)).collect();
    if !py_strip(p).starts_with('+') {
        if let Some(r) = d.strip_prefix("00") {
            d = r.to_string();
        } else if let Some(r) = d.strip_prefix('0') {
            d = format!("49{r}");
        }
    }
    if d.starts_with("490") {
        // +49 0157 … (Null nach der Landesvorwahl)
        return format!("49{}", d.chars().skip(3).collect::<String>());
    }
    d
}

/// `" ".join(re.sub(r"[^\w]+", " ", n.casefold()).split())`
pub fn name_key(n: &str) -> String {
    casefold(n).split(|c: char| !is_word(c)).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn tail9(s: &str) -> String {
    let n = s.chars().count();
    s.chars().skip(n.saturating_sub(9)).collect()
}

/// Nächstes Vorkommen ab heute (heute zählt); 29.02. in Jahren ohne Schalttag am 28.02.
pub fn next_date(month: i128, day: i128, today: NaiveDate) -> Option<NaiveDate> {
    for y in [today.year(), today.year() + 1] {
        let d = u32::try_from(month).ok().zip(u32::try_from(day).ok()).and_then(|(m, d)| NaiveDate::from_ymd_opt(y, m, d));
        let d = d.or_else(|| if month == 2 && day == 29 { NaiveDate::from_ymd_opt(y, 2, 28) } else { None });
        if let Some(d) = d {
            if d >= today {
                return Some(d);
            }
        }
    }
    None
}

fn one_day(x: &Value, art: Value, today: NaiveDate) -> Option<Value> {
    let o = x.as_object()?;
    let month = py_int(o.get("monat")?)?;
    let day = py_int(o.get("tag")?)?;
    let nd = next_date(month, day, today)?;
    // 1604/1904 = „ohne Jahr“ aus manchen Exporten; ein Jahr der letzten 5 ist meist das Jahr des Eintragens, nicht der Geburt
    let year = o.get("jahr").and_then(Value::as_i64).filter(|y| (1910..=i64::from(today.year()) - 5).contains(y));
    let mut out = Map::new();
    out.insert("art".into(), art);
    out.insert("day".into(), json!(day));
    out.insert("month".into(), json!(month));
    if let Some(y) = year {
        out.insert("year".into(), json!(y));
    }
    out.insert("date".into(), json!(nd.format("%Y-%m-%d").to_string()));
    out.insert("in_days".into(), json!((nd - today).num_days()));
    if let Some(y) = year {
        out.insert("years".into(), json!(i64::from(nd.year()) - y));
    }
    Some(Value::Object(out))
}

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn gs<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn in_days(d: &Value) -> i64 {
    d["in_days"].as_i64().unwrap_or(0)
}

fn extract_days(k: &Value, today: NaiveDate) -> Vec<Value> {
    let mut days = vec![];
    if let Some(g) = k.get("geburtstag").filter(|g| truthy(g)) {
        days.extend(one_day(g, json!("Geburtstag"), today));
    }
    for t in k.get("besondere_tage").and_then(Value::as_array).into_iter().flatten() {
        if !t.is_object() {
            continue;
        }
        let art = t.get("art").filter(|a| truthy(a)).cloned().unwrap_or_else(|| json!("Besonderer Tag"));
        days.extend(one_day(t, art, today));
    }
    days.sort_by_key(in_days);
    days
}

fn contact_name(k: &Value) -> Value {
    [k.get("name"), k.get("vorname")].into_iter().flatten().find(|v| truthy(v)).cloned().unwrap_or_else(|| json!(""))
}

/// Treffer je Kontakt (Index → Chat-IDs) und Signatur (Name, Datum)
type Hits = (Vec<(usize, Vec<String>)>, Vec<(String, String)>);

fn find_hits(contacts: &[Value], chats: &[Value]) -> Hits {
    let sig: Vec<(String, String)> =
        contacts.iter().map(|k| (py_repr(k.get("geburtstag").unwrap_or(&Value::Null)), py_repr(k.get("besondere_tage").unwrap_or(&Value::Null)))).collect();
    (find_hits_sig(contacts, chats, &sig), sig)
}

/// Treffer je Kontakt; Kontakte mit gleicher Signatur gelten als einer (sonst nur eindeutige Treffer).
fn find_hits_sig(contacts: &[Value], chats: &[Value], sig: &[(String, String)]) -> Vec<(usize, Vec<String>)> {
    let mut by_phone: HashMap<String, BTreeSet<usize>> = HashMap::new();
    let mut by_tail: HashMap<String, BTreeSet<usize>> = HashMap::new();
    let mut by_mail: HashMap<String, BTreeSet<usize>> = HashMap::new();
    let mut by_name: HashMap<String, BTreeSet<usize>> = HashMap::new();
    for (i, k) in contacts.iter().enumerate() {
        for p in strs(k.get("telefonnummern")) {
            let pk = phone_key(&p);
            if pk.chars().count() >= 6 {
                by_tail.entry(tail9(&pk)).or_default().insert(i);
                by_phone.entry(pk).or_default().insert(i);
            }
        }
        for m in strs(k.get("emails")) {
            if !m.is_empty() {
                by_mail.entry(casefold(py_strip(&m))).or_default().insert(i);
            }
        }
        let mut names = vec![name_key(gs(k, "name"))];
        names.extend(strs(k.get("spitznamen")).iter().map(|s| name_key(s)));
        for n in names {
            if !n.is_empty() {
                by_name.entry(n).or_default().insert(i);
            }
        }
    }
    // Nur eindeutige Treffer – doppelt angelegte Kontakte mit denselben Tagen zählen als einer.
    let one = |s: Option<&BTreeSet<usize>>| -> Option<usize> {
        let s = s?;
        let first = *s.iter().next()?;
        (s.iter().map(|i| &sig[*i]).collect::<HashSet<_>>().len() == 1).then_some(first)
    };
    let mut hits: Vec<(usize, Vec<String>)> = vec![];
    for c in chats {
        let people: &[Value] = c.get("people").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        let mut found = None;
        for p in people {
            let pk = phone_key(gs(p, "phone"));
            if pk.chars().count() >= 6 {
                found = if by_phone.contains_key(&pk) { one(by_phone.get(&pk)) } else { one(by_tail.get(&tail9(&pk))) };
            }
            if found.is_none() && !gs(p, "email").is_empty() {
                found = one(by_mail.get(&casefold(py_strip(gs(p, "email")))));
            }
            if found.is_some() {
                break;
            }
        }
        if found.is_none() {
            let names = std::iter::once(gs(c, "title")).chain(people.iter().map(|p| gs(p, "name")));
            for n in names {
                let nk = name_key(n);
                if !nk.is_empty() {
                    found = one(by_name.get(&nk));
                    if found.is_some() {
                        break;
                    }
                }
            }
        }
        if let Some(f) = found {
            let id = py_str(c.get("id").unwrap_or(&Value::Null));
            match hits.iter_mut().find(|(i, _)| *i == f) {
                Some((_, ids)) => ids.push(id),
                None => hits.push((f, vec![id])),
            }
        }
    }
    hits
}

/// Alle Kontakte → [{name, resource, chats: [Chat-IDs]}] (nur zugeordnete). Doppelte Kontakte mit gleichem Namen zählen als einer.
pub fn contact_links(contacts: &[Value], chats: &[Value]) -> Vec<Value> {
    let sig: Vec<(String, String)> = contacts.iter().map(|k| (name_key(gs(k, "name")), String::new())).collect();
    find_hits_sig(contacts, chats, &sig)
        .into_iter()
        .filter(|(i, _)| !gs(&contacts[*i], "resource_name").is_empty())
        .map(|(i, ids)| json!({"name": gs(&contacts[i], "name"), "resource": gs(&contacts[i], "resource_name"), "chats": ids}))
        .collect()
}

/// Kontakte mit Tagen → [{name, chats: [Chat-IDs], days: [{art, day, month, year?, date, in_days, years?}]}] (nur zugeordnete).
pub fn match_contacts(contacts: &[Value], chats: &[Value], today: NaiveDate) -> Vec<Value> {
    let (hits, _) = find_hits(contacts, chats);
    build_matched(contacts, &hits, today)
}

fn build_matched(contacts: &[Value], hits: &[(usize, Vec<String>)], today: NaiveDate) -> Vec<Value> {
    let mut out = vec![];
    for (i, ids) in hits {
        let k = &contacts[*i];
        let days = extract_days(k, today);
        if days.is_empty() {
            continue;
        }
        out.push(json!({"name": contact_name(k), "chats": ids, "days": days}));
    }
    out.sort_by_key(|x| in_days(&x["days"][0]));
    out
}

/// Alle Kontakte mit Geburtstag/besonderen Tagen (auch ohne zugeordneten Chat, Dubletten zusammengefasst).
pub fn all_contacts(contacts: &[Value], chats: &[Value], today: NaiveDate) -> Vec<Value> {
    let (hits, sig) = find_hits(contacts, chats);
    build_all(contacts, &hits, &sig, today)
}

fn build_all(contacts: &[Value], hits: &[(usize, Vec<String>)], sig: &[(String, String)], today: NaiveDate) -> Vec<Value> {
    let hit_map: HashMap<usize, &Vec<String>> = hits.iter().map(|(i, ids)| (*i, ids)).collect();
    let mut by_key: HashMap<(String, String, String), usize> = HashMap::new();
    let mut out: Vec<Value> = vec![];
    for (i, k) in contacts.iter().enumerate() {
        let days = extract_days(k, today);
        if days.is_empty() {
            continue;
        }
        let name = contact_name(k);
        let nk = name_key(name.as_str().unwrap_or(""));
        let ids: Vec<String> = hit_map.get(&i).map(|v| (*v).clone()).unwrap_or_default();
        if !nk.is_empty() {
            let dk = (nk, sig[i].0.clone(), sig[i].1.clone());
            if let Some(&pos) = by_key.get(&dk) {
                if let Some(arr) = out[pos].get_mut("chats").and_then(Value::as_array_mut) {
                    for id in ids {
                        let v = json!(id);
                        if !arr.contains(&v) {
                            arr.push(v);
                        }
                    }
                }
                continue;
            }
            by_key.insert(dk, out.len());
        }
        out.push(json!({"name": name, "chats": ids, "days": days}));
    }
    out.sort_by(|a, b| in_days(&a["days"][0]).cmp(&in_days(&b["days"][0])).then_with(|| casefold(gs(a, "name")).cmp(&casefold(gs(b, "name")))));
    out
}

async fn load_contacts(st: &Shared) -> Vec<Value> {
    load_tool(st, TOOL, json!({}), &st.birthdays.contacts).await
}

/// Google-Tool aufrufen, Ergebnis (Liste) zwischenspeichern – bei Fehlern alter Stand, neuer Versuch nach RETRY_TTL.
async fn load_tool(st: &Shared, tool: &str, body: Value, cache: &Mutex<Option<(f64, Vec<Value>)>>) -> Vec<Value> {
    let now = st.clock.now();
    if let Some((until, c)) = lk(cache).as_ref() {
        if now < *until {
            return c.clone();
        }
    }
    let s = &st.settings;
    let mut req = st.birthdays.http.post(format!("{}/api/v1/tools/{tool}", s.google_api_url.trim_end_matches('/'))).json(&body);
    if !s.google_api_token.is_empty() {
        req = req.header("authorization", format!("Bearer {}", s.google_api_token));
    }
    let got: Result<Value, String> = async {
        let r = req.send().await.map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status().as_u16()));
        }
        let d: Value = r.json().await.map_err(|e| e.to_string())?;
        Ok(d.get("ergebnis").cloned().unwrap_or(Value::Null))
    }
    .await;
    let now = st.clock.now();
    let mut c = lk(cache);
    match got {
        Ok(v) => {
            let list = match v {
                Value::Object(_) => vec![v],
                Value::Array(a) => a.into_iter().filter(Value::is_object).collect(),
                _ => vec![],
            };
            *c = Some((now + CONTACTS_TTL, list));
        }
        Err(e) => {
            tracing::info!(target: "chats.birthdays", "Google-Kontakte nicht lesbar: {e}");
            let old = c.take().map(|(_, l)| l).unwrap_or_default();
            *c = Some((now + RETRY_TTL, old));
        }
    }
    c.as_ref().map(|(_, l)| l.clone()).unwrap_or_default()
}

/// Alle Einzelchats mit Gegenüber (Name, Nummer, E-Mail) – ein Durchlauf durch Beepers Chatliste.
async fn load_chats(st: &Shared) -> ApiResult<Vec<Value>> {
    if let Some((t, c)) = lk(&st.birthdays.chats).as_ref() {
        if st.clock.now() - t < CHATS_TTL {
            return Ok(c.clone());
        }
    }
    let mut out = vec![];
    let mut cur: Option<String> = None;
    for _ in 0..25 {
        let mut params: Vec<(&str, Param)> = vec![("limit", Param::N(200))];
        if let Some(c) = &cur {
            params.push(("cursor", c.clone().into()));
            params.push(("direction", "before".into()));
        }
        let r = st.api.rest.get("/v1/chats", &params).await?;
        if r.status != 200 {
            break;
        }
        let d = r.json_or_empty();
        let items = d.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        for c in &items {
            if !c.is_object() || c.get("type").and_then(Value::as_str) != Some("single") {
                continue;
            }
            let ppl: Vec<Value> = c
                .pointer("/participants/items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|p| p.is_object() && !p.get("isSelf").is_some_and(truthy))
                .map(|p| {
                    let pick = |k: &str| p.get(k).filter(|v| truthy(v)).map(py_str).unwrap_or_default();
                    json!({"name": py_strip(&pick("fullName")), "phone": pick("phoneNumber"), "email": pick("email")})
                })
                .collect();
            let id = [c.get("localChatID"), c.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_else(|| "None".into());
            let title = c.get("title").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            out.push(json!({"id": id, "title": py_strip(&title), "people": ppl}));
        }
        cur = d.get("oldestCursor").filter(|v| truthy(v)).map(py_str);
        if !d.get("hasMore").is_some_and(truthy) || items.is_empty() || cur.is_none() {
            break;
        }
    }
    let mut c = lk(&st.birthdays.chats);
    if !out.is_empty() {
        *c = Some((st.clock.now(), out.clone()));
        return Ok(out);
    }
    Ok(c.as_ref().map(|(_, l)| l.clone()).unwrap_or_default())
}

/// GET /birthdays: Geburtstage und besondere Tage – `items` mit zugeordnetem Chat, `all` alle Kontakte mit eingetragenem Tag.
pub async fn birthdays(st: Shared, _r: Req) -> ApiResult<Response> {
    let today = st.clock.now_berlin().date_naive();
    let day = today.format("%Y-%m-%d").to_string();
    if !enabled(&st) {
        return Ok(json_resp(&json!({"on": false, "today": day, "items": [], "all": []})));
    }
    let _g = st.birthdays.lock.lock().await;
    let contacts = load_contacts(&st).await;
    let chats = if contacts.is_empty() { vec![] } else { load_chats(&st).await? };
    let (hits, sig) = find_hits(&contacts, &chats);
    let items = build_matched(&contacts, &hits, today);
    let all = build_all(&contacts, &hits, &sig, today);
    Ok(json_resp(&json!({"on": true, "today": day, "items": items, "all": all})))
}

/// GET /contacts/links: Google-Kontakt je Einzelchat (für „Kontakt bearbeiten“) – `items` [{name, resource, chats}].
pub async fn contact_links_route(st: Shared, _r: Req) -> ApiResult<Response> {
    if !enabled(&st) {
        return Ok(json_resp(&json!({"on": false, "items": []})));
    }
    let _g = st.birthdays.lock.lock().await;
    let contacts = load_tool(&st, LIST_TOOL, json!({"max_ergebnisse": 1000}), &st.birthdays.links).await;
    let chats = if contacts.is_empty() { vec![] } else { load_chats(&st).await? };
    Ok(json_resp(&json!({"on": true, "items": contact_links(&contacts, &chats)})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(name: &str, tel: &[&str], geb: Option<Value>, tage: Value, spitz: &[&str]) -> Value {
        let mut o = json!({"name": name, "telefonnummern": tel, "emails": [], "spitznamen": spitz, "besondere_tage": tage});
        if let Some(g) = geb {
            o["geburtstag"] = g;
        }
        o
    }

    fn chat(cid: &str, title: &str, phone: &str) -> Value {
        json!({"id": cid, "title": title, "people": [{"name": title, "phone": phone, "email": ""}]})
    }

    fn d(y: i32, m: u32, dd: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, dd).unwrap()
    }

    #[test]
    fn nummern() {
        for p in ["+49 176 1234567", "0176 1234567", "0049-176/1234567", "+49 0176 1234567"] {
            assert_eq!(phone_key(p), "491761234567", "{p}");
        }
        assert_eq!(name_key("  Groß-Straße! "), "gross strasse");
        assert_eq!(name_key("Lena_M"), "lena_m");
    }

    #[test]
    fn naechstes_datum() {
        let t = d(2026, 12, 5);
        assert_eq!(next_date(12, 5, t), Some(t));
        assert_eq!(next_date(1, 3, d(2026, 12, 30)), Some(d(2027, 1, 3)));
        assert_eq!(next_date(2, 29, d(2027, 1, 1)), Some(d(2027, 2, 28)));
        assert_eq!(next_date(2, 29, d(2028, 1, 1)), Some(d(2028, 2, 29)));
        assert_eq!(next_date(13, 1, t), None);
    }

    #[test]
    fn nummer_alter_reihenfolge() {
        let t = d(2026, 12, 5);
        let cs = [
            k("Paskal Muster", &["+49 176 1112223"], Some(json!({"tag": 9, "monat": 12, "jahr": 2008})), json!([]), &[]),
            k("Oma", &["07361 55555"], Some(json!({"tag": 5, "monat": 12})), json!([{"tag": 1, "monat": 1, "art": "Jahrestag"}]), &[]),
        ];
        let out = match_contacts(&cs, &[chat("wa1", "Paskal", "01761112223"), chat("wa2", "Oma Erna", "+49736155555"), chat("x", "Fremd", "+491700000000")], t);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["name"], "Oma");
        assert_eq!(out[0]["chats"], json!(["wa2"]));
        assert_eq!(out[0]["days"][0], json!({"art": "Geburtstag", "day": 5, "month": 12, "date": "2026-12-05", "in_days": 0}));
        assert_eq!(out[0]["days"][1]["date"], "2027-01-01");
        assert_eq!(out[0]["days"][1]["art"], "Jahrestag");
        assert_eq!(out[1]["days"][0]["in_days"], 4);
        assert_eq!(out[1]["days"][0]["years"], 18);
    }

    #[test]
    fn name_nur_eindeutig() {
        let t = d(2026, 12, 5);
        let g = |n: u32| Some(json!({"tag": n, "monat": 3}));
        let cs = [
            k("Lena Maier", &[], g(1), json!([]), &[]),
            k("Max", &[], g(2), json!([]), &[]),
            k("Max", &[], g(3), json!([]), &[]),
            k("Tim Roth", &[], g(4), json!([]), &["timmy"]),
        ];
        let out = match_contacts(&cs, &[chat("ig1", "lena maier", ""), chat("sc1", "Max", ""), chat("sc2", "Timmy", ""), chat("sc3", "Lena", "")], t);
        let got: Vec<(Value, Value)> = out.iter().map(|x| (x["name"].clone(), x["chats"].clone())).collect();
        assert_eq!(got.len(), 2);
        assert!(got.contains(&(json!("Lena Maier"), json!(["ig1"]))));
        assert!(got.contains(&(json!("Tim Roth"), json!(["sc2"]))));
    }

    #[test]
    fn jahre_und_mehrdeutiges() {
        let t = d(2026, 12, 5);
        let out = match_contacts(
            &[k("A", &["0170 1234567"], Some(json!({"tag": 6, "monat": 12, "jahr": 1604})), json!([]), &[])],
            &[chat("c", "A", "+491701234567")],
            t,
        );
        assert!(out[0]["days"][0].get("years").is_none() && out[0]["days"][0].get("year").is_none());
        let out = match_contacts(
            &[k("A", &["0170 1234567"], Some(json!({"tag": 6, "monat": 12, "jahr": 2024})), json!([]), &[])],
            &[chat("c", "A", "+491701234567")],
            t,
        );
        assert!(out[0]["days"][0].get("years").is_none());
        let out = match_contacts(
            &[k("A", &["0170 1234567"], Some(json!({"tag": 6, "monat": 12, "jahr": 1990.0})), json!([]), &[])],
            &[chat("c", "A", "+491701234567")],
            t,
        );
        assert!(out[0]["days"][0].get("years").is_none(), "Gleitkomma-Jahr zählt wie in Python nicht");
        let cs = [
            k("A", &["0170 1234567"], Some(json!({"tag": 6, "monat": 12})), json!([]), &[]),
            k("B", &["0170 1234567"], Some(json!({"tag": 7, "monat": 12})), json!([]), &[]),
        ];
        assert!(match_contacts(&cs, &[chat("c", "X", "+491701234567")], t).is_empty());
        let g = Some(json!({"tag": 1, "monat": 1, "jahr": 2009}));
        let cs = [k("Marie", &["+4917650135428"], g.clone(), json!([]), &[]), k("Marie", &["+49 176 50135428"], g, json!([]), &[])];
        let out = match_contacts(&cs, &[chat("c", "Marie", "+4917650135428")], t);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["chats"], json!(["c"]));
    }

    #[test]
    fn alle_kontakte_inkl_ohne_chat() {
        let t = d(2026, 12, 5);
        let g = Some(json!({"tag": 10, "monat": 12, "jahr": 2005}));
        let cs = [
            k("Marie", &["+4917650135428"], g.clone(), json!([]), &[]),
            k("Marie", &["+49 176 50135428"], g, json!([]), &[]),
            k("Onkel Klaus", &[], Some(json!({"tag": 6, "monat": 12, "jahr": 1970})), json!([]), &[]),
            k("Ohne Tag", &[], None, json!([]), &[]),
        ];
        let out = all_contacts(&cs, &[chat("wa1", "Marie", "+4917650135428")], t);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["name"], "Onkel Klaus");
        assert_eq!(out[0]["chats"], json!([]));
        assert_eq!(out[0]["days"][0]["in_days"], 1);
        assert_eq!(out[1]["name"], "Marie");
        assert_eq!(out[1]["chats"], json!(["wa1"]));
        assert_eq!(out[1]["days"][0]["in_days"], 5);
    }

    #[test]
    fn kontakt_links() {
        let kk = |name: &str, res: &str, tel: &[&str]| json!({"resource_name": res, "name": name, "emails": [], "telefonnummern": tel});
        let cs = [
            kk("Marie", "people/c1", &["+4917650135428"]),
            kk("Marie", "people/c2", &["+49 176 50135428"]),
            kk("Luka", "people/c3", &["0170 1234567"]),
            kk("Ohne", "", &["0171 9999999"]),
        ];
        let out = contact_links(&cs, &[chat("wa1", "Marie", "+4917650135428"), chat("sn1", "Luka", ""), chat("x", "?", "+491719999999"), chat("y", "Fremd", "")]);
        assert_eq!(out, vec![
            json!({"name": "Marie", "resource": "people/c1", "chats": ["wa1"]}),
            json!({"name": "Luka", "resource": "people/c3", "chats": ["sn1"]}),
        ]);
    }
}
