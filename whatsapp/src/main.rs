//! IDA WhatsApp – hängt sich wie WhatsApp Web als verknüpftes Gerät an dein WhatsApp (whatsapp-rust) und liefert IDA Chats
//! die Status deiner Kontakte (Ring ums Profilbild), ihren Online-Status („online“ / „zuletzt online“) und wer dir gerade
//! schreibt oder eine Sprachnachricht aufnimmt („schreibt …“ / „nimmt Audio auf …“). Siehe docs/WHATSAPP.md
//!
//! - Anmeldung einmal per QR-Code (IDA Chats → Einstellungen → WhatsApp). Die Sitzung liegt in /data/whatsapp.db (Volume
//!   whatsapp-data) und übersteht Updates und Neustarts – neu scannen nur nach „Abmelden“ oder wenn du das Gerät am Handy entfernst.
//! - Liest nur mit: sendet keine Nachrichten und kein „Gesehen“ für Status. Gilt dauerhaft als „online“ (so schickt WhatsApp
//!   überhaupt den Online-Status anderer); Benachrichtigungen kommen weiter über Beeper.
//! - Nur intern im Stack (kein Port nach außen), jeder Aufruf außer /health braucht `Authorization: Bearer $WA_TOKEN`.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Json;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Notify, watch};
use whatsapp_rust::download::DownloadLimits;
use whatsapp_rust::wacore::download::Downloadable;
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{HistorySyncAdmission, HistorySyncDecision, HistorySyncMetadata};

const STATUS_TTL_S: i64 = 24 * 3600;
const MEDIA_MAX: usize = 64 * 1024 * 1024;
/// „schreibt …“ verfällt von selbst, falls WhatsApp das „aufgehört“ verschluckt (WhatsApp schickt es beim Weiterschreiben neu)
const TYPING_TTL_S: i64 = 25;
/// so lange wartet GET /typing höchstens auf eine Änderung (Long-Poll)
const TYPING_WAIT_S: u64 = 25;
static TYPING_ORD: AtomicU64 = AtomicU64::new(1);
/// Verlauf des Online-Status (presence/d<Tag>.jsonl) so viele Tage behalten
const PRESENCE_KEEP_DAYS: i64 = 90;

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[derive(Clone, Serialize, Deserialize)]
struct StatusItem {
    id: String,
    /// Absender (Benutzerteil), dazu die andere Kennung (LID ↔ Telefonnummer), soweit bekannt
    ids: Vec<String>,
    name: String,
    at: i64,
    /// text | image | video
    kind: String,
    #[serde(default)]
    text: String,
    /// Dateiname unter /data/media, leer bei Text
    #[serde(default)]
    file: String,
}

/// Einmal-Medium (View-Once): Foto, Video oder Sprachnachricht, sofort entschlüsselt und dauerhaft behalten (data/viewonce/)
#[derive(Clone, Serialize, Deserialize)]
struct ViewOnceItem {
    /// WhatsApp-Nachrichten-ID
    id: String,
    /// Gegenüber (LID und Nummer): bei empfangenen der Absender, bei eigenen der Einzelchat; bei eigenen in Gruppen leer
    ids: Vec<String>,
    /// Chat ist eine Gruppe
    group: bool,
    /// von mir (am Handy geschickt)
    from_me: bool,
    name: String,
    at: i64,
    /// image | video | audio
    kind: String,
    #[serde(default)]
    text: String,
    /// Dateiname unter /data/viewonce
    file: String,
}

#[derive(Clone, Serialize)]
struct PresenceInfo {
    online: bool,
    /// Unix-Sekunden, wenn die Person es zeigt
    last_seen: Option<i64>,
    /// wann wir das erfahren haben
    at: i64,
}

#[derive(Clone, Serialize)]
struct TypingInfo {
    /// typing | audio
    state: String,
    /// wann WhatsApp es gemeldet hat (Unix-Sekunden)
    at: i64,
}

/// Zustellbestätigungen (Einzelchats): bis wann meine Nachrichten bei der Person angekommen sind. delivered.json im Datenordner,
/// damit ein Neustart nicht alles wieder auf „nur gesendet“ setzt.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Delivered {
    /// seit wann der Dienst mitzählt: ältere Nachrichten ohne Bestätigung sind „unbekannt“, nicht „nicht angekommen“
    since: i64,
    /// Kennung (LID und Nummer, Benutzerteil) → Zeitpunkt der neuesten Bestätigung (Unix-Sekunden). Alles, was ich davor
    /// geschickt habe, ist angekommen: WhatsApp stellt in Reihenfolge zu, die Bestätigung kommt erst, wenn das Handy online ist.
    items: HashMap<String, i64>,
}

#[derive(Default)]
struct Inner {
    /// start | qr | verbinde | verbunden | getrennt | abgemeldet | qr_abgelaufen
    state: String,
    qr: Option<(String, i64)>,
    me: String,
    since: i64,
    error: String,
    statuses: Vec<StatusItem>,
    viewonce: Vec<ViewOnceItem>,
    presence: HashMap<String, PresenceInfo>,
    /// wer gerade in einem Einzelchat schreibt/aufnimmt, unter LID und Nummer (Benutzerteil)
    typing: HashMap<String, TypingInfo>,
    /// Reihenfolge der zuletzt übernommenen Tipp-Meldung je Kennung: WhatsApp-Ereignisse laufen parallel, ein spätes
    /// „schreibt“ darf ein früheres „aufgehört“ (oder die Nachricht selbst) nicht überholen
    typing_ord: HashMap<String, u64>,
    /// gewünschte Abos (JIDs wie "1886…@lid" oder "4917…@s.whatsapp.net")
    watch: HashSet<String>,
    subscribed: HashSet<String>,
    client: Option<Arc<Client>>,
    logged_out: bool,
    delivered: Delivered,
    /// Wann jemand zuletzt in einem Einzelchat geschrieben oder eine Sprachnachricht aufgenommen hat (Kennung → Unix-Sekunden).
    /// Gespeichert in `typed.json`, damit IDA Chats Nachrichten auch bei abgeschalteter Lesebestätigung als gelesen erkennt.
    typed: HashMap<String, i64>,
}

