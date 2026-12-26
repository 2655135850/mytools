#![cfg_attr(not(test), windows_subsystem = "windows")]

mod ai;
mod app;
mod clipboard_history;
mod file_search;
mod memory_cleaner;
mod mouse_actions;
mod screenshot;
mod todo;

fn main() {
    app::run();
}
