//! Beepers Rohdaten in die Form der Oberfläche bringen (api.py: parse_chats, message, plain, preview, last_shown …).
//! Alles reine Funktionen auf `serde_json::Value` (Beeper-Objekte sind lose; „fehlt“ und `null` bleiben unterscheidbar wie in Python).
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use fancy_regex::Regex as FRegex;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::pyhtml;
use crate::util::{head_chars, py_isspace, py_splitlines, py_str, py_strip, squash_ws, truthy};

/// Ein Muster einmal übersetzen und merken.
macro_rules! re {
    ($pat:expr) => {{
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new($pat).expect("gültiges Muster"))
    }};
}
macro_rules! fre {
    ($pat:expr) => {{
        static RE: OnceLock<FRegex> = OnceLock::new();
        RE.get_or_init(|| FRegex::new($pat).expect("gültiges Muster"))
    }};
}

pub const EDIT_ECHO_S: f64 = 3.0;

/// Python wäre hier mit einer Ausnahme (`AttributeError`/`TypeError`) ausgestiegen, weil Beeper einen Wert in unerwarteter Art liefert
/// (z. B. `"text": 7`). Der Handler macht daraus wie Python eine 500 ohne Text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PyErr(pub &'static str);

impl From<PyErr> for crate::error::ApiError {
    fn from(e: PyErr) -> Self {
        crate::error::ApiError::internal(e.0)
    }
}

/// `m.get(k) or ""` muss ein Text sein, sonst scheitert Python an `.lower()`/`.strip()`/`re.sub` (`m` ist ein Objekt).
fn need_str(m: &Value, k: &str, why: &'static str) -> Result<(), PyErr> {
    match m.get(k) {
        Some(v) if truthy(v) && !v.is_string() => Err(PyErr(why)),
        _ => Ok(()),
    }
}

// ---------------- kleine Zugriffe ----------------
/// `m.get(k)` als Text; alles, was kein Text ist, zählt als leer.
pub fn gs<'a>(m: &'a Value, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `(m.get(k) or "").upper()`
pub fn upper(m: &Value, k: &str) -> String {
    gs(m, k).to_uppercase()
}

pub fn gb(m: &Value, k: &str) -> bool {
    m.get(k).is_some_and(truthy)
}

/// `a == b` für JSON-Zahlen wie in Python (480 == 480.0).
fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

fn arr<'a>(m: &'a Value, k: &str) -> &'a [Value] {
    m.get(k).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

// ---------------- Chatliste von Beeper (Markdown) ----------------
pub fn parse_chats(text: &str) -> (Vec<Value>, Option<String>) {
    let head = re!(r"^## (?P<title>.*) \(chatID: (?P<id>[^)]+)\)[\s\x1c-\x1f]*$");
    let net_re = re!(r"^Chat on (?P<net>.+?) \((?P<acc>[^()]+)\) (?:with|in|called)\b|^Chat on (?P<net2>[\w.-]+) (?:with|in|called)\b");
    let unread_re = re!(r"It has (\d+) unread");
    let mut out: Vec<Map<String, Value>> = vec![];
    for line in py_splitlines(text) {
        if let Some(m) = head.captures(line) {
            let mut c = Map::new();
            c.insert("id".into(), json!(&m["id"]));
            c.insert("title".into(), json!(py_strip(&m["title"])));
            c.insert("network".into(), json!(""));
            c.insert("type".into(), json!(""));
            c.insert("at".into(), json!(""));
            c.insert("unread".into(), json!(0));
            c.insert("muted".into(), json!(false));
            out.push(c);
        } else if let Some(c) = out.last_mut() {
            let unread = |line: &str| unread_re.captures(line).and_then(|u| u[1].parse::<i64>().ok());
            if line.starts_with("**Type**:") {
                c.insert("type".into(), json!(py_strip(line.split_once(':').map_or("", |x| x.1))));
            } else if line.starts_with("**Last Activity**:") {
                c.insert("at".into(), json!(py_strip(line.split_once(':').map_or("", |x| x.1))));
            } else if line.starts_with("Chat on") && c.get("network").and_then(Value::as_str) == Some("") {
                if let Some(n) = net_re.captures(line) {
                    let net = n.name("acc").or_else(|| n.name("net2")).map_or("", |x| x.as_str());
                    c.insert("network".into(), json!(net.to_lowercase()));
                }
                if let Some(u) = unread(line) {
                    c.insert("unread".into(), json!(u));
                }
            } else if line.contains("It has") && unread(line).is_some() {
                c.insert("unread".into(), json!(unread(line)));
            } else if py_strip(line) == "This chat is muted." {
                c.insert("muted".into(), json!(true));
            }
        }
    }
    let nxt = re!(r"Next page \(older\): cursor='([^']+)'").captures(text).map(|m| m[1].to_string());
    (out.into_iter().map(Value::Object).collect(), nxt)
}