struct App {
    inner: Mutex<Inner>,
    data: PathBuf,
    token: String,
    restart: Notify,
    /// zählt bei jeder Änderung an `typing` hoch und weckt wartende GET /typing
    typing_tx: watch::Sender<u64>,
}

type Shared = Arc<App>;

impl App {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn set_state(&self, s: &str) {
        let mut g = self.lock();
        if g.state != s {
            info!("Zustand: {s}");
            g.state = s.to_string();
            g.since = now();
        }
        if s != "qr" {
            g.qr = None;
        }
    }
    fn typing_changed(&self) {
        self.typing_tx.send_modify(|v| *v += 1);
    }
    /// „schreibt“/„nimmt auf“ (Some) oder aufgehört (None) für eine Person übernehmen, wenn nichts Neueres schon da ist
    fn set_typing(&self, ids: Vec<String>, state: Option<&str>, ord: u64) {
        let mut changed = false;
        let typed_snap = {
            let mut g = self.lock();
            let at = now();
            let mut typed_changed = false;
            for u in ids {
                if state.is_some() {
                    let e = g.typed.entry(u.clone()).or_insert(0);
                    if at > *e {
                        *e = at;
                        typed_changed = true;
                    }
                }
                if g.typing_ord.get(&u).is_some_and(|o| *o > ord) {
                    continue;
                }
                g.typing_ord.insert(u.clone(), ord);
                changed |= match state {
                    Some(s) => {
                        g.typing.insert(u, TypingInfo { state: s.into(), at });
                        true
                    }
                    None => g.typing.remove(&u).is_some(),
                };
            }
            typed_changed.then(|| g.typed.clone())
        };
        if let Some(snap) = typed_snap {
            if let Ok(b) = serde_json::to_vec(&snap) {
                let tmp = self.data.join("typed.json.tmp");
                if std::fs::write(&tmp, b).is_ok() {
                    let _ = std::fs::rename(tmp, self.data.join("typed.json"));
                }
            }
        }
        if changed {
            self.typing_changed();
        }
    }
    /// Bestätigung „angekommen“ (oder gelesen/abgespielt – das schließt angekommen ein) für eine Person übernehmen
    fn set_delivered(&self, ids: Vec<String>, at: i64) {
        let snap = {
            let mut g = self.lock();
            let mut changed = false;
            for u in ids {
                let e = g.delivered.items.entry(u).or_insert(0);
                if at > *e {
                    *e = at;
                    changed = true;
                }
            }
            if !changed {
                return;
            }
            g.delivered.clone()
        };
        if let Ok(b) = serde_json::to_vec(&snap) {
            let tmp = self.data.join("delivered.json.tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(tmp, self.data.join("delivered.json"));
            }
        }
    }
    /// Eine Zeile an den Verlauf des Online-Status hängen (presence/d<Unix-Tag>.jsonl). Zeilen: {"t","ids","on"} = Wechsel
    /// online/offline einer Person (alle Kennungen, LID und Nummer), {"t","down":true} = ab hier nicht mitverfolgt (Neustart,
    /// Verbindung weg), {"t","up":true} = wieder verbunden. IDA Chats rechnet daraus die Online-Zeiten (Grafik in der Kontaktinfo).
    fn presence_log(&self, line: serde_json::Value) {
        use std::io::Write;
        let t = line.get("t").and_then(|v| v.as_i64()).unwrap_or_else(now);
        let dir = self.data.join("presence");
        let _ = std::fs::create_dir_all(&dir);
        let res = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(format!("d{}.jsonl", t.div_euclid(86400))))
            .and_then(|mut f| writeln!(f, "{line}"));
        if let Err(e) = res {
            warn!("Online-Verlauf schreiben: {e}");
        }
    }
    /// alte Tage des Online-Verlaufs löschen
    fn prune_presence(&self) {
        let cut = now().div_euclid(86400) - PRESENCE_KEEP_DAYS;
        let Ok(rd) = std::fs::read_dir(self.data.join("presence")) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(day) = name.strip_prefix('d').and_then(|n| n.strip_suffix(".jsonl")).and_then(|n| n.parse::<i64>().ok())
                && day < cut
            {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    fn status_file(&self) -> PathBuf {
        self.data.join("status.json")
    }
    fn save_viewonce(&self) {
        let list = self.lock().viewonce.clone();
        if let Ok(b) = serde_json::to_vec(&list) {
            let tmp = self.data.join("viewonce.json.tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(tmp, self.data.join("viewonce.json"));
            }
        }
    }
    fn save_statuses(&self) {
        let list = self.lock().statuses.clone();
        if let Ok(b) = serde_json::to_vec(&list) {
            let tmp = self.data.join("status.json.tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(tmp, self.status_file());
            }
        }
    }
    /// abgelaufene Status (älter als 24 h) samt Datei entfernen
    fn prune(&self) {
        let cut = now() - STATUS_TTL_S;
        let gone: Vec<StatusItem> = {
            let mut g = self.lock();
            let (keep, gone): (Vec<_>, Vec<_>) = g.statuses.drain(..).partition(|s| s.at >= cut);
            g.statuses = keep;
            gone
        };
        if gone.is_empty() {
            return;
        }
        for s in &gone {
            if !s.file.is_empty() {
                let _ = std::fs::remove_file(self.data.join("media").join(&s.file));
            }
        }
        self.save_statuses();
    }
    fn remove_status(&self, id: &str) {
        let file = {
            let mut g = self.lock();
            let pos = g.statuses.iter().position(|s| s.id == id);
            pos.map(|p| g.statuses.remove(p).file)
        };
        if let Some(f) = file {
            if !f.is_empty() {
                let _ = std::fs::remove_file(self.data.join("media").join(f));
            }
            self.save_statuses();
        }
    }
}

// ---------------- WhatsApp ----------------

/// HistorySyncType INITIAL_STATUS_V3 (whatsapp.proto)
const SYNC_STATUS_V3: i32 = 1;

/// Von der History-Sync nur die aktuellen Status annehmen; Chatverläufe usw. gleich quittieren und verwerfen
struct OnlyStatusHistory;

impl HistorySyncAdmission for OnlyStatusHistory {
    fn decide(&self, m: &HistorySyncMetadata<'_>) -> HistorySyncDecision {
        let ok = m.sync_type == Some(SYNC_STATUS_V3);
        info!(
            "History-Sync Typ {:?} Teil {:?} ({:?} %): {}",
            m.sync_type,
            m.chunk_order,
            m.progress,
            if ok { "Status – angenommen" } else { "verworfen" }
        );
        if ok { HistorySyncDecision::Accept } else { HistorySyncDecision::RejectAndAcknowledge }
    }
}

async fn alt_ids(client: &Client, jid: &Jid) -> Vec<String> {
    let mut ids = vec![jid.user.to_string()];
    if let Ok(Some(e)) = client.get_lid_pn_entry(jid).await {
        for u in [e.lid.to_string(), e.phone_number.to_string()] {
            if !u.is_empty() && !ids.contains(&u) {
                ids.push(u);
            }
        }
    }
    ids
}

/// Ein Status (live über status@broadcast oder aus der Status-History-Sync nach dem Verbinden)
struct StatusIn<'a> {
    id: String,
    sender: Jid,
    sender_alt: Option<Jid>,
    at: i64,
    name: String,
    msg: &'a wa::Message,
}

