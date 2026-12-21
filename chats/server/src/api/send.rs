//! Schreiben (api.py): Senden (mit Erwähnungen, „Gesendet von …“ und echter ID), Antworten auf Storys, Dateien und Sprachnachrichten
//! hochladen (ffmpeg → Ogg/Opus), Reaktionen, Bearbeiten, Löschen und Weiterleiten.
use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

use axum::response::Response;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};

use super::list::mark_gone;
use super::media::{bytes_response, check_src, media_bytes};
use super::messages::{chat_caps, fetch_messages};
use super::shape::caps_edit;
use super::{body_bool, check_ids, db, json_resp, multipart_form, now, ApiResult, Req};
use crate::error::ApiError;
use crate::hooks;
use crate::state::Shared;
use crate::util::{head_chars, is_word, iso_to_ts, py_str, py_str_any, py_strip, quote, round2, truthy};

/// direkt nach dem Senden (~7 s), solange wartet der Agent auf die echte ID
pub const SENT_WAIT: [f64; 5] = [0.4, 0.8, 1.2, 2.0, 3.0];
/// danach im Hintergrund (~4 min)
pub const SENT_WAIT_BG: [f64; 6] = [5.0, 10.0, 15.0, 30.0, 60.0, 120.0];
/// Cloudflare lässt pro Anfrage höchstens 100 MB durch
const UPLOAD_MAX: usize = 95 * 1024 * 1024;
/// WhatsApp spielt eine Sprachnachricht nur ab, wenn der Typ genau so lautet. Mit nacktem "audio/ogg" kommt sie beim Empfänger mit Häkchen an,
/// lässt sich dort aber nicht öffnen (so gesehen am 17.11.2026; Beepers eigene Sprachnachrichten tragen "; codecs=opus").
pub const VOICE_MIME: &str = "audio/ogg; codecs=opus";
/// Aufbereitung vor dem Senden: highpass/lowpass schneiden Rumpeln und hohes Zischen außerhalb der Stimme ab, afftdn lernt das
/// Grundrauschen laufend mit (tn=1, z. B. Handy abgelegt oder beim Gehen) und senkt es um 14 dB, adeclick glättet kurze Knackser
/// (Reiben am Handy), deesser dämpft scharfe S-Laute. Erst danach hebt loudnorm auf −16 LUFS, damit das Rauschen nicht mit angehoben wird.
/// Getestet mit ffmpeg 5.1 (Debian bookworm wie im Image): Rauschen über 6 kHz −22 dB, Lautstärke gleich, ca. 0,2 s mehr Rechenzeit.
const VOICE_FILTER: &str = "highpass=f=80,lowpass=f=9000,afftdn=nr=14:nf=-42:tn=1,adeclick=w=55:o=75,deesser=i=0.4,\
loudnorm=I=-16:TP=-1.5:LRA=11,aresample=48000,asetpts=N/SR/TB";

fn str_too_long(loc: &[Value], s: &str, max: usize) -> ApiResult<()> {
    if s.chars().count() > max {
        return Err(ApiError::str_too_long(loc, max, &json!(s)));
    }
    Ok(())
}

fn str_too_short(loc: &[Value], s: &str, min: usize) -> ApiResult<()> {
    if s.chars().count() < min {
        return Err(ApiError::str_too_short(loc, min, &json!(s)));
    }
    Ok(())
}

fn path_q(chat_id: &str) -> String {
    format!("/v1/chats/{}", quote(chat_id))
}

/// `_older` eines Chats vergessen (ältere Seiten neu holen, sonst stünde dort Gelöschtes oder der alte Text).
fn drop_older(st: &Shared, chat_id: &str) {
    st.api.c().older.retain(|k, _| k.0 != chat_id);
}

/// `re.sub(r"[\\/\x00-\x1f]", "_", name)[:200]`
fn safe_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c == '\\' || c == '/' || (c as u32) < 0x20 { '_' } else { c }).collect();
    head_chars(&s, 200).to_string()
}

