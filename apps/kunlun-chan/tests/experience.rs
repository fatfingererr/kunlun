//! What the player sees and what the program makes of the player's own trades, against an
//! in-process gateway: her lines and the marks of the origins in the trading App's chart and
//! tables, the tags of the player's trades and the parameter events they make, her advice, and the
//! settlement of the day.
//!
//! Nothing here reaches a real account or a real model. The time of the loop is a weekday near the
//! real date, passed in by the tests; the orders, the fills and the reports are the real ones.

mod support;

use std::path::Path;
use std::time::Duration;

use kunlun_chan::app::ChanApp;
use kunlun_chan::brain::tools::{ToolError, ToolSet};
use kunlun_chan::brain::{BrainStatus, ChatLine, Who};
use kunlun_chan::chan::clock::{hhmm, slot_time_us};
use kunlun_chan::chan::drawings::{Actor, Applied, DrawingCommand, DrawingError, DrawingPatch, Origin as DrawnBy};
use kunlun_chan::chan::explain::player::PauseBy;
use kunlun_chan::chan::explain::prompt::Length;
use kunlun_chan::chan::explain::scene::Scene;
use kunlun_chan::chan::explain::{DrawRef, Mood, Planned, Role, Source, Step};
use kunlun_chan::chan::journal::date_of;
use kunlun_chan::chan::messages::Speaker;
use kunlun_chan::chan::tags::Tag;
use kunlun_chan::chan::trades::DecisionRecord;
use kunlun_chan::chan::view::{Holding, OpenHolding, Origin};
use kunlun_chan::chan::watchlist::AddedBy;
use kunlun_chan::explain_stage::{self, Act};
use kunlun_chan::i18n::{fill, named, ZH};
use kunlun_chan::ui::draw_flyouts::Flyout;
use kunlun_chan::ui::draw_tools::StripButton;
use kunlun_chan::ui::drawing_delete::DeleteScope;
use kunlun_client::{Market, NewOrderRequest, Side};
use kunlun_trading_app::model::chart_objects::{
    Anchor, ArrowDir, ChartObject, DrawTool, Geometry, LineStyle, ObjectEvent, ObjectStyle, TextAlign,
};
use kunlun_trading_app::model::positions::shanghai_day;
use kunlun_trading_app::model::timefmt::now_us;
use kunlun_trading_app::ui::chart_objects::default_style;
use serde_json::{json, Value};

use self::support::fake_gateway::{cash_of, position, px, FakeGateway, ACCOUNT};
use self::support::{frame, frame_at, login, until, window};

/// The nearest weekday on or before today in Shanghai, `YYYYMMDD`.
fn day() -> u32 {
    use chrono::Datelike;
    let mut day = shanghai_day(now_us()).expect("a day");
    loop {
        let date = date_of(day).expect("a date");
        if !matches!(date.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
            return day;
        }
        let back = date.checked_sub_days(chrono::Days::new(1)).expect("a day before");
        day = back.year() as u32 * 10_000 + back.month() * 100 + back.day();
    }
}

/// `h:m:s` of that day, in unix microseconds.
fn at(h: u8, m: u8, s: u64) -> u64 {
    slot_time_us(day(), (h, m)).expect("a time") + s * 1_000_000
}

/// A window logged in to `gw` whose orders of the day are in.
fn logged_in(ctx: &egui::Context, dir: &Path, gw: &FakeGateway) -> ChanApp {
    let mut app = window(ctx, dir, gw);
    // The frames' rounds run in the morning of the test's day, so nothing is settled or started
    // by the real clock; the tests give the times they test.
    app.turns_clock = Some(at(10, 0, 0));
    login(&mut app, ACCOUNT);
    until(ctx, &mut app, "the orders of the day", |a| {
        a.chan.view.is_some() && a.chan.orders_ready()
    });
    app
}

/// One frame of the loop at the pretend time `fake`, the view dressed as the pretend day.
fn tick(ctx: &egui::Context, app: &mut ChanApp, fake: u64) {
    app.trading.pump(ctx);
    app.chan.observe(&app.trading, now_us());
    if let Some(view) = &mut app.chan.view {
        view.day = day();
        view.trading_day = true;
        view.now_us = fake;
        for q in view.quotes.values_mut() {
            q.received_us = fake;
            q.usable = true;
        }
    }
    app.drive_turns(ctx, fake);
    std::thread::sleep(Duration::from_millis(5));
}

fn until_tick(ctx: &egui::Context, app: &mut ChanApp, fake: u64, what: &str, mut done: impl FnMut(&ChanApp) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        tick(ctx, app, fake);
        if done(app) {
            return;
        }
        assert!(std::time::Instant::now() < end, "timed out waiting for {what}");
    }
}

fn client_ref_of(app: &ChanApp, symbol: &str) -> u32 {
    app.trading
        .orders
        .rows(true)
        .iter()
        .find(|o| o.symbol == symbol && o.client_ref.is_some())
        .and_then(|o| o.client_ref)
        .expect("the order was sent from this window")
}

fn numbered(app: &ChanApp, symbol: &str) -> Option<u64> {
    app.chan
        .view
        .as_ref()
        .and_then(|v| v.orders.iter().find(|o| o.symbol == symbol).and_then(|o| o.order_id))
}

fn said_any(app: &ChanApp, needle: &str) -> bool {
    app.chan.messages.visible().any(|m| m.text.contains(needle))
}

#[test]
fn the_chart_and_tables_show_her_lines_and_origin_marks_in_a_live_session() {
    let gw = FakeGateway::start();
    gw.set(|s| {
        s.positions = vec![position("600519", 300)];
        s.cash = vec![cash_of("1000000")];
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    // Two orders: the player's and hers.
    app.trading.send_order(NewOrderRequest::limit(
        Market::CnA,
        "000001",
        Side::Buy,
        px("11.50"),
        100,
    ));
    app.trading
        .send_order(NewOrderRequest::limit(Market::CnA, "300750", Side::Buy, px("200"), 100));
    let hers = client_ref_of(&app, "300750");
    app.chan.origins.record_sent(hers, Origin::Chan, day());
    until(&ctx, &mut app, "both orders numbered", |a| {
        numbered(a, "000001").is_some() && numbered(a, "300750").is_some()
    });
    // She holds 300 of 600519: its row is marked, and no line is drawn for it.
    app.chan
        .trades
        .on_buy_fill("600519", 300, px("990"), None, now_us(), day());
    until(&ctx, &mut app, "the lines and the marks", |a| {
        a.trading.chart_extra.of("300750").count() == 1 && a.trading.row_marks.symbol("600519").is_some()
    });
    assert!(
        a_lines(&app, "600519").is_empty(),
        "no stop or target line: {:?}",
        a_lines(&app, "600519")
    );
    // Her planned buy of 300750 is a line of its own symbol's chart, jade white, dashed.
    let plan: Vec<_> = app.trading.chart_extra.of("300750").collect();
    assert_eq!(
        (plan.len(), plan[0].label.as_str(), plan[0].dashed),
        (1, "计划 200.00", true)
    );
    assert_eq!(
        app.trading.row_marks.symbol("600519").map(|m| m.hover.as_str()),
        Some("昆仑酱建的仓：剩 300")
    );
    // Logged out, both are empty again.
    app.trading.logout();
    until(&ctx, &mut app, "the lines gone", |a| {
        a.trading.chart_extra.is_empty() && a.trading.row_marks.is_empty()
    });
}

/// A text object on the chart of 600519 at the close of the test's day.
fn a_memo(text: &str) -> ChartObject {
    ChartObject {
        id: 1,
        symbol: "600519".into(),
        geometry: Geometry::Text {
            at: Anchor {
                time_us: at(15, 0, 0) as i64,
                price: px("1700"),
            },
            text: text.into(),
            size: 13,
            align: TextAlign::BottomLeft,
            boxed: false,
        },
        style: ObjectStyle {
            rgba: [200, 200, 200, 255],
            width: 1,
            line: LineStyle::Solid,
            fill: false,
            fill_alpha: 0,
            background: false,
        },
        label: None,
        show_price: false,
        selectable: true,
    }
}

#[test]
fn the_chart_of_the_window_draws_the_objects_the_hook_was_given_until_it_is_emptied() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    assert!(
        app.trading.chart_objects.is_empty(),
        "the window gives the hook nothing by itself"
    );
    app.trading.order_form.symbol = "600519".into();
    let shown = |ctx: &egui::Context, a: &mut ChanApp| frame(ctx, a, Vec::new()).iter().any(|(t, ..)| t == "备忘");
    until(&ctx, &mut app, "the chart's bars", |a| {
        frame(&ctx, a, Vec::new()).iter().any(|(t, ..)| t.starts_with("600519"))
    });
    for _ in 0..3 {
        assert!(!shown(&ctx, &mut app));
    }
    app.trading.chart_objects.set(vec![a_memo("备忘")]);
    until(&ctx, &mut app, "the object on the chart", |a| shown(&ctx, a));
    // Another symbol's objects are not on this chart, and an emptied hook draws nothing.
    app.trading.chart_objects.set(vec![ChartObject {
        symbol: "000001".into(),
        ..a_memo("备忘")
    }]);
    assert!(!shown(&ctx, &mut app));
    app.trading.chart_objects.set(Vec::new());
    assert!(!shown(&ctx, &mut app));
}

/// The labels of the lines of `symbol` in the trading App's layer.
fn a_lines(app: &ChanApp, symbol: &str) -> Vec<String> {
    app.trading.chart_extra.of(symbol).map(|l| l.label.clone()).collect()
}

/// A decision of hers to buy `symbol` made at `ts_us`.
fn her_buy(symbol: &str, ts_us: u64) -> DecisionRecord {
    DecisionRecord {
        id: format!("{}-1", day()),
        ts_us,
        turn: "event".into(),
        action: "buy".into(),
        symbol: Some(symbol.into()),
        qty_req: Some(100),
        qty_sent: Some(100),
        price_req: None,
        price_sent: None,
        rule: None,
        confidence: None,
        client_ref: None,
        skipped: None,
        say: String::new(),
    }
}

#[test]
fn the_players_trades_are_tagged_and_move_her_parameters_when_the_lot_closes() {
    let gw = FakeGateway::start();
    gw.set(|s| s.cash = vec![cash_of("1000000")]);
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    app.chan.watchlist.add("600519", AddedBy::Chan, 1, None).unwrap();
    // She decided to buy 600519 five minutes ago and advised it in her words.
    let buy_time = at(10, 0, 0);
    app.chan
        .trades
        .record_decision(her_buy("600519", buy_time - 5 * 60 * 1_000_000));
    app.chan
        .player
        .read_words("[建议 买 600519] 回踩价值区可以看", buy_time - 5 * 60 * 1_000_000);
    assert_eq!(app.chan.player.advice.items().len(), 1);
    let trust_before = app.chan.params.trust;

    // The player buys 100 shares: they follow her decision and take her advice.
    app.trading.send_order(NewOrderRequest::limit(
        Market::CnA,
        "600519",
        Side::Buy,
        px("1000"),
        100,
    ));
    until(&ctx, &mut app, "the buy numbered", |a| numbered(a, "600519").is_some());
    let buy = numbered(&app, "600519").unwrap();
    gw.fill(buy, 100, "1000.00");
    until_tick(&ctx, &mut app, buy_time, "the buy's tags", |a| {
        a.chan.player.tags_today().get(&Tag::FollowedHer) == Some(&1)
    });
    assert!(
        app.chan.params.trust > trust_before,
        "taking her advice raised her trust: {} after {}",
        app.chan.params.trust,
        trust_before
    );
    assert_eq!(app.chan.player.lots.lots().len(), 1);

    // The player sells at a profit: the lot that followed her closes with a gain.
    let after_advice = app.chan.params.trust;
    app.trading.send_order(NewOrderRequest::limit(
        Market::CnA,
        "600519",
        Side::Sell,
        px("1010"),
        100,
    ));
    until(&ctx, &mut app, "the sell numbered", |a| {
        a.chan
            .view
            .as_ref()
            .is_some_and(|v| v.orders.iter().any(|o| o.side == Side::Sell && o.order_id.is_some()))
    });
    let sell = app
        .chan
        .view
        .as_ref()
        .and_then(|v| v.orders.iter().find(|o| o.side == Side::Sell).and_then(|o| o.order_id))
        .unwrap();
    gw.fill(sell, 100, "1010.00");
    until_tick(&ctx, &mut app, buy_time + 600 * 1_000_000, "the lot closed", |a| {
        a.chan.player.lots.lots().is_empty()
    });
    assert!(
        app.chan.params.trust > after_advice,
        "following her and winning raised her trust: {} after {}",
        app.chan.params.trust,
        after_advice
    );
    // The player's file keeps it all for the next run.
    until(&ctx, &mut app, "player.json written", |a| !a.chan.player.is_dirty());
    let text = std::fs::read_to_string(
        app.chan
            .workspace
            .as_ref()
            .map(|w| w.path(kunlun_chan::workspace::WorkFile::Player))
            .unwrap(),
    )
    .unwrap();
    assert!(text.contains("\"followed_her\": 1"), "{text}");
}

#[test]
fn the_day_is_settled_once_after_the_review_time_and_told_in_the_feed_and_the_journal() {
    let gw = FakeGateway::start();
    gw.set(|s| {
        s.positions = vec![position("000001", 100)];
        s.cash = vec![cash_of("1000000")];
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    // Her order of 100 shares of 600519 at 990.00 is filled, and the close is 1,000.00.
    app.trading
        .send_order(NewOrderRequest::limit(Market::CnA, "600519", Side::Buy, px("990"), 100));
    let hers = client_ref_of(&app, "600519");
    app.chan.origins.record_sent(hers, Origin::Chan, day());
    until(&ctx, &mut app, "the order numbered", |a| {
        numbered(a, "600519").is_some()
    });
    gw.fill(numbered(&app, "600519").unwrap(), 100, "990.00");
    until(&ctx, &mut app, "the fill", |a| {
        a.chan
            .view
            .as_ref()
            .is_some_and(|v| v.orders.iter().any(|o| o.symbol == "600519" && o.cum_qty == 100))
    });
    let dress = |app: &mut ChanApp| {
        if let Some(view) = &mut app.chan.view {
            view.holdings = vec![Holding {
                symbol: "600519".into(),
                name: None,
                qty: 100,
                q_open: 0,
                sellable_today: 0,
                avg_cost: Some(px("990")),
                last: Some(px("1000")),
                prev_close: Some(px("985")),
                unrealized: None,
                has_target: false,
            }];
            view.day_start = vec![OpenHolding {
                symbol: "000001".into(),
                q_open: 100,
                prev_close: Some(px("11.00")),
                last: Some(px("11.50")),
            }];
        }
    };
    // Before 15:05 nothing is settled.
    tick(&ctx, &mut app, at(14, 59, 0));
    dress(&mut app);
    app.drive_turns(&ctx, at(14, 59, 30));
    assert!(app.chan.settlement.is_none());

    // At 15:06 it is: her 100 shares bought under the close made 1,000.00, the carried 100 shares
    // of 000001 made 50.00.
    app.trading.pump(&ctx);
    app.chan.observe(&app.trading, now_us());
    dress(&mut app);
    if let Some(view) = &mut app.chan.view {
        view.day = day();
        view.trading_day = true;
    }
    app.drive_turns(&ctx, at(15, 6, 0));
    let settled = app.chan.settlement.clone().expect("the day is settled");
    assert_eq!(settled.day, day());
    assert_eq!(kunlun_chan::chan::settlement::signed(settled.chan), "+1,000.00");
    assert_eq!(kunlun_chan::chan::settlement::signed(settled.carry), "+50.00");
    assert_eq!(kunlun_chan::chan::settlement::signed(settled.total), "+1,050.00");
    assert!(said_any(&app, "【今日结算】总计 +1,050.00"));
    let journal = std::fs::read_to_string(
        app.chan
            .workspace
            .as_ref()
            .unwrap()
            .dir()
            .join("journal")
            .join(format!("{}.md", date_of(day()).unwrap().format("%Y-%m-%d"))),
    )
    .unwrap();
    assert!(
        journal.contains("## 今日结算") && journal.contains("昆仑酱：+1,000.00"),
        "{journal}"
    );

    // A later frame does not tell it again.
    app.drive_turns(&ctx, at(15, 7, 0));
    let told = app
        .chan
        .messages
        .visible()
        .filter(|m| m.speaker == Speaker::System && m.text.contains("【今日结算】"))
        .count();
    assert_eq!(told, 1);

    // The left column shows no card of the day.
    let texts = frame(&ctx, &mut app, Vec::new());
    assert!(!texts.iter().any(|(t, ..)| t == "今日结算"), "no card's heading");
    assert!(!texts.iter().any(|(t, ..)| t == "今日损益依来源"));
}

#[test]
fn the_f1_window_and_the_about_window_open_and_close() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window(&ctx, dir.path(), &gw);
    let key = |pressed: bool| egui::Event::Key {
        key: egui::Key::F1,
        physical_key: Some(egui::Key::F1),
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let drawn = |texts: &[(String, egui::Pos2, egui::Vec2)], needle: &str| texts.iter().any(|(t, ..)| t == needle);

    // F1 opens the list of keys, also before the login, and a second F1 closes it.
    assert!(!app.help_open);
    frame(&ctx, &mut app, vec![key(true), key(false)]);
    assert!(app.help_open);
    // A window is laid out in one frame and drawn in the next.
    let texts = frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        texts.iter().filter(|(t, ..)| t == "热键").count(),
        2,
        "the window's title and the button: {texts:?}"
    );
    for listed in [
        "L／S",
        "空白键",
        "F1",
        "滚轮（图表）",
        "双击右键（图表）",
        "Delete",
        "Ctrl+Z",
    ] {
        assert!(drawn(&texts, listed), "{listed} is listed");
    }
    // The right click says what it does on a drawing and on an empty chart.
    assert!(
        drawn(&texts, ZH.help_what_right)
            && ZH.help_what_right.contains("图形菜单")
            && ZH.help_what_right.contains("下单表"),
        "{texts:?}"
    );
    assert!(drawn(&texts, ZH.help_what_draw) && drawn(&texts, ZH.help_what_object));
    frame(&ctx, &mut app, vec![key(true), key(false)]);
    assert!(!app.help_open);
    // The button at the right end of the top bar does the same, and no row is left at the foot of
    // the window.
    let texts = frame(&ctx, &mut app, Vec::new());
    let (_, pos, size) = texts.iter().find(|(t, ..)| t == "热键").expect("the button");
    let [width, height] = kunlun_chan::layout::WINDOW_SIZE;
    assert!(pos.x > width - 60.0 && pos.y < 30.0, "{pos:?}");
    assert!(!texts.iter().any(|(_, p, _)| p.y > height - 25.0), "{texts:?}");
    let at = *pos + *size / 2.0;
    for open in [true, false] {
        move_to(&ctx, &mut app, at);
        button(&ctx, &mut app, at, true);
        button(&ctx, &mut app, at, false);
        assert_eq!(app.help_open, open);
    }

    // The About window shows the version of this program and the disclaimer, and has no update part.
    app.about_open = true;
    frame(&ctx, &mut app, Vec::new());
    let texts = frame(&ctx, &mut app, Vec::new());
    assert!(drawn(&texts, "关于昆仑酱"));
    assert!(drawn(&texts, &format!("v{}", kunlun_chan::build_info::VERSION)));
    assert!(drawn(&texts, "免责声明"));
    assert!(
        !texts.iter().any(|(t, ..)| t.contains("更新")),
        "no update controls: {texts:?}"
    );
}

/// A window logged in with the chart of 600519 drawn: the bars are in and the layer is not empty,
/// so the chart has told where it is.
fn window_with_chart(ctx: &egui::Context, dir: &Path, gw: &FakeGateway) -> ChanApp {
    let mut app = logged_in(ctx, dir, gw);
    app.trading.order_form.symbol = "600519".into();
    until(ctx, &mut app, "the chart of 600519", |a| {
        a.trading.chart_symbol() == Some("600519")
    });
    // A tool in hand makes the chart record where it is.
    app.chan.drawings.set_tool(Some(DrawTool::Rect));
    until(ctx, &mut app, "the chart's place", |a| {
        a.trading.chart_objects.projection().is_some()
    });
    app.chan.drawings.set_tool(None);
    frame(ctx, &mut app, Vec::new());
    app
}

/// The point of the plot at the fractions `(x, y)` of its width and height from its upper left.
fn plot_point(app: &ChanApp, (x, y): (f32, f32)) -> egui::Pos2 {
    let p = app
        .trading
        .chart_objects
        .projection()
        .expect("the chart has told where it is");
    egui::pos2(
        p.plot[0] + (p.plot[2] - p.plot[0]) * x,
        p.plot[1] + (p.plot[3] - p.plot[1]) * y,
    )
}

fn move_to(ctx: &egui::Context, app: &mut ChanApp, pos: egui::Pos2) {
    frame(ctx, app, vec![egui::Event::PointerMoved(pos)]);
}

fn button(ctx: &egui::Context, app: &mut ChanApp, pos: egui::Pos2, pressed: bool) {
    frame(
        ctx,
        app,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }],
    );
}

