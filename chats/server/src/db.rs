//! SQLite-Datei `chats.db` in DATA_DIR: eine Verbindung pro Prozess hinter einem Schloss (wie `store._db` + `store._lock`).
//! Hier liegen auch alle `CREATE TABLE`/`ALTER TABLE`-Nachrüstungen aller Module (store, org, push, keep, schedule, igstories,
//! whatsapp, stats) – Python legt sie erst beim ersten Gebrauch an, Rust gleich beim Öffnen. Wortlaut und Spaltenreihenfolge
//! sind aus Python übernommen, damit ein Wechsel Python → Rust → Python nichts verändert. Es werden bewusst KEINE PRAGMAs
//! gesetzt (Python setzt auch keine: Journal-Modus bleibt, wie er ist; kein WAL).
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension};

/// Die geteilte Verbindung.
#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    /// `data_dir/chats.db` – auch dann gemerkt, wenn wir auf den Arbeitsspeicher ausgewichen sind (wie Python bei `_read_conn`)
    path: PathBuf,
    in_memory: bool,
}

/// Version der Statistik-Daten (`stats.STATS_SCHEMA_V`): erhöhen = alle Statistik-Daten einmal neu aufbauen.
pub const STATS_SCHEMA_V: &str = "3";

impl Db {
    /// `store.db()`: Ordner anlegen, `chats.db` öffnen, Tabellen anlegen. Geht das nicht (kein Volume), läuft der Dienst weiter
    /// und merkt sich nur bis zum Neustart (`:memory:`).
    pub fn open(data_dir: &Path) -> Result<Self, rusqlite::Error> {
        let path = data_dir.join("chats.db");
        let opened = std::fs::create_dir_all(data_dir).map_err(|e| e.to_string()).and_then(|()| Connection::open(&path).map_err(|e| e.to_string()));
        let (conn, in_memory) = match opened {
            Ok(c) => (c, false),
            Err(e) => {
                tracing::warn!(target: "chats.store", "Kein Speicher unter {} ({e}) – Nachrichten nur im Arbeitsspeicher", data_dir.display());
                (Connection::open_in_memory()?, true)
            }
        };
        init_schema(&conn)?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)), path, in_memory })
    }

    /// Nur im Arbeitsspeicher (Tests).
    pub fn memory() -> Result<Self, rusqlite::Error> {
        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)), path: PathBuf::from("chats.db"), in_memory: true })
    }

    /// Das Schloss (`with store._lock:`). Nicht über `.await` halten.
    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Pfad der Datenbankdatei (für die Lese-Verbindung von `dedupe_files`).
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_memory(&self) -> bool {
        self.in_memory
    }
}

fn columns(c: &Connection, table: &str) -> Result<Vec<String>, rusqlite::Error> {
    let mut st = c.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = st.query_map([], |r| r.get::<_, String>(1))?;
    rows.collect()
}

/// Alle Tabellen anlegen und nachrüsten.
pub fn init_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    store_schema(c)?;
    org_schema(c)?;
    push_schema(c)?;
    keep_schema(c)?;
    ig_schema(c)?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS wa_seen (id TEXT PRIMARY KEY, ts REAL NOT NULL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS wa_typed (id TEXT PRIMARY KEY, at REAL NOT NULL)")?;
    schedule_schema(c)?;
    stats_schema(c)?;
    Ok(())
}

