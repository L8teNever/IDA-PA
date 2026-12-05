//! snapdb über echtes SSH: ein kleiner SSH-Server (russh) spielt den Windows-PC mit Beeper Desktop – Anmeldung mit Passwort,
//! Skript per SFTP hochladen (einmal pro Ziel), Befehl ausführen und Ausgabe lesen. PowerShell selbst läuft hier nicht; der Server
//! antwortet je nach Schalter (-ids, -room, -polls, -spaces) mit fester Ausgabe im Format von snapdb.ps1.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ida_chats::clock::Clock;
use ida_chats::config::Settings;
use ida_chats::db::Db;
use ida_chats::frontend::Frontend;
use ida_chats::snapdb;
use ida_chats::state::{AppState, Shared};
use ida_chats::store::Store;
use russh::server::{Auth, Msg, Session};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{FileAttributes, Handle, OpenFlags, SftpHandle, Status, StatusCode, Version};
use serde_json::{json, Value};

#[derive(Default)]
struct Seen {
    /// hochgeladene Dateien: Name → Inhalt
    files: HashMap<String, Vec<u8>>,
    uploads: usize,
    commands: Vec<String>,
    logins: Vec<(String, String)>,
}

type Log = Arc<Mutex<Seen>>;

struct Ssh {
    log: Log,
    chans: HashMap<ChannelId, Channel<Msg>>,
}

impl russh::server::Handler for Ssh {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.log.lock().unwrap().logins.push((user.into(), password.into()));
        Ok(if user == "Docker" && password == "p@w" { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: russh::server::ChannelOpenHandle, _s: &mut Session) -> Result<(), Self::Error> {
        self.chans.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, name: &str, session: &mut Session) -> Result<(), Self::Error> {
        match (name, self.chans.remove(&id)) {
            ("sftp", Some(ch)) => {
                session.channel_success(id)?;
                let sftp = Sftp { log: self.log.clone(), open: HashMap::new() };
                tokio::spawn(russh_sftp::server::run(ch.into_stream(), sftp));
            }
            _ => session.channel_failure(id)?,
        }
        Ok(())
    }

    async fn exec_request(&mut self, id: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let cmd = String::from_utf8_lossy(data).into_owned();
        self.log.lock().unwrap().commands.push(cmd.clone());
        session.channel_success(id)?;
        let out = if cmd.contains(" -ids ") {
            "89752\t[{\"id\":\"mxc://beeper.local/snap1\",\"type\":\"img\",\"mimeType\":\"image/jpeg\"}]\r\n".to_string()
        } else if cmd.contains(" -room ") {
            "R:@snapchat_mia:beeper.local\t1795804468571\r\nR:@me:beeper.com\t1795805759693\r\n".to_string()
        } else if cmd.contains(" -polls ") {
            format!("P:165533\t{}\r\n", json!({"question": "Pizza?", "answers": [{"id": "a", "text": "Ja"}], "responses": {"a": ["@me:beeper.com"]}}))
        } else if cmd.contains(" -spaces 1") {
            "S:!sp:beeper.local|Klasse\t!g1:beeper.local\r\n".to_string()
        } else {
            String::new()
        };
        session.data(id, out.into_bytes())?;
        session.exit_status_request(id, 0)?;
        session.eof(id)?;
        session.close(id)?;
        Ok(())
    }
}

struct Sftp {
    log: Log,
    open: HashMap<String, String>,
}

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "en-US".into() }
}

impl russh_sftp::server::Handler for Sftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _v: u32, _e: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn open(&mut self, id: u32, filename: String, _f: OpenFlags, _a: FileAttributes) -> Result<Handle, Self::Error> {
        let mut l = self.log.lock().unwrap();
        l.uploads += 1;
        l.files.insert(filename.clone(), vec![]);
        let h = format!("h{}", self.open.len());
        self.open.insert(h.clone(), filename);
        Ok(Handle { id, handle: SftpHandle::from(h) })
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Result<Status, Self::Error> {
        let h = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        let name = self.open.get(&h).cloned().ok_or(StatusCode::Failure)?;
        let mut l = self.log.lock().unwrap();
        let f = l.files.entry(name).or_default();
        let off = offset as usize;
        if f.len() < off + data.len() {
            f.resize(off + data.len(), 0);
        }
        f[off..off + data.len()].copy_from_slice(&data);
        Ok(ok(id))
    }

    async fn close(&mut self, id: u32, _h: SftpHandle) -> Result<Status, Self::Error> {
        Ok(ok(id))
    }
}

/// SSH-Server auf einem freien Port; liefert Port und Protokoll.
async fn ssh_server() -> (u16, Log) {
    let log: Log = Arc::default();
    let key = russh::keys::PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[7u8; 32]));
    let cfg = Arc::new(russh::server::Config { keys: vec![key], auth_rejection_time: std::time::Duration::from_millis(10), ..Default::default() });
    let lis = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = lis.local_addr().unwrap().port();
    let l2 = log.clone();
    tokio::spawn(async move {
        while let Ok((sock, _)) = lis.accept().await {
            let h = Ssh { log: l2.clone(), chans: HashMap::new() };
            let cfg = cfg.clone();
            tokio::spawn(async move {
                if let Ok(s) = russh::server::run_stream(cfg, sock, h).await {
                    let _ = s.await;
                }
            });
        }
    });
    (port, log)
}

