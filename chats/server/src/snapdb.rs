//! Snap-Bilder, Lesebestätigungen, Umfragen und Communities aus Beeper Desktops eigener Datenbank (Umbau von `chats/app/snapdb.py`).
//!
//! Beeper gibt Snaps zum einmal Ansehen („viewLimitedMedia“) über seine API ohne Anhang heraus – obwohl Beeper Desktop das Bild hat.
//! In seiner index.db steht die mxc://-Adresse aber drin, und die lädt die API ganz normal (assets/serve).
//!
//! Ist `BEEPER_SSH` gesetzt (ssh://Benutzer:Passwort@Host:Port des Windows-Rechners mit Beeper Desktop), läuft dort per SSH das
//! Skript `snapdb.ps1` (nur lesend, nur Windows-Bordmittel). Es ist hier eingebettet (eine Quelle: `chats/app/snapdb.ps1`) und wird
//! einmal pro Ziel per SFTP in den Home-Ordner des Windows-Benutzers gelegt.
//!
//! - `fill`: Anhänge für Snaps ohne Anhang. Gefundenes wird gemerkt; nicht Gefundenes 60 s lang nicht erneut gefragt.
//! - `receipts` + `apply`: Lesebestätigungen (Snapchat: ob die andere Person meinen Snap geöffnet hat), gemerkt `RECEIPT_S`.
//! - `polls` + `shape_poll`: Umfragen (WhatsApp/Signal) mit Antworten und Stimmen, gemerkt `POLL_S`.
//! - `spaces`: WhatsApp-Communities (Matrix-Spaces).
//!
//! Beim ersten Mal wird höchstens 4 s gewartet, danach kommt sofort das Gemerkte und im Hintergrund wird aufgefrischt – das Laden
//! eines Chats hängt nie an der Windows-VM.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt, Shared as SharedFut};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::state::Shared;
use crate::util::{iso_to_ts, py_int, py_splitlines, py_str, py_strip, truthy};

/// das Skript (eine Quelle mit Python, bis `chats/app/` wegfällt – dann mit umziehen)
const SCRIPT: &str = include_str!("../../app/snapdb.ps1");
/// liegt im Home-Ordner des Windows-Benutzers
const REMOTE: &str = "ida-snapdb.ps1";
const MISS_S: f64 = 60.0;
/// so lange gelten gelesene Lesebestätigungen eines Raums als frisch
const RECEIPT_S: f64 = 20.0;
/// so lange gelten gelesene Stimmen als frisch (sie ändern sich, ohne dass eine neue Nachricht kommt)
const POLL_S: f64 = 20.0;
/// beim ersten Mal höchstens so lange warten
const WAIT_S: f64 = 4.0;

type Busy = SharedFut<BoxFuture<'static, ()>>;
/// Lesebestätigungen eines Raums: [(Nutzer-ID, Zeitpunkt in ms)]
type Receipts = Vec<(String, i64)>;

/// Python-Dict mit Einfüge-Reihenfolge: zu viele Einträge fliegen von vorne raus.
struct Ordered<V> {
    map: HashMap<String, V>,
    order: VecDeque<String>,
    max: usize,
}

impl<V> Ordered<V> {
    fn new(max: usize) -> Self {
        Self { map: HashMap::new(), order: VecDeque::new(), max }
    }

    fn insert(&mut self, k: String, v: V) {
        if !self.map.contains_key(&k) {
            self.order.push_back(k.clone());
        }
        self.map.insert(k, v);
        while self.map.len() > self.max {
            match self.order.pop_front() {
                Some(old) => {
                    self.map.remove(&old);
                }
                None => break,
            }
        }
    }

    fn get(&self, k: &str) -> Option<&V> {
        self.map.get(k)
    }
}

