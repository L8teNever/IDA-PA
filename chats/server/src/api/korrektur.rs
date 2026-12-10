//! Tippfehler-Korrektur und KI-Knöpfe im Eingabefeld (api.py: `/korrektur`, `/korrektur/stil`, `/korrektur/antwort`): Vorab-Check mit
//! Wörterbuch, Fragezeichen-Regel, Haiku (über IDA) und das lokale T5 (Dienst `korrektur`) in der Reihenfolge, die IDA vorgibt.
use std::time::Duration;

use axum::response::Response;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{json_resp, now, ApiResult, Req};
use crate::error::ApiError;
use crate::state::Shared;
use crate::util::{is_decimal, is_word, py_int, py_isalnum, py_islower, py_isspace, py_isupper, py_str_any, py_strip, truthy};
use crate::{difflib, spell};

// ---------------- Eingaben (pydantic-Modelle) ----------------
/// Zeichenzahl prüfen wie `Field(max_length=…)` (zählt Zeichen, nicht Bytes).
fn max_len(loc: &[Value], s: &str, max: usize) -> ApiResult<()> {
    if s.chars().count() > max {
        return Err(ApiError::str_too_long(loc, max, &json!(s)));
    }
    Ok(())
}

fn max_items(loc: &[Value], n: usize, max: usize, raw: &Value) -> ApiResult<()> {
    if n > max {
        return Err(ApiError::len_out_of_range("List", loc, max, n, false, raw));
    }
    Ok(())
}

#[derive(Deserialize, Clone)]
pub struct FixCtx {
    #[serde(default)]
    pub who: String,
    #[serde(default)]
    pub text: String,
}

impl FixCtx {
    fn dump(&self) -> Value {
        json!({"who": self.who, "text": self.text})
    }
}

