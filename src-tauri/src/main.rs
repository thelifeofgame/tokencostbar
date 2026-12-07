// Prevents an extra console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `tokenbar usage|cost|statusline` runs the command line instead of the app.
    if let Some(code) = tokenbar_lib::cli::run_from_args() {
        std::process::exit(code);
    }
    tokenbar_lib::run()
}
