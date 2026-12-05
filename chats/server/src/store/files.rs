//! Dateien in chats.db (Snaps, gesicherte Chats, Hintergründe von Sicherungen) mit Hash-Dedup – store.py, Abschnitt „Snaps von anderen als Datei“.
//! Gleiche Dateien nur einmal (verlustfrei Platz sparen): h = SHA-256 des Inhalts. Die erste Zeile mit einem Inhalt hält die Daten
//! (ref = ''), jede weitere gleiche Datei hat leere Daten und ref = src dieser Zeile. Altbestand ohne h rechnet compact.rs nach und nach nach.
use std::sync::atomic::Ordering;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};

use super::{tkey, Store, StoreResult};

/// Snaps und andere Dateien über dieser Größe werden nicht gesichert.
pub const MAX_SNAP_FILE: usize = 25 * 1024 * 1024;

impl Store {
    /// `index_files`: h und ref stehen in der Zeile hinter den Dateidaten: ohne Index müsste jede Suche danach alle Dateien (GB)
    /// durchlesen. Den Index baut compact einmal im Hintergrund (liest dabei einmal alles); bis dahin wird nur gespeichert, nicht
    /// nach Gleichem gesucht.
    pub fn index_files(&self) -> StoreResult<()> {
        let g = self.db.lock();
        g.execute_batch("CREATE INDEX IF NOT EXISTS files_h ON files (h) WHERE h != ''")?;
        g.execute_batch("CREATE INDEX IF NOT EXISTS files_ref ON files (ref) WHERE ref != ''")?;
        // Prüfsummen des Altbestands stehen hier statt in files.h: eine Zeile in files zu ändern schreibt die ganze Datei neu (Videos!)
        g.execute_batch("CREATE TABLE IF NOT EXISTS files_hash (src TEXT PRIMARY KEY, h TEXT NOT NULL)")?;
        g.execute_batch("CREATE INDEX IF NOT EXISTS files_hash_h ON files_hash (h)")?;
        self.files_indexed.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn is_indexed(&self) -> bool {
        self.files_indexed.load(Ordering::SeqCst)
    }

    pub fn has_file(&self, src: &str) -> StoreResult<bool> {
        Ok(self.db.lock().query_row("SELECT 1 FROM files WHERE src=?", [tkey(src)], |_| Ok(())).optional()?.is_some())
    }

    /// `load_file`: Daten und Inhaltstyp; verweist die Zeile auf eine gleiche Datei (`ref`), kommen die Daten von dort.
    pub fn load_file(&self, src: &str) -> StoreResult<Option<(Vec<u8>, String)>> {
        let g = self.db.lock();
        let r: Option<(Vec<u8>, Option<String>, Option<String>)> =
            g.query_row("SELECT data, ct, ref FROM files WHERE src=?", [tkey(src)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let Some((mut data, ct, rf)) = r else { return Ok(None) };
        let rf = rf.unwrap_or_default();
        if !rf.is_empty() {
            // gleiche Datei liegt schon einmal da
            match g.query_row("SELECT data FROM files WHERE src=?", [rf], |r| r.get::<_, Vec<u8>>(0)).optional()? {
                Some(d) => data = d,
                None => return Ok(None),
            }
        }
        let ct = ct.filter(|c| !c.is_empty()).unwrap_or_else(|| "application/octet-stream".into());
        Ok(Some((data, ct)))
    }

    /// `_keeper`: die Zeile, die die Daten zu diesem Hash schon hält ('' = keine oder noch nicht indexiert)
    fn keeper(&self, d: &Connection, h: &str, src: &str) -> StoreResult<String> {
        if !self.is_indexed() {
            return Ok(String::new());
        }
        let r: Option<String> = d.query_row("SELECT src FROM files WHERE h=? AND ref='' AND src!=? LIMIT 1", params![h, src], |r| r.get(0)).optional()?;
        if let Some(r) = r {
            return Ok(r);
        }
        let r: Option<String> = d
            .query_row("SELECT x.src FROM files_hash x JOIN files f ON f.src = x.src WHERE x.h=? AND x.src!=? LIMIT 1", params![h, src], |r| r.get(0))
            .optional()?;
        Ok(r.unwrap_or_default())
    }

    /// `save_file`: Datei sichern (leer oder zu groß: ignorieren). Gleicher Inhalt wie eine vorhandene Datei: nur ein Verweis.
    pub fn save_file(&self, src: &str, data: &[u8], ct: &str) -> StoreResult<()> {
        if data.is_empty() || data.len() > MAX_SNAP_FILE {
            return Ok(());
        }
        let h = hex::encode(Sha256::digest(data));
        let g = self.db.lock();
        let key = tkey(src);
        let k = self.keeper(&g, &h, &key)?;
        let blob: &[u8] = if k.is_empty() { data } else { b"" };
        g.execute("INSERT OR IGNORE INTO files (src, data, ct, at, h, ref) VALUES (?,?,?,?,?,?)", params![key, blob, ct, self.clock.now(), h, k])?;
        Ok(())
    }

    /// `_read_conn`: eigene Verbindung nur zum Lesen (dedupe_files liest Dateien ohne das Schloss)
    fn with_reader<T>(&self, f: impl FnOnce(Option<&Connection>) -> T) -> T {
        let mut g = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            let c = Connection::open_with_flags(self.db.path(), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok();
            if let Some(c) = &c {
                let _ = c.busy_timeout(std::time::Duration::from_secs(30));
            }
            *g = c;
        }
        f(g.as_ref())
    }

    /// `dedupe_files`: Altbestand: die nächsten `batch` Dateien (nach rowid, Stand in kv „files_dedupe“) prüfen; gleiche Dateien
    /// verlieren ihre Kopie. Gibt die Zahl geprüfter zurück (0 = fertig). Lesen und Rechnen laufen über eine eigene Verbindung
    /// ohne das Schloss – der Dienst wartet nur auf das kurze Schreiben (vorher hielt jedes Video die ganze App auf).
    pub fn dedupe_files(&self, batch: i64) -> StoreResult<usize> {
        let (mut last, rows): (i64, Vec<(i64, String)>) = {
            let g = self.db.lock();
            if !self.is_indexed() {
                return Ok(0);
            }
            g.execute_batch("CREATE TABLE IF NOT EXISTS kv (k TEXT PRIMARY KEY, v TEXT)")?;
            let r: Option<Option<String>> = g.query_row("SELECT v FROM kv WHERE k='files_dedupe'", [], |r| r.get(0)).optional()?;
            let last = r.flatten().filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())).and_then(|s| s.parse().ok()).unwrap_or(0);
            let mut st = g.prepare("SELECT rowid, src FROM files WHERE rowid > ? ORDER BY rowid LIMIT ?")?;
            let it = st.query_map(params![last, batch], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            (last, it.collect::<Result<_, _>>()?)
        };
        let mut hashes: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
        for (rowid, _src) in &rows {
            last = *rowid;
            let q = |c: &Connection| {
                c.query_row("SELECT data, h, ref FROM files WHERE rowid=?", [rowid], |r| {
                    Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))
                })
                .optional()
            };
            // ohne eigene Verbindung (z. B. Speicher nur im RAM): mit dem Schloss lesen
            let r = match self.with_reader(|rd| rd.map(q)) {
                Some(r) if !self.db.is_memory() => r?,
                _ => q(&self.db.lock())?,
            };
            let Some((data, h, rf)) = r else { continue };
            if h.is_some_and(|h| !h.is_empty()) || rf.is_some_and(|r| !r.is_empty()) {
                continue;
            }
            hashes.insert(*rowid, if data.is_empty() { "leer".into() } else { hex::encode(Sha256::digest(&data)) });
        }
        let mut g = self.db.lock();
        let tx = g.transaction()?;
        for (rowid, src) in &rows {
            let Some(h) = hashes.get(rowid) else { continue };
            // inzwischen gelöscht
            if tx.query_row("SELECT 1 FROM files WHERE rowid=? AND src=?", params![rowid, src], |_| Ok(())).optional()?.is_none() {
                continue;
            }
            let k = if h != "leer" { self.keeper(&tx, h, src)? } else { String::new() };
            if !k.is_empty() {
                // Kopie: Daten weg (das ist billig), zeigt auf die Zeile mit den Daten
                tx.execute("UPDATE files SET data=?, h=?, ref=? WHERE rowid=?", params![b"".as_slice(), h, k, rowid])?;
            } else {
                // einzig: nur die Prüfsumme merken, die Zeile selbst bleibt unangetastet
                tx.execute("INSERT OR REPLACE INTO files_hash (src, h) VALUES (?, ?)", params![src, h])?;
            }
        }
        if !rows.is_empty() {
            tx.execute("INSERT OR REPLACE INTO kv (k, v) VALUES ('files_dedupe', ?)", [last.to_string()])?;
        }
        tx.commit()?;
        Ok(rows.len())
    }