async fn on_live_status(app: Shared, client: Arc<Client>, m: &InboundMessage) {
    let src = &m.info.source;
    if src.is_from_me {
        return;
    }
    let st = StatusIn {
        id: m.info.id.to_string(),
        sender: src.sender.clone(),
        sender_alt: src.sender_alt.clone(),
        at: m.info.timestamp.as_secs(),
        name: m.info.push_name.to_string(),
        msg: &m.message,
    };
    on_status(app, client, st).await;
}

/// Nur der Status-Teil der History-Sync (INITIAL_STATUS_V3): die Status, die schon vor dem Verbinden online waren
async fn on_status_history(app: Shared, client: Arc<Client>, hs: &wa::HistorySync) {
    let cut = now() - STATUS_TTL_S;
    let mut n = 0;
    // Zähler fürs Log: warum ein Status übersprungen wurde
    let (mut no_key, mut mine, mut no_msg, mut old, mut no_who, mut no_id) = (0, 0, 0, 0, 0, 0);
    for w in &hs.status_v3_messages {
        let Some(key) = w.key.as_option() else {
            no_key += 1;
            continue;
        };
        if key.from_me.unwrap_or(false) {
            mine += 1;
            continue;
        }
        let Some(msg) = w.message.as_option() else {
            no_msg += 1;
            continue;
        };
        let at = w.message_timestamp.unwrap_or(0) as i64;
        if at < cut {
            old += 1;
            continue;
        }
        let who = w.participant.clone().or_else(|| key.participant.clone()).unwrap_or_default();
        let Ok(sender) = who.parse::<Jid>() else {
            no_who += 1;
            continue;
        };
        let Some(id) = key.id.clone() else {
            no_id += 1;
            continue;
        };
        let st = StatusIn { id, sender, sender_alt: None, at, name: w.push_name.clone().unwrap_or_default(), msg };
        on_status(app.clone(), client.clone(), st).await;
        n += 1;
    }
    info!(
        "Status aus der History-Sync: {n} von {} (übersprungen: ohne Schlüssel {no_key}, eigene {mine}, ohne Inhalt {no_msg}, \
         älter als 24 h {old}, ohne Absender {no_who}, ohne ID {no_id})",
        hs.status_v3_messages.len()
    );
}

