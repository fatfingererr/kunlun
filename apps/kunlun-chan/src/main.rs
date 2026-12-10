#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! kunlun-chan: the AI trading partner of the kunlun trading App. Start-up: settings (`.env` and
//! `connection.env` next to the executable), logging, window. Unlike the trading App it takes no
//! update lock and never checks for an update: the update channel is the trading App's.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use kunlun_chan::app::{ChanApp, ICON_PNG};
use kunlun_chan::brain::mcp;
use kunlun_chan::character::validate;
use kunlun_chan::ui::character_panel::character_dirs;
use kunlun_chan::{build_info, config as chan_config, i18n, layout};
use kunlun_common::config::env::ENV_FILE_VAR;
use kunlun_trading_app::model::log::LogLevel;
use kunlun_trading_app::{config, logging};

/// The address after `--url` when the program was started as the tool bridge of an agent.
fn bridge_url(args: &[std::ffi::OsString]) -> Option<String> {
    if !args.iter().any(|a| a == mcp::BRIDGE_FLAG) {
        return None;
    }
    let at = args.iter().position(|a| a == "--url")?;
    args.get(at + 1).map(|u| u.to_string_lossy().into_owned())
}

fn main() -> ExitCode {
    // The bridge an agent without HTTP tool servers starts: no window, no settings, no log.
    let raw: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if raw.iter().any(|a| a == mcp::BRIDGE_FLAG) {
        return match bridge_url(&raw) {
            Some(url) => ExitCode::from(u8::try_from(mcp::run_bridge(&url)).unwrap_or(2)),
            None => ExitCode::from(2),
        };
    }
    // The check of a character pack: no window, no settings, no login, no log; the exit code says.
    if let Some(folder) = validate::flag_value(&raw) {
        let folder = folder.or_else(|| {
            character_dirs(config::exe_dir().as_deref())
                .into_iter()
                .find(|d| d.is_dir())
        });
        return match folder {
            Some(dir) => {
                let (code, text) = validate::check_folder(&dir);
                print!("{text}");
                ExitCode::from(code)
            }
            None => {
                println!("{} needs the folder of the character pack", validate::FLAG);
                ExitCode::from(2)
            }
        };
    }
    let args = config::parse_args(raw.iter().cloned());
    if args.help {
        println!("{}", i18n::USAGE);
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!("kunlun-chan {}", build_info::VERSION);
        return ExitCode::SUCCESS;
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
    let cfg = chan_config::embedded_config(config::AppConfig::load(
        &choice,
        args.connection_file.as_deref(),
        &cwd,
        exe_dir.as_deref(),
    ));
    let logging = logging::init_named("kunlun-chan", &cfg.tz, exe_dir.as_deref(), &cwd);
    tracing::info!(
        "chan.main: start version={} commit={} built={} target={} debug_build={} tz={}",
        build_info::VERSION,
        build_info::COMMIT,
        build_info::BUILD_DATE,
        build_info::TARGET,
        cfg!(debug_assertions),
        cfg.tz
    );
    for (level, note) in &cfg.notes {
        match level {
            LogLevel::Error => tracing::error!("chan.{note}"),
            LogLevel::Warn => tracing::warn!("chan.{note}"),
            LogLevel::Info => tracing::info!("chan.{note}"),
        }
    }
    for arg in &args.unknown {
        tracing::warn!("chan.main: arg.ignored value={arg:?}");
    }
    if args.update_keys || args.apply_update || args.recover {
        tracing::warn!("chan.main: arg.ignored note=\"the update options belong to the trading App\"");
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(i18n::title_of(
            &chan_config::ChanConfig::load(exe_dir.as_deref()).0.name,
        ))
        .with_app_id("kunlun-chan")
        .with_inner_size(layout::WINDOW_SIZE)
        .with_min_inner_size(layout::MIN_WINDOW_SIZE);
    match eframe::icon_data::from_png_bytes(ICON_PNG) {
        Ok(icon) => {
            viewport = viewport.with_icon(Arc::new(icon));
        }
        Err(e) => tracing::warn!("chan.main: icon.invalid err=\"{e}\""),
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let (buffer, log_file) = (logging.buffer.clone(), logging.file.clone());
    let result = eframe::run_native(
        "kunlun-chan",
        options,
        Box::new(move |cc| Ok(Box::new(ChanApp::new(&cc.egui_ctx, cfg, buffer, log_file, exe_dir)))),
    );
    let code = match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(
                "chan.main: window.failed err=\"{e}\" note=\"an OpenGL 2.0 driver and a desktop session are required\""
            );
            ExitCode::FAILURE
        }
    };
    tracing::info!("chan.main: stop");
    drop(logging);
    code
}