/// Zustand (`_hit`, `_miss`, `_lock`, `_ready`, `_rcpt`, `_rcpt_busy`, `_poll`, `_poll_busy`)
pub struct SnapDb {
    /// Nachrichten-ID → Anhänge (bleibt)
    hit: Mutex<Ordered<Value>>,
    /// Nachrichten-ID → wann zuletzt ohne Ergebnis
    miss: Mutex<HashMap<String, f64>>,
    lock: tokio::sync::Mutex<()>,
    /// Ziele, auf denen das Skript schon liegt
    ready: Mutex<HashSet<String>>,
    /// Raum → (wann gelesen, [(Nutzer-ID, Zeitpunkt in ms)])
    rcpt: Mutex<Ordered<(f64, Receipts)>>,
    rcpt_busy: Mutex<HashMap<String, Busy>>,
    /// Nachrichten-ID → (wann gelesen, Umfrage oder nichts)
    poll: Mutex<Ordered<(f64, Option<Value>)>>,
    poll_busy: Mutex<HashMap<String, Busy>>,
}

impl Default for SnapDb {
    fn default() -> Self {
        Self {
            hit: Mutex::new(Ordered::new(5000)),
            miss: Mutex::new(HashMap::new()),
            lock: tokio::sync::Mutex::new(()),
            ready: Mutex::new(HashSet::new()),
            rcpt: Mutex::new(Ordered::new(500)),
            rcpt_busy: Mutex::new(HashMap::new()),
            poll: Mutex::new(Ordered::new(3000)),
            poll_busy: Mutex::new(HashMap::new()),
        }
    }
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Raum-ID wie in snapdb.ps1 (nur harmlose Zeichen – sie landet in der Befehlszeile auf dem Windows-PC).
fn room_ok(s: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\A![A-Za-z0-9._=-]{1,120}:[A-Za-z0-9.-]{1,80}\z").expect("Muster")).is_match(s)
}

/// Nachrichten-ID: nur ASCII-Ziffern (sie landet in der Befehlszeile).
fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

/// `BEEPER_SSH` → Ziel; `None`, wenn leer oder ohne Host/Benutzer.
pub fn target(raw: &str) -> Option<Target> {
    let raw = py_strip(raw);
    if raw.is_empty() {
        return None;
    }
    let full = if raw.contains("://") { raw.to_string() } else { format!("ssh://{raw}") };
    let u = reqwest::Url::parse(&full).ok()?;
    let host = u.host_str().filter(|h| !h.is_empty())?.trim_start_matches('[').trim_end_matches(']').to_lowercase();
    if u.username().is_empty() {
        return None;
    }
    let dec = |s: &str| percent_decode_str(s).decode_utf8_lossy().into_owned();
    Some(Target { host, port: u.port().unwrap_or(22), username: dec(u.username()), password: dec(u.password().unwrap_or("")) })
}

fn tgt(st: &Shared) -> Option<Target> {
    target(&st.settings.beeper_ssh)
}

fn gs<'a>(m: &'a Value, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

fn id_of(m: &Value) -> String {
    m.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default()
}

/// Snapchat-Bild/-Video, für das die API keinen Anhang liefert.
pub fn wants(m: &Value) -> bool {
    gs(m, "accountID").contains("snapchat")
        && matches!(gs(m, "type").to_uppercase().as_str(), "IMAGE" | "VIDEO")
        && !m.get("attachments").is_some_and(truthy)
        && !m.get("isDeleted").is_some_and(truthy)
        && digits(&id_of(m))
}

/// „ID<TAB>Anhänge als JSON“ je Zeile → {ID: [Anhänge mit mxc://-Adresse]}
pub fn parse(out: &str) -> HashMap<String, Value> {
    let mut got = HashMap::new();
    for line in py_splitlines(out) {
        let Some((mid, js)) = py_strip(line).split_once('\t') else { continue };
        if !digits(mid) || js.is_empty() {
            continue;
        }
        let Ok(Value::Array(att)) = serde_json::from_str::<Value>(js) else { continue };
        let att: Vec<Value> = att
            .into_iter()
            .filter(|a| {
                a.is_object() && {
                    let src = [a.get("srcURL"), a.get("id")].into_iter().flatten().find(|v| truthy(v)).map(py_str).unwrap_or_default();
                    src.starts_with("mxc://") || src.starts_with("localmxc://")
                }
            })
            .collect();
        if !att.is_empty() {
            got.insert(mid.to_string(), Value::Array(att));
        }
    }
    got
}

/// „R:Nutzer-ID<TAB>Zeitpunkt in ms“ je Zeile (Reihenfolge wie geliefert; doppelte Nutzer: der letzte Wert zählt)
pub fn parse_receipts(out: &str) -> Vec<(String, i64)> {
    let mut got: Vec<(String, i64)> = vec![];
    for line in py_splitlines(out) {
        let Some((uid, ts)) = py_strip(line).split_once('\t') else { continue };
        if !uid.starts_with("R:@") || !digits(ts) {
            continue;
        }
        let Ok(ts) = ts.parse::<i64>() else { continue };
        let uid = &uid[2..];
        match got.iter_mut().find(|(u, _)| u == uid) {
            Some(x) => x.1 = ts,
            None => got.push((uid.to_string(), ts)),
        }
    }
    got
}

/// „S:Space-ID|Name<TAB>Raum-ID“ → {Space-ID: {"title", "rooms": [Raum-IDs]}}
pub fn parse_spaces(out: &str) -> Value {
    let mut res = Map::new();
    for line in py_splitlines(out) {
        let (head, room) = line.split_once('\t').unwrap_or((line, ""));
        let room = py_strip(room);
        let Some(h) = head.strip_prefix("S:") else { continue };
        if !room_ok(room) {
            continue;
        }
        let (sid, title) = h.split_once('|').unwrap_or((h, ""));
        if !room_ok(sid) {
            continue;
        }
        let sp = res.entry(sid.to_string()).or_insert_with(|| json!({"title": py_strip(title), "rooms": []}));
        if let Some(rooms) = sp["rooms"].as_array_mut() {
            if !rooms.iter().any(|r| r == room) {
                rooms.push(json!(room));
            }
        }
    }
    Value::Object(res)
}

/// „P:ID<TAB>Umfrage als JSON“ je Zeile
pub fn parse_polls(out: &str) -> HashMap<String, Value> {
    let mut got = HashMap::new();
    for line in py_splitlines(out) {
        let Some((head, js)) = py_strip(line).split_once('\t') else { continue };
        let Some(id) = head.strip_prefix("P:") else { continue };
        if !digits(id) || js.is_empty() {
            continue;
        }
        if let Ok(p) = serde_json::from_str::<Value>(js) {
            if p.get("answers").is_some_and(Value::is_array) {
                got.insert(id.to_string(), p);
            }
        }
    }
    got
}

// ---------------- SSH ----------------
struct Client;

impl russh::client::Handler for Client {
    type Error = russh::Error;

