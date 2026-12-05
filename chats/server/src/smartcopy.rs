//! Smart Copy (Umbau von `chats/app/smartcopy.py`): „Text kopieren“ im Nachrichten-Menü gedrückt halten → die Nachricht wird in alles
//! zerlegt, was man einzeln kopieren könnte (Bestätigungscode, E-Mail-Adresse, Telefonnummer, Adresse, Link, IBAN, Datum, Uhrzeit,
//! Betrag, Bestell-/Sendungsnummer …), jedes mit einem Tipp kopierbar.
//! Zwei Wege: `local_items()` erkennt das Wichtigste ohne KI (sofort), Claude Haiku (über IDA, `IDA_URL`) versteht mehr und benennt es.
//! Haikus Antwort zählt nur, wenn der Wert WÖRTLICH in der Nachricht steht. Das Ergebnis ist die Vereinigung beider; ohne Haiku bleibt
//! die einfache Erkennung.
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::response::Response;
use fancy_regex::Regex as FRegex;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};

use crate::api::{json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::state::Shared;
use crate::util::{head_chars, py_strip};

pub const TYPES: [&str; 11] = ["code", "email", "phone", "address", "link", "iban", "date", "time", "amount", "number", "other"];
/// Werte, bei denen nur die Ziffern/Zeichen zählen (Leerzeichen, Bindestriche dürfen anders stehen)
const DIGITS: [&str; 4] = ["phone", "code", "iban", "number"];
const MAX_ITEMS: usize = 20;
const MAX_VALUE: usize = 300;
const CACHE_TTL: f64 = 3600.0;
const CACHE_MAX: usize = 200;
const HAIKU_TIMEOUT: u64 = 60;

pub fn label(kind: &str) -> &'static str {
    match kind {
        "code" => "Code",
        "email" => "E-Mail",
        "phone" => "Telefon",
        "address" => "Adresse",
        "link" => "Link",
        "iban" => "IBAN",
        "date" => "Datum",
        "time" => "Uhrzeit",
        "amount" => "Betrag",
        "number" => "Nummer",
        _ => "Sonstiges",
    }
}

fn type_idx(kind: &str) -> usize {
    TYPES.iter().position(|t| *t == kind).unwrap_or(TYPES.len())
}

// ---------------- einfache Erkennung (ohne KI) ----------------
pub const KEY: &str = r"(?:\w*code|\w*kode|pin|tan|otp|kennwort|passwort|password|token|verifizierung\w*|bestätigung\w*|verification|confirmation)";
const CODE_VAL: &str = r"(?:[A-Z]-\d{4,8}|\d{3}[ -]\d{3}|\d{4,8})";
const MONTHS: &str = r"(?:Jan(?:uar|\.)?|Feb(?:ruar|\.)?|März|Mär\.|Apr(?:il|\.)?|Mai|Juni?|Juli?|Aug(?:ust|\.)?|Sep(?:t(?:ember)?|\.)?|Okt(?:ober|\.)?|Nov(?:ember|\.)?|Dez(?:ember|\.)?)";

macro_rules! rx {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static FRegex {
            static R: OnceLock<FRegex> = OnceLock::new();
            R.get_or_init(|| FRegex::new(&$pat).expect("Muster"))
        }
    };
}

