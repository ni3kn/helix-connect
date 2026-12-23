#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Started by git as GIT_ASKPASS: answer and exit before any window exists.
    if let Some(code) = helix_app_lib::askpass_main() {
        std::process::exit(code);
    }
    helix_app_lib::run()
}
