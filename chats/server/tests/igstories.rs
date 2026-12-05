//! igstories: gespeicherte Storys beim Blättern in die richtige Seite mischen (dieselben Fälle wie test_inject_paging in Python).
use std::collections::HashMap;
use std::sync::Arc;

use ida_chats::clock::Clock;
use ida_chats::config::Settings;
use ida_chats::db::Db;
use ida_chats::frontend::Frontend;
use ida_chats::igstories::inject;
use ida_chats::state::{AppState, Shared};
use ida_chats::store::Store;
use serde_json::{json, Value};

fn state() -> (Shared, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let vars: HashMap<String, String> = [("frontend_dir", tmp.path().to_str().unwrap()), ("data_dir", tmp.path().to_str().unwrap())]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let settings = Arc::new(Settings::from_map(&vars).unwrap());
    let clock = Clock::new();
    let store = Arc::new(Store::new(Db::open(&settings.data_dir).unwrap(), clock.clone()));
    let frontend = Frontend::load(&settings).unwrap();
    (Arc::new(AppState::new(settings, store, clock, frontend)), tmp)
}

fn ids(v: &Value) -> Vec<String> {
    v["items"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect()
}

#[test]
fn blaettern() {
    let (st, _tmp) = state();
    {
        let c = st.store.db.lock();
        for (pk, at) in [("1", "2026-11-01T10:00:00Z"), ("2", "2026-11-05T10:00:00Z"), ("3", "2026-11-09T10:00:00Z")] {
            let data = json!({"pk": pk, "username": "melwiesel80", "full_name": "Meli", "kind": "image", "has_img": true}).to_string();
            c.execute(
                "INSERT INTO ig_stories (pk, username, at, got, state, data) VALUES (?,?,?,?,?,?)",
                rusqlite::params![pk, "melwiesel80", at, 1.0, "live", data],
            )
            .unwrap();
            c.execute("INSERT INTO ig_saved (pk, chat, ts) VALUES (?, '5', 1)", [pk]).unwrap();
        }
    }
    let newest = json!({"items": [{"id": "a", "at": "2026-11-04T00:00:00Z", "sender_id": "@mel:x"}, {"id": "b", "at": "2026-11-08T00:00:00Z", "mine": true, "sender_id": "@me:x"}], "more": true});
    let got = inject(&st, "5", newest.clone(), true);
    assert_eq!(ids(&got), ["a", "igs:2", "b", "igs:3"]);
    assert_eq!(got["items"][1]["sender_id"], "@mel:x");
    assert_eq!(got["items"][1]["story"]["saved"], true);
    let last = json!({"items": [{"id": "z", "at": "2026-11-03T00:00:00Z"}], "more": false});
    assert_eq!(ids(&inject(&st, "5", last, false)), ["igs:1", "z"]);
    assert_eq!(inject(&st, "6", newest.clone(), true), newest); // nichts gespeichert
    let empty_more = json!({"items": [], "more": true});
    assert_eq!(inject(&st, "5", empty_more.clone(), true), empty_more);
}