// ---------------- Löschen ----------------
/// everyone=true: für alle löschen (wenn das Netzwerk es kann), sonst nur bei mir. Geht nur über die REST-API von Beeper.
pub async fn delete_message(st: Shared, r: Req) -> ApiResult<Response> {
    let (chat_id, msg_id) = (r.p("chat_id").to_string(), r.p("msg_id").to_string());
    let everyone = r.qbool("everyone")?;
    let path = format!("{}/messages/{}?forEveryone={}", path_q(&chat_id), quote(&msg_id), if everyone { "true" } else { "false" });
    st.api.rest.call("DELETE", &path, None).await?;
    if !everyone {
        let (c, m) = (chat_id.clone(), msg_id.clone());
        db(&st, move |s| s.hide(&c, &m)).await?;
    }
    mark_gone(&st, &chat_id, &msg_id); // war es die letzte Nachricht, rutscht der Chat in der Liste wieder dorthin, wo er vorher stand
    drop_older(&st, &chat_id);
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- Senden ----------------
#[derive(Deserialize, Clone)]
pub struct Mention {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct Send {
    text: String,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    mentions: Vec<Mention>,
    #[serde(default)]
    by: String,
    #[serde(default)]
    src: String,
}

/// `^@[\w.=+/-]+:[\w.-]+$` (Python: `$` auch vor einem abschließenden Zeilenumbruch)
fn matrix_user(id: &str) -> bool {
    let id = id.strip_suffix('\n').unwrap_or(id);
    let Some(rest) = id.strip_prefix('@') else { return false };
    let Some((user, host)) = rest.split_once(':') else { return false };
    !user.is_empty() && !host.is_empty() && user.chars().all(|c| is_word(c) || ".=+/-".contains(c)) && host.chars().all(|c| is_word(c) || ".-".contains(c))
}

/// `re.sub(rf"(?<![\w\[])@{re.escape(name)}(?![\w])", label, text)`: nicht überlappend von links, Umgebung im ursprünglichen Text.
fn replace_mention(text: &str, name: &str, label: &str) -> String {
    let cs: Vec<char> = text.chars().collect();
    let pat: Vec<char> = std::iter::once('@').chain(name.chars()).collect();
    let mut out = String::with_capacity(text.len());
    let mut p = 0;
    while p < cs.len() {
        let hit = cs[p..].starts_with(&pat) && (p == 0 || !(is_word(cs[p - 1]) || cs[p - 1] == '[')) && cs.get(p + pat.len()).is_none_or(|c| !is_word(*c));
        if hit {
            out.push_str(label);
            p += pat.len();
        } else {
            out.push(cs[p]);
            p += 1;
        }
    }
    out
}

/// "@Name" im Text wird zur echten Erwähnung (Matrix-Link als Markdown; Beeper macht daraus die Erwähnung im jeweiligen Netzwerk).
pub fn with_mentions(text: &str, mentions: &[Mention]) -> String {
    let mut ms: Vec<&Mention> = mentions.iter().collect();
    ms.sort_by_key(|m| std::cmp::Reverse(m.name.chars().count())); // stabil wie `sorted(key=-len)`
    let mut text = text.to_string();
    for m in ms {
        let name = py_strip(&m.name);
        if name.is_empty() || !matrix_user(&m.id) {
            continue;
        }
        let label: String = name.chars().filter(|c| !matches!(c, '[' | ']' | '(' | ')' | '\\')).collect();
        text = replace_mention(&text, name, &format!("[{label}](https://matrix.to/#/{})", m.id));
    }
    text
}

fn src_ok(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    // pydantic prüft `pattern` mit Rusts regex: `$` ist das Textende
    RE.get_or_init(|| Regex::new(r"^((routine|reminder|chat):[A-Za-z0-9_-]{1,60})?$").expect("gültig")).is_match(s)
}

/// IDs der eigenen Nachrichten auf der neuesten Seite; `None` = ließ sich nicht laden (dann nur über die Zeit).
async fn own_ids(st: &Shared, chat_id: &str) -> Option<HashSet<String>> {
    match fetch_messages(st, chat_id, "", "", false).await {
        Ok(d) => Some(
            d.get("items")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter(|m| m.get("isSender").is_some_and(truthy) && m.get("id").is_some_and(truthy)).map(|m| py_str(&m["id"])).collect())
                .unwrap_or_default(),
        ),
        Err(e) => {
            tracing::info!(target: "ida.chats", "Eigene Nachrichten vor dem Senden nicht lesbar ({chat_id}): {}", py_str_any(&e.detail));
            None // darf das Senden nie verhindern
        }
    }
}

/// Findet die gerade gesendete Nachricht (eigene, gleicher Text, neu seit dem Senden) und gibt ihre echte ID zurück, leer = (noch)
/// nicht gefunden. Mit `key` (Sendung eines Agenten) wird sie daran gebunden; bei mehreren Treffern die zeitlich nächste.
pub async fn bind_sent(st: &Shared, chat_id: &str, key: &str, text: &str, t0: f64, before: Option<&HashSet<String>>, waits: &[f64]) -> String {
    let want = crate::store::norm(text);
    for w in waits {
        tokio::time::sleep(Duration::from_secs_f64(*w)).await;
        let d = match fetch_messages(st, chat_id, "", "", false).await {
            Ok(d) => d,
            Err(e) => {
                tracing::info!(target: "ida.chats", "Gesendete Nachricht nicht prüfbar ({chat_id}): {}", py_str_any(&e.detail));
                continue;
            }
        };
        let cid = chat_id.to_string();
        let taken = if key.is_empty() { HashSet::new() } else { db(st, move |s| s.agent_bound(&cid)).await.unwrap_or_default() };
        let mut hits: Vec<(f64, String)> = vec![];
        for m in d.get("items").and_then(Value::as_array).map_or(&[][..], Vec::as_slice) {
            let mid = m.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            if mid.is_empty() || !m.get("isSender").is_some_and(truthy) || taken.contains(&mid) || before.is_some_and(|b| b.contains(&mid)) {
                continue;
            }
            let at = iso_to_ts(&m.get("timestamp").filter(|v| truthy(v)).map(py_str).unwrap_or_default());
            let t = m.get("text").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
            let Some(at) = at else { continue };
            if crate::store::norm(&t) != want || !(t0 - 60.0 <= at && at <= t0 + crate::store::AGENT_MATCH_S) {
                continue;
            }
            hits.push(((at - t0).abs(), mid));
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (_, mid) in hits {
            if key.is_empty() {
                return mid;
            }
            let (k, m2) = (key.to_string(), mid.clone());
            if db(st, move |s| s.bind_agent_sent(&k, &m2)).await.unwrap_or(false) {
                return mid;
            }
        }
        if !key.is_empty() {
            let k = key.to_string();
            // schon anders zugeordnet (z. B. beim Laden des Chats)
            if let Ok(Some(row)) = db(st, move |s| s.agent_sent(&k)).await {
                if !row.id.is_empty() {
                    return row.id;
                }
            }
        }
    }
    String::new()
}

pub async fn send(st: Shared, r: Req) -> ApiResult<Response> {
    let raw = r.raw();
    let body: Send = r.json()?;
    let l = |k: &str| [json!("body"), json!(k)];
    str_too_short(&l("text"), &body.text, 1)?;
    str_too_long(&l("text"), &body.text, 8000)?;
    if body.mentions.len() > 50 {
        return Err(ApiError::len_out_of_range("List", &l("mentions"), 50, body.mentions.len(), false, &raw["mentions"]));
    }
    for (i, m) in body.mentions.iter().enumerate() {
        str_too_long(&[json!("body"), json!("mentions"), json!(i), json!("id")], &m.id, 300)?;
        str_too_long(&[json!("body"), json!("mentions"), json!(i), json!("name")], &m.name, 120)?;
    }
    str_too_long(&l("by"), &body.by, 60)?;
    str_too_long(&l("src"), &body.src, 80)?;
    if !src_ok(&body.src) {
        return Err(ApiError::validation(vec![json!({"type": "string_pattern_mismatch", "loc": ["body", "src"],
            "msg": "String should match pattern '^((routine|reminder|chat):[A-Za-z0-9_-]{1,60})?$'", "input": body.src,
            "ctx": {"pattern": "^((routine|reminder|chat):[A-Za-z0-9_-]{1,60})?$"}})]));
    }
    let want_id = body_bool(&raw, "want_id", false)?;
    let chat_id = r.p("chat_id").to_string();
    check_reply_allowed(&st, &chat_id)?;
    let text = crate::privacy::clean_links(py_strip(&body.text)); // Tracking-Parameter aus Links (gleiche Regeln wie cleanLinks in der App)
    if text.is_empty() {
        return Err(ApiError::new(400, "Leere Nachricht"));
    }
    if hooks::igstories_is_story_id(body.reply_to.as_deref()) {
        // Antwort auf eine Instagram-Story (nur hier im Chat): als echte Story-Antwort an Instagram
        check_ids(&[&chat_id])?;
        hooks::igstories_reply(&st, &chat_id, body.reply_to.as_deref().unwrap_or(""), &text).await?;
        hooks::stats_on_chat_activity(&st, &chat_id, "");
        return Ok(json_resp(&json!({"ok": true, "info": "Story-Antwort"})));
    }
    let by = py_strip(&body.by).to_string();
    let (t0, find) = (now(&st), want_id || !by.is_empty());
    // was schon da war, ist sicher nicht die neue Nachricht
    let before = if find { own_ids(&st, &chat_id).await } else { None };
    let mut key = String::new();
    if !by.is_empty() {
        let (c, t, b, s) = (chat_id.clone(), text.clone(), body.by.clone(), body.src.clone());
        key = db(&st, move |x| x.note_agent_send(&c, &t, &b, &s)).await?;
    }
    let rich = if body.mentions.is_empty() { text.clone() } else { with_mentions(&text, &body.mentions) };
    let reply = body.reply_to.clone().filter(|x| !x.is_empty());
    let info = if rich != text {
        // mit Erwähnung: über die REST-API (nimmt Markdown an)
        check_ids(&[&chat_id])?;
        let mut b = json!({"text": rich});
        if let Some(x) = &reply {
            b["replyToMessageID"] = json!(x);
        }
        let out = st.api.rest.call("POST", &format!("{}/messages", path_q(&chat_id)), Some(&b)).await?;
        head_chars(&py_str_any(&out), 300).to_string()
    } else {
        let args = json!({"chatID": chat_id, "text": text, "replyToMessageID": body.reply_to});
        let t = st.api.beeper.text("send_message", args).await?;
        head_chars(&t, 300).to_string()
    };
    hooks::stats_on_chat_activity(&st, &chat_id, "");
    let mut res = json!({"ok": true, "info": info});
    // Die neue Nachricht bekommt (wie jede) ihre echte Beeper-ID; die geben wir zurück, damit der normale Link /chat/…?m=… gilt.
    // Mit `by` hängt „Gesendet von …“ sofort fest an dieser ID statt später über Text und Zeit.
    let mid = if find { bind_sent(&st, &chat_id, &key, &text, t0, before.as_ref(), &st.api.sent_wait()).await } else { String::new() };
    if !mid.is_empty() {
        res["id"] = json!(mid);
    } else if !key.is_empty() {
        // dauert beim Netzwerk länger: im Hintergrund weiter zuordnen (sonst greift beim Laden Text und Zeit)
        let st2 = st.clone();
        tokio::spawn(async move {
            let waits = st2.api.sent_wait_bg();
            bind_sent(&st2, &chat_id, &key, &text, t0, before.as_ref(), &waits).await;
        });
    }
    Ok(json_resp(&res))
}

/// `api.send(chat_id, Send(text, reply_to, mentions))` ohne Absender-Angabe (z. B. „Später senden“): derselbe Weg wie aus der App.
pub async fn send_plain(st: &Shared, chat_id: &str, text: &str, reply_to: Option<&str>, mentions: &[Mention]) -> ApiResult<String> {
    check_reply_allowed(st, chat_id)?;
    let text = crate::privacy::clean_links(py_strip(text));
    if text.is_empty() {
        return Err(ApiError::new(400, "Leere Nachricht"));
    }
    if hooks::igstories_is_story_id(reply_to) {
        check_ids(&[chat_id])?;
        hooks::igstories_reply(st, chat_id, reply_to.unwrap_or(""), &text).await?;
        hooks::stats_on_chat_activity(st, chat_id, "");
        return Ok("Story-Antwort".into());
    }
    let rich = if mentions.is_empty() { text.clone() } else { with_mentions(&text, mentions) };
    let reply = reply_to.filter(|x| !x.is_empty());
    let info = if rich != text {
        check_ids(&[chat_id])?;
        let mut b = json!({"text": rich});
        if let Some(x) = reply {
            b["replyToMessageID"] = json!(x);
        }
        let out = st.api.rest.call("POST", &format!("{}/messages", path_q(chat_id)), Some(&b)).await?;
        head_chars(&py_str_any(&out), 300).to_string()
    } else {
        let args = json!({"chatID": chat_id, "text": text, "replyToMessageID": reply_to});
        head_chars(&st.api.beeper.text("send_message", args).await?, 300).to_string()
    };
    hooks::stats_on_chat_activity(st, chat_id, "");
    Ok(info)
}

// ---------------- Reaktionen ----------------
/// Reaktion setzen (Emoji) – über die REST-API von Beeper Desktop.
pub async fn react(st: Shared, r: Req) -> ApiResult<Response> {
    #[derive(Deserialize)]
    struct React {
        key: String,
    }
    let b: React = r.json()?;
    str_too_short(&[json!("body"), json!("key")], &b.key, 1)?;
    str_too_long(&[json!("body"), json!("key")], &b.key, 64)?;
    let (chat_id, msg_id) = (r.p("chat_id"), r.p("msg_id"));
    check_ids(&[chat_id, msg_id])?;
    st.api.rest.call("POST", &format!("{}/messages/{}/reactions", path_q(chat_id), quote(msg_id)), Some(&json!({"reactionKey": b.key}))).await?;
    Ok(json_resp(&json!({"ok": true})))
}

pub async fn unreact(st: Shared, r: Req) -> ApiResult<Response> {
    let key = r.req_q("key")?;
    let (chat_id, msg_id) = (r.p("chat_id"), r.p("msg_id"));
    check_ids(&[chat_id, msg_id])?;
    if !(1..=64).contains(&key.chars().count()) {
        return Err(ApiError::new(400, "Ungültige Reaktion"));
    }
    st.api.rest.call("DELETE", &format!("{}/messages/{}/reactions/{}", path_q(chat_id), quote(msg_id), quote(&key)), None).await?;
    Ok(json_resp(&json!({"ok": true})))
}

// ---------------- Dateien und Sprachnachrichten senden (REST-API von Beeper Desktop) ----------------
/// `repr(bytes)` (nur fürs Log)
fn bytes_repr(b: &[u8]) -> String {
    let mut s = String::from("b'");
    for &x in b {
        match x {
            b'\\' => s.push_str("\\\\"),
            b'\'' => s.push_str("\\'"),
            b'\n' => s.push_str("\\n"),
            b'\r' => s.push_str("\\r"),
            b'\t' => s.push_str("\\t"),
            0x20..=0x7e => s.push(x as char),
            _ => s.push_str(&format!("\\x{x:02x}")),
        }
    }
    s.push('\'');
    s
}

/// In einem zusammengeführten Chat auf „nur mitlesen“ gestellt: darüber wird nichts gesendet (Antworten, Dateien, Weiterleiten, Geplantes).
fn check_reply_allowed(st: &Shared, chat_id: &str) -> ApiResult<()> {
    if st.store.is_noreply(chat_id)? {
        return Err(ApiError::new(409, "Über diesen Chat wird nur mitgelesen – antworte über einen anderen Chat der Zusammenführung"));
    }
    Ok(())
}

fn ffmpeg_found() -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("ffmpeg").is_file()))
}

