//! Oberfläche (Privat-Modus & Hintergrund): auf allen Geräten synchron (`kv.ui_settings`) und die Hintergrundbilder (`bgs`) – store.py.
use std::collections::HashSet;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use super::{placeholders, Store, StoreResult};
use crate::util::{dumps, head_chars, py_int, truthy};

pub const MAX_BG_IMAGE: usize = 10 * 1024 * 1024;
const BG_POS: [&str; 9] = ["center", "top", "bottom", "left", "right", "left top", "right top", "left bottom", "right bottom"];

fn clamp_int(v: &Value, lo: i128, hi: i128, default: i64) -> i64 {
    match py_int(v) {
        Some(i) => i.min(hi).max(lo) as i64,
        None => default,
    }
}

/// `_bg_ref`: "avatar", "none" (nur wo erlaubt) oder "img:<32 Hex>"; sonst ''.
fn bg_ref(v: &Value, allow_none: bool) -> String {
    if let Some(s) = v.as_str() {
        if s == "avatar" || (allow_none && s == "none") {
            return s.into();
        }
        if s.len() == 36 && s.starts_with("img:") && s[4..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return s.into();
        }
    }
    String::new()
}

fn is_pos(v: &Value) -> bool {
    v.as_str().is_some_and(|s| BG_POS.contains(&s))
}

/// `_ui_default`
pub fn ui_default() -> Value {
    json!({
        "rev": 0,
        "pv": {"on": false, "media": true, "names": false, "secs": 5, "start": false, "btn": false, "chats": {}, "nopres": {}},
        "bg": {"all": "", "chats": {}, "dim": 40, "dims": {}, "blur": -1, "blurs": {}, "pos": "center", "poss": {},
               "follow": {}, "info": false, "infos": {}, "info_dim": null, "info_dims": {}},
    })
}

/// Die Einträge einer Zuordnung: Schlüssel gekürzt auf 300 Zeichen, nur nicht leere Schlüssel, Wert über `f` (None = auslassen).
fn map_of(src: &Value, f: impl Fn(&Value) -> Option<Value>) -> Value {
    let mut out = Map::new();
    if let Some(o) = src.as_object() {
        for (k, v) in o {
            if k.is_empty() {
                continue;
            }
            if let Some(x) = f(v) {
                out.insert(head_chars(k, 300).to_string(), x);
            }
        }
    }
    Value::Object(out)
}

