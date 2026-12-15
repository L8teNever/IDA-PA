//! Live (live.py): solange die App irgendwo offen ist, fragt der Dienst Beeper alle paar Sekunden nach den zuletzt aktiven Chats und sagt den
//! offenen Fenstern Bescheid, wenn sich einer geändert hat (neue Aktivität oder Ungelesen-Zahl). Ohne offene App fragt er nur selten
//! (ARCHIVE_POLL_S) – dann nur, um neue Nachrichten zu merken (store). Ist ein Handy für Benachrichtigungen angemeldet, fragt er alle
//! PUSH_POLL_S Sekunden und schickt bei neuen ungelesenen Nachrichten eine Meldung (push, Phase 4: `hooks::push_send`).
//!
//! Live-Kanal: Zusätzlich hört `listen` auf Beepers WebSocket (/v1/ws). Meldet Beeper etwas (neue/geänderte Nachricht oder Chat), läuft der
//! Abgleich sofort statt erst nach der nächsten Pause. Solange der Kanal steht, fragt der Dienst nur noch alle LIVE_BACKUP_S Sekunden als
//! Sicherheitsnetz; reißt er ab (PC schläft, Beeper startet neu), gelten sofort wieder die kurzen Abstände, und `listen` verbindet sich mit
//! wachsender Pause (1 s … 30 s) neu.
//!
//! Ein Panic in einer Runde (Abgleich oder Live-Kanal) beendet den Dienst nicht: jede Runde läuft als eigene Task, ein Panic zählt wie
//! eine Ausnahme in Python (Log, dann weiter).
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use regex::Regex;
use serde_json::{json, Value};
use tokio::sync::{Mutex, Notify};
use tokio::time::Instant;

use crate::api::{self, list, read, shape};
use crate::config::Settings;
use crate::hooks;
use crate::state::Shared;
use crate::util::{head_chars, py_int, py_str, py_str_any, py_strip, squash_ws, truthy};

const WS_EVENTS: [&str; 4] = ["chat.upserted", "chat.deleted", "message.upserted", "message.deleted"];

/// Abstände der Schleife (wie die Konstanten in live.py; Tests stellen sie kürzer).
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// so oft plant der Abgleich die ganze Startseite für Statistik/Sicherung ein
    pub schedule_all: f64,
    /// so oft holt er angepinnte Chats ohne sonstige Änderung frisch (gelesen auf einem anderen Gerät)
    pub pin_recheck: f64,
    /// nach einem Ereignis kurz sammeln: Beeper schickt oft mehrere auf einmal (z. B. zwei message.upserted je Nachricht)
    pub settle: f64,
    /// fand der Abgleich nach einem Ereignis nichts Neues, einmal so viel später nachsehen (Beepers Liste hinkt manchmal nach)
    pub recheck: f64,
    /// Abgleiche wegen Meldungen höchstens so oft (ab Beginn des letzten): in einer lebhaften Gruppe sonst Dauerlast auf Beeper
    pub min_gap: f64,
    pub backoff_max: f64,
    /// „Live-Kanal hat etwas verpasst“ höchstens so oft ins Log
    pub miss_log: f64,
}

impl Default for Timing {
    fn default() -> Self {
        Self { schedule_all: 60.0, pin_recheck: 20.0, settle: 0.4, recheck: 1.5, min_gap: 2.0, backoff_max: 30.0, miss_log: 600.0 }
    }
}

/// `asyncio.Event`: gesetzt bleibt gesetzt, bis jemand es zurücksetzt; `wait` kehrt sofort zurück, wenn es gesetzt ist.
#[derive(Default)]
pub struct Event {
    flag: AtomicBool,
    notify: Notify,
}

