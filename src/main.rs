#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod screenshot;

fn main() {
    app::run();
}