// ---------------- Anhänge ----------------
pub fn kind(a: &Value) -> Result<&'static str, PyErr> {
    // Python: `a.get(…)` auf etwas, das kein dict ist, und `.lower()` auf Nicht-Text scheitern
    if !a.is_object() {
        return Err(PyErr("kind: Anhang ist kein Objekt"));
    }
    need_str(a, "mimeType", "kind: mimeType ist kein Text")?;
    need_str(a, "type", "kind: type ist kein Text")?;
    let mime = gs(a, "mimeType").to_lowercase();
    let t = gs(a, "type").to_lowercase();
    Ok(if gb(a, "isVoiceNote") || mime.starts_with("audio/") || t == "audio" || t == "voice" {
        "audio"
    } else if mime.starts_with("video/") || t == "video" || gb(a, "isGif") {
        "video"
    } else if mime.starts_with("image/") || t == "img" || t == "image" {
        "image"
    } else {
        "file"
    })
}

/// Videokreis (WhatsApp-/Telegram-Videonachricht): Beeper liefert kein eigenes Kennzeichen, nur ein quadratisches Video.
pub fn is_round(m: &Value, a: &Value) -> bool {
    let acc = gs(m, "accountID").to_lowercase();
    let sz = a.get("size").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    (acc.contains("whatsapp") || acc.contains("telegram"))
        && kind(a) == Ok("video")
        && !gb(a, "isGif")
        && !gb(a, "isSticker")
        && arr(m, "attachments").len() == 1
        && sz.get("width").is_some_and(truthy)
        && sz.get("width").zip(sz.get("height")).is_some_and(|(w, h)| py_eq(w, h))
}

pub fn reactions(m: &Value, me: &HashSet<String>) -> Vec<Value> {
    let mut order: Vec<String> = vec![];
    let mut by: HashMap<String, (Value, i64, bool)> = HashMap::new();
    for r in arr(m, "reactions") {
        if !r.is_object() {
            continue;
        }
        let k = ["reactionKey", "emoji", "key"].iter().filter_map(|n| r.get(*n)).find(|v| truthy(v));
        if let Some(k) = k {
            let key = py_str(k);
            let e = by.entry(key.clone()).or_insert_with(|| {
                order.push(key.clone());
                (k.clone(), 0, false)
            });
            e.1 += 1;
            let mine = gb(r, "isSender") || gb(r, "mine") || (!me.is_empty() && r.get("participantID").and_then(Value::as_str).is_some_and(|p| me.contains(p)));
            e.2 = e.2 || mine;
        }
    }
    order.iter().filter_map(|k| by.get(k)).map(|(k, n, mine)| json!({"key": k, "n": n, "mine": mine})).collect()
}

/// Wer hat meine Nachricht gelesen? Beeper liefert pro Nachricht {Nutzer-ID: Zeitpunkt} (ohne mich selbst).
pub fn seen_by(m: &Value, me: &HashSet<String>, names: &HashMap<String, String>) -> Vec<Value> {
    let Some(s) = m.get("seen").and_then(Value::as_object) else { return vec![] };
    if !gb(m, "isSender") {
        return vec![];
    }
    let via = m.get("_seen_via").and_then(Value::as_object);
    let mut out: Vec<(String, Value)> = s
        .iter()
        .filter(|(u, t)| !me.contains(*u) && truthy(t))
        .map(|(u, t)| {
            let at = if t.is_string() { t.clone() } else { Value::Null };
            let mut o = json!({"id": u, "name": names.get(u).cloned().unwrap_or_default(), "at": at});
            if let Some(v) = via.and_then(|x| x.get(u)).and_then(Value::as_str).filter(|v| !v.is_empty()) {
                o["via"] = json!(v);
            }
            (at.as_str().unwrap_or("").to_string(), o)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|x| x.1).collect()
}

// ---------------- Text: HTML → lesbarer Text ----------------
const HTML_TAG: &str = r"(?i)</?(?:p|br|hr|a|b|i|em|strong|u|s|del|strike|code|pre|span|div|ul|ol|li|blockquote|h[1-6]|font|mx-reply)(?:\s[^<>]*)?/?>";

fn html_tag() -> &'static Regex {
    re!(HTML_TAG)
}

/// `media_src(src)`: nur Adressen, die /media auch holen darf (Beepers eigene Dateien) – sonst leer.
pub fn media_src(src: Option<&Value>) -> String {
    match src.and_then(Value::as_str) {
        Some(s) if src_ok(s) || is_local(s) => s.to_string(),
        _ => String::new(),
    }
}