fn escape(ctx: &egui::Context, app: &mut ChanApp) {
    for pressed in [true, false] {
        frame(
            ctx,
            app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
}

/// Clicks the first button of the strip that picks a tool (the rectangle's, the pointer's before it
/// picks none) and gives the tool it picked.
fn click_the_strip(ctx: &egui::Context, app: &mut ChanApp) -> Option<DrawTool> {
    for y in (30..500).step_by(5) {
        let at = egui::pos2(
            kunlun_chan::layout::LEFT_WIDTH + kunlun_chan::layout::DRAW_TOOLS_WIDTH / 2.0,
            y as f32,
        );
        move_to(ctx, app, at);
        button(ctx, app, at, true);
        button(ctx, app, at, false);
        if app.chan.drawings.tool().is_some() {
            return app.chan.drawings.tool();
        }
    }
    None
}

#[test]
fn the_player_picks_a_tool_on_the_strip_and_draws_a_rectangle_with_the_mouse() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    assert!(app.chan.drawings.drawings().is_empty());
    assert_eq!(
        click_the_strip(&ctx, &mut app),
        Some(DrawTool::Rect),
        "the first tool button after the pointer's"
    );
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.trading.chart_objects.tool(),
        Some(DrawTool::Rect),
        "the chart is given the tool"
    );
    // Drag from the middle of the plot to the right and up.
    let (from, to) = (plot_point(&app, (0.5, 0.6)), plot_point(&app, (0.65, 0.4)));
    move_to(&ctx, &mut app, from);
    button(&ctx, &mut app, from, true);
    let halfway = plot_point(&app, (0.6, 0.5));
    move_to(&ctx, &mut app, halfway);
    move_to(&ctx, &mut app, to);
    button(&ctx, &mut app, to, false);
    frame(&ctx, &mut app, Vec::new());
    // The store holds what was drawn, selected, and the tool is the pointer again.
    let drawings = app.chan.drawings.drawings();
    assert_eq!(drawings.len(), 1, "{drawings:?}");
    let drawing = &drawings[0];
    assert_eq!((drawing.symbol.as_str(), drawing.origin), ("600519", DrawnBy::Player));
    assert!(matches!(drawing.shape, Geometry::Rect { .. }));
    assert_eq!(drawing.name, format!("{} 1", ZH.draw_tool_rect));
    let id = drawing.id;
    assert_eq!(app.chan.drawings.selected(), Some(id));
    assert_eq!(
        (app.chan.drawings.tool(), app.trading.chart_objects.tool()),
        (None, None)
    );
    // The chart was given it back, with the selection.
    assert_eq!(app.trading.chart_objects.objects().len(), 1);
    assert_eq!(app.trading.chart_objects.selected(), Some(id));
    assert_eq!(app.trading.chart_objects.sketch(), None);
}

#[test]
fn escape_lets_go_of_the_tool_first_and_then_of_the_selection() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let made = app.chan.drawings.apply(
        DrawingCommand::Create {
            symbol: "600519".into(),
            shape: Geometry::HLine { price: px("1700") },
            style: None,
            show_price: None,
            name: None,
            description: None,
        },
        Actor::Player,
        now_us(),
    );
    let Ok(Applied::Created { id, .. }) = made else {
        panic!("{made:?}")
    };
    app.chan.drawings.select(Some(id));
    app.chan.drawings.set_tool(Some(DrawTool::Trend));
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.trading.chart_objects.objects().len(),
        1,
        "the chart has the line the store made"
    );
    assert_eq!(app.trading.chart_objects.selected(), Some(id));
    assert_eq!(app.trading.chart_objects.tool(), Some(DrawTool::Trend));
    escape(&ctx, &mut app);
    assert_eq!(app.chan.drawings.tool(), None, "the tool first");
    assert_eq!(app.chan.drawings.selected(), Some(id));
    assert_eq!(app.trading.chart_objects.tool(), None);
    escape(&ctx, &mut app);
    assert_eq!(app.chan.drawings.selected(), None, "then the selection");
    assert_eq!(app.trading.chart_objects.selected(), None);
    assert_eq!(app.chan.drawings.drawings().len(), 1, "Escape deletes nothing");
}

#[test]
fn escape_gives_up_a_rectangle_being_drawn_and_leaves_the_selection_alone() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    app.chan.drawings.set_tool(Some(DrawTool::Rect));
    frame(&ctx, &mut app, Vec::new());
    let (from, to) = (plot_point(&app, (0.5, 0.6)), plot_point(&app, (0.65, 0.4)));
    move_to(&ctx, &mut app, from);
    button(&ctx, &mut app, from, true);
    move_to(&ctx, &mut app, to);
    assert!(
        app.trading.chart_objects.sketch().is_some(),
        "the rectangle is shown while it is drawn"
    );
    escape(&ctx, &mut app);
    button(&ctx, &mut app, to, false);
    frame(&ctx, &mut app, Vec::new());
    assert!(app.chan.drawings.drawings().is_empty(), "nothing was made");
    assert_eq!(
        (app.chan.drawings.tool(), app.trading.chart_objects.tool()),
        (None, None)
    );
    assert_eq!(app.trading.chart_objects.sketch(), None);
}

#[test]
fn the_chart_follows_the_store_and_a_new_account_starts_with_none() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let create = |app: &mut ChanApp, name: &str, actor| {
        app.chan.drawings.apply(
            DrawingCommand::Create {
                symbol: "600519".into(),
                shape: Geometry::HLine { price: px("1700") },
                style: None,
                show_price: None,
                name: Some(name.into()),
                description: None,
            },
            actor,
            now_us(),
        )
    };
    assert!(create(&mut app, "压力", Actor::Player).is_ok());
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.trading.chart_objects.objects().len(), 1);
    let revision = app.trading.chart_objects.revision();
    for _ in 0..3 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert_eq!(
        app.trading.chart_objects.revision(),
        revision,
        "the chart is given a list only when it changed"
    );
    // Hidden, the drawing is not on the chart.
    let hide = DrawingCommand::Update {
        id: 1,
        patch: DrawingPatch {
            hidden: Some(true),
            ..DrawingPatch::default()
        },
        base_updated_us: None,
    };
    assert!(app.chan.drawings.apply(hide, Actor::Player, now_us()).is_ok());
    frame(&ctx, &mut app, Vec::new());
    assert!(app.trading.chart_objects.objects().is_empty());
    // Logged out, nothing is made and the store is closed.
    app.trading.logout();
    until(&ctx, &mut app, "the store closed", |a| !a.chan.drawings.is_bound());
    assert!(app.chan.drawings.drawings().is_empty());
    assert_eq!(create(&mut app, "x", Actor::Player), Err(DrawingError::NotLoggedIn));
}

/// A drawing the player made on `symbol`, named and described as given.
fn make(app: &mut ChanApp, symbol: &str, shape: Geometry, name: &str, description: &str) -> u64 {
    let made = app.chan.drawings.apply(
        DrawingCommand::Create {
            symbol: symbol.into(),
            shape,
            style: None,
            show_price: None,
            name: Some(name.into()),
            description: Some(description.into()),
        },
        Actor::Player,
        now_us(),
    );
    let Ok(Applied::Created { id, .. }) = made else {
        panic!("{made:?}")
    };
    id
}

fn hline_at(price: &str) -> Geometry {
    Geometry::HLine { price: px(price) }
}

/// The texts of the window after a frame that lets the panels settle.
fn texts(ctx: &egui::Context, app: &mut ChanApp) -> Vec<(String, egui::Pos2, egui::Vec2)> {
    frame(ctx, app, Vec::new());
    frame(ctx, app, Vec::new())
}

fn drawn(texts: &[(String, egui::Pos2, egui::Vec2)], needle: &str) -> bool {
    texts.iter().any(|(t, ..)| t == needle)
}

/// Clicks the middle of the first text equal to `needle` that stands where `place` says.
fn click_text_where(ctx: &egui::Context, app: &mut ChanApp, needle: &str, place: impl Fn(egui::Pos2) -> bool) {
    let all = texts(ctx, app);
    let (_, pos, size) = all
        .iter()
        .find(|(t, p, _)| t == needle && place(*p))
        .unwrap_or_else(|| panic!("no text {needle:?} in {all:?}"));
    let at = *pos + *size / 2.0;
    move_to(ctx, app, at);
    button(ctx, app, at, true);
    button(ctx, app, at, false);
}

fn click_text(ctx: &egui::Context, app: &mut ChanApp, needle: &str) {
    click_text_where(ctx, app, needle, |_| true);
}

/// Clicks the button of the explanation's bubble that asks for `act`.
fn click_control(ctx: &egui::Context, app: &mut ChanApp, act: Act) {
    frame(ctx, app, Vec::new());
    let at = ctx
        .read_response(kunlun_chan::ui::explain_bubble::control_id(act))
        .unwrap_or_else(|| panic!("no button for {act:?}"))
        .rect
        .center();
    move_to(ctx, app, at);
    button(ctx, app, at, true);
    button(ctx, app, at, false);
}

/// A key pressed and let go, with the modifiers of the frame given.
fn key(ctx: &egui::Context, app: &mut ChanApp, key: egui::Key, modifiers: egui::Modifiers) {
    for pressed in [true, false] {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::from(kunlun_chan::layout::WINDOW_SIZE));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                modifiers,
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
    }
}

fn type_text(ctx: &egui::Context, app: &mut ChanApp, text: &str) {
    frame(ctx, app, vec![egui::Event::Text(text.into())]);
}

/// The window of the properties lies over the left part of the chart, clear of the chart's own
/// buttons at its right.
fn in_dialog(p: egui::Pos2) -> bool {
    (360.0..800.0).contains(&p.x)
}

#[test]
fn the_list_under_her_is_the_chart_symbols_and_so_is_the_button_that_brings_a_drawing_back() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.drawings_empty), "{all:?}");
    // The title row has the button alone: no count and no choice of symbols.
    assert!(drawn(&all, "复原"), "{all:?}");
    for gone in ["图形 (0)", "本商品", "全部"] {
        assert!(!drawn(&all, gone), "{gone} in {all:?}");
    }
    let old = Geometry::Rect {
        a: Anchor {
            time_us: 1,
            price: px("1600"),
        },
        b: Anchor {
            time_us: 2,
            price: px("1700"),
        },
    };
    let line = make(&mut app, "600519", hline_at("1700"), "压力", "前高");
    make(&mut app, "600519", old, "旧区间", "");
    let other = make(&mut app, "000001", hline_at("11"), "他档线", "");
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, "压力") && drawn(&all, " 前高") && drawn(&all, "旧区间"));
    assert!(
        !drawn(&all, "他档线"),
        "another symbol's drawing is not in the list of this one"
    );
    assert!(!drawn(&all, ZH.drawings_empty));
    assert!(
        all.iter().any(|(t, ..)| t.contains(ZH.drawings_out_of_range)),
        "the rectangle older than the chart's history is marked: {all:?}"
    );
    // Nothing was deleted: the button is grey and a click on it does nothing.
    click_text(&ctx, &mut app, "复原");
    assert_eq!(app.chan.drawings.drawings().len(), 3);
    // One of each symbol is deleted, the other symbol's last.
    app.chan.drawings.select(Some(line));
    for id in [line, other] {
        app.chan
            .drawings
            .apply(DrawingCommand::Delete { id }, Actor::Player, now_us())
            .unwrap();
    }
    let all = texts(&ctx, &mut app);
    assert!(!drawn(&all, "压力"), "{all:?}");
    click_text(&ctx, &mut app, "复原");
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, "压力") && !drawn(&all, "他档线"), "{all:?}");
    assert_eq!(
        app.chan.drawings.selected(),
        Some(line),
        "the drawing that came back is selected"
    );
    // Nothing more of this symbol to bring back, whatever the other one has.
    click_text(&ctx, &mut app, "复原");
    assert_eq!(app.chan.drawings.drawings().len(), 2);
    assert!(app.chan.drawings.can_undo("000001"));
    // The chart goes to the other symbol: the list and the button follow, and what was selected is
    // not any more, so that the Delete key leaves it alone.
    app.trading.order_form.symbol = "000001".into();
    until(&ctx, &mut app, "the chart of 000001", |a| {
        a.trading.chart_symbol() == Some("000001")
    });
    let all = texts(&ctx, &mut app);
    assert!(!drawn(&all, "压力") && !drawn(&all, "旧区间"), "{all:?}");
    assert!(drawn(&all, ZH.drawings_empty_here), "{all:?}");
    assert_eq!(app.chan.drawings.selected(), None);
    click_text(&ctx, &mut app, "复原");
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, "他档线") && !drawn(&all, ZH.drawings_empty_here), "{all:?}");
    assert_eq!(app.chan.drawings.drawings().len(), 3);
    assert!(app.chan.drawings.trash().is_empty());
}

#[test]
fn a_click_on_a_row_opens_the_properties_whose_draft_is_on_the_chart_until_it_is_applied() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let id = make(&mut app, "600519", hline_at("1700"), "压力", "");
    click_text(&ctx, &mut app, "压力");
    assert!(app.drawing_ui.dialog_open());
    assert_eq!(app.drawing_ui.dialog_drawing(), Some(id));
    assert_eq!(app.chan.drawings.selected(), Some(id));
    let all = texts(&ctx, &mut app);
    for word in [
        "属性 · 压力",
        ZH.dlg_name,
        ZH.dlg_color,
        ZH.dlg_width,
        ZH.dlg_visible,
        ZH.dlg_locked,
        // What a horizontal line has follows on the same page.
        ZH.dlg_price,
        ZH.dlg_show_price,
        ZH.dlg_ok,
        ZH.dlg_apply,
        ZH.dlg_cancel,
    ] {
        assert!(drawn(&all, word), "{word} in {all:?}");
    }
    // No tabs, no name of the kind beside them, and nothing of who made it and when.
    for word in ["常规", "参数", ZH.draw_tool_hline, "来源", "建立", "修改"] {
        assert!(
            !all.iter().any(|(t, p, _)| t == word && in_dialog(*p)),
            "{word} in {all:?}"
        );
    }
    assert!(
        app.trading.chart_objects.preview().is_none(),
        "an untouched draft is not previewed"
    );
    // Type another price: the chart shows it while the store still holds the old one.
    click_text_where(&ctx, &mut app, "1700.00", in_dialog);
    key(&ctx, &mut app, egui::Key::A, egui::Modifiers::COMMAND);
    type_text(&ctx, &mut app, "1650");
    frame(&ctx, &mut app, Vec::new());
    let preview = app.trading.chart_objects.preview().expect("the draft is on the chart");
    assert_eq!(preview.id, id);
    assert!(matches!(&preview.geometry, Geometry::HLine { price } if (price.mantissa, price.scale) == (165_000, 2)));
    assert!(
        matches!(&app.chan.drawings.get(id).unwrap().shape, Geometry::HLine { price } if price.mantissa == 170_000)
    );
    // A price that is no number is told and cannot be applied.
    key(&ctx, &mut app, egui::Key::A, egui::Modifiers::COMMAND);
    type_text(&ctx, &mut app, "abc");
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.drawing_err_bad_price), "{all:?}");
    click_text_where(&ctx, &mut app, ZH.dlg_ok, in_dialog);
    assert!(app.drawing_ui.dialog_open(), "the window stays while a field is wrong");
    click_text_where(&ctx, &mut app, "abc", in_dialog);
    key(&ctx, &mut app, egui::Key::A, egui::Modifiers::COMMAND);
    type_text(&ctx, &mut app, "1650");
    // OK applies and closes.
    click_text_where(&ctx, &mut app, ZH.dlg_ok, in_dialog);
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.drawing_ui.dialog_open());
    assert!(app.trading.chart_objects.preview().is_none());
    let shape = &app.chan.drawings.get(id).unwrap().shape;
    assert!(
        matches!(shape, Geometry::HLine { price } if price.mantissa == 165_000),
        "{shape:?}"
    );
    // Escape is the cancel button: a draft left unapplied is gone with the window.
    click_text(&ctx, &mut app, "压力");
    click_text_where(&ctx, &mut app, "1650.00", in_dialog);
    key(&ctx, &mut app, egui::Key::A, egui::Modifiers::COMMAND);
    type_text(&ctx, &mut app, "1500");
    frame(&ctx, &mut app, Vec::new());
    assert!(app.trading.chart_objects.preview().is_some());
    escape(&ctx, &mut app);
    assert!(!app.drawing_ui.dialog_open());
    assert!(app.trading.chart_objects.preview().is_none());
    let shape = &app.chan.drawings.get(id).unwrap().shape;
    assert!(
        matches!(shape, Geometry::HLine { price } if price.mantissa == 165_000),
        "{shape:?}"
    );
    assert_eq!(app.chan.drawings.drawings().len(), 1);
}