/// store.py
fn store_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS msgs (chat TEXT, id TEXT, at TEXT, text TEXT, files TEXT, hidden INTEGER DEFAULT 0, PRIMARY KEY (chat, id))")?;
    // Gesicherte Snaps: 30 Tage ab „gelesen“ (seen), gespeicherte (saved) für immer, aufgeräumte (gone) nicht wieder sichern – snapkeep.rs
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS snap_keep (src TEXT PRIMARY KEY, chat TEXT NOT NULL, mid TEXT NOT NULL, seen REAL, saved INTEGER NOT NULL DEFAULT 0, gone INTEGER NOT NULL DEFAULT 0)",
    )?;
    c.execute_batch("CREATE INDEX IF NOT EXISTS snap_keep_chat ON snap_keep (chat, mid)")?;
    // Frühere Fassungen bearbeiteter Nachrichten (älteste zuerst)
    c.execute_batch("CREATE TABLE IF NOT EXISTS edits (chat TEXT, id TEXT, n INTEGER, text TEXT, PRIMARY KEY (chat, id, n))")?;
    // Sprachnachrichten als Text; `words` = Wörter mit Zeitpunkten (JSON), leer = keine
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS transcripts (src TEXT PRIMARY KEY, text TEXT NOT NULL, engine TEXT DEFAULT '', lang TEXT DEFAULT '', at REAL)",
    )?;
    if !columns(c, "transcripts")?.iter().any(|x| x == "words") {
        c.execute_batch("ALTER TABLE transcripts ADD COLUMN words TEXT DEFAULT ''")?;
    }
    // Dateien mit Hash-Dedup: h = SHA-256, ref = Zeile, die die Daten hält
    c.execute_batch("CREATE TABLE IF NOT EXISTS files (src TEXT PRIMARY KEY, data BLOB NOT NULL, ct TEXT DEFAULT '', at REAL)")?;
    let cols = columns(c, "files")?;
    if !cols.iter().any(|x| x == "h") {
        c.execute_batch("ALTER TABLE files ADD COLUMN h TEXT DEFAULT ''")?;
    }
    if !cols.iter().any(|x| x == "ref") {
        c.execute_batch("ALTER TABLE files ADD COLUMN ref TEXT DEFAULT ''")?;
    }
    c.execute_batch("CREATE TABLE IF NOT EXISTS stickers (id TEXT PRIMARY KEY, data BLOB NOT NULL, ct TEXT NOT NULL, src TEXT DEFAULT '', at REAL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS chat_names (chat TEXT PRIMARY KEY, name TEXT NOT NULL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS chat_avatars (chat TEXT PRIMARY KEY, mime TEXT NOT NULL, data BLOB NOT NULL, v INTEGER NOT NULL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS merges (chat TEXT PRIMARY KEY, grp TEXT, title TEXT, network TEXT, pos INTEGER)")?;
    // noreply = 1: Chat wird im gemeinsamen Verlauf nur mitgelesen, darüber wird nicht geantwortet (weder von Hand noch automatisch)
    if !columns(c, "merges")?.iter().any(|x| x == "noreply") {
        c.execute_batch("ALTER TABLE merges ADD COLUMN noreply INTEGER DEFAULT 0")?;
    }
    c.execute_batch("CREATE TABLE IF NOT EXISTS merge_meta (grp TEXT PRIMARY KEY, name TEXT DEFAULT '', avatar TEXT DEFAULT '', send TEXT DEFAULT '')")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS drafts (chat TEXT PRIMARY KEY, text TEXT NOT NULL, at REAL NOT NULL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS bookmarks (chat TEXT, id TEXT, at TEXT DEFAULT '', saved REAL, note TEXT DEFAULT '', msg TEXT DEFAULT '{}', PRIMARY KEY (chat, id))")?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_sent (n INTEGER PRIMARY KEY AUTOINCREMENT, chat TEXT, text TEXT, sent REAL, by TEXT, id TEXT DEFAULT '')",
    )?;
    let cols = columns(c, "agent_sent")?;
    if !cols.iter().any(|x| x == "key") {
        c.execute_batch("ALTER TABLE agent_sent ADD COLUMN key TEXT DEFAULT ''")?;
    }
    if !cols.iter().any(|x| x == "src") {
        c.execute_batch("ALTER TABLE agent_sent ADD COLUMN src TEXT DEFAULT ''")?;
    }
    c.execute_batch("CREATE INDEX IF NOT EXISTS agent_sent_key ON agent_sent (key)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS hidden_chats (chat TEXT PRIMARY KEY, at TEXT DEFAULT '', saved REAL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS bgs (id TEXT PRIMARY KEY, data BLOB NOT NULL, ct TEXT NOT NULL, at REAL)")?;
    Ok(())
}

