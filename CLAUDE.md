# IDA – Regeln fürs Projekt

## IDA Chats: Neues nur noch in Rust
- Neue Funktionen im Backend von IDA Chats kommen direkt in den Rust-Server `chats/server/`, nicht mehr nach `chats/app/` (Python).
- Seit 05.12.2026 läuft auf dem Server das Rust-Image `ida-chats-rs` (Server-`.env`: `CHATS_IMAGE=ghcr.io/l8tenever/ida-chats-rs:latest`).
  Fehler werden in Rust behoben. Python (`chats/app/`) bleibt nur als Rückweg: Zeile aus der `.env` nehmen, `up`.
- Sicherung der Datenbank von vor der Umstellung: `/data/chats.db.vor-rust-2026-12-05` im Volume `chats-data`.
- Die Oberfläche (`frontend/chats/`) bleibt JavaScript.