/// `SRC.match(s)`: `^(mxc|localmxc|beeper-mcp)://[\w./:%@!~+=?&-]{1,4000}$`
pub fn src_ok(s: &str) -> bool {
    ["mxc://", "localmxc://", "beeper-mcp://"].iter().any(|p| s.strip_prefix(p).is_some_and(|rest| crate::util::word_run(rest, "./:%@!~+=?&-", 1, 4000)))
}

/// Hat Beeper eine Datei schon heruntergeladen, steht statt mxc:// der lokale Pfad auf dem Beeper-Rechner da. Erlaubt ist nur Beepers
/// eigener Medienordner: `^file:///[A-Za-z]:/Users/[^/\\]{1,100}/AppData/Roaming/BeeperTexts/media/[\w.@!~+=-]{1,200}(/[\w.@!~+=-]{1,200}){0,4}$`
pub fn is_local(s: &str) -> bool {
    let s = s.strip_suffix('\n').unwrap_or(s);
    let Some(rest) = s.strip_prefix("file:///") else { return false };
    let mut ch = rest.chars();
    if !matches!((ch.next(), ch.next(), ch.next()), (Some(d), Some(':'), Some('/')) if d.is_ascii_alphabetic()) {
        return false;
    }
    let Some(rest) = rest[3..].strip_prefix("Users/") else { return false };
    let Some((user, rest)) = rest.split_once('/') else { return false };
    let un = user.chars().count();
    if !(1..=100).contains(&un) || user.contains('\\') {
        return false;
    }
    let Some(rest) = rest.strip_prefix("AppData/Roaming/BeeperTexts/media/") else { return false };
    let segs: Vec<&str> = rest.split('/').collect();
    (1..=5).contains(&segs.len()) && segs.iter().all(|g| crate::util::word_run(g, ".@!~+=-", 1, 200)) && !s.contains("..")
}