    /// `drop_files`: gesicherte Dateien wegwerfen (z. B. beim Löschen einer Chat-Sicherung).
    pub fn drop_files(&self, srcs: &[String]) -> StoreResult<()> {
        if srcs.is_empty() {
            return Ok(());
        }
        let mut keys: Vec<String> = vec![];
        for s in srcs {
            let k = tkey(s);
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
        let mut g = self.db.lock();
        let tx = g.transaction()?;
        for k in &keys {
            // hält die Zeile die Daten für andere gleiche Dateien, übernimmt sie eine davon
            let heirs: Vec<String> = {
                let mut st = tx.prepare("SELECT src FROM files WHERE ref=?")?;
                let it = st.query_map([k], |r| r.get::<_, String>(0))?;
                let all: Vec<String> = it.collect::<Result<_, _>>()?;
                all.into_iter().filter(|s| !keys.contains(s)).collect()
            };
            if let Some(h0) = heirs.first() {
                tx.execute("UPDATE files SET data=(SELECT data FROM files WHERE src=?), ref='' WHERE src=?", params![k, h0])?;
                tx.execute("UPDATE files SET ref=? WHERE ref=? AND src!=?", params![h0, k, h0])?;
            }
        }
        for k in &keys {
            tx.execute("DELETE FROM files WHERE src=?", [k])?;
        }
        if self.is_indexed() {
            for k in &keys {
                tx.execute("DELETE FROM files_hash WHERE src=?", [k])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Anzahl Dateizeilen und wie viele davon nur ein Verweis sind (für Tests und Diagnose).
    pub fn file_counts(&self) -> StoreResult<(i64, i64)> {
        let g = self.db.lock();
        let all: i64 = g.query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))?;
        let refs: i64 = g.query_row("SELECT COUNT(*) FROM files WHERE ref != ''", [], |r| r.get(0))?;
        Ok((all, refs))
    }
}