impl Event {
    pub fn set(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn clear(&self) {
        self.flag.store(false, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    pub async fn wait(&self) {
        loop {
            let n = self.notify.notified();
            if self.is_set() {
                return;
            }
            n.await;
        }
    }
}

/// Zustand des Live-Kanals (Modul-Variablen `ws_up`, `_poke` in live.py).
#[derive(Default)]
pub struct Live {
    /// Live-Kanal steht (angemeldet, Ereignisse kommen)
    pub ws_up: AtomicBool,
    /// „Beeper hat etwas gemeldet“ – weckt die Schleife
    pub poke: Event,
}

impl Live {
    pub fn ws_up(&self) -> bool {
        self.ws_up.load(Ordering::SeqCst)
    }

    /// Eine Meldung vom Live-Kanal auswerten. Gibt zurück, was zu tun ist: "subscribe", "up", "poke" oder "".
    pub fn handle_ws(&self, d: &Value) -> &'static str {
        let t = d.get("type").and_then(Value::as_str).unwrap_or("");
        if t == "ready" {
            return "subscribe";
        }
        if t == "subscriptions.updated" {
            self.ws_up.store(true, Ordering::SeqCst);
            self.poke.set(); // gleich einmal abgleichen: zwischen Abriss und Neuanmeldung kann etwas passiert sein
            return "up";
        }
        if WS_EVENTS.contains(&t) {
            self.poke.set();
            return "poke";
        }
        if t == "error" {
            let msg = d.get("message").map_or_else(|| "None".into(), py_str_any);
            tracing::warn!(target: "chats.live", "Live-Kanal meldet Fehler: {} {}", d.get("code").map_or_else(|| "None".into(), py_str_any), head_chars(&msg, 200));
        }
        ""
    }
}

/// `ws_url()`: die REST-Adresse von Beeper mit ws/wss und `/v1/ws`; leer ohne Beeper.
pub fn ws_url(base: &str) -> String {
    if base.is_empty() {
        return String::new();
    }
    let b = match base.strip_prefix("http") {
        Some(rest) => format!("ws{rest}"),
        None => base.to_string(),
    };
    format!("{b}/v1/ws")
}

/// Bricht die Task ab, wenn der Halter wegfällt (der Live-Kanal endet mit der Schleife).
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Eine Verbindung zum Live-Kanal, bis sie endet. `Err` = Abriss/Fehler (Text fürs Log).
async fn listen_once(st: &Shared, url: &str, backoff: &mut f64, was_up: &mut bool) -> Result<(), String> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::Message;
    let mut req = url.into_client_request().map_err(|e| format!("InvalidURI: {e}"))?;
    let tok = &st.settings.beeper_mcp_token;
    if !tok.is_empty() {
        let v = format!("Bearer {tok}").parse().map_err(|_| "InvalidHeader".to_string())?;
        req.headers_mut().insert("Authorization", v);
    }
    let mut cfg = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
    cfg.max_message_size = None;
    cfg.max_frame_size = None;
    let (mut ws, _) = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::connect_async_with_config(req, Some(cfg), false))
        .await
        .map_err(|_| "TimeoutError".to_string())?
        .map_err(|e| format!("{e}"))?;
    // wie `websockets`: alle 25 s ein Ping, ohne Pong binnen 20 s gilt die Verbindung als tot
    let mut ping = tokio::time::interval_at(Instant::now() + Duration::from_secs(25), Duration::from_secs(25));
    let mut pong_due: Option<Instant> = None;
    loop {
        let deadline = pong_due.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
        tokio::select! {
            msg = ws.next() => {
                let Some(msg) = msg else { return Ok(()) };
                let msg = msg.map_err(|e| format!("{e}"))?;
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(b) => String::from_utf8_lossy(&b).into_owned(),
                    Message::Pong(_) => { pong_due = None; continue }
                    Message::Close(_) => return Ok(()),
                    _ => continue,
                };
                let Ok(d) = serde_json::from_str::<Value>(&text) else { continue };
                let what = if d.is_object() { st.live.handle_ws(&d) } else { "" };
                if what == "subscribe" {
                    ws.send(Message::Text(json!({"type": "subscriptions.set", "chatIDs": ["*"]}).to_string().into())).await.map_err(|e| format!("{e}"))?;
                } else if what == "up" {
                    *backoff = 1.0;
                    if !*was_up {
                        tracing::info!(target: "chats.live", "Live-Kanal zu Beeper steht");
                    }
                    *was_up = true;
                }
            }
            _ = ping.tick() => {
                if pong_due.is_none() {
                    pong_due = Some(Instant::now() + Duration::from_secs(20));
                }
                ws.send(Message::Ping(Vec::new().into())).await.map_err(|e| format!("{e}"))?;
            }
            () = tokio::time::sleep_until(deadline), if pong_due.is_some() => return Err("ConnectionClosedError: keepalive ping timeout".into()),
        }
    }
}