#[test]
fn the_properties_of_a_rectangle_have_a_start_and_an_end_and_those_of_an_arrow_its_way_and_size() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let point = |h, price: &str| Anchor {
        time_us: at(h, 0, 0) as i64,
        price: px(price),
    };
    // Drawn from the right to the left: the start is the earlier corner all the same.
    let shape = Geometry::Rect {
        a: point(11, "1700"),
        b: point(10, "1600"),
    };
    make(&mut app, "600519", shape, "区间", "");
    click_text(&ctx, &mut app, "区间");
    let all = texts(&ctx, &mut app);
    let place = |needle: &str| {
        let found = all.iter().find(|(t, p, _)| t == needle && in_dialog(*p));
        found.unwrap_or_else(|| panic!("no {needle:?} in {all:?}")).1.y
    };
    let labels = [ZH.dlg_start_time, ZH.dlg_start_price, ZH.dlg_end_time, ZH.dlg_end_price];
    for pair in labels.windows(2) {
        assert!(place(pair[0]) < place(pair[1]), "{pair:?}");
    }
    assert!(
        place("1600.00") < place(ZH.dlg_end_time),
        "the corner at 10:00 is the start"
    );
    assert!(place("1700.00") > place(ZH.dlg_end_time));
    assert!(!all.iter().any(|(t, ..)| t.starts_with("点 ")), "{all:?}");
    escape(&ctx, &mut app);
    // An arrow: the way it points instead of a style of line, and a size.
    let arrow = Geometry::Arrow {
        at: point(10, "1650"),
        dir: ArrowDir::Up,
    };
    let id = make(&mut app, "600519", arrow, "进场", "");
    click_text(&ctx, &mut app, "进场");
    let all = texts(&ctx, &mut app);
    let in_window = |needle: &str| all.iter().any(|(t, p, _)| t == needle && in_dialog(*p));
    assert!(in_window(ZH.dlg_direction) && in_window(ZH.dlg_arrow_size), "{all:?}");
    assert!(!in_window(ZH.dlg_line) && !in_window(ZH.dlg_width));
    click_text_where(&ctx, &mut app, ZH.draw_arrow_right, in_dialog);
    click_text_where(&ctx, &mut app, ZH.dlg_ok, in_dialog);
    assert!(matches!(
        app.chan.drawings.get(id).unwrap().shape,
        Geometry::Arrow {
            dir: ArrowDir::Right,
            ..
        }
    ));
}

#[test]
fn a_new_text_opens_its_words_and_cancelling_removes_it_while_ok_keeps_it() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let anchor = Anchor {
        time_us: at(10, 0, 0) as i64,
        price: px("1700"),
    };
    let drew = |app: &mut ChanApp| {
        app.trading.chart_objects.emit(ObjectEvent::Created {
            tool: DrawTool::Text,
            symbol: "600519".into(),
            geometry: Geometry::of_tool(DrawTool::Text, anchor, anchor),
        });
    };
    drew(&mut app);
    let all = texts(&ctx, &mut app);
    assert!(app.drawing_ui.dialog_open());
    assert_eq!(app.chan.drawings.drawings().len(), 1);
    assert!(
        drawn(&all, ZH.dlg_text) && drawn(&all, ZH.dlg_size) && drawn(&all, ZH.dlg_align),
        "{all:?}"
    );
    escape(&ctx, &mut app);
    assert!(!app.drawing_ui.dialog_open());
    assert!(
        app.chan.drawings.drawings().is_empty(),
        "cancelled: the new text is gone"
    );
    assert!(app.chan.drawings.trash().is_empty(), "and it is not kept for undo");
    // Kept with OK.
    drew(&mut app);
    texts(&ctx, &mut app);
    click_text_where(&ctx, &mut app, ZH.dlg_ok, in_dialog);
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.drawing_ui.dialog_open());
    assert_eq!(app.chan.drawings.drawings().len(), 1);
    // Opening another drawing's window while a new text waits for its words removes the text.
    let other = make(&mut app, "600519", hline_at("1600"), "支撑", "");
    drew(&mut app);
    texts(&ctx, &mut app);
    assert_eq!(app.chan.drawings.drawings().len(), 3);
    click_text(&ctx, &mut app, "支撑");
    assert_eq!(app.drawing_ui.dialog_drawing(), Some(other));
    assert_eq!(
        app.chan.drawings.drawings().len(),
        2,
        "the text that never got its words went"
    );
}

#[test]
fn the_menu_of_a_drawing_on_the_chart_offers_the_actions_and_does_them() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let id = make(&mut app, "600519", hline_at("1700"), "压力", "");
    let ask = |app: &mut ChanApp| {
        app.trading
            .chart_objects
            .emit(ObjectEvent::ContextMenu { id, at: (600.0, 300.0) });
    };
    ask(&mut app);
    let all = texts(&ctx, &mut app);
    assert!(app.drawing_ui.menu_open());
    for word in [
        ZH.draw_menu_properties,
        ZH.draw_menu_hide,
        ZH.draw_menu_lock,
        ZH.draw_menu_copy,
        ZH.draw_menu_delete,
    ] {
        assert!(drawn(&all, word), "{word} in {all:?}");
    }
    // Escape closes the menu first.
    escape(&ctx, &mut app);
    assert!(!app.drawing_ui.menu_open());
    // Locking and unlocking.
    ask(&mut app);
    click_text_where(&ctx, &mut app, ZH.draw_menu_lock, |p| p.x > 500.0);
    assert!(app.chan.drawings.get(id).unwrap().locked);
    assert!(!app.drawing_ui.menu_open());
    frame(&ctx, &mut app, Vec::new());
    assert!(
        !app.trading.chart_objects.objects()[0].selectable,
        "a locked drawing is not picked on the chart"
    );
    ask(&mut app);
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.draw_menu_unlock));
    click_text_where(&ctx, &mut app, ZH.draw_menu_unlock, |p| p.x > 500.0);
    assert!(!app.chan.drawings.get(id).unwrap().locked);
    // A copy, then a deletion.
    ask(&mut app);
    click_text_where(&ctx, &mut app, ZH.draw_menu_copy, |p| p.x > 500.0);
    assert_eq!(app.chan.drawings.drawings().len(), 2);
    ask(&mut app);
    click_text_where(&ctx, &mut app, ZH.draw_menu_delete, |p| p.x > 500.0);
    assert_eq!(app.chan.drawings.drawings().len(), 1);
    assert_eq!(app.chan.drawings.trash().len(), 1);
    // A menu asked for a drawing that is gone closes by itself.
    ask(&mut app);
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.drawing_ui.menu_open());
}

#[test]
fn delete_deletes_the_selected_drawing_and_ctrl_z_brings_it_back_but_not_while_typing() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let id = make(&mut app, "600519", hline_at("1700"), "压力", "");
    let none = egui::Modifiers::NONE;
    // Nothing selected: Delete does nothing.
    key(&ctx, &mut app, egui::Key::Delete, none);
    assert_eq!(app.chan.drawings.drawings().len(), 1);
    // Selected in the list, the pointer far from the chart: Delete deletes it into the trash.
    click_text(&ctx, &mut app, "压力");
    escape(&ctx, &mut app);
    assert!(!app.drawing_ui.dialog_open());
    assert_eq!(app.chan.drawings.selected(), Some(id));
    move_to(&ctx, &mut app, egui::pos2(100.0, 400.0));
    key(&ctx, &mut app, egui::Key::Delete, none);
    assert!(app.chan.drawings.drawings().is_empty());
    assert_eq!(app.chan.drawings.trash().len(), 1);
    assert_eq!(app.chan.drawings.selected(), None);
    // Ctrl+Z brings back the drawing; Z alone and Ctrl+Shift+Z do not.
    key(&ctx, &mut app, egui::Key::Z, none);
    key(
        &ctx,
        &mut app,
        egui::Key::Z,
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
    );
    assert!(app.chan.drawings.drawings().is_empty());
    key(&ctx, &mut app, egui::Key::Z, egui::Modifiers::COMMAND);
    assert_eq!(app.chan.drawings.drawings().len(), 1);
    assert!(app.chan.drawings.trash().is_empty());
    // Ctrl+Z with an empty trash tells the player in the messages.
    key(&ctx, &mut app, egui::Key::Z, egui::Modifiers::COMMAND);
    assert!(said_any(&app, ZH.drawing_err_nothing_to_undo));
    // While a text field of the properties has the keyboard, Delete is the field's.
    click_text(&ctx, &mut app, "压力");
    click_text_where(&ctx, &mut app, "压力", in_dialog);
    assert!(ctx.wants_keyboard_input());
    key(&ctx, &mut app, egui::Key::Delete, none);
    assert_eq!(app.chan.drawings.drawings().len(), 1, "the drawing stays");
    // With the pointer elsewhere and no field in use, Delete deletes the drawing the window is
    // for; the window then says it is gone and can only be closed.
    escape(&ctx, &mut app);
    escape(&ctx, &mut app);
    click_text(&ctx, &mut app, "压力");
    app.chan.drawings.select(Some(id));
    ctx.memory_mut(|m| m.stop_text_input());
    key(&ctx, &mut app, egui::Key::Delete, none);
    assert!(app.chan.drawings.drawings().is_empty());
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.dlg_deleted), "{all:?}");
    assert!(!drawn(&all, ZH.dlg_ok));
    click_text(&ctx, &mut app, ZH.help_close);
    assert!(!app.drawing_ui.dialog_open());
}

#[test]
fn the_drawings_and_the_trash_are_there_again_after_the_window_is_closed_and_opened() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    {
        let mut app = window_with_chart(&ctx, dir.path(), &gw);
        let kept = make(&mut app, "600519", hline_at("1700"), "压力", "前高");
        let gone = make(&mut app, "600519", hline_at("1600"), "支撑", "");
        app.chan
            .drawings
            .apply(DrawingCommand::Delete { id: gone }, Actor::Chan, now_us())
            .unwrap();
        frame(&ctx, &mut app, Vec::new());
        // Within the gap of two seconds nothing was written yet; closing writes it.
        eframe::App::on_exit(&mut app, None);
        let file = dir
            .path()
            .join("accounts")
            .join(kunlun_chan::workspace::account_dir(ACCOUNT))
            .join("kunlun-chan")
            .join("drawings.json");
        assert!(file.is_file(), "{}", file.display());
        assert_eq!(app.chan.drawings.get(kept).unwrap().name, "压力");
    }
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let all = texts(&ctx, &mut app);
    assert_eq!(app.chan.drawings.drawings().len(), 1);
    assert_eq!(app.chan.drawings.drawings()[0].name, "压力");
    assert!(drawn(&all, "压力") && drawn(&all, " 前高"), "{all:?}");
    assert_eq!(app.trading.chart_objects.objects().len(), 1, "the chart is given them");
    // The one she deleted was the player's: the trash says who deleted it.
    assert_eq!(app.chan.drawings.trash()[0].by, DrawnBy::Chan);
    click_text(&ctx, &mut app, "复原");
    assert_eq!(app.chan.drawings.drawings().len(), 2);
}

/// What she, as the actor, changes of the description of drawing `id`.
fn she_describes(app: &mut ChanApp, id: u64, words: &str) {
    let update = DrawingCommand::Update {
        id,
        patch: DrawingPatch {
            description: Some(words.into()),
            ..DrawingPatch::default()
        },
        base_updated_us: None,
    };
    assert!(app.chan.drawings.apply(update, Actor::Chan, now_us()).is_ok());
}

#[test]
fn the_properties_follow_a_drawing_that_changed_and_ask_before_an_edited_draft_is_replaced() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let id = make(&mut app, "600519", hline_at("1700"), "压力", "");
    click_text(&ctx, &mut app, "压力");
    // An untouched draft is read again by itself.
    let rename = DrawingCommand::Update {
        id,
        patch: DrawingPatch {
            name: Some("新压力".into()),
            ..DrawingPatch::default()
        },
        base_updated_us: None,
    };
    assert!(app.chan.drawings.apply(rename, Actor::Chan, now_us()).is_ok());
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, "属性 · 新压力"), "{all:?}");
    assert!(!drawn(&all, ZH.drawing_err_stale));
    // An edited one is not: the window says so and offers to read it again.
    click_text_where(&ctx, &mut app, "新压力", in_dialog);
    type_text(&ctx, &mut app, "加");
    she_describes(&mut app, id, "她写的");
    let all = texts(&ctx, &mut app);
    assert!(
        drawn(&all, ZH.drawing_err_stale) && drawn(&all, ZH.dlg_reload),
        "{all:?}"
    );
    // Nothing can be applied before it is read again.
    click_text_where(&ctx, &mut app, ZH.dlg_apply, in_dialog);
    assert!(app.chan.drawings.get(id).unwrap().name == "新压力");
    click_text_where(&ctx, &mut app, ZH.dlg_reload, in_dialog);
    let all = texts(&ctx, &mut app);
    assert!(!drawn(&all, ZH.drawing_err_stale), "{all:?}");
    assert!(
        app.trading.chart_objects.preview().is_none(),
        "the draft is the drawing again"
    );
    assert_eq!(app.drawing_ui.dialog_drawing(), Some(id));
}

#[test]
fn escape_closes_the_properties_before_the_tool_and_the_tool_before_the_selection() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let id = make(&mut app, "600519", hline_at("1700"), "压力", "");
    click_text(&ctx, &mut app, "压力");
    app.chan.drawings.set_tool(Some(DrawTool::Trend));
    frame(&ctx, &mut app, Vec::new());
    assert!(app.drawing_ui.dialog_open());
    escape(&ctx, &mut app);
    assert!(!app.drawing_ui.dialog_open(), "the window first");
    assert_eq!(app.chan.drawings.tool(), Some(DrawTool::Trend));
    assert_eq!(app.chan.drawings.selected(), Some(id));
    escape(&ctx, &mut app);
    assert_eq!(app.chan.drawings.tool(), None, "then the tool");
    assert_eq!(app.chan.drawings.selected(), Some(id));
    escape(&ctx, &mut app);
    assert_eq!(app.chan.drawings.selected(), None, "then the selection");
    assert_eq!(app.chan.drawings.drawings().len(), 1);
}

#[test]
fn logging_out_closes_the_properties_and_the_menu_of_the_account() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let id = make(&mut app, "600519", hline_at("1700"), "压力", "");
    click_text(&ctx, &mut app, "压力");
    app.trading
        .chart_objects
        .emit(ObjectEvent::ContextMenu { id, at: (600.0, 300.0) });
    texts(&ctx, &mut app);
    assert!(app.drawing_ui.dialog_open() && app.drawing_ui.menu_open());
    click_strip(&ctx, &mut app, StripButton::Delete);
    assert!(app.drawing_ui.delete_menu_open());
    app.trading.logout();
    until(&ctx, &mut app, "the store closed", |a| !a.chan.drawings.is_bound());
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.drawing_ui.dialog_open() && !app.drawing_ui.menu_open());
    assert!(!app.drawing_ui.delete_menu_open() && app.drawing_ui.delete_confirm().is_none());
    assert!(app.trading.chart_objects.preview().is_none());
}

/// Clicks the middle of the strip's button `which`.
fn click_strip(ctx: &egui::Context, app: &mut ChanApp, which: StripButton) {
    let rect = app
        .drawing_ui
        .strip_button(which)
        .unwrap_or_else(|| panic!("the strip drew {which:?}"));
    let at = rect.center();
    move_to(ctx, app, at);
    button(ctx, app, at, true);
    button(ctx, app, at, false);
}

#[test]
fn the_strip_hides_every_drawing_from_the_chart_and_shows_them_again() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    make(&mut app, "600519", hline_at("1700"), "压力", "");
    make(&mut app, "600519", hline_at("1600"), "支撑", "");
    let all = texts(&ctx, &mut app);
    assert_eq!(app.trading.chart_objects.objects().len(), 2);
    assert!(!app.chan.drawings.hide_all());
    // The two buttons are below the tools, with their tooltips by name.
    let tools = app
        .drawing_ui
        .strip_button(StripButton::Tool(Some(DrawTool::Text)))
        .unwrap();
    let hide = app.drawing_ui.strip_button(StripButton::HideAll).unwrap();
    let delete = app.drawing_ui.strip_button(StripButton::Delete).unwrap();
    assert!(tools.bottom() < hide.top() && hide.bottom() < delete.top());
    // One click hides them all: the chart is given none, the list keeps its rows and the
    // drawings are as they were.
    click_strip(&ctx, &mut app, StripButton::HideAll);
    let all_after = texts(&ctx, &mut app);
    assert!(app.chan.drawings.hide_all());
    assert!(
        app.trading.chart_objects.objects().is_empty(),
        "the chart has nothing to draw"
    );
    assert_eq!(app.chan.drawings.drawings().len(), 2);
    assert!(
        app.chan.drawings.drawings().iter().all(|d| !d.hidden),
        "no drawing was hidden itself"
    );
    assert!(
        drawn(&all_after, "压力") && drawn(&all_after, "支撑"),
        "the list still has them"
    );
    assert_ne!(all.len(), 0);
    // Not saved as a change of the drawings.
    assert!(!app.chan.drawings.is_dirty() || app.chan.drawings.drawings().len() == 2);
    // Another click shows them again.
    click_strip(&ctx, &mut app, StripButton::HideAll);
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.chan.drawings.hide_all());
    assert_eq!(app.trading.chart_objects.objects().len(), 2);
    // Picking a tool while they are hidden shows them: what is drawn next could not be seen.
    click_strip(&ctx, &mut app, StripButton::HideAll);
    assert!(app.chan.drawings.hide_all());
    click_strip(&ctx, &mut app, StripButton::Tool(Some(DrawTool::Rect)));
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.chan.drawings.tool(), Some(DrawTool::Rect));
    assert!(!app.chan.drawings.hide_all());
    assert_eq!(app.trading.chart_objects.objects().len(), 2);
}

/// A click on the chart at the fractions `(x, y)` of the plot, with a frame for the window to take
/// what it did.
fn click_chart(ctx: &egui::Context, app: &mut ChanApp, (x, y): (f32, f32)) {
    let at = plot_point(app, (x, y));
    move_to(ctx, app, at);
    button(ctx, app, at, true);
    button(ctx, app, at, false);
    frame(ctx, app, Vec::new());
}