fn check_ctx(ctx: &[FixCtx], max: usize, raw: &Value) -> ApiResult<()> {
    max_items(&[json!("body"), json!("context")], ctx.len(), max, &raw["context"])?;
    for (i, c) in ctx.iter().enumerate() {
        max_len(&[json!("body"), json!("context"), json!(i), json!("who")], &c.who, 80)?;
        max_len(&[json!("body"), json!("context"), json!(i), json!("text")], &c.text, 1000)?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Fix {
    text: String,
    #[serde(default)]
    context: Vec<FixCtx>,
}

#[derive(Deserialize)]
struct StilReq {
    text: String,
    stil: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    me: String,
    #[serde(default)]
    context: Vec<FixCtx>,
    #[serde(default)]
    wunsch: String,
}

#[derive(Deserialize)]
struct RundeReq {
    #[serde(default)]
    wunsch: String,
    #[serde(default)]
    gewaehlt: String,
    #[serde(default)]
    vorschlaege: Vec<String>,
}

#[derive(Deserialize)]
struct AntwortReq {
    #[serde(default)]
    name: String,
    #[serde(default)]
    me: String,
    #[serde(default)]
    context: Vec<FixCtx>,
    #[serde(default)]
    entwurf: String,
    #[serde(default)]
    wuensche: Vec<String>,
    #[serde(default)]
    runden: Vec<RundeReq>,
}

#[derive(Deserialize)]
struct NeuReq {
    #[serde(default)]
    who: String,
    #[serde(default)]
    at: String,
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct SummaryReq {
    #[serde(default)]
    name: String,
    #[serde(default)]
    me: String,
    #[serde(default)]
    jetzt: String,
    #[serde(default)]
    context: Vec<FixCtx>,
    neu: Vec<NeuReq>,
}

// ---------------- Text zerlegen wie Pythons `re` (Unicode-\w, -\s, -\d) ----------------
/// `[^\W\d_]`: Buchstabe (auch Zahlzeichen wie „²“, die keine Dezimalziffern sind)
fn is_letter(c: char) -> bool {
    is_word(c) && !is_decimal(c) && c != '_'
}

/// Eine Stelle von `SKIP = https?://\S+|www\.\S+|\S+@\S+|@\S+|:[a-z_]+:` ab `p`: Ende des Treffers oder `None`.
fn skip_at(cs: &[char], p: usize) -> Option<usize> {
    let n = cs.len();
    let run = (p..n).find(|&i| py_isspace(cs[i])).unwrap_or(n);
    let starts = |s: &str| s.chars().enumerate().all(|(i, c)| cs.get(p + i) == Some(&c));
    for pre in ["https://", "http://", "www."] {
        if starts(pre) && p + pre.chars().count() < run {
            return Some(run);
        }
    }
    if (p + 1..run.saturating_sub(1)).any(|k| cs[k] == '@') {
        return Some(run); // \S+@\S+
    }
    if cs[p] == '@' && p + 1 < run {
        return Some(run);
    }
    if cs[p] == ':' {
        let mut j = p + 1;
        while j < n && (cs[j].is_ascii_lowercase() || cs[j] == '_') {
            j += 1;
        }
        if j > p + 1 && j < n && cs[j] == ':' {
            return Some(j + 1);
        }
    }
    None
}

/// `SKIP.sub(" ", text)`: Links, Adressen, @Namen und :emoji: zählen nicht als Wörter.
pub fn skip_sub(text: &str) -> String {
    let cs: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut p = 0;
    while p < cs.len() {
        match skip_at(&cs, p) {
            Some(e) => {
                out.push(' ');
                p = e;
            }
            None => {
                out.push(cs[p]);
                p += 1;
            }
        }
    }
    out
}

/// `WORD.findall(s)` mit `WORD = [^\W\d_]+(?:['’-][^\W\d_]+)*`
pub fn words(s: &str) -> Vec<String> {
    let cs: Vec<char> = s.chars().collect();
    let n = cs.len();
    let mut out = vec![];
    let mut p = 0;
    while p < n {
        if !is_letter(cs[p]) {
            p += 1;
            continue;
        }
        let mut e = p;
        while e < n && is_letter(cs[e]) {
            e += 1;
        }
        while e + 1 < n && matches!(cs[e], '\'' | '’' | '-') && is_letter(cs[e + 1]) {
            e += 1;
            while e < n && is_letter(cs[e]) {
                e += 1;
            }
        }
        out.push(cs[p..e].iter().collect());
        p = e;
    }
    out
}

/// `re.split(r"(\s+)", s)`: Wörter und Leerraum abwechselnd (beginnt/endet der Text mit Leerraum, steht dort ein leerer Teil).
fn split_ws(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut ws = String::new();
    for c in s.chars() {
        if py_isspace(c) {
            ws.push(c);
        } else {
            if !ws.is_empty() {
                out.push(std::mem::take(&mut cur));
                out.push(std::mem::take(&mut ws));
            }
            cur.push(c);
        }
    }
    out.push(cur);
    if !ws.is_empty() {
        out.push(ws);
        out.push(String::new());
    }
    out
}

/// `re.split(r"(?<=[.!?])\s+|\n+", t)[-1]`: der letzte Satz.
fn last_sentence(t: &str) -> String {
    let cs: Vec<char> = t.chars().collect();
    let n = cs.len();
    let (mut p, mut last) = (0, 0);
    while p < n {
        if p > 0 && matches!(cs[p - 1], '.' | '!' | '?') && py_isspace(cs[p]) {
            let mut e = p;
            while e < n && py_isspace(cs[e]) {
                e += 1;
            }
            (p, last) = (e, e);
        } else if cs[p] == '\n' {
            let mut e = p;
            while e < n && cs[e] == '\n' {
                e += 1;
            }
            (p, last) = (e, e);
        } else {
            p += 1;
        }
    }
    cs[last..].iter().collect()
}

fn py_rstrip(s: &str) -> &str {
    s.trim_end_matches(py_isspace)
}

// ---------------- Vorab-Check ----------------
/// Schneller Vorab-Check (wenige ms): stehen alle Wörter im deutschen oder englischen Wörterbuch, braucht es keine KI.
/// "Hi wie geht's" geht so gar nicht erst an Haiku. Kurze Wörter (Kürzel wie "hdl", "ok") zählen als bekannt.
/// `Err`: Wörterbücher nicht ladbar (Python: Ausnahme, dann fragt die Korrektur einfach die KI).
pub fn looks_ok(text: &str) -> Result<bool, String> {
    let ws: Vec<String> = words(&skip_sub(text)).into_iter().filter(|w| w.chars().count() > 3).collect();
    if ws.is_empty() {
        return Ok(true);
    }
    let ds = spell::dicts()?;
    for w in &ws {
        let lw = w.to_lowercase().replace('’', "'");
        let variants = [lw.clone(), lw.replace('\'', ""), lw.split('\'').next().unwrap_or("").to_string()];
        if ds.iter().any(|d| variants.iter().any(|v| d.contains(v))) {
            continue; // geht's, gibt's
        }
        // Namen, Orte, zusammengesetzte Hauptwörter: nicht anmeckern lassen
        let first: String = w.chars().take(1).collect();
        let rest: String = w.chars().skip(1).collect();
        if py_isupper(&first) && py_islower(&rest) && w.chars().count() > 4 {
            let lc: Vec<char> = lw.chars().collect();
            let n = lc.len();
            let split_ok = ds
                .iter()
                .any(|d| (3..n.saturating_sub(2)).any(|i| d.known(&lc[..i].iter().collect::<String>()) && d.known(&lc[i..].iter().collect::<String>())));
            if split_ok {
                continue;
            }
        }
        return Ok(false);
    }
    Ok(true)
}

// Fragen erkennen, damit die Korrektur ein fehlendes „?“ anhängt – auch wenn sonst alles richtig geschrieben ist (dann ohne KI).
// Bewusst vorsichtig: W-Fragen („wie ist es …“) und Verb am Anfang mit Person danach („hast du …“, „ist es …“). „Wie geil“, „Ist gut“,
// „Kann sein“ bleiben ohne Fragezeichen.
const Q_LEAD: &[&str] =
    &["und", "aber", "also", "oder", "achso", "ach", "hey", "hi", "na", "ok", "okay", "ja", "nein", "nee", "übrigens", "sag", "mal", "ähm", "äh"];
const Q_W: &[&str] = &[
    "wie", "was", "wann", "wo", "warum", "wieso", "weshalb", "weswegen", "wer", "wen", "wem", "wessen", "woher", "wohin", "womit", "wozu", "worauf", "worüber",
    "wofür", "woran", "worin", "wovon", "wieviel", "wieviele", "welche", "welcher", "welches", "welchen", "welchem",
];
const Q_W_NOT: &[&str] =
    &["geil", "cool", "schön", "süß", "suess", "krass", "lustig", "toll", "nice", "witzig", "schade", "gut", "lieb", "dumm", "schlimm", "immer", "auch"];
const Q_V: &[&str] = &[
    "ist",
    "sind",
    "bist",
    "seid",
    "war",
    "warst",
    "wart",
    "waren",
    "hast",
    "hat",
    "habt",
    "haben",
    "hattest",
    "hättest",
    "hätte",
    "kannst",
    "kann",
    "könnt",
    "können",
    "könntest",
    "könnte",
    "willst",
    "will",
    "wollt",
    "wollen",
    "möchtest",
    "möchte",
    "magst",
    "darf",
    "darfst",
    "dürfen",
    "soll",
    "sollen",
    "sollte",
    "solltest",
    "musst",
    "muss",
    "müssen",
    "wirst",
    "wird",
    "werdet",
    "würdest",
    "würde",
    "wäre",
    "wärst",
    "gehst",
    "geht",
    "kommst",
    "kommt",
    "machst",
    "macht",
    "weißt",
    "weisst",
    "meinst",
    "glaubst",
    "findest",
    "gibt",
    "gibst",
    "brauchst",
    "siehst",
    "hörst",
    "fährst",
    "bleibst",
    "schläfst",
    "isst",
    "trinkst",
    "spielst",
    "lernst",
    "schreibst",
    "arbeitest",
    "denkst",
    "kennst",
    "verstehst",
    "läuft",
    "lief",
    "klappt",
    "passt",
    "stimmt",
    "do",
    "does",
    "did",
    "are",
    "is",
    "can",
    "could",
    "would",
    "will",
    "have",
    "has",
];
const Q_PRON: &[&str] = &[
    "du", "ihr", "sie", "er", "es", "wir", "man", "ich", "das", "der", "die", "dein", "deine", "euer", "eure", "dir", "dich", "denn", "jemand", "you", "he",
    "she", "it", "we", "they",
];

/// Sieht die Nachricht nach einer Frage ohne Fragezeichen aus? (nur der letzte Satz zählt)
pub fn is_question(text: &str) -> bool {
    let t = py_strip(text);
    let cs: Vec<char> = t.chars().collect();
    // endet schon mit ? oder mit Emoji/Satzzeichen: nichts anfassen
    if cs.is_empty() || cs[cs.len().saturating_sub(3)..].contains(&'?') || !cs.last().is_some_and(|c| py_isalnum(*c)) {
        return false;
    }
    let mut ws: Vec<String> = words(&skip_sub(&last_sentence(t))).iter().map(|w| w.to_lowercase()).collect();
    while !ws.is_empty() && Q_LEAD.contains(&ws[0].as_str()) && ws.len() > 2 {
        ws.remove(0);
    }
    if ws.len() < 2 {
        return false;
    }
    if Q_W.contains(&ws[0].as_str()) {
        return !Q_W_NOT.contains(&ws[1].as_str());
    }
    Q_V.contains(&ws[0].as_str()) && Q_PRON.contains(&ws[1].as_str())
}

/// Geänderte Wörter markieren (wie der T5-Dienst: [{t, neu}]).
pub fn word_parts(old: &str, new: &str) -> Vec<Value> {
    let (a, b) = (split_ws(old), split_ws(new));
    let mut out = vec![];
    for (op, _, _, j1, j2) in difflib::opcodes(&a, &b, false) {
        let t: String = b[j1..j2].concat();
        if !t.is_empty() {
            out.push(json!({"t": t, "neu": op != difflib::Tag::Equal}));
        }
    }
    out
}

pub fn with_qmark(old: &str, new: &str) -> Value {
    let new = format!("{}?", py_rstrip(new));
    json!({"changed": true, "text": new, "parts": word_parts(old, &new), "engine": "regel"})
}

// ---------------- Engines ----------------
fn engine_default() -> Map<String, Value> {
    let v = json!({"engine": "haiku", "vorfilter": true, "kontext": true, "kontext_n": 5});
    v.as_object().cloned().unwrap_or_default()
}

/// Zustand von `_engine` (Einstellungen aus IDA und wann zuletzt gefragt).
pub struct Engine {
    v: Map<String, Value>,
    t: f64,
}

impl Default for Engine {
    fn default() -> Self {
        Self { v: engine_default(), t: 0.0 }
    }
}

fn ida_base(st: &Shared) -> String {
    st.settings.ida_url.trim_end_matches('/').to_string()
}

/// Einstellungen aus IDA (Engine, Vorab-Check, Kontext); 30 s gemerkt.
pub async fn fix_options(st: &Shared) -> ApiResult<Map<String, Value>> {
    let url = ida_base(st);
    if url.is_empty() {
        let mut v = st.api.engine().v.clone();
        v.insert("engine".into(), json!("t5"));
        return Ok(v);
    }
    let due = {
        let mut e = st.api.engine();
        let t = now(st);
        let due = t - e.t > 30.0;
        if due {
            e.t = t;
        }
        due
    };
    if due {
        if let Ok(r) = st.api.fix.get(format!("{url}/api/v1/korrektur/settings")).timeout(Duration::from_secs(5)).send().await {
            if r.status().as_u16() == 200 {
                // Python fängt hier nur Netzfehler: kein JSON bzw. kein Objekt endet mit einer Ausnahme (500)
                let body = r.bytes().await.map_err(|_| ApiError::internal("korrektur/settings: Antwort abgebrochen"))?;
                let d: Value = serde_json::from_slice(&body).map_err(|_| ApiError::internal("korrektur/settings: kein JSON"))?;
                let d = d.as_object().ok_or_else(|| ApiError::internal("korrektur/settings: kein Objekt"))?;
                let mut e = st.api.engine();
                for (k, v) in d {
                    if e.v.contains_key(k) {
                        e.v.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    Ok(st.api.engine().v.clone())
}

/// `str.strip()` auf einen Wert, der ein Text sein soll (sonst scheitert Python mit AttributeError → 500).
fn str_of(v: Option<&Value>) -> ApiResult<String> {
    match v.filter(|x| truthy(x)) {
        None => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(ApiError::internal("Antwort: Text ist kein Text")),
    }
}

async fn fix_haiku(st: &Shared, text: &str, context: &[Value]) -> ApiResult<Option<Value>> {
    let url = ida_base(st);
    if url.is_empty() {
        return Ok(None);
    }
    let req = st.api.fix.post(format!("{url}/api/v1/korrektur/haiku")).json(&json!({"text": text, "context": context})).timeout(Duration::from_secs(30));
    let Ok(r) = req.send().await else { return Ok(None) };
    let d = if r.status().as_u16() == 200 {
        let Ok(b) = r.bytes().await else { return Ok(None) };
        let Ok(d) = serde_json::from_slice::<Value>(&b) else { return Ok(None) };
        d
    } else {
        json!({})
    };
    if !d.is_object() {
        return Err(ApiError::internal("korrektur/haiku: kein Objekt"));
    }
    let new = py_strip(&str_of(d.get("text"))?).to_string();
    // Nur Tippfehler: ändert Haiku den Text stark (anderes Wort, Satz umgebaut), geht kein Vorschlag raus
    if !d.get("ok").is_some_and(truthy) || new.is_empty() || difflib::ratio_with(text, &new, false) < 0.75 {
        return Ok(None);
    }
    Ok(Some(json!({"changed": new != text, "text": new, "parts": word_parts(text, &new), "engine": "haiku"})))
}

async fn fix_t5(st: &Shared, text: &str) -> ApiResult<Option<Value>> {
    let url = st.settings.korrektur_url.trim_end_matches('/').to_string();
    if url.is_empty() {
        return Ok(None);
    }
    let Ok(r) = st.api.fix.post(format!("{url}/api/v1/korrigieren")).json(&json!({"text": text})).send().await else { return Ok(None) };
    if r.status().as_u16() != 200 {
        return Ok(None);
    }
    let Ok(b) = r.bytes().await else { return Ok(None) };
    // Python: `r.json()` ohne Schutz – kein JSON bzw. kein Objekt wird zur 500
    let d: Value = serde_json::from_slice(&b).map_err(|_| ApiError::internal("korrigieren: kein JSON"))?;
    if !d.is_object() {
        return Err(ApiError::internal("korrigieren: kein Objekt"));
    }
    Ok(Some(json!({"changed": d.get("changed").is_some_and(truthy), "text": d.get("text").cloned().unwrap_or(json!("")),
                   "parts": d.get("parts").cloned().unwrap_or(json!([])), "engine": "t5"})))
}

/// Python `xs[-n:]`
fn tail<T: Clone>(xs: &[T], n: i128) -> Vec<T> {
    let len = xs.len() as i128;
    let start = if n > 0 { (len - n).max(0) } else { (-n).min(len) };
    xs[start as usize..].to_vec()
}

/// Tippfehler-Vorschlag: die in IDA gewählte Engine zuerst (Haiku oder lokales T5), bei Fehler/Limit die andere. Nichts erreichbar: kein Vorschlag.
pub async fn korrektur(st: Shared, r: Req) -> ApiResult<Response> {
    let body: Fix = r.json()?;
    max_len(&[json!("body"), json!("text")], &body.text, 8000)?;
    check_ctx(&body.context, 20, &r.raw())?;
    if py_strip(&body.text).is_empty() {
        return Ok(json_resp(&json!({"changed": false})));
    }
    let o = fix_options(&st).await?;
    let eng = o.get("engine").cloned().unwrap_or(Value::Null);
    if eng == "aus" {
        return Ok(json_resp(&json!({"changed": false})));
    }
    let q = is_question(&body.text);
    if o.get("vorfilter").is_none_or(truthy) {
        let t = body.text.clone();
        // alles richtig geschrieben: höchstens das Fragezeichen; ohne Wörterbuch einfach die KI fragen
        if let Ok(Ok(true)) = tokio::task::spawn_blocking(move || looks_ok(&t)).await {
            return Ok(json_resp(&if q { with_qmark(&body.text, &body.text) } else { json!({"changed": false, "skipped": true}) }));
        }
    }
    let n_raw = o.get("kontext_n").filter(|v| truthy(v)).cloned().unwrap_or(json!(5));
    let n = py_int(&n_raw).ok_or_else(|| ApiError::internal("kontext_n ist keine Zahl"))?;
    let ctx: Vec<Value> = if o.get("kontext").is_none_or(truthy) {
        let all: Vec<Value> = body.context.iter().filter(|c| !py_strip(&c.text).is_empty()).map(FixCtx::dump).collect();
        tail(&all, n)
    } else {
        vec![]
    };
    let haiku_first = eng == "haiku";
    for step in 0..2 {
        let d = if (step == 0) == haiku_first { fix_haiku(&st, &body.text, &ctx).await? } else { fix_t5(&st, &body.text).await? };
        let Some(d) = d else { continue };
        let fixed = match d.get("text") {
            Some(t) if d.get("changed").is_some_and(truthy) && truthy(t) => t.clone(),
            _ => json!(body.text),
        };
        // `fixed.rstrip()`: ist der Text der Engine kein Text, scheitert Python (500)
        let fixed = fixed.as_str().map(String::from).ok_or_else(|| ApiError::internal("Korrektur: Text ist kein Text"))?;
        if q && !py_rstrip(&fixed).ends_with('?') {
            let mut out = with_qmark(&body.text, &fixed);
            out["engine"] = d.get("engine").cloned().unwrap_or(json!("regel"));
            return Ok(json_resp(&out));
        }
        return Ok(json_resp(&d));
    }
    Ok(json_resp(&if q { with_qmark(&body.text, &body.text) } else { json!({"changed": false}) }))
}

/// POST an IDA (stil/antwort): Antwort als Objekt, sonst 502 wie Python.
async fn ida_post(st: &Shared, path: &str, body: &Value) -> ApiResult<Value> {
    let url = ida_base(st);
    let r = st
        .api
        .fix
        .post(format!("{url}{path}"))
        .json(body)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(|_| ApiError::new(502, "IDA nicht erreichbar"))?;
    if r.status().as_u16() != 200 {
        return Ok(json!({}));
    }
    let b = r.bytes().await.map_err(|_| ApiError::new(502, "IDA nicht erreichbar"))?;
    let d: Value = serde_json::from_slice(&b).map_err(|_| ApiError::new(502, "IDA nicht erreichbar"))?;
    if !d.is_object() {
        return Err(ApiError::internal("IDA: kein Objekt")); // `d.get` auf etwas anderem: AttributeError
    }
    Ok(d)
}

/// KI-Knopf im Eingabefeld: die Nachricht förmlich, verbessert oder nur in Rechtschreibung korrigiert (über IDA, günstiges Modell).
pub async fn korrektur_stil(st: Shared, r: Req) -> ApiResult<Response> {
    let b: StilReq = r.json()?;
    let l = |k: &str| [json!("body"), json!(k)];
    max_len(&l("text"), &b.text, 8000)?;
    max_len(&l("stil"), &b.stil, 20)?;
    max_len(&l("name"), &b.name, 120)?;
    max_len(&l("me"), &b.me, 80)?;
    check_ctx(&b.context, 20, &r.raw())?;
    max_len(&l("wunsch"), &b.wunsch, 500)?;
    if ida_base(&st).is_empty() {
        return Err(ApiError::new(409, "IDA ist nicht verbunden"));
    }
    if py_strip(&b.text).is_empty() {
        return Ok(json_resp(&json!({"text": ""})));
    }
    let dump = json!({"text": b.text, "stil": b.stil, "name": b.name, "me": b.me, "context": b.context.iter().map(FixCtx::dump).collect::<Vec<_>>(), "wunsch": b.wunsch});
    let d = ida_post(&st, "/api/v1/korrektur/stil", &dump).await?;
    let text = str_of(d.get("text"))?;
    if !d.get("ok").is_some_and(truthy) || py_strip(&text).is_empty() {
        return Err(ApiError::new(503, "Gerade kein KI-Modell frei"));
    }
    Ok(json_resp(&json!({"text": py_strip(&text)})))
}

/// KI-Knopf: drei Antwortvorschläge aus dem Verlauf; mit „wuensche“ (kleiner Chat mit der KI) angepasst. Über IDA, günstiges Modell.
pub async fn korrektur_antwort(st: Shared, r: Req) -> ApiResult<Response> {
    let b: AntwortReq = r.json()?;
    let raw = r.raw();
    let l = |k: &str| [json!("body"), json!(k)];
    max_len(&l("name"), &b.name, 120)?;
    max_len(&l("me"), &b.me, 80)?;
    check_ctx(&b.context, 120, &raw)?;
    max_len(&l("entwurf"), &b.entwurf, 4000)?;
    max_items(&l("wuensche"), b.wuensche.len(), 12, &raw["wuensche"])?;
    max_items(&l("runden"), b.runden.len(), 12, &raw["runden"])?;
    for (i, x) in b.runden.iter().enumerate() {
        let at = |k: &str| [json!("body"), json!("runden"), json!(i), json!(k)];
        max_len(&at("wunsch"), &x.wunsch, 500)?;
        max_len(&at("gewaehlt"), &x.gewaehlt, 2000)?;
        max_items(&at("vorschlaege"), x.vorschlaege.len(), 3, &raw["runden"][i]["vorschlaege"])?;
    }
    if ida_base(&st).is_empty() {
        return Err(ApiError::new(409, "IDA ist nicht verbunden"));
    }
    let runden: Vec<Value> = b.runden.iter().map(|x| json!({"wunsch": x.wunsch, "gewaehlt": x.gewaehlt, "vorschlaege": x.vorschlaege})).collect();
    let dump = json!({"name": b.name, "me": b.me, "context": b.context.iter().map(FixCtx::dump).collect::<Vec<_>>(), "entwurf": b.entwurf,
                      "wuensche": b.wuensche, "runden": runden});
    let d = ida_post(&st, "/api/v1/korrektur/antwort", &dump).await?;
    let list: Vec<Value> = match d.get("vorschlaege").filter(|v| truthy(v)) {
        None => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(Value::Object(o)) => o.keys().map(|k| json!(k)).collect(), // Python geht über die Schlüssel
        Some(Value::String(s)) => s.chars().map(|c| json!(c.to_string())).collect(), // … bzw. über die Zeichen
        Some(_) => return Err(ApiError::internal("IDA: vorschlaege nicht durchlaufbar")),
    };
    let v: Vec<String> = list.iter().map(py_str_any).map(|s| py_strip(&s).to_string()).filter(|s| !s.is_empty()).take(3).collect();
    if !d.get("ok").is_some_and(truthy) || v.is_empty() {
        return Err(ApiError::new(503, "Gerade kein KI-Modell frei"));
    }
    Ok(json_resp(&json!({"vorschlaege": v})))
}

/// Neu in Rust: Daran erkennt die Oberfläche, dass es „Zusammenfassen“ gibt (der Python-Server kennt die Route nicht).
pub async fn zusammenfassung_da(st: Shared, _r: Req) -> ApiResult<Response> {
    Ok(json_resp(&json!({"zusammenfassung": !ida_base(&st).is_empty()})))
}

/// Neu in Rust: „Zusammenfassen“ neben „Als gelesen markieren“. Die neuen Nachrichten kommen von der Oberfläche, IDA fragt das neueste Haiku.
/// `nr` in der Antwort zählt ab 1 in `neu`. Ändert nichts am Chat, auch nicht „gelesen“.
pub async fn zusammenfassung(st: Shared, r: Req) -> ApiResult<Response> {
    let b: SummaryReq = r.json()?;
    let raw = r.raw();
    let l = |k: &str| [json!("body"), json!(k)];
    max_len(&l("name"), &b.name, 120)?;
    max_len(&l("me"), &b.me, 80)?;
    max_len(&l("jetzt"), &b.jetzt, 40)?;
    check_ctx(&b.context, 20, &raw)?;
    max_items(&l("neu"), b.neu.len(), 200, &raw["neu"])?;
    for (i, m) in b.neu.iter().enumerate() {
        let at = |k: &str| [json!("body"), json!("neu"), json!(i), json!(k)];
        max_len(&at("who"), &m.who, 80)?;
        max_len(&at("at"), &m.at, 40)?;
        max_len(&at("text"), &m.text, 1000)?;
    }
    if b.neu.is_empty() {
        return Err(ApiError::new(400, "Keine neuen Nachrichten"));
    }
    if ida_base(&st).is_empty() {
        return Err(ApiError::new(409, "IDA ist nicht verbunden"));
    }
    let neu: Vec<Value> = b.neu.iter().map(|m| json!({"who": m.who, "at": m.at, "text": m.text})).collect();
    let dump = json!({"name": b.name, "me": b.me, "jetzt": b.jetzt, "context": b.context.iter().map(FixCtx::dump).collect::<Vec<_>>(), "neu": neu});
    let d = ida_post(&st, "/api/v1/korrektur/zusammenfassung", &dump).await?;
    if !d.get("ok").is_some_and(truthy) {
        return Err(ApiError::new(503, "Gerade kein KI-Modell frei"));
    }
    let list = |k: &str| d.get(k).filter(|v| v.is_array()).cloned().unwrap_or_else(|| json!([]));
    Ok(json_resp(&json!({"kurz": str_of(d.get("kurz"))?, "punkte": list("punkte"), "fragen": list("fragen"), "model": str_of(d.get("model"))?})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragen() {
        for t in [
            "und wie ist es mit Herr Rosskopf gelaufen",
            "hast du morgen Zeit",
            "Kannst du mich abholen",
            "was machst du Freitag",
            "Ok und wann kommst du",
            "ist es weit",
            "Achso wo genau",
            "are you coming",
        ] {
            assert!(is_question(t), "{t}");
        }
        for t in [
            "wie geil",
            "Ist gut dort",
            "Kann sein",
            "passt",
            "ich komme morgen",
            "was machst du Freitag?",
            "wie ist es 😂",
            "Wie geil ist das denn",
            "ja",
            "hast",
        ] {
            assert!(!is_question(t), "{t}");
        }
    }

    #[test]
    fn zerlegen() {
        assert_eq!(split_ws(" a  b "), vec!["", " ", "a", "  ", "b", " ", ""]);
        assert_eq!(split_ws(""), vec![""]);
        assert_eq!(words("geht's gut? x-y 12ab a_b"), vec!["geht's", "gut", "x-y", "ab", "a", "b"]);
        assert_eq!(skip_sub("a http://x b@c @d :smile: e"), format!("a{}e", " ".repeat(9)));
        assert_eq!(skip_sub("a@ :a:b: www."), "a@  b: www.");
        assert_eq!(tail(&[1, 2, 3], 2), vec![2, 3]);
        assert_eq!(tail(&[1, 2, 3], 0), vec![1, 2, 3]);
        assert_eq!(tail(&[1, 2, 3], -1), vec![2, 3]);
    }
}
