// Nur für den Start am PC (zum Ausprobieren der Seite); auf Android zählt lib.rs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    ida_info_lib::run()
}
