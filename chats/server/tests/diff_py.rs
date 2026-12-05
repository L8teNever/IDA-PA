//! Python ↔ Rust für die reinen Funktionen des Lese-Teils (api.py: parse_chats, plain, message, preview, last_shown …; org.py: norm_name, suggest;
//! groupav.py: Zufall und SVG; html.unescape; difflib). Dieselben Eingaben (handgeschrieben und zufällig gemischt) gehen an Python
//! (`tests/parity/api_fns.py`) und an Rust, die Ergebnisse müssen gleich sein. Das ist auch der gleichwertige Rust-Test zu den
//! `python_only`-Tests, die diese Funktionen in Python direkt aufrufen (Namen siehe `docs/CHATS-RUST-ROUTEN.md`).
//! Braucht das Python des Dienstes (`CHATS_PYTHON`); fehlt es, werden die Tests mit Hinweis übersprungen.
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use base64::Engine as _;
use ida_chats::api::{korrektur, shape};
use ida_chats::{difflib, groupav, org, pyhtml, util};
use serde_json::{json, Value};

fn python() -> Option<String> {
    let p = std::env::var("CHATS_PYTHON").unwrap_or_else(|_| "/data/projects/.venv-chats/bin/python".into());
    Path::new(&p).exists().then_some(p)
}

/// Fragen an Python: [{fn, args}] → [{ok} | {err}]
fn ask(py: &str, cases: &[Value]) -> Vec<Value> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity/api_fns.py");
    let mut child = Command::new(py).arg("-I").arg(script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("python startet");
    child.stdin.take().expect("stdin").write_all(json!({"cases": cases}).to_string().as_bytes()).expect("schreiben");
    let out = child.wait_with_output().expect("warten");
    assert!(out.status.success(), "python fehlgeschlagen: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).expect("JSON von Python")
}

fn set(v: &Value) -> HashSet<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn names(v: &Value) -> HashMap<String, String> {
    v.as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect()).unwrap_or_default()
}

fn floats(v: &Value) -> Vec<f64> {
    v.as_array().map(|x| x.iter().filter_map(Value::as_f64).collect()).unwrap_or_default()
}