/// Beepers Live-Kanal hören, solange der Dienst läuft. Fehler und Abrisse sind normal (PC schläft) – dann neu verbinden.
pub async fn listen(st: Shared, timing: Timing) {
    let mut backoff = 1.0f64;
    let mut was_up = false;
    loop {
        let url = ws_url(st.api.rest.base());
        if !st.settings.live_ws || url.is_empty() {
            st.live.ws_up.store(false, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        }
        if let Err(e) = listen_once(&st, &url, &mut backoff, &mut was_up).await {
            // Abriss, Beeper aus, Proxy neu gestartet …
            if was_up {
                tracing::warn!(target: "chats.live", "Live-Kanal zu Beeper abgerissen ({}) – solange wieder kurze Abfragen", e.split(':').next().unwrap_or(""));
            } else {
                tracing::debug!(target: "chats.live", "Live-Kanal: {e}");
            }
        }
        if st.live.ws_up() {
            st.live.poke.set(); // die Schleife soll sofort auf die kurzen Abstände zurückschalten
        }
        st.live.ws_up.store(false, Ordering::SeqCst);
        was_up = false;
        tokio::time::sleep(Duration::from_secs_f64(backoff)).await;
        backoff = (backoff * 2.0).min(timing.backoff_max);
    }
}

/// `listen` als überwachte Task: endet sie durch einen Panic, startet sie nach einer Sekunde neu.
async fn listen_supervised(st: Shared, timing: Timing) {
    loop {
        // wird der Wächter abgebrochen, endet auch der Live-Kanal
        let mut h = AbortOnDrop(tokio::spawn(listen(st.clone(), timing)));
        match (&mut h.0).await {
            Err(e) if e.is_panic() => {
                tracing::error!(target: "chats.live", "Live-Kanal: Panic – starte neu");
                st.live.ws_up.store(false, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            _ => return,
        }
    }
}

/// Geänderte Chats einmal laden, damit ihre Nachrichten gemerkt sind – auch wenn sie später jemand löscht.
async fn remember(st: Shared, ids: Vec<String>) {
    for i in ids {
        if let Err(e) = read::archive(&st, &i).await {
            tracing::debug!(target: "chats.live", "Merken {i}: {}", py_str_any(&e.detail));
        }
    }
}

/// (at, unread, snaps, ungelesen ohne eingemischte Storys) – der 4. Wert stammt aus dem früheren Story-Modus.
type Sig = (Value, Value, Value, i128);

fn int_of(c: &Value, k: &str) -> i128 {
    c.get(k).filter(|v| truthy(v)).and_then(py_int).unwrap_or(0)
}

fn real(c: &Value) -> i128 {
    (int_of(c, "unread") - int_of(c, "stories")).max(0)
}

fn sig_of(c: &Value) -> Sig {
    (c.get("at").cloned().unwrap_or(Value::Null), c.get("unread").cloned().unwrap_or(Value::Null), c.get("snaps").cloned().unwrap_or(json!(0)), real(c))
}

fn unread_pos(s: &Sig) -> bool {
    s.1.as_f64().is_some_and(|x| x > 0.0)
}

fn is_zero(v: &Value) -> bool {
    v.as_f64() == Some(0.0)
}

/// Was sich die Schleife zwischen zwei Abgleichen merkt (`state` in live.py).
#[derive(Default)]
pub struct CheckState {
    pub sig: Option<HashMap<String, Sig>>,
    pin_sig: Option<HashMap<String, Sig>>,
    job: Option<tokio::task::JoinHandle<()>>,
    sched_at: Option<Instant>,
    pin_at: Option<Instant>,
    miss_at: Option<Instant>,
}

fn id_of(c: &Value) -> String {
    c.get("id").map(py_str).unwrap_or_default()
}

async fn blocking<T: Send + 'static>(st: &Shared, f: impl FnOnce(&crate::store::Store) -> T + Send + 'static) -> T {
    api::db(st, f).await
}

/// Titel für Meldung und Ereignis: Name der Zusammenführung, eigener Name, sonst der von Beeper.
fn title_of(metas: &HashMap<String, crate::store::Meta>, names: &HashMap<String, String>, grp: Option<&String>, cid: &str, c: &Value) -> String {
    let from_grp = grp.and_then(|g| metas.get(g)).map(|m| m.name.clone()).unwrap_or_default();
    if !from_grp.is_empty() {
        return from_grp;
    }
    names.get(cid).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| c.get("title").map(py_str).unwrap_or_default())
}

/// Ein Abgleich: erste Seite bauen, Änderungen melden, merken, einplanen, Meldungen schicken.
pub async fn check(st: Shared, state: Arc<Mutex<CheckState>>, timing: Timing) -> Result<(), String> {
    let mut state = state.lock().await;
    let err = |e: api::ApiResult<Value>| e.map_err(|e| py_str_any(&e.detail));
    // Dieselbe erste Seite, die die App bekommt (Beeper-Sammelchats aufgeteilt, Snaps still) – gebaut und gleich für die App gemerkt
    let page = err(list::build_first_page(&st).await)?;
    let mut items: Vec<Value> = page.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    hooks::mailcodes_from_chats(&st, &items); // Bestätigungscodes aus Chats merken, auch wenn die App zu ist
    let sig: HashMap<String, Sig> = items.iter().map(|c| (id_of(c), sig_of(c))).collect();
    let old = state.sig.replace(sig.clone());
    let changed_items: Vec<&Value> = items
        .iter()
        .filter(|c| old.as_ref().is_none_or(|o| o.get(&id_of(c)).map_or(&Value::from(""), |s| &s.0) != c.get("at").unwrap_or(&Value::Null)))
        .collect();
    let changed: Vec<String> = changed_items.iter().map(|c| id_of(c)).collect();
    if old.is_some() {
        let quiet_sc = blocking(&st, |s| s.pref_flag("snaps_quiet", false)).await.unwrap_or(false);
        for c in &changed_items {
            if !c.get("network").map(py_str).unwrap_or_default().to_lowercase().contains("snapchat") || quiet_sc {
                hooks::stats_on_chat_activity(&st, &id_of(c), &c.get("at").filter(|v| truthy(v)).map(py_str).unwrap_or_default());
            }
        }
    }
    let archiving = st.settings.archive_poll_s > 0.0;
    if archiving && !changed.is_empty() && !state.job.as_ref().is_some_and(|j| !j.is_finished()) {
        state.job = Some(tokio::spawn(remember(st.clone(), changed.clone())));
    }
    if archiving {
        // Die ganze Startseite nur alle SCHEDULE_ALL_S einplanen, sonst nur Geänderte (spart Tabellen-Scans alle paar Sekunden)
        let t = Instant::now();
        let top: Vec<String> = if old.is_none() || state.sched_at.is_none_or(|a| (t - a).as_secs_f64() >= timing.schedule_all) {
            state.sched_at = Some(t);
            items.iter().map(id_of).collect()
        } else {
            vec![]
        };
        if !top.is_empty() || !changed.is_empty() {
            crate::keep::auto_schedule(&st, if old.is_some() { &changed } else { &[] }, &top);
            hooks::stats_auto_schedule(&st, if top.is_empty() { &changed } else { &top });
        }
    }
    let Some(old) = old else {
        state.pin_sig = None;
        return Ok(());
    };
    let mut fresh: Vec<Value> = vec![];
    let mut gone: Vec<String> = vec![];
    let mut any_changed = false;
    let (ar, ar_nets, metas, names) = blocking(&st, |s| Ok::<_, crate::store::StoreError>((s.autoreads()?, s.net_autoreads()?, s.metas()?, s.chat_names()?)))
        .await
        .map_err(|e| e.to_string())?;
    let groups: HashMap<String, Option<String>> = {
        let ids: Vec<String> = items.iter().map(id_of).collect();
        blocking(&st, move |s| ids.into_iter().map(|i| (i.clone(), s.group_of(&i).ok().flatten().filter(|g| !g.is_empty()))).collect()).await
    };
    for c in &mut items {
        let cid = id_of(c);
        let before = old.get(&cid).cloned();
        if before.as_ref() == sig.get(&cid) {
            continue;
        }
        any_changed = true;
        let more_unread = real(c) > before.as_ref().map_or(0, |b| b.3);
        let grp = groups.get(&cid).cloned().flatten();
        let title = title_of(&metas, &names, grp.as_ref(), &cid, c);
        let net = c.get("network").map(py_str).unwrap_or_default();
        let (cc, ar2, nets2, net2) = (cid.clone(), ar.clone(), ar_nets.clone(), net.clone());
        let always = more_unread && blocking(&st, move |s| s.autoread_of(&cc, &ar2, &net2, &nets2)).await.unwrap_or_default() == "always";
        if always {
            // sofort gelesen: keine Meldung, in Beeper gelesen
            match read::beeper_read(&st, &cid, false).await {
                Ok(_) => {
                    st.list.list_dirty();
                    c["unread"] = json!(0);
                    let snaps = c.get("snaps").cloned().unwrap_or(json!(0));
                    if let Some(s) = state.sig.as_mut() {
                        s.insert(cid.clone(), (c.get("at").cloned().unwrap_or(Value::Null), json!(0), snaps.clone(), 0));
                    }
                    st.bus.publish(&json!({"type": "chat", "id": cid, "title": title, "new": false, "unread": 0, "at": c["at"], "snaps": snaps}));
                    continue;
                }
                Err(e) => tracing::warn!(target: "chats.live", "Automatisch gelesen {cid}: {}", py_str_any(&e.detail)),
            }
        }
        st.bus.publish(&json!({"type": "chat", "id": cid, "title": title, "new": more_unread, "unread": c["unread"], "at": c["at"],
                               "snaps": c.get("snaps").cloned().unwrap_or(json!(0))}));
        if more_unread {
            fresh.push(c.clone());
        } else if before.as_ref().is_some_and(unread_pos) && c.get("unread").is_some_and(is_zero) {
            gone.push(cid);
        }
    }
    if any_changed {
        st.api.c().pins = None;
    }
    let cur_sig = state.sig.clone().unwrap_or_default();
    if st.bus.count() > 0 {
        // Angepinnte Chats außerhalb der Top 40: bei Änderungen sofort, sonst höchstens alle PIN_RECHECK_S frisch von Beeper
        let t = Instant::now();
        if any_changed || state.pin_at.is_none_or(|a| (t - a).as_secs_f64() >= timing.pin_recheck) {
            state.pin_at = Some(t);
            st.api.c().pins = None;
        }
        let pin_items = list::pinned(&st).await.unwrap_or_default();
        let pin_sig: HashMap<String, Sig> =
            pin_items.iter().filter(|c| c.get("id").is_some_and(truthy) && !cur_sig.contains_key(&id_of(c))).map(|c| (id_of(c), sig_of(c))).collect();
        let old_pin = state.pin_sig.replace(pin_sig.clone());
        if let Some(old_pin) = old_pin {
            for c in &pin_items {
                let cid = c.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
                if cid.is_empty() || cur_sig.contains_key(&cid) {
                    continue;
                }
                let before = old_pin.get(&cid);
                if before != pin_sig.get(&cid) {
                    let more_unread = real(c) > before.map_or(0, |b| b.3);
                    let cc = cid.clone();
                    let grp = blocking(&st, move |s| s.group_of(&cc)).await.ok().flatten().filter(|g| !g.is_empty());
                    let title = title_of(&metas, &names, grp.as_ref(), &cid, c);
                    st.bus.publish(&json!({"type": "chat", "id": cid, "title": title, "new": more_unread, "unread": c["unread"], "at": c["at"],
                                           "snaps": c.get("snaps").cloned().unwrap_or(json!(0))}));
                    if before.is_some_and(unread_pos) && c.get("unread").is_some_and(is_zero) {
                        gone.push(cid);
                    }
                }
            }
        }
    } else {
        state.pin_sig = None;
    }
    // Gelesen (hier, in Beeper oder auf einem anderen Gerät): Meldung am Handy wegnehmen – bei zusammengeführten Chats erst, wenn keiner der
    // Gruppe mehr Ungelesenes hat
    for i in gone {
        let ii = i.clone();
        let key = blocking(&st, move |s| s.group_of(&ii)).await.ok().flatten().filter(|g| !g.is_empty()).unwrap_or_else(|| i.clone());
        let members = api::messages::group_members(&st, &key);
        if key == i || !members.iter().any(|m| cur_sig.get(m).is_some_and(|s| truthy(&s.1))) {
            let st2 = st.clone();
            tokio::spawn(async move { hooks::push_dismiss(&st2, &key).await });
        }
    }
    if !fresh.is_empty() {
        let ids: Vec<String> = fresh.iter().map(id_of).collect();
        let mut sent = if blocking(&st, |s| s.has_subs()).await.unwrap_or(false) { notify(&st, fresh).await? } else { HashMap::new() };
        // Sprachnachrichten sofort umwandeln – auch ohne offene App, ohne Handy und in stummen Chats; die Meldung am Handy bekommt dann den Text
        for cid in ids {
            let payload = sent.remove(&cid);
            let st2 = st.clone();
            tokio::spawn(async move { crate::stt::on_arrival(&st2, &cid, payload).await });
        }
    }
    Ok(())
}

// Anruf: die Brücken liefern nur einen englischen Hinweis („Incoming call. Use the WhatsApp app to answer.“) – in der Meldung deutsch
fn call_text(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)^(incoming|missed)\s+(group\s+)?(video\s+|voice\s+|audio\s+)?call\b\.?(\s+use the [\w ]{1,20} app to (answer|join)\.?)?$")
            .expect("gültig")
    });
    let Some(x) = re.captures(text) else { return String::new() };
    let missed = x[1].to_lowercase() == "missed";
    let video = x.get(3).is_some_and(|m| m.as_str().to_lowercase().contains("video"));
    let name = if x.get(2).is_some() {
        "Gruppenanruf"
    } else if video {
        "Videoanruf"
    } else if missed {
        "Anruf"
    } else {
        "Sprachanruf"
    };
    format!("{} {}{name}", if video { "📹" } else { "📞" }, if missed { "Verpasster " } else { "" })
}