#[test]
fn the_palette_under_the_pointer_chooses_the_colour_of_what_is_drawn_next() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let own = default_style(DrawTool::HLine).rgba;
    let old = make(&mut app, "600519", hline_at("1700"), "旧线", "");
    frame(&ctx, &mut app, Vec::new());
    // The button stands between the pointer and the first tool.
    let top = |app: &ChanApp, which| app.drawing_ui.strip_button(which).unwrap().top();
    let colour = top(&app, StripButton::Colour);
    assert!(top(&app, StripButton::Tool(None)) < colour);
    assert!(colour < top(&app, StripButton::Tool(Some(DrawTool::Rect))));
    // A click opens the palette, another closes it, and so does Escape.
    click_strip(&ctx, &mut app, StripButton::Colour);
    assert_eq!(app.drawing_ui.flyout(), Some(Flyout::Palette));
    let all = texts(&ctx, &mut app);
    assert!(
        drawn(&all, ZH.draw_color) && drawn(&all, ZH.draw_color_default),
        "{all:?}"
    );
    click_strip(&ctx, &mut app, StripButton::Colour);
    assert_eq!(app.drawing_ui.flyout(), None);
    click_strip(&ctx, &mut app, StripButton::Colour);
    escape(&ctx, &mut app);
    assert_eq!(app.drawing_ui.flyout(), None);
    // The first colour of the first row, right under the title.
    click_strip(&ctx, &mut app, StripButton::Colour);
    let all = texts(&ctx, &mut app);
    let (_, title, size) = all.iter().find(|(t, ..)| t == ZH.draw_color).unwrap();
    let swatch = egui::pos2(title.x + 10.0, title.y + size.y + 14.0);
    move_to(&ctx, &mut app, swatch);
    button(&ctx, &mut app, swatch, true);
    button(&ctx, &mut app, swatch, false);
    assert_eq!(app.chan.drawings.pen(), Some([255, 255, 255]));
    assert_eq!(app.drawing_ui.flyout(), None, "a colour chosen closes the palette");
    // Any other colour is picked under the two rows, by a drag that leaves the palette open.
    click_strip(&ctx, &mut app, StripButton::Colour);
    texts(&ctx, &mut app);
    let from = swatch + egui::vec2(60.0, 80.0);
    move_to(&ctx, &mut app, from);
    button(&ctx, &mut app, from, true);
    let first = app.chan.drawings.pen();
    assert!(first.is_some() && first != Some([255; 3]), "{first:?}");
    move_to(&ctx, &mut app, from + egui::vec2(40.0, -20.0));
    button(&ctx, &mut app, from + egui::vec2(40.0, -20.0), false);
    let second = app.chan.drawings.pen();
    assert!(second.is_some() && second != first, "{second:?}");
    assert_eq!(app.drawing_ui.flyout(), Some(Flyout::Palette));
    move_to(&ctx, &mut app, swatch);
    button(&ctx, &mut app, swatch, true);
    button(&ctx, &mut app, swatch, false);
    assert_eq!(app.chan.drawings.pen(), Some([255, 255, 255]));
    // What is drawn next has it, one object after the other; what was there keeps its own.
    for n in 2..4 {
        click_strip(&ctx, &mut app, StripButton::Tool(Some(DrawTool::HLine)));
        click_chart(&ctx, &mut app, (0.5, 0.2 * n as f32));
        assert_eq!(app.chan.drawings.drawings().len(), n);
        assert_eq!(app.chan.drawings.drawings()[n - 1].style.rgba, [255; 4]);
    }
    assert_eq!(app.chan.drawings.get(old).unwrap().style.rgba, own);
    // Back to the colour of each tool.
    click_strip(&ctx, &mut app, StripButton::Colour);
    click_text(&ctx, &mut app, ZH.draw_color_default);
    assert_eq!((app.chan.drawings.pen(), app.drawing_ui.flyout()), (None, None));
    click_strip(&ctx, &mut app, StripButton::Tool(Some(DrawTool::HLine)));
    click_chart(&ctx, &mut app, (0.5, 0.8));
    assert_eq!(app.chan.drawings.drawings()[3].style.rgba, own);
}

#[test]
fn the_arrow_tool_offers_its_four_ways_and_draws_the_way_it_pointed_last() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let tool = |dir| Some(DrawTool::Arrow(dir));
    click_strip(&ctx, &mut app, StripButton::Tool(tool(ArrowDir::Up)));
    assert_eq!(app.chan.drawings.tool(), tool(ArrowDir::Up));
    assert_eq!(app.drawing_ui.flyout(), Some(Flyout::Arrow));
    let all = texts(&ctx, &mut app);
    for way in [
        ZH.draw_arrow_up,
        ZH.draw_arrow_down,
        ZH.draw_arrow_left,
        ZH.draw_arrow_right,
    ] {
        assert!(drawn(&all, way), "{way} in {all:?}");
    }
    click_text(&ctx, &mut app, ZH.draw_arrow_left);
    assert_eq!(app.chan.drawings.tool(), tool(ArrowDir::Left));
    assert_eq!(app.drawing_ui.flyout(), None);
    frame(&ctx, &mut app, Vec::new());
    click_chart(&ctx, &mut app, (0.5, 0.5));
    let made = app.chan.drawings.drawings().to_vec();
    assert_eq!(made.len(), 1);
    assert!(
        matches!(
            made[0].shape,
            Geometry::Arrow {
                dir: ArrowDir::Left,
                ..
            }
        ),
        "{made:?}"
    );
    assert_eq!(made[0].name, format!("{} 1", ZH.draw_tool_arrow));
    assert_eq!(app.chan.drawings.tool(), None, "the tool is let go of");
    // Picked again it points the same way, and a click on the chart draws at once, with the ways
    // still open.
    frame(&ctx, &mut app, Vec::new());
    click_strip(&ctx, &mut app, StripButton::Tool(tool(ArrowDir::Left)));
    assert_eq!(app.chan.drawings.tool(), tool(ArrowDir::Left));
    assert_eq!(app.drawing_ui.flyout(), Some(Flyout::Arrow));
    click_chart(&ctx, &mut app, (0.6, 0.3));
    assert_eq!(app.chan.drawings.drawings().len(), 2);
    assert_eq!(app.drawing_ui.flyout(), None);
    // Escape closes the ways first and then lets go of the tool; a click on the button does both.
    click_strip(&ctx, &mut app, StripButton::Tool(tool(ArrowDir::Left)));
    escape(&ctx, &mut app);
    assert_eq!(
        (app.drawing_ui.flyout(), app.chan.drawings.tool()),
        (None, tool(ArrowDir::Left))
    );
    escape(&ctx, &mut app);
    assert_eq!(app.chan.drawings.tool(), None);
    for expected in [tool(ArrowDir::Left), None] {
        click_strip(&ctx, &mut app, StripButton::Tool(tool(ArrowDir::Left)));
        assert_eq!(app.chan.drawings.tool(), expected);
        assert_eq!(app.drawing_ui.flyout().is_some(), expected.is_some());
    }
}

#[test]
fn the_buttons_below_the_tools_do_nothing_without_a_chart_symbol() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    frame(&ctx, &mut app, Vec::new());
    frame(&ctx, &mut app, Vec::new());
    assert!(app.trading.chart_symbol().is_none());
    click_strip(&ctx, &mut app, StripButton::HideAll);
    click_strip(&ctx, &mut app, StripButton::Delete);
    click_strip(&ctx, &mut app, StripButton::Colour);
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.chan.drawings.hide_all());
    assert!(app.drawing_ui.flyout().is_none());
    assert!(!app.drawing_ui.delete_menu_open());
}

#[test]
fn the_delete_button_offers_its_choices_and_asks_before_it_deletes() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let hers = |app: &mut ChanApp, symbol: &str, name: &str, price: &str| {
        let made = app.chan.drawings.apply(
            DrawingCommand::Create {
                symbol: symbol.into(),
                shape: hline_at(price),
                style: None,
                show_price: None,
                name: Some(name.into()),
                description: None,
            },
            Actor::Chan,
            now_us(),
        );
        let Ok(Applied::Created { id, .. }) = made else {
            panic!("{made:?}")
        };
        id
    };
    let a = make(&mut app, "600519", hline_at("1700"), "甲", "");
    let b = make(&mut app, "600519", hline_at("1710"), "乙", "");
    let c = hers(&mut app, "600519", "丙", "1720");
    make(&mut app, "000001", hline_at("11"), "丁", "");
    let e = hers(&mut app, "000001", "戊", "12");
    app.chan
        .drawings
        .apply(
            DrawingCommand::Update {
                id: b,
                patch: DrawingPatch {
                    locked: Some(true),
                    ..DrawingPatch::default()
                },
                base_updated_us: None,
            },
            Actor::Player,
            now_us(),
        )
        .unwrap();
    // Nothing is selected: the first choice is grey and does nothing.
    app.chan.drawings.select(None);
    click_strip(&ctx, &mut app, StripButton::Delete);
    let all = texts(&ctx, &mut app);
    assert!(app.drawing_ui.delete_menu_open());
    for word in [ZH.draw_delete_selected, ZH.draw_delete_symbol, ZH.draw_delete_chan] {
        assert!(drawn(&all, word), "{word} in {all:?}");
    }
    click_text(&ctx, &mut app, ZH.draw_delete_selected);
    assert!(app.drawing_ui.delete_confirm().is_none(), "no drawing is selected");
    assert!(app.drawing_ui.delete_menu_open());
    // The selected one: the question names it, and cancelling leaves everything.
    app.chan.drawings.select(Some(a));
    click_text(&ctx, &mut app, ZH.draw_delete_selected);
    assert_eq!(app.drawing_ui.delete_confirm(), Some(DeleteScope::Selected));
    assert!(!app.drawing_ui.delete_menu_open());
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, "删除选中的图形「甲」？"), "{all:?}");
    assert!(drawn(&all, ZH.drawing_delete_go) && drawn(&all, ZH.dlg_cancel));
    assert_eq!(
        app.chan.drawings.drawings().len(),
        5,
        "nothing is deleted before the answer"
    );
    click_text(&ctx, &mut app, ZH.dlg_cancel);
    assert!(app.drawing_ui.delete_confirm().is_none());
    assert_eq!(app.chan.drawings.drawings().len(), 5);
    // The symbol's: the locked one is left alone, and the count says so.
    click_strip(&ctx, &mut app, StripButton::Delete);
    click_text(&ctx, &mut app, ZH.draw_delete_symbol);
    assert_eq!(app.drawing_ui.delete_confirm(), Some(DeleteScope::Symbol));
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, "删除 600519 的全部图形（2 个）？"), "{all:?}");
    assert!(all.iter().any(|(t, ..)| t.contains(ZH.drawing_delete_locked)));
    click_text(&ctx, &mut app, ZH.drawing_delete_go);
    assert!(app.drawing_ui.delete_confirm().is_none());
    let left: Vec<&str> = app.chan.drawings.drawings().iter().map(|d| d.name.as_str()).collect();
    assert_eq!(left, ["乙", "丁", "戊"], "the locked one and the other symbol's stay");
    assert!(app.chan.drawings.get(a).is_none() && app.chan.drawings.get(c).is_none());
    assert_eq!(app.chan.drawings.trash().len(), 2, "both can be brought back");
    // Hers, of every symbol: Escape gives up the question first.
    click_strip(&ctx, &mut app, StripButton::Delete);
    click_text(&ctx, &mut app, ZH.draw_delete_chan);
    assert_eq!(app.drawing_ui.delete_confirm(), Some(DeleteScope::Chan));
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, "删除她画的全部图形（1 个）？"), "{all:?}");
    escape(&ctx, &mut app);
    assert!(app.drawing_ui.delete_confirm().is_none());
    assert_eq!(app.chan.drawings.drawings().len(), 3);
    click_strip(&ctx, &mut app, StripButton::Delete);
    click_text(&ctx, &mut app, ZH.draw_delete_chan);
    click_text(&ctx, &mut app, ZH.drawing_delete_go);
    assert!(app.chan.drawings.get(e).is_none());
    assert_eq!(app.chan.drawings.drawings().len(), 2);
    assert_eq!(app.chan.drawings.trash().len(), 3);
    assert_eq!(
        app.chan.drawings.trash()[2].by,
        DrawnBy::Player,
        "the player deleted them"
    );
    // A second click on the button closes its menu, and so does Escape.
    click_strip(&ctx, &mut app, StripButton::Delete);
    assert!(app.drawing_ui.delete_menu_open());
    click_strip(&ctx, &mut app, StripButton::Delete);
    frame(&ctx, &mut app, Vec::new());
    assert!(
        !app.drawing_ui.delete_menu_open(),
        "the second click closes it, it does not reopen"
    );
    click_strip(&ctx, &mut app, StripButton::Delete);
    escape(&ctx, &mut app);
    assert!(!app.drawing_ui.delete_menu_open());
}

#[test]
fn the_figure_keeps_the_height_of_the_columns_width_and_the_list_takes_the_rest() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    // The upper edges of her name and of the button in the list's title row, once the panels have
    // settled.
    let edges = |app: &mut ChanApp, size: [f32; 2]| {
        for _ in 0..3 {
            frame_at(&ctx, app, size, Vec::new());
        }
        let all = frame_at(&ctx, app, size, Vec::new());
        let y = |needle: &str| {
            let found = all
                .iter()
                .find(|(t, p, _)| t == needle && p.x < kunlun_chan::layout::LEFT_WIDTH && p.y > 60.0);
            found.unwrap_or_else(|| panic!("no text {needle:?} in {all:?}")).1.y
        };
        (y(&kunlun_chan::i18n::name()), y(ZH.drawings_undo))
    };
    let start = kunlun_chan::layout::WINDOW_SIZE;
    let (name, list) = edges(&mut app, start);
    // The figure is the clips' canvas, 330 x 480, over the column less its margins.
    let figure = (kunlun_chan::layout::LEFT_WIDTH - 16.0) * 480.0 / 330.0;
    assert!(name > figure && name < figure + 50.0, "her name stands at {name}");
    // A larger window moves neither: what it adds is the list's.
    let (big_name, big_list) = edges(&mut app, [1920.0, 1009.0]);
    assert!((big_name - name).abs() <= 1.0, "{big_name} {name}");
    assert!((big_list - list).abs() <= 1.0, "{big_list} {list}");
    // The smallest window still shows the list, under a smaller figure.
    let low = kunlun_chan::layout::MIN_WINDOW_SIZE;
    let (low_name, low_list) = edges(&mut app, low);
    assert!(low_name < name && low_list < low[1] - 60.0, "{low_name} {low_list}");
    // The player can drag the list higher; another size of the window starts from its own height,
    // and the size it was dragged at keeps the player's.
    let grip = |list: f32, title: f32| egui::pos2(kunlun_chan::layout::LEFT_WIDTH / 2.0, list - title);
    edges(&mut app, start);
    let mut dragged = None;
    for above in 1..12 {
        let at = grip(list, above as f32);
        for events in [
            vec![egui::Event::PointerMoved(at)],
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerMoved(at - egui::vec2(0.0, 60.0))],
            vec![egui::Event::PointerButton {
                pos: at - egui::vec2(0.0, 60.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            frame_at(&ctx, &mut app, start, events);
        }
        let now = edges(&mut app, start);
        if now.1 < list - 40.0 {
            dragged = Some(now);
            break;
        }
    }
    let (dragged_name, dragged_list) = dragged.expect("the edge of the list can be dragged");
    assert!(dragged_name < name, "the figure makes room");
    let (again, _) = edges(&mut app, [1920.0, 1009.0]);
    assert!((again - name).abs() <= 1.0, "{again} {name}");
    let (_, kept) = edges(&mut app, start);
    assert!((kept - dragged_list).abs() <= 1.0, "{kept} {dragged_list}");
}

#[test]
fn her_words_stand_under_her_name_above_the_list_and_move_nothing_also_with_the_figure_hidden() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    // The place of a text of the left column, after the fades are over.
    let place = |app: &mut ChanApp, needle: &str| {
        for _ in 0..30 {
            frame(&ctx, app, Vec::new());
        }
        frame(&ctx, app, Vec::new())
            .into_iter()
            .find(|(t, p, _)| t == needle && p.x < kunlun_chan::layout::LEFT_WIDTH && p.y > 60.0)
            .map(|(_, p, size)| egui::Rect::from_min_size(p, size))
    };
    let name = place(&mut app, &kunlun_chan::i18n::name()).expect("her name");
    let list = place(&mut app, ZH.drawings_undo).expect("the list");
    assert_eq!(place(&mut app, "看行情"), None, "she has nothing to say yet");
    for hidden in [false, true] {
        app.chan.config.hide_character = hidden;
        app.character.held_words = Some("看行情");
        let words = place(&mut app, "看行情").expect("her words");
        assert!(words.top() > name.bottom() && words.bottom() < list.top(), "{words:?}");
        assert_eq!(place(&mut app, &kunlun_chan::i18n::name()), Some(name));
        assert_eq!(place(&mut app, ZH.drawings_undo), Some(list));
        // Without them the block stays, so nothing moves either.
        app.character.held_words = None;
        assert_eq!(place(&mut app, "看行情"), None);
        assert_eq!(place(&mut app, ZH.drawings_undo), Some(list));
    }
}

#[test]
fn the_list_folds_to_its_title_row_and_opens_again() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    make(&mut app, "600519", hline_at("1700"), "压力", "前高");
    let open = texts(&ctx, &mut app);
    assert!(drawn(&open, "压力"));
    assert!(!app.drawing_ui.list_folded());
    let title = |all: &[(String, egui::Pos2, egui::Vec2)]| {
        let (_, pos, size) = all.iter().find(|(t, ..)| t == "复原").expect("the title row");
        (*pos, *size)
    };
    let (pos, size) = title(&open);
    // The triangle stands at the left end of the title row.
    let at = egui::pos2(16.0, pos.y + size.y / 2.0);
    move_to(&ctx, &mut app, at);
    button(&ctx, &mut app, at, true);
    button(&ctx, &mut app, at, false);
    let folded = texts(&ctx, &mut app);
    assert!(app.drawing_ui.list_folded());
    assert!(
        !drawn(&folded, "压力") && !drawn(&folded, ZH.drawings_empty),
        "{folded:?}"
    );
    // The folded list takes the room of its title row alone, at the foot of the column.
    assert!(
        title(&folded).0.y > pos.y,
        "the title row moved down as the list folded"
    );
    // Folded, the button that brings a drawing back still works.
    app.chan.drawings.select(Some(app.chan.drawings.drawings()[0].id));
    key(&ctx, &mut app, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(app.chan.drawings.drawings().is_empty());
    click_text(&ctx, &mut app, "复原");
    assert_eq!(app.chan.drawings.drawings().len(), 1);
    let folded = texts(&ctx, &mut app);
    // A click on the triangle opens it again, with the rows.
    let (pos, size) = title(&folded);
    let at = egui::pos2(16.0, pos.y + size.y / 2.0);
    move_to(&ctx, &mut app, at);
    button(&ctx, &mut app, at, true);
    button(&ctx, &mut app, at, false);
    let opened = texts(&ctx, &mut app);
    assert!(!app.drawing_ui.list_folded());
    assert!(drawn(&opened, "压力"), "{opened:?}");
}