/// Sprachaufnahme aus dem Browser (WebM/MP4) → Ogg/Opus, das Format, das WhatsApp, Signal & Co. als Sprachnachricht erwarten.
/// Über Dateien statt Pipes: So kann ffmpeg in der Aufnahme springen (MP4 mit moov am Ende, WebM ohne Längenangabe).
/// Geht es schief, steht der Grund im Log – `None` heißt: nicht umgewandelt.
pub async fn to_ogg(data: &[u8]) -> Option<Vec<u8>> {
    if !ffmpeg_found() {
        tracing::warn!(target: "ida.chats", "Sprachnachricht: ffmpeg fehlt, nicht umgewandelt");
        return None;
    }
    let tmp = tempfile_dir()?;
    let (src, dst) = (tmp.join("in"), tmp.join("out.ogg"));
    let result = async {
        tokio::fs::write(&src, data).await.ok()?;
        // Wie WhatsApps eigene Sprachnachrichten: 120-ms-Pakete, keine Zusatzangaben (Sprache, Encoder), 48 kbit/s. asetpts zählt die Zeit ab 0
        // neu (sonst lehnt WhatsApp auf Android Aufnahmen ab, die knapp vor 0 beginnen); VOICE_FILTER entrauscht vorher und hebt dann auf −16 LUFS; aresample holt die 192 kHz von loudnorm auf 48 kHz zurück (ausführlich in api.py).
        let child = tokio::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&src)
            .args([
                "-vn",
                "-map",
                "0:a:0",
                "-map_metadata",
                "-1",
                "-fflags",
                "+bitexact",
                "-flags:a",
                "+bitexact",
                "-ac",
                "1",
                "-ar",
                "48000",
                "-af",
                VOICE_FILTER,
            ])
            .args(["-c:a", "libopus", "-b:a", "48k", "-application", "voip", "-frame_duration", "120", "-f", "ogg"])
            .arg(&dst)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let Ok(done) = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output()).await else {
            tracing::warn!(target: "ida.chats", "Sprachnachricht: ffmpeg nach 60 s abgebrochen (Aufnahme {} Bytes)", data.len());
            return None;
        };
        let done = done.ok()?;
        let out = tokio::fs::read(&dst).await.unwrap_or_default();
        if !done.status.success() || !out.starts_with(b"OggS") {
            let err = String::from_utf8_lossy(&done.stderr);
            let err = py_strip(&err);
            let tail: String = err.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
            let code = done.status.code().map_or_else(|| "None".to_string(), |c| c.to_string());
            tracing::warn!(target: "ida.chats", "Sprachnachricht: ffmpeg fehlgeschlagen (Code {code}, Aufnahme {} Bytes, Anfang {}, Ergebnis {} Bytes): {tail}",
                data.len(), bytes_repr(&data[..data.len().min(12)]), out.len());
            return None;
        }
        Some(out)
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&tmp).await;
    result
}