/// org.py (+ `merge_nope` aus org.py:224)
fn org_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS chat_vis (chat TEXT PRIMARY KEY, mode TEXT, title TEXT, network TEXT)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS net_vis (net TEXT PRIMARY KEY, mode TEXT)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS labels (id TEXT PRIMARY KEY, name TEXT, pos INTEGER)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS label_chats (label TEXT, chat TEXT, title TEXT, network TEXT, PRIMARY KEY (label, chat))")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS merge_nope (a TEXT, b TEXT, PRIMARY KEY (a, b))")?;
    // flags.rs (neu in Rust): „Später antworten“ / „Warte auf Antwort“
    c.execute_batch("CREATE TABLE IF NOT EXISTS chat_flags (chat TEXT PRIMARY KEY, kind TEXT, at REAL, title TEXT, network TEXT, text TEXT)")?;
    // Gelesen-Meldung bei „Warte auf Antwort“: read_msg = Zeit der eigenen Nachricht, deren Lesen schon erledigt ist (NULL = nie geprüft, 0 = keine)
    for col in ["read_msg", "read_at"] {
        if !columns(c, "chat_flags")?.iter().any(|x| x == col) {
            c.execute_batch(&format!("ALTER TABLE chat_flags ADD COLUMN {col} REAL"))?;
        }
    }
    Ok(())
}

/// push.py
fn push_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS push_subs (endpoint TEXT PRIMARY KEY, p256dh TEXT, auth TEXT, at REAL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS mutes (chat TEXT PRIMARY KEY, until REAL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS autoread (chat TEXT PRIMARY KEY, mode TEXT)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS autoread_net (net TEXT PRIMARY KEY, mode TEXT)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS fcm_tokens (token TEXT PRIMARY KEY, at REAL)")
}

/// keep.py: Tabellen, `sub`-Spalte, einmaliges Nachziehen von `sub` aus der zusammengesetzten ID, Index
fn keep_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS kept (id TEXT PRIMARY KEY, title TEXT, network TEXT, type TEXT, about TEXT DEFAULT '{}', \
saved REAL, n INTEGER DEFAULT 0, files INTEGER DEFAULT 0, bytes INTEGER DEFAULT 0, last TEXT DEFAULT '', at TEXT DEFAULT '')",
    )?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS kept_msgs (chat TEXT, id TEXT, at TEXT, data TEXT, sub TEXT DEFAULT '', PRIMARY KEY (chat, id))")?;
    c.execute_batch("CREATE INDEX IF NOT EXISTS kept_msgs_at ON kept_msgs (chat, at)")?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS keep_sync (
        chat TEXT PRIMARY KEY,
        complete INTEGER DEFAULT 0,
        oldest_cursor TEXT DEFAULT '',
        oldest_ts REAL DEFAULT 0,
        newest_ts REAL DEFAULT 0,
        synced_at REAL DEFAULT 0,
        pages INTEGER DEFAULT 0
    )",
    )?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS kept_skip (chat TEXT PRIMARY KEY, at REAL)")?;
    if !columns(c, "kept_msgs")?.iter().any(|x| x == "sub") {
        c.execute_batch("ALTER TABLE kept_msgs ADD COLUMN sub TEXT DEFAULT ''")?;
    }
    // Altbestand ohne sub einmalig anhand der zusammengesetzten ID („sub|mid“) nachziehen
    let any: Option<i64> = c.query_row("SELECT 1 FROM kept_msgs WHERE sub='' LIMIT 1", [], |r| r.get(0)).optional()?;
    if any.is_some() {
        c.execute_batch("UPDATE kept_msgs SET sub = CASE WHEN instr(id, '|') > 0 THEN substr(id, 1, instr(id, '|') - 1) ELSE chat END WHERE sub=''")?;
    }
    c.execute_batch("CREATE INDEX IF NOT EXISTS kept_msgs_sub ON kept_msgs (sub, at)")
}

