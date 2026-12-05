# IDA – Regeln fürs Projekt

## IDA Chats: Neues nur noch in Rust
- Neue Funktionen im Backend von IDA Chats kommen direkt in den Rust-Server `chats/server/`, nicht mehr nach `chats/app/` (Python).
- Der Umbau läuft nach `docs/CHATS-RUST-PLAN.md`. Bis zur Umstellung (Abschnitt 9) läuft auf dem Server noch Python.
- Ausnahme bis dahin: Fehler, die jetzt live stören, in Python beheben und in Rust genauso übernehmen.
- Die Oberfläche (`frontend/chats/`) bleibt JavaScript.
