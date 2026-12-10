//! Anschlussstellen zwischen dem Lese-/Sende-Teil (api.py) und den Modulen `ida`, `untis`, `keep`, `igstories`, `whatsapp`, `snapdb`,
//! `stats`, `stt`, `push`, `mailcodes`. Alle Module sind gebaut; jede Stelle ruft ihr Modul. Ist eine Funktion nicht eingerichtet
//! (kein `IDA_URL`, kein WebUntis, kein `BEEPER_SSH`, kein `WHATSAPP_URL` …), verhält sie sich wie Python dann: neutral.
use serde_json::Value;

use crate::error::ApiError;

/// `igstories.inject`: gespeicherte Instagram-Storys in eine Seite des Verlaufs mischen.
pub fn igstories_inject(st: &crate::state::Shared, chat_id: &str, page: Value, first: bool) -> Value {
    crate::igstories::inject(st, chat_id, page, first)
}

/// `igstories.is_story_id`
pub fn igstories_is_story_id(mid: Option<&str>) -> bool {
    crate::igstories::is_story_id(mid)
}

/// `whatsapp.apply_list`: Ring, Online-Status und Zustellung an die Chats der Liste hängen.
pub fn whatsapp_apply_list(st: &crate::state::Shared, items: &mut [Value]) {
    crate::whatsapp::apply_list(st, items)
}

/// `snapdb.fill` (braucht `BEEPER_SSH`): Snaps zum einmal Ansehen aus Beepers Datenbank.
pub async fn snapdb_fill(st: &crate::state::Shared, items: &mut [Value]) {
    crate::snapdb::fill(st, items).await
}

/// WhatsApp-Einmalmedien (Foto, Video, Sprachnachricht) als normale Anhänge einsetzen (Dienst `whatsapp`).
pub async fn whatsapp_viewonce(st: &crate::state::Shared, chat_id: &str, items: &mut [Value]) {
    crate::whatsapp::viewonce_fill(st, chat_id, items).await
}

/// `snapdb.receipts` + `snapdb.apply`: geöffnet-Marken für Snapchat.
pub async fn snapdb_receipts(st: &crate::state::Shared, chat_id: &str, items: &mut [Value]) {
    let rec = crate::snapdb::receipts(st, chat_id).await;
    crate::snapdb::apply(items, &rec)
}

/// `whatsapp.apply_receipts`: WhatsApp-Lesebestätigung aus „schreibt …“ ableiten, wenn echte Bestätigungen fehlen.
pub async fn whatsapp_receipts(st: &crate::state::Shared, chat_id: &str, items: &mut [Value]) {
    crate::whatsapp::apply_receipts(st, chat_id, items).await
}

/// `snapdb.polls`: Umfrage-Antworten und Stimmen je Nachrichten-ID.
pub async fn snapdb_polls(st: &crate::state::Shared, ids: &[String]) -> Vec<(String, Value)> {
    crate::snapdb::polls(st, ids).await
}

/// `snapdb.shape_poll`
pub fn snapdb_shape_poll(p: &Value, people: &Value) -> Value {
    crate::snapdb::shape_poll(p, people)
}

/// `snapdb.spaces`: Matrix-Spaces (WhatsApp-Communities) aus Beepers Datenbank; leer, wenn nicht erreichbar.
pub async fn snapdb_spaces(st: &crate::state::Shared) -> Value {
    crate::snapdb::spaces(st).await
}

/// `stats.record_messages`: erst die Sicherung (`keep.record_messages`), sonst die Statistik-Zeilen in chat_msgs.
pub fn stats_record_messages(s: &crate::store::Store, chat_id: &str, items: &[Value]) {
    if let Err(e) = crate::stats::record_messages(s, chat_id, items) {
        tracing::warn!(target: "ida.chats", "Sichern beim Lesen: {e}");
    }
}

/// `stats.invalidate_overview`
pub fn stats_invalidate_overview(st: &crate::state::Shared) {
    crate::stats::invalidate_overview(&st.store)
}

/// Antwort von IDA, wenn `IDA_URL` leer ist (`ida.ida`).
pub fn ida_off() -> ApiError {
    ApiError::new(404, "Ida ist hier nicht verbunden (IDA_URL leer)")
}

/// Antwort, wenn WebUntis nicht verbunden ist (`untis.session`).
pub fn untis_off() -> ApiError {
    ApiError::new(404, "WebUntis ist nicht verbunden (Einstellungen → WebUntis)")
}

// ---------------- Phase 2b: Senden, Lesen, Live ----------------

/// `igstories.reply`: Antwort auf eine Instagram-Story als echte Story-Antwort.
pub async fn igstories_reply(st: &crate::state::Shared, chat_id: &str, story: &str, text: &str) -> Result<(), ApiError> {
    crate::igstories::reply(st, Some(chat_id), story, text).await
}

/// `stats.on_chat_activity`: Chat für die Statistik als geändert markieren.
pub fn stats_on_chat_activity(st: &crate::state::Shared, chat_id: &str, _at: &str) {
    crate::stats::on_chat_activity(&st.store, chat_id)
}

/// `stats.auto_schedule`: Chats der Startseite für den Statistik-Abgleich einplanen.
pub fn stats_auto_schedule(st: &crate::state::Shared, ids: &[String]) {
    crate::stats::auto_schedule(st, ids)
}

/// `stats.refresh_if_complete`: nach einer fertigen Sicherung die Statistik auffrischen.
pub async fn stats_refresh_if_complete(st: &crate::state::Shared, cid: &str) {
    crate::stats::refresh_if_complete(st, cid).await
}

/// `mailcodes.from_chats`: Bestätigungscodes aus der Chatliste merken.
pub fn mailcodes_from_chats(st: &crate::state::Shared, items: &[Value]) {
    crate::mailcodes::from_chats(st, items)
}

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