// Einmalansicht (WhatsApp & Instagram): „You received a view once …“ / „This photo can only be viewed once. Use the Instagram app to view.“
fn once_text(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:you (?:received|sent) a view once (message|photo|video|voice message)|this (photo|video|voice message|audio|media|message) can only be (?:viewed|replayed) once)\b").expect("gültig")
    });
    let Some(x) = re.captures(text) else { return String::new() };
    let kind = x.get(1).or_else(|| x.get(2)).map_or("", |m| m.as_str()).to_lowercase();
    match kind.as_str() {
        "photo" => "① Foto zur einmaligen Ansicht".into(),
        "video" => "① Video zur einmaligen Ansicht".into(),
        "voice message" | "audio" => "① Sprachnachricht zur einmaligen Ansicht".into(),
        _ => "① Einmalansicht".into(),
    }
}

// Einmalcode (WhatsApp): „You received a one-time passcode. For added security, you can only see it on your primary device…“
fn otp_text(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^you received a one-time (?:pass)?code\b").expect("gültig"));
    if re.is_match(text) { "🔑 Einmalcode".into() } else { String::new() }
}

// Gruppeneinladung (WhatsApp): „… This invitation to join "Name" expires at …“
fn invite_text(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:^|\s)this invitation to join "([^"\n]+)"(?:\s+expires at \d{4}-|[\s\S]*reply to this message with\s+!\S+\s+accept)"#).expect("gültig")
    });
    re.captures(text).map_or_else(String::new, |x| format!("👥 Gruppeneinladung: „{}“", x[1].trim()))
}

