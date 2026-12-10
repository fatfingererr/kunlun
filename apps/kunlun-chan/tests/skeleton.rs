//! The window's frames without a connection: the login block alone, and no check for an update.

use std::sync::{Arc, Mutex};

use kunlun_chan::app::ChanApp;
use kunlun_chan::config::embedded_config;
use kunlun_client::Lang;
use kunlun_trading_app::config::{choose_env_file, AppConfig};
use kunlun_trading_app::i18n::texts;
use kunlun_trading_app::logging::SharedLog;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Collects the message of every event.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<String>>>);

struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl Subscriber for Events {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut message = Message(String::new());
        event.record(&mut message);
        self.0.lock().unwrap().push(message.0);
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// The texts drawn in a frame.
fn drawn(out: &egui::FullOutput) -> Vec<String> {
    fn walk(shape: &egui::Shape, texts: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, texts)),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut texts);
    }
    texts
}

#[test]
fn a_logged_out_chan_frame_draws_the_login_block_and_starts_no_update_check() {
    let dir = tempfile::tempdir().unwrap();
    let env_file = dir.path().join(".env");
    std::fs::write(&env_file, "KUNLUN_GUI_UPDATE_CHECK=1\n").unwrap();
    let choice = choose_env_file(Some(env_file), None, None, dir.path(), |_| false);
    let cfg = embedded_config(AppConfig::load(&choice, None, dir.path(), Some(dir.path())));

    let events = Events::default();
    let shown = tracing::subscriber::with_default(events.clone(), || {
        let ctx = egui::Context::default();
        let buffer: SharedLog = Default::default();
        let mut app = ChanApp::new(&ctx, cfg, buffer, None, Some(dir.path().to_path_buf()));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 860.0));
        let mut last = Vec::new();
        // The first frame measures the login block, the second draws it.
        for _ in 0..3 {
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| app.frame(ctx),
            );
            last = drawn(&out);
        }
        last
    });

    let t = texts(Lang::ZhCn);
    assert!(shown.iter().any(|s| s == t.login_button), "{shown:?}");
    assert!(shown.iter().any(|s| s == kunlun_chan::i18n::ZH.logged_out), "{shown:?}");
    // The trading panels are not drawn without a session.
    assert!(!shown.iter().any(|s| s == t.tab_orders), "{shown:?}");
    let events = events.0.lock().unwrap();
    assert!(
        !events.iter().any(|m| m.starts_with("gui.update:")),
        "an update check or install was logged: {events:?}"
    );
}
