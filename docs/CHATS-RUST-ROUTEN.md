# IDA Chats in Rust – Routen und Stand

Gepflegt vom Umbau nach `docs/CHATS-RUST-PLAN.md` (Abschnitt 8). Stand: **Phase 1 fertig**, **Phase 2a fertig** (Lese-Teil der Kern-API), **Phase 2b fertig** (schreibende Routen, Korrektur, `live`; siehe unten „Phase 2b“). **Phase 3 fertig**: `src/ida.rs` (Loop `ida::run`), `src/keep.rs` (automatische Sicherung über `live`), `src/untis.rs` (Loop `untis::run`). **Phase 4 fertig**: `push`, `schedule`, `stt`, `stats`, `export`, `smartcopy`, `mailcodes`, `snapdb` (`src/push.rs`: Web Push RFC 8291/8292, FCM; `src/snapdb.rs`: SSH mit russh). **Phase 5 fertig**: `src/igstories.rs`, `src/whatsapp.rs`, `src/birthdays.rs` (Stand 05.12.2026). Offen: Phase 6 (neue Funktionen nur in Rust) und die Umstellung (Plan Abschnitt 9).
Status: *offen* / *fertig* / *getestet* / *Abweichung*. „getestet“ = durch einen Rust-Test oder den Vergleich mit Python belegt.

## Phase 1: was da ist

Alles liegt in `chats/server/` (Crate `ida-chats`, Binary `ida-chats`, Bibliothek `ida_chats`).

| Python | Rust | Stand |
|---|---|---|
| `config.py` | `src/config.rs` | getestet (Standardwerte, Wahrheitswerte wie pydantic, `.env`) |
| `bus.py` | `src/bus.rs` | getestet (Warteschlange 100, volle Abonnenten fliegen raus, `count()`) |
| `main.py` (Oberfläche, `fresh_list`, `lifespan`) | `src/frontend.rs`, `src/app.rs`, `src/main.rs` | getestet (`tests/http.rs`, `parity/probe_frontend.py`) |
| `store.py` | `src/store/{mod,files,merges,ui}.rs`, `src/db.rs` | getestet (`tests/roundtrip.rs`: dieselben 224 Aufrufe gegen Python und Rust, auch im Wechsel Python → Rust → Python) |
| `history.py` | `src/history.rs` | getestet (Unit-Tests mit Ersatz-Seiten: Überlappung, Ende, veralteter Cursor, Zwischenspeichern) |
| `compact.py` | `src/compact.rs` | getestet (Altbestand zusammenlegen, nachts VACUUM, danach inkrementell) |
| alle `CREATE`/`ALTER` der Module | `src/db.rs` | getestet (`tabellen_wie_python`: SQL-Text und Spalten jeder Tabelle und jedes Index sind gleich) |
| Gemeinsamer Zustand | `src/state.rs` (`AppState`, `ListState`), `src/clock.rs` (Uhr für Tests) | – |
| Fehler (`HTTPException`, 422) | `src/error.rs` | getestet |
| Python-Eigenheiten (`strip`, `int()`, `json.dumps`, `fromisoformat`) | `src/util.rs` | getestet |

### Jede öffentliche Funktion aus store.py, history.py, compact.py

`store.py` → `Store`-Methoden gleichen Namens (`Store::remember` …); Übersicht der Ausnahmen:

| Python | Rust |
|---|---|
| `db()`, `_files`, `_stickers`, `_names`, `_avatars`, `_merges`, `_drafts`, `_bm`, `_agent`, `_hidden`, `_kv`, `_bgs` (Tabellen anlegen/erweitern) | `Db::open` → `db::init_schema` (alles beim Öffnen, in einer Datei) |
| `_lock` (Schloss) | `Db::lock()` (ein `Mutex` um die eine Verbindung; nicht über `.await` halten) |
| `_read_conn` | `Store::with_reader` (eigene Verbindung `mode=ro`, 30 s Wartezeit) |
| `_files_indexed` | `Store::is_indexed()` (pro Prozess, wird von `index_files` gesetzt) |
| `_keeper` | `Store::keeper` |
| `_bm_row` | `Store::bm_row` |
| `_norm` | `store::norm` |
| `_ts` | `util::iso_to_ts` |
| `_clamp_int`, `_bg_ref`, `_ui_default`, `_ui_norm` | `store/ui.rs` (`clamp_int`, `bg_ref`, `ui_default`, `ui_norm`) |
| `_migrate_chat`, `_migrate_ui_chat` | `store/merges.rs::migrate_chat`, `store/ui.rs::migrate_ui_chat` |

`history.py`: `ts`, `is_shaped_snap`, `_raw` → gleichnamige Funktionen in `history.rs`; `sync_pages` → `history::sync_pages` (async, allgemein über Seitenabruf; die drei Rückrufe `take`/`flush`/`job["pages"]` sind das Merkmal `PageSink`, weil sie in Python denselben Puffer teilen).

`compact.py`: `_free_bytes`, `_vacuum`, `_incremental` → `compact::free_bytes`, `vacuum`, `incremental`; `loop` → `compact::run` (Wartezeiten über `Timing` einstellbar, damit Tests nicht 30 Minuten warten).

### Tests (Stand Phase 1)

- `cargo test`: 33 Unit-Tests (`src/**`), `tests/http.rs` 7 Tests (Router ohne Netz, Binary starten, `--health`, Versions-Hash gegen Python), `tests/roundtrip.rs` 3 Tests (Store-Vergleich mit Wechsel Python → Rust → Python, Tabellen-Vergleich, Zeitlesen gegen `datetime.fromisoformat`). Letztere brauchen das Python des Dienstes (`CHATS_PYTHON`, Standard `/data/projects/.venv-chats/bin/python`) und werden sonst mit Hinweis übersprungen.
- `cd chats && pytest -q .` ohne `CHATS_RS_BIN`: 185 passed, 1 skipped (vorher genauso).
- `CHATS_RS_BIN=…/ida-chats pytest tests/test_chats.py::test_oberflaeche`: grün.
- `parity/probe_frontend.py` gegen laufendes Python und laufendes Rust: 103 Anfragen, einziger Unterschied ist die zufällige Grenze bei mehrteiligen Bereichsantworten.
- Kopie der lokalen `/data/chats.db` (alter Stand, 225 KB, mit `chat_stats_enabled` aus einer früheren Fassung): Rust öffnet sie, Python liest sie danach (`integrity_check` ok, Sprachnachrichten-Text da). Python und Rust verwerfen beim Start dieselben Statistik-Zeilen (`chat_msgs` ohne `snap` → leer), alle übrigen Zeilenzahlen sind gleich; Rust hat nur zusätzlich die (leeren) Tabellen, die Python erst beim ersten Gebrauch anlegt. Die Datei selbst wurde nicht verändert (nur Kopien).
- `ida-chats` startet, antwortet auf `health`, beendet sich bei SIGTERM sauber; `cargo build --release` läuft durch (Linker-Hinweis von `zig cc` ist harmlos).

## Routen


### Oberfläche und Middleware (main.py)

