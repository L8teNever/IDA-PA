//! Merkzettel für Nachrichten (SQLite in DATA_DIR): Was der Dienst einmal gesehen hat, bleibt hier liegen. Löscht jemand eine
//! Nachricht später, zeigt die Seite trotzdem, was drinstand. Außerdem: was du "für mich" gelöscht hast, bleibt ausgeblendet.
//! Rust-Gegenstück zu store.py; Dateien (`files.rs`), Zusammenführungen (`merges.rs`) und Oberfläche (`ui.rs`) liegen daneben.
//! Alle Funktionen sind blockierend (SQLite): in Handlern über `spawn_blocking` aufrufen.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::clock::Clock;
use crate::db::Db;
use crate::util::{dumps, dumps_compact, get_truthy, head_chars, iso_to_ts, py_float, py_str, py_strip, squash_ws, str_or_empty, truthy};

mod files;
mod kv;
mod merges;
mod ui;

pub use files::MAX_SNAP_FILE;
pub use merges::{MergeChat, Meta, MetaPatch, ReplaceDead};
pub use ui::{ui_default, ui_norm, MAX_BG_IMAGE};

#[derive(Debug)]
pub enum StoreError {
    Db(rusqlite::Error),
    /// Eingabe, an der Python mit einer Ausnahme scheitern würde (z. B. `float("abc")`)
    Invalid(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Db(e) => write!(f, "Datenbank: {e}"),
            Self::Invalid(s) => write!(f, "Ungültig: {s}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// `?,?,?` für `IN (…)`
pub(crate) fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// Ein SQLite-Wert als JSON (wie Python die Spalte lesen und `json.dumps` ausgeben würde).
pub(crate) fn sql_to_json(v: Sql) -> Value {
    match v {
        Sql::Null => Value::Null,
        Sql::Integer(i) => json!(i),
        Sql::Real(f) => json!(f),
        Sql::Text(s) => Value::String(s),
        Sql::Blob(b) => Value::String(String::from_utf8_lossy(&b).into_owned()),
    }
}

/// `store.py` als Wert: Verbindung, Uhr und der Zustand, den Python in Modul-Variablen hält.
pub struct Store {
    pub db: Db,
    pub clock: Clock,
    /// `_files_indexed`: erst wenn `index_files` gelaufen ist, sucht `save_file` nach gleichen Dateien
    files_indexed: AtomicBool,
    /// `_reader`: eigene Verbindung nur zum Lesen für `dedupe_files`
    reader: Mutex<Option<Connection>>,
}

/// Was zu einer Nachrichten-ID gemerkt ist (`recall`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recalled {
    pub text: String,
    pub files: Value,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StickerInfo {
    pub id: String,
    pub ct: String,
    pub src: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Draft {
    pub t: String,
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgentSent {
    pub key: String,
    pub chat: String,
    pub id: String,
    pub by: String,
    pub sent: f64,
    pub text: String,
}

pub const MAX_TRANSCRIPT: usize = 20000;
pub const MAX_WORDS: usize = 5000;
pub const MAX_STICKER: usize = 2 * 1024 * 1024;
pub const MAX_DRAFT: usize = 8000;
pub const DRAFT_TOMB_DAYS: f64 = 30.0;
pub const MAX_NOTE: usize = 2000;
pub const MAX_BM_MSG: usize = 40000;
/// so weit darf Beepers Zeitstempel vom Senden abweichen (Senden über Netzwerke dauert manchmal)
pub const AGENT_MATCH_S: f64 = 600.0;
/// nie zugeordnete Einträge (Senden fehlgeschlagen) fliegen nach 2 Tagen raus
pub const AGENT_KEEP_S: f64 = 2.0 * 86400.0;

/// `store.tkey`: Schlüssel einer Sprachnachricht/Datei: ihre Adresse ohne die Verschlüsselungsangaben nach dem „?“ (die Datei bleibt dieselbe).
pub fn tkey(src: &str) -> String {
    let base = src.split('?').next().unwrap_or("");
    head_chars(base, 300).to_string()
}

/// `store._norm`
pub fn norm(t: &str) -> String {
    py_strip(&squash_ws(t)).to_string()
}

/// `store.sticker_id`: SHA-256, die ersten 32 Zeichen
pub fn sticker_id(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(data))[..32].to_string()
}

/// Python-Sicht `d[i]` auf ein JSON-Element (Liste: Index; Text: Zeichen); sonst `None` (TypeError/KeyError).
fn index_of(w: &Value, i: usize) -> Option<Value> {
    match w {
        Value::Array(a) => a.get(i).cloned(),
        Value::String(s) => s.chars().nth(i).map(|c| Value::String(c.to_string())),
        _ => None,
    }
}

/// `store.clean_words`: [[Start s, Ende s, "Wort"], …] prüfen und kürzen; alles andere fällt raus.
pub fn clean_words(words: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(list) = words.as_array() else { return out };
    for w in list.iter().take(MAX_WORDS) {
        let (Some(a), Some(b), Some(t)) = (index_of(w, 0), index_of(w, 1), index_of(w, 2)) else { continue };
        let (Some(a), Some(b)) = (py_float(&a), py_float(&b)) else { continue };
        let t = head_chars(py_strip(&py_str(&t)), 80).to_string();
        if !t.is_empty() && a >= 0.0 {
            out.push(json!([crate::util::round2(a), crate::util::round2(a.max(b)), t]));
        }
    }
    out
}

impl Store {
    pub fn new(db: Db, clock: Clock) -> Self {
        Self { db, clock, files_indexed: AtomicBool::new(false), reader: Mutex::new(None) }
    }

    /// Eine Datenbank im Arbeitsspeicher (Tests).
    pub fn memory() -> Self {
        Self::new(Db::memory().expect("Speicher-Datenbank"), Clock::new())
    }

    // ---------------- Nachrichten merken ----------------

    /// `remember`: Nachrichten merken; hat sich der Text einer gemerkten Nachricht geändert (Bearbeitung), wandert die alte Fassung in den Verlauf.
    pub fn remember(&self, chat: &str, items: &[Value]) -> StoreResult<()> {
        struct Row {
            id: String,
            at: String,
            text: String,
            files: String,
        }
        let rows: Vec<Row> = items
            .iter()
            .filter(|m| get_truthy(m, "id") && (get_truthy(m, "text") || get_truthy(m, "files")))
            .map(|m| {
                // Wort-Zeitpunkte nicht doppelt merken: die stehen schon in transcripts
                let files: Vec<Value> = match m.get("files") {
                    Some(Value::Array(a)) => a
                        .iter()
                        .map(|f| match f {
                            Value::Object(o) => Value::Object(o.iter().filter(|(k, _)| k.as_str() != "words").map(|(k, v)| (k.clone(), v.clone())).collect()),
                            other => other.clone(),
                        })
                        .collect(),
                    _ => vec![],
                };
                Row { id: py_str(&m["id"]), at: str_or_empty(m, "at"), text: str_or_empty(m, "text"), files: dumps(&files) }
            })
            .collect();
        if rows.is_empty() {
            return Ok(());
        }
        let mut g = self.db.lock();
        let tx = g.transaction()?;
        let mut old: HashMap<String, String> = HashMap::new();
        {
            let mut args: Vec<&str> = vec![chat];
            args.extend(rows.iter().map(|r| r.id.as_str()));
            let mut st = tx.prepare(&format!("SELECT id, text FROM msgs WHERE chat=? AND id IN ({})", placeholders(rows.len())))?;
            let it = st.query_map(params_from_iter(args), |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
            for x in it {
                let (i, t) = x?;
                old.insert(i, t.unwrap_or_default());
            }
        }
        for r in &rows {
            let Some(o) = old.get(&r.id).filter(|o| !o.is_empty()) else { continue };
            if !r.text.is_empty() && *o != r.text {
                let n: i64 = tx.query_row("SELECT COALESCE(MAX(n), 0) FROM edits WHERE chat=? AND id=?", params![chat, r.id], |x| x.get(0))?;
                let last: Option<Option<String>> =
                    tx.query_row("SELECT text FROM edits WHERE chat=? AND id=? AND n=?", params![chat, r.id, n], |x| x.get(0)).optional()?;
                if last.is_none_or(|l| l.as_deref() != Some(o.as_str())) {
                    tx.execute("INSERT INTO edits (chat, id, n, text) VALUES (?,?,?,?)", params![chat, r.id, n + 1, o])?;
                }
            }
        }
        {
            let mut st = tx.prepare(
                "INSERT INTO msgs (chat, id, at, text, files) VALUES (?,?,?,?,?) ON CONFLICT (chat, id) DO UPDATE SET text=excluded.text, files=excluded.files",
            )?;
            for r in &rows {
                st.execute(params![chat, r.id, r.at, r.text, r.files])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// `recall`: {Nachrichten-ID: {text, files, hidden}} für alles, was zu diesen IDs gemerkt ist.
    pub fn recall(&self, chat: &str, ids: &[String]) -> StoreResult<HashMap<String, Recalled>> {
        let mut out = HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let g = self.db.lock();
        let mut args: Vec<&str> = vec![chat];
        args.extend(ids.iter().map(String::as_str));
        let mut st = g.prepare(&format!("SELECT id, text, files, hidden FROM msgs WHERE chat=? AND id IN ({})", placeholders(ids.len())))?;
        let rows = st.query_map(params_from_iter(args), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<i64>>(3)?))
        })?;
        for x in rows {
            let (i, t, f, h) = x?;
            let raw = f.filter(|s| !s.is_empty()).unwrap_or_else(|| "[]".into());
            let files: Value = serde_json::from_str(&raw).map_err(|e| StoreError::Invalid(format!("msgs.files: {e}")))?;
            out.insert(i, Recalled { text: t.unwrap_or_default(), files, hidden: h.unwrap_or(0) != 0 });
        }
        Ok(out)
    }

    /// `history`: {Nachrichten-ID: [frühere Fassungen, älteste zuerst]} für bearbeitete Nachrichten.
    pub fn history(&self, chat: &str, ids: &[String]) -> StoreResult<HashMap<String, Vec<String>>> {
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let g = self.db.lock();
        let mut args: Vec<&str> = vec![chat];
        args.extend(ids.iter().map(String::as_str));
        let mut st = g.prepare(&format!("SELECT id, text FROM edits WHERE chat=? AND id IN ({}) ORDER BY id, n", placeholders(ids.len())))?;
        let rows = st.query_map(params_from_iter(args), |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
        for x in rows {
            let (i, t) = x?;
            out.entry(i).or_default().push(t.unwrap_or_default());
        }
        Ok(out)
    }

    /// `hide`: „für mich gelöscht“ – bleibt ausgeblendet, der Text wird vergessen.
    pub fn hide(&self, chat: &str, msg_id: &str) -> StoreResult<()> {
        let g = self.db.lock();
        g.execute(
            "INSERT INTO msgs (chat, id, at, text, files, hidden) VALUES (?,?,'','','[]',1) ON CONFLICT (chat, id) DO UPDATE SET hidden=1, text='', files='[]'",
            params![chat, msg_id],
        )?;
        Ok(())
    }

    // ---------------- Sprachnachrichten als Text ----------------

    /// `transcripts`: {Schlüssel: Text} für alles, was zu diesen Sprachnachrichten schon gespeichert ist.
    /// Ein leerer Text heißt: umgewandelt, aber nichts erkannt.
    pub fn transcripts(&self, srcs: &[String]) -> StoreResult<HashMap<String, String>> {
        let keys = unique_keys(srcs);
        let mut out = HashMap::new();
        let g = self.db.lock();
        for part in keys.chunks(400) {
            let mut st = g.prepare(&format!("SELECT src, text FROM transcripts WHERE src IN ({})", placeholders(part.len())))?;
            let rows = st.query_map(params_from_iter(part.iter()), |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
            for x in rows {
                let (k, t) = x?;
                out.insert(k, t.unwrap_or_default());
            }
        }
        Ok(out)
    }

    /// `save_transcript`: Text sichern (mit den Wort-Zeitpunkten, wenn es welche gibt). Ein vorhandener Text bleibt; nur ein leerer
    /// wird ersetzt (z. B. wenn Beeper den Text später nachliefert). `force` (neu umwandeln): der neue Text ersetzt immer – Text und
    /// Wörter immer zusammen, damit sie zueinander passen.
    pub fn save_transcript(&self, src: &str, text: &str, engine: &str, lang: &str, force: bool, words: Option<&Value>) -> StoreResult<()> {
        let w = words.map(clean_words).unwrap_or_default();
        let words_json = if w.is_empty() { String::new() } else { dumps_compact(&w) };
        let sql = format!(
            "INSERT INTO transcripts (src, text, engine, lang, at, words) VALUES (?,?,?,?,?,?) ON CONFLICT (src) DO UPDATE SET \
text=excluded.text, engine=excluded.engine, lang=excluded.lang, at=excluded.at, words=excluded.words{}",
            if force { "" } else { " WHERE transcripts.text = ''" }
        );
        let t = head_chars(py_strip(text), MAX_TRANSCRIPT).to_string();
        let g = self.db.lock();
        g.execute(&sql, params![tkey(src), t, engine, lang, self.clock.now(), words_json])?;
        Ok(())
    }

    /// `transcript_words`: {Schlüssel: Wörter mit Zeitpunkten} – nur für Sprachnachrichten, zu denen es welche gibt.
    pub fn transcript_words(&self, srcs: &[String]) -> StoreResult<HashMap<String, Value>> {
        let keys = unique_keys(srcs);
        let mut out = HashMap::new();
        let g = self.db.lock();
        for part in keys.chunks(400) {
            let mut st = g.prepare(&format!("SELECT src, words FROM transcripts WHERE words != '' AND src IN ({})", placeholders(part.len())))?;
            let rows = st.query_map(params_from_iter(part.iter()), |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
            for x in rows {
                let (k, w) = x?;
                if let Ok(v) = serde_json::from_str::<Value>(&w.unwrap_or_default()) {
                    out.insert(k, v);
                }
            }
        }
        Ok(out)
    }

    pub fn count_transcripts(&self) -> StoreResult<i64> {
        Ok(self.db.lock().query_row("SELECT COUNT(*) FROM transcripts", [], |r| r.get(0))?)
    }

    /// `sync_transcripts`: Sprachnachrichten in geladenen Nachrichten: den gespeicherten Text einsetzen. Bringt Beeper selbst einen mit
    /// und er ist noch nicht gesichert, wird er jetzt gesichert – Beeper schaltet die Umwandlung bald ab, danach wäre er sonst weg.
    pub fn sync_transcripts(&self, items: &mut [Value]) -> StoreResult<()> {
        let is_audio = |f: &Value| f.get("kind").and_then(Value::as_str) == Some("audio") && get_truthy(f, "src");
        let mut srcs: Vec<String> = vec![];
        for m in items.iter() {
            if let Some(Value::Array(fs)) = m.get("files") {
                srcs.extend(fs.iter().filter(|f| is_audio(f)).map(|f| py_str(&f["src"])));
            }
        }
        if srcs.is_empty() {
            return Ok(());
        }
        let got = self.transcripts(&srcs)?;
        let words = self.transcript_words(&srcs)?;
        for m in items.iter_mut() {
            let Some(Value::Array(fs)) = m.get_mut("files") else { continue };
            for f in fs.iter_mut().filter(|f| is_audio(f)) {
                let src = py_str(&f["src"]);
                let k = tkey(&src);
                match got.get(&k).filter(|s| !s.is_empty()) {
                    Some(saved) => {
                        f["transcript"] = Value::String(saved.clone());
                        if let Some(w) = words.get(&k).filter(|w| truthy(w)) {
                            f["words"] = w.clone(); // die Seite hebt damit beim Abspielen das gesprochene Wort hervor
                        }
                    }
                    None if get_truthy(f, "transcript") => {
                        let tr = py_str(&f["transcript"]);
                        self.save_transcript(&src, &tr, "beeper", "", false, None)?;
                    }
                    None => {}
                }
            }
        }
        Ok(())
    }

    // ---------------- Sticker-Favoriten ----------------

    /// `stickers`: alle Favoriten, zuletzt hinzugefügte zuerst (ohne die Datei).
    pub fn stickers(&self) -> StoreResult<Vec<StickerInfo>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT id, ct, src FROM stickers ORDER BY at DESC")?;
        let rows = st.query_map([], |r| Ok(StickerInfo { id: r.get(0)?, ct: r.get(1)?, src: r.get::<_, Option<String>>(2)?.unwrap_or_default() }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn sticker(&self, sid: &str) -> StoreResult<Option<(Vec<u8>, String)>> {
        Ok(self.db.lock().query_row("SELECT data, ct FROM stickers WHERE id=?", [sid], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))).optional()?)
    }

    pub fn has_sticker(&self, sid: &str) -> StoreResult<bool> {
        Ok(self.db.lock().query_row("SELECT 1 FROM stickers WHERE id=?", [sid], |_| Ok(())).optional()?.is_some())
    }

    pub fn add_sticker(&self, data: &[u8], ct: &str, src: &str) -> StoreResult<String> {
        let sid = sticker_id(data);
        let g = self.db.lock();
        g.execute(
            "INSERT INTO stickers (id, data, ct, src, at) VALUES (?,?,?,?,?) ON CONFLICT (id) DO UPDATE SET at=excluded.at",
            params![sid, data, ct, src, self.clock.now()],
        )?;
        Ok(sid)
    }

    pub fn del_sticker(&self, sid: &str) -> StoreResult<()> {
        self.db.lock().execute("DELETE FROM stickers WHERE id=?", [sid])?;
        Ok(())
    }

    // ---------------- Eigene Namen pro Chat (nur in IDA Chats; Beeper bleibt unberührt) ----------------

    pub fn chat_names(&self) -> StoreResult<HashMap<String, String>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT chat, name FROM chat_names")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?;
        let mut out = HashMap::new();
        for x in rows {
            let (c, n) = x?;
            if !n.is_empty() {
                out.insert(c, n);
            }
        }
        Ok(out)
    }

    pub fn chat_name(&self, chat: &str) -> StoreResult<String> {
        let r: Option<Option<String>> = self.db.lock().query_row("SELECT name FROM chat_names WHERE chat=?", [chat], |r| r.get(0)).optional()?;
        Ok(r.flatten().unwrap_or_default())
    }

    /// `set_chat_name`: leerer Name löscht den eigenen Namen. Gibt den gespeicherten Namen zurück.
    pub fn set_chat_name(&self, chat: &str, name: &str) -> StoreResult<String> {
        let val = head_chars(py_strip(&squash_ws(name)), 100).to_string();
        let g = self.db.lock();
        if val.is_empty() {
            g.execute("DELETE FROM chat_names WHERE chat=?", [chat])?;
        } else {
            g.execute("INSERT OR REPLACE INTO chat_names (chat, name) VALUES (?, ?)", params![chat, val])?;
        }
        Ok(val)
    }

    // ---------------- Eigene Profilbilder pro Chat ----------------

    /// `chat_avatars`: Chat → Version (für die Bild-Adresse, damit ein neues Bild sofort statt aus dem Cache kommt).
    pub fn chat_avatars(&self) -> StoreResult<HashMap<String, i64>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT chat, v FROM chat_avatars")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn chat_avatar(&self, chat: &str) -> StoreResult<Option<(Vec<u8>, String)>> {
        Ok(self
            .db
            .lock()
            .query_row("SELECT data, mime FROM chat_avatars WHERE chat=?", [chat], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?)))
            .optional()?)
    }

    /// `set_chat_avatar`: `data` leer/None löscht das eigene Bild.
    pub fn set_chat_avatar(&self, chat: &str, data: Option<&[u8]>, mime: &str) -> StoreResult<()> {
        let g = self.db.lock();
        match data.filter(|d| !d.is_empty()) {
            Some(d) => {
                g.execute("INSERT OR REPLACE INTO chat_avatars (chat, mime, data, v) VALUES (?,?,?,?)", params![chat, mime, d, self.clock.now() as i64])?
            }
            None => g.execute("DELETE FROM chat_avatars WHERE chat=?", [chat])?,
        };
        Ok(())
    }

    // ---------------- Entwürfe ----------------
    // Was im Eingabefeld steht und noch nicht gesendet ist. Ein leerer Text bleibt kurz als „gelöscht“ stehen, damit ein anderes
    // Gerät seinen älteren Entwurf nicht wieder hochlädt. Neuer Zeitstempel gewinnt.

    fn all_drafts(c: &Connection) -> StoreResult<BTreeMap<String, Draft>> {
        let mut st = c.prepare("SELECT chat, text, at FROM drafts")?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, Draft { t: r.get::<_, Option<String>>(1)?.unwrap_or_default(), at: r.get::<_, Option<f64>>(2)?.unwrap_or(0.0) }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `drafts`: {Chat: {t, at}} – auch gelöschte (t leer), damit Geräte ihren alten Stand verwerfen.
    pub fn drafts(&self) -> StoreResult<BTreeMap<String, Draft>> {
        Self::all_drafts(&self.db.lock())
    }

    /// `save_drafts`: nur übernehmen, was neuer ist als der gespeicherte Stand. Gibt den Stand danach zurück.
    pub fn save_drafts(&self, items: &Map<String, Value>) -> StoreResult<BTreeMap<String, Draft>> {
        let mut rows: Vec<(String, String, f64)> = vec![];
        for (c, v) in items {
            if c.is_empty() {
                continue;
            }
            if !v.is_object() {
                return Err(StoreError::Invalid("Entwurf ist kein Objekt".into()));
            }
            let at = match v.get("at") {
                Some(a) if truthy(a) => py_float(a).ok_or_else(|| StoreError::Invalid(format!("at: {a}")))?,
                _ => 0.0,
            };
            rows.push((head_chars(c, 300).to_string(), head_chars(&str_or_empty(v, "t"), MAX_DRAFT).to_string(), at));
        }
        let mut g = self.db.lock();
        let tx = g.transaction()?;
        {
            let mut st = tx.prepare(
                "INSERT INTO drafts (chat, text, at) VALUES (?,?,?) ON CONFLICT (chat) DO UPDATE SET text=excluded.text, at=excluded.at WHERE excluded.at > drafts.at",
            )?;
            for r in &rows {
                st.execute(params![r.0, r.1, r.2])?;
            }
        }
        tx.execute("DELETE FROM drafts WHERE text='' AND at < ?", [(self.clock.now() - DRAFT_TOMB_DAYS * 86400.0) * 1000.0])?;
        let out = Self::all_drafts(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    // ---------------- Gemerkte Nachrichten (Lesezeichen) ----------------
    // Pro Nachricht (echter Chat + echte ID) eine Kopie der Nachricht und eine eigene Notiz, über die die Suche die Nachricht auch findet.

    fn bm_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
        let chat: Sql = r.get(0)?;
        let id: Sql = r.get(1)?;
        let at: Sql = r.get(2)?;
        let saved: Sql = r.get(3)?;
        let note: Sql = r.get(4)?;
        let msg: Option<String> = r.get(5)?;
        let m = msg.filter(|s| !s.is_empty()).unwrap_or_else(|| "{}".into());
        let m = match serde_json::from_str::<Value>(&m) {
            Ok(v) if v.is_object() => v,
            _ => json!({}),
        };
        let note = match note {
            Sql::Text(s) if !s.is_empty() => Value::String(s),
            _ => Value::String(String::new()),
        };
        Ok(json!({"chat": sql_to_json(chat), "id": sql_to_json(id), "at": sql_to_json(at), "saved": sql_to_json(saved), "note": note, "msg": m}))
    }

    /// `bookmarks`: gemerkte Nachrichten, neueste Nachricht zuerst; `chats`: nur diese Chats. `full=false`: ohne Nachrichtenkopie.
    pub fn bookmarks(&self, chats: Option<&[String]>, full: bool) -> StoreResult<Vec<Value>> {
        let mut q = format!("SELECT chat, id, at, saved, note, {} FROM bookmarks", if full { "msg" } else { "'{}'" });
        let mut args: Vec<&str> = vec![];
        if let Some(cs) = chats {
            if cs.is_empty() {
                return Ok(vec![]);
            }
            q += &format!(" WHERE chat IN ({})", placeholders(cs.len()));
            args = cs.iter().map(String::as_str).collect();
        }
        let g = self.db.lock();
        let mut st = g.prepare(&format!("{q} ORDER BY at DESC, saved DESC"))?;
        let rows = st.query_map(params_from_iter(args), Self::bm_row)?;
        let mut out: Vec<Value> = rows.collect::<Result<_, _>>()?;
        if !full {
            for x in &mut out {
                if let Some(o) = x.as_object_mut() {
                    o.shift_remove("msg");
                }
            }
        }
        Ok(out)
    }

    /// `save_bookmark`: merken oder Notiz ändern. `msg=None` lässt die gespeicherte Kopie, `note=None` die Notiz stehen.
    pub fn save_bookmark(&self, chat: &str, mid: &str, msg: Option<&Value>, note: Option<&str>) -> StoreResult<Value> {
        let msg = msg.filter(|m| m.is_object());
        let mut raw: Option<String> = msg.map(dumps);
        if let (Some(r), Some(msg)) = (raw.as_ref(), msg) {
            if r.chars().count() > MAX_BM_MSG {
                // z. B. sehr langer Text: Kopie kürzen statt ablehnen
                let mut m = msg.clone();
                let text = head_chars(&str_or_empty(&m, "text"), 8000).to_string();
                if let Some(o) = m.as_object_mut() {
                    o.insert("text".into(), Value::String(text.clone()));
                    o.shift_remove("links");
                }
                let cut = head_chars(&dumps(&m), MAX_BM_MSG).to_string();
                raw = Some(if serde_json::from_str::<Value>(&cut).is_ok() {
                    cut
                } else {
                    let at = match m.get("at") {
                        Some(a) if truthy(a) => a.clone(),
                        _ => Value::String(String::new()),
                    };
                    dumps(&json!({"id": mid, "text": head_chars(&text, 4000), "at": at}))
                });
            }
        }
        let at: Option<String> = msg.map(|m| head_chars(&str_or_empty(m, "at"), 40).to_string());
        let note_v: Option<String> = note.map(|n| head_chars(py_strip(n), MAX_NOTE).to_string());
        let g = self.db.lock();
        g.execute(
            "INSERT INTO bookmarks (chat, id, at, saved, note, msg) VALUES (?,?,?,?,?,?) ON CONFLICT (chat, id) DO UPDATE SET \
at = COALESCE(?, bookmarks.at), note = COALESCE(?, bookmarks.note), msg = COALESCE(?, bookmarks.msg)",
            params![
                chat,
                mid,
                at.clone().unwrap_or_default(),
                self.clock.now() * 1000.0,
                note_v.clone().unwrap_or_default(),
                raw.clone().unwrap_or_else(|| "{}".into()),
                at,
                note_v,
                raw
            ],
        )?;
        Ok(g.query_row("SELECT chat, id, at, saved, note, msg FROM bookmarks WHERE chat=? AND id=?", params![chat, mid], Self::bm_row)?)
    }

    pub fn del_bookmark(&self, chat: &str, mid: &str) -> StoreResult<()> {
        self.db.lock().execute("DELETE FROM bookmarks WHERE chat=? AND id=?", params![chat, mid])?;
        Ok(())
    }

    // ---------------- Von Agenten gesendet (Routinen, Ida): beim Empfänger ganz normal, in der App als „Gesendet von …“ ----------------

    /// `note_agent_send`: merkt sich vor dem Senden: in diesem Chat schickt gleich der Agent `by` diesen Text. Gibt einen internen
    /// Schlüssel der Sendung zurück (`s…`, nur zum Binden, nicht nach außen). Beeper liefert beim Senden keine endgültige ID:
    /// `api.send` bindet die Sendung gleich danach an die echte Nachricht (`bind_agent_sent`), `mark_agent_sent` ordnet beim Laden
    /// über Text und Zeit zu, falls das nicht geklappt hat.
    pub fn note_agent_send(&self, chat: &str, text: &str, by: &str, src: &str) -> StoreResult<String> {
        use rand::RngCore;
        let mut b = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut b);
        let key = format!("s{}", hex::encode(b));
        let now = self.clock.now();
        let g = self.db.lock();
        g.execute("DELETE FROM agent_sent WHERE id='' AND sent < ?", [now - AGENT_KEEP_S])?;
        g.execute(
            "INSERT INTO agent_sent (chat, text, sent, by, key, src) VALUES (?,?,?,?,?,?)",
            params![chat, norm(text), now, head_chars(py_strip(by), 60), key, head_chars(src, 80)],
        )?;
        Ok(key)
    }

    /// `bind_agent_sent`: Sendung `key` gehört zur Beeper-Nachricht `mid`. Nur einmal und nur, wenn die Nachricht noch keiner anderen Sendung gehört.
    pub fn bind_agent_sent(&self, key: &str, mid: &str) -> StoreResult<bool> {
        if key.is_empty() || mid.is_empty() {
            return Ok(false);
        }
        let g = self.db.lock();
        let row: Option<(Option<String>, Option<String>)> =
            g.query_row("SELECT chat, id FROM agent_sent WHERE key=?", [key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((chat, id)) = row else { return Ok(false) };
        let id = id.unwrap_or_default();
        if !id.is_empty() {
            return Ok(id == mid);
        }
        if g.query_row("SELECT 1 FROM agent_sent WHERE chat=? AND id=?", params![chat, mid], |_| Ok(())).optional()?.is_some() {
            return Ok(false);
        }
        g.execute("UPDATE agent_sent SET id=? WHERE key=?", params![mid, key])?;
        Ok(true)
    }

    /// `agent_sent`: eine Sendung über ihre eigene ID: Chat, echte Nachrichten-ID (leer, solange noch nicht zugeordnet), Agent, Zeit.
    pub fn agent_sent(&self, key: &str) -> StoreResult<Option<AgentSent>> {
        let r = self
            .db
            .lock()
            .query_row("SELECT chat, id, by, sent, text FROM agent_sent WHERE key=?", [key], |r| {
                Ok(AgentSent {
                    key: key.to_string(),
                    chat: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    id: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    by: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    sent: r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    text: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                })
            })
            .optional()?;
        Ok(r)
    }

    /// `agent_bound`: Nachrichten-IDs in diesem Chat, die schon einer Sendung gehören.
    pub fn agent_bound(&self, chat: &str) -> StoreResult<HashSet<String>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT id FROM agent_sent WHERE chat=? AND id!=''")?;
        let rows = st.query_map([chat], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `mark_agent_sent`: eigene Nachrichten, die ein Agent geschickt hat, bekommen „by“ (Name des Agenten). Einmal zugeordnet, gilt die echte ID.
    pub fn mark_agent_sent(&self, chat: &str, items: &mut [Value]) -> StoreResult<()> {
        if chat.is_empty() || !items.iter().any(|m| get_truthy(m, "mine")) {
            return Ok(());
        }
        struct Open {
            n: i64,
            text: String,
            sent: f64,
            by: String,
            src: String,
        }
        let rows: Vec<(i64, String, f64, String, String, String)> = {
            let g = self.db.lock();
            let mut st = g.prepare("SELECT n, text, sent, by, id, src FROM agent_sent WHERE chat=?")?;
            let it = st.query_map([chat], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                ))
            })?;
            it.collect::<Result<_, _>>()?
        };
        if rows.is_empty() {
            return Ok(());
        }
        let mut by_id: HashMap<String, (String, String)> = rows.iter().filter(|r| !r.4.is_empty()).map(|r| (r.4.clone(), (r.3.clone(), r.5.clone()))).collect();
        let mut open: Vec<Open> =
            rows.iter().filter(|r| r.4.is_empty()).map(|r| Open { n: r.0, text: r.1.clone(), sent: r.2, by: r.3.clone(), src: r.5.clone() }).collect();
        let mut done: Vec<(String, i64)> = vec![];
        for m in items.iter_mut() {
            if !get_truthy(m, "mine") || !get_truthy(m, "id") {
                continue;
            }
            let mid = py_str(&m["id"]);
            if let Some((by, src)) = by_id.get(&mid) {
                m["by"] = Value::String(by.clone());
                if !src.is_empty() {
                    m["by_src"] = Value::String(src.clone()); // Herkunft: die Seite bietet „Zur Routine“ / „Zur Aufgabe“ / „Zum Chat“ an
                }
                continue;
            }
            let t = norm(&str_or_empty(m, "text"));
            let Some(at) = iso_to_ts(&str_or_empty(m, "at")) else { continue };
            if t.is_empty() {
                continue;
            }
            // min(…, key=abs(at - sent)): der erste mit dem kleinsten Abstand
            let mut hit: Option<usize> = None;
            for (i, r) in open.iter().enumerate() {
                if r.text == t && (at - r.sent).abs() <= AGENT_MATCH_S && hit.is_none_or(|h| (at - r.sent).abs() < (at - open[h].sent).abs()) {
                    hit = Some(i);
                }
            }
            if let Some(h) = hit {
                let r = open.remove(h);
                m["by"] = Value::String(r.by.clone());
                if !r.src.is_empty() {
                    m["by_src"] = Value::String(r.src.clone());
                }
                by_id.insert(mid.clone(), (r.by, r.src));
                done.push((mid, r.n));
            }
        }
        if !done.is_empty() {
            let mut g = self.db.lock();
            let tx = g.transaction()?;
            for (mid, n) in done {
                tx.execute("UPDATE agent_sent SET id=? WHERE n=?", params![mid, n])?;
            }
            tx.commit()?;
        }
        Ok(())
    }

    // ---------------- Gelöschte Chats (keep.py): in der App ausgeblendet, bis etwas Neueres kommt ----------------

    pub fn hide_chat(&self, chat: &str, at: &str) -> StoreResult<()> {
        self.db.lock().execute("INSERT OR REPLACE INTO hidden_chats (chat, at, saved) VALUES (?,?,?)", params![chat, at, self.clock.now()])?;
        Ok(())
    }

    /// `drop_hidden`: Chats ohne Gelöschte. Kommt nach dem Löschen eine neue Nachricht (`at` neuer), ist der Chat wieder da und der Eintrag weg.
    pub fn drop_hidden(&self, items: Vec<Value>) -> StoreResult<Vec<Value>> {
        let hid: HashMap<String, Option<String>> = {
            let g = self.db.lock();
            let mut st = g.prepare("SELECT chat, at FROM hidden_chats")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        if hid.is_empty() {
            return Ok(items);
        }
        let (mut out, mut back) = (vec![], vec![]);
        for c in items {
            let mut ids: Vec<Option<String>> = vec![c.get("id").and_then(Value::as_str).map(String::from)];
            if let Some(Value::Array(ms)) = c.get("merged") {
                ids.extend(ms.iter().map(|m| m.get("id").and_then(Value::as_str).map(String::from)));
            }
            let in_hid = |i: &Option<String>| i.as_ref().is_some_and(|i| hid.contains_key(i));
            // next((hid[i] for i in ids if i in hid), None): ein NULL-Eintrag zählt wie „nicht ausgeblendet“
            let cut: Option<&String> = ids.iter().find(|i| in_hid(i)).and_then(|i| hid.get(i.as_ref()?)).and_then(|v| v.as_ref());
            match cut {
                None => out.push(c),
                Some(cut) if !cut.is_empty() && str_or_empty(&c, "at").as_str() > cut.as_str() => {
                    back.extend(ids.iter().filter(|i| in_hid(i)).flatten().cloned());
                    out.push(c);
                }
                Some(_) => {}
            }
        }
        if !back.is_empty() {
            let mut g = self.db.lock();
            let tx = g.transaction()?;
            for i in back {
                tx.execute("DELETE FROM hidden_chats WHERE chat=?", [i])?;
            }
            tx.commit()?;
        }
        Ok(out)
    }
}

/// `list({tkey(s) for s in srcs if s})` ohne doppelte Schlüssel (Reihenfolge des ersten Auftretens).
fn unique_keys(srcs: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    srcs.iter().filter(|s| !s.is_empty()).map(|s| tkey(s)).filter(|k| seen.insert(k.clone())).collect()
}
