//! Python ↔ Rust für chats.db: dieselbe Liste von Aufrufen (tests/parity/ops.py) läuft gegen Pythons `app.store` und gegen den
//! Rust-Store. Belegt: (1) jede Store-Funktion antwortet wie Python, (2) eine von Python angelegte und gefüllte chats.db lässt sich in
//! Rust lesen und schreiben und danach wieder in Python öffnen, (3) Rust legt dieselben Tabellen an wie Python.
//! Braucht das Python mit den Paketen des Dienstes (`CHATS_PYTHON`, Standard: /data/projects/.venv-chats/bin/python); fehlt es, werden die
//! Tests mit einem Hinweis übersprungen.
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use ida_chats::clock::Clock;
use ida_chats::db::Db;
use ida_chats::store::{MergeChat, MetaPatch, Store};
use rusqlite::types::{Value as Sql, ValueRef};
use serde_json::{json, Map, Value};

fn python() -> Option<String> {
    let p = std::env::var("CHATS_PYTHON").unwrap_or_else(|_| "/data/projects/.venv-chats/bin/python".into());
    Path::new(&p).exists().then_some(p)
}

fn ops_py() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity/ops.py")
}

fn py(python: &str, args: &[&str]) -> String {
    let out = Command::new(python).arg("-I").arg(ops_py()).args(args).output().expect("python startet");
    assert!(out.status.success(), "python {args:?} fehlgeschlagen:\n{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn b64(data: &[u8]) -> Value {
    json!({"b64": base64::engine::general_purpose::STANDARD.encode(data)})
}

fn unb64(v: &Value) -> Option<Vec<u8>> {
    let o = v.as_object()?;
    if o.len() != 1 {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(o.get("b64")?.as_str()?).ok()
}

/// Platzhalter ersetzen (wie `subst` in ops.py)
fn subst(x: &Value, vars: &Map<String, Value>) -> Value {
    match x {
        Value::Object(o) => match unb64(x) {
            Some(_) => json!({"$bytes": b64_str(o)}),
            None => Value::Object(o.iter().map(|(k, v)| (k.clone(), subst(v, vars))).collect()),
        },
        Value::Array(a) => Value::Array(a.iter().map(|v| subst(v, vars)).collect()),
        Value::String(s) => {
            if s == "$now_iso" {
                return json!(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S.000Z").to_string());
            }
            if let Some(v) = s.strip_prefix('$').and_then(|n| vars.get(n)) {
                return v.clone();
            }
            let mut t = s.clone();
            for (k, v) in vars {
                if let Some(vs) = v.as_str() {
                    t = t.replace(&format!("${k}"), vs);
                }
            }
            Value::String(t)
        }
        other => other.clone(),
    }
}

fn b64_str(o: &Map<String, Value>) -> String {
    o["b64"].as_str().unwrap_or("").to_string()
}

/// Bytes-Angabe `{"$bytes": …}` (nach `subst`) lesen
fn bytes_of(v: &Value) -> Vec<u8> {
    v.get("$bytes").and_then(Value::as_str).map(|s| base64::engine::general_purpose::STANDARD.decode(s).unwrap_or_default()).unwrap_or_default()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn strs(v: &Value) -> Vec<String> {
    arr(v).iter().map(s).collect()
}

fn sql_param(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => n.as_i64().map(Sql::Integer).unwrap_or_else(|| Sql::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(t) => Sql::Text(t.clone()),
        o if o.get("$bytes").is_some() => Sql::Blob(bytes_of(o)),
        other => Sql::Text(other.to_string()),
    }
}

fn row_json(r: ValueRef<'_>) -> Value {
    match r {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
        ValueRef::Blob(b) => b64(b),
    }
}

fn v<T: serde::Serialize>(x: &T) -> Result<Value, String> {
    serde_json::to_value(x).map_err(|x| x.to_string())
}

fn merge_chats(v: &Value) -> Vec<MergeChat> {
    arr(v)
        .iter()
        .map(|c| MergeChat {
            id: ida_chats::util::str_or_empty(c, "id"),
            title: ida_chats::util::str_or_empty(c, "title"),
            network: ida_chats::util::str_or_empty(c, "network"),
        })
        .collect()
}

fn pair(d: Option<(Vec<u8>, String)>) -> Value {
    d.map(|(b, ct)| json!([b64(&b), ct])).unwrap_or(Value::Null)
}

/// Ein Aufruf; `Err` = Python hätte eine Ausnahme geworfen.
fn call(st: &Store, op: &Value, vars: &Map<String, Value>) -> Result<Value, String> {
    let args: Vec<Value> = arr(&subst(&op["args"], vars));
    let kw = subst(op.get("kw").unwrap_or(&json!({})), vars);
    let a = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
    let e = |x: ida_chats::store::StoreError| x.to_string();
    match s(&op["fn"]).as_str() {
        "sql" => {
            let g = st.db.lock();
            let params: Vec<Sql> = arr(&a(1)).iter().map(sql_param).collect();
            g.execute(&s(&a(0)), rusqlite::params_from_iter(params)).map_err(|x| x.to_string())?;
            Ok(Value::Null)
        }
        "query" => {
            let g = st.db.lock();
            let mut stmt = g.prepare(&s(&a(0))).map_err(|x| x.to_string())?;
            let params: Vec<Sql> = arr(&a(1)).iter().map(sql_param).collect();
            let n = stmt.column_count();
            let rows = stmt
                .query_map(rusqlite::params_from_iter(params), |r| (0..n).map(|i| r.get_ref(i).map(row_json)).collect::<Result<Vec<_>, _>>())
                .map_err(|x| x.to_string())?;
            Ok(Value::Array(rows.map(|r| r.map(Value::Array)).collect::<Result<_, _>>().map_err(|x| x.to_string())?))
        }
        "remember" => st.remember(&s(&a(0)), &arr(&a(1))).map(|()| Value::Null).map_err(e),
        "recall" => v(&st.recall(&s(&a(0)), &strs(&a(1))).map_err(e)?),
        "history" => v(&st.history(&s(&a(0)), &strs(&a(1))).map_err(e)?),
        "hide" => st.hide(&s(&a(0)), &s(&a(1))).map(|()| Value::Null).map_err(e),
        "tkey" => Ok(json!(ida_chats::store::tkey(&s(&a(0))))),
        "transcripts" => v(&st.transcripts(&strs(&a(0))).map_err(e)?),
        "clean_words" => Ok(Value::Array(ida_chats::store::clean_words(&a(0)))),
        "save_transcript" => {
            let force = args.get(4).and_then(Value::as_bool).unwrap_or(false);
            let words = args.get(5).filter(|w| !w.is_null());
            st.save_transcript(&s(&a(0)), &s(&a(1)), &s(&a(2)), &s(&a(3)), force, words).map(|()| Value::Null).map_err(e)
        }
        "transcript_words" => v(&st.transcript_words(&strs(&a(0))).map_err(e)?),
        "count_transcripts" => Ok(json!(st.count_transcripts().map_err(e)?)),
        "sync_transcripts" => {
            let mut items = arr(&a(0));
            st.sync_transcripts(&mut items).map_err(e)?;
            Ok(Value::Array(items))
        }
        "save_file" => st.save_file(&s(&a(0)), &bytes_of(&a(1)), &s(&a(2))).map(|()| Value::Null).map_err(e),
        "load_file" => Ok(pair(st.load_file(&s(&a(0))).map_err(e)?)),
        "has_file" => Ok(json!(st.has_file(&s(&a(0))).map_err(e)?)),
        "index_files" => st.index_files().map(|()| Value::Null).map_err(e),
        "dedupe_files" => Ok(json!(st.dedupe_files(a(0).as_i64().unwrap_or(40)).map_err(e)?)),
        "drop_files" => st.drop_files(&strs(&a(0))).map(|()| Value::Null).map_err(e),
        "add_sticker" => Ok(json!(st.add_sticker(&bytes_of(&a(0)), &s(&a(1)), &s(&a(2))).map_err(e)?)),
        "stickers" => v(&st.stickers().map_err(e)?),
        "sticker_id" => Ok(json!(ida_chats::store::sticker_id(&bytes_of(&a(0))))),
        "sticker" => Ok(pair(st.sticker(&s(&a(0))).map_err(e)?)),
        "has_sticker" => Ok(json!(st.has_sticker(&s(&a(0))).map_err(e)?)),
        "del_sticker" => st.del_sticker(&s(&a(0))).map(|()| Value::Null).map_err(e),
        "set_chat_name" => Ok(json!(st.set_chat_name(&s(&a(0)), &s(&a(1))).map_err(e)?)),
        "chat_names" => v(&st.chat_names().map_err(e)?),
        "chat_name" => Ok(json!(st.chat_name(&s(&a(0))).map_err(e)?)),
        "set_chat_avatar" => {
            let data = (!a(1).is_null()).then(|| bytes_of(&a(1)));
            st.set_chat_avatar(&s(&a(0)), data.as_deref(), &s(&a(2))).map(|()| Value::Null).map_err(e)
        }
        "chat_avatars" => v(&st.chat_avatars().map_err(e)?),
        "chat_avatar" => Ok(pair(st.chat_avatar(&s(&a(0))).map_err(e)?)),
        "metas" => v(&st.metas().map_err(e)?),
        "set_meta" => {
            let g = |k: &str| kw.get(k).and_then(Value::as_str).map(String::from);
            st.set_meta(&s(&a(0)), &MetaPatch { name: g("name"), avatar: g("avatar"), send: g("send") }).map(|()| Value::Null).map_err(e)
        }
        "groups" => v(&st.groups().map_err(e)?),
        "group_of" => Ok(st.group_of(&s(&a(0))).map_err(e)?.map(Value::String).unwrap_or(Value::Null)),
        "merge" => Ok(json!(st.merge(&merge_chats(&a(0))).map_err(e)?)),
        "replace_member" => st.replace_member(&s(&a(0)), &merge_chats(&a(1))).map(|()| Value::Null).map_err(e),
        "split" => Ok(st.split(&s(&a(0)), a(1).as_str()).map_err(e)?.map(Value::String).unwrap_or(Value::Null)),
        "replace_dead" => v(&st.replace_dead(&arr(&a(0))).map_err(e)?),
        "drafts" => v(&st.drafts().map_err(e)?),
        "save_drafts" => v(&st.save_drafts(a(0).as_object().ok_or("kein dict")?).map_err(e)?),
        "bookmarks" => {
            let chats = a(0).as_array().map(|_| strs(&a(0)));
            let full = args.get(1).and_then(Value::as_bool).unwrap_or(true);
            Ok(Value::Array(st.bookmarks(chats.as_deref(), full).map_err(e)?))
        }
        "save_bookmark" => st.save_bookmark(&s(&a(0)), &s(&a(1)), Some(&a(2)), a(3).as_str()).map_err(e),
        "del_bookmark" => st.del_bookmark(&s(&a(0)), &s(&a(1))).map(|()| Value::Null).map_err(e),
        "note_agent_send" => Ok(json!(st.note_agent_send(&s(&a(0)), &s(&a(1)), &s(&a(2)), &s(&a(3))).map_err(e)?)),
        "bind_agent_sent" => Ok(json!(st.bind_agent_sent(&s(&a(0)), &s(&a(1))).map_err(e)?)),
        "agent_sent" => v(&st.agent_sent(&s(&a(0))).map_err(e)?),
        "agent_bound" => {
            let mut x: Vec<String> = st.agent_bound(&s(&a(0))).map_err(e)?.into_iter().collect();
            x.sort();
            v(&x)
        }
        "mark_agent_sent" => {
            let mut items = arr(&a(1));
            st.mark_agent_sent(&s(&a(0)), &mut items).map_err(e)?;
            Ok(Value::Array(items))
        }
        "hide_chat" => st.hide_chat(&s(&a(0)), &s(&a(1))).map(|()| Value::Null).map_err(e),
        "drop_hidden" => Ok(Value::Array(st.drop_hidden(arr(&a(0))).map_err(e)?)),
        "save_bg_image" => Ok(json!(st.save_bg_image(&bytes_of(&a(0)), &s(&a(1))).map_err(e)?)),
        "load_bg_image" => Ok(pair(st.load_bg_image(&s(&a(0))).map_err(e)?)),
        "ui_settings" => st.ui_settings().map_err(e),
        "save_ui_settings" => st.save_ui_settings(&a(0)).map_err(e),
        other => Err(format!("unbekannter Aufruf {other}")),
    }
}

fn drop_keys(x: &Value, keys: &[String]) -> Value {
    match x {
        Value::Object(o) => Value::Object(o.iter().filter(|(k, _)| !keys.contains(k)).map(|(k, v)| (k.clone(), drop_keys(v, keys))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(|v| drop_keys(v, keys)).collect()),
        other => other.clone(),
    }
}

/// Aufrufe `lo..hi` gegen den Rust-Store; Ergebnisse in der Form von ops.py (`run`)
fn run_rust(st: &Store, ops: &[Value], lo: usize, hi: usize, vars: &mut Map<String, Value>) -> Vec<Value> {
    let mut res = vec![];
    for (i, op) in ops.iter().enumerate().take(hi.min(ops.len())).skip(lo) {
        let fname = s(&op["fn"]);
        match call(st, op, vars) {
            Ok(mut out) => {
                if let Some(n) = op.get("as").and_then(Value::as_str) {
                    vars.insert(n.into(), out.clone());
                }
                if op.get("keys_only").and_then(Value::as_bool).unwrap_or(false) {
                    let mut ks: Vec<String> = out.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
                    ks.sort();
                    out = json!(ks);
                }
                if let Some(d) = op.get("drop") {
                    out = drop_keys(&out, &strs(d));
                }
                let mask = op.get("mask").and_then(Value::as_bool).unwrap_or(false);
                res.push(json!({"i": i, "fn": fname, "mask": mask, "r": if mask { Value::Null } else { out }}));
            }
            Err(e) => res.push(json!({"i": i, "fn": fname, "mask": false, "err": e})),
        }
    }
    res
}

fn load_vars(dir: &Path) -> Map<String, Value> {
    std::fs::read_to_string(dir.join("vars.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_vars(dir: &Path, v: &Map<String, Value>) {
    std::fs::write(dir.join("vars.json"), serde_json::to_string(v).unwrap()).unwrap();
}

fn py_run(python: &str, dir: &Path, ops: &Path, lo: usize, hi: usize) -> Vec<Value> {
    let out = dir.join(format!("out_{lo}_{hi}.json"));
    py(python, &["run", dir.to_str().unwrap(), ops.to_str().unwrap(), &lo.to_string(), &hi.to_string(), out.to_str().unwrap()]);
    serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap()
}

fn rust_run(dir: &Path, ops: &[Value], lo: usize, hi: usize) -> Vec<Value> {
    let st = Store::new(Db::open(dir).expect("chats.db öffnet"), Clock::new());
    let mut vars = load_vars(dir);
    let r = run_rust(&st, ops, lo, hi, &mut vars);
    save_vars(dir, &vars);
    r
}

/// Ergebnisse gegen die Python-Referenz prüfen; gibt die Abweichungen als Text zurück.
fn diff(name: &str, reference: &[Value], got: &[Value]) -> Vec<String> {
    let mut bad = vec![];
    for g in got {
        let i = g["i"].as_u64().unwrap() as usize;
        let r = &reference[i];
        let (ge, re) = (g.get("err").is_some(), r.get("err").is_some());
        if ge != re || (!ge && !g["mask"].as_bool().unwrap_or(false) && g["r"] != r["r"]) {
            let short = |v: &Value| v.to_string().chars().take(600).collect::<String>();
            bad.push(format!("[{name}] Aufruf {i} ({}): Python {} / hier {}", g["fn"], short(&r["r"]), short(&g["r"])));
            if ge || re {
                bad.push(format!("    Fehler: Python {:?}, hier {:?}", r.get("err"), g.get("err")));
            }
        }
    }
    bad
}

struct Setup {
    python: String,
    tmp: tempfile::TempDir,
    ops_file: PathBuf,
    ops: Vec<Value>,
    reference: Vec<Value>,
}

fn setup() -> Option<Setup> {
    let Some(python) = python() else {
        eprintln!("ÜBERSPRUNGEN: kein Python mit den Paketen des Dienstes gefunden (CHATS_PYTHON setzen)");
        return None;
    };
    let tmp = tempfile::tempdir().unwrap();
    let ops_file = tmp.path().join("ops.json");
    py(&python, &["dump", ops_file.to_str().unwrap()]);
    let ops: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&ops_file).unwrap()).unwrap();
    let dir = tmp.path().join("ref");
    std::fs::create_dir_all(&dir).unwrap();
    let reference = py_run(&python, &dir, &ops_file, 0, ops.len());
    Some(Setup { python, tmp, ops_file, ops, reference })
}

#[test]
fn store_antwortet_wie_python_und_wechsel_python_rust_python_geht() {
    let Some(su) = setup() else { return };
    let n = su.ops.len();
    assert!(n > 200, "{n} Aufrufe");
    let mut bad = vec![];

    // 1. alles in Rust auf einer frischen Datenbank
    let dir = su.tmp.path().join("rust_all");
    std::fs::create_dir_all(&dir).unwrap();
    bad.extend(diff("nur Rust", &su.reference, &rust_run(&dir, &su.ops, 0, n)));
    py(&su.python, &["verify", dir.to_str().unwrap()]);

    // 2. Wechsel: Python füllt, Rust liest und schreibt weiter, Python öffnet die Datei wieder und macht weiter
    for (k, (a, b)) in [(0usize, 60usize), (40, 120), (100, 170), (170, 200), (30, 215), (0, 215)].into_iter().enumerate() {
        let dir = su.tmp.path().join(format!("mixed{k}"));
        std::fs::create_dir_all(&dir).unwrap();
        let name = format!("Python 0..{a}, Rust {a}..{b}, Python {b}..");
        let mut got = py_run(&su.python, &dir, &su.ops_file, 0, a);
        got.extend(rust_run(&dir, &su.ops, a, b));
        got.extend(py_run(&su.python, &dir, &su.ops_file, b, n));
        bad.extend(diff(&name, &su.reference, &got));
        py(&su.python, &["verify", dir.to_str().unwrap()]);
    }
    assert!(bad.is_empty(), "{} Abweichungen:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn tabellen_wie_python() {
    let Some(su) = setup() else { return };
    let py_dir = su.tmp.path().join("py_schema");
    std::fs::create_dir_all(&py_dir).unwrap();
    let theirs: Value = serde_json::from_str(&py(&su.python, &["schema", py_dir.to_str().unwrap()])).unwrap();
    let dir = su.tmp.path().join("rs_schema");
    let st = Store::new(Db::open(&dir).unwrap(), Clock::new());
    st.index_files().unwrap();
    let g = st.db.lock();
    let mut mine = Map::new();
    let mut q = g.prepare("SELECT name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name").unwrap();
    let rows: Vec<(String, Option<String>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    for (name, sql) in rows {
        let sql = sql.unwrap_or_default();
        let cols = if sql.starts_with("CREATE TABLE") {
            let mut c = g.prepare(&format!("PRAGMA table_info({name})")).unwrap();
            let v: Vec<Value> = c
                .query_map([], |r| {
                    Ok(json!([r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, i64>(5)?]))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            Value::Array(v)
        } else {
            Value::Null
        };
        mine.insert(name, json!({"sql": sql.split_whitespace().collect::<Vec<_>>().join(" "), "cols": cols}));
    }
    let theirs = theirs.as_object().unwrap();
    let only_py: Vec<_> = theirs.keys().filter(|k| !mine.contains_key(*k)).collect();
    let only_rs: Vec<_> = mine.keys().filter(|k| !theirs.contains_key(k.as_str())).collect();
    assert!(only_py.is_empty() && only_rs.is_empty(), "nur in Python: {only_py:?}, nur in Rust: {only_rs:?}");
    for (k, v) in theirs {
        assert_eq!(&mine[k], v, "Tabelle/Index {k}");
    }
}

/// `util::iso_to_ts` gegen `datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()` (wie `store._ts` und `history.ts`)
#[test]
fn zeiten_lesen_wie_python() {
    let Some(python) = python() else {
        eprintln!("ÜBERSPRUNGEN: kein Python gefunden (CHATS_PYTHON setzen)");
        return;
    };
    let cases = [
        "2026-11-12T10:38:00Z",
        "2026-11-12T10:38:01.465Z",
        "2026-11-12T10:38:00.5+01:00",
        "2026-11-12T10:38:00+0100",
        "2026-11-12T10:38:00-05:30",
        "2026-11-12",
        "20261112",
        "20261112T103800",
        "2026-11-12 10:38:00",
        "2026-11-12T10:38",
        "2026-11-12T10",
        "2026-11-12T10:38:00.123456789Z",
        "2026-11-12T10:38:00.1234567+00:00",
        "2026-11-12T24:00:00Z",
        "2026-13-01",
        "2026-02-30T00:00:00Z",
        "",
        "müll",
        "2026-11-12T10:38:00+25:00",
        "2026-11-12T10:38:00,5Z",
        "2026-W46-3",
        "2026-11-12T1038",
        "2026-11-12T10:38:00 Z",
        "  2026-11-12",
        "2026-11-12T10:38:60Z",
        "0001-01-01T00:00:00Z",
        "2026-11-12T10:38:00.Z",
        "2026-11-12T10:38:00+01",
        "2026-11-12T10:38:00+01:00:30",
        "9999-12-31T23:59:59Z",
        "2026-11-12t10:38:00z",
        "2026-11-12T10:38:00 +00:00",
        "2026-11-12T10:38:00  +00:00",
        "2026-11-12T10:38:00 ",
        "2026-11-12T10:38:00.+00:00",
        "2026-11-12T10:38:00.",
        "2026-11-12T10:38 +00:00",
        "2026-11-12T10 +00:00",
        "2026-11-12T10:38:00.5 +00:00",
        "2026W463",
        "2026-W46",
        "2026-W46-3T10:00",
        "2026-W53-1",
        "2026-W00-1",
        "2026-W46-8",
        "2026-W46-0",
        "2026-11-12T10:38:00+24:00",
        "2026-11-12T10:38:00+23:59",
        "2026-11-12T10:38:00-24:00",
        "2026-11-12T10:38:00+23:59:59",
        "2026-11-12T10:38:00.1234567890",
    ];
    let code = "import json, sys\nfrom datetime import datetime\nout = []\nfor s in json.loads(sys.argv[1]):\n    try:\n        out.append(datetime.fromisoformat(str(s).replace('Z', '+00:00')).timestamp())\n    except (ValueError, OverflowError, OSError):\n        out.append(None)\nprint(json.dumps(out))";
    let out = Command::new(&python).env("TZ", "UTC").args(["-I", "-c", code, &serde_json::to_string(&cases[..]).unwrap()]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let theirs: Vec<Option<f64>> = serde_json::from_slice(&out.stdout).unwrap();
    let bad: Vec<String> = cases
        .iter()
        .zip(theirs)
        .filter(|(c, t)| ida_chats::util::iso_to_ts(c) != *t)
        .map(|(c, t)| format!("{c:?}: Python {t:?}, hier {:?}", ida_chats::util::iso_to_ts(c)))
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
