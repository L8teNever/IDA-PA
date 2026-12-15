//! Sprachnachrichten als Text (Umbau von `chats/app/stt.py`). Drei Wege, in den Einstellungen wählbar: Beeper
//! (`transcribe_voice_message`), lokal mit dem Dienst „whisper“ (Pref `stt_local`) oder Cloudflare Workers AI über IDA (Pref `stt_cf`).
//! Jede Umwandlung liegt in chats.db (Tabelle `transcripts`) – ein Text wird nur einmal gerechnet.
//! Pref `stt_auto`: neue Sprachnachrichten anderer wandelt der Dienst von selbst um; sonst erst beim Antippen.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::response::Response;
use futures_util::future::{BoxFuture, FutureExt, Shared as SharedFut};
use serde_json::{json, Value};

use crate::api::{db, json_resp, Req};
use crate::error::{ApiError, ApiResult};
use crate::state::Shared;
use crate::store::tkey;
use crate::util::{head_chars, py_str, truthy};

/// automatisch nur, was höchstens so alt ist (und nach dem Einschalten kam)
const AUTO_MAX_AGE_S: f64 = 24.0 * 3600.0;
/// bei Ankunft: nur Sprachnachrichten der letzten Stunde, aus den letzten Nachrichten
const ARRIVAL_MAX_AGE_S: f64 = 3600.0;
const ARRIVAL_LOOKBACK: usize = 5;
/// längere Sprachnachrichten nur auf Antippen
const AUTO_MAX_DURATION_S: f64 = 600.0;
/// so viele darf der Dienst gleichzeitig vormerken
const AUTO_MAX_QUEUE: usize = 20;
/// ging eine automatische Umwandlung schief: so lange nicht noch einmal versuchen
const FAIL_COOLDOWN_S: f64 = 600.0;
/// so lange hält eine Anfrage höchstens offen (Cloudflare bricht nach ~100 s ab); dann heißt es „noch in Arbeit“
const WAIT_S: u64 = 50;

/// Ergebnis einer Umwandlung, teilbar zwischen allen, die darauf warten (Fehler als Status + Text).
type Outcome = Result<String, (u16, Value)>;
type Flight = SharedFut<BoxFuture<'static, Outcome>>;

/// Zustand des Moduls (`_flight`, `_fail`, `_gate`, `_http`).
pub struct Stt {
    flight: Mutex<HashMap<String, Flight>>,
    fail: Mutex<HashMap<String, Instant>>,
    gate: Arc<tokio::sync::Semaphore>,
    http: reqwest::Client,
}

impl Default for Stt {
    fn default() -> Self {
        Self {
            flight: Mutex::new(HashMap::new()),
            fail: Mutex::new(HashMap::new()),
            gate: Arc::new(tokio::sync::Semaphore::new(1)),
            http: reqwest::Client::builder().connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(600)).build().unwrap_or_default(),
        }
    }
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn to_api(e: (u16, Value)) -> ApiError {
    match e.1 {
        Value::Null => ApiError::internal(format!("Umwandeln: HTTP {}", e.0)),
        Value::String(s) => ApiError::new(e.0, s),
        other => ApiError::new(e.0, crate::util::py_str_any(&other)),
    }
}

fn words_of(d: &Value) -> Value {
    d.get("words").filter(|v| truthy(v)).cloned().unwrap_or(json!([]))
}

/// Audio von Beeper holen und an den Whisper-Dienst schicken → (Text, Sprache, Wörter).
async fn local(st: &Shared, src: &str, mime: &str) -> ApiResult<(String, String, Value)> {
    let url = st.settings.whisper_url.trim_end_matches('/').to_string();
    if url.is_empty() {
        return Err(ApiError::new(409, "Die lokale Umwandlung ist nicht eingerichtet (WHISPER_URL fehlt)"));
    }
    let (data, ctype) = crate::api::media::media_bytes(st, src, mime).await?;
    let ct = if ctype.is_empty() { "application/octet-stream".to_string() } else { ctype };
    let r = st
        .stt
        .http
        .post(format!("{url}/api/v1/transkribieren"))
        .header("content-type", ct)
        .body(data.to_vec())
        .send()
        .await
        .map_err(|_| ApiError::new(502, "Der Whisper-Dienst ist nicht erreichbar"))?;
    match r.status().as_u16() {
        503 => return Err(ApiError::new(503, "Das Whisper-Modell lädt noch – in ein paar Minuten noch einmal versuchen")),
        413 => return Err(ApiError::new(413, "Die Sprachnachricht ist für die lokale Umwandlung zu groß")),
        200 => {}
        _ => return Err(ApiError::new(502, "Whisper konnte die Sprachnachricht nicht umwandeln")),
    }
    let d: Value = r.json().await.map_err(|_| ApiError::new(502, "Whisper: unerwartete Antwort"))?;
    Ok((crate::util::py_strip(&gs(&d, "text")).to_string(), head_chars(&gs(&d, "language"), 8).to_string(), words_of(&d)))
}

