//! „Später antworten“ und „Warte auf Antwort“ (neu in Rust, kein Gegenstück in Python): ein Chat kann in genau einer der beiden Listen stehen.
//! Gesetzt wird per Wischen auf der Startseite oder im Chat-Menü, gilt auf allen Geräten.
//!
//! - `later`: du willst noch antworten. Die App nimmt den Chat heraus, sobald nach `at` eine eigene Nachricht kommt (auch direkt in WhatsApp & Co.).
//! - `wait`: du wartest auf eine Antwort. Kommt nach `at` eine fremde Nachricht, zeigt die App sie oben; heraus kommt der Chat, wenn du ihn danach öffnest.
//!
//! Der Dienst merkt sich Art, Zeitpunkt, Titel/Netzwerk (für nicht geladene Chats) und den Text, auf den du wartest. Das Ausrechnen macht die App.
//!
//! Gelesen-Meldung (`run`): Für Chats in `wait` schaut der Dienst regelmäßig nach der Lesebestätigung deiner letzten Nachricht und meldet sie einmal
//! aufs Handy. Der Chat bleibt dabei auf der Liste. Schreibst du danach noch etwas, wird auch dessen Lesen gemeldet. War die Nachricht beim
//! Eintragen schon gelesen, kommt keine Meldung. Geht nur, wo das Netzwerk Lesebestätigungen liefert und die Person sie nicht abgeschaltet hat.
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::response::Response;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::shape::{gb, gs, is_system, plain, seen_by, upper};
use crate::api::{check_ids, db, json_resp, list, messages, ApiResult, Req};
use crate::error::ApiError;
use crate::state::Shared;
use crate::util::{head_chars, iso_to_ts, py_str, py_strip, truthy};

pub const KINDS: [&str; 2] = ["later", "wait"];

/// Alle Einträge, neueste zuerst: `[{id, kind, at, title, network, text, read_msg, read_at}]` (Zeiten in Sekunden).
/// `read_msg`: Zeit der eigenen Nachricht, die gelesen wurde (sonst null oder 0), `read_at`: wann.
pub fn items(st: &Shared) -> Result<Vec<Value>, rusqlite::Error> {
    let g = st.store.db.lock();
    let mut s = g.prepare("SELECT chat, kind, at, title, network, text, read_msg, read_at FROM chat_flags ORDER BY at DESC")?;
    let opt = |r: &rusqlite::Row<'_>, i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
    let rows = s.query_map([], |r| {
        Ok(json!({"id": r.get::<_, String>(0)?, "kind": opt(r, 1)?, "at": r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                  "title": opt(r, 3)?, "network": opt(r, 4)?, "text": opt(r, 5)?,
                  "read_msg": r.get::<_, Option<f64>>(6)?, "read_at": r.get::<_, Option<f64>>(7)?}))
    })?;
    rows.collect()
}

fn list_resp(st: &Shared) -> ApiResult<Response> {
    Ok(json_resp(&json!({"items": items(st)?})))
}

pub async fn get_flags(st: Shared, _r: Req) -> ApiResult<Response> {
    list_resp(&st)
}

#[derive(Deserialize)]
struct FlagIn {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    network: String,
    #[serde(default)]
    text: String,
}

/// `PUT /api/v1/chats/{chat_id}/flag` `{kind: "later"|"wait"|"", title, network, text}` – leere Art nimmt den Chat heraus.
pub async fn put_flag(st: Shared, r: Req) -> ApiResult<Response> {
    let b: FlagIn = r.json()?;
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    if !b.kind.is_empty() && !KINDS.contains(&b.kind.as_str()) {
        return Err(ApiError::new(400, "Unbekannte Liste"));
    }
    {
        let g = st.store.db.lock();
        if b.kind.is_empty() {
            g.execute("DELETE FROM chat_flags WHERE chat=?", [&chat_id])?;
        } else {
            g.execute(
                "INSERT OR REPLACE INTO chat_flags (chat, kind, at, title, network, text) VALUES (?,?,?,?,?,?)",
                params![chat_id, b.kind, st.clock.now(), head_chars(&b.title, 200), head_chars(&b.network, 60), head_chars(&b.text, 300)],
            )?;
        }
    }
    st.bus.publish(&json!({"type": "flags"}));
    list_resp(&st)
}

// ---------------- Gelesen-Meldung für „Warte auf Antwort“ ----------------
const TICK_S: u64 = 10;
const DAY_S: f64 = 86400.0;