// Weitergeleitet (Telegram u. a.): „Forwarded message from @Name\n…“
fn fwd_text(plain: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^Forwarded(?: message)? from ([^\n]{1,120})(?:\n([\s\S]*))?$").expect("gültig"));
    let Some(x) = re.captures(plain.trim()) else { return String::new() };
    let who = x[1].trim();
    let rest = x.get(2).map(|m| py_strip(&squash_ws(m.as_str())).to_string()).unwrap_or_default();
    if rest.is_empty() { format!("↪ Weitergeleitet von {who}") } else { format!("↪ Weitergeleitet von {who}: {rest}") }
}

fn att_ext(a: &Value) -> String {
    let name = a.get("fileName").or_else(|| a.get("name")).filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase();
    name.rsplit_once('.').map(|(_, e)| e.to_string()).unwrap_or_default()
}

/// Musikdatei statt Sprachnachricht: typische Musik-Endung ohne Sprach-/Audio-Schlagwort im Dateinamen.
fn is_music_audio(att: &[&Value]) -> bool {
    !att.is_empty()
        && att.iter().all(|a| {
            let name = a.get("fileName").or_else(|| a.get("name")).filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_lowercase();
            let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
            matches!(ext, "mp3" | "flac" | "wav" | "aiff" | "alac")
                && !["voice", "sprach", "ptt", "audio", "rec", "memo"].iter().any(|w| name.contains(w))
        })
}

/// Text der Meldung; ohne Text ein Hinweis auf den Anhang. `Err`, wo Python mit einer Ausnahme aussteigt.
pub fn what(p: &Value) -> Result<String, String> {
    let raw = p.get("text").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
    let plain = shape::plain(&raw);
    let text = py_strip(&squash_ws(&plain)).to_string();
    if !text.is_empty() {
        for f in [call_text(&text), once_text(&text), otp_text(&text), invite_text(&text), fwd_text(&plain)] {
            if !f.is_empty() {
                return Ok(head_chars(&f, 300).to_string());
            }
        }
        return Ok(head_chars(&text, 300).to_string());
    }
    let att: Vec<&Value> = p.get("attachments").and_then(Value::as_array).map(|a| a.iter().filter(|x| x.is_object()).collect()).unwrap_or_default();
    let kinds: Vec<&str> = att.iter().map(|a| shape::kind(a)).collect::<Result<_, _>>().map_err(|e| e.0.to_string())?;
    let t = p.get("type").filter(|v| truthy(v)).map(py_str).unwrap_or_default().to_uppercase();
    let has = |k: &str| att.iter().any(|a| a.get(k).is_some_and(truthy));
    let exts: Vec<String> = att.iter().map(|a| att_ext(a)).collect();
    let ext_any = |list: &[&str]| exts.iter().any(|e| list.contains(&e.as_str()));
    Ok(if has("isVoiceNote") || t == "VOICE" {
        "🎤 Sprachnachricht"
    } else if kinds.contains(&"audio") || t == "AUDIO" || ext_any(&["ogg", "opus", "m4a", "aac", "amr", "caf", "mp3", "flac", "wav", "aiff", "alac"]) {
        if is_music_audio(&att) { "🎵 Audio" } else { "🎤 Sprachnachricht" }
    } else if kinds.contains(&"video") || t == "VIDEO" || ext_any(&["mp4", "mov", "webm", "mkv"]) {
        "🎥 Video"
    } else if has("isSticker") || t == "STICKER" {
        "Sticker"
    } else if kinds.contains(&"image") || t == "IMAGE" || ext_any(&["jpg", "jpeg", "png", "webp", "heic", "gif"]) {
        "📷 Foto"
    } else if !kinds.is_empty() || matches!(t.as_str(), "FILE" | "MEDIA") {
        "📎 Datei"
    } else {
        "Neue Nachricht"
    }
    .to_string())
}

