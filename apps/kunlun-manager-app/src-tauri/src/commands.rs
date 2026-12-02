//! The Tauri commands the window calls (`invoke`), each a thin layer over [`crate::bridge`].
//!
//! | Command | Arguments | Answer |
//! |---|---|---|
//! | `app_info` | — | [`AppConfig`] (settings from `.env`, the connection and its CA check, log file) |
//! | `session_login` | `args: LoginArgs` (username, password), `onEvent: Channel<Push>` | [`LoginView`] |
//! | `session_attach` | `onEvent: Channel<Push>` | [`LoginView`] or `null` |
//! | `session_relogin` | `password` | `SessionInfo` |
//! | `session_logout` / `session_close` | — | — |
//! | `manager_call` | `op`, `params`, `requestId?` | `Answer` (`result`, `replayed`, `request_id`, `attempts`) |
//! | `queue_snapshot` | — | `QueueSnapshot` |
//! | `queue_restore` | `json` | number of entries |
//! | `queue_stop` / `queue_discard` | `requestId` | — |
//! | `queue_resubmit` | `requestId` | `Answer` |
//! | `log_write` | `level`, `message` | — |
//! | `log_tail` | `lines` | [`LogTail`] |
//! | `window_set_title` | `title` | — |
//!
//! Every command is async (it never runs on the window's thread). Errors serialize as
//! `{"kind", "message", "retriable", "code", "request_id", "error"}` ([`AppError`]).

use std::sync::Arc;

use kunlun_common::manager::SessionInfo;
use kunlun_manager_client::{Answer, QueueSnapshot};
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::{State, WebviewWindow};

use crate::bridge::{AppError, Bridge, LoginArgs, LoginView, Push, Sink};
use crate::config::AppConfig;
use crate::logging;

/// Managed state of the app.
pub struct AppState {
    /// Settings read at start.
    pub config: AppConfig,
    /// The connection.
    pub bridge: Bridge,
}

/// The window's channel as a [`Sink`].
struct ChannelSink(Channel<Push>);

impl Sink for ChannelSink {
    fn push(&self, p: Push) -> bool {
        self.0.send(p).is_ok()
    }
}

/// The tail of this run's log file.
#[derive(Debug, Serialize)]
pub struct LogTail {
    /// The file; `null` when no log file could be created.
    pub path: Option<String>,
    /// Its last lines.
    pub lines: Vec<String>,
}

/// Settings read at start.
#[tauri::command]
pub async fn app_info(state: State<'_, AppState>) -> Result<AppConfig, AppError> {
    Ok(state.config.clone())
}

/// Signs in; pushes go to `on_event`.
#[tauri::command]
pub async fn session_login(
    state: State<'_, AppState>,
    args: LoginArgs,
    on_event: Channel<Push>,
) -> Result<LoginView, AppError> {
    state.bridge.login(args, Arc::new(ChannelSink(on_event))).await
}

/// Attaches a reloaded window to the running session.
#[tauri::command]
pub async fn session_attach(
    state: State<'_, AppState>,
    on_event: Channel<Push>,
) -> Result<Option<LoginView>, AppError> {
    Ok(state.bridge.attach(Arc::new(ChannelSink(on_event))))
}

/// Logs in again with the password after `login_required`.
#[tauri::command]
pub async fn session_relogin(state: State<'_, AppState>, password: String) -> Result<SessionInfo, AppError> {
    state.bridge.relogin(password).await
}

/// Ends the session and closes the connection.
#[tauri::command]
pub async fn session_logout(state: State<'_, AppState>) -> Result<(), AppError> {
    state.bridge.logout().await
}

/// Closes the connection without ending the session.
#[tauri::command]
pub async fn session_close(state: State<'_, AppState>) -> Result<(), AppError> {
    state.bridge.close().await;
    Ok(())
}

/// Runs one manager operation.
#[tauri::command]
pub async fn manager_call(
    state: State<'_, AppState>,
    op: String,
    params: Value,
    request_id: Option<String>,
) -> Result<Answer, AppError> {
    state.bridge.call(&op, params, request_id).await
}

/// The retry queue.
#[tauri::command]
pub async fn queue_snapshot(state: State<'_, AppState>) -> Result<QueueSnapshot, AppError> {
    state.bridge.queue_snapshot()
}

/// Puts back a kept queue.
#[tauri::command]
pub async fn queue_restore(state: State<'_, AppState>, json: String) -> Result<usize, AppError> {
    state.bridge.queue_restore(&json)
}

/// Stops retrying an entry.
#[tauri::command]
pub async fn queue_stop(state: State<'_, AppState>, request_id: String) -> Result<(), AppError> {
    state.bridge.queue_stop(&request_id)
}

/// Removes a timed-out entry.
#[tauri::command]
pub async fn queue_discard(state: State<'_, AppState>, request_id: String) -> Result<(), AppError> {
    state.bridge.queue_discard(&request_id)
}

/// Sends a timed-out entry again with a new `request_id`.
#[tauri::command]
pub async fn queue_resubmit(state: State<'_, AppState>, request_id: String) -> Result<Answer, AppError> {
    state.bridge.queue_resubmit(&request_id).await
}

/// Writes a line of the window into the log file.
#[tauri::command]
pub async fn log_write(level: String, message: String) -> Result<(), AppError> {
    logging::write_from_window(&level, &message);
    Ok(())
}

/// Sets the title of the window: the app name in the language the window shows.
#[tauri::command]
pub async fn window_set_title(window: WebviewWindow, title: String) -> Result<(), AppError> {
    if let Err(e) = window.set_title(&title) {
        tracing::warn!("manager.app: window.title.failed err={e}");
    }
    Ok(())
}

/// The last `lines` lines of this run's log file (at most 2000).
#[tauri::command]
pub async fn log_tail(state: State<'_, AppState>, lines: usize) -> Result<LogTail, AppError> {
    let path = state.config.log_file.clone();
    let lines = match &path {
        Some(p) => logging::tail(std::path::Path::new(p), lines.min(2_000))
            .unwrap_or_else(|e| vec![format!("cannot read the log file: {e}")]),
        None => Vec::new(),
    };
    Ok(LogTail { path, lines })
}