/// (":Name:", Bildadresse)
fn emoticon(tag: &str) -> (String, String) {
    let img_attr = fre!(r#"(?is)\b(src|alt|title)=(["'])(.*?)\2"#);
    let mut a: HashMap<String, String> = HashMap::new();
    for c in img_attr.captures_iter(tag).flatten() {
        let k = c[1].to_lowercase();
        a.insert(k, py_strip(&pyhtml::unescape(&c[3])).to_string());
    }
    let raw = a.get("alt").filter(|s| !s.is_empty()).or_else(|| a.get("title")).cloned().unwrap_or_default();
    // `.strip(": ")` entfernt nur Doppelpunkt und Leerzeichen; danach werden Leerraum, ":", "<", ">" zu "_"
    let name = re!(r"[\s\x1c-\x1f:<>]+").replace_all(raw.trim_matches([':', ' ']), "_").into_owned();
    let name = head_chars(&name, 60);
    let name = if name.is_empty() { "emoji" } else { name };
    let src = a.get("src").map(|s| Value::String(s.clone()));
    (format!(":{name}:"), media_src(src.as_ref()))
}

/// {":Name:": Bildadresse} – im Text steht nach plain() nur noch :Name:, die Seite setzt dort das Bild ein.
pub fn emoticons(text: &str) -> Vec<(String, String)> {
    if text.is_empty() || !text.contains("data-mx-emoticon") {
        return vec![];
    }
    let mut out: Vec<(String, String)> = vec![];
    for m in re!(r"(?i)<img\s[^<>]*\bdata-mx-emoticon\b[^<>]*>").find_iter(text) {
        let (n, s) = emoticon(m.as_str());
        if s.is_empty() {
            continue;
        }
        match out.iter_mut().find(|(k, _)| *k == n) {
            Some(e) => e.1 = s,
            None => out.push((n, s)),
        }
    }
    out
}

/// Manche Netzwerke (Matrix, Mail-Brücken, Bots) liefern HTML statt Text. Daraus wird lesbarer Text: Absätze und <br> zu Zeilenumbrüchen,
/// Links zu ihrer Adresse. Text ohne HTML-Tags bleibt bis auf Zeichencodes (&quot; &amp; …) unverändert.
pub fn plain(text: &str) -> String {
    let mut text = text.to_string();
    if text.contains("matrix.to/#/") {
        text = re!(r"\[([^\]\n]{1,80})\]\(https://matrix\.to/#/[@!][^)\s]+\)")
            .replace_all(&text, |m: &regex::Captures| if m[1].starts_with('@') { m[1].to_string() } else { format!("@{}", &m[1]) })
            .into_owned();
    }
    if text.contains("data-mx-emoticon") {
        text = re!(r"(?i)<img\s[^<>]*\bdata-mx-emoticon\b[^<>]*>").replace_all(&text, |m: &regex::Captures| emoticon(&m[0]).0).into_owned();
    }
    if text.is_empty() || !html_tag().is_match(&text) {
        // Manche Brücken (z. B. Snapchat) schicken reinen Text, aber mit HTML-Zeichencodes: &quot;frei&quot; → "frei"
        return if !text.is_empty() && re!(r"(?i)&(?:#\d{1,7}|#x[0-9a-f]{1,6}|[a-z][a-z0-9]{1,31});").is_match(&text) { pyhtml::unescape(&text) } else { text };
    }
    let link_re = fre!(r#"(?is)<a\s[^<>]*?href=(["'])(.*?)\1[^<>]*>(.*?)</a>"#);
    let t = re!(r"(?is)<mx-reply>.*?</mx-reply>").replace_all(&text, "").into_owned();
    // HTML_LINK.sub(link, t)
    let mut out = String::new();
    let mut last = 0;
    for c in link_re.captures_iter(&t).flatten() {
        let whole = c.get(0).map_or(0..0, |m| m.range());
        out.push_str(&t[last..whole.start]);
        last = whole.end;
        let url = py_strip(&pyhtml::unescape(&c[2])).to_string();
        let label = py_strip(&pyhtml::unescape(&html_tag().replace_all(&c[3], ""))).to_string();
        let rep = if re!(r"(?i)^https://matrix\.to/#/[@!]").is_match(&url) {
            if label.starts_with('@') {
                label
            } else {
                format!("@{label}")
            }
        } else if label.is_empty() || label.contains(&url) {
            if label.is_empty() {
                url
            } else {
                label
            }
        } else if url.to_lowercase().starts_with("http") {
            format!("{label} ({url})")
        } else {
            label
        };
        out.push_str(&rep);
    }
    out.push_str(&t[last..]);
    let t = re!(r"(?i)<(?:br|hr)\s*/?>\n?").replace_all(&out, "\n").into_owned();
    let t = re!(r"(?i)<li(?:\s[^<>]*)?>").replace_all(&t, "• ").into_owned();
    let t = re!(r"(?i)</(?:p|div|li|blockquote|h[1-6]|pre|ul|ol)>\n?").replace_all(&t, "\n").into_owned();
    let t = pyhtml::unescape(&html_tag().replace_all(&t, ""));
    py_strip(&re!(r"\n{3,}").replace_all(&t, "\n\n")).to_string()
}

// ---------------- Art einer Nachricht ----------------
/// Hinweis des Netzwerks statt Nachricht von jemandem (NOTICE, oder ganz ohne Typ und ohne isDeleted – Signal, Snapchat-Gruppen).
pub fn is_system(m: &Value) -> bool {
    let t = upper(m, "type");
    !py_strip(gs(m, "text")).is_empty() && (t == "NOTICE" || (t.is_empty() && m.get("isDeleted").is_none()))
}

/// „X was invited to / joined / was removed from the chat“ – nur für Einzelchats gedacht.
pub fn is_member_noise(m: &Value) -> bool {
    is_system(m) && re!(r"(?is)^.{1,120} (?:joined|was invited to|was removed from) the chat\.?$").is_match(py_strip(gs(m, "text")))
}

/// Umfrage (WhatsApp/Signal): Beeper liefert nur die Frage – ohne Typ, aber mit isHidden und isDeleted.
pub fn is_poll(m: &Value) -> bool {
    !m.get("type").is_some_and(truthy) && m.get("isHidden").is_some() && m.get("isDeleted").is_some() && !py_strip(gs(m, "text")).is_empty()
}

/// `_iso(s)`: Unix-Zeit eines ISO-Strings, 0 bei Fehler.
pub fn iso(s: &str) -> f64 {
    crate::util::iso_to_ts(s).unwrap_or(0.0)
}

/// Bearbeitet – aber nicht, wenn die „Bearbeitung“ binnen Sekunden nach dem Senden kam (die Brücke schreibt ihre Nachricht noch einmal).
pub fn real_edit(m: &Value) -> bool {
    let Some(e) = m.get("editedTimestamp").filter(|v| truthy(v)) else { return false };
    let a = iso(gs(m, "timestamp"));
    let b = iso(&py_str(e));
    !(a != 0.0 && b != 0.0 && (0.0..EDIT_ECHO_S).contains(&(b - a)))
}

pub fn is_snap(m: &Value) -> bool {
    if gb(m, "_is_snap") {
        return true;
    }
    let t = upper(m, "type");
    if t == "NOTICE" {
        return true;
    }
    if (t != "IMAGE" && t != "VIDEO") || !py_strip(gs(m, "text")).is_empty() {
        return false;
    }
    arr(m, "attachments").iter().filter(|a| a.is_object()).all(|a| gs(a, "fileName").to_uppercase().starts_with("SNAP-"))
}

// ---------------- WhatsApp-Kanäle und Chats ohne Schreibrecht ----------------
/// "c" = WhatsApp-Kanal, "r" = sonst nur lesen, "" = normal (d: Chat aus Beepers REST-API).
pub fn ro_kind(d: &Value) -> &'static str {
    if !gb(d, "isReadOnly") {
        return "";
    }
    let acc = d.get("accountID").filter(|v| truthy(v)).or_else(|| d.get("network")).map(py_str).unwrap_or_default().to_lowercase();
    let ppl = d.get("participants").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
    let total =
        ppl.get("total").filter(|v| truthy(v)).and_then(crate::util::py_int).or_else(|| Some(arr(&ppl, "items").len() as i128).filter(|n| *n > 0)).unwrap_or(0);
    if acc.starts_with("whatsapp") && gs(d, "type") == "group" && total <= 1 {
        "c"
    } else {
        "r"
    }
}

/// True/False, ob das Netzwerk Bearbeiten kann; None = unbekannt.
pub fn caps_edit(caps: Option<&Value>) -> Option<bool> {
    let c = caps?.as_object()?;
    let v = c.get("edit");
    Some(v.is_some_and(truthy) && !v.and_then(Value::as_f64).is_some_and(|n| n <= 0.0 && v.is_some_and(Value::is_number)))
}

/// Was das Netzwerk beim Bearbeiten erlaubt: ok, wie lange nach dem Senden (age, Sekunden; 0 = unbegrenzt) und wie oft (count; 0 = beliebig).
pub fn edit_rule(caps: Option<&Value>) -> Option<Value> {
    let c = caps?.as_object()?;
    let num = |k: &str| -> i64 {
        match c.get(k) {
            Some(Value::Number(n)) if n.as_f64().is_some_and(|f| f > 0.0) => n.as_f64().map_or(0, |f| f as i64),
            Some(Value::Bool(true)) => 1,
            _ => 0,
        }
    };
    Some(json!({"ok": caps_edit(caps).unwrap_or(false), "age": num("editMaxAge"), "count": num("editMaxCount")}))
}

// ---------------- Nachricht für die Oberfläche ----------------
fn link_key(u: &str) -> String {
    let t = py_strip(u).to_lowercase();
    let t = re!(r"^https?://(www\.)?").replace(&t, "").into_owned();
    t.split('#').next().unwrap_or("").trim_end_matches('/').to_string()
}

/// Beeper liefert denselben Link manchmal doppelt (kurze und lange Adresse, mit/ohne www) – jede Vorschau nur einmal.
pub fn uniq_links(links: Vec<Value>) -> Vec<Value> {
    let mut out = vec![];
    let mut seen: HashSet<String> = HashSet::new();
    for l in links {
        let mut k = vec![format!("u{}", link_key(gs(&l, "url")))];
        if !gs(&l, "title").is_empty() {
            k.push(format!("p{}\u{0}{}", gs(&l, "title"), gs(&l, "img")));
        }
        if k.iter().any(|x| seen.contains(x)) {
            continue;
        }
        seen.extend(k);
        out.push(l);
    }
    out
}

/// `message(m, me, names)`; `hash(src)` ist das Gedächtnis der Sticker-Kennungen (`_media_hash`).
/// Wo Python mit einer Ausnahme aussteigt (Nachricht kein Objekt, `text`/`type` kein Text, Anhang kein Objekt), gibt es `Err`.
pub fn message(m: &Value, me: &HashSet<String>, names: &HashMap<String, String>, hash: &dyn Fn(&str) -> Option<String>) -> Result<Value, PyErr> {
    if !m.is_object() {
        return Err(PyErr("message: Nachricht ist kein Objekt"));
    }
    need_str(m, "text", "message: text ist kein Text")?;
    need_str(m, "type", "message: type ist kein Text")?;
    for a in arr(m, "attachments") {
        kind(a)?;
    }
    let text_raw = gs(m, "text");
    let mut o = Map::new();
    o.insert("read_by".into(), Value::Array(seen_by(m, me, names)));
    o.insert("sender_id".into(), m.get("senderID").filter(|v| truthy(v)).cloned().unwrap_or(json!("")));
    o.insert("id".into(), m.get("id").cloned().unwrap_or(Value::Null));
    o.insert("sk".into(), json!(m.get("sortKey").filter(|v| truthy(v)).map(py_str).unwrap_or_default()));
    o.insert("at".into(), m.get("timestamp").cloned().unwrap_or(Value::Null));
    o.insert("mine".into(), json!(gb(m, "isSender")));
    o.insert("unseen".into(), json!(gb(m, "isUnread") && !gb(m, "isSender")));
    o.insert("sender".into(), m.get("senderName").filter(|v| truthy(v)).cloned().unwrap_or(json!("")));
    let t = m.get("type").filter(|v| truthy(v)).map(py_str).unwrap_or_else(|| "TEXT".into());
    o.insert("type".into(), json!(t.to_uppercase()));
    o.insert("sys".into(), json!(is_system(m)));
    o.insert("poll".into(), m.get("_poll").filter(|v| truthy(v)).cloned().unwrap_or_else(|| json!(is_poll(m))));
    o.insert("text".into(), json!(plain(text_raw)));
    o.insert("deleted".into(), json!(gb(m, "isDeleted")));
    o.insert("edited".into(), json!(real_edit(m)));
    if is_snap(m) {
        o.insert("snap".into(), json!(true));
    }
    let emo = emoticons(text_raw);
    if !emo.is_empty() {
        o.insert("emo".into(), Value::Object(emo.into_iter().map(|(k, v)| (k, Value::String(v))).collect()));
    }
    o.insert("reply_to".into(), m.get("linkedMessageID").filter(|v| truthy(v)).cloned().unwrap_or(Value::Null));
    o.insert("reactions".into(), Value::Array(reactions(m, me)));
    let mentions = arr(m, "mentions");
    o.insert("mentions".into(), Value::Array(mentions.iter().filter(|x| x.is_string()).take(50).cloned().collect()));
    o.insert("at_me".into(), json!(mentions.iter().any(|x| x.as_str() == Some("@room") || x.as_str().is_some_and(|s| me.contains(s)))));
    let files: Vec<Value> = arr(m, "attachments")
        .iter()
        .map(|a| {
            let s = a.get("srcURL").filter(|v| truthy(v)).or_else(|| a.get("id"));
            let size = a.get("size").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let tr = a.get("transcription").filter(|v| truthy(v)).and_then(|t| t.get("transcription")).filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            let mut f = Map::new();
            f.insert("src".into(), s.cloned().unwrap_or(Value::Null));
            f.insert("kind".into(), json!(kind(a).unwrap_or("file"))); // oben schon geprüft
            f.insert("mime".into(), a.get("mimeType").filter(|v| truthy(v)).cloned().unwrap_or(json!("")));
            f.insert("name".into(), a.get("fileName").filter(|v| truthy(v)).cloned().unwrap_or(json!("")));
            f.insert("size".into(), a.get("fileSize").filter(|v| truthy(v)).cloned().unwrap_or(json!(0)));
            f.insert("duration".into(), a.get("duration").filter(|v| truthy(v)).cloned().unwrap_or(json!(0)));
            f.insert("w".into(), size.get("width").cloned().unwrap_or(Value::Null));
            f.insert("h".into(), size.get("height").cloned().unwrap_or(Value::Null));
            f.insert("transcript".into(), json!(py_strip(&tr)));
            f.insert("sticker".into(), json!(gb(a, "isSticker")));
            f.insert("gif".into(), json!(gb(a, "isGif")));
            f.insert("poster".into(), json!(media_src(a.get("posterImg"))));
            if let Some(h) = s.and_then(Value::as_str).filter(|s| !s.is_empty()).and_then(hash) {
                f.insert("hash".into(), json!(h));
            }
            if is_round(m, a) {
                f.insert("round".into(), json!(true));
            }
            Value::Object(f)
        })
        .collect();
    o.insert("files".into(), Value::Array(files));
    // Link-Vorschau (Titel, Bild), wie Beeper sie zeigt
    let links: Vec<Value> = arr(m, "links")
        .iter()
        .take(6)
        .filter(|l| l.is_object() && l.get("url").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase().starts_with("http"))
        .map(|l| {
            let sz = l.get("imgSize").filter(|v| truthy(v)).cloned().unwrap_or(json!({}));
            let url = l.get("originalURL").filter(|v| truthy(v)).or_else(|| l.get("url")).filter(|v| truthy(v)).cloned().unwrap_or(json!(""));
            json!({"url": url, "title": head_chars(&plain(gs(l, "title")), 200), "summary": head_chars(&plain(gs(l, "summary")), 300),
                   "img": media_src(l.get("img")), "w": sz.get("width").cloned().unwrap_or(Value::Null), "h": sz.get("height").cloned().unwrap_or(Value::Null)})
        })
        .collect();
    o.insert("links".into(), Value::Array(uniq_links(links).into_iter().take(3).collect()));
    Ok(Value::Object(o))
}

// ---------------- Vorschau / letzte Nachricht ----------------
/// Vorschau ohne Text: Beeper sagt in der Chatliste nicht, was es ist.
pub fn kind_name(t: &str) -> &'static str {
    match t {
        "VOICE" => "Sprachnachricht",
        "AUDIO" => "Audio",
        "IMAGE" => "Foto",
        "VIDEO" => "Video",
        "FILE" => "Datei",
        "STICKER" => "Sticker",
        "LOCATION" => "Standort",
        _ => "",
    }
}

