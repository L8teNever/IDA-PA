//! IDA Chats: deine Beeper-Chats im IDA-Stil – eigene App mit eigener PWA. Chats liegen in Beeper; chats.db merkt sich nur gesehene
//! Nachrichten (store). Startet den Server auf 0.0.0.0:8000 (wie `uvicorn app.main:app --host 0.0.0.0 --port 8000`).
//! Aufruf: `ida-chats [--host H] [--port P]`, `ida-chats --health [P]` (Healthcheck für Docker, Rückgabewert 0 = gesund).
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use ida_chats::clock::Clock;
use ida_chats::config::Settings;
use ida_chats::db::Db;
use ida_chats::frontend::Frontend;
use ida_chats::state::AppState;
use ida_chats::store::Store;
use ida_chats::{app, compact, ida, live, mailcodes, schedule, stats, untis};

/// `--health`: einmal `/api/v1/health` abfragen, ohne zusätzliche Programme im Image.
fn health_check(port: u16) -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    if s.write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").is_err() {
        return false;
    }
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out.starts_with("HTTP/1.1 200")
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { () = ctrl_c => {}, () = term => {} }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut host, mut port) = ("0.0.0.0".to_string(), 8000u16);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--health" => {
                let p = args.get(i + 1).and_then(|p| p.parse().ok()).unwrap_or(port);
                std::process::exit(i32::from(!health_check(p)));
            }
            "--host" if i + 1 < args.len() => {
                host = args[i + 1].clone();
                i += 1;
            }
            "--port" if i + 1 < args.len() => {
                port = args[i + 1].parse().unwrap_or_else(|_| {
                    eprintln!("Ungültiger Port: {}", args[i + 1]);
                    std::process::exit(2)
                });
                i += 1;
            }
            other => {
                eprintln!("Unbekannte Angabe: {other}\nAufruf: ida-chats [--host H] [--port P] | --health [P]");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")))
        .with_target(true)
        .init();

    let settings = match Settings::from_env() {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("Einstellungen: {e}");
            std::process::exit(1);
        }
    };
    let db = match Db::open(&settings.data_dir) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("Datenbank: {e}");
            std::process::exit(1);
        }
    };
    let clock = Clock::new();
    let store = Arc::new(Store::new(db, clock.clone()));
    let frontend = match Frontend::load(&settings) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Oberfläche: {e}");
            std::process::exit(1);
        }
    };
    let state = Arc::new(AppState::new(settings.clone(), store.clone(), clock.clone(), frontend));

    // Hintergrund-Loops (lifespan in main.py); jede Runde fängt Fehler selbst ab
    let compact_task = tokio::spawn(compact::run(store.clone(), clock.clone()));
    let live_task = tokio::spawn(live::run(state.clone()));
    let ida_task = tokio::spawn(ida::run(state.clone())); // Idas Benachrichtigungen (Chat „Ida“)
    let untis_task = tokio::spawn(untis::run(state.clone())); // neue WebUntis-Nachrichten
    let sched_task = tokio::spawn(schedule::run(state.clone())); // „Später senden“: Geplantes zur Zeit abschicken
    let mail_task = tokio::spawn(mailcodes::run(state.clone())); // Codes aus Mails (nur wenn eingeschaltet)
    let stats_task = tokio::spawn(stats::startup(state.clone())); // Statistik: noch nicht erfasste Chats einmal sanft abgleichen
    let ig_task = tokio::spawn(ida_chats::igstories::run(state.clone())); // Instagram-Storys (nur mit IGSTORIES_URL)
    let wa_task = tokio::spawn(ida_chats::whatsapp::run(state.clone())); // WhatsApp-Status und „online“ (nur mit WHATSAPP_URL)
    let wa_typing = tokio::spawn(ida_chats::whatsapp::typing_run(state.clone())); // „schreibt …“ live
    let snap_task = tokio::spawn(ida_chats::snapkeep::run(state.clone())); // gelesene Snaps nach 30 Tagen entfernen (gespeicherte bleiben)
    let flags_task = tokio::spawn(ida_chats::flags::run(state.clone())); // „Warte auf Antwort“: melden, wenn die eigene Nachricht gelesen wurde

    let listener = match tokio::net::TcpListener::bind((host.as_str(), port)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Port {host}:{port}: {e}");
            std::process::exit(1);
        }
    };
    tracing::info!(target: "chats", "Chats bereit");
    if let Err(e) = axum::serve(listener, app::router(state)).with_graceful_shutdown(shutdown_signal()).await {
        tracing::error!(target: "chats", "Server beendet: {e}");
    }
    compact_task.abort();
    live_task.abort();
    ida_task.abort();
    untis_task.abort();
    sched_task.abort();
    stats_task.abort();
    mail_task.abort();
    ig_task.abort();
    wa_task.abort();
    wa_typing.abort();
    snap_task.abort();
    flags_task.abort();
}