async fn on_status(app: Shared, client: Arc<Client>, st: StatusIn<'_>) {
    let base = st.msg.get_base_message();
    // Gelöscht: Status-Widerruf
    if let Some(p) = base.protocol_message.as_option() {
        if let Some(id) = p.key.as_option().and_then(|k| k.id.clone()) {
            info!("Status zurückgezogen");
            app.remove_status(&id);
        }
        return;
    }
    let id = st.id;
    if app.lock().statuses.iter().any(|s| s.id == id) {
        return;
    }
    let mut ids = alt_ids(&client, &st.sender).await;
    if let Some(alt) = &st.sender_alt {
        let u = alt.user.to_string();
        if !ids.contains(&u) {
            ids.push(u);
        }
    }
    let at = st.at;
    let (kind, ext, media): (&str, &str, Option<&dyn whatsapp_rust::wacore::download::Downloadable>) =
        if let Some(img) = base.image_message.as_option() {
            ("image", "jpg", Some(img))
        } else if let Some(vid) = base.video_message.as_option() {
            ("video", "mp4", Some(vid))
        } else if st.msg.text_content().is_some() {
            ("text", "", None)
        } else {
            return; // Musik, Umfragen u. Ä. lassen wir weg
        };
    let text = st.msg.get_caption().or_else(|| st.msg.text_content()).unwrap_or("").to_string();
    let mut file = String::new();
    if let Some(d) = media {
        match client.download(d, DownloadLimits::new(MEDIA_MAX as u64, MEDIA_MAX as u64)).await {
            Ok(bytes) => {
                let name: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).take(64).collect();
                let name = format!("{name}.{ext}");
                let path = app.data.join("media").join(&name);
                if let Err(e) = tokio::fs::write(&path, bytes).await {
                    warn!("Status-Datei speichern: {e}");
                    return;
                }
                file = name;
            }
            Err(e) => {
                warn!("Status-Download: {e}");
                return;
            }
        }
    }
    let item = StatusItem { id, ids, name: st.name, at, kind: kind.into(), text, file };
    info!("neuer Status ({kind})");
    app.lock().statuses.push(item);
    app.save_statuses();
}

/// Dateiendung und MIME-Typ der Einmal-Medien (Name: nur Buchstaben und Ziffern, dann ein Punkt, dann eine dieser Endungen)
fn vo_ext_ok(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.split_once('.')?;
    if stem.is_empty() || stem.len() > 64 || !stem.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    match ext {
        "jpg" => Some("image/jpeg"),
        "mp4" => Some("video/mp4"),
        "ogg" => Some("audio/ogg"),
        _ => None,
    }
}

/// Einmal-Foto/-Video/-Sprachnachricht: sofort laden und entschlüsseln, bevor es abläuft oder am Handy geöffnet wird.
/// Läuft in eigener Aufgabe, damit die Ereignisschleife nie am Download hängt.
async fn on_view_once(app: Shared, client: Arc<Client>, msg: Arc<wa::Message>, info: Arc<MessageInfo>) {
    let base = msg.get_base_message();
    let (kind, ext, media): (&str, &str, &dyn Downloadable) = if let Some(i) = base.image_message.as_option() {
        ("image", "jpg", i)
    } else if let Some(v) = base.video_message.as_option() {
        ("video", "mp4", v)
    } else if let Some(a) = base.audio_message.as_option() {
        ("audio", "ogg", a)
    } else {
        return;
    };
    let id = info.id.to_string();
    if app.lock().viewonce.iter().any(|v| v.id == id) {
        return;
    }
    // Das erste echte Einmal-Medium zeigt im Log, ob WhatsApp dem verknüpften Gerät Schlüssel und Pfad mitgibt
    info!(
        "Einmal-Medium ({kind}) von {}: Schlüssel {}, Pfad {}",
        info.push_name,
        if media.media_key().is_some() { "da" } else { "FEHLT" },
        if media.direct_path().is_some() { "da" } else { "FEHLT" }
    );
    let src = &info.source;
    let group = src.is_group;
    let ids = if group && src.is_from_me {
        vec![]
    } else if src.is_from_me {
        alt_ids(&client, &src.chat).await
    } else {
        let mut ids = alt_ids(&client, &src.sender).await;
        if let Some(alt) = &src.sender_alt {
            let u = alt.user.to_string();
            if !ids.contains(&u) {
                ids.push(u);
            }
        }
        ids
    };
    let bytes = match client.download(media, DownloadLimits::new(MEDIA_MAX as u64, MEDIA_MAX as u64)).await {
        Ok(b) => b,
        Err(e) => {
            warn!("Einmal-Medium laden: {e}");
            return;
        }
    };
    let stem: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).take(64).collect();
    if stem.is_empty() {
        return;
    }
    let file = format!("{stem}.{ext}");
    let dir = app.data.join("viewonce");
    let _ = tokio::fs::create_dir_all(&dir).await;
    if let Err(e) = tokio::fs::write(dir.join(&file), bytes).await {
        warn!("Einmal-Medium speichern: {e}");
        return;
    }
    let text = base.get_caption().unwrap_or("").to_string();
    let item = ViewOnceItem {
        id,
        ids,
        group,
        from_me: src.is_from_me,
        name: info.push_name.to_string(),
        at: info.timestamp.as_secs(),
        kind: kind.into(),
        text,
        file,
    };
    info!("Einmal-Medium gesichert ({kind})");
    app.lock().viewonce.push(item);
    app.save_viewonce();
}