/// So lange bis zum nächsten Nachsehen: am ersten Tag nach der letzten Nachricht oft, danach seltener.
fn every_s(age: f64) -> f64 {
    if age < DAY_S {
        45.0
    } else {
        180.0
    }
}

#[derive(Debug, PartialEq)]
pub enum Step {
    /// nichts Neues
    Keep,
    /// erste Prüfung, noch ungelesen
    Checked,
    /// gelesen; `tell`: jetzt melden (sonst nur merken, weil es schon beim Eintragen gelesen war)
    Read { msg: f64, at: f64, who: String, text: String, chat: String, tell: bool },
    /// Antwort kam und du hast schon zurückgeschrieben (z. B. direkt in WhatsApp): fertig gewartet
    Done,
}

fn ts(m: &Value) -> f64 {
    iso_to_ts(gs(m, "timestamp")).unwrap_or(0.0)
}

/// Was ist mit einem wartenden Chat zu tun? `msgs`: Beepers Nachrichten mit ihrem Chat, Reihenfolge egal. `read_msg`: siehe `db.rs`.
pub fn decide(msgs: &[(String, Value)], flag_at: f64, read_msg: Option<f64>, now: f64) -> Step {
    let real: Vec<&(String, Value)> =
        msgs.iter().filter(|(_, m)| m.is_object() && upper(m, "type") != "REACTION" && !is_system(m) && !gb(m, "isDeleted") && ts(m) > 0.0).collect();
    let last = |mine: bool| real.iter().filter(|(_, m)| gb(m, "isSender") == mine).max_by(|a, b| ts(&a.1).total_cmp(&ts(&b.1)));
    let own = last(true);
    if let Some((_, other)) = last(false).filter(|(_, m)| ts(m) > flag_at) {
        // Antwort ist da: die hat ihre eigene Meldung, und die App zeigt „Antwort da“
        return if own.is_some_and(|(_, m)| ts(m) > ts(other)) { Step::Done } else { Step::Keep };
    }
    let unread = if read_msg.is_none() { Step::Checked } else { Step::Keep };
    let Some((chat, m)) = own else { return unread };
    let msg = ts(m);
    if read_msg.is_some_and(|r| msg <= r) {
        return Step::Keep;
    }
    let me: HashSet<String> = real.iter().filter(|(_, x)| gb(x, "isSender") && gb(x, "senderID")).map(|(_, x)| py_str(&x["senderID"])).collect();
    let names: HashMap<String, String> = msgs
        .iter()
        .filter(|(_, x)| !gb(x, "isSender") && gb(x, "senderID") && gb(x, "senderName"))
        .map(|(_, x)| (py_str(&x["senderID"]), py_str(&x["senderName"])))
        .collect();
    let seen = seen_by(m, &me, &names);
    let Some(first) = seen.first() else { return unread };
    let at = first["at"].as_str().and_then(iso_to_ts);
    let tell = match at {
        Some(t) => t > flag_at,
        None => read_msg.is_some() || msg > flag_at, // ohne Zeitpunkt: neu ist es nur, wenn es vorher noch ungelesen war
    };
    Step::Read { msg, at: at.unwrap_or(now), who: gs(first, "name").to_string(), text: plain(gs(m, "text")), chat: chat.clone(), tell }
}

struct Wait {
    chat: String,
    at: f64,
    title: String,
    read_msg: Option<f64>,
}

fn waiting(s: &crate::store::Store) -> Result<Vec<Wait>, rusqlite::Error> {
    let g = s.db.lock();
    let mut q = g.prepare("SELECT chat, at, title, read_msg FROM chat_flags WHERE kind='wait'")?;
    let rows = q.query_map([], |r| {
        Ok(Wait {
            chat: r.get(0)?,
            at: r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
            title: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            read_msg: r.get(3)?,
        })
    })?;
    rows.collect()
}

