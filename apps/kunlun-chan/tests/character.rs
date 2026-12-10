//! The left column against an in-process gateway: the round row and the player's day it shows,
//! the development menu that exists only when switched on, the state kept between runs, and the
//! figure hidden behind a plain badge.

mod support;

use std::path::Path;

use kunlun_chan::app::ChanApp;
use kunlun_chan::character::manifest::ClipId;
use kunlun_chan::character::params::{ParamEvent, Params};
use kunlun_chan::config::ChanConfig;
use kunlun_chan::i18n::ZH;
use kunlun_chan::ui::character_panel::{apply_debug, DebugAction};
use kunlun_trading_app::model::timefmt::now_us;

use self::support::fake_gateway::{FakeGateway, ACCOUNT};
use self::support::{frame, login, until, window};

/// A window logged in to `gw` whose day's orders are in.
fn logged_in(ctx: &egui::Context, dir: &Path, gw: &FakeGateway) -> ChanApp {
    let mut app = window(ctx, dir, gw);
    login(&mut app, ACCOUNT);
    until(ctx, &mut app, "the orders of the day", |a| {
        a.chan.view.is_some() && a.chan.orders_ready()
    });
    app
}

fn drawn(ctx: &egui::Context, app: &mut ChanApp) -> Vec<String> {
    frame(ctx, app, Vec::new()).into_iter().map(|(t, _, _)| t).collect()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.5
}

#[test]
fn the_left_column_shows_the_round_row_and_the_streak_and_the_debug_menu_only_when_switched_on() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    assert!(
        !app.chan.config.debug,
        "the environment variable is not set for the tests"
    );
    drawn(&ctx, &mut app);
    let shown = drawn(&ctx, &mut app);
    let has = |shown: &[String], text: &str| shown.iter().any(|t| t == text);
    for text in [ZH.app_title, ZH.turns_label] {
        assert!(has(&shown, text), "{text}: {shown:?}");
    }
    // The player's day is not in the left column.
    for text in [ZH.today_you, ZH.today_pnl, ZH.today_orders] {
        assert!(!has(&shown, text), "{text}: {shown:?}");
    }
    // Without an AI no round comes, and the row says so (on a weekend: that the market is shut).
    assert!(has(&shown, ZH.round_no_ai) || has(&shown, ZH.round_closed), "{shown:?}");
    // The parameters have no bars, and the streak has no badge before two wins.
    for text in [ZH.param_trust, ZH.param_confidence, ZH.param_calm] {
        assert!(!has(&shown, text), "{text}: {shown:?}");
    }
    assert!(!shown.iter().any(|t| t.contains(ZH.streak_suffix)), "{shown:?}");
    assert!(!has(&shown, ZH.debug_title), "no development menu");

    for _ in 0..2 {
        apply_debug(
            &mut app,
            DebugAction::Param(ParamEvent::ProfitExit { r: 1.0 }),
            now_us(),
        );
    }
    drawn(&ctx, &mut app);
    let shown = drawn(&ctx, &mut app);
    assert!(
        shown.iter().any(|t| t == &format!("2{}", ZH.streak_suffix)),
        "the badge of two wins: {shown:?}"
    );
    assert!(!has(&shown, ZH.debug_title));

    app.chan.config.debug = true;
    drawn(&ctx, &mut app);
    assert!(has(&drawn(&ctx, &mut app), ZH.debug_title), "the menu is there");
}

#[test]
fn the_parameters_are_kept_between_runs_and_a_corrupt_state_file_is_set_aside() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    assert!(near(app.chan.params.confidence, 50.0) && near(app.chan.params.calm, 60.0));
    apply_debug(
        &mut app,
        DebugAction::Param(ParamEvent::ProfitExit { r: 1.0 }),
        now_us(),
    );
    apply_debug(&mut app, DebugAction::Param(ParamEvent::StopOut), now_us());
    apply_debug(
        &mut app,
        DebugAction::Param(ParamEvent::ProfitExit { r: 3.0 }),
        now_us(),
    );
    let expected = app.chan.params.clone();
    assert_eq!(expected.win_streak, 1);
    until(&ctx, &mut app, "the state written", |a| !a.chan.params.is_dirty());
    let file = app.chan.workspace.as_ref().unwrap().dir().join("state.json");
    let kept = Params::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(kept.win_streak, 1);
    assert!(near(kept.confidence, expected.confidence));

    // A new window of the same folder and account starts from what was kept.
    let ctx2 = egui::Context::default();
    let again = logged_in(&ctx2, dir.path(), &gw);
    assert!(near(again.chan.params.confidence, expected.confidence));
    assert!(near(again.chan.params.calm, expected.calm));
    assert_eq!(again.chan.params.win_streak, 1);
    drop(again);

    // A file that is not a state: the defaults, and the file stays beside the new one.
    std::fs::write(&file, "{ not a state").unwrap();
    let ctx3 = egui::Context::default();
    let third = logged_in(&ctx3, dir.path(), &gw);
    assert!(near(third.chan.params.confidence, 50.0));
    assert_eq!(third.chan.params.win_streak, 0);
    let bad = file.with_file_name("state.json.bad");
    assert_eq!(std::fs::read_to_string(bad).unwrap(), "{ not a state");
}