async fn subscribe_missing(app: &Shared) {
    let (client, todo) = {
        let g = app.lock();
        let Some(c) = g.client.clone() else { return };
        if g.state != "verbunden" {
            return;
        }
        (c, g.watch.difference(&g.subscribed).cloned().collect::<Vec<_>>())
    };
    for j in todo {
        let Ok(jid) = j.parse::<Jid>() else {
            app.lock().watch.remove(&j);
            continue;
        };
        match client.presence().subscribe(jid).await {
            Ok(()) => {
                app.lock().subscribed.insert(j);
            }
            Err(e) => {
                warn!("Online-Status abonnieren: {e}");
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await; // nicht alle auf einmal
    }
}

async fn on_event(app: Shared, event: Arc<Event>, client: Arc<Client>) {
    match &*event {
        Event::PairingQrCode(qr) => {
            let mut g = app.lock();
            g.state = "qr".into();
            g.qr = Some((qr.code.clone(), now() + qr.timeout.as_secs() as i64));
        }
        Event::PairingQrCodesExhausted(_) => app.set_state("qr_abgelaufen"),
        Event::PairSuccess(_) => app.set_state("verbinde"),
        Event::Connected(_) => {
            app.set_state("verbunden");
            {
                let mut g = app.lock();
                g.me = client.pn().map(|j| j.user.to_string()).unwrap_or_default();
                g.subscribed.clear(); // nach jedem Verbinden neu abonnieren
                g.error.clear();
                // „online“ von vor der Trennung gilt nicht mehr (WhatsApp schickt es nach dem Abo neu); „zuletzt online“ bleibt aber wahr
                for p in g.presence.values_mut() {
                    p.online = false;
                }
            }
            app.presence_log(json!({"t": now(), "up": true}));
            // dauerhaft „online“: nur dann schickt WhatsApp den Online-Status der anderen
            if let Err(e) = client.presence().set_available().await {
                warn!("online setzen: {e}");
            }
            subscribe_missing(&app).await;
        }
        Event::Disconnected(_) => {
            if app.lock().state == "verbunden" {
                app.set_state("getrennt");
            }
            app.presence_log(json!({"t": now(), "down": true}));
            app.lock().typing.clear();
            app.typing_changed();
        }
        Event::LoggedOut(_) => {
            warn!("Von WhatsApp abgemeldet (Gerät am Handy entfernt?)");
            app.presence_log(json!({"t": now(), "down": true}));
            app.lock().logged_out = true;
            app.set_state("abgemeldet");
            app.restart.notify_one();
        }
        Event::TemporaryBan(b) => {
            app.lock().error = format!("vorübergehend gesperrt: {b:?}");
        }
        Event::Presence(p) => {
            let online = matches!(p.status, whatsapp_rust::wacore::types::presence::PresenceStatus::Available);
            let last_seen = p.last_seen.map(|t| t.as_secs());
            let info = PresenceInfo { online, last_seen, at: now() };
            let ids = alt_ids(&client, &p.from).await;
            let mut g = app.lock();
            // Verlauf: nur echte Wechsel (WhatsApp wiederholt „online“ gern)
            if ids.iter().all(|u| g.presence.get(u).map(|o| o.online) != Some(online)) {
                app.presence_log(json!({"t": info.at, "ids": ids, "on": online}));
            }
            for u in ids {
                let prev = g.presence.get(&u);
                let (keep_seen, was_online) = (prev.and_then(|o| o.last_seen), prev.is_some_and(|o| o.online));
                let mut i = info.clone();
                if i.last_seen.is_none() && !online {
                    // ohne Zeit von WhatsApp (zuletzt-online verborgen, oder Antwort aufs Abo nach dem Verbinden): „jetzt“ nur, wenn wir sie
                    // gerade online gesehen haben und sie jetzt geht – sonst hieß es nach jedem Neuverbinden fälschlich „zuletzt <Verbindungszeit>“
                    i.last_seen = if was_online { Some(now()) } else { keep_seen };
                }
                g.presence.insert(u, i);
            }
        }
        Event::ChatPresence(p) => {
            // nur Einzelchats: Beeper nennt bei WhatsApp-Gruppen keine Gruppen-JID, IDA Chats könnte sie keinem Chat zuordnen
            if p.source.is_group || p.source.is_from_me {
                return;
            }
            use whatsapp_rust::wacore::types::presence::ChatActivity;
            let state = match p.state {
                ChatActivity::Typing => Some("typing"),
                ChatActivity::RecordingAudio => Some("audio"),
                _ => None,
            };
            let ord = TYPING_ORD.fetch_add(1, Ordering::Relaxed); // vor dem await: Reihenfolge des Eintreffens
            let mut ids = alt_ids(&client, &p.source.sender).await;
            if let Some(alt) = &p.source.sender_alt {
                let u = alt.user.to_string();
                if !ids.contains(&u) {
                    ids.push(u);
                }
            }
            app.set_typing(ids, state, ord);
        }
        Event::Receipt(r) => {
            // Nur Einzelchats und nur Bestätigungen der anderen Person (nicht meiner eigenen Geräte). Kommt auch für Nachrichten,
            // die Beeper (ein anderes verknüpftes Gerät) geschickt hat – WhatsApp schickt Bestätigungen an alle meine Geräte.
            use whatsapp_rust::wacore::types::presence::ReceiptType;
            let src = &r.source;
            let chat = src.chat.to_string();
            if src.is_from_me || src.is_group || chat.ends_with("@g.us") || chat.ends_with("@broadcast") || chat.ends_with("@newsletter") {
                return;
            }
            if !matches!(r.r#type, ReceiptType::Delivered | ReceiptType::Read | ReceiptType::Played) {
                return;
            }
            let mut ids = alt_ids(&client, &src.chat).await;
            if let Some(alt) = &src.sender_alt {
                let u = alt.user.to_string();
                if !ids.contains(&u) {
                    ids.push(u);
                }
            }
            // nie in der Zukunft (falsche Uhr am Handy der anderen Person)
            app.set_delivered(ids, r.timestamp.as_secs().min(now()));
        }
        Event::HistorySync(h) if h.sync_type() == SYNC_STATUS_V3 => {
            if let Some(hs) = h.get() {
                on_status_history(app.clone(), client.clone(), hs).await;
            }
        }
        Event::Messages(_) => {
            for m in event.messages() {
                let src = &m.info.source;
                if src.chat.to_string() != "status@broadcast" && m.message.is_view_once() {
                    tokio::spawn(on_view_once(app.clone(), client.clone(), m.message.clone(), m.info.clone()));
                }
                if src.chat.to_string() == "status@broadcast" {
                    on_live_status(app.clone(), client.clone(), m).await;
                } else if !src.is_group && !src.is_from_me {
                    // Nachricht ist da: „schreibt …“ sofort weg, wie in WhatsApp (falls das „aufgehört“ ausbleibt)
                    let ord = TYPING_ORD.fetch_add(1, Ordering::Relaxed);
                    let mut ids = alt_ids(&client, &src.sender).await;
                    if let Some(alt) = &src.sender_alt {
                        ids.push(alt.user.to_string());
                    }
                    app.set_typing(ids, None, ord);
                }
            }
        }
        _ => {}
    }
}

fn db_path(data: &Path) -> PathBuf {
    data.join("whatsapp.db")
}

fn wipe_session(data: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db_path(data).display()));
    }
}