/// Ein wartender Chat; → Alter der letzten Nachricht in Sekunden.
async fn check(st: &Shared, w: &Wait) -> ApiResult<f64> {
    let (st2, id) = (st.clone(), w.chat.clone());
    let (key, mut ids) = db(st, move |s| {
        let key = s.group_of(&id).ok().flatten().filter(|g| !g.is_empty()).unwrap_or(id);
        let ids = messages::group_members(&st2, &key);
        (key, ids)
    })
    .await;
    if ids.is_empty() {
        ids.push(w.chat.clone());
    }
    ids.retain(|c| c != "ida" && !c.starts_with("untis:") && !c.starts_with("kept:"));
    let (mut msgs, mut err, mut ok) = (vec![], None, ids.is_empty());
    for c in ids {
        match messages::fetch_messages(st, &c, "", "before", false).await {
            Ok(d) => {
                ok = true;
                let d = messages::add_receipts(st, &c, d).await;
                msgs.extend(d["items"].as_array().into_iter().flatten().map(|m| (c.clone(), m.clone())));
            }
            Err(e) => err = Some(e),
        }
    }
    if let Some(e) = err.filter(|_| !ok) {
        return Err(e);
    }
    let now = st.clock.now();
    let age = now - msgs.iter().map(|(_, m)| ts(m)).fold(w.at, f64::max);
    let step = decide(&msgs, w.at, w.read_msg, now);
    let (chat, flag_at) = (w.chat.clone(), w.at);
    // nur, wenn der Eintrag noch derselbe ist (inzwischen herausgenommen oder neu gesetzt: nichts tun)
    let write = |sql: &'static str, vals: Vec<f64>| {
        let mut p: Vec<rusqlite::types::Value> = vals.into_iter().map(Into::into).collect();
        p.extend([chat.into(), flag_at.into()]);
        db(st, move |s| s.db.lock().execute(sql, rusqlite::params_from_iter(p)))
    };
    match step {
        Step::Keep => {}
        Step::Checked => {
            write("UPDATE chat_flags SET read_msg=0 WHERE chat=? AND at=? AND kind='wait'", vec![]).await?;
        }
        Step::Done => {
            if write("DELETE FROM chat_flags WHERE chat=? AND at=? AND kind='wait'", vec![]).await? > 0 {
                st.bus.publish(&json!({"type": "flags"}));
            }
        }
        Step::Read { msg, at, who, text, chat: from, tell } => {
            if write("UPDATE chat_flags SET read_msg=?, read_at=? WHERE chat=? AND at=? AND kind='wait'", vec![msg, at]).await? > 0 {
                st.bus.publish(&json!({"type": "flags"}));
                if tell {
                    notify(st, w, &key, &from, &who, &text, at).await?;
                }
            }
        }
    }
    Ok(age)
}

async fn notify(st: &Shared, w: &Wait, key: &str, from: &str, who: &str, text: &str, at: f64) -> ApiResult<()> {
    let (mutes, metas, names) = db(st, |s| Ok::<_, crate::store::StoreError>((s.mutes()?, s.metas()?, s.chat_names()?))).await?;
    if [key, from, &w.chat].iter().any(|c| mutes.contains_key(*c)) {
        return Ok(());
    }
    let meta = metas.get(key);
    let title =
        [meta.map(|m| &m.name), names.get(from), Some(&w.title)].into_iter().flatten().find(|n| !n.is_empty()).cloned().unwrap_or_else(|| "Chats".into());
    let group = list::rest_chats(st)
        .await
        .unwrap_or_default()
        .iter()
        .any(|c| ["id", "localChatID"].iter().any(|k| c.get(*k).is_some_and(|v| truthy(v) && py_str(v) == from)) && gs(c, "type") == "group");
    let did = match (group, who.is_empty()) {
        (false, _) => "Hat deine Nachricht gelesen".to_string(),
        (true, true) => "Jemand hat deine Nachricht gelesen".to_string(),
        (true, false) => format!("{who} hat deine Nachricht gelesen"),
    };
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let short = head_chars(&line, 120);
    let body = match py_strip(short) {
        "" => did,
        t => format!("{did}: „{t}{}“", if short.len() < line.len() { "…" } else { "" }),
    };
    let av = meta.map(|m| m.avatar.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| from.to_string());
    let iso = chrono::DateTime::from_timestamp(at as i64, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    st.bus.publish(&json!({"type": "waitread", "id": key, "title": title, "who": if group { who } else { "" }, "group": group})); // offene App: Hinweis oben
    crate::push::new_note(st, key);
    crate::push::send(st, &json!({"type": "read", "chat": key, "from": from, "title": head_chars(&title, 80), "body": body, "unread": 0, "at": iso, "av": av}))
        .await;
    Ok(())
}

/// Alle fälligen wartenden Chats einmal prüfen. `due`: Chat → (Zeitpunkt des Eintrags, nächste Prüfung).
pub async fn round(st: &Shared, due: &mut HashMap<String, (f64, f64)>) {
    let all = match db(st, waiting).await {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(target: "chats.flags", "Warteliste nicht lesbar: {e}");
            return;
        }
    };
    due.retain(|c, _| all.iter().any(|w| &w.chat == c));
    for w in &all {
        if due.get(&w.chat).is_some_and(|(at, next)| *at == w.at && st.clock.now() < *next) {
            continue;
        }
        let wait = match check(st, w).await {
            Ok(age) => every_s(age),
            Err(e) => {
                tracing::debug!(target: "chats.flags", "Gelesen-Prüfung: {}", crate::util::py_str_any(&e.detail)); // Beeper aus: später wieder
                60.0
            }
        };
        due.insert(w.chat.clone(), (w.at, st.clock.now() + wait));
    }
}

