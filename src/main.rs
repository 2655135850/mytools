#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod mouse_actions;
mod screenshot;

fn main() {
    app::run();
}