/// Läuft für immer: Sitzung aus whatsapp.db öffnen (oder QR anbieten), verbunden halten, nach Abmelden neu anfangen.
async fn wa_loop(app: Shared) {
    loop {
        if app.lock().logged_out {
            wipe_session(&app.data);
            let mut g = app.lock();
            g.logged_out = false;
            g.subscribed.clear();
        }
        app.set_state("start");
        let store = match SqliteStore::open(&db_path(&app.data).to_string_lossy()).await {
            Ok(s) => s,
            Err(e) => {
                app.lock().error = format!("Datenbank: {e}");
                warn!("Datenbank öffnen: {e}");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
        };
        let a = app.clone();
        // nur die Ereignisse, die wir brauchen. Von der History-Sync nur den Status-Teil (die Chats laufen über Beeper) – spart viel Speicher
        let kinds = [
            EventKind::PairingQrCode,
            EventKind::PairingQrCodesExhausted,
            EventKind::PairSuccess,
            EventKind::Connected,
            EventKind::Disconnected,
            EventKind::LoggedOut,
            EventKind::TemporaryBan,
            EventKind::Presence,
            EventKind::ChatPresence,
            EventKind::Messages,
            EventKind::Receipt,
            EventKind::HistorySync,
        ];
        let bot = Bot::builder().with_backend(store).with_history_sync_admission(OnlyStatusHistory).on_event_for(&kinds, move |ev, client| {
            let a = a.clone();
            async move { on_event(a, ev, client).await }
        });
        let bot = match bot.build().await {
            Ok(b) => b,
            Err(e) => {
                app.lock().error = format!("Start: {e}");
                warn!("Bot bauen: {e}");
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
        };
        app.lock().client = Some(bot.client());
        let mut handle = bot.spawn();
        let restart = tokio::select! {
            r = &mut handle => { warn!("WhatsApp-Verbindung beendet: {r:?}"); false }
            _ = app.restart.notified() => true,
        };
        if restart {
            let _ = handle.shutdown().await;
        }
        app.lock().client = None;
        if !restart && !app.lock().logged_out {
            app.set_state("getrennt");
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    }
}

// ---------------- HTTP ----------------

async fn auth(State(app): State<Shared>, req: Request, next: Next) -> Response {
    if app.token.is_empty() {
        return next.run(req).await;
    }
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|t| t.as_bytes() == app.token.as_bytes());
    if ok { next.run(req).await } else { StatusCode::UNAUTHORIZED.into_response() }
}

async fn status(State(app): State<Shared>) -> impl IntoResponse {
    let g = app.lock();
    let qr = g.qr.as_ref().filter(|(_, exp)| *exp > now());
    Json(json!({
        "state": g.state, "since": g.since, "me": g.me, "error": g.error,
        "qr": qr.map(|q| q.0.clone()), "qr_expires": qr.map(|q| q.1),
        "statuses": g.statuses.len(), "watching": g.watch.len(), "subscribed": g.subscribed.len(),
    }))
}

/// QR-Code als SVG (für die Anmeldung in IDA Chats → Einstellungen → WhatsApp); 404, wenn gerade keiner gilt
async fn qr_svg(State(app): State<Shared>) -> Response {
    let code = app.lock().qr.clone().filter(|(_, exp)| *exp > now()).map(|q| q.0);
    let Some(code) = code else { return StatusCode::NOT_FOUND.into_response() };
    match qrcode::QrCode::new(code.as_bytes()) {
        Ok(q) => {
            let svg = q
                .render::<qrcode::render::svg::Color>()
                .min_dimensions(264, 264)
                .quiet_zone(true)
                .dark_color(qrcode::render::svg::Color("#000000"))
                .light_color(qrcode::render::svg::Color("#ffffff"))
                .build();
            ([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "no-store")], svg).into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Neu koppeln: Sitzung verwerfen (falls noch eine da ist) und frischen QR-Code anbieten
async fn login(State(app): State<Shared>) -> impl IntoResponse {
    let st = app.lock().state.clone();
    if st == "verbunden" {
        return (StatusCode::CONFLICT, Json(json!({"error": "schon angemeldet"})));
    }
    app.restart.notify_one();
    (StatusCode::OK, Json(json!({"ok": true})))
}

async fn logout(State(app): State<Shared>) -> impl IntoResponse {
    let client = app.lock().client.clone();
    if let Some(c) = client {
        let _ = c.logout().await; // entfernt das Gerät auch am Handy
    }
    app.lock().logged_out = true;
    app.restart.notify_one();
    Json(json!({"ok": true}))
}

#[derive(Deserialize)]
struct WatchIn {
    jids: Vec<String>,
}

async fn put_watch(State(app): State<Shared>, Json(body): Json<WatchIn>) -> impl IntoResponse {
    {
        let mut g = app.lock();
        let new: HashSet<String> = body
            .jids
            .into_iter()
            .filter(|j| j.len() < 64 && (j.ends_with("@lid") || j.ends_with("@s.whatsapp.net")))
            .take(2000)
            .collect();
        g.subscribed.retain(|j| new.contains(j));
        g.watch = new;
    }
    let a = app.clone();
    tokio::spawn(async move { subscribe_missing(&a).await });
    Json(json!({"ok": true}))
}

async fn presence(State(app): State<Shared>) -> impl IntoResponse {
    let g = app.lock();
    Json(json!({ "items": g.presence.clone(), "delivered": { "since": g.delivered.since, "items": g.delivered.items.clone() }, "typed": g.typed.clone() }))
}

#[derive(Deserialize)]
struct HistQ {
    /// Kennungen (Benutzerteil von LID und Nummer), mit Komma getrennt
    ids: String,
    from: i64,
    to: i64,
}

/// Verlauf des Online-Status für eine Person: alle Zeilen aus presence/*.jsonl zwischen from und to (Unix-Sekunden) mit einer
/// ihrer Kennungen, dazu die Marken up/down (wann der Dienst mitverfolgt hat). `first` = ältester Tag mit Aufzeichnung.
async fn presence_history(State(app): State<Shared>, Query(q): Query<HistQ>) -> impl IntoResponse {
    let want: HashSet<String> = q.ids.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    if want.is_empty() || q.to < q.from || q.to - q.from > 100 * 86400 {
        return (StatusCode::BAD_REQUEST, "ids, from, to").into_response();
    }
    let dir = app.data.join("presence");
    let first = std::fs::read_dir(&dir)
        .ok()
        .and_then(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().to_string_lossy().strip_prefix('d')?.strip_suffix(".jsonl")?.parse::<i64>().ok())
                .min()
        })
        .map(|d| d * 86400);
    let mut items = Vec::new();
    for day in q.from.div_euclid(86400)..=q.to.div_euclid(86400) {
        let Ok(text) = std::fs::read_to_string(dir.join(format!("d{day}.jsonl"))) else { continue };
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let t = v.get("t").and_then(|x| x.as_i64()).unwrap_or(0);
            if t < q.from || t > q.to {
                continue;
            }
            let mine = v.get("ids").and_then(|x| x.as_array()).is_some_and(|a| a.iter().any(|u| u.as_str().is_some_and(|u| want.contains(u))));
            if mine {
                items.push(json!({"t": t, "on": v.get("on").and_then(|x| x.as_bool()).unwrap_or(false)}));
            } else if v.get("up").is_some() || v.get("down").is_some() {
                items.push(v);
            }
        }
    }
    Json(json!({"items": items, "first": first})).into_response()
}

#[derive(Deserialize)]
struct TypingQ {
    /// Stand, den der Aufrufer schon kennt: dann bis zu TYPING_WAIT_S auf eine Änderung warten
    wait: Option<u64>,
}

/// Wer gerade schreibt/aufnimmt ({Kennung: {state, at}}), mit Stand `seq`. Mit `?wait=<seq>` als Long-Poll: antwortet sofort,
/// sobald sich etwas ändert, sonst nach TYPING_WAIT_S – so kommt „schreibt …“ ohne Verzögerung in IDA Chats an.
async fn typing(State(app): State<Shared>, Query(q): Query<TypingQ>) -> impl IntoResponse {
    if let Some(known) = q.wait {
        let mut rx = app.typing_tx.subscribe();
        if *rx.borrow_and_update() == known {
            let _ = tokio::time::timeout(Duration::from_secs(TYPING_WAIT_S), rx.changed()).await;
        }
    }
    let seq = *app.typing_tx.borrow();
    let cut = now() - TYPING_TTL_S;
    let mut g = app.lock();
    g.typing.retain(|_, t| t.at >= cut);
    Json(json!({ "seq": seq, "ttl": TYPING_TTL_S, "items": g.typing.clone() }))
}

async fn list_statuses(State(app): State<Shared>) -> impl IntoResponse {
    app.prune();
    Json(json!({ "items": app.lock().statuses.clone() }))
}

async fn list_viewonce(State(app): State<Shared>) -> impl IntoResponse {
    Json(json!({ "items": app.lock().viewonce.clone() }))
}

async fn viewonce_media(State(app): State<Shared>, UrlPath(name): UrlPath<String>) -> Response {
    let Some(ct) = vo_ext_ok(&name) else { return StatusCode::NOT_FOUND.into_response() };
    match tokio::fs::read(app.data.join("viewonce").join(&name)).await {
        Ok(b) => ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "private, max-age=86400")], b).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn media(State(app): State<Shared>, UrlPath(name): UrlPath<String>) -> Response {
    let ok = name.len() < 80
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
        && (name.ends_with(".jpg") || name.ends_with(".mp4"));
    if !ok {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(app.data.join("media").join(&name)).await {
        Ok(b) => {
            let ct = if name.ends_with(".mp4") { "video/mp4" } else { "image/jpeg" };
            ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "private, max-age=86400")], b).into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `--healthcheck` (distroless hat keine Shell/kein curl): GET /health auf dem eigenen Port
fn healthcheck(port: u16) -> ! {
    use std::io::{Read, Write};
    let ok = (|| -> std::io::Result<bool> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port))?;
        s.set_read_timeout(Some(Duration::from_secs(4)))?;
        s.write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
        let mut buf = [0u8; 32];
        let n = s.read(&mut buf)?;
        Ok(buf[..n].windows(3).any(|w| w == b"200"))
    })()
    .unwrap_or(false);
    std::process::exit(if ok { 0 } else { 1 });
}

