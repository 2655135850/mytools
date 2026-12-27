mod ai;
mod app;
mod clipboard_history;
mod file_search;
mod lan_transfer;
mod memory_cleaner;
mod mouse_actions;
mod screenshot;
mod todo;

fn main() -> std::process::ExitCode {
    match app::run(std::env::args_os().skip(1).collect()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("PanTools · {message}");
            std::process::ExitCode::FAILURE
        }
    }
}