/// Eine Meldung pro Chat mit neuen Nachrichten – außer stummgeschaltet (hier oder in Beeper).
async fn notify(st: &Shared, chats: Vec<Value>) -> Result<HashMap<String, Value>, String> {
    let mut sent: HashMap<String, Value> = HashMap::new();
    let m = blocking(st, |s| s.mutes()).await.map_err(|e| e.to_string())?;
    let ids: Vec<String> = chats.iter().map(id_of).collect();
    let groups: HashMap<String, Option<String>> =
        blocking(st, move |s| ids.into_iter().map(|i| (i.clone(), s.group_of(&i).ok().flatten().filter(|g| !g.is_empty()))).collect()).await;
    let muted = |cid: &str| m.contains_key(cid) || groups.get(cid).cloned().flatten().is_some_and(|g| m.contains_key(&g));
    let chats: Vec<Value> = chats.into_iter().filter(|c| !c.get("muted").is_some_and(truthy) && !muted(&id_of(c))).collect();
    if chats.is_empty() {
        return Ok(sent);
    }
    st.api.c().chats = None; // Vorschau ganz frisch holen
    let mut prev: HashMap<String, Value> = HashMap::new();
    if let Ok(rc) = list::rest_chats(st).await {
        for c in rc {
            for k in [c.get("localChatID"), c.get("id")].into_iter().flatten().filter(|v| truthy(v)) {
                prev.insert(py_str(k), c.get("preview").cloned().unwrap_or(Value::Null));
            }
        }
    }
    let (metas, names) = blocking(st, |s| Ok::<_, crate::store::StoreError>((s.metas()?, s.chat_names()?))).await.map_err(|e| e.to_string())?;
    let quiet = blocking(st, |s| s.pref_flag("snaps_quiet", false)).await.unwrap_or(false);
    for c in &chats {
        let cid = id_of(c);
        let at = c.get("at").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let mut p = prev.get(&cid).filter(|p| p.is_object()).cloned().unwrap_or(json!({}));
        if !truthy(&p) && c.get("beeper_merged").is_some_and(truthy) {
            // Chat hinter einem Beeper-Sammelchat: steht nicht in der REST-Liste
            p = list::sub_last(st, &cid, &at).await.filter(truthy).unwrap_or(json!({}));
        }
        let is_snapchat = c.get("network").map(py_str).unwrap_or_default().contains("snapchat");
        let snap_quiet = quiet && is_snapchat;
        if is_snapchat {
            let last = st.api.c().snap.get(&cid).and_then(|s| s.1.get("last").filter(|v| truthy(v)).cloned());
            if let Some(l) = last.filter(|_| quiet) {
                p = l; // nicht den Snap danach melden, sondern die echte Nachricht
            }
        }
        if p.get("isSender").is_some_and(truthy) {
            continue;
        }
        let grp = groups.get(&cid).cloned().flatten();
        let title = title_of(&metas, &names, grp.as_ref(), &cid, c);
        let group_chat = c.get("type").and_then(Value::as_str) == Some("group");
        let who = if group_chat && list::ro_of(st, &cid) != "c" {
            py_strip(&p.get("senderName").filter(|v| truthy(v)).map(py_str).unwrap_or_default()).to_string()
        } else {
            String::new()
        };
        let unread = c.get("unread").cloned().unwrap_or(json!(0));
        let body = if truthy(&p) {
            let mut b = what(&p)?;
            // Beepers Chatlisten-Vorschau lässt bei Medien manchmal `type`/`mimeType` weg → echte Nachricht nachschlagen (gecached nach Zeit).
            if !snap_quiet
                && matches!(b.as_str(), "📎 Datei" | "Neue Nachricht")
                && py_strip(&p.get("text").filter(|v| truthy(v)).map(py_str).unwrap_or_default()).is_empty()
            {
                if let Some(full) = list::sub_last(st, &cid, &at).await.filter(truthy) {
                    if !full.get("isSender").is_some_and(truthy) {
                        if let Ok(fb) = what(&full) {
                            b = fb;
                        }
                    }
                }
            }
            b
        } else if unread.as_f64().unwrap_or(0.0) <= 1.0 {
            "Neue Nachricht".to_string()
        } else {
            format!("{} neue Nachrichten", py_str(&unread))
        };
        let key = grp.clone().unwrap_or_else(|| cid.clone());
        hooks::push_new_note(st, &key);
        let av = grp.as_ref().and_then(|g| metas.get(g)).map(|x| x.avatar.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| cid.clone());
        let payload = json!({"chat": key, "from": cid, "title": head_chars(&title, 80), "body": if who.is_empty() { body } else { format!("{who}: {body}") },
                             "unread": unread, "at": p.get("timestamp").filter(|v| truthy(v)).cloned().unwrap_or(json!(at)), "av": av});
        if let Err(e) = hooks::push_send(st, &payload).await {
            tracing::warn!(target: "chats.live", "Push für {cid}: {}", py_str_any(&e.detail));
        } else {
            sent.insert(cid.clone(), payload);
        }
    }
    Ok(sent)
}

/// (Pause bis zur nächsten Abfrage, Pause ohne Live-Kanal). App offen: oft; App zu: so oft, dass die Liste beim Öffnen frisch bereitliegt
/// (cache_poll_s), mit angemeldetem Handy für Benachrichtigungen ggf. öfter (push_poll_s); sonst nur zum Merken. Steht der Live-Kanal, ist
/// die Abfrage nur Sicherheitsnetz (live_backup_s) – Neues meldet Beeper dann selbst.
pub fn pause_s(s: &Settings, app_open: bool, subs: bool, live: bool) -> (f64, f64) {
    let fast = if app_open {
        s.live_poll_s
    } else {
        [if subs { s.push_poll_s } else { 0.0 }, s.cache_poll_s, s.archive_poll_s]
            .into_iter()
            .filter(|w| *w > 0.0)
            .fold(None, |m: Option<f64>, w| Some(m.map_or(w, |m| m.min(w))))
            .unwrap_or(0.0)
    };
    if fast > 0.0 && live && s.live_backup_s > 0.0 {
        return (fast.max(s.live_backup_s), fast);
    }
    (fast, fast)
}

