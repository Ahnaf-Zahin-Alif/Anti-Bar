#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    anti_bar_lib::native_ui::run_native_app();
}
