//! Anschlussstellen zu Modulen späterer Phasen. Der Lese-Teil von api.py ruft an diesen Stellen `ida`, `untis`, `keep`, `igstories`,
//! `whatsapp`, `snapdb`, `stats`, `stt` auf. Solange die Module fehlen, verhält sich jede Stelle neutral – so, wie Python sich
//! verhält, wenn die Funktion nicht eingerichtet ist (kein `IDA_URL`, kein WebUntis, keine Sicherung, kein `BEEPER_SSH` …).
//! Wird ein Modul gebaut, ersetzt es den Rumpf der passenden Funktion hier; die Aufrufer ändern sich nicht.
//! Jede Stelle steht in `docs/CHATS-RUST-ROUTEN.md` unter „Offen“.
use serde_json::Value;

use crate::error::ApiError;

/// `igstories.inject` (Phase 5): gespeicherte Instagram-Storys in eine Seite des Verlaufs mischen. Neutral: Seite unverändert.
pub fn igstories_inject(_chat_id: &str, page: Value, _first: bool) -> Value {
    page
}

/// `igstories.is_story_id` (Phase 5; nur beim Senden, also 2b). Neutral: nie.
pub fn igstories_is_story_id(_mid: Option<&str>) -> bool {
    false
}

/// `whatsapp.apply_list` (Phase 5): Ring und Online-Status an die Chats der Liste hängen. Neutral: Liste unverändert.
pub fn whatsapp_apply_list(_items: &mut [Value]) {}

/// `snapdb.fill` (Phase 4, braucht `BEEPER_SSH`): Snaps zum einmal Ansehen aus Beepers Datenbank. Neutral: nichts ergänzen
/// (so verhält sich Python ohne `BEEPER_SSH`).
pub async fn snapdb_fill(_items: &mut [Value]) {}

/// `snapdb.receipts` + `snapdb.apply` (Phase 4): geöffnet-Marken für Snapchat. Neutral: nichts.
pub async fn snapdb_receipts(_chat_id: &str, _items: &mut [Value]) {}

/// `snapdb.polls` (Phase 4): Umfrage-Antworten und Stimmen je Nachrichten-ID. Neutral: keine.
pub async fn snapdb_polls(_ids: &[String]) -> Vec<(String, Value)> {
    vec![]
}

/// `snapdb.shape_poll` (Phase 4). Nie aufgerufen, solange `snapdb_polls` leer bleibt.
pub fn snapdb_shape_poll(p: &Value, _people: &Value) -> Value {
    p.clone()
}

/// `snapdb.spaces` (Phase 4): Matrix-Spaces (WhatsApp-Communities) aus Beepers Datenbank. Neutral: keine (Python: leer, wenn nicht erreichbar).
pub async fn snapdb_spaces() -> Value {
    Value::Object(Default::default())
}

/// `stats.record_messages` (Phase 4): Nachrichten für die Statistik merken. Neutral: nichts.
pub fn stats_record_messages(_chat_id: &str, _items: &[Value]) {}

/// `stats.invalidate_overview` (Phase 4). Neutral: nichts.
pub fn stats_invalidate_overview() {}

/// `stt.auto` und `stt.mark_busy` (Phase 4): neue Sprachnachrichten von selbst umwandeln, laufende markieren. Neutral: nichts.
pub fn stt_after_messages(_chat_id: &str, _items: &mut [Value]) {}

/// `ida.enabled` (Phase 3). Neutral: Ida ist nicht verbunden (wie ohne `IDA_URL`).
pub fn ida_enabled() -> bool {
    false
}

/// Antwort der Routen von Ida, solange `ida` fehlt: Python meldet das ohne `IDA_URL` genauso.
pub fn ida_off() -> ApiError {
    ApiError::new(404, "Ida ist hier nicht verbunden (IDA_URL leer)")
}

/// `untis.enabled` (Phase 3). Neutral: WebUntis ist nicht verbunden.
pub fn untis_enabled() -> bool {
    false
}

/// `untis.messages` (Phase 3). Neutral: der Fehler, den Python ohne Anmeldung liefert.
pub fn untis_off() -> ApiError {
    ApiError::new(404, "WebUntis ist nicht verbunden (Einstellungen → WebUntis)")
}

/// `keep.search` (Phase 3): in einer gesicherten Unterhaltung suchen. Neutral: keine Treffer.
pub fn keep_search(_key: &str, _q: &str, _kinds: &[String], _start: &str, _end: &str) -> Vec<Value> {
    vec![]
}