/// `_ui_norm`: prüfen, kürzen und auf Standardwerte zurückfallen lassen.
pub fn ui_norm(raw: &Value) -> Value {
    let mut out = ui_default();
    let Some(raw) = raw.as_object() else { return out };
    out["rev"] = json!(clamp_int(raw.get("rev").unwrap_or(&json!(0)), 0, 1_000_000_000, 0));
    if let Some(rpv) = raw.get("pv").and_then(Value::as_object) {
        let pv = &mut out["pv"];
        for k in ["on", "media", "names", "start", "btn"] {
            if let Some(v) = rpv.get(k) {
                pv[k] = Value::Bool(truthy(v));
            }
        }
        if let Some(v) = rpv.get("secs") {
            pv["secs"] = json!(clamp_int(v, 0, 3600, 5));
        }
        if let Some(c) = rpv.get("chats").filter(|c| c.is_object()) {
            pv["chats"] = map_of(c, |v| (!v.is_null()).then(|| json!(i64::from(truthy(v)))));
        }
        // Online-Status dieser Chats nicht anzeigen (mitgeschrieben wird weiter; app.js presHidden)
        if let Some(c) = rpv.get("nopres").filter(|c| c.is_object()) {
            pv["nopres"] = map_of(c, |v| truthy(v).then(|| json!(1)));
        }
    }
    if let Some(rbg) = raw.get("bg").and_then(Value::as_object) {
        let bg = &mut out["bg"];
        if let Some(v) = rbg.get("all") {
            bg["all"] = Value::String(bg_ref(v, false));
        }
        if let Some(c) = rbg.get("chats").filter(|c| c.is_object()) {
            bg["chats"] = map_of(c, |v| Some(bg_ref(v, true)).filter(|r| !r.is_empty()).map(Value::String));
        }
        if let Some(v) = rbg.get("dim") {
            bg["dim"] = json!(clamp_int(v, -60, 80, 40));
        }
        if let Some(c) = rbg.get("dims").filter(|c| c.is_object()) {
            bg["dims"] = map_of(c, |v| (!v.is_null()).then(|| json!(clamp_int(v, -60, 80, 40))));
        }
        if let Some(v) = rbg.get("blur") {
            bg["blur"] = json!(clamp_int(v, -1, 80, -1));
        }
        if let Some(c) = rbg.get("blurs").filter(|c| c.is_object()) {
            bg["blurs"] = map_of(c, |v| (!v.is_null()).then(|| json!(clamp_int(v, -1, 80, -1))));
        }
        if let Some(v) = rbg.get("pos").filter(|v| is_pos(v)) {
            bg["pos"] = v.clone();
        }
        if let Some(c) = rbg.get("poss").filter(|c| c.is_object()) {
            bg["poss"] = map_of(c, |v| is_pos(v).then(|| v.clone()));
        }
        if let Some(c) = rbg.get("follow").filter(|c| c.is_object()) {
            bg["follow"] = map_of(c, |v| truthy(v).then(|| json!(1)));
        }
        if let Some(v) = rbg.get("info") {
            bg["info"] = Value::Bool(truthy(v));
        }
        if let Some(c) = rbg.get("infos").filter(|c| c.is_object()) {
            bg["infos"] = map_of(c, |v| (!v.is_null()).then(|| json!(i64::from(truthy(v)))));
        }
        if let Some(v) = rbg.get("info_dim") {
            bg["info_dim"] = if v.is_null() || v.as_str() == Some("") { Value::Null } else { json!(clamp_int(v, -60, 80, 40)) };
        }
        if let Some(c) = rbg.get("info_dims").filter(|c| c.is_object()) {
            bg["info_dims"] = map_of(c, |v| (!v.is_null()).then(|| json!(clamp_int(v, -60, 80, 40))));
        }
    }
    out
}

/// Was in `kv.ui_settings` steht.
enum Stored {
    Missing,
    /// kein gültiges JSON (Python: ValueError)
    Broken,
    Json(Value),
}

fn read_ui(c: &Connection) -> StoreResult<Stored> {
    let r: Option<Option<String>> = c.query_row("SELECT v FROM kv WHERE k='ui_settings'", [], |r| r.get(0)).optional()?;
    Ok(match r {
        None => Stored::Missing,
        Some(s) => match serde_json::from_str::<Value>(&s.filter(|s| !s.is_empty()).unwrap_or_else(|| "{}".into())) {
            Ok(v) => Stored::Json(v),
            Err(_) => Stored::Broken,
        },
    })
}

/// `_migrate_ui_chat`: Privat-Modus- und Hintergrund-Einstellungen pro Chat in `ui_settings` umschreiben oder bereinigen.
/// `new = None`: der Chat fällt weg.
pub(super) fn migrate_ui_chat(d: &Connection, pairs: &[(String, Option<String>)]) -> StoreResult<bool> {
    if pairs.is_empty() {
        return Ok(false);
    }
    let Stored::Json(raw) = read_ui(d)? else { return Ok(false) };
    let mut ui = ui_norm(&raw);
    let mut changed = false;
    // alle Zuordnungen, die Chats als Schlüssel haben
    let paths: [(&str, &str); 9] =
        [("pv", "chats"), ("pv", "nopres"), ("bg", "chats"), ("bg", "dims"), ("bg", "blurs"), ("bg", "poss"), ("bg", "follow"), ("bg", "infos"), ("bg", "info_dims")];
    for (old, new) in pairs {
        for (a, b) in paths {
            let Some(mp) = ui[a][b].as_object_mut() else { continue };
            if let Some(val) = mp.shift_remove(old.as_str()) {
                if let Some(n) = new.as_ref().filter(|n| !n.is_empty()) {
                    if !mp.contains_key(n.as_str()) {
                        mp.insert(n.clone(), val);
                    }
                }
                changed = true;
            }
        }
    }
    if changed {
        let rev = py_int(&ui["rev"]).unwrap_or(0) + 1;
        ui["rev"] = json!(rev as i64);
        d.execute("INSERT INTO kv (k, v) VALUES ('ui_settings', ?) ON CONFLICT (k) DO UPDATE SET v=excluded.v", [dumps(&ui)])?;
    }
    Ok(changed)
}