/// igstories.py
fn ig_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS ig_watch (chat TEXT PRIMARY KEY, username TEXT NOT NULL, mode TEXT NOT NULL, since REAL DEFAULT 0)")?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS ig_stories (pk TEXT PRIMARY KEY, username TEXT NOT NULL, at TEXT NOT NULL, got REAL NOT NULL, \
state TEXT NOT NULL, data TEXT NOT NULL)",
    )?;
    c.execute_batch("CREATE INDEX IF NOT EXISTS ig_stories_user ON ig_stories (username, at)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS ig_seen (chat TEXT PRIMARY KEY, ts REAL NOT NULL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS ig_meta (k TEXT PRIMARY KEY, v TEXT)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS ig_likes (pk TEXT PRIMARY KEY, ts REAL NOT NULL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS ig_viewed (pk TEXT PRIMARY KEY, ts REAL NOT NULL)")?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS ig_saved (pk TEXT PRIMARY KEY, chat TEXT NOT NULL, ts REAL NOT NULL)")
}

/// schedule.py
fn schedule_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS scheduled (id TEXT PRIMARY KEY, chat TEXT NOT NULL, target TEXT NOT NULL, text TEXT NOT NULL,
        reply_to TEXT DEFAULT '', mentions TEXT DEFAULT '[]', due REAL NOT NULL, created REAL NOT NULL, silent INTEGER DEFAULT 0,
        status TEXT DEFAULT 'pending', note TEXT DEFAULT '', tries INTEGER DEFAULT 0, done REAL DEFAULT 0)",
    )
}

