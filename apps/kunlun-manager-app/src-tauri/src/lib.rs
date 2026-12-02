//! kunlun-manager-app: the desktop app for administrators and fund managers.
//!
//! The window is a React interface (`../src`, built into `../dist` and embedded in the
//! executable); this crate is its Tauri shell. All network traffic goes through
//! `kunlun-manager-client` in this process: TLS to the gateway (first frame `0x02`, relayed to
//! kunlun-system's manager listener K24), or plain TCP to kunlun-system on the proxy host. Which
//! of the two, the address and the CA certificate come from the App's connection file
//! ([`connection`]), never from the window. The WebView has no network access of its own (the
//! content security policy allows only the app's own files and the IPC channel).
//!
//! Start-up order: the `.env` path is chosen and put into `KUNLUN_ENV_FILE` before any thread
//! exists, then the connection file and the settings are read and the CA certificate is checked,
//! then logging starts (its writer thread is the first extra thread), then the Tauri runtime and
//! the window.
//!
//! | Module | Contents |
//! |---|---|
//! | [`config`] | Command line, `.env` lookup and settings |
//! | [`connection`] | Connection file, connection settings and the CA check |
//! | [`logging`] | Log file of the run |
//! | [`bridge`] | The session: sign-in, calls, retry queue, pushes to the window |
//! | [`commands`] | The Tauri commands |

pub mod bridge;
pub mod commands;
pub mod config;
pub mod connection;
pub mod logging;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use kunlun_common::config::env::{init_dotenv, ENV_FILE_VAR};
use tauri::Manager;

use crate::bridge::{Bridge, BridgeSettings, TLS_COOLDOWN};
use crate::commands::AppState;
use crate::config::AppConfig;
use crate::connection::{ports_text, Connection, ConnectionFile};

/// Runs the app; returns when the window closed.
pub fn run() -> ExitCode {
    let args = config::parse_args(std::env::args_os().skip(1));
    if args.help {
        println!("{}", config::USAGE);
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!("kunlun-manager-app {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = config::exe_dir();
    let app_data = config::app_data_dir();
    let choice = config::choose_env_file(
        args.env_file.clone(),
        std::env::var_os(ENV_FILE_VAR),
        exe_dir.as_deref(),
        app_data.as_deref(),
        &cwd,
        Path::is_file,
    );
    // Single-threaded here: no other thread can read the environment while it changes.
    std::env::set_var(ENV_FILE_VAR, &choice.path);
    let (env_loaded, env_error) = match init_dotenv() {
        Ok(status) => (status.loaded, None),
        Err(e) => (false, Some(e.to_string())),
    };
    // The connection file's path stays a local value: it is never put into the environment, so
    // no process started from here inherits it.
    let connection_file = connection::choose_connection_file(args.connection_file.as_deref(), exe_dir.as_deref(), &cwd)
        .map(|(path, from_argument)| ConnectionFile {
            read: connection::read_connection_file(&path),
            path,
            from_argument,
        });
    let process_env = |key: &str| std::env::var_os(key).map(|v| v.to_string_lossy().into_owned());
    let conn = Connection::resolve(process_env, connection_file.as_ref(), &cwd);
    let mut cfg = AppConfig::from_lookup(
        kunlun_common::config::env::env_var,
        process_env,
        &choice,
        env_loaded,
        &conn,
        chrono::Utc::now(),
    );
    if let Some(e) = env_error {
        cfg.notes.push(format!("config: the .env file cannot be read: {e}"));
    }

    let dirs = logging::log_dirs(exe_dir.as_deref(), config::local_data_dir().as_deref(), &cwd);
    let log = logging::init(&cfg.tz, &dirs);
    cfg.log_file = log.file.as_ref().map(|p| p.display().to_string());
    tracing::info!(
        "manager.app: start version={} debug_build={} lang={} tz={} route={}",
        cfg.version,
        cfg!(debug_assertions),
        cfg.lang.tag(),
        cfg.tz,
        if conn.direct_addr.is_some() {
            "direct"
        } else {
            "gateway"
        }
    );
    for failure in &log.failures {
        tracing::warn!("manager.app: log.dir.unusable {failure}");
    }
    tracing::info!(
        "manager.app: settings env_file=\"{}\" origin={:?} loaded={} user={} retry_max_ms={} retry_cap_ms={} retry_queue={}",
        cfg.env_file,
        cfg.env_origin,
        cfg.env_loaded,
        cfg.default_user,
        cfg.retry.max_ms,
        cfg.retry.cap_ms,
        cfg.retry.queue
    );
    tracing::info!(
        "manager.app: connection file=\"{}\" origin={} addr={} addr.source={} backup_ports={} backup_ports.source={} ca.candidates=\"{}\" ca.source={} direct={} direct.source={}",
        cfg.connection_file.as_deref().unwrap_or("none"),
        conn.origin.as_str(),
        conn.gateway_addr,
        conn.sources.gateway_addr.as_str(),
        ports_text(&conn.backup_ports),
        conn.sources.gateway_backup_ports.as_str(),
        conn.ca_candidates_text(),
        conn.sources.tls_ca.as_str(),
        conn.direct_addr.as_deref().unwrap_or("none"),
        conn.sources.direct_addr.as_str()
    );
    if let Some(e) = &cfg.connection_error {
        tracing::error!(
            "manager.app: connection.error file=\"{}\" key={} err=\"{}\"",
            e.file.as_deref().unwrap_or("none"),
            e.key.as_deref().unwrap_or("none"),
            e.message
        );
    } else if let Some(used) = &cfg.ca_path_used {
        tracing::info!(
            "manager.app: connection.ca used=\"{used}\" subject=\"{}\" not_after={} expiring={}",
            cfg.ca_subject.as_deref().unwrap_or_default(),
            cfg.ca_not_after.as_deref().unwrap_or_default(),
            cfg.ca_expiring
        );
    } else if let Some(p) = &cfg.ca_problem {
        tracing::warn!("manager.app: connection.ca problem={} err=\"{p}\"", p.kind());
    }
    for note in &cfg.notes {
        tracing::warn!("manager.{note}");
    }
    for arg in &args.unknown {
        tracing::warn!("manager.app: arg.ignored value={arg:?}");
    }

    let bridge = Bridge::new(BridgeSettings {
        retry: cfg.retry.clone(),
        connection: conn,
        tls_cooldown: TLS_COOLDOWN,
        client_version: format!("kunlun-manager-app/{}", env!("CARGO_PKG_VERSION")),
    });
    let title = cfg.lang.app_name();
    let result = tauri::Builder::default()
        .manage(AppState { config: cfg, bridge })
        .setup(move |app| {
            if let Some(window) = app.get_webview_window("main") {
                if let Err(e) = window.set_title(title) {
                    tracing::warn!("manager.app: window.title.failed err={e}");
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::session_login,
            commands::session_attach,
            commands::session_relogin,
            commands::session_logout,
            commands::session_close,
            commands::manager_call,
            commands::queue_snapshot,
            commands::queue_restore,
            commands::queue_stop,
            commands::queue_discard,
            commands::queue_resubmit,
            commands::log_write,
            commands::log_tail,
            commands::window_set_title
        ])
        .run(tauri::generate_context!());
    match result {
        Ok(()) => {
            tracing::info!("manager.app: stop");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(
                "manager.app: window.failed err=\"{e}\" note=\"Microsoft Edge WebView2 is required on Windows\""
            );
            ExitCode::FAILURE
        }
    }
}