fn gs(d: &Value, k: &str) -> String {
    d.get(k).filter(|v| truthy(v)).map(py_str).unwrap_or_default()
}

/// Beliebiges Audio → 16 kHz Mono-WAV mit ffmpeg (über eine Datei: m4a hat den Index oft am Ende).
async fn wav16k(data: &[u8]) -> ApiResult<Vec<u8>> {
    let dir = std::env::temp_dir();
    let path = dir.join(format!("stt-{}.audio", hex::encode(rand::random::<[u8; 8]>())));
    tokio::fs::write(&path, data).await.map_err(ApiError::internal)?;
    let child = tokio::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&path)
        .args(["-ac", "1", "-ar", "16000", "-f", "wav", "pipe:1"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(_) => {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(ApiError::new(500, "ffmpeg fehlt im Dienst"));
        }
    };
    let out = tokio::time::timeout(Duration::from_secs(120), child.wait_with_output()).await;
    let _ = tokio::fs::remove_file(&path).await;
    let out = match out {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(ApiError::internal(e)),
        Err(_) => return Err(ApiError::new(504, "Die Sprachnachricht ließ sich nicht rechtzeitig umwandeln")),
    };
    if !out.status.success() || out.stdout.len() < 100 {
        tracing::warn!(target: "chats.stt", "ffmpeg: {}", head_chars(&String::from_utf8_lossy(&out.stderr), 300));
        return Err(ApiError::new(415, "Die Sprachnachricht ließ sich nicht lesen"));
    }
    Ok(out.stdout)
}

/// Audio von Beeper holen, in WAV wandeln und über IDA an Cloudflare Workers AI schicken → (Text, Sprache, Wörter).
async fn cloud(st: &Shared, src: &str, mime: &str, model: &str) -> ApiResult<(String, String, Value)> {
    let url = st.settings.ida_url.trim_end_matches('/').to_string();
    if url.is_empty() {
        return Err(ApiError::new(409, "IDA ist nicht verbunden (IDA_URL) – Cloudflare geht über IDA"));
    }
    let (data, _) = crate::api::media::media_bytes(st, src, mime).await?;
    let wav = wav16k(&data).await?;
    let r = st
        .stt
        .http
        .post(format!("{url}/api/v1/voice/stt/datei"))
        .query(&[("model", model)])
        .header("content-type", "audio/wav")
        .timeout(Duration::from_secs(200))
        .body(wav)
        .send()
        .await
        .map_err(|_| ApiError::new(502, "IDA ist nicht erreichbar"))?;
    let code = r.status().as_u16();
    let d: Value = r.json().await.ok().filter(Value::is_object).unwrap_or(json!({}));
    if code != 200 {
        let msg = Some(gs(&d, "detail")).filter(|x| !x.is_empty()).unwrap_or_else(|| "Cloudflare konnte die Sprachnachricht nicht umwandeln".into());
        return Err(ApiError::new(if code == 400 || code == 413 { code } else { 502 }, head_chars(&msg, 300)));
    }
    Ok((crate::util::py_strip(&gs(&d, "text")).to_string(), head_chars(&gs(&d, "language"), 8).to_string(), words_of(&d)))
}

async fn work(st: Shared, src: String, mime: String, gate: bool, force: bool) -> ApiResult<String> {
    let _permit = if gate { Some(st.stt.gate.clone().acquire_owned().await.map_err(ApiError::internal)?) } else { None };
    let (model, local_on) = db(&st, |s| -> crate::store::StoreResult<_> { Ok((s.pref_str("stt_cf", "")?, s.pref_flag("stt_local", false)?)) }).await?;
    let (engine, text, lang, words) = if !model.is_empty() {
        let (t, l, w) = cloud(&st, &src, &mime, &model).await?;
        ("cloudflare", t, l, w)
    } else if local_on {
        let (t, l, w) = local(&st, &src, &mime).await?;
        ("lokal", t, l, w)
    } else {
        let t = st.api.beeper.text("transcribe_voice_message", json!({"srcURL": src})).await?;
        ("beeper", crate::util::py_strip(&t).to_string(), String::new(), json!([]))
    };
    // Whisper „hört nichts“ ist ein Ergebnis; ein leerer Beeper-Text heißt eher „noch nicht fertig“
    if !text.is_empty() || engine != "beeper" {
        let (s2, t2) = (src.clone(), text.clone());
        db(&st, move |s| s.save_transcript(&s2, &t2, engine, &lang, force, Some(&words))).await?;
    }
    Ok(text)
}

