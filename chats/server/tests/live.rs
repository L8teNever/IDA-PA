//! live.rs: Live-Kanal gegen einen kleinen WebSocket-Server (verbinden, anmelden, Meldung weckt den Abgleich, Abriss schaltet zurück)
//! und die Drosselung bei einer Meldungsflut. Gleichwertig zu den `python_only`-Tests in `chats/tests/test_live_ws.py`.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use ida_chats::clock::Clock;
use ida_chats::config::Settings;
use ida_chats::db::Db;
use ida_chats::live::{self, CheckFn, Timing};
use ida_chats::state::{AppState, Shared};
use ida_chats::store::Store;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

fn state(vars: &[(&str, &str)]) -> (Shared, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut m: std::collections::HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    m.insert("data_dir".into(), dir.path().to_str().unwrap().into());
    let settings = Arc::new(Settings::from_map(&m).unwrap());
    let clock = Clock::new();
    let store = Arc::new(Store::new(Db::open(&settings.data_dir).unwrap(), clock.clone()));
    (Arc::new(AppState::new(settings, store, clock, None)), dir)
}

async fn until(f: impl Fn() -> bool, ms: u64) -> bool {
    for _ in 0..ms / 20 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f()
}

#[tokio::test]
async fn test_listen_verbindet_meldet_und_faellt_zurueck() {
    let srv = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = srv.local_addr().unwrap().port();
    let got: Arc<Mutex<Vec<Value>>> = Arc::default();
    let auth: Arc<Mutex<Vec<String>>> = Arc::default();
    let (g2, a2) = (got.clone(), auth.clone());
    tokio::spawn(async move {
        let (sock, _) = srv.accept().await.unwrap();
        let cb = move |req: &tokio_tungstenite::tungstenite::handshake::server::Request, resp| {
            a2.lock().unwrap().push(req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string());
            Ok(resp)
        };
        let mut ws = tokio_tungstenite::accept_hdr_async(sock, cb).await.unwrap();
        ws.send(Message::Text(json!({"type": "ready", "version": "1", "chatIDs": []}).to_string().into())).await.unwrap();
        if let Some(Ok(Message::Text(t))) = ws.next().await {
            g2.lock().unwrap().push(serde_json::from_str(&t).unwrap());
        }
        ws.send(Message::Text(json!({"type": "subscriptions.updated", "chatIDs": ["*"]}).to_string().into())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        ws.send(Message::Text(json!({"type": "message.upserted", "chatID": "!a:beeper.local", "ids": ["1"], "entries": [{}]}).to_string().into()))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        // Beeper weg (PC schläft): Verbindung zu
        drop(ws);
        // weitere Verbindungen nur annehmen und gleich wieder schließen
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    let url = format!("http://127.0.0.1:{port}");
    let (st, _d) = state(&[("beeper_api_url", &url), ("beeper_mcp_token", "geheim"), ("live_ws", "true")]);
    let task = tokio::spawn(live::listen(st.clone(), Timing::default()));
    assert!(until(|| st.live.ws_up(), 2000).await);
    assert!(until(|| st.live.poke.is_set(), 1000).await);
    st.live.poke.clear();
    assert!(until(|| st.live.poke.is_set(), 2000).await); // neue Nachricht weckt den Abgleich
    st.live.poke.clear();
    assert!(until(|| !st.live.ws_up(), 3000).await); // abgerissen: wieder kurze Abfragen
    assert!(st.live.poke.is_set()); // und sofort einmal abgleichen
    task.abort();
    assert_eq!(got.lock().unwrap()[0], json!({"type": "subscriptions.set", "chatIDs": ["*"]}));
    assert_eq!(auth.lock().unwrap()[0], "Bearer geheim");
}

/// Lebhafte Gruppe: viele Meldungen hintereinander → die erste sofort, danach höchstens ein Abgleich je `min_gap`.
#[tokio::test]
async fn test_meldungsflut_wird_gedrosselt() {
    let (st, _d) = state(&[("live_ws", "false"), ("live_backup_s", "45"), ("live_poll_s", "5")]);
    let _app_open = st.bus.subscribe();
    st.live.ws_up.store(true, std::sync::atomic::Ordering::SeqCst);
    let starts: Arc<Mutex<Vec<tokio::time::Instant>>> = Arc::default();
    let s2 = starts.clone();
    let f: CheckFn = Arc::new(move |_st, state, _t| {
        let s2 = s2.clone();
        Box::pin(async move {
            let n = {
                let mut s = s2.lock().unwrap();
                s.push(tokio::time::Instant::now());
                s.len()
            };
            // jedes Mal etwas Neues: kein Nachsehen
            let mut sig = std::collections::HashMap::new();
            sig.insert("x".to_string(), (json!(n), json!(0), json!(0), 0i128));
            state.lock().await.sig = Some(sig);
            Ok(())
        })
    });
    let timing = Timing { min_gap: 0.5, settle: 0.05, recheck: 0.2, ..Timing::default() };
    let task = tokio::spawn(live::run_with(st.clone(), timing, f));
    tokio::time::sleep(Duration::from_millis(100)).await; // erster Abgleich beim Start
    let t0 = tokio::time::Instant::now();
    for _ in 0..40 {
        // 2 s lang alle 50 ms eine Meldung
        st.live.poke.set();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    task.abort();
    let s = starts.lock().unwrap().clone();
    let during: Vec<_> = s.iter().filter(|t| **t >= t0).collect();
    assert!(!during.is_empty() && (*during[0] - t0).as_secs_f64() < 0.6, "erste Meldung nach dem Start-Abgleich, sobald der Mindestabstand um ist");
    let gaps: Vec<f64> = s.windows(2).map(|w| (w[1] - w[0]).as_secs_f64()).collect();
    assert!(gaps.iter().all(|g| *g >= 0.5 - 0.02), "nie öfter als min_gap: {gaps:?}");
    assert!((3..=6).contains(&during.len()), "2,7 s Flut → etwa alle 0,5 s einer, nicht 40: {}", during.len());
}

/// Ein Panic im Abgleich beendet die Schleife nicht (Plan 3.4): sie macht nach der Pause weiter.
#[tokio::test]
async fn panic_im_abgleich_beendet_die_schleife_nicht() {
    let (st, _d) = state(&[("live_ws", "false"), ("live_poll_s", "0.05")]);
    let _app_open = st.bus.subscribe();
    let n: Arc<Mutex<usize>> = Arc::default();
    let n2 = n.clone();
    let f: CheckFn = Arc::new(move |_st, _state, _t| {
        let n2 = n2.clone();
        Box::pin(async move {
            *n2.lock().unwrap() += 1;
            panic!("absichtlich");
        })
    });
    let task = tokio::spawn(live::run_with(st.clone(), Timing::default(), f));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!task.is_finished());
    assert_eq!(*n.lock().unwrap(), 1); // danach 30 s Pause wie in Python
    assert_eq!(st.list.max_age(), 0.0); // Abgleich hakt: die App baut selbst frisch
    task.abort();
}