/// `tempfile.TemporaryDirectory(prefix="voice-")`
fn tempfile_dir() -> Option<std::path::PathBuf> {
    let d = std::env::temp_dir().join(format!("voice-{}", hex::encode(rand::random::<[u8; 6]>())));
    std::fs::create_dir(&d).ok()?;
    Some(d)
}

pub fn att_type(mime: &str, voice: bool) -> &'static str {
    if voice {
        return "voice-note";
    }
    if mime == "image/gif" {
        return "gif";
    }
    ["image", "video", "audio"].into_iter().find(|t| mime.starts_with(&format!("{t}/"))).unwrap_or("file")
}

fn snap_file(name: &str) -> bool {
    name.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("SNAP-"))
}

/// Datei zu Beeper hochladen und als Anhang in einen Chat schicken.
#[allow(clippy::too_many_arguments)]
pub async fn send_attachment(
    st: &Shared,
    chat_id: &str,
    data: Vec<u8>,
    name: &str,
    mime: &str,
    kind: &str,
    duration: f64,
    text: &str,
    reply_to: &str,
) -> ApiResult<Value> {
    let what = format!("{kind} an {chat_id} ({mime}, {} Bytes)", data.len()); // fürs Log: ohne Text und Dateiname
    let r = match st.api.rest.upload(name, data, mime).await? {
        Ok(r) => r,
        Err(why) => {
            tracing::warn!(target: "ida.chats", "Anhang {what} nicht gesendet: Beeper beim Hochladen nicht erreichbar ({why})");
            return Err(ApiError::new(502, "Beeper nicht erreichbar"));
        }
    };
    let up = if r.status == 200 { r.json().unwrap_or(json!({})) } else { json!({}) };
    let upload_id = up.get("uploadID").filter(|v| truthy(v)).cloned();
    let Some(upload_id) = upload_id.filter(|_| up.is_object()) else {
        let err = up.get("error").filter(|v| up.is_object() && truthy(v)).map_or_else(|| r.text(), py_str_any);
        tracing::warn!(target: "ida.chats", "Anhang {what} nicht gesendet: Hochladen zu Beeper ging nicht (HTTP {}): {}", r.status, head_chars(&err, 200));
        return Err(ApiError::new(502, format!("Beeper: Hochladen ging nicht ({})", head_chars(&err, 150))));
    };
    let mut att = json!({"uploadID": upload_id, "type": kind, "mimeType": mime, "fileName": name});
    if duration != 0.0 && 0.0 < duration && duration < 36000.0 {
        att["duration"] = json!(round2(duration));
    }
    let mut body = json!({"attachment": att});
    let t = crate::privacy::clean_links(py_strip(text));
    let t = t.as_str();
    if !t.is_empty() {
        body["text"] = json!(head_chars(t, 8000));
    }
    if !reply_to.is_empty() {
        body["replyToMessageID"] = json!(reply_to);
    }
    let res = match st.api.rest.call("POST", &format!("{}/messages", path_q(chat_id)), Some(&body)).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(target: "ida.chats", "Anhang {what} hochgeladen, aber nicht verschickt (HTTP {}): {}", e.status.as_u16(), py_str_any(&e.detail));
            return Err(e);
        }
    };
    if !t.is_empty() || !snap_file(name) {
        hooks::stats_on_chat_activity(st, chat_id, "");
    }
    Ok(res)
}