pub async fn run(st: Shared) {
    let mut due = HashMap::new();
    loop {
        round(&st, &mut due).await;
        tokio::time::sleep(Duration::from_secs(TICK_S)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: f64 = 1_800_000_000.0;

    fn iso(t: f64) -> String {
        chrono::DateTime::from_timestamp(t as i64, 0).unwrap().format("%Y-%m-%dT%H:%M:%SZ").to_string()
    }
    fn m(mine: bool, t: f64, seen: Value) -> (String, Value) {
        let id = if mine { "@me:x" } else { "@max:x" };
        ("c".into(), json!({"id": "1", "type": "TEXT", "text": "Hi", "isSender": mine, "senderID": id, "senderName": "Max", "timestamp": iso(T + t), "seen": seen}))
    }
    fn told(s: &Step) -> Option<bool> {
        if let Step::Read { tell, .. } = s {
            Some(*tell)
        } else {
            None
        }
    }

    #[test]
    fn gelesen_nur_einmal_und_nur_neu() {
        let d = |v: &[(String, Value)], r| decide(v, T, r, T + 500.0);
        let alt = m(false, -100.0, json!(null));
        // ungelesen
        assert_eq!(d(&[alt.clone(), m(true, -10.0, json!({}))], None), Step::Checked);
        assert_eq!(d(&[alt.clone(), m(true, -10.0, json!({}))], Some(0.0)), Step::Keep);
        assert_eq!(d(&[], None), Step::Checked);
        // eigene Bestätigung zählt nicht
        assert_eq!(d(&[m(true, -10.0, json!({"@me:x": iso(T + 5.0)}))], Some(0.0)), Step::Keep);
        // nach dem Eintragen gelesen: melden, mit Namen
        let s = d(&[alt.clone(), m(true, -10.0, json!({"@max:x": iso(T + 5.0)}))], None);
        assert_eq!(s, Step::Read { msg: T - 10.0, at: T + 5.0, who: "Max".into(), text: "Hi".into(), chat: "c".into(), tell: true });
        // schon gemeldet; danach eine neue Nachricht: deren Lesen wieder
        assert_eq!(d(&[m(true, -10.0, json!({"@max:x": iso(T + 5.0)}))], Some(T - 10.0)), Step::Keep);
        assert_eq!(told(&d(&[m(true, -10.0, json!({"@max:x": true})), m(true, 20.0, json!({"@max:x": true}))], Some(T - 10.0))), Some(true));
        // beim Eintragen schon gelesen: still
        assert_eq!(told(&d(&[m(true, -10.0, json!({"@max:x": iso(T - 5.0)}))], None)), Some(false));
        assert_eq!(told(&d(&[m(true, -10.0, json!({"@max:x": true}))], None)), Some(false));
        assert_eq!(told(&d(&[m(true, -10.0, json!({"@max:x": true}))], Some(0.0))), Some(true));
    }

    #[test]
    fn antwort_geht_vor() {
        let d = |v: &[(String, Value)]| decide(v, T, Some(0.0), T + 500.0);
        let own = m(true, -10.0, json!({"@max:x": iso(T + 5.0)}));
        assert_eq!(d(&[own.clone(), m(false, 10.0, json!(null))]), Step::Keep);
        assert_eq!(d(&[own.clone(), m(false, 10.0, json!(null)), m(true, 20.0, json!({}))]), Step::Done);
        // eine Reaktion ist keine Antwort
        let mut r = m(false, 10.0, json!(null));
        r.1["type"] = json!("REACTION");
        assert_eq!(told(&d(&[own, r])), Some(true));
    }
}