/// Lesbarer Nachrichtentyp für die Chatliste: Sprachnachrichten, die als AUDIO ohne `isVoiceNote` kommen (z. B. Snapchat),
/// heißen „Sprachnachricht“ statt „Audio“ – nur typische Musikdateien bleiben „Audio“.
pub fn msg_kind_name(m: &Value) -> &'static str {
    let t = upper(m, "type");
    let att = arr(m, "attachments");
    let has_audio = att.iter().any(|a| a.is_object() && kind(a) == Ok("audio"));
    if t == "VOICE" || att.iter().any(|a| a.is_object() && gb(a, "isVoiceNote")) {
        return "Sprachnachricht";
    }
    if t == "AUDIO" || has_audio {
        let music = !att.is_empty()
            && att.iter().filter(|a| a.is_object()).all(|a| {
                let n = gs(a, "fileName").to_lowercase();
                let ext = n.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
                matches!(ext, "mp3" | "flac" | "wav" | "aiff" | "alac")
                    && !["voice", "sprach", "ptt", "audio", "rec", "memo"].iter().any(|w| n.contains(w))
            });
        return if music { "Audio" } else { "Sprachnachricht" };
    }
    kind_name(&t)
}

/// `preview(p, group)`; `None`/kein Objekt gibt `Null`. `Err`, wo Python aussteigt (`text` bzw. bei Gruppen `senderName` kein Text).
pub fn preview(p: Option<&Value>, group: bool) -> Result<Value, PyErr> {
    let Some(p) = p.filter(|p| p.is_object()) else { return Ok(Value::Null) };
    need_str(p, "text", "preview: text ist kein Text")?;
    if group && !gb(p, "isSender") {
        need_str(p, "senderName", "preview: senderName ist kein Text")?;
    }
    let text = py_strip(&squash_ws(&plain(gs(p, "text")))).to_string();
    let text = head_chars(&text, 140).to_string();
    let mine = gb(p, "isSender");
    let sender = if mine || !group { String::new() } else { head_chars(gs(p, "senderName").split(' ').next().unwrap_or(""), 40).to_string() };
    let mut out = json!({"text": text, "mine": mine, "sender": sender, "at": p.get("timestamp").filter(|v| truthy(v)).cloned().unwrap_or(json!(""))});
    if text.is_empty() && p.get("id").is_some_and(truthy) {
        out["_mid"] = json!(py_str(&p["id"]));
        let k = msg_kind_name(p);
        if !k.is_empty() || p.get("type").is_some_and(truthy) {
            out["kind"] = json!(k);
        }
    }
    Ok(out)
}