/// Bild, Video, Datei oder Sprachnachricht senden: erst zu Beeper hochladen, dann als Anhang verschicken.
/// Vorhören beim Aufnehmen: dieselbe Filterung wie beim Senden, aber nur zurückgeben, nichts senden.
pub async fn voice_preview(st: Shared, r: Req) -> ApiResult<Response> {
    let form = multipart_form(&r).await;
    let Some(file) = form.files.get("file") else {
        return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body", "file"], "msg": "Field required", "input": null})]));
    };
    if file.data.is_empty() {
        return Err(ApiError::new(400, "Leere Datei"));
    }
    if file.data.len() > UPLOAD_MAX {
        return Err(ApiError::new(413, "Datei zu groß (höchstens 95 MB)"));
    }
    let Some(ogg) = to_ogg(&file.data).await else {
        return Err(ApiError::new(422, "Aufnahme konnte nicht umgewandelt werden"));
    };
    Ok(bytes_response(&st, &r, &ogg, "audio/ogg", "Vorschau.ogg"))
}

pub async fn upload(st: Shared, r: Req) -> ApiResult<Response> {
    let form = multipart_form(&r).await;
    let Some(file) = form.files.get("file") else {
        return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body", "file"], "msg": "Field required", "input": null})]));
    };
    let (text, reply_to) = (form.text("text", ""), form.text("reply_to", ""));
    let voice = form.flag("voice")?;
    let duration = form.float("duration")?;
    let sticker = form.flag("sticker")?;
    let keep_meta = form.flag("keep_meta")?; // Knopf über dem Senden-Knopf: Standort, Kamera usw. ausnahmsweise mitschicken
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    check_reply_allowed(&st, &chat_id)?;
    if !reply_to.is_empty() {
        check_ids(&[&reply_to])?;
        if reply_to.starts_with("igs:") {
            return Err(ApiError::new(400, "Auf Storys kannst du nur mit Text antworten"));
        }
    }
    let mut data = file.data.clone();
    if data.is_empty() {
        return Err(ApiError::new(400, "Leere Datei"));
    }
    if data.len() > UPLOAD_MAX {
        return Err(ApiError::new(413, "Datei zu groß (höchstens 95 MB)"));
    }
    let mut name = safe_name(file.filename.as_deref().filter(|f| !f.is_empty()).unwrap_or("datei"));
    if name.is_empty() {
        name = "datei".into();
    }
    let ct = file.content_type.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| "application/octet-stream".into());
    let mut mime = py_strip(ct.split(';').next().unwrap_or("")).to_lowercase();
    let mut preview: Option<String> = None; // gefilterte Sprachnachricht: die wartende Blase der App spielt sie statt der rohen Aufnahme ab
    if voice {
        if let Some(ogg) = to_ogg(&data).await {
            let key = format!("voicepre:{}", hex::encode(rand::random::<[u8; 8]>()));
            st.api.c().media.set(key.clone(), (std::sync::Arc::new(ogg.clone()), VOICE_MIME.to_string()));
            preview = Some(key);
            (data, mime, name) = (ogg, VOICE_MIME.into(), "Sprachnachricht.ogg".into());
        } else if data.starts_with(b"OggS") {
            mime = VOICE_MIME.into(); // schon Ogg/Opus (Firefox): nur den Typ richtig setzen
        } else {
            // Rohes WebM/MP4 als Sprachnachricht würde bei WhatsApp & Co. ankommen (Häkchen!), sich aber nicht abspielen lassen
            tracing::warn!(target: "ida.chats", "Sprachnachricht an {chat_id} nicht gesendet: ließ sich nicht umwandeln ({mime}, {} Bytes)", data.len());
            return Err(ApiError::new(422, "Die Aufnahme ließ sich nicht umwandeln – bitte nochmal aufnehmen"));
        }
    }
    // Favoriten-Sticker: kommt als Sticker an, nicht als Foto
    let kind = if sticker && mime.starts_with("image/") { "sticker" } else { att_type(&mime, voice) };
    if !keep_meta && matches!(kind, "image" | "sticker") {
        match crate::privacy::strip_image(&data) {
            crate::privacy::Strip::Done(clean) => data = clean,
            crate::privacy::Strip::Broken => {
                tracing::warn!(target: "ida.chats", "Foto an {chat_id}: Metadaten ließen sich nicht entfernen ({mime}, {} Bytes) – Original gesendet", data.len());
            }
            crate::privacy::Strip::Clean | crate::privacy::Strip::Unsupported => {}
        }
    }
    let out = send_attachment(&st, &chat_id, data, &name, &mime, kind, duration, &text, &reply_to).await?;
    let id = match &out {
        Value::Object(o) => o.get("pendingMessageID").cloned().unwrap_or(Value::Null),
        _ => return Err(ApiError::internal("Beeper: Antwort ist kein Objekt")), // Python: `out.get` scheitert
    };
    let mut res = json!({"ok": true, "id": id, "type": kind});
    if let Some(p) = preview {
        res["preview"] = json!(p);
    }
    Ok(json_resp(&res))
}

