//! Routenvergleich Python ↔ Rust für die schreibenden Routen aus Phase 2b (`tests/parity/routes_2b.py`): beide Dienste gegen je einen
//! `FakeBeeper` aus `chats/tests/conftest.py` und einen Ersatz für IDA/T5; verglichen werden Antwort, was nach außen ging, und die Ereignisse.
//! Gleichwertiger Rust-Test zu den `python_only`-Tests, die diese Routen mit `monkeypatch` prüfen. Braucht das Python des Dienstes (`CHATS_PYTHON`).
use std::path::Path;
use std::process::Command;

#[test]
fn schreibende_routen_wie_python() {
    let py = std::env::var("CHATS_PYTHON").unwrap_or_else(|_| "/data/projects/.venv-chats/bin/python".into());
    if !Path::new(&py).exists() {
        eprintln!("CHATS_PYTHON fehlt – Test übersprungen");
        return;
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity/routes_2b.py");
    let out = Command::new(py).arg("-I").arg(script).arg(env!("CARGO_BIN_EXE_ida-chats")).output().expect("python startet");
    let text = String::from_utf8_lossy(&out.stdout);
    let bad: Vec<&str> = text.lines().filter(|l| !l.starts_with("gleich")).collect();
    assert!(out.status.success(), "Abweichungen:\n{}\n{}", bad.join("\n"), String::from_utf8_lossy(&out.stderr));
    eprintln!("{}", text.lines().last().unwrap_or(""));
}