/// Neueste Nachricht für die Vorschau: Gelöschtes (bei Beeper oder hier) zählt nicht, Reaktionen schon – außer auf Gelöschtes oder auf
/// etwas, das nicht mitgeladen ist (dann wüsste die Vorschau nicht, worauf).
pub fn last_shown(items: &[Value], gone: &HashSet<String>, single: bool) -> Option<Value> {
    let mut order: Vec<String> = vec![];
    let mut by: HashMap<String, &Value> = HashMap::new();
    for m in items.iter().filter(|m| m.is_object()) {
        let id = m.get("id").map_or_else(|| "None".into(), py_str);
        if by.insert(id.clone(), m).is_none() {
            order.push(id);
        }
    }
    let dead = |m: &Value| gb(m, "isDeleted") || gone.contains(&m.get("id").map_or_else(|| "None".into(), py_str)) || (single && is_member_noise(m));
    let mut sorted: Vec<&Value> = order.iter().map(|k| by[k]).collect();
    sorted.sort_by(|a, b| gs(b, "timestamp").cmp(gs(a, "timestamp")));
    for m in sorted {
        if dead(m) {
            continue;
        }
        if upper(m, "type") == "REACTION" {
            let to = m.get("linkedMessageID").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            match by.get(&to) {
                Some(t) if !dead(t) => {}
                _ => continue,
            }
        }
        return Some(m.clone());
    }
    None
}