// ---------------- Bearbeiten und Weiterleiten ----------------
/// Eigene Textnachricht bearbeiten (Beeper: nur Text, keine Nachrichten mit Anhang; ob es geht, entscheidet das Netzwerk).
pub async fn edit(st: Shared, r: Req) -> ApiResult<Response> {
    #[derive(Deserialize)]
    struct Edit {
        text: String,
    }
    let b: Edit = r.json()?;
    str_too_short(&[json!("body"), json!("text")], &b.text, 1)?;
    str_too_long(&[json!("body"), json!("text")], &b.text, 8000)?;
    let (chat_id, msg_id) = (r.p("chat_id").to_string(), r.p("msg_id").to_string());
    check_ids(&[&chat_id, &msg_id])?;
    let text = crate::privacy::clean_links(py_strip(&b.text));
    if text.is_empty() {
        return Err(ApiError::new(400, "Leere Nachricht"));
    }
    if caps_edit(chat_caps(&st, &chat_id).await.as_ref()) == Some(false) {
        return Err(ApiError::new(400, "Dieses Netzwerk kann keine Nachrichten bearbeiten"));
    }
    st.api.rest.call("PUT", &format!("{}/messages/{}", path_q(&chat_id), quote(&msg_id)), Some(&json!({"text": text}))).await?;
    drop_older(&st, &chat_id); // ältere Seiten dieses Chats neu holen, sonst stünde dort der alte Text
    Ok(json_resp(&json!({"ok": true})))
}

