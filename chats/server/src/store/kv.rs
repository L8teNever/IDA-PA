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

    /// `push.prefs()[name]` für Text-Einstellungen (`snap_seen`, `stt_cf`, `keys`): `kv.pref_<name>` oder `default`.
    pub fn pref_str(&self, name: &str, default: &str) -> StoreResult<String> {
        let v: Option<Option<String>> = self.db.lock().query_row("SELECT v FROM kv WHERE k=?", [format!("pref_{name}")], |r| r.get(0)).optional()?;
        Ok(v.flatten().unwrap_or_else(|| default.to_string()))
    }

    /// `push.has_subs()`: ist ein Browser (Web Push) oder die Android-App (FCM) für Meldungen angemeldet?
    pub fn has_subs(&self) -> StoreResult<bool> {
        let g = self.db.lock();
        let web: Option<i64> = g.query_row("SELECT 1 FROM push_subs LIMIT 1", [], |r| r.get(0)).optional()?;
        let fcm: Option<i64> = g.query_row("SELECT 1 FROM fcm_tokens LIMIT 1", [], |r| r.get(0)).optional()?;
        Ok(web.is_some() || fcm.is_some())
    }

    /// `push.autoreads()`: Chat → "open" / "always" / "off"
    pub fn autoreads(&self) -> StoreResult<HashMap<String, String>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT chat, mode FROM autoread")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `push.net_autoreads()`: App (`org.net_key`) → "open" / "always"
    pub fn net_autoreads(&self) -> StoreResult<HashMap<String, String>> {
        let g = self.db.lock();
        let mut st = g.prepare("SELECT net, mode FROM autoread_net")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `push.autoread_of`: wirksame Einstellung ("", "open" oder "always"). Reihenfolge: Chat → seine Gruppe → seine App;
    /// "off" am Chat nimmt ihn aus der App-Regel aus, zusammengeführte Chats folgen keiner App-Regel.
    pub fn autoread_of(&self, chat: &str, a: &HashMap<String, String>, network: &str, nets: &HashMap<String, String>) -> StoreResult<String> {
        let grp = self.group_of(chat)?.filter(|g| !g.is_empty());
        let own = a.get(chat).filter(|m| !m.is_empty()).cloned().or_else(|| grp.as_ref().and_then(|g| a.get(g).cloned())).unwrap_or_default();
        if !own.is_empty() {
            return Ok(if own == "off" { String::new() } else { own });
        }
        if grp.is_some() || network.is_empty() {
            return Ok(String::new());
        }
        Ok(nets.get(&crate::org::net_key(network)).cloned().unwrap_or_default())
    }
}
