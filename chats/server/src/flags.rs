//! „Später antworten“ und „Warte auf Antwort“ (neu in Rust, kein Gegenstück in Python): ein Chat kann in genau einer der beiden Listen stehen.
//! Gesetzt wird per Wischen auf der Startseite oder im Chat-Menü, gilt auf allen Geräten.
//!
//! - `later`: du willst noch antworten. Die App nimmt den Chat heraus, sobald nach `at` eine eigene Nachricht kommt (auch direkt in WhatsApp & Co.).
//! - `wait`: du wartest auf eine Antwort. Kommt nach `at` eine fremde Nachricht, zeigt die App sie oben; heraus kommt der Chat, wenn du ihn danach öffnest.
//!
//! Der Dienst merkt sich nur Art, Zeitpunkt, Titel/Netzwerk (für nicht geladene Chats) und den Text, auf den du wartest. Das Ausrechnen macht die App.
use axum::response::Response;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{check_ids, json_resp, ApiResult, Req};
use crate::error::ApiError;
use crate::state::Shared;
use crate::util::head_chars;

pub const KINDS: [&str; 2] = ["later", "wait"];

/// Alle Einträge, neueste zuerst: `[{id, kind, at, title, network, text}]` (`at` in Sekunden).
pub fn items(st: &Shared) -> Result<Vec<Value>, rusqlite::Error> {
    let g = st.store.db.lock();
    let mut s = g.prepare("SELECT chat, kind, at, title, network, text FROM chat_flags ORDER BY at DESC")?;
    let opt = |r: &rusqlite::Row<'_>, i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
    let rows = s.query_map([], |r| {
        Ok(json!({"id": r.get::<_, String>(0)?, "kind": opt(r, 1)?, "at": r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                  "title": opt(r, 3)?, "network": opt(r, 4)?, "text": opt(r, 5)?}))
    })?;
    rows.collect()
}

fn list_resp(st: &Shared) -> ApiResult<Response> {
    Ok(json_resp(&json!({"items": items(st)?})))
}

pub async fn get_flags(st: Shared, _r: Req) -> ApiResult<Response> {
    list_resp(&st)
}

#[derive(Deserialize)]
struct FlagIn {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    network: String,
    #[serde(default)]
    text: String,
}

/// `PUT /api/v1/chats/{chat_id}/flag` `{kind: "later"|"wait"|"", title, network, text}` – leere Art nimmt den Chat heraus.
pub async fn put_flag(st: Shared, r: Req) -> ApiResult<Response> {
    let b: FlagIn = r.json()?;
    let chat_id = r.p("chat_id").to_string();
    check_ids(&[&chat_id])?;
    if !b.kind.is_empty() && !KINDS.contains(&b.kind.as_str()) {
        return Err(ApiError::new(400, "Unbekannte Liste"));
    }
    {
        let g = st.store.db.lock();
        if b.kind.is_empty() {
            g.execute("DELETE FROM chat_flags WHERE chat=?", [&chat_id])?;
        } else {
            g.execute(
                "INSERT OR REPLACE INTO chat_flags (chat, kind, at, title, network, text) VALUES (?,?,?,?,?,?)",
                params![chat_id, b.kind, st.clock.now(), head_chars(&b.title, 200), head_chars(&b.network, 60), head_chars(&b.text, 300)],
            )?;
        }
    }
    st.bus.publish(&json!({"type": "flags"}));
    list_resp(&st)
}
