mod askpass;
mod commands;
mod edit;
mod error;
mod files;
mod input;
mod sessions;
mod settings;
mod ssh;
mod state;
mod terminal_session;
mod transfers;
mod vaults;
mod watch;

use std::path::PathBuf;
use std::time::Duration;

use tauri::webview::PageLoadEvent;
use tauri::{Emitter, Manager};

use crate::state::AppState;

/// Askpass mode (see `askpass`): `Some(exit code)` when this process was started by git.
pub fn askpass_main() -> Option<i32> {
    askpass::main()
}

pub fn run() {
    let test_vault = std::env::var_os("HELIX_VAULT_DIR").map(PathBuf::from);
    let vault_dir = test_vault
        .clone()
        .or_else(helix_vault::default_vault_dir)
        .expect("could not determine a data directory for the vault");

    tauri::Builder::default()
        .plugin(tauri_plugin_drag::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(commands::updater::UpdateState::default())
        .on_page_load(|webview, payload| {
            // A (re)load discards the frontend's sessions; do not leave their processes running.
            if webview.label() == "main" && payload.event() == PageLoadEvent::Started {
                webview.app_handle().state::<AppState>().close_sessions();
            }
        })
        .setup(move |app| {
            // A test instance (`HELIX_VAULT_DIR`) never touches the real settings.
            let settings_path = match &test_vault {
                Some(dir) => settings::settings_next_to(dir),
                None => app.path().app_config_dir()?.join("settings.json"),
            };
            let runtime = tauri::async_runtime::handle().inner().clone();
            app.manage(AppState::new(vault_dir, settings_path, runtime));
            match edit::TempRoot::create(&std::env::temp_dir()) {
                Ok(root) => {
                    let _ = app.state::<AppState>().temp.set(root);
                }
                Err(e) => eprintln!("Helix: no temporary folder for opened files: {e}"),
            }
            commands::snippets::sweep_temp_scripts();
            spawn_auto_lock(app.handle().clone());
            commands::sync::spawn_scheduler(app.handle().clone());
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::vault::vault_status,
            commands::vault::vault_create,
            commands::vault::vault_unlock,
            commands::vault::vault_lock,
            commands::vault::vault_switch,
            commands::vault::vault_rename,
            commands::vault::vault_problems,
            commands::vault::vault_change_password,
            commands::nodes::nodes_list,
            commands::nodes::node_save,
            commands::nodes::node_set_pinned,
            commands::nodes::node_delete,
            commands::import::import_read_ssh_config,
            commands::import::import_preview,
            commands::import::import_commit,
            commands::forwards::forward_start,
            commands::forwards::forward_stop,
            commands::forwards::forward_dismiss,
            commands::forwards::forward_list,
            commands::snippets::snippet_list,
            commands::snippets::snippet_save,
            commands::snippets::snippet_delete,
            commands::snippets::run_start,
            commands::snippets::run_cancel,
            commands::snippets::run_retry,
            commands::snippets::run_close,
            commands::snippets::run_count,
            commands::sync::sync_status,
            commands::sync::sync_enable,
            commands::sync::sync_disable,
            commands::sync::sync_now,
            commands::sync::sync_set_token,
            commands::sync::sync_conflicts,
            commands::sync::sync_resolve,
            commands::sync::vault_clone,
            commands::keys::ssh_keys_list,
            commands::keys::ssh_key_generate,
            commands::keys::ssh_key_import,
            commands::keys::ssh_key_delete,
            commands::known_hosts::known_host_trust,
            commands::known_hosts::known_host_forget,
            commands::terminal::term_open,
            commands::terminal::term_input,
            commands::terminal::term_resize,
            commands::terminal::term_close,
            commands::terminal::term_ack,
            commands::rdp::rdp_open,
            commands::rdp::rdp_cancel,
            commands::rdp::rdp_input,
            commands::rdp::rdp_ack,
            commands::rdp::rdp_resize,
            commands::rdp::rdp_focus,
            commands::rdp::rdp_blur,
            commands::rdp::rdp_close,
            commands::rdp::rdp_cert_trust,
            commands::docker::env_local_detect,
            commands::docker::docker_list,
            commands::docker::term_open_container,
            commands::docker::fs_open_container,
            commands::wsl::wsl_list,
            commands::wsl::term_open_wsl,
            commands::wsl::fs_open_wsl,
            commands::k8s::k8s_contexts,
            commands::k8s::k8s_namespaces,
            commands::k8s::k8s_pods,
            commands::k8s::term_open_k8s,
            commands::k8s::fs_open_k8s,
            commands::files::fs_open,
            commands::files::fs_close,
            commands::files::fs_list,
            commands::files::fs_mkdir,
            commands::files::fs_rename,
            commands::files::fs_remove,
            commands::files::fs_set_mode,
            commands::files::fs_from_native,
            commands::files::fs_to_native,
            commands::files::fs_stat,
            commands::files::fs_realpath,
            commands::edit::temp_dir_create,
            commands::edit::temp_dir_remove,
            commands::edit::open_path,
            commands::edit::edit_watch,
            commands::edit::edit_unwatch,
            commands::transfers::transfer_start,
            commands::transfers::transfer_resolve,
            commands::transfers::transfer_cancel,
            commands::settings::auto_lock_status,
            commands::settings::auto_lock_set,
            commands::settings::user_activity,
            commands::clipboard::clipboard_read_text,
            commands::updater::update_check,
            commands::updater::update_install,
            commands::updater::update_open_releases,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Helix")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                let state = app.state::<AppState>();
                // Close every terminal on a separate thread (each pty drop can wait up to
                // TEARDOWN_WAIT), then wait at most that long in total for all ptys (also
                // those dropped by the async tasks of container terminals) to tear down, so
                // no ConPTY host outlives Helix.
                let sessions = state.sessions.clear();
                std::thread::spawn(move || drop(sessions));
                let desktops = state.rdp.clear();
                // Every listener closes, every remote forward is cancelled on its server,
                // every script run is cancelled (SSH targets get `signal TERM`) and every
                // desktop session says goodbye to its server, at most STOP_ALL_WAIT in
                // total; then the terminals' teardown.
                if !commands::forwards::stop_all_at_exit(&state.forwards, &state.runs, desktops) {
                    eprintln!("Helix: forwards, script runs or desktops still stopping at exit");
                }
                if !helix_pty::wait_for_teardowns(helix_pty::TEARDOWN_WAIT) {
                    eprintln!("Helix: terminal teardown still running at exit");
                }
                if let Some(temp) = state.temp.get() {
                    temp.remove_all();
                }
            }
        });
}

fn spawn_auto_lock(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        // A short tick keeps the lock within a second of the countdown shown in the UI.
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            let state = app.state::<AppState>();
            let Some(after) = state.settings().auto_lock_after() else {
                continue;
            };
            if state.is_unlocked() && state.idle_for() >= after {
                state.set_vault(None);
                let _ = app.emit("vault-locked", ());
            }
        }
    });
}