/// `_start`: Umwandlung anstoßen oder die laufende nehmen. Sie läuft als eigene Aufgabe zu Ende (auch wenn niemand mehr wartet).
fn start(st: &Shared, src: &str, mime: &str, gate: bool, force: bool) -> Flight {
    let k = tkey(src);
    let mut g = lk(&st.stt.flight);
    if let Some(f) = g.get(&k) {
        return f.clone();
    }
    let (st2, k2) = (st.clone(), k.clone());
    let task = tokio::spawn(work(st.clone(), src.to_string(), mime.to_string(), gate, force).map(move |r| {
        lk(&st2.stt.flight).remove(&k2);
        r.map_err(|e| (e.status.as_u16(), e.detail))
    }));
    let f: Flight = async move { task.await.unwrap_or_else(|_| Err((500, Value::Null))) }.boxed().shared();
    g.insert(k, f.clone());
    f
}

/// `_finished`: Fehler merken (Pause für die Automatik) oder offene Fenster neu laden lassen.
fn on_done(st: &Shared, f: Flight, k: String, chat_id: String) {
    let st = st.clone();
    tokio::spawn(async move {
        match f.await {
            Ok(_) => st.bus.publish(&json!({"type": "stt", "id": chat_id})),
            Err(e) => {
                let mut fl = lk(&st.stt.fail);
                fl.insert(k, Instant::now());
                if fl.len() > 500 {
                    fl.clear();
                }
                tracing::warn!(target: "chats.stt", "Umwandeln im Hintergrund fehlgeschlagen: {}", crate::util::py_str_any(&e.1));
            }
        }
    });
}

/// Text einer Sprachnachricht: läuft gerade eine Umwandlung, deren Ergebnis; sonst aus chats.db, sonst jetzt umwandeln (und sichern).
pub async fn text_of(st: &Shared, src: &str, mime: &str) -> ApiResult<String> {
    let k = tkey(src);
    let running = lk(&st.stt.flight).get(&k).cloned();
    if let Some(f) = running {
        return f.await.map_err(to_api);
    }
    let s2 = src.to_string();
    if let Some(t) = db(st, move |s| s.transcripts(&[s2])).await?.remove(&k) {
        return Ok(t);
    }
    start(st, src, mime, false, false).await.map_err(to_api)
}

/// Nach dem Laden der Nachrichten (api.py): `stt.auto` und `stt.mark_busy`.
pub async fn after_messages(st: &Shared, chat_id: &str, items: &mut [Value]) {
    auto(st, chat_id, items).await;
    mark_busy(st, items);
}

/// Neue Sprachnachrichten anderer im Hintergrund umwandeln – nur mit „Automatisch umwandeln“, nur was nach dem Einschalten kam
/// (höchstens einen Tag alt) und nicht zu lang ist.
async fn auto(st: &Shared, chat_id: &str, items: &[Value]) {
    if chat_id.starts_with("untis:") || chat_id == "ida" || items.is_empty() {
        return;
    }
    let Ok((on, since_raw)) = db(st, |s| -> crate::store::StoreResult<_> { Ok((s.pref_flag("stt_auto", false)?, s.kv_get("stt_auto_since")?)) }).await else {
        return;
    };
    if !on {
        return;
    }
    let Ok(since0) = (if since_raw.is_empty() { Ok(0.0) } else { since_raw.trim().parse::<f64>() }) else { return };
    let since = since0.max(st.clock.now() - AUTO_MAX_AGE_S);
    let ts = |s: &str| crate::util::iso_to_ts(&s.replace('Z', "+00:00")).unwrap_or(0.0);
    let mut cand: Vec<(String, String)> = vec![];
    for m in items {
        if m.get("mine").is_some_and(truthy) || m.get("deleted").is_some_and(truthy) || ts(&gs(m, "at")) < since {
            continue;
        }
        for f in m.get("files").and_then(Value::as_array).into_iter().flatten() {
            let src = gs(f, "src");
            let dur = f.get("duration").and_then(crate::util::py_float).unwrap_or(0.0);
            if gs(f, "kind") == "audio"
                && !f.get("transcript").is_some_and(truthy)
                && !src.is_empty()
                && (crate::api::shape::src_ok(&src) || crate::api::shape::is_local(&src))
                && dur <= AUTO_MAX_DURATION_S
            {
                cand.push((src, gs(f, "mime")));
            }
        }
    }
    if cand.is_empty() {
        return;
    }
    let srcs: Vec<String> = cand.iter().map(|c| c.0.clone()).collect();
    let known = db(st, move |s| s.transcripts(&srcs)).await.unwrap_or_default();
    for (src, mime) in cand {
        let k = tkey(&src);
        let skip = known.contains_key(&k)
            || lk(&st.stt.flight).contains_key(&k)
            || lk(&st.stt.fail).get(&k).is_some_and(|t| t.elapsed().as_secs_f64() < FAIL_COOLDOWN_S)
            || lk(&st.stt.flight).len() >= AUTO_MAX_QUEUE;
        if skip {
            continue;
        }
        let f = start(st, &src, &mime, true, false);
        on_done(st, f, k, chat_id.to_string());
    }
}