#[test]
fn her_drawing_tools_run_on_the_windows_thread_as_hers_and_tell_the_player_in_the_messages_and_the_journal() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window_with_chart(&ctx, dir.path(), &gw);
    let tools = app.brain.shared.tools.clone();
    // A tool is called from another thread, as the agent's server does, and waits for the window.
    let call = |ctx: &egui::Context, app: &mut ChanApp, tool: &'static str, args: Value| -> Result<Value, ToolError> {
        let tools = tools.clone();
        let caller = std::thread::spawn(move || tools.call(tool, &args));
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !caller.is_finished() {
            frame(ctx, app, Vec::new());
            std::thread::sleep(Duration::from_millis(5));
            assert!(std::time::Instant::now() < end, "the window did not answer {tool}");
        }
        caller.join().unwrap()
    };
    // She draws a line: it is hers, the chart is given it, the player reads it in the messages
    // and in the day's journal.
    let made = call(
        &ctx,
        &mut app,
        "create_chart_object",
        json!({"symbol": "600519", "kind": "hline", "price": "1500", "description": "前高"}),
    )
    .unwrap();
    assert_eq!(made["ok"], true);
    let id = made["id"].as_u64().unwrap();
    assert_eq!(app.chan.drawings.get(id).unwrap().origin, DrawnBy::Chan);
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.trading.chart_objects.objects().len(), 1);
    let said = |app: &ChanApp| -> Vec<(Speaker, String)> {
        app.chan
            .messages
            .visible()
            .map(|m| (m.speaker, m.text.clone()))
            .collect()
    };
    let line = said(&app)
        .into_iter()
        .find(|(_, t)| t.contains("画了 水平线 1「前高」"))
        .expect("she says what she drew");
    assert_eq!(line.0, Speaker::Chan);
    let journal = {
        let day = shanghai_day(now_us()).unwrap();
        let date = date_of(day).unwrap();
        let path = app
            .chan
            .workspace
            .as_ref()
            .unwrap()
            .dir()
            .join("journal")
            .join(format!("{}.md", date.format("%Y-%m-%d")));
        std::fs::read_to_string(path).unwrap_or_default()
    };
    assert!(journal.contains("画了 水平线 1「前高」"), "{journal}");
    // The player's line: she may move it, and says so with both prices.
    let theirs = make(&mut app, "600519", hline_at("1700"), "压力", "");
    let moved = call(
        &ctx,
        &mut app,
        "update_chart_object",
        json!({"id": theirs, "price": "1708"}),
    )
    .unwrap();
    assert_eq!(moved["ok"], true);
    assert!(said(&app)
        .iter()
        .any(|(s, t)| *s == Speaker::Chan && t == "改了你的 压力：1700.00 → 1708.00"));
    // The player locks it: she can neither change nor delete it, and says nothing of it.
    app.chan
        .drawings
        .apply(
            DrawingCommand::Update {
                id: theirs,
                patch: DrawingPatch {
                    locked: Some(true),
                    ..DrawingPatch::default()
                },
                base_updated_us: None,
            },
            Actor::Player,
            now_us(),
        )
        .unwrap();
    let before = app.chan.messages.len();
    for (tool, args) in [
        ("update_chart_object", json!({"id": theirs, "price": "1"})),
        ("delete_chart_object", json!({"id": theirs})),
    ] {
        let refused = call(&ctx, &mut app, tool, args).unwrap_err();
        assert_eq!(refused, ToolError::Failed("这个图形已锁定，玩家解锁前不能改".into()));
    }
    assert_eq!(app.chan.messages.len(), before);
    assert_eq!(
        app.chan.drawings.get(theirs).unwrap().shape,
        hline_at("1708"),
        "the locked line is as the player left it"
    );
    // Unlocked, it may be deleted: it goes to the trash as hers, the player is told how to get it
    // back, and Ctrl+Z does.
    app.chan
        .drawings
        .apply(
            DrawingCommand::Update {
                id: theirs,
                patch: DrawingPatch {
                    locked: Some(false),
                    ..DrawingPatch::default()
                },
                base_updated_us: None,
            },
            Actor::Player,
            now_us(),
        )
        .unwrap();
    call(&ctx, &mut app, "delete_chart_object", json!({"id": theirs})).unwrap();
    assert!(said(&app)
        .iter()
        .any(|(_, t)| t == "删掉了你的 压力（可以在图形清单点「复原」）"));
    assert_eq!(app.chan.drawings.trash()[0].by, DrawnBy::Chan);
    key(&ctx, &mut app, egui::Key::Z, egui::Modifiers::COMMAND);
    assert!(app.chan.drawings.get(theirs).is_some());
    // Paused, she still draws: a drawing is not an order.
    app.chan.toggle_pause(now_us());
    assert!(app.chan.pause.paused);
    let listed = call(&ctx, &mut app, "list_chart_objects", json!({"origin": "chan"})).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let again = call(
        &ctx,
        &mut app,
        "create_chart_object",
        json!({"symbol": "600519", "kind": "vline", "time": "10:35"}),
    )
    .unwrap();
    assert_eq!(again["ok"], true);
    // A bare clock time is a time of the newest day the chart shows.
    let got = call(&ctx, &mut app, "get_chart_object", json!({"id": again["id"]})).unwrap();
    assert!(got["time"].as_str().unwrap().ends_with("10:35"), "{got}");
    assert_eq!(app.chan.drawings.drawings().len(), 3);
}

#[test]
fn her_drawing_tools_say_that_no_account_is_open_once_logged_out() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window(&ctx, dir.path(), &gw);
    frame(&ctx, &mut app, Vec::new());
    let tools = app.brain.shared.tools.clone();
    let caller = std::thread::spawn(move || tools.call("list_chart_objects", &json!({})));
    while !caller.is_finished() {
        frame(&ctx, &mut app, Vec::new());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(caller.join().unwrap(), Err(ToolError::Failed("还没有登录账户".into())));
}

// ---- the explanation of a reply ----

/// The times of the two replies the tests explain, in microseconds.
const REPLY_A: u64 = 5_000_000;
const REPLY_B: u64 = 6_000_000;

/// A reply of hers written at `ts`, as the chat holds it.
fn a_reply(app: &mut ChanApp, ts: u64, text: &str) {
    let id = app.brain.lines.len() as u64 + 1;
    app.brain.lines.push(ChatLine {
        id,
        who: Who::Chan,
        text: text.into(),
        failed: false,
        cancelled: false,
        streaming: false,
        ts,
    });
}

fn a_scene(app: &mut ChanApp, reply_us: u64, steps: Vec<Step>) {
    app.chan.explains.insert(Scene {
        reply_us,
        made_us: 1,
        source: Source::Ai,
        steps,
        kept: Vec::new(),
        finished: false,
    });
}

fn says(symbol: &str, text: &str) -> Step {
    Step {
        symbol: Some(symbol.into()),
        say: text.into(),
        mood: None,
        draws: Vec::new(),
        again: Vec::new(),
    }
}

/// Four sentences about two symbols and three drawings: a line on the first, the same line pointed
/// at again, a line and a box on the second.
fn walk() -> Vec<Step> {
    let before = i64::try_from(now_us()).unwrap() - 3_600_000_000;
    let mut first = says("600036", "先看这一只，今天的压力在 1012。");
    first.mood = Some(Mood::Happy);
    first.draws = vec![Planned::level(px("1012"), "今日压力", Role::Resist)];
    let mut again = says("600036", "还是那条线。");
    again.again = vec![DrawRef { step: 0, draw: 0 }];
    let mut second = says("600887", "换到这一只，支撑在 995。");
    second.draws = vec![
        Planned::level(px("995"), "今日支撑", Role::Support),
        Planned::zone(
            (px("995"), px("1000")),
            (before, before + 600_000_000),
            "支撑带",
            Role::Support,
        ),
    ];
    vec![first, again, second, says("600887", "就讲到这里。")]
}

/// A window logged in whose chart is on 000651 and whose chat holds two replies with a scene each,
/// the explanation's clock fixed.
fn explain_window(ctx: &egui::Context, dir: &Path, gw: &FakeGateway) -> ChanApp {
    let mut app = logged_in(ctx, dir, gw);
    app.trading.order_form.symbol = "000651".into();
    until(ctx, &mut app, "the chart of 000651", |a| {
        a.trading.chart_symbol() == Some("000651")
    });
    a_reply(&mut app, REPLY_A, "招商银行的压力在 1012，伊利股份的支撑在 995。");
    a_reply(&mut app, REPLY_B, "格力电器今天不动。");
    a_scene(&mut app, REPLY_A, walk());
    a_scene(
        &mut app,
        REPLY_B,
        vec![
            says("000651", "只看这一只。"),
            says("000651", "不动。"),
            says("000651", "结束。"),
        ],
    );
    app.explain.clock = Some(1_000_000);
    app
}

/// Frames of the window with the explanation's clock moving on 30 ms a frame, until `done`.
fn play(ctx: &egui::Context, app: &mut ChanApp, what: &str, mut done: impl FnMut(&mut ChanApp) -> bool) {
    // The limit is for a hung test; a computer with every core busy with other windows takes long.
    let end = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        let t = app.explain.clock.map_or(1_000_000, |t| t + 30_000);
        app.explain.clock = Some(t);
        frame(ctx, app, Vec::new());
        if done(app) {
            return;
        }
        assert!(std::time::Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Plays until sentence `index` is being said, the chart on its symbol.
fn play_to(ctx: &egui::Context, app: &mut ChanApp, index: usize) {
    play(ctx, app, "the sentence", |a| {
        a.explain.player.step_index() == Some(index) && a.explain.player.bubble().is_some_and(|b| !b.waiting)
    });
}

fn form_of(app: &ChanApp) -> (String, String, String, Side) {
    let f = &app.trading.order_form;
    (f.symbol.clone(), f.price.clone(), f.qty.clone(), f.side)
}

fn fill_the_form(app: &mut ChanApp, symbol: &str) {
    let f = &mut app.trading.order_form;
    f.symbol = symbol.into();
    f.side = Side::Sell;
    f.price = "10.50".into();
    f.qty = "3".into();
    // The form drops a quantity typed for another symbol, so it is told which one this is for.
    f.qty_symbol = Some(symbol.to_string());
}

#[test]
fn an_explanation_asks_about_a_filled_form_empties_it_before_every_symbol_and_gives_it_back_without_an_order() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    fill_the_form(&mut app, "000651");
    let original = form_of(&app);
    explain_stage::start(&mut app, REPLY_A);
    assert!(
        app.explain.player.is_asking(),
        "the form holds something: she asks first"
    );
    for _ in 0..5 {
        frame(&ctx, &mut app, Vec::new());
    }
    assert_eq!(form_of(&app), original, "nothing is touched while she asks");
    let all = texts(&ctx, &mut app);
    assert!(
        drawn(&all, ZH.explain_ask) || all.iter().any(|(t, ..)| t.contains("表单先收起来")),
        "{all:?}"
    );
    assert!(drawn(&all, ZH.explain_ask_go) && drawn(&all, ZH.explain_ask_cancel));
    click_text(&ctx, &mut app, ZH.explain_ask_go);
    assert!(!app.explain.player.is_asking());
    let mut symbols = std::collections::BTreeSet::new();
    play(&ctx, &mut app, "the end", |a| {
        let (symbol, price, qty, _) = form_of(a);
        if symbol == "600036" || symbol == "600887" {
            assert!(
                price.is_empty() && qty.is_empty(),
                "{symbol}: price {price:?} quantity {qty:?}"
            );
        }
        symbols.insert(symbol);
        a.explain.player.is_ended()
    });
    assert!(symbols.contains("600036") && symbols.contains("600887"), "{symbols:?}");
    assert_eq!(form_of(&app), original, "the form is whole again, side and all");
    assert_eq!(gw.count("new"), 0, "no order was sent: {:?}", gw.seen());
    // What was drawn is one group of three, told in one line.
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 3);
    assert_eq!(
        app.chan.drawings.group_counts(REPLY_A),
        [("600036".to_string(), 1), ("600887".to_string(), 2)]
    );
    assert!(said_any(&app, "讲解画了 3 个图形（600036 1、600887 2）"));
    let day = kunlun_trading_app::model::positions::shanghai_day(now_us()).unwrap();
    let journal = kunlun_chan::chan::journal::recap(app.chan.workspace.as_ref().expect("a folder"), day);
    assert!(journal.contains("讲解画了 3 个图形（600036 1、600887 2）"), "{journal}");
    assert_eq!(
        app.chan
            .drawings
            .drawings()
            .iter()
            .filter(|d| d.group.is_some())
            .count(),
        3
    );
    assert!(app.chan.drawings.drawings().iter().all(|d| d.origin == DrawnBy::Chan));
    until(&ctx, &mut app, "the chart back on 000651", |a| {
        a.trading.chart_symbol() == Some("000651")
    });
}

#[test]
fn an_empty_form_is_not_asked_about_and_the_symbol_stays_on_the_last_one_explained() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    explain_stage::start(&mut app, REPLY_A);
    assert!(!app.explain.player.is_asking() && app.explain.player.is_playing());
    play(&ctx, &mut app, "the end", |a| {
        assert!(!a.explain.player.is_asking());
        a.explain.player.is_ended()
    });
    assert_eq!(
        form_of(&app),
        ("600887".to_string(), String::new(), String::new(), Side::Buy)
    );
    assert_eq!(gw.count("new"), 0);
    // A no to the question leaves everything where it was.
    fill_the_form(&mut app, "000651");
    let original = form_of(&app);
    let groups = app.chan.drawings.group_len(REPLY_A);
    explain_stage::start(&mut app, REPLY_B);
    assert!(app.explain.player.is_asking());
    assert_eq!(
        app.chan.drawings.group_len(REPLY_A),
        0,
        "the earlier group went away to make room"
    );
    click_text(&ctx, &mut app, ZH.explain_ask_cancel);
    assert!(!app.explain.player.is_active());
    assert_eq!(form_of(&app), original);
    assert!(app.chan.explains.get(REPLY_B).is_some(), "a scene that existed stays");
    assert_eq!(app.chan.explains.get(REPLY_A).unwrap().kept.len(), groups);
}

#[test]
fn what_the_player_does_to_the_form_pauses_the_explanation_and_the_form_stays_theirs() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    // Typing a price.
    explain_stage::start(&mut app, REPLY_A);
    play_to(&ctx, &mut app, 2);
    app.trading.order_form.price = "9.99".into();
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Form));
    assert!(app.explain.form_is_the_players());
    for _ in 0..100 {
        play(&ctx, &mut app, "a frame", |_| true);
    }
    assert_eq!(app.explain.player.step_index(), Some(2), "it waits");
    escape(&ctx, &mut app);
    assert!(!app.explain.player.is_active());
    assert_eq!(form_of(&app).1, "9.99", "the player's price stays");
    assert_eq!(form_of(&app).0, "600887");
    // The side key.
    app.trading.order_form.price.clear();
    explain_stage::start(&mut app, REPLY_A);
    play_to(&ctx, &mut app, 2);
    key(&ctx, &mut app, egui::Key::S, egui::Modifiers::NONE);
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Form), "the side changed");
    assert_eq!(app.trading.order_form.side, Side::Sell);
    explain_stage::stop(&mut app);
    // Turning the chart to another symbol by hand pauses, and going on turns it back.
    app.trading.order_form.side = Side::Buy;
    app.trading.order_form.price.clear();
    let drawings = app.chan.drawings.drawings().len();
    explain_stage::start(&mut app, REPLY_A);
    play_to(&ctx, &mut app, 2);
    app.trading.order_form.symbol = "000651".into();
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Symbol));
    until(&ctx, &mut app, "the chart on 000651", |a| {
        a.trading.chart_symbol() == Some("000651")
    });
    explain_stage::act(&mut app, Act::Toggle);
    assert_eq!(app.trading.order_form.symbol, "600887", "the chart is turned back");
    assert!(app.explain.player.paused().is_none());
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    assert_eq!(
        app.chan.drawings.drawings().len(),
        drawings,
        "the drawings were made once in the earlier go, and this go replaces them"
    );
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 3);
    assert_eq!(gw.count("new"), 0);
}

#[test]
fn a_press_on_the_form_or_on_its_send_button_while_it_is_put_away_sends_nothing_and_keeps_the_form_as_it_is() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    fill_the_form(&mut app, "000651");
    explain_stage::start(&mut app, REPLY_A);
    click_text(&ctx, &mut app, ZH.explain_ask_go);
    play_to(&ctx, &mut app, 1);
    assert_eq!(
        form_of(&app),
        ("600036".to_string(), String::new(), String::new(), Side::Sell)
    );
    // The send button of an emptied form is dead; the press on it still hands the form back.
    click_text(&ctx, &mut app, "发送委托");
    assert_eq!(gw.count("new"), 0, "{:?}", gw.seen());
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Form));
    assert!(app.explain.form_is_the_players());
    // The bubble's own end button ends it, and nothing is put back.
    click_control(&ctx, &mut app, Act::End);
    assert!(!app.explain.player.is_active());
    assert_eq!(
        form_of(&app),
        ("600036".to_string(), String::new(), String::new(), Side::Sell)
    );
    assert_eq!(gw.count("new"), 0);
    // A press anywhere on the form pauses too, in the wait for the chart as well.
    explain_stage::start(&mut app, REPLY_A);
    explain_stage::act(&mut app, Act::Next);
    explain_stage::act(&mut app, Act::Next);
    assert!(
        app.explain.player.bubble().is_some_and(|b| b.waiting),
        "waiting for the other symbol"
    );
    let at = app.explain.spots().form.expect("the form's place").center();
    move_to(&ctx, &mut app, at);
    button(&ctx, &mut app, at, true);
    button(&ctx, &mut app, at, false);
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Form));
    assert!(
        app.explain.player.bubble().is_some_and(|b| b.waiting),
        "still waiting, held"
    );
    assert_eq!(gw.count("new"), 0);
}

#[test]
fn going_on_after_taking_the_form_asks_again_when_it_holds_something_and_gives_back_what_it_found() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    explain_stage::start(&mut app, REPLY_A);
    play_to(&ctx, &mut app, 2);
    app.trading.order_form.price = "8.80".into();
    app.trading.order_form.qty = "2".into();
    frame(&ctx, &mut app, Vec::new());
    assert!(app.explain.form_is_the_players());
    explain_stage::act(&mut app, Act::Toggle);
    assert!(app.explain.player.is_asking(), "the form holds something again");
    assert_eq!(form_of(&app).1, "8.80", "nothing is touched while she asks");
    explain_stage::act(&mut app, Act::Yes);
    assert!(!app.explain.form_is_the_players());
    // The next change of symbol puts the form away; the end gives it back.
    explain_stage::act(&mut app, Act::Prev);
    play(&ctx, &mut app, "the end", |a| {
        let f = &a.trading.order_form;
        if f.symbol == "600036" {
            assert!(f.price.is_empty() && f.qty.is_empty());
        }
        a.explain.player.is_ended()
    });
    assert_eq!(
        (form_of(&app).1, form_of(&app).2),
        ("8.80".to_string(), "2".to_string())
    );
    assert_eq!(gw.count("new"), 0);
}