impl Store {
    /// `save_bg_image`: Hintergrundbild sichern; die ID ist der Anfang seiner SHA-256.
    pub fn save_bg_image(&self, data: &[u8], ct: &str) -> StoreResult<String> {
        use sha2::{Digest, Sha256};
        let bid = hex::encode(Sha256::digest(data))[..32].to_string();
        self.db.lock().execute(
            "INSERT INTO bgs (id, data, ct, at) VALUES (?,?,?,?) ON CONFLICT (id) DO UPDATE SET at=excluded.at",
            params![bid, data, ct, self.clock.now()],
        )?;
        Ok(bid)
    }

    pub fn load_bg_image(&self, bid: &str) -> StoreResult<Option<(Vec<u8>, String)>> {
        Ok(self.db.lock().query_row("SELECT data, ct FROM bgs WHERE id=?", [bid], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))).optional()?)
    }

    /// `ui_settings`: gespeicherter Stand (kaputt oder fehlend → Standard).
    pub fn ui_settings(&self) -> StoreResult<Value> {
        let g = self.db.lock();
        Ok(match read_ui(&g)? {
            Stored::Json(v) => ui_norm(&v),
            _ => ui_default(),
        })
    }

    /// `save_ui_settings`: `patch` (nur `pv` und/oder `bg`) in den Stand einarbeiten, Version hochzählen, ungenutzte Hintergrundbilder
    /// (älter als 5 Minuten) wegwerfen. Gibt den neuen Stand zurück.
    pub fn save_ui_settings(&self, patch: &Value) -> StoreResult<Value> {
        let mut g = self.db.lock();
        let tx = g.transaction()?;
        let mut cur = match read_ui(&tx)? {
            Stored::Json(v) => ui_norm(&v),
            Stored::Missing | Stored::Broken => ui_default(),
        };
        for key in ["pv", "bg"] {
            if let Some(p) = patch.get(key).and_then(Value::as_object) {
                let mut merged = cur[key].as_object().cloned().unwrap_or_default();
                for (k, v) in p {
                    merged.insert(k.clone(), v.clone());
                }
                let mut raw = cur.clone();
                raw[key] = Value::Object(merged);
                cur = ui_norm(&raw);
            }
        }
        let rev = py_int(&cur["rev"]).unwrap_or(0) + 1;
        cur["rev"] = json!(rev as i64);
        tx.execute("INSERT INTO kv (k, v) VALUES ('ui_settings', ?) ON CONFLICT (k) DO UPDATE SET v=excluded.v", [dumps(&cur)])?;
        let mut used: Vec<String> = vec![];
        let mut refs: Vec<&Value> = vec![&cur["bg"]["all"]];
        refs.extend(cur["bg"]["chats"].as_object().map(|o| o.values()).into_iter().flatten());
        let mut seen = HashSet::new();
        for v in refs {
            if let Some(s) = v.as_str().and_then(|s| s.strip_prefix("img:")) {
                if seen.insert(s.to_string()) {
                    used.push(s.to_string());
                }
            }
        }
        let cutoff = self.clock.now() - 300.0;
        if used.is_empty() {
            tx.execute("DELETE FROM bgs WHERE at < ?", [cutoff])?;
        } else {
            let mut args: Vec<rusqlite::types::Value> = vec![cutoff.into()];
            args.extend(used.iter().map(|u| u.clone().into()));
            tx.execute(&format!("DELETE FROM bgs WHERE at < ? AND id NOT IN ({})", placeholders(used.len())), params_from_iter(args))?;
        }
        tx.commit()?;
        Ok(cur)
    }
}