/// Dasselbe in Rust. `Err`, wo die Rust-Funktion meldet, dass Python hier mit einer Ausnahme ausgestiegen wäre (`shape::PyErr`).
fn rust(fn_: &str, a: &[Value]) -> Result<Value, String> {
    let err = |e: shape::PyErr| e.0.to_string();
    Ok(match fn_ {
        "parse_chats" => {
            let (items, nxt) = shape::parse_chats(a[0].as_str().unwrap_or(""));
            json!({"items": items, "next": nxt})
        }
        "plain" => json!(shape::plain(a[0].as_str().unwrap_or(""))),
        "emoticons" => Value::Object(shape::emoticons(a[0].as_str().unwrap_or("")).into_iter().map(|(k, v)| (k, json!(v))).collect()),
        "media_src" => json!(shape::media_src(Some(&a[0]))),
        "is_system" => json!(shape::is_system(&a[0])),
        "is_member_noise" => json!(shape::is_member_noise(&a[0])),
        "is_poll" => json!(shape::is_poll(&a[0])),
        "is_snap" => json!(shape::is_snap(&a[0])),
        "real_edit" => json!(shape::real_edit(&a[0])),
        "caps_edit" => json!(shape::caps_edit(Some(&a[0]).filter(|v| !v.is_null()))),
        "edit_rule" => shape::edit_rule(Some(&a[0]).filter(|v| !v.is_null())).unwrap_or(Value::Null),
        "ro_kind" => json!(shape::ro_kind(&a[0])),
        "kind" => json!(shape::kind(&a[0]).map_err(err)?),
        "reactions" => json!(shape::reactions(&a[0], &set(&a[1]))),
        "seen_by" => json!(shape::seen_by(&a[0], &set(&a[1]), &names(&a[2]))),
        "message" => shape::message(&a[0], &set(&a[1]), &names(&a[2]), &|_| None).map_err(err)?,
        "preview" => shape::preview(Some(&a[0]), a[1].as_bool().unwrap_or(false)).map_err(err)?,
        "last_shown" => shape::last_shown(a[0].as_array().map_or(&[], Vec::as_slice), &set(&a[1]), a[2].as_bool().unwrap_or(false)).unwrap_or(Value::Null),
        "uniq_links" => json!(shape::uniq_links(a[0].as_array().cloned().unwrap_or_default())),
        "norm_name" => json!(org::norm_name(a[0].as_str().unwrap_or(""))),
        "net_key" => json!(org::net_key(a[0].as_str().unwrap_or(""))),
        "score" => {
            let (s, why) = org::score(a[0].as_str().unwrap_or(""), a[1].as_str().unwrap_or(""), a[2].as_str().unwrap_or(""));
            json!([s, why])
        }
        "suggest" => {
            let nope: HashSet<(String, String)> = a[2]
                .as_array()
                .map(|x| x.iter().map(|p| (p[0].as_str().unwrap_or("").to_string(), p[1].as_str().unwrap_or("").to_string())).collect())
                .unwrap_or_default();
            json!(org::suggest(a[0].as_array().map_or(&[], Vec::as_slice), &set(&a[1]), &nope))
        }
        "ratio" => json!(difflib::ratio(a[0].as_str().unwrap_or(""), a[1].as_str().unwrap_or(""))),
        "unescape" => json!(pyhtml::unescape(a[0].as_str().unwrap_or(""))),
        "quote" => json!(util::quote(a[0].as_str().unwrap_or(""))),
        "render" => {
            let ms: Vec<groupav::Member> = a[0]
                .as_array()
                .map(|x| {
                    x.iter()
                        .map(|m| groupav::Member {
                            key: m["key"].as_str().unwrap_or("").to_string(),
                            name: m["name"].as_str().unwrap_or("").to_string(),
                            img: m.get("img").and_then(Value::as_array).map(|i| {
                                (
                                    base64::engine::general_purpose::STANDARD.decode(i[0].as_str().unwrap_or("")).unwrap_or_default(),
                                    i[1].as_str().unwrap_or("").to_string(),
                                )
                            }),
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!(String::from_utf8_lossy(&groupav::render(&ms, a[1].as_str().unwrap_or(""))))
        }
        "pack" => {
            let w: Vec<f64> = a[0].as_array().map(|x| x.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
            json!(groupav::pack(&w, a[1].as_str().unwrap_or("")).into_iter().map(|(x, y, r)| json!([x, y, r])).collect::<Vec<_>>())
        }
        "looks_ok" => json!(korrektur::looks_ok(a[0].as_str().unwrap_or("")).map_err(|e| e.to_string())?),
        "is_question" => json!(korrektur::is_question(a[0].as_str().unwrap_or(""))),
        "word_parts" => json!(korrektur::word_parts(a[0].as_str().unwrap_or(""), a[1].as_str().unwrap_or(""))),
        "with_qmark" => korrektur::with_qmark(a[0].as_str().unwrap_or(""), a[1].as_str().unwrap_or("")),
        "skip_words" => json!(korrektur::words(&korrektur::skip_sub(a[0].as_str().unwrap_or("")))),
        "ratio_nojunk" => json!(difflib::ratio_with(a[0].as_str().unwrap_or(""), a[1].as_str().unwrap_or(""), false)),
        "repr" => json!(util::py_str_any(&a[0])),
        "hypot" => json!(util::py_hypot(&floats(&a[0]))),
        "sum" => json!(util::py_sum(floats(&a[0]))),
        other => panic!("unbekannt: {other}"),
    })
}

/// Einfacher, wiederholbarer Zufall (LCG) für gemischte Eingaben.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }
}

fn mix(rng: &mut Lcg, parts: &[&str], max: usize) -> String {
    (0..=rng.next(max)).map(|_| parts[rng.next(parts.len())]).collect()
}

fn compare(py: &str, cases: Vec<Value>) {
    let want = ask(py, &cases);
    assert_eq!(want.len(), cases.len());
    let mut bad = vec![];
    for (c, w) in cases.iter().zip(&want) {
        let args = c["args"].as_array().cloned().unwrap_or_default();
        let got = std::panic::catch_unwind(|| rust(c["fn"].as_str().unwrap_or(""), &args));
        let expect = w.get("ok");
        // gleich: dasselbe Ergebnis, oder beide steigen aus (Python mit Ausnahme, Rust mit `Err` – der Handler macht daraus wie Python eine 500)
        match (got, expect) {
            (Ok(Ok(g)), Some(e)) if g == *e => {}
            (Ok(Err(_)), None) => {}
            (Ok(Ok(g)), Some(e)) => bad.push(format!("{} {}\n  Python: {e}\n  Rust:   {g}", c["fn"], c["args"])),
            (Ok(Ok(g)), None) => bad.push(format!("{} {}\n  Python: Fehler {}\n  Rust:   {g}", c["fn"], c["args"], w["err"])),
            (Ok(Err(e)), Some(x)) => bad.push(format!("{} {}\n  Python: {x}\n  Rust:   Fehler {e}", c["fn"], c["args"])),
            (Err(_), _) => bad.push(format!("{} {}: Rust-Panic", c["fn"], c["args"])),
        }
    }
    assert!(bad.is_empty(), "{} von {} Fällen weichen ab:\n{}", bad.len(), cases.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}

macro_rules! need_python {
    () => {
        match python() {
            Some(p) => p,
            None => {
                eprintln!("CHATS_PYTHON fehlt – Test übersprungen");
                return;
            }
        }
    };
}

fn case(f: &str, args: Vec<Value>) -> Value {
    json!({"fn": f, "args": args})
}

#[test]
fn test_html_wird_zu_text() {
    let py = need_python!();
    let parts = [
        "<p>",
        "</p>",
        "<br>",
        "<br/>\n",
        "<a href=\"https://x.de/a?b=1&amp;c\">",
        "</a>",
        "<A HREF='mailto:a@b.c'>",
        "&quot;",
        "&amp;",
        "&#65;",
        "&#x1F600;",
        "&copy",
        "&notin;",
        "Text",
        " ",
        "\n",
        "[Anna](https://matrix.to/#/@anna:x)",
        "[x](https://matrix.to/#/!room:x)",
        "<img data-mx-emoticon src=\"mxc://x/e\" alt=\":Na me:\">",
        "<img data-mx-emoticon=\"\" title=':T:' src='https://evil/x'>",
        "<li>",
        "</li>",
        "<ul>",
        "</ul>",
        "<mx-reply>q</mx-reply>",
        "ä ö ü",
        "<b>",
        "</b>",
        "<code>",
        "&lt;b&gt;",
        "&",
        "<",
        ">",
        "&#0;",
        "&#128;",
        "&#xD800;",
        "&unbekannt;",
        "&amp",
        "<a href=\"x\">https://x</a>",
        "<a href=\"https://a\"></a>",
        "<div>",
        "</div>",
        "<h1>",
        "</h1>",
        "<pre>",
        "\u{a0}",
        "\t",
        "<font color=red>",
        "\r\n",
    ];
    let mut rng = Lcg(7);
    let mut cases = vec![];
    for _ in 0..1500 {
        cases.push(case("plain", vec![json!(mix(&mut rng, &parts, 9))]));
    }
    for _ in 0..300 {
        cases.push(case("emoticons", vec![json!(mix(&mut rng, &parts, 6))]));
        cases.push(case("unescape", vec![json!(mix(&mut rng, &parts, 6))]));
    }
    for t in ["", "plain", "&quot;frei&quot;", "&#x110000;", "&#99999999999;", "&AMP;", "&ampxyz", "&notit;", "&lt", "&#65", "&#X41;"] {
        cases.push(case("plain", vec![json!(t)]));
        cases.push(case("unescape", vec![json!(t)]));
    }
    compare(&py, cases);
}

#[test]
fn test_systemhinweise_erkennen() {
    let py = need_python!();
    let ms = [
        json!({"type": "NOTICE", "text": "You and Sophia started a Snapstreak", "isDeleted": false}),
        json!({"text": "Abi. Jeyaseelan left the chat", "senderName": "@signal_ddf1da39:beeper.local"}),
        json!({"text": "Disappearing messages turned off"}),
        json!({"type": "TEXT", "text": "Hi", "isDeleted": false}),
        json!({"text": "Neu im Kino: Wild Horse Nine", "isDeleted": true}),
        json!({"text": "Anna was invited to the chat."}),
        json!({"text": "Anna joined the chat", "type": "NOTICE"}),
        json!({"text": "x was removed from the chat"}),
        json!({"text": "  "}),
        json!({"type": "notice", "text": "a"}),
        json!({"id": "1", "text": "Welcher Tag?", "isSender": false, "isHidden": false, "isDeleted": false}),
        json!({"id": "2", "type": "TEXT", "text": "Hi", "isSender": false, "isDeleted": false}),
        json!({"id": "3", "text": "X left the chat"}),
        json!({"type": "IMAGE", "text": "", "attachments": [{"fileName": "SNAP-1.jpg"}]}),
        json!({"type": "IMAGE", "text": "", "attachments": [{"fileName": "foto.jpg"}]}),
        json!({"type": "VIDEO", "text": "x", "attachments": []}),
        json!({"_is_snap": true}),
    ];
    let mut cases = vec![];
    for m in &ms {
        for f in ["is_system", "is_member_noise", "is_poll", "is_snap"] {
            cases.push(case(f, vec![m.clone()]));
        }
    }
    compare(&py, cases);
}

#[test]
fn test_poll_erkannt() {
    test_systemhinweise_erkennen();
}

#[test]
fn test_echo_der_bruecke_ist_keine_bearbeitung() {
    let py = need_python!();
    let m = json!({"timestamp": "2026-11-25T11:30:42Z", "editedTimestamp": "2026-11-25T11:30:44.167Z"});
    let cases = vec![
        case("real_edit", vec![m.clone()]),
        case("real_edit", vec![json!({"timestamp": "2026-11-25T11:30:42Z", "editedTimestamp": "2026-11-25T11:41:04.167Z"})]),
        case("real_edit", vec![json!({"timestamp": "2026-11-25T11:30:42Z"})]),
        case("real_edit", vec![json!({"timestamp": "2026-11-25T11:30:42Z", "editedTimestamp": "2026-11-25T11:30:46Z"})]),
        case("real_edit", vec![json!({"timestamp": "kaputt", "editedTimestamp": "2026-11-25T11:30:46Z"})]),
        case("real_edit", vec![json!({"timestamp": "2026-11-25T11:30:42+01:00", "editedTimestamp": "2026-11-25T10:30:43Z"})]),
    ];
    compare(&py, cases);
}

#[test]
fn test_fahigkeit_bearbeiten() {
    let py = need_python!();
    let caps = [
        json!(null),
        json!({"reply": 2, "delete": 2}),
        json!({"edit": 2}),
        json!({"edit": 0}),
        json!({"edit": -1}),
        json!({"edit": true}),
        json!({"edit": false}),
        json!({"edit": 1.5, "editMaxAge": 900, "editMaxCount": 5}),
        json!({"edit": 2, "editMaxAge": 0, "editMaxCount": -3}),
        json!({"edit": 2, "editMaxAge": 900.7}),
        json!("x"),
        json!({"edit": "ja"}),
    ];
    let mut cases = vec![];
    for c in &caps {
        cases.push(case("caps_edit", vec![c.clone()]));
        cases.push(case("edit_rule", vec![c.clone()]));
    }
    compare(&py, cases);
}

#[test]
fn test_edit_rule_networks() {
    test_fahigkeit_bearbeiten();
}

#[test]
fn test_norm_name_unsichtbare_zeichen() {
    let py = need_python!();
    let mut cases = vec![];
    for t in [
        "Le\u{ad}na\u{200b}\u{200f} \u{200c}Müller\u{feff}",
        "꧁☬Moro☬꧂",
        "Lúka  Meier (Arbeit)",
        "Ünï [x] çödé",
        "a_b-c",
        "ＡＢＣ",
        "ﬁ ligature",
        "x²y",
        "٣٤",
        "日本語 テスト",
        "👍🏽 Emoji",
        "",
        "   ",
        "a\tb\nc",
        "Åsa",
        "ǅ",
        "ß",
        "İstanbul",
    ] {
        cases.push(case("norm_name", vec![json!(t)]));
    }
    for n in ["whatsapp.49", "WhatsApp", "instagramgo.1", "facebookgo", "twitter", "x", "", "gmessages.x", "Signal"] {
        cases.push(case("net_key", vec![json!(n)]));
    }
    let sugg = json!([{"id": "a", "title": "Le\u{ad}na", "network": "whatsapp", "type": "single"}, {"id": "b", "title": "Lena", "network": "signal", "type": "single"},
                      {"id": "c", "title": "Lena Meier", "network": "instagram", "type": "single"}, {"id": "d", "title": "Klasse 4b", "network": "whatsapp", "type": "group"},
                      {"id": "e", "title": "Klasse 4 b", "network": "signal", "type": "group"}, {"id": "f", "title": "Luka", "network": "matrix", "type": "single"}]);
    cases.push(case("suggest", vec![sugg.clone(), json!([]), json!([])]));
    cases.push(case("suggest", vec![sugg.clone(), json!(["a"]), json!([])]));
    cases.push(case("suggest", vec![sugg, json!([]), json!([["a", "b"]])]));
    for (a, b) in [
        ("luka", "luka"),
        ("luka meier", "luka"),
        ("klasse 4b", "klasse 4 b"),
        ("anna", "annika"),
        ("moro", "moroo"),
        ("", "x"),
        ("ab", "ba"),
        ("lena", "lenaa"),
    ] {
        cases.push(case("score", vec![json!(a), json!("single"), json!(b), json!("single")]));
        cases.push(case("score", vec![json!(a), json!("group"), json!(b), json!("group")]));
        cases.push(case("ratio", vec![json!(a), json!(b)]));
    }
    let mut rng = Lcg(3);
    let alpha = ["a", "b", "c", "ab", " ", "x", "luka", "ä"];
    for _ in 0..400 {
        cases.push(case("ratio", vec![json!(mix(&mut rng, &alpha, 12)), json!(mix(&mut rng, &alpha, 12))]));
    }
    let long: String = (0..350).map(|i| char::from(b'a' + (i * 7 % 11) as u8)).collect();
    cases.push(case("ratio", vec![json!(long.clone()), json!(long.chars().rev().collect::<String>())]));
    compare(&py, cases);
}

#[test]
fn test_quote_wie_python() {
    let py = need_python!();
    let cases = ["!abc:beeper.com", "a/b", "ä ö ü", "x%y", "~._-", "👍", "", "a b+c"].iter().map(|t| case("quote", vec![json!(t)])).collect();
    compare(&py, cases);
}

#[test]
fn test_chatliste_von_beeper_lesen() {
    let py = need_python!();
    let text = "# Chats\n\nFound 2+ chats (showing 2)\nNext page (older): cursor='abc', direction='before'\n\n## Luka (chatID: 1)\nChat on snapchat with Luka, me.\n**Type**: single\n**Last Activity**: 2026-11-12T10:38:01.465Z\n\n## Maurice (chatID: 2)\nChat on Beeper (Matrix) (matrix) with me. It has 4 unread messages.\n**Type**: group\n**Last Activity**: 2026-11-12T10:35:40.548Z\nThis chat is muted.\n";
    let more = "## A (chatID: x)  \nChat on whatsapp.49 in me. It has 12 unread messages\n**Type**:group\n## B (chatID: y)\nChat on Foo called Bar\nIt has 3 unread\n**Last Activity**: z\n## ohne Ende (chatID: z\r\n## (chatID: q)\n  This chat is muted.  \nChat on a (b) with c\nChat on d (e) with f\n";
    let mut cases: Vec<Value> = [text, more, "", "kein Chat", "## X (chatID: 1)\x0bChat on a (b) with c\n**Type**: x\u{2028}**Last Activity**: y"]
        .iter()
        .map(|t| case("parse_chats", vec![json!(t)]))
        .collect();
    cases.push(case("parse_chats", vec![json!(format!("{text}{more}"))]));
    compare(&py, cases);
}

fn sample_messages() -> Vec<Value> {
    vec![
        json!({"id": "9", "timestamp": "2026-11-12T10:40:00Z", "senderID": "@luka:x", "senderName": "Luka", "type": "VOICE", "text": "", "isSender": false, "linkedMessageID": "8",
               "attachments": [{"srcURL": "mxc://x/voice?encryptedFileInfoJSON=abc", "type": "audio", "mimeType": "audio/ogg", "isVoiceNote": true, "duration": 12, "transcription": {"transcription": " Hallo Mama "}}],
               "reactions": [{"reactionKey": "👍", "isSender": true}, {"reactionKey": "👍"}, {"emoji": "x", "participantID": "@me:x"}, "kaputt", {"foo": 1}]}),
        json!({"id": "8", "timestamp": "2026-11-12T10:38:00Z", "senderID": "@me:x", "senderName": "me", "type": "text", "text": "Hi &quot;du&quot; <b>fett</b><br>zweite", "isSender": true, "sortKey": 105, "isUnread": true,
               "seen": {"@me:x": "2026-11-12T10:38:01Z", "@luka:x": "2026-11-12T10:39:30Z", "@anna:x": "2026-11-12T10:39:45Z", "@x:x": null, "@y:x": 5},
               "attachments": [{"srcURL": "mxc://x/img", "type": "img", "mimeType": "image/jpeg", "size": {"width": 480, "height": 480}, "fileSize": 12, "isGif": false}, {"id": "a2", "fileName": "f.pdf", "isSticker": true, "posterImg": "mxc://x/p"}],
               "links": [{"url": "https://www.example.com/a/", "title": "Beispiel", "img": "mxc://x/img", "imgSize": {"width": 5, "height": 6}}, {"url": "https://example.com/a", "title": "Beispiel", "img": "mxc://x/img"},
                         {"originalURL": "http://b.de/", "url": "ftp://x"}, {"url": "ftp://x"}, "x"], "mentions": ["@me:x", "@room", 5], "accountID": "whatsapp.1"}),
        json!({"id": "7", "text": "weg", "isDeleted": true, "timestamp": "x"}),
        json!({"text": "Mit <img data-mx-emoticon src=\"mxc://x/emo\" alt=\":Katze:\"> Emoji", "timestamp": "2026-11-12T10:00:00Z", "editedTimestamp": "2026-11-12T10:05:00Z"}),
        json!({"id": "3", "text": "Wer kommt?", "isHidden": false, "isDeleted": false}),
        json!({"id": "4", "type": "IMAGE", "text": "", "attachments": [{"fileName": "SNAP-1.jpg"}], "accountID": "telegram", "isSender": false}),
        json!({"id": "5", "type": "VIDEO", "attachments": [{"mimeType": "video/mp4", "size": {"width": 480, "height": 480}}], "accountID": "WhatsApp"}),
        json!({}),
        json!({"id": 5, "text": 7, "sortKey": "", "senderName": "", "linkedMessageID": ""}),
    ]
}

#[test]
fn test_nachricht_fuer_die_oberflaeche() {
    let py = need_python!();
    let mut cases = vec![];
    for m in sample_messages() {
        cases.push(case("message", vec![m.clone(), json!(["@me:x"]), json!({"@luka:x": "Luka"})]));
        cases.push(case("message", vec![m.clone(), json!([]), json!({})]));
        cases.push(case("reactions", vec![m.clone(), json!(["@me:x"])]));
        cases.push(case("seen_by", vec![m.clone(), json!(["@me:x"]), json!({"@luka:x": "Luka"})]));
        cases.push(case("kind", vec![m["attachments"][0].clone()]));
        cases.push(case("is_round", vec![]).clone());
        for g in [true, false] {
            cases.push(case("preview", vec![m.clone(), json!(g)]));
        }
    }
    cases.retain(|c| c["fn"] != "is_round");
    cases.push(case("preview", vec![json!(null), json!(true)]));
    for u in [
        "mxc://x/a",
        "http://x",
        "file:///C:/Users/x/AppData/Roaming/BeeperTexts/media/a/b",
        "file:///C:/Users/x/AppData/Roaming/BeeperTexts/media/../b",
        "mxc://x/a\n",
        "beeper-mcp://a",
        "",
        "mxc://",
        "localmxc://ä",
    ] {
        cases.push(case("media_src", vec![json!(u)]));
    }
    let links = json!([{"url": "https://a.de/x/", "title": "T", "img": ""}, {"url": "http://www.a.de/x#y", "title": "", "img": ""}, {"url": "https://b.de", "title": "T", "img": ""}, {"url": "https://c.de", "title": "U", "img": "i"}]);
    cases.push(case("uniq_links", vec![links]));
    compare(&py, cases);
}

#[test]
fn test_geloeschte_letzte_nachricht_schiebt_den_chat_nicht_nach_oben() {
    let py = need_python!();
    let items = json!([{"id": "9", "type": "TEXT", "text": "gelöscht", "timestamp": "2026-11-12T10:40:00Z", "isDeleted": true}, {"id": "8", "text": "Hi", "timestamp": "2026-11-12T10:38:00Z"},
                       {"id": "10", "type": "REACTION", "linkedMessageID": "9", "timestamp": "2026-11-12T10:41:00Z"}, {"id": "11", "type": "REACTION", "linkedMessageID": "8", "timestamp": "2026-11-12T10:39:00Z"},
                       {"id": "12", "type": "REACTION", "linkedMessageID": "77", "timestamp": "2026-11-12T10:42:00Z"}, {"id": "13", "text": "Anna joined the chat", "timestamp": "2026-11-12T10:43:00Z"}]);
    let mut cases = vec![];
    for gone in [json!([]), json!(["8"]), json!(["8", "11"])] {
        for single in [true, false] {
            cases.push(case("last_shown", vec![items.clone(), gone.clone(), json!(single)]));
        }
    }
    cases.push(case("last_shown", vec![json!([]), json!([]), json!(false)]));
    cases.push(case("last_shown", vec![json!([{"id": "1", "type": "REACTION", "linkedMessageID": "9"}]), json!([]), json!(false)]));
    compare(&py, cases);
}

#[test]
fn test_skips_deleted_and_shows_reaction() {
    test_geloeschte_letzte_nachricht_schiebt_den_chat_nicht_nach_oben();
}

#[test]
fn test_reaction_on_deleted_or_unknown_is_skipped() {
    test_geloeschte_letzte_nachricht_schiebt_den_chat_nicht_nach_oben();
}

#[test]
fn test_locally_gone() {
    test_geloeschte_letzte_nachricht_schiebt_den_chat_nicht_nach_oben();
}

#[test]
fn test_bruecken_hinweise_im_einzelchat_zaehlen_nicht() {
    test_geloeschte_letzte_nachricht_schiebt_den_chat_nicht_nach_oben();
}

/// Bausteine von `pack`: `math.hypot` (CPython rechnet genauer als libm) und `sum()` (3.12: Neumaier) müssen bitgleich sein.
#[test]
fn test_hypot_und_sum_wie_python() {
    let py = need_python!();
    let mut rng = Lcg(11);
    let mut f = || (rng.next(2_000_001) as f64 - 1_000_000.0) / 7_777.0 * [1.0, 1e-3, 1e-300, 1e300, 0.1][rng.next(5)];
    let mut cases = vec![];
    for _ in 0..3000 {
        cases.push(case("hypot", vec![json!([f(), f()])]));
    }
    for _ in 0..300 {
        cases.push(case("sum", vec![json!((0..8).map(|_| f()).collect::<Vec<_>>())]));
    }
    cases.push(case("hypot", vec![json!([])])); // `sum([])` ist in Python die ganze Zahl 0 – kommt in `pack` nicht vor (n ≥ 2)
    for v in [json!([0.0, 0.0]), json!([3.0, 4.0]), json!([-0.0, 1e-320]), json!([5e-324, 5e-324]), json!([1e300, 1e300]), json!([0.1, 0.2, 0.3])] {
        cases.push(case("hypot", vec![v.clone()]));
        cases.push(case("sum", vec![v]));
    }
    compare(&py, cases);
}

#[test]
fn test_pack_fits_without_overlap() {
    let py = need_python!();
    let mut cases = vec![];
    for seed in ["", "g", "chat-1", "ä", "group:42", "x"] {
        for n in 0..=8usize {
            let w: Vec<f64> = (0..n).map(|i| [0.8, 1.1, 1.45][i % 3]).collect();
            cases.push(case("pack", vec![json!(w), json!(seed)]));
        }
    }
    compare(&py, cases);
}

#[test]
fn test_render_letters_and_images() {
    let py = need_python!();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAH5H4tQAAAABJRU5ErkJggg==";
    let mut cases = vec![];
    for seed in ["", "chat-1", "g2", "ä&<"] {
        for n in 0..=9usize {
            let ms: Vec<Value> = (0..n)
                .map(|i| match i % 3 {
                    0 => {
                        let nm = ["Anna", "bob", "?x", "<Z>", "", "ßeta", "9"][i % 7];
                        json!({"key": format!("@u{i}:x"), "name": nm, "img": null})
                    }
                    1 => json!({"key": format!("@u{i}:x"), "name": "Pic", "img": [png, "image/png"]}),
                    _ => json!({"key": "", "name": "Name", "img": null}),
                })
                .collect();
            cases.push(case("render", vec![json!(ms), json!(seed)]));
        }
    }
    compare(&py, cases);
}

/// Korrektur: Vorab-Check mit den eingebetteten Wörterbüchern, Fragen, markierte Wörter, Fragezeichen-Regel, Ähnlichkeit ohne autojunk.
#[test]
fn test_korrektur_funktionen_wie_python() {
    let py = need_python!();
    let parts = [
        "Hallo",
        "hallo",
        "wie",
        "geht's",
        "gibt’s",
        "Haustür",
        "Sonnenschein",
        "Bahnhofstraße",
        "Rosskopf",
        "eknn",
        "Tsch",
        "morgen",
        "Zeit",
        "hast",
        "du",
        " ",
        "  ",
        "\n",
        ".",
        "?",
        "!",
        "😂",
        "https://x.de/a",
        "www.y.de",
        "a@b.de",
        "@anna",
        ":smile:",
        "Kühlschrankmagnet",
        "x-y",
        "12",
        "²",
        "über",
        "the",
        "house",
        "Ünterwegs",
        "Kannst",
        "und",
        "ok",
        "ja",
        "is",
        "it",
        "are",
        "you",
        "NASA",
        "ǅemal",
        "İstanbul",
        "Straße",
        "Mädchen",
        "_",
        "café",
        "naïve",
        "Ⅻ",
        "\t",
        "Grüße",
    ];
    let mut rng = Lcg(21);
    let mut cases = vec![];
    for _ in 0..1200 {
        let t = mix(&mut rng, &parts, 7);
        cases.push(case("looks_ok", vec![json!(t)]));
        cases.push(case("is_question", vec![json!(t)]));
        cases.push(case("skip_words", vec![json!(t)]));
        let u = mix(&mut rng, &parts, 7);
        cases.push(case("word_parts", vec![json!(t), json!(u)]));
        cases.push(case("with_qmark", vec![json!(t), json!(u)]));
        cases.push(case("ratio_nojunk", vec![json!(t), json!(u)]));
    }
    for t in [
        "",
        "hast du morgen Zeit",
        "ich habe morgen Zeit",
        "Hi wie geht's",
        "Wie geil ist das denn",
        "wie ist es 😂",
        "Ok und wann kommst du",
        "a.  b\n\nwie geht es dir",
        "Ich war in Bahnhofstraße",
        "Kühlschrankmagnet",
        "Tsch",
        "Ünterwegsxyz",
        "?",
        "   ",
        "ab:cd:ef",
        "a@",
        "x@@y",
    ] {
        cases.push(case("looks_ok", vec![json!(t)]));
        cases.push(case("is_question", vec![json!(t)]));
        cases.push(case("skip_words", vec![json!(t)]));
        cases.push(case("with_qmark", vec![json!(t), json!(t)]));
    }
    let long: String = (0..400).map(|i| ["a", "b", " ", "c"][i % 4]).collect();
    cases.push(case("ratio_nojunk", vec![json!(long.clone()), json!(format!("{long}x"))]));
    for v in [
        json!({"success": true, "pendingMessageID": "p7"}),
        json!({"a": [1, 2.5, null, false], "b": "it's", "c": "say \"hi\"", "d": "both ' and \"", "e": "ä\u{85}\u{200b}\n\\", "f": 1e16, "g": 1.5e-5, "h": 0.0001, "i": 123456789.0}),
        json!([]),
        json!({}),
        json!("x"),
        json!(-0.0),
        json!(1e22),
        json!(-2.5e-7),
    ] {
        cases.push(case("repr", vec![v]));
    }
    compare(&py, cases);
}

#[test]
fn test_question_mark_added() {
    test_korrektur_funktionen_wie_python();
}