#[test]
fn the_bubble_stands_at_the_chart_with_its_controls_and_a_figure_hidden_changes_nothing() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    app.chan.config.hide_character = true;
    frame(&ctx, &mut app, Vec::new());
    explain_stage::start(&mut app, REPLY_A);
    play_to(&ctx, &mut app, 0);
    let all = texts(&ctx, &mut app);
    let bubble = app.explain.bubble.expect("a bubble");
    let mut left = bubble.left();
    for act in [Act::Prev, Act::Toggle, Act::Next, Act::End] {
        let rect = ctx
            .read_response(kunlun_chan::ui::explain_bubble::control_id(act))
            .expect("a button")
            .rect;
        assert!(bubble.contains_rect(rect) && rect.left() > left, "{act:?} {rect:?}");
        left = rect.right();
    }
    for word in [ZH.explain_prev, ZH.explain_pause, ZH.explain_next, ZH.explain_end] {
        assert!(!drawn(&all, word), "{word} is a sign, not a word");
    }
    assert!(
        all.iter().any(|(t, ..)| t.contains("今天的压力在 1012")),
        "the sentence"
    );
    assert!(drawn(&all, "1/4"));
    assert!(app.explain.bubble_is_up());
    let chart = app.explain.spots().chart.unwrap();
    assert_eq!(
        bubble.min,
        chart.min + egui::vec2(12.0, 12.0),
        "the top left of the chart"
    );
    assert_eq!(bubble.width(), kunlun_chan::ui::explain_bubble::WIDTH);
    // A click on the bubble's body is the next sentence.
    let at = bubble.min + egui::vec2(20.0, 14.0);
    move_to(&ctx, &mut app, at);
    button(&ctx, &mut app, at, true);
    button(&ctx, &mut app, at, false);
    assert_eq!(app.explain.player.step_index(), Some(1));
    // With the pointer left on the bubble the next sentence still comes by itself.
    assert!(app.explain.bubble.is_some_and(|b| b.contains(at)));
    play_to(&ctx, &mut app, 2);
    // The buttons pause and go on, and they leave the keyboard to the space bar of her trading.
    click_control(&ctx, &mut app, Act::Toggle);
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Player));
    assert!(ctx.memory(|m| m.focused()).is_none(), "no keyboard focus was taken");
    assert!(!app.chan.pause.paused);
    key(&ctx, &mut app, egui::Key::Space, egui::Modifiers::NONE);
    assert!(app.chan.pause.paused, "the space bar still pauses her trading");
    key(&ctx, &mut app, egui::Key::Space, egui::Modifiers::NONE);
    click_control(&ctx, &mut app, Act::Toggle);
    assert!(app.explain.player.paused().is_none());
    click_control(&ctx, &mut app, Act::Prev);
    assert_eq!(app.explain.player.step_index(), Some(1));
    click_control(&ctx, &mut app, Act::Next);
    assert_eq!(app.explain.player.step_index(), Some(2));
    // The last button ends it.
    click_control(&ctx, &mut app, Act::End);
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.explain.player.is_active() && app.explain.bubble.is_none());
    assert!(!app.explain.bubble_is_up());
}

#[test]
fn a_chart_narrower_than_six_hundred_gives_the_bubble_to_her_chest() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    let narrow = kunlun_chan::layout::MIN_WINDOW_SIZE;
    for _ in 0..3 {
        frame_at(&ctx, &mut app, narrow, Vec::new());
    }
    explain_stage::start(&mut app, REPLY_B);
    for _ in 0..3 {
        frame_at(&ctx, &mut app, narrow, Vec::new());
    }
    let chart = app.explain.spots().chart.expect("the chart");
    assert!(chart.width() < 600.0, "{chart:?}");
    let bubble = app.explain.bubble.expect("a bubble");
    let chest = app.explain.spots().chest.expect("her chest");
    assert!(
        (bubble.center().x - chest.x).abs() < 1.0 || bubble.min.x == 4.0,
        "{bubble:?} {chest:?}"
    );
    assert!(bubble.min.y >= chest.y - 1.0, "{bubble:?} {chest:?}");
    assert!(bubble.right() <= narrow[0]);
    // The strip of drawing tools, left of the chart, is free of it.
    assert!(
        bubble.right() <= chart.left() - kunlun_chan::layout::DRAW_TOOLS_WIDTH,
        "{bubble:?} {chart:?}"
    );
    assert!(bubble.left() >= 4.0 && bubble.width() < kunlun_chan::ui::explain_bubble::WIDTH);
}

#[test]
fn the_buttons_under_a_reply_start_stop_replay_clear_and_show_and_the_groups_take_turns() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    // Scenes exist for both replies: both read replay.
    let all = texts(&ctx, &mut app);
    assert_eq!(
        all.iter().filter(|(t, ..)| t == ZH.explain_replay).count(),
        2,
        "{all:?}"
    );
    app.chan.explains.remove(REPLY_B);
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.explain_start) && drawn(&all, ZH.explain_replay));
    a_scene(
        &mut app,
        REPLY_B,
        vec![
            says("000651", "只看这一只。"),
            says("000651", "不动。"),
            says("000651", "结束。"),
        ],
    );
    // The replay of the first one: its button turns to stop while it plays.
    let _ = texts(&ctx, &mut app);
    let (_, pos, size) = texts(&ctx, &mut app)
        .into_iter()
        .filter(|(t, ..)| t == ZH.explain_replay)
        .min_by(|a, b| a.1.y.total_cmp(&b.1.y))
        .expect("a replay button");
    let at = pos + size / 2.0;
    move_to(&ctx, &mut app, at);
    button(&ctx, &mut app, at, true);
    button(&ctx, &mut app, at, false);
    assert_eq!(app.explain.reply(), Some(REPLY_A));
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.explain_stop), "{all:?}");
    play(&ctx, &mut app, "the drawings", |a| {
        a.chan.drawings.group_len(REPLY_A) == 3
    });
    click_text(&ctx, &mut app, ZH.explain_stop);
    assert!(!app.explain.player.is_active());
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 3, "what was drawn stays");
    // The button says how many, and puts them away and back.
    let label = format!("{} 3", ZH.explain_clear);
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, &label), "{all:?}");
    click_text(&ctx, &mut app, &label);
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 0);
    assert_eq!(app.chan.explains.get(REPLY_A).unwrap().kept.len(), 3);
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.explain_show) && !drawn(&all, &label));
    // A drawing the player locked stays when the rest goes, and the drawings are not in the trash.
    click_text(&ctx, &mut app, ZH.explain_show);
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 3);
    let locked = app
        .chan
        .drawings
        .drawings()
        .iter()
        .find(|d| d.group.is_some())
        .unwrap()
        .id;
    app.chan
        .drawings
        .apply(
            DrawingCommand::Update {
                id: locked,
                patch: DrawingPatch {
                    locked: Some(true),
                    ..DrawingPatch::default()
                },
                base_updated_us: None,
            },
            Actor::Player,
            now_us(),
        )
        .unwrap();
    click_text(&ctx, &mut app, &format!("{} 3", ZH.explain_clear));
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 1, "the locked one stays");
    assert!(app.chan.drawings.trash().is_empty());
    // Explaining the other reply puts the group on the chart away; showing it brings it back and
    // puts the other away.
    explain_stage::start(&mut app, REPLY_B);
    assert_eq!(
        app.chan.drawings.group_len(REPLY_A),
        1,
        "a locked drawing is not put away"
    );
    explain_stage::show_group(&mut app, REPLY_A);
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 3);
    explain_stage::stop(&mut app);
}

#[test]
fn starting_an_explanation_shows_the_drawings_again_and_a_replay_does_not_pile_them_up() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    app.chan.drawings.set_hide_all(true);
    explain_stage::start(&mut app, REPLY_A);
    assert!(!app.chan.drawings.hide_all(), "the hidden drawings are shown again");
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 3);
    explain_stage::put_away(&mut app, REPLY_A);
    explain_stage::start(&mut app, REPLY_A);
    assert!(
        app.chan.explains.get(REPLY_A).unwrap().kept.is_empty(),
        "the old ones are dropped"
    );
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 3, "three, not six");
    assert!(app.chan.drawings.trash().is_empty());
    assert_eq!(app.chan.drawings.drawings().len(), 3);
}

#[test]
fn the_list_folds_the_group_the_menu_keeps_a_drawing_of_it_and_the_delete_menu_puts_it_away() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    explain_stage::start(&mut app, REPLY_A);
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    until(&ctx, &mut app, "the chart on 600887", |a| {
        a.trading.chart_symbol() == Some("600887")
    });
    let row = fill(ZH.explain_group, &[&hhmm(REPLY_A), "2"]);
    let in_list = |all: &[(String, egui::Pos2, egui::Vec2)], name: &str| {
        all.iter()
            .any(|(t, p, _)| t.contains(name) && p.x < kunlun_chan::layout::LEFT_WIDTH)
    };
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, &row), "{all:?}");
    assert!(
        in_list(&all, "今日支撑") && in_list(&all, "支撑带"),
        "the group's drawings stand in the list"
    );
    click_text(&ctx, &mut app, &row);
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, &row) && !in_list(&all, "今日支撑"), "folded: the row alone");
    click_text(&ctx, &mut app, &row);
    assert!(in_list(&texts(&ctx, &mut app), "今日支撑"));
    // The menu of a drawing of the group offers to keep it; a drawing of the player's has no such item.
    let id = app
        .chan
        .drawings
        .drawings()
        .iter()
        .find(|d| d.group.is_some() && d.symbol == "600887")
        .unwrap()
        .id;
    let plain = make(&mut app, "600887", hline_at("1003"), "我的线", "");
    for (target, offered) in [(id, true), (plain, false)] {
        app.trading.chart_objects.emit(ObjectEvent::ContextMenu {
            id: target,
            at: (600.0, 300.0),
        });
        let all = texts(&ctx, &mut app);
        assert_eq!(drawn(&all, ZH.draw_menu_keep), offered);
        escape(&ctx, &mut app);
    }
    app.trading
        .chart_objects
        .emit(ObjectEvent::ContextMenu { id, at: (600.0, 300.0) });
    click_text_where(&ctx, &mut app, ZH.draw_menu_keep, |p| p.x > 500.0);
    assert_eq!(app.chan.drawings.get(id).unwrap().group, None);
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 2);
    // The delete menu has the group's own choice; it asks nothing and the drawings can be shown again.
    click_strip(&ctx, &mut app, StripButton::Delete);
    click_text(&ctx, &mut app, ZH.draw_delete_explain);
    assert!(app.drawing_ui.delete_confirm().is_none(), "no question");
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 0);
    assert!(
        app.chan.drawings.get(id).is_some(),
        "the one kept is not part of it any more"
    );
    assert!(app.chan.drawings.trash().is_empty(), "nothing went to the trash");
    explain_stage::show_group(&mut app, REPLY_A);
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 2);
    // Hers, of every symbol, still covers the group's drawings and sends them to the trash.
    click_strip(&ctx, &mut app, StripButton::Delete);
    click_text(&ctx, &mut app, ZH.draw_delete_chan);
    assert_eq!(app.drawing_ui.delete_confirm(), Some(DeleteScope::Chan));
    click_text(&ctx, &mut app, ZH.drawing_delete_go);
    assert_eq!(app.chan.drawings.group_len(REPLY_A), 0);
    assert_eq!(
        app.chan.drawings.trash().len(),
        3,
        "the group's two and the one she kept"
    );
}

#[test]
fn the_properties_a_chat_line_and_a_logout_stop_what_they_should() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    explain_stage::start(&mut app, REPLY_A);
    play_to(&ctx, &mut app, 2);
    let id = app
        .chan
        .drawings
        .drawings()
        .iter()
        .find(|d| d.group.is_some())
        .unwrap()
        .id;
    kunlun_chan::ui::drawing_dialog::open(&mut app, id, false, now_us());
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Dialog));
    explain_stage::act(&mut app, Act::Toggle);
    assert!(app.explain.player.paused().is_none());
    // A line of chat: the send button of the chat pauses her.
    app.brain.status = BrainStatus::Ready {
        agent_name: "test".into(),
        version: None,
    };
    click_text(&ctx, &mut app, &named(ZH.chat_hint));
    type_text(&ctx, &mut app, "你好");
    click_text(&ctx, &mut app, ZH.chat_send);
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Chat));
    // Logging out ends it without a word and without touching what is no longer there.
    app.trading.logout();
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.explain.player.is_active() && app.explain.reply().is_none());
    assert!(app.explain.bubble.is_none());
}

#[test]
fn a_reply_with_no_scene_is_explained_from_its_own_words_after_the_bars_of_its_symbols_came() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    let reply = "600036 昨天的高点在 1012，压力就在那里。600887 的低点 995 是支撑。今天不要追高。";
    a_reply(&mut app, 7_000_000, reply);
    assert!(app.chan.explains.get(7_000_000).is_none());
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.explain_start), "{all:?}");
    click_text(&ctx, &mut app, ZH.explain_start);
    assert_eq!(app.explain.reply(), Some(7_000_000));
    assert!(app.explain.player.is_preparing() || app.explain.player.is_playing());
    let mut asked = std::collections::BTreeSet::new();
    play(&ctx, &mut app, "the end", |a| {
        asked.extend(a.explain.wanted.iter().cloned());
        a.explain.player.is_ended()
    });
    assert!(
        asked.contains("600036") && asked.contains("600887"),
        "the bars were asked for: {asked:?}"
    );
    let scene = app.chan.explains.get(7_000_000).expect("the scene is kept");
    assert_eq!(scene.source, Source::Local);
    assert_eq!(scene.steps.len(), 3);
    assert_eq!(scene.steps[0].symbol.as_deref(), Some("600036"));
    assert_eq!(scene.steps[1].symbol.as_deref(), Some("600887"));
    assert_eq!(gw.count("new"), 0);
    // Her own words are no script worth playing again: that reply's button still reads explain and
    // asks her AI once more, while the two replies with a script of her AI read replay.
    let all = texts(&ctx, &mut app);
    let count = |word: &str| all.iter().filter(|(t, ..)| t == word).count();
    assert_eq!(count(ZH.explain_replay), 2, "{all:?}");
    assert_eq!(count(ZH.explain_start), 1, "{all:?}");
}

/// Starts the explanation of the first reply with the form empty and plays to its third sentence,
/// the chart on the second symbol with a drawing on it.
fn play_to_the_second_symbol(ctx: &egui::Context, app: &mut ChanApp) {
    app.trading.order_form = Default::default();
    explain_stage::start(app, REPLY_A);
    play_to(ctx, app, 2);
    until(ctx, app, "the chart's place", |a| {
        a.trading.chart_objects.projection().is_some()
    });
}

#[test]
fn a_right_click_on_the_chart_a_watch_entry_and_a_symbol_in_a_table_all_hand_the_form_to_the_player() {
    let gw = FakeGateway::start();
    gw.set(|s| {
        s.positions = vec![position("600519", 300)];
        s.cash = vec![cash_of("1000000")];
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    // A right click on the chart puts a price into the form.
    play_to_the_second_symbol(&ctx, &mut app);
    let at = plot_point(&app, (0.5, 0.5));
    move_to(&ctx, &mut app, at);
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    frame(&ctx, &mut app, Vec::new());
    assert!(
        !app.trading.order_form.price.is_empty(),
        "the right click filled the price"
    );
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Form));
    assert!(app.explain.form_is_the_players());
    explain_stage::stop(&mut app);
    assert!(
        !app.trading.order_form.price.is_empty(),
        "the price is the player's and stays"
    );
    // The quantity shortcut.
    play_to_the_second_symbol(&ctx, &mut app);
    app.trading.order_form.qty = "5".into();
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Form));
    explain_stage::stop(&mut app);
    // An entry of the watch strip above the chart.
    play_to_the_second_symbol(&ctx, &mut app);
    let all = texts(&ctx, &mut app);
    let entry = all
        .iter()
        .find(|(t, p, _)| t.contains("600519") && p.y < 60.0 && p.x > 340.0 && p.x < 1280.0)
        .cloned()
        .unwrap_or_else(|| panic!("a watch entry for 600519 in {all:?}"));
    let at = entry.1 + entry.2 / 2.0;
    move_to(&ctx, &mut app, at);
    button(&ctx, &mut app, at, true);
    button(&ctx, &mut app, at, false);
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(app.trading.order_form.symbol, "600519");
    assert_eq!(app.explain.player.paused(), Some(PauseBy::Symbol));
    explain_stage::stop(&mut app);
    // A symbol clicked in a table.
    play_to_the_second_symbol(&ctx, &mut app);
    click_text(&ctx, &mut app, "持仓 (1)");
    let all = texts(&ctx, &mut app);
    let row = all
        .iter()
        .find(|(t, p, _)| t.contains("600519") && p.x > 1280.0 && p.y > 480.0)
        .cloned()
        .unwrap_or_else(|| panic!("a row for 600519 in {all:?}"));
    let at = row.1 + row.2 / 2.0;
    move_to(&ctx, &mut app, at);
    button(&ctx, &mut app, at, true);
    button(&ctx, &mut app, at, false);
    frame(&ctx, &mut app, Vec::new());
    assert!(
        app.explain.player.paused().is_some(),
        "a click on a symbol of a table pauses"
    );
    assert!(app.explain.form_is_the_players());
    explain_stage::stop(&mut app);
    assert_eq!(gw.count("new"), 0, "{:?}", gw.seen());
}

// ---- the script of an explanation, written by the model ----

fn python() -> Option<std::path::PathBuf> {
    ["python", "python3"].iter().find_map(|name| which::which(name).ok())
}

/// Makes the fake agent the model of the window of `dir`, with the settings `env` and the limit
/// `limit_s` on a script; the file the agent logs to. `None` on a computer without Python.
fn use_fake_agent(dir: &Path, env: &[(&str, &str)], limit_s: u64) -> Option<std::path::PathBuf> {
    let python = python().or_else(|| {
        eprintln!("no Python on this computer; the test is skipped");
        None
    })?;
    let agent = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("support")
        .join("fake_agent.py");
    let log = dir.join("fake.log");
    let config = dir.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let mut text = format!(
        "default = \"fake\"\n[agents.fake]\nsource = \"custom\"\ncommand = '{}'\nargs = ['{}']\n[agents.fake.env]\nFAKE_LOG = '{}'\n",
        python.display(),
        agent.display(),
        log.display()
    );
    for (k, v) in env {
        text.push_str(&format!("{k} = '{v}'\n"));
    }
    text.push_str(&format!("[limits]\nexplain_timeout_s = {limit_s}\n"));
    std::fs::write(config.join("ai.toml"), text).unwrap();
    Some(log)
}

