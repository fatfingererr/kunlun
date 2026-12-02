//! Generates the Tauri context and the permissions of the app's commands.
//!
//! Listing the commands in the app manifest makes each one need an `allow-<command>` permission;
//! `capabilities/default.json` grants exactly these to the main window, so no other window or
//! frame can call them.

/// Commands of `src/commands.rs`, as registered in `src/lib.rs`.
const COMMANDS: &[&str] = &[
    "app_info",
    "session_login",
    "session_attach",
    "session_relogin",
    "session_logout",
    "session_close",
    "manager_call",
    "queue_snapshot",
    "queue_restore",
    "queue_stop",
    "queue_discard",
    "queue_resubmit",
    "log_write",
    "log_tail",
    "window_set_title",
];

fn main() {
    let attributes = tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));
    if let Err(e) = tauri_build::try_build(attributes) {
        panic!("tauri build step failed: {e:#}");
    }
}