| Methode | Pfad | Python | Rust-Datei | Status | Bemerkung |
|---|---|---|---|---|---|
| GET | `/version` | main.py:131 (`frontend_ver`) | frontend.rs | getestet | `{"v": "<10 Hex>"}`, `cache-control: no-store` |
| GET | `/manifest.webmanifest` | main.py:135 (`manifest`) | frontend.rs | getestet | `application/manifest+json`, `no-cache`, Körper byte-gleich |
| GET | `/sw.js` | main.py:150 (`service_worker`) | frontend.rs | getestet | wird bei jeder Anfrage neu gelesen (wie Python) |
| GET | `/{path:path}` | main.py:154 (`spa`) | frontend.rs | getestet | `api/…` und `s/…` → 404 `{"detail":"Nicht gefunden"}`, sonst `index.html` mit `no-store` |
| * | `/s/{version}/shared/{css,fonts,js}/…, /s/{version}/…` | main.py:118-121 (Mounts) | frontend.rs | getestet | wie Starlette `StaticFiles`: ETag, Last-Modified, 304, Range (auch mehrere Bereiche), 405 `Allow: GET, HEAD`, 404 ohne Cache-Kopf; `public, max-age=31536000, immutable` |
| * | `/icons/…` | main.py:122 (Mount) | frontend.rs | getestet | wie oben, `public, max-age=86400` |
| * | `Zwischenschicht fresh_list` | main.py:82 | app.rs | getestet | `list_dirty()` vor und nach jeder ändernden Anfrage unter `/api/` (READ_ONLY wörtlich); der Listen-Cache selbst kommt in Phase 2 (`state.rs: ListState`) |
| GET | `/api/docs, /api/openapi.json` | main.py:79 (FastAPI-Beigabe) | – | Abweichung (gewollt) | entfallen (Plan 3.2): liefern in Rust 404 `{"detail":"Nicht gefunden"}` statt der Swagger-Seite |

### API (alle unter `/api/v1`, in der Reihenfolge, in der Python die Router einbindet)

