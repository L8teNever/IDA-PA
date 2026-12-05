//! Codes aus Mails und Chats (Umbau von `chats/app/mailcodes.py`). Eingeschaltet (Einstellungen → Bestätigungscodes → „Codes aus
//! Mails“) fragt der Dienst alle 15 s den Dienst "mail" (`MAIL_URL`) nach Posteingangs-Mails der letzten 3 Minuten und sucht darin mit
//! derselben Regel wie im Chat (`smartcopy::find_code`) nach einem Bestätigungscode. Erst Betreff + Vorschau; steht dort nur das
//! Stichwort, wird die Mail einmal ganz gelesen. Gefundenes geht als {"type": "mailcode"} an die offenen Fenster.
//! Dasselbe für Beeper-Chats, immer an: `live` gibt die Chatliste an `from_chats()`; steht in der letzten Nachricht ein Code, wird er
//! 3 Minuten gemerkt und als {"type": "code"} gemeldet. GET /codes liefert beides.
use std::collections::{HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::response::Response;
use serde_json::{json, Map, Value};

use crate::api::{json_resp, Req};
use crate::error::ApiResult;
use crate::smartcopy::{find_code, has_key_word};
use crate::state::Shared;
use crate::util::{head_chars, py_str, truthy};

/// wie lange ein Code gilt (wie CODE_MS in der Oberfläche)
const WINDOW_S: f64 = 180.0;
const POLL_S: u64 = 15;

/// Zustand (`_codes`, `_seen`)
pub struct MailCodes {
    /// Mail: Thread-ID → {"id", "code", "from", "subject", "at"}; Chat: „chat:ID|Code“ → {"chat", "code", "from", "at"} (Reihenfolge wie eingefügt)
    codes: Mutex<Vec<(String, Value)>>,
    /// „Thread-ID:Datum“ schon geprüft
    seen: Mutex<(VecDeque<String>, HashSet<String>)>,
    http: reqwest::Client,
}

impl Default for MailCodes {
    fn default() -> Self {
        Self {
            codes: Mutex::new(vec![]),
            seen: Mutex::new((VecDeque::new(), HashSet::new())),
            http: reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default(),
        }
    }
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn html_text(h: &str) -> String {
    static A: OnceLock<fancy_regex::Regex> = OnceLock::new();
    static B: OnceLock<regex::Regex> = OnceLock::new();
    static C: OnceLock<regex::Regex> = OnceLock::new();
    let a = A.get_or_init(|| fancy_regex::Regex::new(r"(?is)<(style|script|head)\b.*?</\1>").expect("Muster"));
    let b = B.get_or_init(|| regex::Regex::new(r"(?i)<br\s*/?>|</(p|div|tr|td|h\d|li)>").expect("Muster"));
    let c = C.get_or_init(|| regex::Regex::new(r"<[^>]+>").expect("Muster"));
    let h = a.replace_all(h, " ");
    let h = b.replace_all(&h, "\n");
    crate::pyhtml::unescape(&c.replace_all(&h, " "))
}

fn on(st: &Shared) -> bool {
    !st.settings.mail_url.is_empty() && crate::push::prefs(&st.store).ok().is_some_and(|p| p["mail_codes"] == json!(true))
}

fn at_of(x: &Value) -> f64 {
    x["at"].as_f64().unwrap_or(0.0)
}

pub fn current(st: &Shared) -> Vec<Value> {
    let now = st.clock.now() * 1000.0;
    let mut c = lk(&st.mailcodes.codes);
    c.retain(|(_, x)| now - at_of(x) <= WINDOW_S * 1000.0);
    let mut v: Vec<Value> = c.iter().map(|(_, x)| x.clone()).collect();
    v.sort_by(|a, b| at_of(b).total_cmp(&at_of(a)));
    v
}

fn with_type(t: &str, x: &Value) -> Value {
    let mut o = Map::new();
    o.insert("type".into(), json!(t));
    if let Some(m) = x.as_object() {
        o.extend(m.clone());
    }
    Value::Object(o)
}

/// Letzte Nachricht jedes Chats (wie in der Liste) nach einem Code durchsuchen – eigene Nachrichten zählen nicht.
pub fn from_chats(st: &Shared, items: &[Value]) {
    let now = st.clock.now() * 1000.0;
    for c in items {
        let last = c.get("last").filter(|v| v.is_object()).cloned().unwrap_or(json!({}));
        if !last.get("text").is_some_and(truthy) || last.get("mine").is_some_and(truthy) {
            continue;
        }
        let at_s = [last.get("at"), c.get("at")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
        let at = crate::history::ts(Some(&at_s)) * 1000.0;
        if at == 0.0 || now - at > WINDOW_S * 1000.0 {
            continue;
        }
        let code = find_code(&py_str(&last["text"]));
        if code.is_empty() {
            continue;
        }
        let cid = c.get("id").map(py_str).unwrap_or_default();
        let key = format!("chat:{cid}|{code}");
        let x = {
            let mut codes = lk(&st.mailcodes.codes);
            if codes.iter().any(|(k, _)| *k == key) {
                continue;
            }
            let x = json!({"chat": c.get("id").cloned().unwrap_or(Value::Null), "code": code,
                "from": c.get("title").cloned().unwrap_or(json!("")), "at": at as i64});
            codes.push((key, x.clone()));
            x
        };
        st.bus.publish(&with_type("code", &x));
    }
}

async fn check(st: &Shared) -> Result<(), String> {
    let base = st.settings.mail_url.trim_end_matches('/').to_string();
    let http = &st.mailcodes.http;
    let now = st.clock.now();
    let r = http
        .get(format!("{base}/api/v1/threads"))
        .query(&[("label", "INBOX".to_string()), ("q", format!("after:{}", (now - WINDOW_S) as i64))])
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    let d: Value = r.json().await.map_err(|e| e.to_string())?;
    for t in d.get("items").and_then(Value::as_array).into_iter().flatten() {
        let date = t.get("date").filter(|v| truthy(v)).cloned().unwrap_or(json!(0));
        let at = date.as_f64().unwrap_or(0.0) / 1000.0;
        let frm = t.get("from").and_then(Value::as_array).filter(|a| !a.is_empty()).and_then(|a| a.last()).map(py_str).unwrap_or_default();
        let id = t.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let key = format!("{}:{}", t.get("id").map_or("None".into(), crate::util::py_str_any), t.get("date").map_or("None".into(), crate::util::py_str_any));
        if id.is_empty() || now - at > WINDOW_S || frm == "Ich" {
            continue;
        }
        {
            let mut s = lk(&st.mailcodes.seen);
            if s.1.contains(&key) {
                continue;
            }
            s.1.insert(key.clone());
            s.0.push_back(key);
            if s.0.len() > 500 {
                if let Some(old) = s.0.pop_front() {
                    s.1.remove(&old);
                }
            }
        }
        let subject = t.get("subject").map(py_str).unwrap_or_default();
        let head = crate::pyhtml::unescape(&format!("{subject}\n{}", t.get("snippet").map(py_str).unwrap_or_default()));
        let mut code = find_code(&head);
        if code.is_empty() && has_key_word(&head) {
            // Stichwort da, Code steht weiter unten in der Mail
            let full = http.get(format!("{base}/api/v1/threads/{id}")).send().await.map_err(|e| e.to_string())?;
            let msgs: Vec<Value> = if full.status().is_success() {
                full.json::<Value>().await.map_err(|e| e.to_string())?.get("messages").and_then(Value::as_array).cloned().unwrap_or_default()
            } else {
                vec![]
            };
            if let Some(m) = msgs.last() {
                let txt = m
                    .get("text")
                    .filter(|v| truthy(v))
                    .map(py_str)
                    .unwrap_or_else(|| html_text(&m.get("html").filter(|v| truthy(v)).map(py_str).unwrap_or_default()));
                // Mails setzen den Code gern in eine eigene Zeile
                let body = txt.split_whitespace().collect::<Vec<_>>().join(" ");
                let lead = if txt.starts_with(char::is_whitespace) { " " } else { "" };
                let trail = if txt.ends_with(char::is_whitespace) && !body.is_empty() { " " } else { "" };
                let body = format!("{lead}{body}{trail}");
                code = find_code(&format!("{}\n{}", m.get("subject").map(py_str).unwrap_or_default(), head_chars(&body, 6000)));
            }
        }
        if !code.is_empty() {
            let x = json!({"id": t["id"], "code": code, "from": frm, "subject": t.get("subject").cloned().unwrap_or(json!("")), "at": (at * 1000.0) as i64});
            {
                let mut c = lk(&st.mailcodes.codes);
                if let Some(e) = c.iter_mut().find(|(k, _)| *k == id) {
                    e.1 = x.clone();
                } else {
                    c.push((id.clone(), x.clone()));
                }
            }
            st.bus.publish(&with_type("mailcode", &x));
        }
    }
    Ok(())
}

/// Hintergrund-Loop (`mailcodes.loop`): immer, auch wenn die App zu ist – beim Öffnen ist der Code dann schon da.
pub async fn run(st: Shared) {
    loop {
        let mut wait = POLL_S;
        if on(&st) {
            if let Err(e) = check(&st).await {
                tracing::warn!(target: "chats.mailcodes", "Codes aus Mails: {e}");
                wait = 60;
            }
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

/// Aktuelle Codes der letzten 3 Minuten: aus Chats immer, aus Mails nur wenn eingeschaltet.
pub async fn codes(st: Shared, _r: Req) -> ApiResult<Response> {
    let mail = on(&st);
    let items: Vec<Value> = current(&st).into_iter().filter(|x| x.get("chat").is_some() || mail).collect();
    Ok(json_resp(&json!({"items": items})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html() {
        assert!(html_text("<style>.a{color:#123456}</style><p>Code: 7788</p>").contains("Code: 7788"));
        assert!(!html_text("<style>.a{color:#123456}</style><p>x</p>").contains("123456"));
    }
}
