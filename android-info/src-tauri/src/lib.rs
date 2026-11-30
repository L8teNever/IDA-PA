//! IDA Info für Android. Rust/Tauri zeigt nur die Bedienseite (dist/index.html: Koppeln, Rechte, Status).
//! Die eigentliche Arbeit macht der Kotlin-Teil (kotlin/*.kt), denn Android weckt die App für Bereichs-Wechsel,
//! Aktivitäts-Wechsel und Push ohne Fenster – da läuft weder Rust noch die WebView. Siehe docs/INFO.md → „Handy-App“.

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("IDA Info konnte nicht starten");
}