/// `str.strip` auf Zeichen, die Python als Leerraum sieht, ohne Kopie – kleine Hilfe für Aufrufer.
pub fn is_blank(s: &str) -> bool {
    s.chars().all(py_isspace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noset() -> HashSet<String> {
        HashSet::new()
    }

    #[test]
    fn chats_parsen() {
        let text = "# Chats\n\nFound 2+ chats (showing 2)\nNext page (older): cursor='abc', direction='before'\n\n## Luka (chatID: 1)\nChat on snapchat with Luka, me.\n**Type**: single\n**Last Activity**: 2026-11-12T10:38:01.465Z\n\n## Maurice (chatID: 2)\nChat on Beeper (Matrix) (matrix) with me. It has 4 unread messages.\n**Type**: group\n**Last Activity**: 2026-11-12T10:35:40.548Z\nThis chat is muted.\n";
        let (items, nxt) = parse_chats(text);
        assert_eq!(nxt.as_deref(), Some("abc"));
        assert_eq!(
            items[0],
            json!({"id": "1", "title": "Luka", "network": "snapchat", "type": "single", "at": "2026-11-12T10:38:01.465Z", "unread": 0, "muted": false})
        );
        assert_eq!(items[1]["network"], "matrix");
        assert_eq!(items[1]["unread"], 4);
        assert_eq!(items[1]["muted"], true);
    }

    #[test]
    fn html_zu_text() {
        assert_eq!(plain("&quot;frei&quot;"), "\"frei\"");
        assert_eq!(plain("<p>Hallo<br/>Welt</p><p>x</p>"), "Hallo\nWelt\nx");
        assert_eq!(plain("<a href=\"https://a.de/x\">Seite</a> und <a href='https://b.de'>https://b.de</a>"), "Seite (https://a.de/x) und https://b.de");
        assert_eq!(plain("[Anna](https://matrix.to/#/@anna:x) hi"), "@Anna hi");
        assert_eq!(plain("<mx-reply>alt</mx-reply>neu"), "neu");
        assert_eq!(plain("<ul><li>a</li><li>b</li></ul>"), "• a\n• b");
        assert_eq!(plain("Einladung<hr>This invitation"), "Einladung\nThis invitation");
    }

    #[test]
    fn python_steigt_aus() {
        // wo Python eine Ausnahme wirft (→ 500), meldet Rust `Err`
        assert!(kind(&Value::Null).is_err());
        assert!(kind(&json!({"mimeType": 5})).is_err());
        assert_eq!(kind(&json!({"mimeType": 0, "type": ""})), Ok("file"));
        assert!(message(&json!({"text": 7}), &noset(), &HashMap::new(), &|_| None).is_err());
        assert!(message(&json!({"attachments": [null]}), &noset(), &HashMap::new(), &|_| None).is_err());
        assert!(message(&json!("x"), &noset(), &HashMap::new(), &|_| None).is_err());
        assert!(preview(Some(&json!({"text": 7})), false).is_err());
        assert!(preview(Some(&json!({"text": "a", "senderName": 3})), true).is_err());
        assert!(preview(Some(&json!({"text": "a", "senderName": 3, "isSender": true})), true).is_ok());
        assert_eq!(preview(Some(&json!("x")), true), Ok(Value::Null));
    }

    #[test]
    fn nachricht_form() {
        let m = json!({"id": "9", "timestamp": "2026-11-12T10:40:00Z", "senderID": "@luka:x", "senderName": "Luka", "type": "VOICE", "text": "", "isSender": false,
                       "attachments": [{"srcURL": "mxc://x/voice", "type": "audio", "mimeType": "audio/ogg", "isVoiceNote": true, "duration": 12, "transcription": {"transcription": " Hallo "}}],
                       "reactions": [{"reactionKey": "👍", "isSender": true}, {"reactionKey": "👍"}]});
        let o = message(&m, &noset(), &HashMap::new(), &|_| None).expect("gültige Nachricht");
        assert_eq!(o["files"][0]["transcript"], "Hallo");
        assert_eq!(o["files"][0]["duration"], 12);
        assert_eq!(o["reactions"], json!([{"key": "👍", "n": 2, "mine": true}]));
        assert_eq!(o["reply_to"], Value::Null);
        assert!(o.get("snap").is_none());
    }

    #[test]
    fn bearbeiten() {
        let m = json!({"timestamp": "2026-11-25T11:30:42Z", "editedTimestamp": "2026-11-25T11:30:44.167Z"});
        assert!(!real_edit(&m));
        assert!(real_edit(&json!({"timestamp": "2026-11-25T11:30:42Z", "editedTimestamp": "2026-11-25T11:41:04.167Z"})));
        assert_eq!(caps_edit(None), None);
        assert_eq!(caps_edit(Some(&json!({"reply": 2}))), Some(false));
        assert_eq!(caps_edit(Some(&json!({"edit": 2}))), Some(true));
        assert_eq!(caps_edit(Some(&json!({"edit": 0}))), Some(false));
    }

    #[test]
    fn sprachnachricht_typ() {
        assert_eq!(msg_kind_name(&json!({"type": "AUDIO", "attachments": [{"type": "audio", "mimeType": "audio/mp4", "fileName": "voice-message.m4a"}]})), "Sprachnachricht");
        assert_eq!(msg_kind_name(&json!({"type": "AUDIO", "attachments": []})), "Sprachnachricht");
        assert_eq!(msg_kind_name(&json!({"type": "AUDIO", "attachments": [{"type": "audio", "mimeType": "audio/mpeg", "fileName": "Song.mp3"}]})), "Audio");
    }
}