fn main() {
    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8000);
    if std::env::args().any(|a| a == "--healthcheck") {
        healthcheck(port);
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,whatsapp_rust=warn,wacore=warn"))
        .init();
    let data = PathBuf::from(std::env::var("DATA_DIR").unwrap_or_else(|_| "/data".into()));
    let _ = std::fs::create_dir_all(data.join("media"));
    let token = std::env::var("WA_TOKEN").unwrap_or_default();
    if token.is_empty() {
        warn!("WA_TOKEN ist leer – die API ist ohne Token offen (nur im internen Netz betreiben)");
    }
    let statuses: Vec<StatusItem> = std::fs::read(data.join("status.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let viewonce: Vec<ViewOnceItem> = std::fs::read(data.join("viewonce.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut delivered: Delivered = std::fs::read(data.join("delivered.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if delivered.since == 0 {
        delivered.since = now();
    }
    let typed: HashMap<String, i64> = std::fs::read(data.join("typed.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let app: Shared = Arc::new(App {
        inner: Mutex::new(Inner { state: "start".into(), statuses, viewonce, since: now(), delivered, typed, ..Default::default() }),
        data,
        token,
        restart: Notify::new(),
        typing_tx: watch::channel(0).0,
    });

    // Dienst (neu) gestartet: bis zum Verbinden ist nichts mitverfolgt
    app.presence_log(json!({"t": now(), "down": true}));
    app.prune_presence();

    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio");
    rt.block_on(async move {
        tokio::spawn(wa_loop(app.clone()));
        let a = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(600)).await;
                a.prune();
                a.prune_presence();
                // „online“ ab und zu bestätigen, falls WhatsApp es unterwegs verloren hat
                // nur EIN lock: std::sync::Mutex ist nicht reentrant (zweites lock() in derselben Zeile = Deadlock)
                let c = {
                    let g = a.lock();
                    if g.state == "verbunden" { g.client.clone() } else { None }
                };
                if let Some(c) = c {
                    let _ = c.presence().set_available().await;
                }
                subscribe_missing(&a).await;
            }
        });
        let api = Router::new()
            .route("/status", get(status))
            .route("/qr.svg", get(qr_svg))
            .route("/login", post(login))
            .route("/logout", post(logout))
            .route("/watch", put(put_watch))
            .route("/presence", get(presence))
            .route("/presence/history", get(presence_history))
            .route("/typing", get(typing))
            .route("/statuses", get(list_statuses))
            .route("/media/{name}", get(media))
            .route("/viewonce", get(list_viewonce))
            .route("/viewonce/{name}", get(viewonce_media))
            .layer(middleware::from_fn_with_state(app.clone(), auth));
        let app_end = app.clone();
        let router = Router::new().route("/health", get(|| async { "ok" })).merge(api).with_state(app);
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.expect("Port");
        info!("IDA WhatsApp hört auf Port {port}");
        let shutdown = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        #[cfg(unix)]
        let shutdown = async {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM");
            tokio::select! { _ = shutdown => {}, _ = term.recv() => {} }
        };
        let _ = axum::serve(listener, router).with_graceful_shutdown(shutdown).await;
        app_end.presence_log(json!({"t": now(), "down": true}));
        // sauber trennen, damit die Sitzung in whatsapp.db vollständig gespeichert ist (Update/Neustart ohne neuen QR-Code)
        let client = app_end.lock().client.clone();
        if let Some(c) = client {
            info!("beende WhatsApp-Verbindung …");
            let _ = tokio::time::timeout(Duration::from_secs(8), c.shutdown()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vo_namen() {
        assert_eq!(vo_ext_ok("3EB0ABC.jpg"), Some("image/jpeg"));
        assert_eq!(vo_ext_ok("A1.mp4"), Some("video/mp4"));
        assert_eq!(vo_ext_ok("A1.ogg"), Some("audio/ogg"));
        assert_eq!(vo_ext_ok("A1.exe"), None);
        assert_eq!(vo_ext_ok("../a.jpg"), None);
        assert_eq!(vo_ext_ok("a/b.jpg"), None);
        assert_eq!(vo_ext_ok(".jpg"), None);
        assert_eq!(vo_ext_ok("a.jpg.jpg"), None);
    }
}