struct FwdFile {
    src: String,
    mime: String,
    name: String,
    kind: String,
    duration: f64,
    sticker: bool,
    gif: bool,
}

fn ext_of(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        _ => "bin",
    }
}

/// Der Körper von `forward` wie pydantic (`Forward` mit `FwdFile`): Grenzen, Standardwerte, lockere bool/float.
fn parse_forward(raw: &Value) -> ApiResult<(String, Vec<FwdFile>)> {
    if !raw.is_object() {
        return Err(if raw.is_null() {
            ApiError::validation(vec![json!({"type": "missing", "loc": ["body"], "msg": "Field required", "input": null})])
        } else {
            ApiError::validation(vec![
                json!({"type": "model_attributes_type", "loc": ["body"], "msg": "Input should be a valid dictionary or object to extract fields from", "input": raw}),
            ])
        });
    }
    let s = |v: Option<&Value>, loc: Vec<Value>, max: usize, default: &str| -> ApiResult<String> {
        match v {
            None => Ok(default.to_string()),
            Some(Value::String(x)) => {
                str_too_long(&loc, x, max)?;
                Ok(x.clone())
            }
            Some(other) => Err(ApiError::validation(vec![json!({"type": "string_type", "loc": loc, "msg": "Input should be a valid string", "input": other})])),
        }
    };
    let text = s(raw.get("text"), vec![json!("body"), json!("text")], 8000, "")?;
    let files_raw = match raw.get("files") {
        None => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(other) => {
            return Err(ApiError::validation(vec![
                json!({"type": "list_type", "loc": ["body", "files"], "msg": "Input should be a valid list", "input": other}),
            ]))
        }
    };
    if files_raw.len() > 10 {
        return Err(ApiError::len_out_of_range("List", &[json!("body"), json!("files")], 10, files_raw.len(), false, &raw["files"]));
    }
    let mut files = vec![];
    for (i, f) in files_raw.iter().enumerate() {
        let at = |k: &str| vec![json!("body"), json!("files"), json!(i), json!(k)];
        if !f.is_object() {
            return Err(ApiError::validation(vec![json!({"type": "model_attributes_type", "loc": ["body", "files", i],
                "msg": "Input should be a valid dictionary or object to extract fields from", "input": f})]));
        }
        let Some(src) = f.get("src") else {
            return Err(ApiError::validation(vec![json!({"type": "missing", "loc": ["body", "files", i, "src"], "msg": "Field required", "input": f})]));
        };
        let src = s(Some(src), at("src"), 4000, "")?;
        let duration = match f.get("duration") {
            None => 0.0,
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(x)) => x.trim().parse().map_err(|_| {
                ApiError::validation(vec![json!({"type": "float_parsing", "loc": at("duration"), "msg": "Input should be a valid number, unable to parse string as a number", "input": x})])
            })?,
            Some(other) => return Err(ApiError::validation(vec![json!({"type": "float_type", "loc": at("duration"), "msg": "Input should be a valid number", "input": other})])),
        };
        let flag = |k: &str| -> ApiResult<bool> {
            match f.get(k) {
                None => Ok(false),
                Some(v) => super::lax_bool(v, &["body", "files", &i.to_string(), k]),
            }
        };
        files.push(FwdFile {
            src,
            mime: s(f.get("mime"), at("mime"), 120, "")?,
            name: s(f.get("name"), at("name"), 200, "")?,
            kind: s(f.get("kind"), at("kind"), 10, "file")?,
            duration,
            sticker: flag("sticker")?,
            gif: flag("gif")?,
        });
    }
    Ok((text, files))
}