fn state(ssh: &str) -> (Shared, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let vars: HashMap<String, String> = [("frontend_dir", tmp.path().to_str().unwrap()), ("data_dir", tmp.path().to_str().unwrap()), ("beeper_ssh", ssh)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let settings = Arc::new(Settings::from_map(&vars).unwrap());
    let clock = Clock::new();
    let store = Arc::new(Store::new(Db::open(&settings.data_dir).unwrap(), clock.clone()));
    let frontend = Frontend::load(&settings).unwrap();
    (Arc::new(AppState::new(settings, store, clock, frontend)), tmp)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ueber_ssh() {
    let (port, log) = ssh_server().await;
    let (st, _tmp) = state(&format!("ssh://Docker:p%40w@127.0.0.1:{port}"));

    // Snap ohne Anhang: Anhang aus der Datenbank, Skript einmal hochgeladen
    let mut items = vec![
        json!({"id": "89752", "accountID": "snapchat", "type": "IMAGE", "attachments": []}),
        json!({"id": "89753", "accountID": "snapchat", "type": "VIDEO"}),
        json!({"id": "1", "accountID": "snapchat", "type": "TEXT"}),
    ];
    snapdb::fill(&st, &mut items).await;
    assert_eq!(items[0]["attachments"][0]["id"], "mxc://beeper.local/snap1");
    assert_eq!(items[0]["_is_snap"], true);
    assert_eq!(items[1]["_is_snap"], true);
    assert!(items[1].get("attachments").is_none());
    assert!(items[2].get("_is_snap").is_none());
    {
        let l = log.lock().unwrap();
        assert_eq!(l.logins, vec![("Docker".to_string(), "p@w".to_string())]);
        assert_eq!(l.uploads, 1);
        assert_eq!(l.files["ida-snapdb.ps1"], include_bytes!("../../app/snapdb.ps1").to_vec());
        assert_eq!(l.commands, vec!["powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ida-snapdb.ps1 -ids 89752,89753".to_string()]);
    }
    // gemerkt: Gefundenes und (60 s) nicht Gefundenes werden nicht erneut gefragt
    let mut again = vec![json!({"id": "89752", "accountID": "snapchat", "type": "IMAGE"}), json!({"id": "89753", "accountID": "snapchat", "type": "VIDEO"})];
    snapdb::fill(&st, &mut again).await;
    assert_eq!(again[0]["attachments"][0]["id"], "mxc://beeper.local/snap1");
    assert_eq!(log.lock().unwrap().commands.len(), 1);

    // Lesebestätigungen: beim ersten Mal gewartet, danach gemerkt; Skript nicht erneut hochgeladen
    let rec = snapdb::receipts(&st, "!room1:beeper.local").await;
    assert_eq!(rec, vec![("@snapchat_mia:beeper.local".to_string(), 1795804468571), ("@me:beeper.com".to_string(), 1795805759693)]);
    assert_eq!(snapdb::receipts(&st, "!room1:beeper.local").await, rec);
    assert!(snapdb::receipts(&st, "!kaputt; rm -rf:x").await.is_empty(), "ungültige Raum-ID geht nie in die Befehlszeile");
    {
        let l = log.lock().unwrap();
        assert_eq!(l.uploads, 1);
        assert_eq!(l.commands.len(), 2);
        assert!(l.commands[1].ends_with(" -room !room1:beeper.local"));
    }

    // Umfragen und Communities
    let got = snapdb::polls(&st, &["165533".into(), "x; dir".into(), "165533".into()]).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "165533");
    assert_eq!(snapdb::shape_poll(&got[0].1, &json!({}))["opts"][0]["who"], json!(["Du"]));
    assert!(log.lock().unwrap().commands[2].ends_with(" -polls 165533"));
    let sp: Value = snapdb::spaces(&st).await;
    assert_eq!(sp, json!({"!sp:beeper.local": {"title": "Klasse", "rooms": ["!g1:beeper.local"]}}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn falsches_passwort_und_aus() {
    let (port, log) = ssh_server().await;
    let (st, _tmp) = state(&format!("ssh://Docker:falsch@127.0.0.1:{port}"));
    let mut items = vec![json!({"id": "89752", "accountID": "snapchat", "type": "IMAGE"})];
    snapdb::fill(&st, &mut items).await; // Fehler: ohne Bild weiter
    assert_eq!(items[0]["_is_snap"], true);
    assert!(items[0].get("attachments").is_none());
    assert_eq!(snapdb::spaces(&st).await, json!({}));
    assert!(log.lock().unwrap().commands.is_empty());

    let (st, _tmp2) = state("");
    let mut items = vec![json!({"id": "89752", "accountID": "snapchat", "type": "IMAGE"})];
    snapdb::fill(&st, &mut items).await;
    assert!(items[0].get("_is_snap").is_none(), "ohne BEEPER_SSH bleibt alles, wie es ist");
    assert!(snapdb::receipts(&st, "!r:beeper.local").await.is_empty());
}
