//! IDA Chats Backend in Rust (Umbau von chats/app/*.py, siehe docs/CHATS-RUST-PLAN.md).
//! Ein Modul pro Python-Modul, gleiche Funktionsnamen.

pub mod api;
pub mod app;
pub mod beeper;
pub mod bus;
pub mod clock;
pub mod communities;
pub mod compact;
pub mod config;
pub mod db;
pub mod difflib;
pub mod entities;
pub mod error;
pub mod export;
pub mod frontend;
pub mod groupav;
pub mod history;
pub mod hooks;
pub mod ida;
pub mod keep;
pub mod live;
pub mod mailcodes;
pub mod mcp;
pub mod org;
pub mod push;
pub mod pyhtml;
pub mod schedule;
pub mod smartcopy;
pub mod spell;
pub mod state;
pub mod stats;
pub mod store;
pub mod stt;
pub mod untis;
pub mod util;
