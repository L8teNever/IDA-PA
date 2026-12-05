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

/// `stats.record_messages`: erst die Sicherung (`keep.record_messages`), die Statistik-Zeilen in chat_msgs kommen mit Phase 4.
pub fn stats_record_messages(s: &crate::store::Store, chat_id: &str, items: &[Value]) {
    if chat_id.is_empty() || chat_id == "ida" || chat_id.starts_with("untis:") || chat_id.starts_with("kept:") || items.is_empty() {
        return;
    }
    match crate::keep::record_messages(s, chat_id, items) {
        Ok(true) => {}
        Ok(false) => {} // Phase 4: Statistik-Zeilen
        Err(e) => tracing::warn!(target: "ida.chats", "Sichern beim Lesen: {e}"),
    }
}

/// `stats.invalidate_overview` (Phase 4). Neutral: nichts.
pub fn stats_invalidate_overview() {}

/// `stt.auto` und `stt.mark_busy` (Phase 4): neue Sprachnachrichten von selbst umwandeln, laufende markieren. Neutral: nichts.
pub fn stt_after_messages(_chat_id: &str, _items: &mut [Value]) {}

/// Antwort von IDA, wenn `IDA_URL` leer ist (`ida.ida`).
pub fn ida_off() -> ApiError {
    ApiError::new(404, "Ida ist hier nicht verbunden (IDA_URL leer)")
}

/// Antwort, wenn WebUntis nicht verbunden ist (`untis.session`).
pub fn untis_off() -> ApiError {
    ApiError::new(404, "WebUntis ist nicht verbunden (Einstellungen → WebUntis)")
}

// ---------------- Phase 2b: Senden, Lesen, Live ----------------

/// `igstories.reply` (Phase 5): Antwort auf eine Instagram-Story als echte Story-Antwort. Bis dahin 501 (kommt nie vor, solange
/// `igstories_is_story_id` nie zutrifft).
pub async fn igstories_reply(_chat_id: &str, _story: &str, _text: &str) -> Result<(), ApiError> {
    Err(ApiError::new(501, "Noch nicht umgesetzt (Phase 5: igstories.reply)"))
}

/// `stats.on_chat_activity` (Phase 4): Chat für die Statistik als aktiv merken. Neutral: nichts.
pub fn stats_on_chat_activity(_chat_id: &str, _at: &str) {}

/// `stats.auto_schedule` (Phase 4): Chats der Startseite für die Statistik einplanen. Neutral: nichts.
pub fn stats_auto_schedule(_ids: &[String]) {}

/// `stats.refresh_if_complete` (Phase 4): nach einer fertigen Sicherung die Statistik auffrischen. Neutral: nichts.
pub async fn stats_refresh_if_complete(_st: &crate::state::Shared, _cid: &str) {}

/// `mailcodes.from_chats` (Phase 4): Bestätigungscodes aus der Chatliste merken. Neutral: nichts (wie ohne `mail_codes`).
pub fn mailcodes_from_chats(_items: &[Value]) {}

/// `push.dismiss` (Phase 4): Meldung am Handy wegnehmen (nur über FCM). Neutral: nichts (wie ohne angemeldete Android-App).
pub async fn push_dismiss(st: &crate::state::Shared, key: &str) {
    crate::push::dismiss(st, key).await
}

/// `push.new_note`: neue Meldung raus.
pub fn push_new_note(st: &crate::state::Shared, key: &str) {
    crate::push::new_note(st, key)
}

/// `push.send` (Phase 4): Meldung an alle angemeldeten Geräte; Anzahl zugestellt. Neutral: keine (live.notify baut die Meldung trotzdem
/// vollständig, damit Phase 4 nur hier einsetzen muss).
pub async fn push_send(st: &crate::state::Shared, payload: &Value) -> Result<usize, ApiError> {
    Ok(crate::push::send(st, payload).await)
}
