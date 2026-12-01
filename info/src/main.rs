//! IDA Info – Handy-Daten, Standort, Zeitleiste. Siehe docs/INFO.md
//!
//! `info`               startet den Dienst (Port 8000, Daten in /data)
//! `info --healthcheck` prüft für Docker, ob er antwortet (das Image hat kein curl)

mod api;
mod auth;
mod config;
mod db;
mod geo;
mod geocode;
mod offline;
mod push;
mod roads;
mod timeline;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

fn healthcheck(port: u16) -> i32 {
    let run = || -> std::io::Result<bool> {
        let mut s = TcpStream::connect_timeout(&format!("127.0.0.1:{port}").parse().unwrap(), Duration::from_secs(3))?;
        s.set_read_timeout(Some(Duration::from_secs(3)))?;
        s.write_all(b"GET /api/v1/health HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
        let mut buf = [0u8; 32];
        let n = s.read(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf[..n]).contains(" 200 "))
    };
    if run().unwrap_or(false) { 0 } else { 1 }
}

#[tokio::main]
async fn main() {
    let cfg = config::Config::from_env();
    if std::env::args().any(|a| a == "--healthcheck") {
        std::process::exit(healthcheck(cfg.port));
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("LOG").unwrap_or_else(|_| "info".into()))
        .with_target(false)
        .init();

    std::fs::create_dir_all(&cfg.data_dir).expect("Datenordner");
    let store = db::Store::open(&cfg.data_dir.join("info.db")).expect("info.db öffnen");
    let gone = store.recompute_if_changed(db::now_ms(), cfg.keep_exact_days);
    if gone > 0 {
        tracing::info!("Zeitleiste: Berechnung geändert, {gone} gespeicherte Abschnitte werden neu gerechnet");
    }
    let port = cfg.port;
    if cfg.ida_token.is_empty() && (cfg.access_team.is_empty() || cfg.access_aud.is_empty()) && !cfg.allow_open {
        tracing::warn!("Nicht abgesichert: INFO_IDA_TOKEN bzw. INFO_ACCESS_TEAM + INFO_ACCESS_AUD fehlen – Oberfläche und API bleiben zu (503).");
    }
    let st = api::state(cfg, store);

    // Hintergrund: Zeitleiste speichern (alle 10 Min), aufräumen (stündlich), Ortsnamen (laufend)
    {
        let st = st.clone();
        tokio::spawn(async move {
            let mut n: u64 = 0;
            loop {
                tokio::time::sleep(Duration::from_secs(600)).await;
                n += 1;
                let now = db::now_ms();
                for d in st.store.devices() {
                    st.store.finalize(&d.id, now);
                }
                if n % 6 == 1 {
                    let gone = st.store.prune(now, st.cfg.keep_exact_days, st.cfg.keep_days);
                    if gone > 0 {
                        tracing::info!("Aufgeräumt: {gone} alte Zeilen");
                    }
                }
            }
        });
    }
    tokio::spawn(geocode::worker(st.clone()));
    tokio::spawn(roads::worker(st.clone()));
    tokio::spawn(offline::autostart(st.clone()));

    let app = api::router(st);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await.expect("Port");
    tracing::info!("IDA Info läuft auf Port {port}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            // docker stop schickt SIGTERM
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        })
        .await
        .expect("Server");
}