fn queue_full(st: &Shared, k: &str) -> bool {
    let g = lk(&st.stt.flight);
    !g.contains_key(k) && g.len() >= AUTO_MAX_QUEUE
}

/// Neue Sprachnachrichten eines Chats sofort umwandeln, sobald der Dienst sie sieht – unabhängig von `stt_auto`, von der App und vom Handy.
/// Mit `payload` (die gerade gesendete Meldung) bekommt das Handy danach leise eine Meldung mit dem Text (Android Auto liest sie vor).
pub async fn on_arrival(st: &Shared, chat_id: &str, payload: Option<Value>) {
    if chat_id.starts_with("untis:") || chat_id == "ida" {
        return;
    }
    let Ok(d) = crate::api::messages::fetch_messages(st, chat_id, "", "", false).await else { return };
    let Ok(shaped) = crate::api::messages::shape_messages(st, &d, chat_id).await else { return };
    let items = shaped.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let since = st.clock.now() - ARRIVAL_MAX_AGE_S;
    let ts = |s: &str| crate::util::iso_to_ts(&s.replace('Z', "+00:00")).unwrap_or(0.0);
    let mut cand: Vec<(String, String)> = vec![];
    for m in items.iter().rev().take(ARRIVAL_LOOKBACK) {
        if m.get("mine").is_some_and(truthy) || m.get("deleted").is_some_and(truthy) || ts(&gs(m, "at")) < since {
            continue;
        }
        for f in m.get("files").and_then(Value::as_array).into_iter().flatten() {
            let src = gs(f, "src");
            let dur = f.get("duration").and_then(crate::util::py_float).unwrap_or(0.0);
            if gs(f, "kind") == "audio"
                && !f.get("transcript").is_some_and(truthy)
                && !src.is_empty()
                && (crate::api::shape::src_ok(&src) || crate::api::shape::is_local(&src))
                && dur <= AUTO_MAX_DURATION_S
            {
                cand.push((src, gs(f, "mime")));
            }
        }
    }
    cand.reverse(); // älteste zuerst; die neueste liefert den Text für die Meldung
    let last = cand.len().saturating_sub(1);
    for (i, (src, mime)) in cand.into_iter().enumerate() {
        let k = tkey(&src);
        let s2 = src.clone();
        let known = db(st, move |s| s.transcripts(&[s2])).await.unwrap_or_default().contains_key(&k);
        if known
            || lk(&st.stt.fail).get(&k).is_some_and(|t| t.elapsed().as_secs_f64() < FAIL_COOLDOWN_S)
            || queue_full(st, &k)
        {
            continue;
        }
        match start(st, &src, &mime, true, false).await {
            Ok(text) => {
                st.bus.publish(&json!({"type": "stt", "id": chat_id}));
                let text = crate::util::py_strip(&text).to_string();
                if let (true, Some(p), false) = (i == last, payload.as_ref(), text.is_empty()) {
                    let mut p = p.clone();
                    let who = gs(&p, "body").split_once(": 🎤").map(|(w, _)| format!("{w}: ")).unwrap_or_default();
                    p["body"] = json!(format!("{who}🎤 Sprachnachricht: {}", head_chars(&text, 300)));
                    p["type"] = json!("text");
                    if let Err(e) = crate::push::fcm_send(st, &p, None, false).await {
                        tracing::warn!(target: "chats.stt", "Meldung mit Text: {e}");
                    }
                }
            }
            Err(e) => {
                lk(&st.stt.fail).insert(k, Instant::now());
                tracing::warn!(target: "chats.stt", "Umwandeln bei Ankunft fehlgeschlagen: {}", crate::util::py_str_any(&e.1));
            }
        }
    }
}

