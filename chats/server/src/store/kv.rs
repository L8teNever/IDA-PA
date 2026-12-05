//! Kleine Schlüssel-Wert-Ablage `kv` und was andere Module (push.py) daraus lesen: `_kv`, `_kv_set`, Einstellungen (`pref_*`), Stummschaltungen.
//! Gehört zu push.py (Phase 4); hier nur, was der Lese-Teil von api.py braucht – gleiche Tabellen, gleiche Schlüssel.
use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};

use super::{Store, StoreResult};

impl Store {
    /// `push._kv(k)`: Wert oder leer.
    pub fn kv_get(&self, k: &str) -> StoreResult<String> {
        let r: Option<Option<String>> = self.db.lock().query_row("SELECT v FROM kv WHERE k=?", [k], |r| r.get(0)).optional()?;
        Ok(r.flatten().unwrap_or_default())
    }

    /// `push._kv_set(k, v)`: leerer Wert löscht den Schlüssel.
    pub fn kv_set(&self, k: &str, v: &str) -> StoreResult<()> {
        let g = self.db.lock();
        if v.is_empty() {
            g.execute("DELETE FROM kv WHERE k=?", [k])?;
        } else {
            g.execute("INSERT OR REPLACE INTO kv (k, v) VALUES (?, ?)", params![k, v])?;
        }
        Ok(())
    }

    /// `push.prefs()[name]` für Ein/Aus-Einstellungen: `kv.pref_<name>` = "1" ist an; fehlt der Eintrag, gilt `default`.
    pub fn pref_flag(&self, name: &str, default: bool) -> StoreResult<bool> {
        let v: Option<Option<String>> = self.db.lock().query_row("SELECT v FROM kv WHERE k=?", [format!("pref_{name}")], |r| r.get(0)).optional()?;
        Ok(match v.flatten() {
            Some(v) => v == "1",
            None => default,
        })
    }

    /// `push.mutes()`: {Chat-ID: bis (Unix-Zeit, 0 = für immer)}; Abgelaufenes fliegt dabei raus.
    pub fn mutes(&self) -> StoreResult<HashMap<String, f64>> {
        let now = self.clock.now();
        let g = self.db.lock();
        g.execute("DELETE FROM mutes WHERE until > 0 AND until <= ?", [now])?;
        let mut st = g.prepare("SELECT chat, until FROM mutes")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?.unwrap_or(0.0))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `push.muted(chat)`: der Chat oder seine Zusammenführung ist stumm.
    pub fn muted(&self, chat: &str) -> StoreResult<bool> {
        let m = self.mutes()?;
        let grp = self.group_of(chat)?;
        Ok(m.contains_key(chat) || grp.is_some_and(|g| !g.is_empty() && m.contains_key(&g)))
    }
}