/// Puts a character pack next to the executable in `dir`: the shipped `character.toml` and the
/// small looping fixture as `idle_calm`.
fn pack_beside(dir: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("characters")
        .join("kunlun-chan");
    let pack = dir.join("characters").join("kunlun-chan");
    std::fs::create_dir_all(pack.join("clips")).unwrap();
    std::fs::copy(source.join("character.toml"), pack.join("character.toml")).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("mini_loop.webp"),
        pack.join("clips").join("idle_calm@1x.webp"),
    )
    .unwrap();
}

#[test]
fn hiding_the_figure_shows_the_plain_badge_drops_the_clips_and_is_kept_in_chan_toml() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    pack_beside(dir.path());
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    assert!(!app.chan.config.hide_character, "the figure is shown by default");
    until(&ctx, &mut app, "the calm clip on screen", |a| {
        a.character.playing() == Some(ClipId::IdleCalm)
    });
    let badge = ZH.portrait_missing.chars().next().unwrap().to_string();
    assert!(
        !drawn(&ctx, &mut app).contains(&badge),
        "the clip stands where the badge would"
    );

    // Hidden from the settings: the badge, no clip in memory, the parameters as before.
    app.chan.config.hide_character = true;
    app.chan.config.save(app.chan.exe_dir()).unwrap();
    let shown = drawn(&ctx, &mut app);
    assert!(app.character.is_hidden());
    assert!(shown.contains(&badge), "{shown:?}");
    assert!(shown.iter().any(|t| t == ZH.turns_label), "{shown:?}");
    assert_eq!(app.character.cache().len(), 0);
    assert_eq!(app.character.playing(), None);
    apply_debug(&mut app, DebugAction::Clip(ClipId::Happy), now_us());
    drawn(&ctx, &mut app);
    assert_eq!(app.character.playing(), None, "nothing plays, not even by hand");

    // A new window of the same folder starts hidden and decodes nothing.
    assert!(ChanConfig::load(Some(dir.path())).0.hide_character);
    let ctx2 = egui::Context::default();
    let mut again = ChanApp::new(
        &ctx2,
        support::config_for(dir.path(), &gw),
        Default::default(),
        None,
        Some(dir.path().to_path_buf()),
    );
    for _ in 0..20 {
        drawn(&ctx2, &mut again);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(again.character.is_hidden());
    assert_eq!(again.character.cache().len(), 0);
    drop(again);

    // Shown again: the clip comes back.
    app.chan.config.hide_character = false;
    until(&ctx, &mut app, "the calm clip back on screen", |a| {
        a.character.playing() == Some(ClipId::IdleCalm)
    });
    assert!(!app.character.is_hidden());
}

#[test]
fn a_name_given_is_shown_everywhere_outside_the_settings_and_kept() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    drawn(&ctx, &mut app);
    let before = drawn(&ctx, &mut app);
    assert!(before.iter().any(|t| t == "昆仑酱"), "{before:?}");
    assert_eq!(app.trading.brand.as_ref().unwrap().name, "昆仑酱：AI 交易终端");

    app.rename(" 小美 ").unwrap();
    drawn(&ctx, &mut app);
    let shown = drawn(&ctx, &mut app);
    assert!(shown.iter().any(|t| t == "小美"), "{shown:?}");
    assert!(!shown.iter().any(|t| t.contains("昆仑酱")), "{shown:?}");
    assert_eq!(app.trading.brand.as_ref().unwrap().name, "小美：AI 交易终端");
    assert_eq!(ChanConfig::load(Some(dir.path())).0.name, "小美");

    // A blank name is the default again.
    app.rename("   ").unwrap();
    drawn(&ctx, &mut app);
    let back = drawn(&ctx, &mut app);
    assert!(back.iter().any(|t| t == "昆仑酱"), "{back:?}");
    assert_eq!(ChanConfig::load(Some(dir.path())).0.name, "昆仑酱");
}