/// Sprachnachrichten ohne Text, die gerade umgewandelt werden, mit busy markieren.
fn mark_busy(st: &Shared, items: &mut [Value]) {
    let fl = lk(&st.stt.flight);
    if fl.is_empty() {
        return;
    }
    for m in items.iter_mut() {
        if let Some(fs) = m.get_mut("files").and_then(Value::as_array_mut) {
            for f in fs {
                let src = gs(f, "src");
                if gs(f, "kind") == "audio" && !f.get("transcript").is_some_and(truthy) && !src.is_empty() && fl.contains_key(&tkey(&src)) {
                    f["busy"] = json!(true);
                }
            }
        }
    }
}

/// Sprachnachricht als Text; dauert es länger als WAIT_S, kommt {"text": "", "pending": true}.
pub async fn transcript(st: Shared, r: Req) -> ApiResult<Response> {
    let src = r.req_q("src")?;
    let mime = head_chars(&r.qs("mime"), 100).to_string();
    let chat = head_chars(&r.qs("chat"), 300).to_string();
    let redo = r.qbool("redo")?;
    crate::api::media::check_src(&src)?;
    if src.starts_with("untis:") || src.starts_with("ida:") {
        return Err(ApiError::new(400, "Nur Sprachnachrichten aus Beeper lassen sich umwandeln"));
    }
    let k = tkey(&src);
    let in_flight = lk(&st.stt.flight).contains_key(&k);
    if redo && !in_flight {
        lk(&st.stt.fail).remove(&k);
        let f = start(&st, &src, &mime, false, true);
        if !chat.is_empty() {
            on_done(&st, f, k.clone(), chat.clone());
        }
    } else if !chat.is_empty() && !in_flight {
        let s2 = src.clone();
        let have = db(&st, move |s| s.transcripts(&[s2])).await?.contains_key(&k);
        if !have {
            // nur beim ersten Anstoß, nicht bei jeder Nachfrage
            let f = start(&st, &src, &mime, false, false);
            on_done(&st, f, k.clone(), chat.clone());
        }
    }
    match tokio::time::timeout(Duration::from_secs(WAIT_S), text_of(&st, &src, &mime)).await {
        Ok(res) => {
            let text = res?;
            let mut out = json!({"text": text});
            if !text.is_empty() {
                let s2 = src.clone();
                if let Some(w) = db(&st, move |s| s.transcript_words(&[s2])).await?.remove(&k).filter(truthy) {
                    out["words"] = w; // [[Start s, Ende s, "Wort"], …] – nur, wenn es welche gibt
                }
            }
            Ok(json_resp(&out))
        }
        // die Umwandlung rechnet weiter und wird gesichert; die Seite fragt später noch einmal
        Err(_) => Ok(json_resp(&json!({"text": "", "pending": true}))),
    }
}

/// Cloudflare-Modelle für die Einstellungen (aus IDA).
pub async fn cloud_models(st: Shared, _r: Req) -> ApiResult<Response> {
    let url = st.settings.ida_url.trim_end_matches('/').to_string();
    if url.is_empty() {
        return Ok(json_resp(&json!({"available": false, "models": []})));
    }
    let d: Value = match st.stt.http.get(format!("{url}/api/v1/voice/stt/models")).timeout(Duration::from_secs(5)).send().await {
        Ok(r) if r.status().as_u16() == 200 => r.json().await.ok().filter(Value::is_object).unwrap_or(json!({})),
        _ => json!({}),
    };
    Ok(json_resp(&json!({"available": d.get("cloudflare").is_some_and(truthy), "models": d.get("models").filter(|v| truthy(v)).cloned().unwrap_or(json!([]))})))
}

/// Zustand des Whisper-Dienstes für die Einstellungen.
pub async fn local_status(st: Shared, _r: Req) -> ApiResult<Response> {
    let url = st.settings.whisper_url.trim_end_matches('/').to_string();
    let saved = db(&st, |s| s.count_transcripts()).await?;
    let mut out = json!({"configured": !url.is_empty(), "status": if url.is_empty() { "aus" } else { "offline" }, "model": "", "error": "", "saved": saved});
    if !url.is_empty() {
        if let Ok(r) = st.stt.http.get(format!("{url}/api/v1/health")).timeout(Duration::from_secs(3)).send().await {
            let ok = r.status().as_u16() == 200;
            if let Ok(d) = r.json::<Value>().await {
                let d = if ok { d } else { json!({}) };
                out["status"] = json!(Some(gs(&d, "status")).filter(|x| !x.is_empty()).unwrap_or_else(|| "offline".into()));
                out["model"] = json!(gs(&d, "model"));
                out["error"] = json!(head_chars(&gs(&d, "error"), 200));
            }
        }
    }
    Ok(json_resp(&out))
}
