#![cfg_attr(not(test), windows_subsystem = "windows")]

mod ai;
mod app;
mod clipboard_history;
mod file_search;
mod lan_transfer;
mod memory_cleaner;
mod mouse_actions;
mod screenshot;
mod todo;
mod window_manager;

fn main() {
    app::run();
}