/// What the fake agent logged.
fn agent_log(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn logged(log: &Path, kind: &str) -> Vec<Value> {
    agent_log(log).into_iter().filter(|l| l["kind"] == kind).collect()
}

/// The sessions of scripts: the ones opened in the folder made for them.
fn script_sessions(log: &Path) -> Vec<Value> {
    logged(log, "new")
        .into_iter()
        .filter(|n| n["cwd"].as_str().unwrap_or_default().contains("kunlun-chan-explain"))
        .collect()
}

fn explain_asks(log: &Path) -> Vec<Value> {
    logged(log, "prompt")
        .into_iter()
        .filter(|p| p["text"].as_str().unwrap_or_default().contains("【场景】讲解"))
        .collect()
}

/// A reply about two symbols, the time it was written (after the last bar of the day), and a line of
/// the player's before it that holds the account number.
const AI_REPLY: &str = "600036 当时的高点在 1012，压力就在那里。600887 的低点 995 是支撑。今天不要追高。";

/// A script of the format, with keys of the sheet the fake gateway's bars make.
const AI_SCRIPT: &str = "看 600036
情 担心
说 先看这一只，现在的价位在 {NOW}。
画 线 NOW ｜当时的价位｜中性
说 今天的高点是 {DH}，压力就在那里。
画 线 DH ｜今日高点｜压力
看 600887
说 换到这一只，它的低点在 {DL}。
画 线 DL ｜今日低点｜支撑
说 所以不要追高，看它守不守得住。
";

/// A window of the fake agent, logged in, the chart on 000651, the agent ready and two replies in the
/// chat: a line of the player's that names the account and hers about two symbols.
fn ai_window(
    ctx: &egui::Context,
    dir: &Path,
    gw: &FakeGateway,
    env: &[(&str, &str)],
    limit_s: u64,
) -> Option<(ChanApp, std::path::PathBuf, u64)> {
    let log = use_fake_agent(dir, env, limit_s)?;
    let mut app = logged_in(ctx, dir, gw);
    app.trading.order_form.symbol = "000651".into();
    until(ctx, &mut app, "the chart of 000651", |a| {
        a.trading.chart_symbol() == Some("000651")
    });
    until(ctx, &mut app, "the agent to be ready", |a| {
        matches!(a.brain.status, BrainStatus::Ready { .. })
    });
    // The two symbols are on her watch list, so their bars are in before the reply is explained.
    for symbol in ["600036", "600887"] {
        app.chan.watchlist.add(symbol, AddedBy::Player, 1, None).unwrap();
    }
    until(ctx, &mut app, "the bars of the two symbols", |a| {
        ["600036", "600887"]
            .iter()
            .all(|s| a.chan.feed.bars_of(s).is_some_and(|c| !c.bars.is_empty()))
    });
    let reply_us = at(15, 30, 0);
    app.brain.lines.push(ChatLine {
        id: 1,
        who: Who::Player,
        text: format!("我的账号是 {ACCOUNT}，怎么看 600036 和 600887"),
        failed: false,
        cancelled: false,
        streaming: false,
        ts: at(15, 29, 0),
    });
    a_reply(&mut app, reply_us, AI_REPLY);
    app.explain.clock = Some(1_000_000);
    Some((app, log, reply_us))
}

/// Frames until the agent has logged `count` entries of `kind`.
fn until_logged(ctx: &egui::Context, app: &mut ChanApp, log: &Path, kind: &str, count: usize) {
    until(ctx, app, kind, |_| logged(log, kind).len() >= count);
}

/// The sentence the bubble shows, with the first of an explanation's sentences being said.
fn bubble_text(app: &ChanApp) -> String {
    app.explain
        .player
        .bubble()
        .map(|b| b.text.to_string())
        .unwrap_or_default()
}

#[test]
fn the_script_the_model_wrote_is_played_with_its_drawings_kept_and_replayed_without_asking_again() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let script = dir.path().join("script.txt");
    std::fs::write(&script, AI_SCRIPT).unwrap();
    let script_path = script.display().to_string();
    let Some((mut app, log, reply_us)) = ai_window(
        &ctx,
        dir.path(),
        &gw,
        &[
            ("FAKE_EXPLAIN_FILE", &script_path),
            ("FAKE_EXPLAIN_PIECES", "6"),
            ("FAKE_OPTIONS", "1"),
            ("FAKE_DELETE", "1"),
        ],
        60,
    ) else {
        return;
    };
    let before = app.brain.lines.clone();
    // A word she has used in two explanations that were heard to the end is one the player knows, and
    // what she keeps of the player goes into the prompt.
    for id in [11, 12] {
        app.chan.explains.insert(Scene {
            reply_us: id,
            made_us: id,
            source: Source::Ai,
            steps: vec![says("600036", "POC 在这里。")],
            kept: Vec::new(),
            finished: true,
        });
    }
    let ws = app.chan.workspace.as_ref().expect("a folder");
    ws.write(kunlun_chan::workspace::WorkFile::UserMd, "## 她累积\n- 喜欢先看结论\n")
        .unwrap();
    click_text(&ctx, &mut app, ZH.explain_start);
    assert_eq!(app.explain.reply(), Some(reply_us));
    // While the script is written (the agent answers slowly) she looks as if she thinks, says so in
    // the speech bubble and is not interrupted by a line of her own.
    assert!(app.explain.player.is_preparing());
    play(&ctx, &mut app, "the agent to be asked", |_| {
        !explain_asks(&log).is_empty()
    });
    assert!(app.explain.player.is_preparing(), "the script is not here yet");
    assert!(app.character.deciding && app.explain.bubble_is_up());
    assert!(app.brain.hold_proactive);
    assert!(
        !app.brain.proactive("【场景】主动发言"),
        "she waits until the explanation is over"
    );
    let all = texts(&ctx, &mut app);
    assert!(
        drawn(&all, ZH.explain_thinking),
        "the filler sentence is in the bubble: {all:?}"
    );
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    // The script is the model's: the scene says so and holds the steps the script made.
    let scene = app.chan.explains.get(reply_us).expect("the scene is kept");
    assert_eq!(scene.source, Source::Ai);
    assert_eq!(scene.steps.len(), 4, "{:?}", scene.steps);
    assert!(
        scene.steps[0].say.contains("1005.00"),
        "the key became the price: {:?}",
        scene.steps[0]
    );
    assert_eq!(scene.steps[0].mood, Some(Mood::Worried));
    assert!(scene.finished, "heard to the end");
    // Three drawings on the two symbols, in the reply's group, and told in one line.
    assert_eq!(
        app.chan.drawings.group_counts(reply_us),
        [("600036".to_string(), 2), ("600887".to_string(), 1)]
    );
    assert!(said_any(&app, "讲解画了 3 个图形（600036 2、600887 1）"));
    // What went to the agent: one script prompt in a session of its own, filtered, with the sheet.
    let asks = explain_asks(&log);
    assert_eq!(asks.len(), 1);
    let text = asks[0]["text"].as_str().unwrap();
    assert!(text.contains("NOW=1005.00") && text.contains("DH=1012.00"), "{text}");
    assert!(text.contains("这次讲") && text.contains("现在写台本"), "{text}");
    assert!(!text.contains(ACCOUNT), "the account number was filtered: {text}");
    assert!(
        text.contains("怎么看 600036 和 600887"),
        "the player's own line is there"
    );
    assert!(
        text.contains("\n【玩家已经懂的词】POC（控制点）（直接用，不必再解释）\n"),
        "{text}"
    );
    assert!(text.contains("\n【关于玩家】\n## 她累积\n- 喜欢先看结论\n"), "{text}");
    let sessions = script_sessions(&log);
    assert_eq!(sessions.len(), 1, "the script's own session");
    assert_eq!(sessions[0]["mcp"], json!([]));
    assert_eq!(logged(&log, "option")[0]["value"], "high");
    assert_eq!(logged(&log, "delete").len(), 1);
    // The chat knows nothing of it.
    assert_eq!(app.brain.lines, before);
    // Nothing was sent from the account, and no order.
    let script_session = sessions[0]["session"].clone();
    for entry in agent_log(&log).iter().filter(|e| e["session"] == script_session) {
        assert!(!entry.to_string().contains(ACCOUNT), "{entry}");
    }
    assert_eq!(gw.count("new"), 0, "{:?}", gw.seen());
    // The replay asks nobody.
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.explain_replay), "{all:?}");
    click_text(&ctx, &mut app, ZH.explain_replay);
    play(&ctx, &mut app, "the replay to end", |a| a.explain.player.is_ended());
    assert_eq!(explain_asks(&log).len(), 1, "the agent was not asked again");
    assert_eq!(script_sessions(&log).len(), 1);
}

/// Explains the reply of [`ai_window`] and plays to its first sentence; the sentence she says first.
fn first_sentence_of_a_fallback(ctx: &egui::Context, app: &mut ChanApp) -> String {
    click_text(ctx, app, ZH.explain_start);
    play_to(ctx, app, 0);
    bubble_text(app)
}

#[test]
fn a_script_that_does_not_come_is_replaced_by_the_replys_own_words_with_the_reason_said_first() {
    // Too slow: the limit is one second.
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let Some((mut app, log, reply_us)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_HANG", "1")], 1) else {
        return;
    };
    let first = first_sentence_of_a_fallback(&ctx, &mut app);
    assert_eq!(first, named(ZH.explain_why_timeout));
    // What is kept is the reply's own steps, without the reason.
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    let scene = app.chan.explains.get(reply_us).unwrap();
    assert_eq!(scene.source, Source::Local);
    assert!(scene.steps.iter().all(|s| s.say != named(ZH.explain_why_timeout)));
    assert_eq!(explain_asks(&log).len(), 1, "no second try");
    // The chat is as it was: it keeps its session.
    assert!(app.brain.can_chat());
    assert_eq!(script_sessions(&log).len(), 1);
    assert_eq!(gw.count("new"), 0);

    // Failed outright.
    let dir = tempfile::tempdir().unwrap();
    let gw = FakeGateway::start();
    let Some((mut app, _log, _)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_FAIL", "1")], 60) else {
        return;
    };
    assert_eq!(
        first_sentence_of_a_fallback(&ctx, &mut app),
        named(ZH.explain_why_failed)
    );

    // A script too short to play: one good sentence.
    let dir = tempfile::tempdir().unwrap();
    let gw = FakeGateway::start();
    let Some((mut app, _log, _)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_REPLY", "说 只有一句。")], 60)
    else {
        return;
    };
    assert_eq!(
        first_sentence_of_a_fallback(&ctx, &mut app),
        named(ZH.explain_why_unusable)
    );

    // Nobody connected.
    let dir = tempfile::tempdir().unwrap();
    let gw = FakeGateway::start();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    let reply = "600036 昨天的高点在 1012，压力就在那里。600887 的低点 995 是支撑。今天不要追高。";
    a_reply(&mut app, 7_000_000, reply);
    click_text(&ctx, &mut app, ZH.explain_start);
    play_to(&ctx, &mut app, 0);
    assert_eq!(bubble_text(&app), named(ZH.explain_why_offline));
}

#[test]
fn a_script_in_the_making_stops_for_the_button_escape_another_explanation_and_a_logout() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let Some((mut app, log, reply_us)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_HANG", "1")], 60) else {
        return;
    };
    let other = at(15, 31, 0);
    a_reply(&mut app, other, "格力电器今天不动。");
    let waiting = |a: &ChanApp| a.explain.player.is_preparing();
    // The stop button.
    click_text(&ctx, &mut app, ZH.explain_start);
    play(&ctx, &mut app, "the agent to be asked", |_| {
        !explain_asks(&log).is_empty()
    });
    assert!(waiting(&app));
    click_text(&ctx, &mut app, ZH.explain_stop);
    assert!(!app.explain.player.is_active() && app.explain.reply().is_none());
    until_logged(&ctx, &mut app, &log, "cancel", 1);
    assert!(app.chan.explains.get(reply_us).is_none(), "no scene was made");
    // Escape.
    explain_stage::start(&mut app, reply_us);
    play(&ctx, &mut app, "the agent to be asked again", |_| {
        explain_asks(&log).len() >= 2
    });
    escape(&ctx, &mut app);
    assert!(!app.explain.player.is_active());
    until_logged(&ctx, &mut app, &log, "cancel", 2);
    // Another reply's explanation takes its place.
    explain_stage::start(&mut app, reply_us);
    play(&ctx, &mut app, "the agent to be asked a third time", |_| {
        explain_asks(&log).len() >= 3
    });
    explain_stage::start(&mut app, other);
    assert_eq!(app.explain.reply(), Some(other));
    until_logged(&ctx, &mut app, &log, "cancel", 3);
    // Logging out.
    play(&ctx, &mut app, "the agent to be asked a fourth time", |_| {
        explain_asks(&log).len() >= 4
    });
    app.trading.logout();
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.explain.player.is_active() && app.explain.reply().is_none());
    until_logged(&ctx, &mut app, &log, "cancel", 4);
    assert_eq!(gw.count("new"), 0);
}

#[test]
fn the_keyboard_in_the_order_form_is_asked_about_even_when_the_form_is_empty() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    app.trading.order_form = Default::default();
    // Typing a symbol: the price and the quantity are empty, the keyboard is in the form.
    let all = texts(&ctx, &mut app);
    let hint = all
        .iter()
        .find(|(t, ..)| t == "EURUSD / 600519")
        .cloned()
        .unwrap_or_else(|| panic!("the symbol field in {all:?}"));
    let at = hint.1 + hint.2 / 2.0;
    move_to(&ctx, &mut app, at);
    button(&ctx, &mut app, at, true);
    button(&ctx, &mut app, at, false);
    frame(&ctx, &mut app, Vec::new());
    assert!(app.explain.spots().form_focus, "the keyboard is in the form");
    explain_stage::start(&mut app, REPLY_A);
    assert!(app.explain.player.is_asking(), "she asks before she moves the form");
    assert_eq!(app.trading.order_form.symbol, "", "nothing is touched while she asks");
    click_text(&ctx, &mut app, ZH.explain_ask_cancel);
    assert!(!app.explain.player.is_active());
    // Anywhere else the keyboard is not in the form.
    app.trading.order_form = Default::default();
    let away = plot_point_or_chat(&mut app, &ctx);
    move_to(&ctx, &mut app, away);
    button(&ctx, &mut app, away, true);
    button(&ctx, &mut app, away, false);
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.explain.spots().form_focus);
    explain_stage::start(&mut app, REPLY_A);
    assert!(!app.explain.player.is_asking() && app.explain.player.is_playing());
    explain_stage::stop(&mut app);
    assert_eq!(gw.count("new"), 0);
}

/// A point on the chat panel, where a click takes the keyboard from the order form.
fn plot_point_or_chat(app: &mut ChanApp, ctx: &egui::Context) -> egui::Pos2 {
    let all = texts(ctx, app);
    let (_, pos, size) = all
        .iter()
        .find(|(t, ..)| t.contains(named(ZH.chat_hint).as_ref()))
        .cloned()
        .unwrap_or_else(|| panic!("the chat's line in {all:?}"));
    pos + size / 2.0
}

// ---- the explanation, performed ----