| Methode | Pfad | Python | Rust-Datei | Status | Bemerkung |
|---|---|---|---|---|---|
| GET | `/api/v1/ida` | ida.py:247 (`ida_row`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| GET | `/api/v1/chats/ida/messages` | ida.py:257 (`ida_messages`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| POST | `/api/v1/chats/ida/read` | ida.py:269 (`ida_read`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| GET | `/api/v1/chats/ida/about` | ida.py:286 (`ida_about`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| GET | `/api/v1/avatar/ida` | ida.py:295 (`ida_avatar`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| PUT | `/api/v1/avatar/ida` | ida.py:312 (`put_ida_avatar`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| DELETE | `/api/v1/avatar/ida` | ida.py:323 (`delete_ida_avatar`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| GET | `/api/v1/ida/file` | ida.py:344 (`ida_file`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| POST | `/api/v1/chats/ida/upload` | ida.py:353 (`ida_upload`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| POST | `/api/v1/chats/ida/send` | ida.py:452 (`ida_send`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| POST | `/api/v1/ida/forward` | ida.py:502 (`ida_forward`) | src/ida.rs | getestet | `tests/test_ida.py` gegen Rust (zweiter Server mit IDA_URL) |
| GET | `/api/v1/untis` | untis.py:485 (`status`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| GET | `/api/v1/untis/schools` | untis.py:493 (`schools`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| PUT | `/api/v1/untis` | untis.py:516 (`connect`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| DELETE | `/api/v1/untis` | untis.py:534 (`disconnect`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| GET | `/api/v1/untis/chats` | untis.py:548 (`chats`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| GET | `/api/v1/untis/teachers` | untis.py:558 (`teacher_list`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| GET | `/api/v1/chats/untis:{key}/…` | untis.py:570 (`messages`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| POST | `/api/v1/chats/untis:{key}/…` | untis.py:582 (`read`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| GET | `/api/v1/chats/untis:{key}/…` | untis.py:614 (`about`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| GET | `/api/v1/avatar/untis:{key}` | untis.py:619 (`avatar`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| GET | `/api/v1/untis/file` | untis.py:659 (`file`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| POST | `/api/v1/chats/untis:{key}/…` | untis.py:685 (`send`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| POST | `/api/v1/chats/untis:{key}/…` | untis.py:697 (`upload`) | src/untis.rs | getestet | `tests/test_untis.py` gegen Rust (zweiter Server mit `UNTIS_TEST_HTTP=1`) |
| GET | `/api/v1/kept` | keep.py:589 (`list_kept`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| POST | `/api/v1/kept/{chat_id}` | keep.py:601 (`start`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| GET | `/api/v1/kept/{chat_id}/job` | keep.py:611 (`job`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| DELETE | `/api/v1/kept/{chat_id}` | keep.py:621 (`delete`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| GET | `/api/v1/chats/kept:{key}/…` | keep.py:658 (`messages`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| POST | `/api/v1/chats/kept:{key}/…` | keep.py:699 (`read`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| GET | `/api/v1/chats/kept:{key}/…` | keep.py:705 (`about`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| GET | `/api/v1/chats/kept:{key}/…` | keep.py:716 (`pins`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| GET | `/api/v1/avatar/kept:{key}` | keep.py:721 (`avatar`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| POST | `/api/v1/chats/{chat_id}/hide` | keep.py:734 (`hide`) | src/keep.rs | getestet | `tests/test_keep.py` (Ersatz-Beeper, beide Server) |
| POST | `/api/v1/chats/{chat_id}/igstories/{pk}/like` | igstories.py:345 (`put_like`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/igstories/challenge` | igstories.py:361 (`challenge`) | igstories.rs | getestet | nur Prüfung der Eingabe (422) über HTTP; Weitergabe an den Dienst wie `_forward`, nicht eigens getestet |
| GET | `/api/v1/igstories/status` | igstories.py:373 (`status`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/igstories/login` | igstories.py:407 (`login`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| PUT | `/api/v1/igstories/vpn` | igstories.py:413 (`put_vpn`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| DELETE | `/api/v1/igstories/vpn` | igstories.py:419 (`del_vpn`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/igstories/tray` | igstories.py:471 (`tray`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/igstories/viewed` | igstories.py:510 (`mark_viewed`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/igstories/avatar/{pk}` | igstories.py:525 (`avatar`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/igstories/user/{user_pk}` | igstories.py:540 (`user_stories`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/igstories/story/{pk}/like` | igstories.py:593 (`story_like`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/igstories/story/{pk}/reply` | igstories.py:599 (`story_reply`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/igstories/story/{pk}/save` | igstories.py:606 (`story_save`) | igstories.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/chats/{chat_id}/whatsapp` | whatsapp.py:441 (`chat_info`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/chats/{chat_id}/whatsapp/online` | whatsapp.py:522 (`online_history`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/whatsapp/chats` | whatsapp.py:549 (`status_chats`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/whatsapp/seen` | whatsapp.py:571 (`mark_seen`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/whatsapp/media/{name}` | whatsapp.py:585 (`media`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/whatsapp/status` | whatsapp.py:596 (`status`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/whatsapp/qr.svg` | whatsapp.py:613 (`qr`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/whatsapp/login` | whatsapp.py:625 (`login`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| POST | `/api/v1/whatsapp/logout` | whatsapp.py:637 (`logout`) | whatsapp.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/birthdays` | birthdays.py:171 (`birthdays`) | birthdays.rs | getestet | Python-Tests über HTTP auf beiden Servern, Vergleichslauf 6.2 |
| GET | `/api/v1/communities` | communities.py:107 (`list_communities`) | communities.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/health` | api.py:388 (`health`) | app.rs | getestet | `{"ok":true}`; HEAD und andere Methoden 405 wie FastAPI. Tests: `tests/http.rs` (`health_wie_python`), Vergleich `parity/probe_frontend.py` |
| POST | `/api/v1/chats/alive` | api.py:464 (`chats_alive`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/chats` | api.py:471 (`chats`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/chats/{chat_id}/messages` | api.py:908 (`messages`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/chats/{chat_id}/pins` | api.py:1088 (`message_pins`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/chats/{chat_id}/search` | api.py:1139 (`search_chat`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/bookmarks` | api.py:1263 (`bookmark_list`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/chats/{chat_id}/bookmarks` | api.py:1269 (`chat_bookmarks`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/bookmarks/{chat_id}/{msg_id}` | api.py:1276 (`bookmark_save`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| DELETE | `/api/v1/bookmarks/{chat_id}/{msg_id}` | api.py:1285 (`bookmark_delete`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/merges` | api.py:1380 (`merges`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PATCH | `/api/v1/merges/{grp}` | api.py:1399 (`merge_settings`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/merges` | api.py:1415 (`merge`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| DELETE | `/api/v1/merges/{grp}` | api.py:1446 (`unmerge`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/merges/dead` | api.py:1507 (`dead_merges`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/merges/replace` | api.py:1581 (`replace_dead_merges`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/ui` | api.py:1607 (`ui_get`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/ui` | api.py:1612 (`ui_put`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/bg/image` | api.py:1622 (`bg_image_put`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/bg/image/{bid}` | api.py:1635 (`bg_image_get`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| DELETE | `/api/v1/chats/{chat_id}/messages/{msg_id}` | api.py:1656 (`delete_message`) | api/send.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| POST | `/api/v1/chats/{chat_id}/send` | api.py:1693 (`send`) | api/send.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| POST | `/api/v1/korrektur` | api.py:1915 (`korrektur`) | api/korrektur.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` (Engines haiku/t5/aus, mit/ohne Vorfilter und Kontext) und `tests/diff_py.rs` (looks_ok, is_question, word_parts, with_qmark) |
| POST | `/api/v1/korrektur/stil` | api.py:1956 (`korrektur_stil`) | api/korrektur.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` (Engines haiku/t5/aus, mit/ohne Vorfilter und Kontext) und `tests/diff_py.rs` (looks_ok, is_question, word_parts, with_qmark) |
| POST | `/api/v1/korrektur/antwort` | api.py:1992 (`korrektur_antwort`) | api/korrektur.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` (Engines haiku/t5/aus, mit/ohne Vorfilter und Kontext) und `tests/diff_py.rs` (looks_ok, is_question, word_parts, with_qmark) |
| GET | `/api/v1/media` | api.py:2113 (`media`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/video` | api.py:2148 (`ig_video`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/image` | api.py:2178 (`image`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/chats/{chat_id}/messages/{msg_id}/react` | api.py:2292 (`react`) | api/send.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| DELETE | `/api/v1/chats/{chat_id}/messages/{msg_id}/react` | api.py:2300 (`unreact`) | api/send.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| POST | `/api/v1/chats/{chat_id}/archive` | api.py:2313 (`archive_chat`) | api/read.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| POST | `/api/v1/chats/{chat_id}/read` | api.py:2385 (`mark_read`) | api/read.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| GET | `/api/v1/pins` | api.py:2655 (`pins`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/chats/{chat_id}/pin` | api.py:2664 (`pin`) | api/read.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| POST | `/api/v1/chats/{chat_id}/unread` | api.py:2689 (`mark_unread`) | api/read.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| POST | `/api/v1/chats/{chat_id}/upload` | api.py:2764 (`upload`) | api/send.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| POST | `/api/v1/clientlog` | api.py:2855 (`client_log`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/drafts` | api.py:2863 (`draft_list`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/drafts` | api.py:2868 (`draft_save`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/stickers` | api.py:2874 (`sticker_list`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/stickers` | api.py:2879 (`sticker_add`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/stickers/check` | api.py:2892 (`sticker_check`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/stickers/{sid}` | api.py:2904 (`sticker_file`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| DELETE | `/api/v1/stickers/{sid}` | api.py:2911 (`sticker_del`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/chats/{chat_id}/messages/{msg_id}` | api.py:2924 (`edit`) | api/send.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| POST | `/api/v1/chats/{chat_id}/forward` | api.py:2957 (`forward`) | api/send.rs | getestet (Phase 2b) | Vergleich mit Python: `tests/routes_py.rs` → `tests/parity/routes_2b.py` (Antwort, Aufrufe an Beeper, Ereignisse) |
| GET | `/api/v1/chats/{chat_id}/dm` | api.py:3057 (`dm_of`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/chats/{chat_id}/about` | api.py:3070 (`about`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/avatar/{chat_id}` | api.py:3093 (`avatar`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/avatars` | api.py:3118 (`own_avatars`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/avatar/{chat_id}` | api.py:3124 (`put_own_avatar`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| DELETE | `/api/v1/avatar/{chat_id}` | api.py:3136 (`delete_own_avatar`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/stream` | api.py:3144 (`stream`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/link` | api.py:3226 (`link_preview`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/link/img` | api.py:3254 (`link_img`) | api/*.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/stats/enabled` | stats.py:753 (`list_enabled`) | src/stats.rs | getestet | `tests/test_stats.py` (beide Server) |
| PUT | `/api/v1/chats/{chat_id}/stats/enabled` | stats.py:759 (`chat_stats_enable`) | src/stats.rs | getestet | `tests/test_stats.py` (beide Server) |
| GET | `/api/v1/stats/overview` | stats.py:768 (`stats_overview`) | src/stats.rs | getestet | `tests/test_stats.py` (beide Server) |
| GET | `/api/v1/chats/{chat_id}/stats` | stats.py:876 (`chat_stats`) | src/stats.rs | getestet | `tests/test_stats.py` (Ersatz-Beeper, beide Server) |
| POST | `/api/v1/chats/{chat_id}/stats/sync` | stats.py:939 (`chat_stats_sync`) | src/stats.rs | getestet | `tests/test_stats.py::test_http_stats_sync` (beide Server) |
| POST | `/api/v1/chats/{chat_id}/schedule` | schedule.py:108 (`create`) | src/schedule.rs | getestet | `tests/test_schedule.py`, `test_chats.py::test_spaeter_senden_anlegen_aendern_loeschen` gegen Rust |
| GET | `/api/v1/scheduled` | schedule.py:138 (`list_scheduled`) | src/schedule.rs | getestet | `tests/test_schedule.py`, `test_chats.py::test_spaeter_senden_anlegen_aendern_loeschen` gegen Rust |
| PATCH | `/api/v1/scheduled/{sid}` | schedule.py:144 (`edit`) | src/schedule.rs | getestet | `tests/test_schedule.py`, `test_chats.py::test_spaeter_senden_anlegen_aendern_loeschen` gegen Rust |
| POST | `/api/v1/scheduled/{sid}/send` | schedule.py:170 (`send_now`) | src/schedule.rs | getestet | `tests/test_schedule.py`, `test_chats.py::test_spaeter_senden_anlegen_aendern_loeschen` gegen Rust |
| DELETE | `/api/v1/scheduled/{sid}` | schedule.py:188 (`remove`) | src/schedule.rs | getestet | `tests/test_schedule.py`, `test_chats.py::test_spaeter_senden_anlegen_aendern_loeschen` gegen Rust |
| GET | `/api/v1/transcript` | stt.py:206 (`transcript`) | src/stt.rs | getestet | `tests/test_stt.py` gegen Rust (Ereignisse über SSE, `conftest.BusTap`) |
| GET | `/api/v1/stt/cloud` | stt.py:231 (`cloud_models`) | src/stt.rs | getestet | `tests/test_stt.py` gegen Rust (Ereignisse über SSE, `conftest.BusTap`) |
| GET | `/api/v1/stt/local` | stt.py:245 (`local_status`) | src/stt.rs | getestet | `tests/test_stt.py` gegen Rust (Ereignisse über SSE, `conftest.BusTap`) |
| POST | `/api/v1/smartcopy` | smartcopy.py:194 (`smartcopy`) | src/smartcopy.rs | getestet | `tests/test_smartcopy.py` (Ersatz-IDA über `rust_with_env`, beide Server) |
| GET | `/api/v1/codes` | mailcodes.py:121 (`codes`) | src/mailcodes.rs | getestet | `tests/test_mailcodes.py::test_http_mailcodes_rust` (Ersatz-Mail-Dienst) |
| GET | `/api/v1/push` | push.py:425 (`push_key`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| POST | `/api/v1/push/subscribe` | push.py:430 (`subscribe`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| POST | `/api/v1/push/unsubscribe` | push.py:441 (`unsubscribe`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| GET | `/api/v1/prefs` | push.py:474 (`get_prefs`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| PUT | `/api/v1/prefs` | push.py:479 (`put_prefs`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| GET | `/api/v1/fcm` | push.py:510 (`fcm_status`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| PUT | `/api/v1/fcm/client` | push.py:518 (`fcm_put_client`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| PUT | `/api/v1/fcm/account` | push.py:526 (`fcm_put_account`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| DELETE | `/api/v1/fcm` | push.py:535 (`fcm_delete`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| GET | `/api/v1/fcm/client` | push.py:548 (`fcm_get_client`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| POST | `/api/v1/fcm/register` | push.py:557 (`fcm_register`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| POST | `/api/v1/fcm/unregister` | push.py:565 (`fcm_unregister`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| POST | `/api/v1/fcm/test` | push.py:573 (`fcm_test`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| GET | `/api/v1/mutes` | push.py:587 (`list_mutes`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| PUT | `/api/v1/chats/{chat_id}/mute` | push.py:592 (`set_mute`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| DELETE | `/api/v1/chats/{chat_id}/mute` | push.py:598 (`del_mute`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| GET | `/api/v1/autoread` | push.py:605 (`list_autoread`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| PUT | `/api/v1/chats/{chat_id}/autoread` | push.py:610 (`put_autoread`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| PUT | `/api/v1/nets/{net}/autoread` | push.py:619 (`put_net_autoread`) | src/push.rs | getestet | `tests/test_push.py`, `test_chats.py` (prefs/autoread) gegen Rust |
| GET | `/api/v1/org` | org.py:59 (`get_org`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/names` | org.py:68 (`get_names`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/chats/{chat_id}/name` | org.py:73 (`put_chat_name`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/chats/{chat_id}/vis` | org.py:89 (`put_chat_vis`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/nets/{net}/vis` | org.py:104 (`put_net_vis`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/labels` | org.py:131 (`add_label`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/labels/{lid}` | org.py:152 (`rename_label`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| DELETE | `/api/v1/labels/{lid}` | org.py:165 (`del_label`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| PUT | `/api/v1/labels/{lid}/chats/{chat_id}` | org.py:182 (`label_chat`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| GET | `/api/v1/merges/suggestions` | org.py:296 (`merge_suggestions`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/merges/suggestions/dismiss` | org.py:312 (`dismiss_suggestion`) | org.rs (Phase 2) | fertig (Phase 2a, `tests/diff_py.rs`) |  |
| POST | `/api/v1/export` | export.py:298 (`start`) | src/export.rs | getestet | `tests/test_export.py` (Ersatz-Beeper, beide Server) |
| GET | `/api/v1/export/{jid}` | export.py:312 (`status`) | src/export.rs | getestet | `tests/test_export.py` (beide Server) |
| GET | `/api/v1/export/{jid}/file` | export.py:320 (`file`) | src/export.rs | getestet | `tests/test_export.py` (beide Server) |

## Hintergrund-Loops (`lifespan`, main.py:43)

| Loop | Bedingung | Rust | Status |
|---|---|---|---|
| `live.loop` | immer | `live::run` (`src/live.rs`) | getestet (Phase 2b; startet in `main.rs`, wird beim Beenden abgebrochen; Live-Kanal nur mit `LIVE_WS`; Tests `tests/live.rs`, Live-Abgleich in `routes_2b.py`) |
| `ida.loop` | immer | `ida::run` | gebaut |
| `untis.loop` | immer | `untis::run` | gebaut |
| `schedule.loop` | immer | `schedule::run` | gebaut (Test `test_schedule.py` auf beiden Servern) |
| `mailcodes.loop` | immer | `mailcodes::run` | gebaut |
| `stats.startup_loop` | `archive_poll_s > 0` | `stats::startup` | gebaut |
| `igstories.loop` | `igstories_url` gesetzt | `igstories::run` | gebaut (sofort ein Abgleich, dann alle 60 s) |
| `whatsapp.loop`, `whatsapp.typing_loop` | `whatsapp_url` gesetzt | `whatsapp::run`, `whatsapp::typing_run` | getestet (Live-Ereignisse in `test_whatsapp.py::test_http_*` kommen vom Takt) |
| `compact.loop` | immer | `compact::run` | **fertig** (startet in `main.rs`, wird beim Beenden abgebrochen) |

## `python_only`-Tests

58 Tests sind markiert (Stand nach Phase 5); ihre Gegenstücke stehen bei den Phasen unten. Der Umschalter `CHATS_RS_BIN` ist in `chats/tests/conftest.py` eingebaut (Marker `python_only` ist dort registriert).
Ohne Variable ändert sich nichts (alle Python-Tests laufen wie vorher: 185 passed, 1 skipped vor und nach dem Umbau der conftest).
Mit Variable laufen die Tests gegen das Binary; solange die Routen aus Phase 2 bis 5 fehlen, schlagen die meisten fehl (erwartet).
Welche Tests Python-Interna anfassen (`monkeypatch` auf `app.*`, direkte Aufrufe von `store.*`), wird beim jeweiligen Modul markiert und hier mit ihrem Rust-Gegenstück eingetragen.
Nur belegt: `CHATS_RS_BIN=… pytest tests/test_chats.py::test_oberflaeche` (Oberfläche, Manifest, sw.js, Icons, health).

## Offen

- Phase 6 (neue Funktionen nur in Rust) und die Umstellung (Plan Abschnitt 9). Alle Routen und Loops aus Phase 1 bis 5 sind gebaut.
- `fresh_list` im Test-Umschalter: Die autouse-Fixture `fresh_list` der conftest ruft `api.list_dirty()` (Python-Objekt) auf und wird mit `CHATS_RS_BIN` übersprungen. Phase 2 braucht dafür einen Weg, den Listen-Cache des Rust-Servers zwischen Tests zu leeren (z. B. eine Anfrage `POST /api/v1/…` wird ohnehin als Änderung gezählt und macht die Liste ungültig).
- `Frontend` fehlt ein Verzeichnis (`css`, `fonts`, `js/ui`): Python wirft erst bei der ersten Anfrage einen Fehler (500), Rust antwortet 404 für Dateien darunter. Praktisch ohne Bedeutung (das Image enthält alle Ordner).

## Gewollte Abweichungen

- `/api/docs` und `/api/openapi.json` entfallen (Plan 3.2).
- **Datenbank-PRAGMAs:** Python setzt keine (Journal-Modus `delete`, kein WAL, `busy_timeout` 5 s wie `sqlite3.connect`-Standard); Rust setzt ebenfalls keine, entgegen dem Wortlaut des Plans („z. B. WAL“): WAL würde die Datei dauerhaft umstellen und Pythons Rückweg und die Sicherungsskripte ändern.
- **Tabellen beim Start:** Python legt die Tabellen der Module erst beim ersten Gebrauch an, Rust beim Öffnen (alle, ein Ort). Der Inhalt ist gleich (Test `tabellen_wie_python`); eine von Rust geöffnete Datenbank hat also ggf. leere Tabellen mehr. Die Statistik-Migration (`snap`, `raw`, `schema_v`) läuft deshalb beim Start statt beim ersten Statistik-Aufruf; sie verwirft nur, was Python an derselben Stelle auch verworfen hätte.
- **Zeitzone:** `util::iso_to_ts` und `history::ts` lesen Zeiten ohne Zeitzone als UTC (Python: Ortszeit des Prozesses). Der Dienst läuft im Container in UTC, dort ist beides gleich.
- **Zahlen in JSON-Spalten:** Python schreibt sehr große/kleine Gleitkommazahlen mit `e+16`, serde mit `e16`; beides liest Python wie Rust gleich zurück. Kommt in `msgs.files`, `bookmarks.msg` praktisch nicht vor.
- **Fehler:** Wo Python in `store.py` mit einer Ausnahme scheitert (z. B. `save_drafts` mit `at: "abc"`), gibt Rust `StoreError::Invalid` zurück; der Handler macht daraus wie Python eine 500 ohne Text (`ApiError::internal`).
- **Logformat:** `tracing` mit Zeitstempel, Stufe, Modul und Text (ähnlich dem Python-Format, nicht Zeichen für Zeichen gleich). Keine Zugriffsprotokolle von uvicorn.
- **`FRONTEND_DIR`-Standard:** Python rechnet ihn aus dem Ort der Quelldatei (`/app/frontend` im Image). Das Rust-Binary kennt den nur beim Bauen; es nimmt der Reihe nach `<Repo>/frontend` (Bauverzeichnis), `<Programm>/../frontend`, `<Programm>/../../frontend`, `./frontend`, `../frontend` – den ersten, in dem `chats/` liegt. Für `Dockerfile.rs` (Abschnitt 9) trotzdem `FRONTEND_DIR` oder `WORKDIR /app/chats` setzen.
- **Bus:** `bus.rs` nutzt wie Python eine Warteschlange (100) je Abonnent (`mpsc`) und wirft volle Abonnenten raus; das `broadcast` aus der Tabelle im Plan kann das nicht (es würde langsame Abonnenten Nachrichten verlieren lassen, statt sie zu verwerfen).
- **Routenzahl:** Der Plan nennt „~190 Endpunkte“; gezählt sind 161 Routen in den Routern (alle `@router.get/post/put/delete/patch`, geprüft ohne weitere Dekoratoren wie `head`/`api_route`/`websocket`) plus 4 in main.py plus 5 Mounts.
- **Server-Start:** `ida-chats --health [Port]` ist neu (Healthcheck ohne `curl`/Python), außerdem `--host`/`--port` für Tests; ohne Angaben wie Python: 0.0.0.0:8000.

## Wissen für Phase 2

- `Store`-Methoden sind **blockierend**: im Handler `tokio::task::spawn_blocking` benutzen (`state.store.clone()` ist ein `Arc<Store>`). Nichts davon über `.await` festhalten.
- Andere Module greifen wie in Python direkt auf die Datenbank zu: `state.store.db.lock()` gibt die `rusqlite::Connection` (Schloss = `store._lock`). Die Tabellen aller Module sind schon angelegt.
- Neue API-Routen in `app.rs` mit `any(handler)` und `method_guard` bauen, weil FastAPI für `@router.get` kein HEAD annimmt und bei falscher Methode `405 {"detail":"Method Not Allowed"}` mit `Allow` liefert (axum macht aus `get` automatisch auch HEAD).
- `AppState.list` (`ListState`) hat schon `list_dirty()` und die Generation; der Listen-Cache und `_snap` aus api.py kommen dazu.
- Eingaben für `Store`: Nachrichten und Dateien sind `serde_json::Value` mit den Schlüsseln aus Python (`id`, `at`, `text`, `files`, `kind`, `src`, …); Ausgaben wie `recall` sind serde-Strukturen mit denselben Feldnamen.
- `history::sync_pages` erwartet einen Seitenabruf `FnMut(String) -> Future<Result<Value, E>>` und ein `PageSink` (für `keep`/`stats`).
- Statistik: `ida_stats` hängt schon als Pfad-Abhängigkeit am Server (von `src/stats.rs` direkt über `compute_from_wire`/`overview_from_wire` aufgerufen, gleiches Wire-Format wie `stats_rs.py`).
- Die Python-Vergleichswerkzeuge: `chats/server/tests/parity/ops.py` (Store-Vergleich; neue Store-Funktionen dort eintragen) und `chats/server/parity/probe_frontend.py` (Oberfläche gegen zwei laufende Server).
- Toolchain: `rustfmt.toml` im Server-Ordner (`max_width = 160`); `cargo clippy --all-targets -- -D warnings` ist sauber.

## Messwerte (Abschnitt 6.4), Stand 05.12.2026

`server/parity/perf.py` (Release-Binary, dieselben Ersatz-Server und Start-Datenbank wie `compare.py`; 200 Anfragen nacheinander, dazu 400 mit 8 gleichzeitig):

| Server | RAM Leerlauf | RAM danach | /chats Median / p95 | /chats/1/messages Median / p95 | messages, 8 gleichzeitig |
|---|---|---|---|---|---|
| Python | 69 MB | 70 MB | 6.6 / 10.6 ms | 9.2 / 11.4 ms | 159 Anfragen/s |
| Rust | 13 MB | 24 MB | 2.0 / 3.0 ms | 3.5 / 5.1 ms | 361 Anfragen/s |

Der Ersatz-Beeper (Python-Thread-Server) bremst beide; der echte Abstand dürfte größer sein.

## Vergleichslauf 6.2 und echte Datenbank 6.3, Stand 05.12.2026

- **6.2** `server/parity/compare.py`: jetzt **203 Anfragen** (jede GET-Route mindestens einmal, dazu alle früheren), **0 abweichend**. Maskiert: der Push-Schlüssel (VAPID), den jede Seite beim ersten Aufruf zufällig erzeugt.
- **6.3** `server/parity/realdb.py <chats.db>`: Stichprobe der echten `chats.db` vom Server (Schema vollständig, je Tabelle bis 80 der neuesten Zeilen; große Dateien und das Ida-Profilbild weggelassen; Original nur lesend geöffnet, Stichprobe danach im Container gelöscht). Python, Rust und Python nach Rust liefern bei 27 Anfragen dieselben Antworten. Rust ändert die Datei genauso wie Python (Beeper-Sammelchats übernommen, Statistik-Speicher); Unterschiede nur bei `computed_at` (Zeitpunkt der Berechnung) und der Schlüssel-Reihenfolge in `kv.chat_ro` (Inhalt gleich). `user_version` und Schema unverändert. Wichtig fürs Skript: 3 s nach dem Start warten, sonst Wettlauf mit dem ersten Abgleich im Hintergrund (beide Server).
- Einstellungen: Python `Settings` und Rust `config.rs` haben genau dieselben Felder (geprüft).

## Umstellung (Plan Abschnitt 9) – vorbereitet, nicht scharf

- **`chats/Dockerfile.rs`**: Stage 1 `rust:1-slim-bookworm` (passt zur glibc des Laufzeit-Images) baut `chats/server` mit `chats/rust` und eingebettetem `chats/app/snapdb.ps1`; Stage 2 `debian:bookworm-slim` mit `tini`, `ffmpeg`, `ca-certificates`, Oberfläche wie im Python-Image, Nutzer `ida` (1000), `/data`, Port 8000, Healthcheck `ida-chats --health 8000`. Docker gibt es in der Entwicklungsumgebung nicht: geprüft wurde, dass genau die kopierten Dateien mit `cargo build --locked` bauen und das Programm mit `FRONTEND_DIR` Oberfläche, API und Healthcheck liefert.
- **Vorschlag für den Workflow** (noch nicht eingetragen): in `.github/workflows/docker-publish.yml` in der Matrix des Jobs `image` eine Zeile neben `chats`:
  ```yaml
          - { name: chats-rs, dockerfile: chats/Dockerfile.rs, image: "ghcr.io/${{ github.repository_owner }}/ida-chats-rs" }
  ```
  und den Job `chats-rs-test` aus dem Abschnitt unten (in `needs` von `image` aufnehmen).
- **Umschalten auf dem Server:** Die Server-Compose (`/opt/stacks/ida-pa/docker-compose.yml`, geprüft 05.12.2026) nimmt für `chats` das Image aus `CHATS_IMAGE` und hat weder `command` noch `healthcheck` noch `user` – das Rust-Image bringt beides selbst mit. Also nur in der Server-`.env` `CHATS_IMAGE=ghcr.io/l8tenever/ida-chats-rs:latest` setzen und `up` (gleiches Volume `chats-data`, gleiche Variablen; Rust kennt genau dieselben Einstellungen wie Python).
- **Vorher sichern:** `chats.db` (~3,9 GB) nicht mit `cp` im laufenden Betrieb kopieren (Journal-Modus `delete`), sondern im laufenden Container mit Pythons `sqlite3`-`backup()` in eine zweite Datei im Volume, oder `chats` kurz stoppen und dann kopieren. Vorher mit `df` prüfen, ob im Volume Platz für eine zweite Kopie ist.
- **Rückweg:** `CHATS_IMAGE` aus der `.env` nehmen (Standard ist `ida-chats:latest`), `up`. Die Datenbank bleibt gleich (6.3), Python liest sie nach Rust ohne Unterschied.
- **Proxy-Header:** Python startet mit `--proxy-headers`, Rust hat dafür nichts. Der Python-Code wertet weder Client-Adresse noch `X-Forwarded-*` aus (geprüft per grep: kein `request.client`, `url_for`, `forwarded`), es fehlt also nichts.
- `.dockerignore` im Repo-Root schließt nichts aus, was `Dockerfile.rs` braucht (nur `*.db`, Tests, `.git` …).

## Vorschlag für die CI (nur als Text, nicht in `.github/workflows/`)

```yaml
  chats-rs-test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with: { components: "clippy, rustfmt" }
      - uses: Swatinem/rust-cache@v2
        with: { workspaces: "chats/server" }
      - uses: actions/setup-python@v5
        with: { python-version: "3.12" }
      - run: pip install -r chats/requirements.txt -r chats/requirements-dev.txt
      - run: cd chats/server && cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked
        env: { CHATS_PYTHON: python }
      - run: cd chats/server && cargo build --locked --release
      - run: cd chats && CHATS_RS_BIN=$PWD/server/target/release/ida-chats pytest -m "not python_only"
```


## Phase 2b (fertig)

Gebaut: `api/send.rs` (delete_message, send mit Erwähnungen/`by`/`src`/`want_id`, `_bind_sent` direkt und im Hintergrund, react, unreact, upload mit ffmpeg → Ogg/Opus, send_attachment, edit, forward), `api/read.rs` (archive, archive_chat, mark_read mit `_read_hold`, beeper_read über Beeper-Sammelchats, read_chat mit Snapchat-Öffnen/Park-Chat/Snaps nachladen, pin, mark_unread), `api/korrektur.rs` (fix_options 30 s, looks_ok, is_question, with_qmark, word_parts, fix_haiku, fix_t5, stil, antwort), `spell.rs`, `live.rs`; dazu `difflib::opcodes`/`ratio_with`, `util::py_repr`/`py_str_any`/`py_isupper`/`py_islower`, `Store::{pref_str, has_subs, autoreads, net_autoreads, autoread_of}`, `api::{multipart_form, lax_bool}`, `Rest::upload`.

- Wörterbücher: Wortlisten von pyspellchecker 0.9.1 unverändert eingebettet (`chats/server/resources/spell/de.json.gz` sha256 `79cacd2a28fa6de9089f12ffaf11c5356353ea08a1f95f078218f1e5947a9414`, `en.json.gz` sha256 `2474a48af86fd81dccea9edd0bba6cd36dd2ecedc0ae217cefcb233bba28613c`), beim ersten Gebrauch geladen. Bei einer neuen pyspellchecker-Version die beiden Dateien neu kopieren.
- Text zerlegen (WORD, SKIP, `re.split(r"(\s+)")`, Satzende) ist von Hand nach Pythons Unicode-`\w`/`\s`/`\d` gebaut, nicht mit Rusts `regex` (dort weichen `\w` und `\s` ab).
- Tests: `tests/routes_py.rs` (126 Vergleiche Python ↔ Rust in 6 Dienst-Paaren gegen `FakeBeeper` aus `chats/tests/conftest.py` und einen IDA/T5-Ersatz: 0 Abweichungen), `tests/diff_py.rs` (+2: Korrektur-Funktionen, ~7 300 Fälle; `repr`), `tests/live.rs` (3), Unit-Tests in `send.rs`, `korrektur.rs`, `live.rs`, `difflib.rs`, `spell.rs`.
- `CHATS_RS_BIN=…/ida-chats pytest tests/test_chats.py -k "senden_und_antworten or reagieren or anpinnen or bearbeiten_und_weiterleiten or archivieren or test_korrektur or geloeschtes_bleibt"`: grün (8). Phase-2a-Vergleich `parity/compare.py`: unverändert 154 Anfragen, nur die 2 bekannten Phase-3-Abweichungen.

### Hooks (`src/hooks.rs`), die spätere Phasen füllen

| Hook | Python | Phase | Verhalten bis dahin |
|---|---|---|---|
| `igstories_reply` | `igstories.reply` (send, Antwort auf Story) | 5 | **gebaut** (`src/igstories.rs`) |
| `stats_on_chat_activity`, `stats_auto_schedule` | `stats.on_chat_activity`, `stats.auto_schedule` (send, upload, live) | 4 | **gebaut** (`src/stats.rs`) |
| `keep_auto_schedule` | `keep.auto_schedule` (live) | 3 | **gebaut** (`live` ruft `keep::auto_schedule` direkt) |
| `mailcodes_from_chats` | `mailcodes.from_chats` (live) | 4 | **gebaut** (`src/mailcodes.rs`; noch ohne eigenen Rust-Test, Python: `test_from_chats`) |
| `untis_read`, `untis_deliver` | `untis.read`, `untis.deliver` (mark_read, forward) | 3 | **gebaut** (`src/untis.rs`) |
| `ida_read`, `ida_forward` | `ida.ida_read`, `ida.client().post`/`ida.start` (mark_read, forward) | 3 | **gebaut** (`src/ida.rs`) |
| `push_dismiss`, `push_new_note`, `push_send` | `push.dismiss`, `push.new_note`, `push.send` (mark_read, live) | 4 | **gebaut** (`src/push.rs`) |

`push.prefs()["snap_seen"]`, `push.has_subs`, `push.autoreads`/`net_autoreads`/`autoread_of`, `push.mutes`/`muted` lesen die Tabellen schon jetzt direkt (`store/kv.rs`), weil sie das Verhalten von read/live bestimmen.

### python_only-Tests aus 2b und ihr Rust-Gegenstück

| Python-Test | Rust |
|---|---|
| `test_chats.py::test_von_agent_gesendet_wird_markiert`, `test_gesendete_nachricht_bekommt_echte_id` | `routes_py.rs` (send mit `by`/`src`/`want_id`, 422 bei `src`) |
| `test_chats.py::test_bild_und_sprachnachricht_senden`, `test_sprachnachricht_nicht_umgewandelt_wird_nicht_gesendet`, `test_upload_abgelehnt_steht_im_log`, `test_to_ogg_mit_echtem_ffmpeg` | `routes_py.rs` (Hochladen: Bild, Sticker, Ogg, WebM ohne ffmpeg → 422); ffmpeg selbst fehlt auf diesem Rechner (Python überspringt dort ebenso) |
| `test_chats.py::test_korrektur_adds_question_mark_without_ai`, `test_question_mark_added`, `test_korrektur` | `routes_py.rs` (Korrektur-Phasen), `diff_py.rs::test_question_mark_added` |
| `test_chats.py::test_gruppe_lesen_ein_fehler_haelt_die_anderen_nicht_auf` | `routes_py.rs` (Gruppe aus Chat 1 + `untis:abc`: Chat 1 wird gelesen, danach 404) |
| `test_chats.py::test_live_meldet_geaenderten_chat` | `routes_py.rs` Phase „live“ (Ereignis `chat` mit `new`/`unread` gleich) |
| `test_chats.py::test_snap_oeffnen`, `test_snap_nur_per_knopf`, `test_beeper_sammelchat_ueber_die_chats_dahinter_lesen` | `routes_py.rs` (Snapchat mit `snap_seen=button`, Öffnen in Beeper Desktop samt Park-Chat nach 4 s; Beeper-Sammelchat 9 mit ungelesenem, gelesenem und verschwundenem Teil → nur `POST /v1/chats/11/read`) |
| `test_live_ws.py` (alle 5) | `live.rs` (Unit: Meldungen, Abstände, ws_url) und `tests/live.rs` (Verbinden, Drosselung) |

Die Markierung `@pytest.mark.python_only` in den Python-Tests steht noch aus (Python-Dateien wurden in 2b nicht angefasst).

### Abweichungen und Offen (2b)

- **Fehlerliste bei 422:** Rust meldet wie in 2a nur den ersten Fehler (pydantic alle). Statuscode und erster Eintrag sind gleich.
- **Live-Kanal-Keepalive:** wie `websockets` alle 25 s Ping, ohne Pong binnen 20 s Abriss; Fehlertexte im Log heißen anders (tungstenite statt websockets).
- **Zeit:** `_read_hold` und `t0` beim Senden nehmen die injizierbare Uhr (`now(st)`), Python `time.monotonic()`/`time.time()`; nach außen gleich.
- **Python-Ausnahmen bei kaputten Beeper-/IDA-Antworten** (kein Objekt, Text kein Text) werden wie in Python zur 500; nur stichprobenartig nachgebaut, wo der Code sie direkt auslöst.
- Phase-3-Routen mit eigener Python-Quelle (`/chats/untis:…/read`, `/chats/ida/…` usw.) antworten weiter 501, Python ohne WebUntis/IDA 404 – nicht Teil von 2b und nicht verglichen.

## Phase 2a (Zwischenstand)

Gebaut: `mcp.rs`, `beeper.rs`, `api/{mod,shape,list,messages,merges,media,misc,link,cache}.rs`, `org.rs`, `communities.rs`, `groupav.rs`, `difflib.rs`, `pyhtml.rs`, `hooks.rs`.
Vergleichslauf `parity/compare.py`: 154 Anfragen, nur 2 Abweichungen (beide Phase 3: `ida:`-Quelle bei /media, PUT /avatar/ida).


## Abgleich 6.1 (Python-Tests gegen das Rust-Binary), Stand 05.12.2026

Aufruf aus `chats/`: `CHATS_RS_BIN=$PWD/server/target/debug/ida-chats pytest -m "not python_only" tests/test_chats.py tests/test_dm.py tests/test_edits.py tests/test_edit_rule.py tests/test_last_shown.py tests/test_groupav.py tests/test_live_ws.py tests/test_ida.py`

- **Stand nach Phase 5:** `CHATS_RS_BIN=… pytest -m "not python_only"` (alle Testdateien): **151 grün, 0 rot**, 1 übersprungen (ffmpeg fehlt). Python ohne Variable: 208 grün, 2 übersprungen. 58 Tests sind `python_only`.
- Früher: Ergebnis aller Testdateien gegen Rust: 146 grün, 14 rot – die roten gehören nur zu noch nicht umgezogenen Modulen (`test_igstories` 6, `test_whatsapp` 8). `test_smartcopy.py` startet unter Rust per `rust_with_env(ida_url=…)` einen eigenen Server; `test_mailcodes.py`: `test_check`/`test_from_chats` sind `python_only`, dafür `test_http_mailcodes_rust`. `test_stats.py`: die zwei Tests mit Monkeypatch auf `api.fetch_messages` sind `python_only`, ihre Gegenstücke `test_http_stats_*` laufen über den Ersatz-Beeper (`fake.chat_msgs`) auf beiden Servern. `test_export.py` genauso: `test_http_export_*` über `fake.chat_msgs` (mehrere Seiten) und `fake.chat_meta`. Früher: 82 grün, 0 rot. Die 4 roten gehören zu späteren Phasen: `test_bild_und_sprachnachricht` (stt, Phase 4), `test_spaeter_senden_anlegen_aendern_loeschen` (schedule, Phase 4), `test_automatisch_gelesen_pro_app` und `test_prefs_keys_roundtrip` (push, Phase 4).
- 28 Tests sind jetzt mit `python_only` markiert, weil sie Python-Innereien ersetzen (`monkeypatch.setattr(api, "rest_get" | "fetch_messages" | "rest_chats" | …)`, `bus.subscribe()`, `api.RANGE_CHUNK`). Gegen Rust konnten sie nie laufen.
  **Offen:** Für diese Fälle fehlen noch Rust-Gegenstücke (am besten über den Ersatz-Beeper in `conftest.py` statt über Monkeypatch): Merges, `about`, Lesezeichen, `chats/alive`, Pins mit lokaler ID, angepinnte Nachrichten, Sammelchat aufteilen, tote Zusammenführungen, Lesen über Geräte, WhatsApp-Kanal/nur lesen, Communities, Range mit kleinem `RANGE_CHUNK`, Bearbeiten abgelehnt.
- Neu: `conftest.rust_with_env(client, **env)` startet für einen Test einen zweiten Rust-Server mit geänderten Einstellungen (gleiche chats.db) – so laufen Tests, die in Python `get_settings()` umbiegen, auch gegen Rust (`test_ida.py`).
- `keep`: `stats.mark_dirty`/`touch_known_at` sind als reines SQL schon in `keep.rs` (`stats_mark_dirty`, `stats_touch_known_at`); Die `stats_*`-Hooks rufen jetzt `src/stats.rs` (Statistik-Zeilen in `chat_msgs`, `refresh_if_complete`, `auto_schedule`, `invalidate_overview`).

## Gewollte Abweichungen

- `UNTIS_TEST_HTTP=1` (nur für Tests): `127.0.0.1:<port>` gilt als Untis-Server, Verbindung über http. Python biegt dafür in den Tests `untis.HOST` und `untis.base_url` um; im Betrieb ist die Variable nie gesetzt.
- `untis_login` wird mit `ensure_ascii=False` gespeichert (Python: `json.dumps` mit `\uXXXX`). Beide lesen beides.
- Web Push meldet sich nach RFC 8292 an (`Authorization: vapid t=…, k=…`), Python (pywebpush mit `Vapid01`) mit dem älteren Entwurf (`WebPush …` + `Crypto-Key`). Beide nehmen die Push-Dienste an, die Verschlüsselung (aes128gcm) ist gleich.
- `test_stt.py`: `test_dauert_es_laenger_heisst_es_noch_in_arbeit` und `test_umwandeln_laeuft_nach_verlassen_des_chats_weiter` sind `python_only` (sie setzen `stt.WAIT_S` herunter). **Offen:** Rust-Gegenstück für „pending“ nach WAIT_S.

## Phase 4/5: snapdb, igstories, whatsapp, birthdays (Stand 05.12.2026)

Gebaut: `src/snapdb.rs`, `src/igstories.rs`, `src/whatsapp.rs`, `src/birthdays.rs`, dazu `src/valid.rs` (pydantic-Nachbau für JSON-Körper und Abfrageparameter). Die Hooks `snapdb_*`, `igstories_*` und `whatsapp_apply_list` bekommen jetzt den Server-Zustand (`&Shared`) und rufen die Module.

- **snapdb:** SSH über `russh` (ohne aws-lc, mit `ring`) und `russh-sftp`. Host-Schlüssel wird wie in Python (`known_hosts=None`) immer angenommen, Anmeldung mit Passwort. Zeitgrenzen wie Python: 8 s Verbindung, 30 s Befehl, 45 s insgesamt. Das Skript `snapdb.ps1` ist per `include_str!("../../app/snapdb.ps1")` eingebettet (eine Quelle; **beim Wegfall von `chats/app/` mit umziehen**) und wird einmal pro Ziel per SFTP hochgeladen. Test `tests/snapdb_ssh.rs` spielt mit einem russh-Server die ganze Strecke durch (Anmeldung, Upload, Befehle, Merken, falsches Passwort). **Nicht getestet:** gegen das echte Windows-OpenSSH und PowerShell.
- **igstories:** `tests/test_igstories.py::test_http_*` mit Ersatz-Dienst `FakeIg` (echter HTTP-Server) und `fake.chat_list` auf beiden Servern; Einmischen beim Blättern in `tests/igstories.rs`.
- **whatsapp:** `tests/test_whatsapp.py::test_http_*` (Ring, online, gesehen, Medien, Liste „Status“, Online-Zeiten, Anmeldung, live presence/delivered/typing über SSE). Unter Rust gleichen die Takte selbst ab (offene App → alle 3 s, „schreibt“ per Long-Poll). **Nicht über HTTP getestet:** Meldung „schreibt …“ aufs Handy (`notify_typing`, Python: `test_typing_push`) und das Auffrischen des Online-Status in der gemerkten Chatliste (`test_snapshot_refreshes_presence`).
- **birthdays:** `tests/test_birthdays.py::test_http_*` mit Ersatz-Dienst google; die Zuordnung (`match`) als Unit-Tests in `birthdays.rs` mit den Fällen aus Python.
- Neu in `conftest.py`: `fake.chat_list` (Antwort von `/v1/chats` statt der fünf Standard-Chats). `clean_tables` in `test_igstories.py` hängt jetzt am `client`, damit `store.db()` unter `CHATS_RS_BIN` dieselbe chats.db öffnet wie der Server.

### Gewollte Abweichungen (Phase 4/5)

- **snapdb:** `asyncssh` → `russh`. Raum-IDs werden streng geprüft (`\A…\z`, Python `$` ließe einen abschließenden Zeilenumbruch durch), Nachrichten-IDs nur ASCII-Ziffern (Python `isdigit()` nimmt auch andere Ziffern). Beides geht in die Befehlszeile auf dem Windows-PC.
- **snapdb/whatsapp/igstories:** Zeitstempel der Zwischenspeicher über die injizierbare Uhr statt `time.monotonic()`; nach außen gleich.
- **birthdays:** `casefold()` ist für die abweichenden Fälle (ß, ẞ, ς, ſ, Ligaturen, İ) von Hand nachgebaut, sonst `to_lowercase`.
- **whatsapp:** Online-Zeiten (`online`, `untracked`) kommen immer als Gleitkommazahlen (Python mischt `int` und `float`); JSON-Werte sind gleich groß.
- **Fehlertexte mit Python-Klassennamen** (`Instagram-Dienst nicht erreichbar: ConnectError`): Rust nennt `ConnectError`, `ReadTimeout` oder `RemoteProtocolError`, je nach reqwest-Fehler.

## Neu in Rust

Funktionen ohne Gegenstück in Python (Plan, Phase 6). Sie stehen in `NEW_ROUTES` (`routes_table.rs`), haben eigene Rust-Tests und fehlen im Vergleichslauf.

| Route | Funktion | Test |
|---|---|---|
| `GET /api/v1/korrektur/zusammenfassung` | `korrektur::zusammenfassung_da`: `{zusammenfassung: true}`, wenn IDA verbunden ist | `tests/http.rs::neue_nachrichten_zusammenfassen` |
| `POST /api/v1/korrektur/zusammenfassung` | `korrektur::zusammenfassung`: neue Nachrichten → Überblick, Punkte, offene Fragen | ebenda |
| `GET /api/v1/flags` | `flags::get_flags`: Chats in „Später antworten“ und „Warte auf Antwort“ | `tests/http.rs::spaeter_antworten_und_warten` |
| `PUT /api/v1/chats/{chat_id}/flag` | `flags::put_flag`: `{kind: later\|wait\|""}` setzt oder nimmt heraus, meldet `{type: flags}` | ebenda |
| `GET /api/v1/contacts/links` | `birthdays::contact_links_route`: Google-Kontakt je Einzelchat `{on, items: [{name, resource, chats}]}` für „Kontakt bearbeiten“ (Tool `google_kontakte_liste`, 6 h Cache) | `birthdays.rs::kontakt_links` |