/// Ein Abgleich (austauschbar für Tests).
pub type CheckFn = Arc<dyn Fn(Shared, Arc<Mutex<CheckState>>, Timing) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

fn secs(a: Instant, b: Instant) -> f64 {
    if a >= b {
        (a - b).as_secs_f64()
    } else {
        -(b - a).as_secs_f64()
    }
}

/// `live.loop` mit echtem Abgleich und Live-Kanal (wenn LIVE_WS an ist).
pub async fn run(st: Shared) {
    let f: CheckFn = Arc::new(|st, state, t| Box::pin(check(st, state, t)));
    run_with(st, Timing::default(), f).await;
}

pub async fn run_with(st: Shared, timing: Timing, check_fn: CheckFn) {
    let _listener = st.settings.live_ws.then(|| AbortOnDrop(tokio::spawn(listen_supervised(st.clone(), timing))));
    let state = Arc::new(Mutex::new(CheckState::default()));
    let poke = &st.live.poke;
    let mut recheck = false; // nach einem Ereignis ohne sichtbare Änderung einmal kurz darauf nachsehen
    let mut last_start: Option<Instant> = None; // Beginn des letzten Abgleichs
    let gap_left = |last: Option<Instant>| last.map_or(f64::NEG_INFINITY, |l| secs(l, Instant::now()) + timing.min_gap);
    loop {
        let subs = api::db(&st, |s| s.has_subs()).await.unwrap_or(false);
        let (mut wait, _) = pause_s(&st.settings, st.bus.count() > 0, subs, st.live.ws_up());
        // Die App nimmt den gemerkten Stand, solange er jünger ist. Mit Live-Kanal darf er alt sein: Jede Änderung bei Beeper löst sofort einen
        // Abgleich aus, ein 45 s alter Stand ist also noch aktuell. Reißt der Kanal ab, gilt ab der nächsten Runde der kurze Abstand.
        st.list.set_max_age(if wait > 0.0 { wait * 2.0 + 5.0 } else { 0.0 });
        let poked = poke.is_set();
        poke.clear();
        if wait > 0.0 {
            if poked || recheck {
                st.api.c().chats = None; // Beeper hat gerade etwas gemeldet: nicht die bis zu 5 s alte Liste nehmen
            }
            let before = state.lock().await.sig.clone();
            let was_recheck = recheck;
            let start = Instant::now();
            last_start = Some(start);
            // eigene Task: ein Panic im Abgleich zählt wie eine Ausnahme in Python
            let res = match tokio::spawn((check_fn)(st.clone(), state.clone(), timing)).await {
                Ok(r) => r,
                Err(e) => Err(if e.is_panic() { "Panic im Abgleich".to_string() } else { "abgebrochen".to_string() }),
            };
            match res {
                Ok(()) => {
                    let after = state.lock().await.sig.clone();
                    let same = before.is_some() && after == before;
                    recheck = poked && same && !was_recheck;
                    if st.live.ws_up() && !poked && !was_recheck && before.is_some() && !same {
                        // Sicherheitsnetz fand etwas, das der Live-Kanal nicht gemeldet hat (Kanal hängt, ohne abzureißen?)
                        let mut s = state.lock().await;
                        if s.miss_at.is_none_or(|m| secs(start, m) >= timing.miss_log) {
                            s.miss_at = Some(start);
                            tracing::warn!(target: "chats.live", "Live-Kanal hat eine Änderung nicht gemeldet – erst die Abfrage hat sie gefunden");
                        }
                    }
                }
                Err(e) => {
                    // live darf nie sterben
                    tracing::warn!(target: "chats.live", "Live-Abgleich: {e}");
                    wait = wait.max(30.0);
                    recheck = false;
                    st.list.set_max_age(0.0); // Abgleich hakt: die App baut selbst frisch (mit dem letzten Stand als Rückfall)
                }
            }
        } else {
            state.lock().await.sig = None;
            recheck = false;
        }
        if recheck {
            wait = timing.recheck.max(gap_left(last_start));
        }
        // Warten, bis die Pause um ist, Beeper etwas meldet oder die App auf-/zugeht (dann gelten andere Abstände)
        let end = Instant::now() + Duration::from_secs_f64(if wait > 0.0 { wait } else { 2.0 });
        let open_before = st.bus.count() > 0;
        while Instant::now() < end && (st.bus.count() > 0) == open_before {
            let left = (end - Instant::now()).as_secs_f64();
            if tokio::time::timeout(Duration::from_secs_f64(left.clamp(0.05, 2.0)), poke.wait()).await.is_err() {
                continue;
            }
            if wait > 0.0 {
                // weitere Meldungen derselben Nachricht mitnehmen; höchstens alle WS_MIN_GAP_S ein Abgleich, Meldungen dazwischen fasst der nächste zusammen
                tokio::time::sleep(Duration::from_secs_f64(timing.settle.max(gap_left(last_start)).max(0.0))).await;
                break;
            }
            poke.clear(); // gerade gar keine Abfrage nötig (alles aus): Meldung verwerfen
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meldungen_auswerten() {
        let l = Live::default();
        assert_eq!(l.handle_ws(&json!({"type": "ready", "version": "1"})), "subscribe");
        assert!(!l.ws_up() && !l.poke.is_set());
        assert_eq!(l.handle_ws(&json!({"type": "subscriptions.updated", "chatIDs": ["*"]})), "up");
        assert!(l.ws_up() && l.poke.is_set()); // nach dem Anmelden gleich einmal abgleichen
        l.poke.clear();
        for t in WS_EVENTS {
            assert_eq!(l.handle_ws(&json!({"type": t, "chatID": "!x:beeper.local", "ids": ["1"]})), "poke");
            assert!(l.poke.is_set());
            l.poke.clear();
        }
        assert_eq!(l.handle_ws(&json!({"type": "app.state.updated"})), "");
        assert_eq!(l.handle_ws(&json!({"type": "error", "code": "INVALID_PAYLOAD", "message": "x"})), "");
        assert!(!l.poke.is_set());
    }

    #[test]
    fn abstaende_mit_und_ohne_live_kanal() {
        let mut s = Settings { live_poll_s: 5.0, push_poll_s: 10.0, cache_poll_s: 15.0, archive_poll_s: 60.0, live_backup_s: 45.0, ..Default::default() };
        assert_eq!(pause_s(&s, true, false, false), (5.0, 5.0)); // App offen, ohne Live-Kanal: wie bisher
        assert_eq!(pause_s(&s, true, false, true), (45.0, 5.0)); // mit Live-Kanal nur Sicherheitsnetz
        assert_eq!(pause_s(&s, false, true, false), (10.0, 10.0)); // App zu, Handy angemeldet
        assert_eq!(pause_s(&s, false, true, true), (45.0, 10.0));
        s.live_backup_s = 0.0; // Sicherheitsnetz aus: Abstände bleiben
        assert_eq!(pause_s(&s, true, false, true), (5.0, 5.0));
        let off = Settings { live_poll_s: 5.0, push_poll_s: 0.0, cache_poll_s: 0.0, archive_poll_s: 0.0, live_backup_s: 45.0, ..Default::default() };
        assert_eq!(pause_s(&off, false, false, true), (0.0, 0.0)); // gar nichts zu tun: auch mit Live-Kanal keine Abfrage
    }

    #[test]
    fn test_ws_url() {
        assert_eq!(ws_url("https://beeper.example.com"), "wss://beeper.example.com/v1/ws");
        assert_eq!(ws_url("http://10.0.0.2:23373"), "ws://10.0.0.2:23373/v1/ws");
        assert_eq!(ws_url(""), "");
    }

    #[test]
    fn meldungstext() {
        assert_eq!(what(&json!({"text": "Incoming call. Use the WhatsApp app to answer."})).ok().as_deref(), Some("📞 Sprachanruf"));
        assert_eq!(what(&json!({"text": "Missed video call"})).ok().as_deref(), Some("📹 Verpasster Videoanruf"));
        assert_eq!(what(&json!({"text": "You received a view once photo."})).ok().as_deref(), Some("① Foto zur einmaligen Ansicht"));
        assert_eq!(what(&json!({"text": "This photo can only be viewed once. Use the Instagram app to view."})).ok().as_deref(), Some("① Foto zur einmaligen Ansicht"));
        assert_eq!(what(&json!({"text": "You received a one-time passcode. For added security, you can only see it on your primary device for WhatsApp."})).ok().as_deref(), Some("🔑 Einmalcode"));
        assert_eq!(what(&json!({"text": "Einladung zu meiner WhatsApp-Gruppe<hr>This invitation to join \"BK T 1\" expires at 2025-09-19 07:45:24 +0000 UTC. Reply to this message with !wa accept to accept the invite."})).ok().as_deref(), Some("👥 Gruppeneinladung: „BK T 1“"));
        assert_eq!(what(&json!({"text": "Forwarded message from @Ida\nHallo Welt"})).ok().as_deref(), Some("↪ Weitergeleitet von @Ida: Hallo Welt"));
        assert_eq!(what(&json!({"type": "IMAGE", "attachments": []})).ok().as_deref(), Some("📷 Foto"));
        assert_eq!(
            what(&json!({"type": "AUDIO", "attachments": [{"type": "audio", "mimeType": "audio/mp4", "fileName": "voice-message.m4a"}]})).ok().as_deref(),
            Some("🎤 Sprachnachricht")
        );
        assert_eq!(what(&json!({"type": "AUDIO", "attachments": []})).ok().as_deref(), Some("🎤 Sprachnachricht"));
        assert_eq!(what(&json!({"attachments": [{"type": "unknown", "fileName": "voice-message.m4a"}]})).ok().as_deref(), Some("🎤 Sprachnachricht"));
        assert_eq!(
            what(&json!({"type": "AUDIO", "attachments": [{"type": "audio", "mimeType": "audio/mpeg", "fileName": "Metallica - One.mp3"}]})).ok().as_deref(),
            Some("🎵 Audio")
        );
        assert_eq!(what(&json!({"attachments": [{"type": "unknown", "fileName": "SNAP-123.jpg"}]})).ok().as_deref(), Some("📷 Foto"));
        assert_eq!(what(&json!({"attachments": [{"type": "unknown", "fileName": "SNAP-123.mp4"}]})).ok().as_deref(), Some("🎥 Video"));
        assert_eq!(
            what(&json!({"type": "FILE", "attachments": [{"type": "file", "mimeType": "application/pdf", "fileName": "Rechnung.pdf"}]})).ok().as_deref(),
            Some("📎 Datei")
        );
        assert_eq!(what(&json!({})).ok().as_deref(), Some("Neue Nachricht"));
    }
}