    /// wie asyncssh mit known_hosts=None: jeder Host-Schlüssel gilt
    async fn check_server_key(&mut self, _key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// Skript ausführen (vorher einmal pro Ziel hochladen); stdout als Text. Ohne Ziel: leer.
async fn run(st: &Shared, args: &str) -> Result<String, String> {
    let Some(t) = tgt(st) else { return Ok(String::new()) };
    let key = format!("{}@{}:{}", t.username, t.host, t.port);
    let cfg = Arc::new(russh::client::Config { inactivity_timeout: Some(Duration::from_secs(60)), ..Default::default() });
    let mut h = tokio::time::timeout(Duration::from_secs(8), russh::client::connect(cfg, (t.host.as_str(), t.port), Client))
        .await
        .map_err(|_| "Verbindung: Zeit abgelaufen".to_string())?
        .map_err(|e| format!("Verbindung: {e}"))?;
    let auth = h.authenticate_password(t.username.clone(), t.password.clone()).await.map_err(|e| format!("Anmeldung: {e}"))?;
    if !auth.success() {
        return Err("Anmeldung abgelehnt".into());
    }
    if !lk(&st.snapdb.ready).contains(&key) {
        // Skript einmal pro Ziel hochladen
        let ch = h.channel_open_session().await.map_err(|e| format!("SFTP: {e}"))?;
        ch.request_subsystem(true, "sftp").await.map_err(|e| format!("SFTP: {e}"))?;
        let sftp = russh_sftp::client::SftpSession::new(ch.into_stream()).await.map_err(|e| format!("SFTP: {e}"))?;
        let mut f = sftp.create(REMOTE).await.map_err(|e| format!("SFTP: {e}"))?;
        tokio::io::AsyncWriteExt::write_all(&mut f, SCRIPT.as_bytes()).await.map_err(|e| format!("SFTP: {e}"))?;
        tokio::io::AsyncWriteExt::shutdown(&mut f).await.map_err(|e| format!("SFTP: {e}"))?;
        let _ = sftp.close().await;
        lk(&st.snapdb.ready).insert(key);
    }
    let cmd = format!("powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File {REMOTE} {args}");
    let out = tokio::time::timeout(Duration::from_secs(30), async {
        let mut ch = h.channel_open_session().await.map_err(|e| format!("Befehl: {e}"))?;
        ch.exec(true, cmd).await.map_err(|e| format!("Befehl: {e}"))?;
        let mut out = Vec::new();
        while let Some(msg) = ch.wait().await {
            match msg {
                russh::ChannelMsg::Data { data } => out.extend_from_slice(&data),
                russh::ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok::<_, String>(out)
    })
    .await
    .map_err(|_| "Befehl: Zeit abgelaufen".to_string())??;
    let _ = h.disconnect(russh::Disconnect::ByApplication, "", "en").await;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

async fn run45(st: &Shared, args: String) -> Result<String, String> {
    tokio::time::timeout(Duration::from_secs(45), run(st, &args)).await.map_err(|_| "Zeit abgelaufen".to_string())?
}

// ---------------- Snaps ----------------
/// Setzt bei Snaps ohne Anhang die Anhänge aus Beepers Datenbank ein (wenn `BEEPER_SSH` gesetzt ist).
pub async fn fill(st: &Shared, items: &mut [Value]) {
    if !items.iter().any(|m| m.is_object() && wants(m)) || tgt(st).is_none() {
        return;
    }
    let todo: Vec<usize> = items.iter().enumerate().filter(|(_, m)| m.is_object() && wants(m)).map(|(i, _)| i).collect();
    let pending = |st: &Shared, now: f64| -> Vec<String> {
        let hit = lk(&st.snapdb.hit);
        let miss = lk(&st.snapdb.miss);
        let mut seen = HashSet::new();
        todo.iter()
            .map(|i| id_of(&items[*i]))
            .filter(|i| hit.get(i).is_none() && now - miss.get(i).copied().unwrap_or(-1e9) > MISS_S)
            .filter(|i| seen.insert(i.clone()))
            .collect()
    };
    let now = st.clock.now();
    if !pending(st, now).is_empty() {
        let _g = st.snapdb.lock.lock().await;
        let ask = pending(st, now); // inzwischen erledigt?
        if !ask.is_empty() {
            let first: Vec<String> = ask.iter().take(100).cloned().collect();
            let got = match run45(st, format!("-ids {}", first.join(","))).await {
                Ok(out) => parse(&out),
                Err(e) => {
                    // ohne Bild weiter, nie das Laden blockieren
                    tracing::warn!(target: "chats.snapdb", "Snap-Bilder aus Beeper Desktop: {e}");
                    HashMap::new()
                }
            };
            let t = st.clock.now();
            let mut hit = lk(&st.snapdb.hit);
            let mut miss = lk(&st.snapdb.miss);
            for i in ask {
                match got.get(&i) {
                    Some(a) => {
                        hit.insert(i.clone(), a.clone());
                        miss.remove(&i);
                    }
                    None => {
                        miss.insert(i, t);
                    }
                }
            }
        }
    }
    let hit = lk(&st.snapdb.hit);
    for i in todo {
        let id = id_of(&items[i]);
        let m = &mut items[i];
        m["_is_snap"] = json!(true);
        if let Some(a) = hit.get(&id).filter(|a| truthy(a)) {
            m["attachments"] = a.clone();
        }
    }
}

// ---------------- Lesebestätigungen ----------------
async fn load_receipts(st: Shared, room: String) {
    let got = match run45(&st, format!("-room {room}")).await {
        Ok(out) => parse_receipts(&out),
        Err(e) => {
            tracing::warn!(target: "chats.snapdb", "Lesebestätigungen aus Beeper Desktop: {e}");
            lk(&st.snapdb.rcpt).get(&room).map(|x| x.1.clone()).unwrap_or_default()
        }
    };
    lk(&st.snapdb.rcpt).insert(room, (st.clock.now(), got));
}

/// Startet (oder findet) die eine laufende Abfrage für `key`.
fn busy(map: &Mutex<HashMap<String, Busy>>, key: &str, make: impl FnOnce() -> BoxFuture<'static, ()>) -> Busy {
    let mut m = lk(map);
    m.retain(|_, f| f.peek().is_none());
    if let Some(f) = m.get(key) {
        return f.clone();
    }
    let f = make().shared();
    tokio::spawn(f.clone());
    m.insert(key.to_string(), f.clone());
    f
}

/// Lesebestätigungen eines Raums. Gemerkte sofort (veraltete werden im Hintergrund erneuert); beim ersten Mal höchstens 4 s warten.
pub async fn receipts(st: &Shared, room: &str) -> Vec<(String, i64)> {
    if room.is_empty() || !room_ok(room) || tgt(st).is_none() {
        return vec![];
    }
    let hit = lk(&st.snapdb.rcpt).get(room).cloned();
    if let Some((t, r)) = &hit {
        if st.clock.now() - t < RECEIPT_S {
            return r.clone();
        }
    }
    let (s2, r2) = (st.clone(), room.to_string());
    let task = busy(&st.snapdb.rcpt_busy, room, move || load_receipts(s2, r2).boxed());
    if let Some((_, r)) = hit {
        return r;
    }
    let _ = tokio::time::timeout(Duration::from_secs_f64(WAIT_S), task).await;
    lk(&st.snapdb.rcpt).get(room).map(|x| x.1.clone()).unwrap_or_default()
}

/// Millisekunden eines ISO-Zeitpunkts (ohne Zeitzone: UTC, siehe Abweichungen).
fn ms(at: Option<&Value>) -> Option<i64> {
    let s = at?.as_str().filter(|s| !s.is_empty())?;
    Some((iso_to_ts(s)? * 1000.0) as i64)
}

fn iso_ms(ts: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ts).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Trägt bei meinen Nachrichten die Lesebestätigungen der anderen in „seen“ ein ({Nutzer-ID: Zeitpunkt}): wer bis zu einem
/// Zeitpunkt gelesen hat, hat alles bis dahin gesehen. Bots der Brücke (z. B. @snapchatbot) zählen nicht.
pub fn apply(items: &mut [Value], rec: &[(String, i64)]) {
    if rec.is_empty() {
        return;
    }
    let me: HashSet<String> = items
        .iter()
        .filter(|m| m.is_object() && m.get("isSender").is_some_and(truthy) && m.get("senderID").is_some_and(truthy))
        .map(|m| py_str(&m["senderID"]))
        .collect();
    let others: Vec<&(String, i64)> = rec.iter().filter(|(u, _)| !me.contains(u) && !u.split(':').next().unwrap_or("").ends_with("bot")).collect();
    if others.is_empty() {
        return;
    }
    for m in items.iter_mut() {
        if !m.is_object() || !m.get("isSender").is_some_and(truthy) {
            continue;
        }
        let Some(sent) = ms(m.get("timestamp")) else { continue };
        let mut seen = m.get("seen").and_then(Value::as_object).cloned().unwrap_or_default();
        for (u, ts) in &others {
            if *ts >= sent && !seen.get(u).is_some_and(truthy) {
                seen.insert(u.clone(), json!(iso_ms(*ts)));
            }
        }
        if !seen.is_empty() {
            m["seen"] = Value::Object(seen);
        }
    }
}

// ---------------- Umfragen (WhatsApp/Signal) ----------------
async fn load_polls(st: Shared, ids: Vec<String>) {
    let got = match run45(&st, format!("-polls {}", ids.join(","))).await {
        Ok(out) => parse_polls(&out),
        Err(e) => {
            // ohne Ergebnisse weiter (Karte mit „In WhatsApp öffnen“)
            tracing::warn!(target: "chats.snapdb", "Umfragen aus Beeper Desktop: {e}");
            return;
        }
    };
    let now = st.clock.now();
    let mut p = lk(&st.snapdb.poll);
    for i in ids {
        let v = got.get(&i).cloned();
        p.insert(i, (now, v));
    }
}

/// Umfragen aus Beepers Datenbank. Wie `receipts`: Gemerktes sofort (Veraltetes im Hintergrund frisch), beim ersten Mal höchstens 4 s.
pub async fn polls(st: &Shared, ids: &[String]) -> Vec<(String, Value)> {
    let mut seen = HashSet::new();
    let ids: Vec<String> = ids.iter().filter(|i| seen.insert((*i).clone())).filter(|i| digits(i)).take(200).cloned().collect();
    if ids.is_empty() || tgt(st).is_none() {
        return vec![];
    }
    let now = st.clock.now();
    let (stale, unknown) = {
        let p = lk(&st.snapdb.poll);
        let stale: Vec<String> = ids.iter().filter(|i| now - p.get(i).map_or(-1e9, |x| x.0) > POLL_S).cloned().collect();
        let unknown = stale.iter().any(|i| p.get(i).is_none());
        (stale, unknown)
    };
    if !stale.is_empty() {
        let mut key: Vec<&String> = stale.iter().collect();
        key.sort();
        let key = key.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(",");
        let (s2, i2) = (st.clone(), stale.clone());
        let task = busy(&st.snapdb.poll_busy, &key, move || load_polls(s2, i2).boxed());
        if unknown {
            // noch nie gelesen: kurz warten
            let _ = tokio::time::timeout(Duration::from_secs_f64(WAIT_S), task).await;
        }
    }
    let p = lk(&st.snapdb.poll);
    ids.into_iter().filter_map(|i| p.get(&i).and_then(|x| x.1.clone()).filter(truthy).map(|v| (i, v))).collect()
}

/// Für die Seite: Frage, Antworten mit Stimmen und Namen; „Du“ für die eigene Stimme. people = chat_info()["people"].
pub fn shape_poll(p: &Value, people: &Value) -> Value {
    let empty = Map::new();
    let resp = p.get("responses").and_then(Value::as_object).unwrap_or(&empty);
    let who = |u: &str| -> (Value, bool) {
        let q = people.get(u).filter(|q| truthy(q));
        let mine = q.is_some_and(|q| q.get("self").is_some_and(truthy)) || (q.is_none() && !u.ends_with(":beeper.local")); // eigenes Konto: @…:beeper.com
        let name = if mine { json!("Du") } else { q.and_then(|q| q.get("name")).filter(|n| truthy(n)).cloned().unwrap_or_else(|| json!("Jemand")) };
        (name, mine)
    };
    let mut opts = vec![];
    let mut voters: HashSet<String> = HashSet::new();
    for a in p.get("answers").and_then(Value::as_array).into_iter().flatten() {
        if !a.is_object() {
            continue;
        }
        let aid = a.get("id").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        let us: Vec<String> = resp.get(&aid).and_then(Value::as_array).into_iter().flatten().filter_map(|u| u.as_str().map(String::from)).collect();
        let mut names: Vec<(Value, bool)> = us.iter().map(|u| who(u)).collect();
        voters.extend(us.iter().cloned());
        let me = names.iter().any(|(_, m)| *m);
        names.sort_by_key(|(_, m)| !*m);
        let text = a.get("text").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
        opts.push(json!({"t": text.chars().take(300).collect::<String>(), "n": us.len(), "me": me,
                         "who": names.into_iter().take(50).map(|(n, _)| n).collect::<Vec<_>>()}));
    }
    opts.truncate(20);
    let q = p.get("question").filter(|v| truthy(v)).map(py_str).unwrap_or_default();
    let max = p.get("maxSelections").filter(|v| truthy(v)).and_then(py_int).unwrap_or(1);
    json!({"q": q.chars().take(2000).collect::<String>(), "max": max as i64, "final": p.get("isFinal").is_some_and(truthy), "opts": opts, "total": voters.len()})
}

// ---------------- Communities ----------------
/// WhatsApp-Communities aus Beepers Datenbank (communities.rs); {} ohne `BEEPER_SSH` oder bei Fehlern.
pub async fn spaces(st: &Shared) -> Value {
    if tgt(st).is_none() {
        return json!({});
    }
    match run(st, "-spaces 1").await {
        Ok(out) => parse_spaces(&out),
        Err(e) => {
            // Windows-VM aus, SSH weg …
            tracing::info!(target: "chats.snapdb", "Communities nicht lesbar: {e}");
            json!({})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ziel() {
        assert_eq!(
            target("ssh://Docker:p%40w@10.7.0.1:2222"),
            Some(Target { host: "10.7.0.1".into(), port: 2222, username: "Docker".into(), password: "p@w".into() })
        );
        assert_eq!(target("Docker@pc").map(|t| (t.port, t.password)), Some((22, String::new())));
        assert_eq!(target(""), None);
        assert_eq!(target("ssh://pc:22"), None);
    }

    #[test]
    fn wants_und_parse() {
        let m = json!({"id": "89752", "accountID": "snapchat", "type": "IMAGE", "attachments": []});
        assert!(wants(&m));
        assert!(!wants(&json!({"id": "89752", "accountID": "snapchat", "type": "TEXT"})));
        assert!(!wants(&json!({"id": "x1", "accountID": "snapchat", "type": "IMAGE"})));
        assert!(!wants(&json!({"id": "1", "accountID": "snapchat", "type": "VIDEO", "isDeleted": true})));
        assert!(!wants(&json!({"id": "1", "accountID": "whatsapp", "type": "IMAGE"})));
        let out = "89752\t[{\"id\":\"mxc://beeper.local/abc\",\"type\":\"img\"}]\r\n89754\t[{\"id\":\"https://x\"}]\nkaputt\n12\tnicht json\n";
        let got = parse(out);
        assert_eq!(got.len(), 1);
        assert_eq!(got["89752"][0]["id"], "mxc://beeper.local/abc");
    }

    #[test]
    fn lesebestaetigungen() {
        let rec = parse_receipts("R:@luka:beeper.local\t1794479970000\nR:@snapchatbot:beeper.local\t1794479999000\nR:@me:beeper.com\t1\nx\t2\n");
        assert_eq!(rec.len(), 3);
        let mut items = vec![
            json!({"id": "1", "isSender": true, "senderID": "@me:beeper.com", "timestamp": "2026-11-12T10:38:00Z"}),
            json!({"id": "2", "isSender": true, "senderID": "@me:beeper.com", "timestamp": "2026-11-12T10:40:00Z"}),
            json!({"id": "3", "isSender": false, "senderID": "@luka:beeper.local", "timestamp": "2026-11-12T10:38:30Z"}),
        ];
        apply(&mut items, &rec);
        assert_eq!(items[0]["seen"], json!({"@luka:beeper.local": "2026-11-12T10:39:30.000Z"}));
        assert!(items[1].get("seen").is_none(), "nach dem Lesen geschickt");
        assert!(items[2].get("seen").is_none());
    }

    #[test]
    fn communities() {
        let sp = parse_spaces("S:!sp:beeper.local|Klasse 2T\t!g1:beeper.local\nS:!sp:beeper.local|Klasse 2T\t!g2:beeper.local\nS:!sp:beeper.local|x\t!g1:beeper.local\nS:kaputt|y\t!g3:x\n");
        assert_eq!(sp, json!({"!sp:beeper.local": {"title": "Klasse 2T", "rooms": ["!g1:beeper.local", "!g2:beeper.local"]}}));
        assert!(!room_ok("!a:b\n"));
        assert!(room_ok("!a.b=c-d:beeper.local"));
    }

    #[test]
    fn umfragen() {
        let p = json!({"question": "Pizza?", "maxSelections": 2, "answers": [{"id": "a1", "text": "Ja"}, {"id": "a2", "text": "Nein"}],
                       "responses": {"a1": ["@luka:beeper.local", "@me:beeper.com"], "a2": ["@anna:beeper.local"]}});
        let out = format!("P:165533\t{p}\nP:x\t{{}}\nP:61282\t{{\"question\":\"ohne\"}}\n");
        let got = parse_polls(&out);
        assert_eq!(got.len(), 1);
        let people = json!({"@luka:beeper.local": {"name": "Luka"}, "@anna:beeper.local": {"name": ""}});
        let s = shape_poll(&got["165533"], &people);
        assert_eq!(s["q"], "Pizza?");
        assert_eq!(s["max"], 2);
        assert_eq!(s["final"], false);
        assert_eq!(s["total"], 3);
        assert_eq!(s["opts"][0], json!({"t": "Ja", "n": 2, "me": true, "who": ["Du", "Luka"]}));
        assert_eq!(s["opts"][1], json!({"t": "Nein", "n": 1, "me": false, "who": ["Jemand"]}));
        let s = shape_poll(&json!({"answers": [{"id": "a", "text": "A"}]}), &json!({}));
        assert_eq!(s, json!({"q": "", "max": 1, "final": false, "opts": [{"t": "A", "n": 0, "me": false, "who": []}], "total": 0}));
    }

    /// dieselben Fälle wie tests/test_snapdb.py und tests/test_snapdb_polls.py
    #[test]
    fn faelle_aus_python() {
        let poll = json!({"question": "Eine Nacht oder 2 in Barcelona", "maxSelections": 1, "isFinal": false, "kind": "disclosed",
            "answers": [{"id": "6b86", "text": "1"}, {"id": "d473", "text": "2"}],
            "responses": {"6b86": ["@l8tenever:beeper.com"], "d473": ["@whatsapp_lid-1:beeper.local", "@whatsapp_lid-2:beeper.local"]}});
        let out = format!("P:63144\t{poll}\n63145\t[]\nP:x\t{{}}\nP:7\tkaputt\n");
        assert_eq!(parse_polls(&out).keys().cloned().collect::<Vec<_>>(), vec!["63144".to_string()]);
        let people = json!({"@whatsapp_lid-1:beeper.local": {"name": "Lena"}, "@l8tenever:beeper.com": {"name": "Simon", "self": true}});
        let p = shape_poll(&poll, &people);
        assert_eq!((p["q"].as_str(), p["max"].as_i64(), p["total"].as_i64()), (Some("Eine Nacht oder 2 in Barcelona"), Some(1), Some(3)));
        assert_eq!(p["opts"][0], json!({"t": "1", "n": 1, "me": true, "who": ["Du"]}));
        assert_eq!(p["opts"][1]["who"], json!(["Lena", "Jemand"]));
        let mut p3 = poll.clone();
        p3["responses"] = json!({});
        p3["maxSelections"] = json!(3);
        let p = shape_poll(&p3, &json!({}));
        assert_eq!((p["total"].as_i64(), p["max"].as_i64()), (Some(0), Some(3)));

        let mut rec = parse_receipts("R:@snapchat_mia:beeper.local\t1795804468571\nR:@l8tenever:beeper.com\t1795805759693\nkaputt\nR:@x\tabc\n");
        assert_eq!(rec, vec![("@snapchat_mia:beeper.local".to_string(), 1795804468571), ("@l8tenever:beeper.com".to_string(), 1795805759693)]);
        rec.push(("@snapchatbot:beeper.local".into(), 1795809999999));
        let me = "@l8tenever:beeper.com";
        let mut items = vec![
            json!({"id": "2", "isSender": true, "senderID": me, "timestamp": "2026-11-27T18:38:12.920Z", "seen": {me: "x"}}),
            json!({"id": "3", "isSender": false, "senderID": "@snapchat_mia:beeper.local", "timestamp": "2026-11-27T18:00:00Z"}),
            json!({"id": "1", "isSender": true, "senderID": me, "timestamp": "2026-11-27T18:20:47.891Z", "seen": {me: "2026-11-27T18:20:53Z"}}),
        ];
        apply(&mut items, &rec);
        assert_eq!(items[2]["seen"]["@snapchat_mia:beeper.local"], "2026-11-27T18:34:28.571Z");
        assert_eq!(items[0]["seen"], json!({me: "x"}));
        assert!(items[1].get("seen").is_none());
        assert!(items[2]["seen"].get("@snapchatbot:beeper.local").is_none());
    }
}