/// Daten, Typ und Name einer weitergeleiteten Datei (wie in Python bei allen drei Zielen gleich).
async fn fwd_file(st: &Shared, f: &FwdFile) -> ApiResult<(Vec<u8>, String, String)> {
    let (data, ct) = media_bytes(st, &f.src, &f.mime).await?;
    let mime = if ct != "application/octet-stream" {
        ct.clone()
    } else {
        Some(py_strip(f.mime.split(';').next().unwrap_or("")).to_lowercase()).filter(|m| !m.is_empty()).unwrap_or(ct.clone())
    };
    let mut name = safe_name(&f.name);
    if name.is_empty() {
        name = format!("datei.{}", ext_of(&mime));
    }
    Ok((data.to_vec(), mime, name))
}

/// Nachricht in einen anderen Chat weiterleiten. Beeper kennt kein echtes Weiterleiten: Text und Anhänge werden dort neu gesendet
/// (die Dateien holt der Dienst direkt bei Beeper, sie laufen nicht übers Handy).
pub async fn forward(st: Shared, r: Req) -> ApiResult<Response> {
    let raw: Value = if r.body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&r.body)
            .map_err(|_| ApiError::validation(vec![json!({"type": "json_invalid", "loc": ["body"], "msg": "JSON decode error", "input": {}})]))?
    };
    let (text, files) = parse_forward(&raw)?;
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    check_reply_allowed(&st, &chat_id)?;
    let text = py_strip(&text).to_string();
    if text.is_empty() && files.is_empty() {
        return Err(ApiError::new(400, "Nichts zum Weiterleiten"));
    }
    for f in &files {
        check_src(&f.src)?;
    }
    if let Some(key) = chat_id.strip_prefix("untis:") {
        let mut att = vec![];
        for f in &files {
            let (data, mime, name) = fwd_file(&st, f).await?;
            att.push((name, data, mime));
        }
        crate::untis::deliver(&st, key, &text, None, att).await?;
        return Ok(json_resp(&json!({"ok": true})));
    }
    if chat_id == "ida" {
        let mut fids = vec![];
        for f in &files {
            let (data, mime, name) = fwd_file(&st, f).await?;
            if let Some(id) = crate::ida::upload_lax(&st, &name, data, &mime).await? {
                fids.push(id);
            }
        }
        let t = if text.is_empty() { "Weitergeleitete Datei" } else { text.as_str() };
        crate::ida::start(&st, t, fids, true).await?;
        return Ok(json_resp(&json!({"ok": true})));
    }
    for (i, f) in files.iter().enumerate() {
        let (data, mime, name) = fwd_file(&st, f).await?;
        let voice = f.kind == "audio" && mime.contains("ogg");
        let t = if f.sticker {
            "sticker"
        } else if f.gif {
            "gif"
        } else {
            att_type(&mime, voice)
        };
        send_attachment(&st, &chat_id, data, &name, &mime, t, f.duration, if i == 0 { &text } else { "" }, "").await?;
    }
    if !text.is_empty() && files.is_empty() {
        st.api.rest.call("POST", &format!("{}/messages", path_q(&chat_id)), Some(&json!({"text": text}))).await?;
    }
    Ok(json_resp(&json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erwaehnungen() {
        let m = |id: &str, name: &str| Mention { id: id.into(), name: name.into() };
        assert_eq!(with_mentions("Hi @Anna!", &[m("@anna:x.de", "Anna")]), "Hi [Anna](https://matrix.to/#/@anna:x.de)!");
        assert_eq!(with_mentions("x@Anna @Annabell", &[m("@anna:x", "Anna")]), "x@Anna @Annabell");
        assert_eq!(
            with_mentions("@Anna B. und @Anna", &[m("@a:x", "Anna"), m("@b:x", "Anna B.")]),
            "[Anna B.](https://matrix.to/#/@b:x) und [Anna](https://matrix.to/#/@a:x)"
        );
        assert_eq!(with_mentions("@x", &[m("kein", "x")]), "@x");
        assert!(matrix_user("@a:b\n") && !matrix_user("@a:b:c") && !matrix_user("@:b"));
        assert_eq!(att_type("image/gif", false), "gif");
        assert_eq!(att_type("audio/ogg", true), "voice-note");
        assert_eq!(att_type("application/pdf", false), "file");
        assert_eq!(safe_name("a/b\\c\u{1}"), "a_b_c_");
        assert!(snap_file("snap-1.jpg") && !snap_file("x"));
    }
}