rx!(email_rx, r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+");
rx!(url_rx, r#"(?i)(?:https?://|www\.)[^\s<>"')\]]+"#);
rx!(
    phone_rx,
    concat!(
        r"(?<![\w@.])(?:\+|00)\d{1,3}[\s().\/-]*\d(?:[\s().\/-]?\d){5,13}(?!\d)",
        r"|(?<![\w@.+])0\d{1,5}[\s\/-]\d(?:[\s\/-]?\d){3,10}(?!\d)",
        r"|(?<![\w@.+])0\d{9,13}(?!\d)"
    )
);
rx!(iban_rx, r"\b[A-Z]{2}\d{2}(?: ?[A-Z0-9]{4}){3,7}(?: ?[A-Z0-9]{1,3})?\b");
rx!(code_after_rx, format!(r"(?i)\b{KEY}\b[^\d\n]{{0,30}}?(?<![\w-])({CODE_VAL})(?![\w])"));
rx!(code_before_rx, format!(r"(?i)(?<![\w-])({CODE_VAL})(?![\w])[^\n\d]{{0,40}}?\b{KEY}\b"));
rx!(
    street_rx,
    concat!(
        r"\b[A-ZÄÖÜ][\wäöüß.-]*(?:[Ss]traße|[Ss]trasse|[Ss]tr\.|[Ww]eg|[Pp]latz|[Aa]llee|[Gg]asse|[Rr]ing|[Dd]amm|[Uu]fer|[Cc]haussee|[Pp]fad)\s+\d{1,4}\s?[a-zA-Z]?\b",
        r"(?:,?\s+\d{5}\s+[A-ZÄÖÜ][\wäöüß-]+(?:\s[A-ZÄÖÜ][\wäöüß-]+)?)?"
    )
);
rx!(date_rx, format!(r"(?<![\d.])(?:\d{{1,2}}\.\d{{1,2}}\.(?:\d{{4}}|\d{{2}})?|\d{{4}}-\d{{2}}-\d{{2}}|\d{{1,2}}\.\s?{MONTHS}(?:\s\d{{4}})?)(?![\d])"));
rx!(time_rx, r"(?<![\d:.])(?:[01]?\d|2[0-3])(?::[0-5]\d(?::[0-5]\d)?(?:\s?Uhr)?|\s?Uhr)(?![\d:])");
rx!(amount_rx, r"(?:[€$£]\s?\d[\d.,]*|(?<![\w.,])\d[\d.]*(?:,\d{1,2})?\s?(?:€|EUR\b|Euro\b|\$|USD\b|CHF\b|£))");
// in Blöcken geschrieben (Kontonummer, Seriennummer): eine Zeile, nicht vier
rx!(grouped_rx, r"(?<![\w-])[A-Z]{0,2}\d{2,6}(?: [A-Z0-9]{2,6}){2,}(?![\w])");
// Bestell-, Rechnungs-, Sendungsnummern, Kennungen
rx!(number_rx, r"(?<![\w-])(?=[\w-]*\d)[A-Za-z0-9]+(?:[-/][A-Za-z0-9]+)*(?![\w])");
rx!(key_word_rx, format!(r"(?i)\b{KEY}\b"));

/// `CODE_AFTER.search(text) or CODE_BEFORE.search(text)` → Code (Gruppe 1, ohne Leerraum außen), sonst leer.
pub fn find_code(text: &str) -> String {
    for r in [code_after_rx(), code_before_rx()] {
        if let Ok(Some(c)) = r.captures(text) {
            if let Some(g) = c.get(1) {
                return g.as_str().trim().to_string();
            }
        }
    }
    String::new()
}

/// `KEY_RE.search(text)`: steht ein Code-Stichwort im Text?
pub fn has_key_word(text: &str) -> bool {
    key_word_rx().is_match(text).unwrap_or(false)
}

fn digit_count(s: &str) -> usize {
    s.chars().filter(|c| c.is_numeric()).count()
}

pub fn iban_ok(s: &str) -> bool {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase();
    let n = t.chars().count();
    if !(15..=34).contains(&n) {
        return false;
    }
    let mut rem: u64 = 0;
    for c in t.chars().skip(4).chain(t.chars().take(4)) {
        let Some(d) = c.to_digit(36) else { return false };
        for ch in d.to_string().chars() {
            rem = (rem * 10 + u64::from(ch.to_digit(10).unwrap_or(0))) % 97;
        }
    }
    rem == 1
}

/// Alles Kopierbare ohne KI: [{type, label, value}] in der Reihenfolge von TYPES. Jede Stelle im Text zählt nur einmal.
pub fn local_items(text: &str) -> Vec<Value> {
    let mut taken: Vec<(usize, usize)> = vec![];
    let mut found: Vec<Value> = vec![];
    let mut add = |kind: &str, a: usize, b: usize, s: &str, taken: &mut Vec<(usize, usize)>| {
        if taken.iter().any(|(x, y)| a < *y && *x < b) {
            return;
        }
        taken.push((a, b));
        let v = s.trim().trim_end_matches(['.', ',', ';', ':', '!', '?', ')']);
        found.push(json!({"type": kind, "label": label(kind), "value": v}));
    };
    let all = |r: &FRegex| -> Vec<fancy_regex::Captures<'_>> { r.captures_iter(text).filter_map(Result::ok).collect() };
    for c in all(email_rx()) {
        let m = c.get(0).expect("0");
        add("email", m.start(), m.end(), m.as_str(), &mut taken);
    }
    for c in all(url_rx()) {
        let m = c.get(0).expect("0");
        // nicht der Teil nach dem @ einer E-Mail-Adresse
        if !taken.iter().any(|(a, b)| m.start() >= *a && m.end() <= *b) {
            add("link", m.start(), m.end(), m.as_str(), &mut taken);
        }
    }
    for c in all(iban_rx()) {
        let m = c.get(0).expect("0");
        if iban_ok(m.as_str()) {
            add("iban", m.start(), m.end(), m.as_str(), &mut taken);
        }
    }
    for r in [code_after_rx(), code_before_rx()] {
        for c in all(r) {
            if let Some(m) = c.get(1) {
                add("code", m.start(), m.end(), m.as_str(), &mut taken);
            }
        }
    }
    for c in all(street_rx()) {
        let m = c.get(0).expect("0");
        add("address", m.start(), m.end(), m.as_str(), &mut taken);
    }
    for (kind, r) in [("date", date_rx()), ("time", time_rx()), ("amount", amount_rx())] {
        for c in all(r) {
            let m = c.get(0).expect("0");
            add(kind, m.start(), m.end(), m.as_str(), &mut taken);
        }
    }
    for c in all(phone_rx()) {
        let m = c.get(0).expect("0");
        if (7..=15).contains(&digit_count(m.as_str())) {
            add("phone", m.start(), m.end(), m.as_str(), &mut taken);
        }
    }
    for c in all(grouped_rx()) {
        let m = c.get(0).expect("0");
        if digit_count(m.as_str()) >= 8 {
            add("number", m.start(), m.end(), m.as_str(), &mut taken);
        }
    }
    // was sonst noch nach Nummer aussieht: mind. 4 Ziffern, oder Buchstaben + Ziffern gemischt (AB12-9XY)
    for c in all(number_rx()) {
        let m = c.get(0).expect("0");
        let v = m.as_str();
        let d = digit_count(v);
        if d >= 4 || (d >= 2 && v.chars().any(|c| c.is_ascii_alphabetic()) && v.chars().count() >= 5) {
            add("number", m.start(), m.end(), v, &mut taken);
        }
    }
    found.sort_by_key(|x| type_idx(x["type"].as_str().unwrap_or("")));
    found
}

// ---------------- Haiku ----------------
fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn alnum(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric() || *c == '_').collect::<String>().to_lowercase()
}

/// Steht der Wert wörtlich in der Nachricht? Codes, Nummern und IBANs müssen als ganze Zahl dastehen (nicht als Stück einer längeren) –
/// dort dürfen nur Leerzeichen, Bindestriche, Punkte, Schrägstriche oder Klammern anders stehen. Alles andere muss als Text enthalten sein.
pub fn present(value: &str, kind: &str, text: &str) -> bool {
    if DIGITS.contains(&kind) {
        let chars = alnum(value);
        if chars.chars().count() < 4 {
            return false;
        }
        let sep = r"[\s.\-/()]*";
        let body = chars.chars().map(|c| fancy_regex::escape(&c.to_string()).into_owned()).collect::<Vec<_>>().join(sep);
        return FRegex::new(&format!(r"(?i)(?<![\w]){body}(?![\w])")).is_ok_and(|r| r.is_match(text).unwrap_or(false));
    }
    squash(text).contains(&squash(value))
}

/// Antwort des Modells (JSON-Array) → geprüfte Einträge; None, wenn sie sich nicht lesen lässt.
pub fn parse_haiku(raw: &str, text: &str) -> Option<Vec<Value>> {
    static FENCE: OnceLock<regex::Regex> = OnceLock::new();
    let fence = FENCE.get_or_init(|| regex::Regex::new(r"(?m)^```(?:json)?|```$").expect("Muster"));
    let cleaned = fence.replace_all(py_strip(raw), "").into_owned();
    let raw = py_strip(&cleaned);
    let (a, b) = (raw.find('[')?, raw.rfind(']')?);
    if b < a {
        return None;
    }
    let arr: Value = serde_json::from_str(&raw[a..=b]).ok()?;
    let arr = arr.as_array()?;
    let mut out = vec![];
    for x in arr {
        let Some(v) = x.as_object().and_then(|o| o.get("value")).and_then(Value::as_str) else { continue };
        let kind = x.get("type").and_then(Value::as_str).filter(|t| TYPES.contains(t)).unwrap_or("other");
        let mut value = py_strip(v);
        if kind == "link" {
            value = value.trim_end_matches(['.', ',', ';', ':', '!', '?', ')']);
        }
        let lab = x.get("label").and_then(Value::as_str).unwrap_or("");
        if !value.is_empty() && value.chars().count() <= MAX_VALUE && present(value, kind, text) {
            let l = head_chars(py_strip(lab), 60);
            out.push(json!({"type": kind, "label": if l.is_empty() { label(kind) } else { l }, "value": value}));
        }
    }
    Some(out)
}

pub fn model_name(m: &str) -> String {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    let r = R.get_or_init(|| regex::Regex::new(r"^claude-([a-z]+)-(\d+)(?:-(\d+))?$").expect("Muster"));
    match r.captures(m) {
        Some(c) => {
            let name = &c[1];
            let cap = name[..1].to_uppercase() + &name[1..];
            format!("Claude {cap} {}", &c[2]) + &c.get(3).map(|x| format!(".{}", x.as_str())).unwrap_or_default()
        }
        None if m.is_empty() => "Haiku".into(),
        None => m.to_string(),
    }
}

/// Zustand (`_http`, `_cache`)
pub struct SmartCopy {
    http: reqwest::Client,
    cache: Mutex<Vec<(String, f64, Value)>>,
}

impl Default for SmartCopy {
    fn default() -> Self {
        Self { http: reqwest::Client::builder().timeout(Duration::from_secs(HAIKU_TIMEOUT)).build().unwrap_or_default(), cache: Mutex::new(vec![]) }
    }
}

async fn ask_haiku(st: &Shared, text: &str) -> Option<(Vec<Value>, String)> {
    let url = st.settings.ida_url.trim_end_matches('/');
    if url.is_empty() {
        return None;
    }
    let r = st.smartcopy.http.post(format!("{url}/api/v1/smartcopy/haiku")).json(&json!({"text": text})).send().await.ok()?;
    let d: Value = if r.status().as_u16() == 200 { r.json().await.ok()? } else { json!({}) };
    if !d.get("ok").is_some_and(crate::util::truthy) {
        return None;
    }
    let items = parse_haiku(d.get("text").and_then(Value::as_str).unwrap_or(""), text)?;
    Some((items, model_name(d.get("model").and_then(Value::as_str).unwrap_or(""))))
}

/// Haikus Einträge zuerst (mit ihren Namen), dazu was die einfache Erkennung zusätzlich fand; gleiche Werte nur einmal; nach Art sortiert.
pub fn merge(first: &[Value], second: &[Value]) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<Value> = vec![];
    for x in first.iter().chain(second) {
        let (t, v) = (x["type"].as_str().unwrap_or(""), x["value"].as_str().unwrap_or(""));
        let k = if DIGITS.contains(&t) { alnum(v) } else { squash(v) };
        if !k.is_empty() && seen.insert(k) {
            out.push(x.clone());
        }
    }
    out.sort_by_key(|x| type_idx(x["type"].as_str().unwrap_or("")));
    out.truncate(MAX_ITEMS);
    out
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// {items: [{type, label, value}], engine: "haiku" | "lokal", model}. Mit fast nur die einfache Erkennung.
pub async fn smartcopy(st: Shared, r: Req) -> ApiResult<Response> {
    let b: Value = crate::error::parse_body(&r.body)?;
    if !b.is_object() {
        return Err(ApiError::validation(vec![
            json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": b}),
        ]));
    }
    let mut errs = vec![];
    let text = match b.get("text") {
        None => {
            errs.push(json!({"type": "missing", "loc": ["body", "text"], "msg": "Field required", "input": b}));
            String::new()
        }
        Some(Value::String(s)) if s.chars().count() > 4000 => {
            errs.extend(ApiError::str_too_long(&[json!("body"), json!("text")], 4000, &json!(s)).detail.as_array().cloned().unwrap_or_default());
            String::new()
        }
        Some(Value::String(s)) => s.clone(),
        Some(v) => {
            errs.push(json!({"type": "string_type", "loc": ["body", "text"], "msg": "Input should be a valid string", "input": v}));
            String::new()
        }
    };
    let fast = match b.get("fast") {
        None => false,
        Some(v) => match crate::api::lax_bool(v, &["body", "fast"]) {
            Ok(x) => x,
            Err(e) => {
                errs.extend(e.detail.as_array().cloned().unwrap_or_default());
                false
            }
        },
    };
    if !errs.is_empty() {
        return Err(ApiError::validation(errs));
    }
    let text = py_strip(&text).to_string();
    if text.is_empty() {
        return Err(ApiError::new(400, "Kein Text"));
    }
    let mut local = local_items(&text);
    local.truncate(MAX_ITEMS);
    let lokal = || json_resp(&json!({"items": local, "engine": "lokal", "model": ""}));
    if fast {
        return Ok(lokal());
    }
    let key = hex::encode(Sha1::digest(text.as_bytes()));
    let now = st.clock.now();
    if let Some((_, t, v)) = lk(&st.smartcopy.cache).iter().find(|(k, _, _)| *k == key) {
        if now - t < CACHE_TTL {
            return Ok(json_resp(v));
        }
    }
    // Haiku nicht erreichbar oder am Limit: die einfache Erkennung genügt, und beim nächsten Mal wird neu gefragt
    let Some((items, model)) = ask_haiku(&st, &text).await else { return Ok(lokal()) };
    let res = json!({"items": merge(&items, &local_items(&text)), "engine": "haiku", "model": model});
    let mut c = lk(&st.smartcopy.cache);
    if let Some(e) = c.iter_mut().find(|(k, _, _)| *k == key) {
        *e = (key, now, res.clone());
    } else {
        if c.len() >= CACHE_MAX {
            c.remove(0);
        }
        c.push((key, now, res.clone()));
    }
    Ok(json_resp(&res))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wortlaut_pruefung() {
        assert!(present("0711 123456", "phone", "ruf 0711-123456 an") && present("g-123456", "code", "Code G-123456"));
        assert!(!present("0711 999999", "phone", "ruf 0711 123456 an") && !present("x@y.de", "email", "mail an a@b.de"));
        assert!(!present("12", "code", "Code 123456") && !present("3456", "code", "Code 123456") && !present("1234", "phone", "Tel 991234"));
        assert!(present("0711 123 456", "phone", "ruf 0711 123456 an") && present("+49 151 12345678", "phone", "Tel: +49 151 12345678."));
        assert!(present("Gartenweg 4", "address", "Lager am gartenweg  4, Stuttgart"));
        assert_eq!(model_name("claude-haiku-5-5"), "Claude Haiku 5.5");
        assert_eq!(model_name("claude-sonnet-5"), "Claude Sonnet 5");
        assert_eq!(model_name("x"), "x");
        assert_eq!(model_name(""), "Haiku");
    }

    #[test]
    fn codes_und_iban() {
        assert_eq!(find_code("Dein Bestätigungscode: 482913"), "482913");
        assert_eq!(find_code("123 456 ist dein Code"), "123 456");
        assert_eq!(find_code("Rechnung Nr. 2026 vom Mai"), "");
        assert!(iban_ok("DE89 3704 0044 0532 0130 00") && !iban_ok("DE00 1234 5678 9012 3456 78"));
        assert!(parse_haiku("Hier: nichts", "x").is_none() && parse_haiku("[1, 2", "x").is_none());
        assert_eq!(parse_haiku("```json\n[]\n```", "x"), Some(vec![]));
    }
}
