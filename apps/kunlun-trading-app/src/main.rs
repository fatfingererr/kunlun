#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! kunlun-trading-app: desktop order entry through the kunlun gateway.
//!
//! Start-up order matters: the `.env` path is chosen and put into `KUNLUN_ENV_FILE` before
//! any thread exists, then settings are read, with the connection settings from `connection.env`
//! next to the executable or `--connection-file` and a first check of the CA certificate
//! ([`config::ConnectionConfig`]), then logging starts (its writer thread is the
//! first extra thread), then an update in progress is taken care of ([`update::startup::at_start`]:
//! an interrupted installation is undone, a roll-back noted, a new version's confirmation
//! prepared), then the update takes the lock of the installation directory
//! ([`update::Updater::prepare`]), then the window opens. Fonts and the window icon are embedded;
//! no file other than `.env`, the connection file, the CA certificate, the log file, the
//! screenshots saved from the status bar's menu into `screenshots/` ([`ui::screenshot`]), the
//! tables saved from a tab's `导出` menu into `exports/` ([`ui::export`]), the
//! columns the accounts hide in `cache/columns.json`, the codes and names of the last instrument
//! master read in `cache/instruments.json` ([`model::cache_file`]) and the update's folder
//! `.update/` next to the executable is touched: `.update/app.lock` is created and
//! held while the App runs,
//! a downloaded version is staged in `.update/` with its `state.json`, and installing it replaces
//! the package's files ([`update::apply`]), keeping the replaced ones in
//! `.update/backup-<version>/`. The settings written back are `KUNLUN_GUI_LANG`, when a language is
//! picked in the settings menu, `KUNLUN_ACCOUNT` and `KUNLUN_PASSWORD`, when the login card
//! remembers a login ([`config::EnvStore`]), and the keys an installed update adds to `.env`
//! ([`update::envmerge::merge`]); no other setting is persisted. The columns each account
//! hides in the tabs are kept apart from the settings, in `cache/columns.json` next to the
//! executable ([`model::column_store`]), read at each login. Release builds on Windows
//! have no console, so the log file is the place to look when the window does not open.
//!
//! `--version` prints `kunlun-trading-app X.Y.Z`; `--update-keys` prints the update public keys
//! built into the executable, one per line, and nothing when it has none. Both exit before any
//! file is read. `--apply-update` runs the apply step of an update instead of the window
//! ([`update::apply::main`]); it reads no `.env` of its own and logs into the `logs/` of the
//! installation it updates. Options that are not known are ignored and noted in the log.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use kunlun_common::config::env::ENV_FILE_VAR;
use kunlun_trading_app::model::log::LogLevel;
use kunlun_trading_app::ui::logo::ICON_PNG;
use kunlun_trading_app::{app, build_info, config, i18n, logging, model, ui, update};

fn main() -> ExitCode {
    let args = config::parse_args(std::env::args_os().skip(1));
    if args.help {
        println!("{}", config::USAGE);
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!("kunlun-trading-app {}", build_info::VERSION);
        return ExitCode::SUCCESS;
    }
    if args.update_keys {
        for key in update::UPDATE_PUBLIC_KEYS {
            println!("{key}");
        }
        return ExitCode::SUCCESS;
    }
    if args.apply_update {
        return update::apply::main(&args);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = config::exe_dir();
    let choice = config::choose_env_file(
        args.env_file.clone(),
        std::env::var_os(ENV_FILE_VAR),
        exe_dir.as_deref(),
        &cwd,
        Path::is_file,
    );
    let cfg = config::AppConfig::load(&choice, args.connection_file.as_deref(), &cwd, exe_dir.as_deref());
    let logging = logging::init(&cfg.tz, exe_dir.as_deref(), &cwd);

    tracing::info!(
        "gui.main: start version={} commit={} built={} target={} debug_build={} lang={} tz={}",
        build_info::VERSION,
        build_info::COMMIT,
        build_info::BUILD_DATE,
        build_info::TARGET,
        cfg!(debug_assertions),
        cfg.lang.tag(),
        cfg.tz
    );
    for (level, note) in &cfg.notes {
        match level {
            LogLevel::Error => tracing::error!("gui.{note}"),
            LogLevel::Warn => tracing::warn!("gui.{note}"),
            LogLevel::Info => tracing::info!("gui.{note}"),
        }
    }
    for arg in &args.unknown {
        tracing::warn!("gui.main: arg.ignored value={arg:?}");
    }
    for name in args.apply_options_ignored() {
        tracing::warn!("gui.main: arg.ignored value={name:?} note=\"used only with --apply-update\"");
    }
    if let Some(from) = &args.updated_from {
        tracing::info!("gui.main: updated_from={from}");
    }
    tracing::info!(
        "gui.main: settings env_file=\"{}\" account={} password_preset={}",
        cfg.env_file
            .as_deref()
            .map_or_else(|| "none".to_string(), |p| p.display().to_string()),
        cfg.account,
        cfg.password.is_set()
    );

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(i18n::texts(cfg.lang).app_title)
        .with_app_id("kunlun-trading-app")
        .with_inner_size(app::WINDOW_SIZE)
        .with_min_inner_size([960.0, 600.0]);
    match eframe::icon_data::from_png_bytes(ICON_PNG) {
        Ok(icon) => {
            viewport = viewport.with_icon(Arc::new(icon));
        }
        Err(e) => tracing::warn!("gui.main: icon.invalid err=\"{e}\""),
    }
    let launcher = update::launch::default_launcher(cfg.env_file_var.clone());
    let exe = std::env::current_exe().ok();
    let start = update::startup::at_start(
        exe_dir.as_deref(),
        exe.as_deref(),
        update::current_version(),
        args.update_failed.as_deref(),
        launcher.as_ref(),
    );
    let start = match start {
        update::startup::StartAction::Continue(report) => report,
        update::startup::StartAction::Relaunched => {
            tracing::info!("gui.main: stop reason=\"the restored version was started\"");
            drop(logging);
            return ExitCode::SUCCESS;
        }
    };
    let updater = update::Updater::prepare(exe_dir.as_deref());
    let shot_dir = exe_dir.as_deref().map(ui::screenshot::dir_in);
    let export_dir = exe_dir.as_deref().map(ui::export::dir_in);
    let column_file = exe_dir.as_deref().map(model::column_store::file_in);
    let instrument_file = exe_dir.as_deref().map(model::instrument_store::file_in);
    let price_step_file = exe_dir.as_deref().map(model::price_step::file_in);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let (buffer, log_file) = (logging.buffer.clone(), logging.file.clone());
    let result = eframe::run_native(
        "kunlun-trading-app",
        options,
        Box::new(move |cc| {
            let app = app::TradingApp::new(&cc.egui_ctx, cfg, buffer, log_file)
                .with_launcher(launcher)
                .with_updater(updater)
                .with_update_start(start)
                .with_screenshot_dir(shot_dir)
                .with_export_dir(export_dir)
                .with_column_file(column_file)
                .with_instrument_file(instrument_file)
                .with_price_step_file(price_step_file);
            Ok(Box::new(app))
        }),
    );
    let code = match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(
                "gui.main: window.failed err=\"{e}\" note=\"an OpenGL 2.0 driver and a desktop session are required\""
            );
            ExitCode::FAILURE
        }
    };
    tracing::info!("gui.main: stop");
    drop(logging);
    code
}