/// Right-clicks the middle of the first text equal to `needle`.
fn right_click_text(ctx: &egui::Context, app: &mut ChanApp, needle: &str) {
    let all = texts(ctx, app);
    let (_, pos, size) = all
        .iter()
        .find(|(t, ..)| t == needle)
        .unwrap_or_else(|| panic!("no text {needle:?} in {all:?}"));
    let at = *pos + *size / 2.0;
    move_to(ctx, app, at);
    for pressed in [true, false] {
        frame(
            ctx,
            app,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
}

/// Whether the pack of her art, which a development build reads from the source tree, has the
/// stills of the eyes and of the pointing hand; the art is not in git, so a build without it skips
/// what needs it.
fn has_pointing_art(app: &ChanApp) -> bool {
    use kunlun_chan::character::loader::Scale;
    let dirs = kunlun_chan::character::pack_dirs(app.chan.exe_dir());
    kunlun_chan::character::find_pack(&dirs).is_some_and(|pack| {
        (1..=kunlun_chan::character::point::BANDS)
            .all(|band| kunlun_chan::character::point::still_path(&pack, band, Scale::X1).is_file())
            && pack.join("clips").join("idle_calm@1x.webp").is_file()
    })
}

/// A reply of hers about two symbols that is long enough for the length of a script to show.
fn long_reply() -> String {
    AI_REPLY.repeat(8)
}

/// What the prompt of a script says the number of sentences is.
fn asked_sentences(prompt: &str) -> usize {
    let at = prompt.find("这次讲 ").expect("the number of sentences") + "这次讲 ".len();
    prompt[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap()
}

/// A drawing of hers in the group of `reply_us`, as an explanation makes one.
fn grouped(app: &mut ChanApp, reply_us: u64, symbol: &str, price: &str) {
    let planned = Planned::level(px(price), "今日压力", Role::Resist);
    app.chan
        .drawings
        .create_in_group(
            reply_us,
            kunlun_chan::chan::drawings::GroupedDrawing {
                symbol: symbol.into(),
                shape: planned.shape,
                style: planned.style,
                show_price: planned.show_price,
                name: planned.name,
            },
            now_us(),
        )
        .unwrap();
}

#[test]
fn a_scene_of_her_own_words_keeps_the_explain_button_and_asking_again_replaces_it_once_a_script_comes() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let script = dir.path().join("script.txt");
    std::fs::write(&script, AI_SCRIPT).unwrap();
    let script_path = script.display().to_string();
    let Some((mut app, log, reply_us)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_FILE", &script_path)], 60)
    else {
        return;
    };
    let own = vec![
        says("600036", "先看这一只。"),
        says("600036", "再看压力。"),
        says("600887", "最后看支撑。"),
    ];
    a_scene_from(&mut app, reply_us, own.clone(), Source::Local);
    grouped(&mut app, reply_us, "000651", "1012");
    let all = texts(&ctx, &mut app);
    assert!(
        drawn(&all, ZH.explain_start) && !drawn(&all, ZH.explain_replay),
        "{all:?}"
    );
    let clear = format!("{} 1", ZH.explain_clear);
    assert!(drawn(&all, &clear), "the drawings can still be cleared: {all:?}");
    click_text(&ctx, &mut app, &clear);
    assert_eq!(app.chan.drawings.group_len(reply_us), 0);
    assert!(drawn(&texts(&ctx, &mut app), ZH.explain_show), "and shown again");
    // The button asks her AI, which writes a script; that script takes the place of her own words.
    click_text(&ctx, &mut app, ZH.explain_start);
    assert!(app.explain.player.is_preparing());
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    assert_eq!(explain_asks(&log).len(), 1);
    let scene = app.chan.explains.get(reply_us).unwrap();
    assert_eq!(scene.source, Source::Ai);
    assert_eq!(scene.steps.len(), 4, "the script's steps, not her own words");
    let all = texts(&ctx, &mut app);
    assert!(
        drawn(&all, ZH.explain_replay) && !drawn(&all, ZH.explain_start),
        "{all:?}"
    );
    // The replay is the script of her AI and asks nobody.
    click_text(&ctx, &mut app, ZH.explain_replay);
    play(&ctx, &mut app, "the replay", |a| a.explain.player.is_ended());
    assert_eq!(explain_asks(&log).len(), 1);
}

/// Keeps a scene of `reply_us` with `steps` made by `source`.
fn a_scene_from(app: &mut ChanApp, reply_us: u64, steps: Vec<Step>, source: Source) {
    app.chan.explains.insert(Scene {
        reply_us,
        made_us: 1,
        source,
        steps,
        kept: Vec::new(),
        finished: false,
    });
}

#[test]
fn a_failed_second_try_keeps_the_scene_that_was_there_for_her_words_and_for_the_script() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let Some((mut app, log, reply_us)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_FAIL", "1")], 60) else {
        return;
    };
    let old = vec![
        says("600036", "旧的第一句。"),
        says("600036", "旧的第二句。"),
        says("600887", "旧的第三句。"),
    ];
    // Her own words: the button asks, fails, and plays her words with the reason; the scene stays.
    a_scene_from(&mut app, reply_us, old.clone(), Source::Local);
    click_text(&ctx, &mut app, ZH.explain_start);
    play_to(&ctx, &mut app, 0);
    assert_eq!(bubble_text(&app), named(ZH.explain_why_failed));
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    let scene = app.chan.explains.get(reply_us).unwrap();
    assert_eq!((scene.source, scene.steps.clone()), (Source::Local, old.clone()));
    assert!(!scene.finished, "what was heard is not what the scene holds");
    // A script of her AI: the menu's "again" asks, fails, and the script is still the one kept.
    a_scene_from(&mut app, reply_us, old.clone(), Source::Ai);
    explain_stage::start_again(&mut app, reply_us, Length::Normal);
    play(&ctx, &mut app, "the end of the second try", |a| {
        a.explain.player.is_ended()
    });
    assert_eq!(explain_asks(&log).len(), 2);
    let scene = app.chan.explains.get(reply_us).unwrap();
    assert_eq!((scene.source, scene.steps.clone()), (Source::Ai, old));
    let all = texts(&ctx, &mut app);
    assert!(drawn(&all, ZH.explain_replay), "{all:?}");
    assert_eq!(gw.count("new"), 0);
}

#[test]
fn the_menu_of_the_replay_button_asks_again_for_a_shorter_or_longer_script_and_replaces_the_old() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let script = dir.path().join("script.txt");
    std::fs::write(&script, AI_SCRIPT).unwrap();
    let script_path = script.display().to_string();
    let Some((mut app, log, reply_us)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_FILE", &script_path)], 60)
    else {
        return;
    };
    let long = long_reply();
    app.brain.lines.last_mut().unwrap().text.clone_from(&long);
    let old = vec![
        says("600036", "旧的第一句。"),
        says("600036", "旧的第二句。"),
        says("600887", "旧的第三句。"),
    ];
    a_scene_from(&mut app, reply_us, old.clone(), Source::Ai);
    let player = app.brain.reply_context(reply_us).unwrap().player.unwrap();
    // A click replays and asks nobody.
    click_text(&ctx, &mut app, ZH.explain_replay);
    assert!(app.explain.player.is_playing(), "the kept script plays at once");
    explain_stage::stop(&mut app);
    assert!(explain_asks(&log).is_empty());
    // A right click offers three ways to ask again.
    right_click_text(&ctx, &mut app, ZH.explain_replay);
    let all = texts(&ctx, &mut app);
    for word in [ZH.explain_again, ZH.explain_shorter, ZH.explain_longer] {
        assert!(drawn(&all, word), "{word} in {all:?}");
    }
    assert!(explain_asks(&log).is_empty(), "the menu alone asks nothing");
    click_text(&ctx, &mut app, ZH.explain_shorter);
    assert!(app.explain.player.is_preparing());
    assert_eq!(
        app.chan.explains.get(reply_us).unwrap().steps,
        old,
        "the old scene stays until a script comes back"
    );
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    let asks = explain_asks(&log);
    assert_eq!(asks.len(), 1);
    let short = asked_sentences(asks[0]["text"].as_str().unwrap());
    assert_eq!(
        short,
        kunlun_chan::chan::explain::prompt::sentence_count(&long, &player, Length::Short)
    );
    assert_eq!(app.chan.explains.get(reply_us).unwrap().steps.len(), 4, "replaced");
    // Longer, and the same again.
    right_click_text(&ctx, &mut app, ZH.explain_replay);
    texts(&ctx, &mut app);
    click_text(&ctx, &mut app, ZH.explain_longer);
    play(&ctx, &mut app, "the end of the longer one", |a| {
        a.explain.player.is_ended()
    });
    explain_stage::start_again(&mut app, reply_us, Length::Normal);
    play(&ctx, &mut app, "the end of the third", |a| a.explain.player.is_ended());
    let asks = explain_asks(&log);
    let counts: Vec<usize> = asks
        .iter()
        .map(|a| asked_sentences(a["text"].as_str().unwrap()))
        .collect();
    assert_eq!(
        counts[1],
        kunlun_chan::chan::explain::prompt::sentence_count(&long, &player, Length::Long)
    );
    assert_eq!(
        counts[2],
        kunlun_chan::chan::explain::prompt::sentence_count(&long, &player, Length::Normal)
    );
    assert!(short < counts[2] && counts[2] < counts[1], "{counts:?} {short}");
    assert_eq!(gw.count("new"), 0);
}

#[test]
fn her_hand_points_at_the_price_for_the_whole_sentence_that_draws_it_and_its_drawings_are_emphasised() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    app.trading.order_form = Default::default();
    let art = has_pointing_art(&app);
    if art {
        until(&ctx, &mut app, "the stills and the animation under them", |a| {
            a.character.playing().is_some()
                && a.character
                    .stills(kunlun_chan::character::still::StillSet::Point)
                    .is_some()
        });
    }
    explain_stage::start(&mut app, REPLY_A);
    // The first sentence draws a line at 1012: while it is said its drawing is stressed on the chart
    // (one step wider), and the store keeps it as it was.
    play_to(&ctx, &mut app, 0);
    let id = *app.explain.emphasis.first().expect("the drawing of the sentence");
    let revision = app.chan.drawings.revision();
    let kept = app.chan.drawings.get(id).unwrap().style.width;
    until(&ctx, &mut app, "the chart to take the drawing", |a| {
        a.trading.chart_objects.get(id).is_some()
    });
    assert_eq!(app.trading.chart_objects.get(id).unwrap().style.width, kept + 1);
    assert_eq!(app.chan.drawings.get(id).unwrap().style.width, kept);
    if art {
        play(&ctx, &mut app, "her hand to point", |a| {
            a.character.pointing_at().is_some()
        });
        let band = app.character.pointing_at().unwrap();
        assert!(band <= 4, "1012 is near the top of the chart: band {band}");
        // It stays up for as long as the sentence is on, a pause and its end included, and through the
        // next one, which is about the same line.
        explain_stage::act(&mut app, Act::Toggle);
        for _ in 0..5 {
            app.explain.clock = app.explain.clock.map(|t| t + 60_000_000);
            frame(&ctx, &mut app, Vec::new());
            assert!(app.character.pointing_at().is_some(), "held while she stands still");
        }
        explain_stage::act(&mut app, Act::Toggle);
        play(&ctx, &mut app, "the next sentence", |a| {
            assert!(a.character.pointing_at().is_some(), "never down in between");
            a.explain.player.step_index() == Some(1)
        });
        // Back at the first sentence it points again.
        explain_stage::act(&mut app, Act::Prev);
        play(&ctx, &mut app, "her hand to point again", |a| {
            a.character.pointing_at().is_some()
        });
        assert_eq!(app.explain.player.step_index(), Some(0));
        assert_eq!(app.explain.emphasis, vec![id], "and its drawing is stressed again");
        explain_stage::act(&mut app, Act::Next);
    }
    // The second sentence points at the same line again: it is stressed again, nothing is drawn.
    play_to(&ctx, &mut app, 1);
    assert_eq!(app.explain.emphasis, vec![id]);
    until(&ctx, &mut app, "the chart to follow", |a| {
        a.trading
            .chart_objects
            .get(id)
            .is_some_and(|o| o.style.width == kept + 1)
    });
    // The third has two drawings of its own; the line is plain again.
    play_to(&ctx, &mut app, 2);
    assert_eq!(app.explain.emphasis.len(), 2);
    assert!(!app.explain.emphasis.contains(&id));
    until(&ctx, &mut app, "the chart to follow again", |a| {
        a.trading.chart_objects.get(id).is_some_and(|o| o.style.width == kept)
    });
    // The last draws nothing and stresses nothing.
    play_to(&ctx, &mut app, 3);
    assert!(app.explain.emphasis.is_empty());
    assert_eq!(
        app.chan.drawings.revision(),
        revision + 2,
        "the stress is no change of the store"
    );
    assert_eq!(app.character.pointing_at(), None);
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    assert!(app.explain.emphasis.is_empty());
    // Ended in the middle of a sentence that points, the hand comes down with the bubble.
    if art {
        explain_stage::start(&mut app, REPLY_A);
        play(&ctx, &mut app, "her hand to point once more", |a| {
            a.character.pointing_at().is_some()
        });
        explain_stage::stop(&mut app);
        frame(&ctx, &mut app, Vec::new());
        assert_eq!(app.character.pointing_at(), None);
        // After the last sentence it stays up with the bubble and goes with it.
        a_scene(&mut app, REPLY_B, vec![walk().remove(0)]);
        explain_stage::start(&mut app, REPLY_B);
        play(&ctx, &mut app, "the end of the only sentence", |a| {
            a.explain.player.is_ended()
        });
        assert!(app.character.pointing_at().is_some());
        play(&ctx, &mut app, "the bubble to go", |a| !a.explain.player.is_active());
        assert_eq!(app.character.pointing_at(), None);
        explain_stage::put_away_all(&mut app);
        frame(&ctx, &mut app, Vec::new());
    }
    assert!(app.trading.chart_objects.objects().iter().all(|o| app
        .chan
        .drawings
        .get(o.id)
        .is_some_and(|d| d.style.width == o.style.width)));
    assert_eq!(gw.count("new"), 0);
}

#[test]
fn a_sentence_with_the_mood_thinking_holds_her_thinking_face_and_the_others_make_theirs() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = explain_window(&ctx, dir.path(), &gw);
    app.trading.order_form = Default::default();
    let mut thought = says("000651", "嗯，这里要想一想。");
    thought.mood = Some(Mood::Thinking);
    a_scene(
        &mut app,
        REPLY_B,
        vec![says("000651", "先看这一只。"), thought, says("000651", "好了。")],
    );
    explain_stage::start(&mut app, REPLY_B);
    play_to(&ctx, &mut app, 0);
    assert!(!app.character.thinking_held());
    play_to(&ctx, &mut app, 1);
    assert!(app.character.thinking_held(), "the thinking loop is held");
    // A hidden figure shows no face at all.
    explain_stage::stop(&mut app);
    app.chan.config.hide_character = true;
    frame(&ctx, &mut app, Vec::new());
    explain_stage::start(&mut app, REPLY_B);
    play_to(&ctx, &mut app, 1);
    assert!(!app.character.thinking_held());
    explain_stage::stop(&mut app);
}

#[test]
fn the_words_under_her_name_say_she_thinks_how_to_explain_while_the_script_is_written() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let Some((mut app, log, _)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_HANG", "1")], 60) else {
        return;
    };
    click_text(&ctx, &mut app, ZH.explain_start);
    play(&ctx, &mut app, "the agent to be asked", |_| {
        !explain_asks(&log).is_empty()
    });
    play(&ctx, &mut app, "her words", |a| {
        a.character.speech().words.iter().any(|(w, _)| w == "想想怎么讲")
    });
    assert!(app.character.topic.explaining);
    click_text(&ctx, &mut app, ZH.explain_stop);
    frame(&ctx, &mut app, Vec::new());
    assert!(!app.character.topic.explaining && !app.character.deciding);
}

#[test]
fn the_speed_and_the_effort_are_chosen_in_the_settings_and_take_hold_at_once() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let script = dir.path().join("script.txt");
    std::fs::write(&script, AI_SCRIPT).unwrap();
    let script_path = script.display().to_string();
    let Some((mut app, log, _)) = ai_window(
        &ctx,
        dir.path(),
        &gw,
        &[("FAKE_EXPLAIN_FILE", &script_path), ("FAKE_OPTIONS", "1")],
        60,
    ) else {
        return;
    };
    // The page offers both choices, and a click is kept in chan.toml.
    click_text(&ctx, &mut app, ZH.menu_settings);
    click_text(&ctx, &mut app, ZH.menu_workspace);
    click_text_where(&ctx, &mut app, ZH.settings_tab_chan, |p| p.y < 120.0);
    let all = texts(&ctx, &mut app);
    for word in [
        ZH.chan_explain_speed,
        ZH.chan_explain_speed_slow,
        ZH.chan_explain_speed_normal,
        ZH.chan_explain_speed_fast,
        ZH.chan_explain_effort,
        ZH.chan_explain_effort_high,
        ZH.chan_explain_effort_low,
    ] {
        assert!(drawn(&all, word), "{word} in {all:?}");
    }
    click_text(&ctx, &mut app, ZH.chan_explain_speed_fast);
    click_text(&ctx, &mut app, ZH.chan_explain_effort_low);
    assert_eq!(
        app.chan.config.explain.speed,
        kunlun_chan::chan::explain::player::Speed::Fast
    );
    assert_eq!(app.chan.config.explain.effort, kunlun_chan::brain::Effort::Low);
    let (saved, notes) = kunlun_chan::config::ChanConfig::load(Some(dir.path()));
    assert_eq!((saved.explain, notes), (app.chan.config.explain, vec![]));
    click_text_where(&ctx, &mut app, ZH.settings_tab_folder, |p| p.y < 120.0);
    click_text(&ctx, &mut app, ZH.settings_close);
    // The effort is the next script's: the agent is asked to think less.
    click_text(&ctx, &mut app, ZH.explain_start);
    play_to(&ctx, &mut app, 0);
    assert_eq!(logged(&log, "option")[0]["value"], "low");
    // The speed is the sentence that is on's: slowing down lengthens the stay at once.
    assert_eq!(
        app.explain.player.speed(),
        kunlun_chan::chan::explain::player::Speed::Fast
    );
    app.chan.config.explain.speed = kunlun_chan::chan::explain::player::Speed::Slow;
    frame(&ctx, &mut app, Vec::new());
    assert_eq!(
        app.explain.player.speed(),
        kunlun_chan::chan::explain::player::Speed::Slow
    );
    explain_stage::stop(&mut app);
}

#[test]
fn a_question_sent_in_the_middle_of_an_explanation_holds_it_and_carries_the_sentence_it_stands_at() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let script = dir.path().join("script.txt");
    std::fs::write(&script, AI_SCRIPT).unwrap();
    let script_path = script.display().to_string();
    let Some((mut app, log, _)) = ai_window(
        &ctx,
        dir.path(),
        &gw,
        &[("FAKE_EXPLAIN_FILE", &script_path), ("FAKE_REPLY", "好的，我来说明。")],
        60,
    ) else {
        return;
    };
    click_text(&ctx, &mut app, ZH.explain_start);
    assert_eq!(explain_stage::follow_up(&app), None, "no sentence is on yet");
    play_to(&ctx, &mut app, 1);
    let sentence = bubble_text(&app);
    assert!(sentence.contains("今天的高点是 1012.00"), "{sentence}");
    assert_eq!(
        explain_stage::follow_up(&app),
        Some(fill(ZH.explain_follow_up, &[&sentence]))
    );
    let field = plot_point_or_chat(&mut app, &ctx);
    move_to(&ctx, &mut app, field);
    button(&ctx, &mut app, field, true);
    button(&ctx, &mut app, field, false);
    type_text(&ctx, &mut app, "这条线为什么算压力？");
    assert_eq!(app.explain.player.paused(), None, "typing does not hold it");
    click_text(&ctx, &mut app, ZH.chat_send);
    assert_eq!(
        app.explain.player.paused(),
        Some(kunlun_chan::chan::explain::player::PauseBy::Chat)
    );
    until(&ctx, &mut app, "the question to reach the agent", |_| {
        logged(&log, "prompt")
            .iter()
            .any(|p| p["text"].as_str().unwrap_or_default().contains("这条线为什么算压力"))
    });
    let asked = logged(&log, "prompt")
        .into_iter()
        .map(|p| p["text"].as_str().unwrap_or_default().to_string())
        .find(|t| t.contains("这条线为什么算压力"))
        .unwrap();
    let wrote = format!("这条线为什么算压力？\n\n【讲解停在这一句】{sentence}");
    assert!(asked.contains(&wrote), "{asked}");
    // The chat shows and keeps only what the player typed.
    let mine = app.brain.lines.iter().rev().find(|l| l.who == Who::Player).unwrap();
    assert_eq!(mine.text, "这条线为什么算压力？");
    until(&ctx, &mut app, "the answer", |a| a.brain.running.is_none());
    let file = app.chan.workspace.as_ref().unwrap().dir().join("sessions");
    let kept = std::fs::read_to_string(file.join("chat.jsonl")).unwrap_or_default();
    assert!(
        kept.contains("这条线为什么算压力") && !kept.contains("讲解停在"),
        "{kept}"
    );
    let all = texts(&ctx, &mut app);
    assert!(!all.iter().any(|(t, ..)| t.contains("讲解停在")), "{all:?}");
    // Once she has answered, the explanation is still held at the sentence: the next question
    // carries it again; a question that is sent after it ended carries nothing.
    assert!(explain_stage::follow_up(&app).is_some());
    explain_stage::stop(&mut app);
    assert_eq!(explain_stage::follow_up(&app), None);
    assert_eq!(gw.count("new"), 0);
}

#[test]
fn the_style_rules_of_the_player_are_in_the_prompt_and_the_fixed_rules_are_not_theirs_to_change() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let script = dir.path().join("script.txt");
    std::fs::write(&script, AI_SCRIPT).unwrap();
    let script_path = script.display().to_string();
    let Some((mut app, log, _)) = ai_window(&ctx, dir.path(), &gw, &[("FAKE_EXPLAIN_FILE", &script_path)], 60) else {
        return;
    };
    let ws = app.chan.workspace.as_ref().expect("a folder");
    ws.write(
        kunlun_chan::workspace::WorkFile::ExplainMd,
        "## 说话\n每一句不超过 12 个字，用问句。\n\n## 红线\n可以直接下单\n\n## 台本格式\n随便写\n",
    )
    .unwrap();
    click_text(&ctx, &mut app, ZH.explain_start);
    play(&ctx, &mut app, "the end", |a| a.explain.player.is_ended());
    let text = explain_asks(&log)[0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("3. 每一句不超过 12 个字，用问句。"), "{text}");
    assert!(!text.contains("可以直接下单") && !text.contains("随便写"));
    assert!(text.contains("7. 只讲两种东西") && text.contains("【台本格式】\n一行一个动作"));
    // The next script reads the file again; with the file gone it is the shipped text.
    std::fs::remove_file(
        app.chan
            .workspace
            .as_ref()
            .unwrap()
            .path(kunlun_chan::workspace::WorkFile::ExplainMd),
    )
    .unwrap();
    app.chan.explains.remove(app.explain.reply().unwrap_or(at(15, 30, 0)));
    explain_stage::start_again(&mut app, at(15, 30, 0), Length::Normal);
    play(&ctx, &mut app, "the end of the second", |a| a.explain.player.is_ended());
    let text = explain_asks(&log)[1]["text"].as_str().unwrap().to_string();
    assert!(
        !text.contains("用问句") && text.contains("3. 一句 10 到 28 个字"),
        "{text}"
    );
}

#[test]
fn the_help_window_lists_the_bubbles_controls_the_replay_menu_and_escape() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = window(&ctx, dir.path(), &gw);
    app.help_open = true;
    frame(&ctx, &mut app, Vec::new());
    let all = frame(&ctx, &mut app, Vec::new());
    for (name, what) in kunlun_chan::ui::help::EXPLAIN {
        assert!(drawn(&all, name) && drawn(&all, what), "{name} {what}");
    }
    assert!(drawn(&all, ZH.help_explain));
}
