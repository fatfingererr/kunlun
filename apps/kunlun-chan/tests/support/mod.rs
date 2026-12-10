//! What the integration tests share: an in-process gateway and the settings that point a window
//! at it.

#![allow(dead_code)]

pub mod fake_gateway;

use std::path::Path;
use std::time::{Duration, Instant};

use kunlun_chan::app::ChanApp;
use kunlun_chan::config::embedded_config;
use kunlun_chan::layout::WINDOW_SIZE;
use kunlun_trading_app::config::{AppConfig, ConnectionConfig};

use self::fake_gateway::{FakeGateway, PASSWORD};

/// Settings for a window of the folder `dir` that logs in to `gw`: the gateway's address and CA
/// certificate, no backup port, no check for a newer version.
pub fn config_for(dir: &Path, gw: &FakeGateway) -> AppConfig {
    let ca = dir.join("ca.pem");
    std::fs::write(&ca, &gw.ca_pem).unwrap();
    let file = dir.join("connection.env");
    std::fs::write(
        &file,
        format!(
            "KUNLUN_GATEWAY_ADDR={}\nKUNLUN_GATEWAY_BACKUP_PORTS=none\nKUNLUN_TLS_CA={}\n",
            gw.addr,
            ca.display()
        ),
    )
    .unwrap();
    let (connection, _) = ConnectionConfig::resolve(Some(&file), Some(dir), dir, |_| None, chrono::Utc::now());
    let cfg = AppConfig::from_lookup(
        |k| (k == "KUNLUN_GUI_UPDATE_CHECK").then(|| "0".to_string()),
        connection,
    );
    embedded_config(cfg)
}

/// A window of the folder `dir` that is not logged in. Its AI setting chooses no model, so that no
/// test starts an agent installed on the machine.
pub fn window(ctx: &egui::Context, dir: &Path, gw: &FakeGateway) -> ChanApp {
    let config = dir.join("config");
    std::fs::create_dir_all(&config).unwrap();
    if !config.join("ai.toml").exists() {
        std::fs::write(config.join("ai.toml"), r#"default = "none""#).unwrap();
    }
    ChanApp::new(
        ctx,
        config_for(dir, gw),
        Default::default(),
        None,
        Some(dir.to_path_buf()),
    )
}

/// Starts logging `app` in as `account`.
pub fn login(app: &mut ChanApp, account: &str) {
    app.trading.login.account = account.to_string();
    app.trading.login.password = PASSWORD.to_string();
    app.trading.start_login();
}

/// One frame of the whole window at the size it opens with; the texts it drew come back.
pub fn frame(
    ctx: &egui::Context,
    app: &mut ChanApp,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Pos2, egui::Vec2)> {
    frame_at(ctx, app, WINDOW_SIZE, events)
}

/// One frame of the whole window at `size`; the texts it drew come back.
pub fn frame_at(
    ctx: &egui::Context,
    app: &mut ChanApp,
    size: [f32; 2],
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Pos2, egui::Vec2)> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::from(size));
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        },
        |ctx| app.frame(ctx),
    );
    let mut texts = Vec::new();
    fn walk(shape: &egui::Shape, texts: &mut Vec<(String, egui::Pos2, egui::Vec2)>) {
        match shape {
            egui::Shape::Text(t) => texts.push((t.galley.text().to_string(), t.pos, t.galley.size())),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, texts)),
            _ => {}
        }
    }
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut texts);
    }
    texts
}

/// Runs frames of `app` until `done` holds; fails after twenty seconds.
pub fn until(ctx: &egui::Context, app: &mut ChanApp, what: &str, mut done: impl FnMut(&mut ChanApp) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        frame(ctx, app, Vec::new());
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
