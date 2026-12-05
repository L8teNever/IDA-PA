# IDA Chats in Rust – Routen und Stand

Gepflegt vom Umbau nach `docs/CHATS-RUST-PLAN.md` (Abschnitt 8). Stand: **Phase 1 fertig**, **Phase 2a in Arbeit** (Lese-Teil der Kern-API; Zwischenstand siehe unten „Phase 2a“). Phase 2b bis 6 sind offen.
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
| GET | `/api/v1/ida` | ida.py:247 (`ida_row`) | ida.rs (Phase 3) | offen |  |
| GET | `/api/v1/chats/ida/messages` | ida.py:257 (`ida_messages`) | ida.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/ida/read` | ida.py:269 (`ida_read`) | ida.rs (Phase 3) | offen |  |
| GET | `/api/v1/chats/ida/about` | ida.py:286 (`ida_about`) | ida.rs (Phase 3) | offen |  |
| GET | `/api/v1/avatar/ida` | ida.py:295 (`ida_avatar`) | ida.rs (Phase 3) | offen |  |
| PUT | `/api/v1/avatar/ida` | ida.py:312 (`put_ida_avatar`) | ida.rs (Phase 3) | offen |  |
| DELETE | `/api/v1/avatar/ida` | ida.py:323 (`delete_ida_avatar`) | ida.rs (Phase 3) | offen |  |
| GET | `/api/v1/ida/file` | ida.py:344 (`ida_file`) | ida.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/ida/upload` | ida.py:353 (`ida_upload`) | ida.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/ida/send` | ida.py:452 (`ida_send`) | ida.rs (Phase 3) | offen |  |
| POST | `/api/v1/ida/forward` | ida.py:502 (`ida_forward`) | ida.rs (Phase 3) | offen |  |
| GET | `/api/v1/untis` | untis.py:485 (`status`) | untis.rs (Phase 3) | offen |  |
| GET | `/api/v1/untis/schools` | untis.py:493 (`schools`) | untis.rs (Phase 3) | offen |  |
| PUT | `/api/v1/untis` | untis.py:516 (`connect`) | untis.rs (Phase 3) | offen |  |
| DELETE | `/api/v1/untis` | untis.py:534 (`disconnect`) | untis.rs (Phase 3) | offen |  |
| GET | `/api/v1/untis/chats` | untis.py:548 (`chats`) | untis.rs (Phase 3) | offen |  |
| GET | `/api/v1/untis/teachers` | untis.py:558 (`teacher_list`) | untis.rs (Phase 3) | offen |  |
| GET | `/api/v1/chats/` | untis.py:570 (`messages`) | untis.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/` | untis.py:582 (`read`) | untis.rs (Phase 3) | offen |  |
| GET | `/api/v1/chats/` | untis.py:614 (`about`) | untis.rs (Phase 3) | offen |  |
| GET | `/api/v1/avatar/` | untis.py:619 (`avatar`) | untis.rs (Phase 3) | offen |  |
| GET | `/api/v1/untis/file` | untis.py:659 (`file`) | untis.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/` | untis.py:685 (`send`) | untis.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/` | untis.py:697 (`upload`) | untis.rs (Phase 3) | offen |  |
| GET | `/api/v1/kept` | keep.py:589 (`list_kept`) | keep.rs (Phase 3) | offen |  |
| POST | `/api/v1/kept/{chat_id}` | keep.py:601 (`start`) | keep.rs (Phase 3) | offen |  |
| GET | `/api/v1/kept/{chat_id}/job` | keep.py:611 (`job`) | keep.rs (Phase 3) | offen |  |
| DELETE | `/api/v1/kept/{chat_id}` | keep.py:621 (`delete`) | keep.rs (Phase 3) | offen |  |
| GET | `/api/v1/chats/` | keep.py:658 (`messages`) | keep.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/` | keep.py:699 (`read`) | keep.rs (Phase 3) | offen |  |
| GET | `/api/v1/chats/` | keep.py:705 (`about`) | keep.rs (Phase 3) | offen |  |
| GET | `/api/v1/chats/` | keep.py:716 (`pins`) | keep.rs (Phase 3) | offen |  |
| GET | `/api/v1/avatar/` | keep.py:721 (`avatar`) | keep.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/{chat_id}/hide` | keep.py:734 (`hide`) | keep.rs (Phase 3) | offen |  |
| POST | `/api/v1/chats/{chat_id}/igstories/{pk}/like` | igstories.py:345 (`put_like`) | igstories.rs (Phase 5) | offen |  |
| POST | `/api/v1/igstories/challenge` | igstories.py:361 (`challenge`) | igstories.rs (Phase 5) | offen |  |
| GET | `/api/v1/igstories/status` | igstories.py:373 (`status`) | igstories.rs (Phase 5) | offen |  |
| POST | `/api/v1/igstories/login` | igstories.py:407 (`login`) | igstories.rs (Phase 5) | offen |  |
| PUT | `/api/v1/igstories/vpn` | igstories.py:413 (`put_vpn`) | igstories.rs (Phase 5) | offen |  |
| DELETE | `/api/v1/igstories/vpn` | igstories.py:419 (`del_vpn`) | igstories.rs (Phase 5) | offen |  |
| GET | `/api/v1/igstories/tray` | igstories.py:471 (`tray`) | igstories.rs (Phase 5) | offen |  |
| POST | `/api/v1/igstories/viewed` | igstories.py:510 (`mark_viewed`) | igstories.rs (Phase 5) | offen |  |
| GET | `/api/v1/igstories/avatar/{pk}` | igstories.py:525 (`avatar`) | igstories.rs (Phase 5) | offen |  |
| GET | `/api/v1/igstories/user/{user_pk}` | igstories.py:540 (`user_stories`) | igstories.rs (Phase 5) | offen |  |
| POST | `/api/v1/igstories/story/{pk}/like` | igstories.py:593 (`story_like`) | igstories.rs (Phase 5) | offen |  |
| POST | `/api/v1/igstories/story/{pk}/reply` | igstories.py:599 (`story_reply`) | igstories.rs (Phase 5) | offen |  |
| POST | `/api/v1/igstories/story/{pk}/save` | igstories.py:606 (`story_save`) | igstories.rs (Phase 5) | offen |  |
| GET | `/api/v1/chats/{chat_id}/whatsapp` | whatsapp.py:441 (`chat_info`) | whatsapp.rs (Phase 5) | offen |  |
| GET | `/api/v1/chats/{chat_id}/whatsapp/online` | whatsapp.py:522 (`online_history`) | whatsapp.rs (Phase 5) | offen |  |
| GET | `/api/v1/whatsapp/chats` | whatsapp.py:549 (`status_chats`) | whatsapp.rs (Phase 5) | offen |  |
| POST | `/api/v1/whatsapp/seen` | whatsapp.py:571 (`mark_seen`) | whatsapp.rs (Phase 5) | offen |  |
| GET | `/api/v1/whatsapp/media/{name}` | whatsapp.py:585 (`media`) | whatsapp.rs (Phase 5) | offen |  |
| GET | `/api/v1/whatsapp/status` | whatsapp.py:596 (`status`) | whatsapp.rs (Phase 5) | offen |  |
| GET | `/api/v1/whatsapp/qr.svg` | whatsapp.py:613 (`qr`) | whatsapp.rs (Phase 5) | offen |  |
| POST | `/api/v1/whatsapp/login` | whatsapp.py:625 (`login`) | whatsapp.rs (Phase 5) | offen |  |
| POST | `/api/v1/whatsapp/logout` | whatsapp.py:637 (`logout`) | whatsapp.rs (Phase 5) | offen |  |
| GET | `/api/v1/birthdays` | birthdays.py:171 (`birthdays`) | birthdays.rs (Phase 5) | offen |  |
| GET | `/api/v1/communities` | communities.py:107 (`list_communities`) | communities.rs (Phase 2) | offen |  |
| GET | `/api/v1/health` | api.py:388 (`health`) | app.rs | getestet | `{"ok":true}`; HEAD und andere Methoden 405 wie FastAPI. Tests: `tests/http.rs` (`health_wie_python`), Vergleich `parity/probe_frontend.py` |
| POST | `/api/v1/chats/alive` | api.py:464 (`chats_alive`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/chats` | api.py:471 (`chats`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/chats/{chat_id}/messages` | api.py:908 (`messages`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/chats/{chat_id}/pins` | api.py:1088 (`message_pins`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/chats/{chat_id}/search` | api.py:1139 (`search_chat`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/bookmarks` | api.py:1263 (`bookmark_list`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/chats/{chat_id}/bookmarks` | api.py:1269 (`chat_bookmarks`) | api/*.rs (Phase 2) | offen |  |
| PUT | `/api/v1/bookmarks/{chat_id}/{msg_id}` | api.py:1276 (`bookmark_save`) | api/*.rs (Phase 2) | offen |  |
| DELETE | `/api/v1/bookmarks/{chat_id}/{msg_id}` | api.py:1285 (`bookmark_delete`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/merges` | api.py:1380 (`merges`) | api/*.rs (Phase 2) | offen |  |
| PATCH | `/api/v1/merges/{grp}` | api.py:1399 (`merge_settings`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/merges` | api.py:1415 (`merge`) | api/*.rs (Phase 2) | offen |  |
| DELETE | `/api/v1/merges/{grp}` | api.py:1446 (`unmerge`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/merges/dead` | api.py:1507 (`dead_merges`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/merges/replace` | api.py:1581 (`replace_dead_merges`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/ui` | api.py:1607 (`ui_get`) | api/*.rs (Phase 2) | offen |  |
| PUT | `/api/v1/ui` | api.py:1612 (`ui_put`) | api/*.rs (Phase 2) | offen |  |
| PUT | `/api/v1/bg/image` | api.py:1622 (`bg_image_put`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/bg/image/{bid}` | api.py:1635 (`bg_image_get`) | api/*.rs (Phase 2) | offen |  |
| DELETE | `/api/v1/chats/{chat_id}/messages/{msg_id}` | api.py:1656 (`delete_message`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/chats/{chat_id}/send` | api.py:1693 (`send`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/korrektur` | api.py:1915 (`korrektur`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/korrektur/stil` | api.py:1956 (`korrektur_stil`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/korrektur/antwort` | api.py:1992 (`korrektur_antwort`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/media` | api.py:2113 (`media`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/video` | api.py:2148 (`ig_video`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/image` | api.py:2178 (`image`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/chats/{chat_id}/messages/{msg_id}/react` | api.py:2292 (`react`) | api/*.rs (Phase 2) | offen |  |
| DELETE | `/api/v1/chats/{chat_id}/messages/{msg_id}/react` | api.py:2300 (`unreact`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/chats/{chat_id}/archive` | api.py:2313 (`archive_chat`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/chats/{chat_id}/read` | api.py:2385 (`mark_read`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/pins` | api.py:2655 (`pins`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/chats/{chat_id}/pin` | api.py:2664 (`pin`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/chats/{chat_id}/unread` | api.py:2689 (`mark_unread`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/chats/{chat_id}/upload` | api.py:2764 (`upload`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/clientlog` | api.py:2855 (`client_log`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/drafts` | api.py:2863 (`draft_list`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/drafts` | api.py:2868 (`draft_save`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/stickers` | api.py:2874 (`sticker_list`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/stickers` | api.py:2879 (`sticker_add`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/stickers/check` | api.py:2892 (`sticker_check`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/stickers/{sid}` | api.py:2904 (`sticker_file`) | api/*.rs (Phase 2) | offen |  |
| DELETE | `/api/v1/stickers/{sid}` | api.py:2911 (`sticker_del`) | api/*.rs (Phase 2) | offen |  |
| PUT | `/api/v1/chats/{chat_id}/messages/{msg_id}` | api.py:2924 (`edit`) | api/*.rs (Phase 2) | offen |  |
| POST | `/api/v1/chats/{chat_id}/forward` | api.py:2957 (`forward`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/chats/{chat_id}/dm` | api.py:3057 (`dm_of`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/chats/{chat_id}/about` | api.py:3070 (`about`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/avatar/{chat_id}` | api.py:3093 (`avatar`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/avatars` | api.py:3118 (`own_avatars`) | api/*.rs (Phase 2) | offen |  |
| PUT | `/api/v1/avatar/{chat_id}` | api.py:3124 (`put_own_avatar`) | api/*.rs (Phase 2) | offen |  |
| DELETE | `/api/v1/avatar/{chat_id}` | api.py:3136 (`delete_own_avatar`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/stream` | api.py:3144 (`stream`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/link` | api.py:3226 (`link_preview`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/link/img` | api.py:3254 (`link_img`) | api/*.rs (Phase 2) | offen |  |
| GET | `/api/v1/stats/enabled` | stats.py:753 (`list_enabled`) | stats.rs (Phase 4) | offen |  |
| PUT | `/api/v1/chats/{chat_id}/stats/enabled` | stats.py:759 (`chat_stats_enable`) | stats.rs (Phase 4) | offen |  |
| GET | `/api/v1/stats/overview` | stats.py:768 (`stats_overview`) | stats.rs (Phase 4) | offen |  |
| GET | `/api/v1/chats/{chat_id}/stats` | stats.py:876 (`chat_stats`) | stats.rs (Phase 4) | offen |  |
| POST | `/api/v1/chats/{chat_id}/stats/sync` | stats.py:939 (`chat_stats_sync`) | stats.rs (Phase 4) | offen |  |
| POST | `/api/v1/chats/{chat_id}/schedule` | schedule.py:108 (`create`) | schedule.rs (Phase 4) | offen |  |
| GET | `/api/v1/scheduled` | schedule.py:138 (`list_scheduled`) | schedule.rs (Phase 4) | offen |  |
| PATCH | `/api/v1/scheduled/{sid}` | schedule.py:144 (`edit`) | schedule.rs (Phase 4) | offen |  |
| POST | `/api/v1/scheduled/{sid}/send` | schedule.py:170 (`send_now`) | schedule.rs (Phase 4) | offen |  |
| DELETE | `/api/v1/scheduled/{sid}` | schedule.py:188 (`remove`) | schedule.rs (Phase 4) | offen |  |
| GET | `/api/v1/transcript` | stt.py:206 (`transcript`) | stt.rs (Phase 4) | offen |  |
| GET | `/api/v1/stt/cloud` | stt.py:231 (`cloud_models`) | stt.rs (Phase 4) | offen |  |
| GET | `/api/v1/stt/local` | stt.py:245 (`local_status`) | stt.rs (Phase 4) | offen |  |
| POST | `/api/v1/smartcopy` | smartcopy.py:194 (`smartcopy`) | smartcopy.rs (Phase 4) | offen |  |
| GET | `/api/v1/codes` | mailcodes.py:121 (`codes`) | mailcodes.rs (Phase 4) | offen |  |
| GET | `/api/v1/push` | push.py:425 (`push_key`) | push.rs (Phase 4) | offen |  |
| POST | `/api/v1/push/subscribe` | push.py:430 (`subscribe`) | push.rs (Phase 4) | offen |  |
| POST | `/api/v1/push/unsubscribe` | push.py:441 (`unsubscribe`) | push.rs (Phase 4) | offen |  |
| GET | `/api/v1/prefs` | push.py:474 (`get_prefs`) | push.rs (Phase 4) | offen |  |
| PUT | `/api/v1/prefs` | push.py:479 (`put_prefs`) | push.rs (Phase 4) | offen |  |
| GET | `/api/v1/fcm` | push.py:510 (`fcm_status`) | push.rs (Phase 4) | offen |  |
| PUT | `/api/v1/fcm/client` | push.py:518 (`fcm_put_client`) | push.rs (Phase 4) | offen |  |
| PUT | `/api/v1/fcm/account` | push.py:526 (`fcm_put_account`) | push.rs (Phase 4) | offen |  |
| DELETE | `/api/v1/fcm` | push.py:535 (`fcm_delete`) | push.rs (Phase 4) | offen |  |
| GET | `/api/v1/fcm/client` | push.py:548 (`fcm_get_client`) | push.rs (Phase 4) | offen |  |
| POST | `/api/v1/fcm/register` | push.py:557 (`fcm_register`) | push.rs (Phase 4) | offen |  |
| POST | `/api/v1/fcm/unregister` | push.py:565 (`fcm_unregister`) | push.rs (Phase 4) | offen |  |
| POST | `/api/v1/fcm/test` | push.py:573 (`fcm_test`) | push.rs (Phase 4) | offen |  |
| GET | `/api/v1/mutes` | push.py:587 (`list_mutes`) | push.rs (Phase 4) | offen |  |
| PUT | `/api/v1/chats/{chat_id}/mute` | push.py:592 (`set_mute`) | push.rs (Phase 4) | offen |  |
| DELETE | `/api/v1/chats/{chat_id}/mute` | push.py:598 (`del_mute`) | push.rs (Phase 4) | offen |  |
| GET | `/api/v1/autoread` | push.py:605 (`list_autoread`) | push.rs (Phase 4) | offen |  |
| PUT | `/api/v1/chats/{chat_id}/autoread` | push.py:610 (`put_autoread`) | push.rs (Phase 4) | offen |  |
| PUT | `/api/v1/nets/{net}/autoread` | push.py:619 (`put_net_autoread`) | push.rs (Phase 4) | offen |  |
| GET | `/api/v1/org` | org.py:59 (`get_org`) | org.rs (Phase 2) | offen |  |
| GET | `/api/v1/names` | org.py:68 (`get_names`) | org.rs (Phase 2) | offen |  |
| PUT | `/api/v1/chats/{chat_id}/name` | org.py:73 (`put_chat_name`) | org.rs (Phase 2) | offen |  |
| PUT | `/api/v1/chats/{chat_id}/vis` | org.py:89 (`put_chat_vis`) | org.rs (Phase 2) | offen |  |
| PUT | `/api/v1/nets/{net}/vis` | org.py:104 (`put_net_vis`) | org.rs (Phase 2) | offen |  |
| POST | `/api/v1/labels` | org.py:131 (`add_label`) | org.rs (Phase 2) | offen |  |
| PUT | `/api/v1/labels/{lid}` | org.py:152 (`rename_label`) | org.rs (Phase 2) | offen |  |
| DELETE | `/api/v1/labels/{lid}` | org.py:165 (`del_label`) | org.rs (Phase 2) | offen |  |
| PUT | `/api/v1/labels/{lid}/chats/{chat_id}` | org.py:182 (`label_chat`) | org.rs (Phase 2) | offen |  |
| GET | `/api/v1/merges/suggestions` | org.py:296 (`merge_suggestions`) | org.rs (Phase 2) | offen |  |
| POST | `/api/v1/merges/suggestions/dismiss` | org.py:312 (`dismiss_suggestion`) | org.rs (Phase 2) | offen |  |
| POST | `/api/v1/export` | export.py:298 (`start`) | export.rs (Phase 4) | offen |  |
| GET | `/api/v1/export/{jid}` | export.py:312 (`status`) | export.rs (Phase 4) | offen |  |
| GET | `/api/v1/export/{jid}/file` | export.py:320 (`file`) | export.rs (Phase 4) | offen |  |

## Hintergrund-Loops (`lifespan`, main.py:43)

| Loop | Bedingung | Rust | Status |
|---|---|---|---|
| `live.loop` | immer | `live::run` | offen (Phase 2) |
| `ida.loop` | immer | `ida::run` | offen (Phase 3) |
| `untis.loop` | immer | `untis::run` | offen (Phase 3) |
| `schedule.loop` | immer | `schedule::run` | offen (Phase 4) |
| `mailcodes.loop` | immer | `mailcodes::run` | offen (Phase 4) |
| `stats.startup_loop` | `archive_poll_s > 0` | `stats::startup_loop` | offen (Phase 4) |
| `igstories.loop` | `igstories_url` gesetzt | `igstories::run` | offen (Phase 5) |
| `whatsapp.loop`, `whatsapp.typing_loop` | `whatsapp_url` gesetzt | `whatsapp::run`, `typing_loop` | offen (Phase 5) |
| `compact.loop` | immer | `compact::run` | **fertig** (startet in `main.rs`, wird beim Beenden abgebrochen) |

## `python_only`-Tests

Noch keine markiert. Der Umschalter `CHATS_RS_BIN` ist in `chats/tests/conftest.py` eingebaut (Marker `python_only` ist dort registriert).
Ohne Variable ändert sich nichts (alle Python-Tests laufen wie vorher: 185 passed, 1 skipped vor und nach dem Umbau der conftest).
Mit Variable laufen die Tests gegen das Binary; solange die Routen aus Phase 2 bis 5 fehlen, schlagen die meisten fehl (erwartet).
Welche Tests Python-Interna anfassen (`monkeypatch` auf `app.*`, direkte Aufrufe von `store.*`), wird beim jeweiligen Modul markiert und hier mit ihrem Rust-Gegenstück eingetragen.
Nur belegt: `CHATS_RS_BIN=… pytest tests/test_chats.py::test_oberflaeche` (Oberfläche, Manifest, sw.js, Icons, health).

## Offen

- Phase 2 bis 6 (alle API-Routen oben mit Status „offen“, alle Loops außer `compact`).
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
- Statistik: `ida_stats` hängt schon als Pfad-Abhängigkeit am Server (noch ungenutzt, `use ida_stats as _;` in `lib.rs`).
- Die Python-Vergleichswerkzeuge: `chats/server/tests/parity/ops.py` (Store-Vergleich; neue Store-Funktionen dort eintragen) und `chats/server/parity/probe_frontend.py` (Oberfläche gegen zwei laufende Server).
- Toolchain: `rustfmt.toml` im Server-Ordner (`max_width = 160`); `cargo clippy --all-targets -- -D warnings` ist sauber.

## Messwerte (Abschnitt 6.4)

Noch keine (Phase 2 hat noch keine Routen, die sich vergleichen ließen).

## Vorschlag für die CI (nur als Text, nicht in `.github/workflows/`)

```yaml
  chats-rs-test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: actions/setup-python@v5
        with: { python-version: "3.12" }
      - run: pip install -r chats/requirements.txt -r chats/requirements-dev.txt
      - run: cd chats/server && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
        env: { CHATS_PYTHON: python }
      - run: cd chats/server && cargo build --release
      # erst, wenn Phase 2 bis 5 fertig und die Tests markiert sind (Abschnitt 6.1 des Plans):
      # - run: cd chats && CHATS_RS_BIN=$PWD/server/target/release/ida-chats pytest -m "not python_only"
```


## Phase 2a (Zwischenstand, wird am Ende ersetzt)

Gebaut: `mcp.rs`, `beeper.rs`, `api/{mod,shape,list,messages,merges,media,misc,link,cache}.rs`, `org.rs`, `communities.rs`, `groupav.rs`, `difflib.rs`, `pyhtml.rs`, `hooks.rs`.
Vergleichslauf `parity/compare.py`: 154 Anfragen, nur 2 Abweichungen (beide Phase 3: `ida:`-Quelle bei /media, PUT /avatar/ida).