/// stats.py `_db()`: Tabellen, Migrationen (fehlendes `snap` / `raw` → Statistik-Daten verwerfen) und `schema_v`
fn stats_schema(c: &Connection) -> Result<(), rusqlite::Error> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_msgs (
        chat TEXT NOT NULL,
        id TEXT NOT NULL,
        ts REAL NOT NULL,
        at TEXT DEFAULT '',
        mine INTEGER NOT NULL,
        sender_id TEXT DEFAULT '',
        sender TEXT DEFAULT '',
        reply_to TEXT DEFAULT '',
        sys INTEGER DEFAULT 0,
        deleted INTEGER DEFAULT 0,
        snap INTEGER DEFAULT 0,
        PRIMARY KEY (chat, id)
    )",
    )?;
    c.execute_batch("CREATE INDEX IF NOT EXISTS chat_msgs_ts ON chat_msgs (chat, ts)")?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_stats_sync (
        chat TEXT PRIMARY KEY,
        complete INTEGER DEFAULT 0,
        oldest_cursor TEXT DEFAULT '',
        oldest_ts REAL DEFAULT 0,
        newest_ts REAL DEFAULT 0,
        synced_at REAL DEFAULT 0,
        pages INTEGER DEFAULT 0
    )",
    )?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_stats_cache (
        chat TEXT PRIMARY KEY,
        data TEXT NOT NULL,
        raw BLOB DEFAULT X'',
        last_at TEXT DEFAULT '',
        last_ts REAL DEFAULT 0,
        known_at_ts REAL DEFAULT 0,
        members TEXT DEFAULT '',
        dirty INTEGER DEFAULT 0,
        computed_at REAL DEFAULT 0
    )",
    )?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS chat_stats_meta (k TEXT PRIMARY KEY, v TEXT)")?;
    let mut migrated = false;
    if !columns(c, "chat_msgs")?.iter().any(|x| x == "snap") {
        c.execute_batch("ALTER TABLE chat_msgs ADD COLUMN snap INTEGER DEFAULT 0")?;
        // Altbestand ohne snap-Flag einmalig sauber verwerfen, damit Snaps nie mitzählen (kept_msgs bleibt unberührt)
        c.execute_batch("DELETE FROM chat_msgs; DELETE FROM chat_stats_sync; DELETE FROM chat_stats_cache")?;
        migrated = true;
    }
    if !columns(c, "chat_stats_cache")?.iter().any(|x| x == "raw") {
        c.execute_batch("ALTER TABLE chat_stats_cache ADD COLUMN raw BLOB DEFAULT X''")?;
        c.execute_batch("DELETE FROM chat_stats_cache")?;
        migrated = true;
    }
    let ver: Option<Option<String>> = c.query_row("SELECT v FROM chat_stats_meta WHERE k='schema_v'", [], |r| r.get(0)).optional()?;
    if ver.flatten().as_deref() != Some(STATS_SCHEMA_V) {
        if !migrated {
            // Einmaliger Komplett-Neuaufbau (Schema-Version erhöht): Rohdaten, Abgleich-Stand und Ergebnisse verwerfen
            c.execute_batch("DELETE FROM chat_msgs; DELETE FROM chat_stats_sync; DELETE FROM chat_stats_cache")?;
        }
        c.execute("INSERT OR REPLACE INTO chat_stats_meta (k, v) VALUES ('schema_v', ?)", [STATS_SCHEMA_V])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_ist_idempotent_und_vollstaendig() {
        let db = Db::memory().unwrap();
        let c = db.lock();
        init_schema(&c).unwrap();
        init_schema(&c).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 45); // + snap_keep (snapkeep.rs), chat_flags (flags.rs), wa_typed (whatsapp.rs)
        let v: String = c.query_row("SELECT v FROM chat_stats_meta WHERE k='schema_v'", [], |r| r.get(0)).unwrap();
        assert_eq!(v, "3");
    }

    #[test]
    fn stats_migration_wie_python() {
        let c = Connection::open_in_memory().unwrap();
        // alter Stand: ohne snap, ohne raw, ohne schema_v
        c.execute_batch(
            "CREATE TABLE chat_msgs (chat TEXT NOT NULL, id TEXT NOT NULL, ts REAL NOT NULL, at TEXT DEFAULT '', mine INTEGER NOT NULL, PRIMARY KEY (chat, id));
             INSERT INTO chat_msgs (chat, id, ts, mine) VALUES ('a', '1', 1.0, 0);
             CREATE TABLE chat_stats_cache (chat TEXT PRIMARY KEY, data TEXT NOT NULL);
             INSERT INTO chat_stats_cache (chat, data) VALUES ('a', '{}');",
        )
        .unwrap();
        init_schema(&c).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM chat_msgs", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        assert!(columns(&c, "chat_msgs").unwrap().contains(&"snap".to_string()));
        // neue Zeile bleibt beim nächsten Start erhalten
        c.execute("INSERT INTO chat_msgs (chat, id, ts, mine) VALUES ('a', '1', 1.0, 0)", []).unwrap();
        init_schema(&c).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM chat_msgs", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        // andere Schema-Version: alles verwerfen
        c.execute("UPDATE chat_stats_meta SET v='2'", []).unwrap();
        init_schema(&c).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM chat_msgs", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn keep_sub_nachziehen() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE kept_msgs (chat TEXT, id TEXT, at TEXT, data TEXT, PRIMARY KEY (chat, id));
             INSERT INTO kept_msgs VALUES ('c', 'x|1', '', '{}');
             INSERT INTO kept_msgs VALUES ('c', '2', '', '{}');",
        )
        .unwrap();
        init_schema(&c).unwrap();
        let s: String = c.query_row("SELECT sub FROM kept_msgs WHERE id='x|1'", [], |r| r.get(0)).unwrap();
        assert_eq!(s, "x");
        let s: String = c.query_row("SELECT sub FROM kept_msgs WHERE id='2'", [], |r| r.get(0)).unwrap();
        assert_eq!(s, "c");
    }
}
