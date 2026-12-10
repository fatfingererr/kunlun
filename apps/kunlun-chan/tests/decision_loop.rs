//! The decision loop against an in-process gateway and a model that is a script: what a decision
//! becomes at the gateway, the marks of the orders, the scope rules, the queue, the rejections, the
//! pause and the files that bring it all back after a restart. A holding is sold only by a decision
//! of hers: no price is watched to sell for her.
//!
//! Nothing here reaches a real account or a real model. The window is built from files in a
//! temporary folder, logs in to the gateway of the process, and the script stands in for the
//! model. The time of the loop is a weekday near the real date, passed in by the tests, so none of
//! them waits for a clock; the market data and the orders are the real ones.

mod support;

use std::path::Path;
use std::time::Duration;

use kunlun_chan::app::ChanApp;
use kunlun_chan::chan::clock::slot_time_us;
use kunlun_chan::chan::journal::date_of;
use kunlun_chan::chan::messages::Speaker;
use kunlun_chan::chan::trades::ExitKind;
use kunlun_chan::chan::turns::SharedMind;
use kunlun_chan::chan::view::Origin;
use kunlun_chan::chan::watchlist::AddedBy;
use kunlun_chan::i18n::ZH;
use kunlun_client::{Market, NewOrderRequest, OrdStatus, Side};
use kunlun_common::error::RejectCode;
use kunlun_common::wire::client::{Downstream, OrderStatus};
use kunlun_trading_app::model::positions::shanghai_day;
use kunlun_trading_app::model::timefmt::now_us;

use self::support::fake_gateway::{cash_of, position, px, target, FakeGateway, ACCOUNT};
use self::support::{login, until, window};

/// The nearest weekday on or before today in Shanghai, `YYYYMMDD`: a day the loop treats as a
/// trading day whatever day the test runs on.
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
    login(&mut app, ACCOUNT);
    until(ctx, &mut app, "the orders of the day", |a| {
        a.chan.view.is_some() && a.chan.orders_ready()
    });
    app
}

/// The script that stands in for the model, handed to the window.
fn script(app: &mut ChanApp) -> SharedMind {
    let mind = SharedMind::default();
    app.mind_override = Some(Box::new(mind.clone()));
    mind
}

/// One frame of the loop at the pretend time `fake`: the trading App takes its events, the state
/// takes the models at the real time, and the loop runs at the pretend one. The view is dressed as
/// the pretend day: a trading day, the quotes fresh.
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

/// Ticks until `done` holds, the pretend time standing still.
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

fn said(app: &ChanApp, speaker: Speaker, needle: &str) -> bool {
    app.chan
        .messages
        .visible()
        .any(|m| m.speaker == speaker && m.text.contains(needle))
}

fn said_any(app: &ChanApp, needle: &str) -> bool {
    app.chan.messages.visible().any(|m| m.text.contains(needle))
}

fn order_id_of(app: &ChanApp, symbol: &str) -> u64 {
    app.chan
        .view
        .as_ref()
        .and_then(|v| v.orders.iter().find(|o| o.symbol == symbol).and_then(|o| o.order_id))
        .expect("the order has a number")
}

/// Starts a round at `fake` and answers it with `block` and `say`; the loop reads the answer on the
/// next tick.
fn round(ctx: &egui::Context, app: &mut ChanApp, mind: &SharedMind, fake: u64, block: &str, say: &str) {
    until_tick(ctx, app, fake, "a round to start", |_| {
        mind.with(|m| !m.asked.is_empty())
    });
    mind.with(|m| m.reply(block, say));
    until_tick(ctx, app, fake + 1_000_000, "the answer to be read", |_| {
        mind.with(|m| m.replies.is_empty())
    });
}

#[test]
fn a_buy_decision_sends_one_order_and_records_chan_as_its_origin() {
    let gw = FakeGateway::start();
    gw.set(|s| s.cash = vec![cash_of("1000000")]);
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    app.chan.watchlist.add("600519", AddedBy::Chan, 1, None).unwrap();
    let mind = script(&mut app);
    round(
        &ctx,
        &mut app,
        &mind,
        at(9, 35, 5),
        "action: buy\nsymbol: 600519\nqty: 250\nprice: 1000.004\nstop: 985\ntarget: 1030\nrule: R2\nconfidence: 70",
        "放量站上价值区，买一点",
    );
    until_tick(&ctx, &mut app, at(9, 35, 20), "the order at the gateway", |_| {
        gw.count("new") == 1
    });
    let new = gw.seen().into_iter().find(|s| s.starts_with("new")).unwrap();
    assert!(new.starts_with("new 600519 Buy") && new.ends_with(" 200"), "{new}");
    // Marked as hers once the gateway numbered it.
    until_tick(&ctx, &mut app, at(9, 35, 21), "the mark", |a| {
        a.chan.view.as_ref().is_some_and(|v| {
            v.orders
                .iter()
                .any(|o| o.symbol == "600519" && o.origin == Origin::Chan)
        })
    });
    assert!(
        said(&app, Speaker::Chan, "【R2 价值区突破】买入 200 600519"),
        "the decision is told"
    );
    // The stop and the target she wrote are passed over: one order, a limit buy, and nothing else.
    assert!(!said_any(&app, "止损") && !said_any(&app, "985"), "no stop is told");
    for n in 0..5 {
        tick(&ctx, &mut app, at(9, 40 + n, 0));
    }
    assert_eq!((gw.count("new"), gw.count("new 600519 Buy")), (1, 1));
    assert_eq!(app.chan.trades.decisions().len(), 1);
}

#[test]
fn a_cancel_decision_cancels_a_player_order_and_explains_it() {
    let gw = FakeGateway::start();
    gw.set(|s| s.cash = vec![cash_of("1000000")]);
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    app.trading.send_order(NewOrderRequest::limit(
        Market::CnA,
        "000001",
        Side::Buy,
        px("11.50"),
        100,
    ));
    // Numbered, and known as the player's: the two may come in different answers.
    until(&ctx, &mut app, "the player's order", |a| {
        a.chan.view.as_ref().is_some_and(|v| {
            v.orders
                .iter()
                .any(|o| o.symbol == "000001" && o.order_id.is_some() && o.origin == Origin::Player)
        })
    });
    let id = order_id_of(&app, "000001");
    let mind = script(&mut app);
    round(
        &ctx,
        &mut app,
        &mind,
        at(9, 35, 5),
        &format!("action: cancel\norder_id: {id}"),
        "这张价格太低，成交不了，先撤掉",
    );
    until_tick(&ctx, &mut app, at(9, 35, 20), "the cancel", |_| gw.count("cancel") == 1);
    assert!(gw.seen().contains(&format!("cancel {id}")));
    assert!(
        said(&app, Speaker::Chan, "处理你的挂单"),
        "it is told as touching the player's order"
    );
    assert!(said(&app, Speaker::Chan, "这张价格太低"), "with the reason");
    // She may say a word about it to the player afterwards.
    until_tick(&ctx, &mut app, at(9, 35, 21), "the word to the player", |_| {
        mind.with(|m| m.told.iter().any(|t| t.contains("玩家的挂单")))
    });
}

#[test]
fn a_restricted_symbol_is_never_touched_by_any_action() {
    let gw = FakeGateway::start();
    gw.set(|s| {
        s.positions = vec![position("600519", 300)];
        s.targets = vec![target("600519", 0)];
        s.cash = vec![cash_of("1000000")];
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    until(&ctx, &mut app, "the restricted holding", |a| {
        a.chan
            .view
            .as_ref()
            .is_some_and(|v| v.restricted.contains_key("600519"))
    });
    app.chan.watchlist.add("600519", AddedBy::Chan, 1, None).unwrap();
    let mind = script(&mut app);
    // The pre-open round chains: one action after another, each one is refused; a stop is no
    // action at all, and ends the chain as a format error.
    until_tick(&ctx, &mut app, at(9, 20, 1), "the pre-open round", |_| {
        mind.with(|m| m.asked.len() == 1)
    });
    for block in [
        "action: buy\nsymbol: 600519\nqty: 100\nprice: 1000",
        "action: sell\nsymbol: 600519\nqty: 100\nprice: market",
        "action: set_stop\nsymbol: 600519\nstop: 900",
    ] {
        mind.with(|m| m.reply(block, ""));
        let asked = mind.with(|m| m.asked.len());
        until_tick(&ctx, &mut app, at(9, 20, 2), "the next sub-round", |a| {
            mind.with(|m| m.asked.len() > asked) || !a.chan.turns.is_active()
        });
    }
    assert!(!app.chan.turns.is_active());
    assert_eq!(gw.count("new"), 0);
    assert_eq!(gw.count("cancel"), 0);
    assert!(said_any(&app, ZH.skip_restricted));
    assert!(said_any(&app, ZH.exec_format_error));
}

#[test]
fn a_new_entry_outside_the_watchlist_is_skipped_but_watch_then_buy_works() {
    let gw = FakeGateway::start();
    gw.set(|s| s.cash = vec![cash_of("1000000")]);
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    let mind = script(&mut app);
    until_tick(&ctx, &mut app, at(9, 20, 1), "the pre-open round", |_| {
        mind.with(|m| m.asked.len() == 1)
    });
    for (n, block) in [
        "action: buy\nsymbol: 300750\nqty: 100\nprice: 200",
        "action: watch\nsymbol: 300750\nrule: 放量",
        "action: buy\nsymbol: 300750\nqty: 100\nprice: 200",
        "action: hold",
    ]
    .into_iter()
    .enumerate()
    {
        mind.with(|m| m.reply(block, ""));
        until_tick(&ctx, &mut app, at(9, 20, 2 + n as u64), "the sub-round", |a| {
            mind.with(|m| m.asked.len() == n + 2) || !a.chan.turns.is_active()
        });
    }
    assert!(said_any(&app, ZH.skip_not_watched), "the first buy is refused");
    assert!(app.chan.watchlist.contains("300750"));
    assert_eq!(app.chan.watchlist.get("300750").map(|w| w.by), Some(AddedBy::Chan));
    until_tick(&ctx, &mut app, at(9, 20, 9), "the second buy", |_| {
        gw.count("new 300750 Buy") == 1
    });
}

/// A window that holds 200 shares of 600519 bought by her at 1030, while the gateway quotes 1010.
fn holding_a_lot(ctx: &egui::Context, dir: &Path, gw: &FakeGateway) -> ChanApp {
    gw.set(|s| {
        s.positions = vec![position("600519", 200)];
        s.cash = vec![cash_of("1000000")];
    });
    let mut app = logged_in(ctx, dir, gw);
    until(ctx, &mut app, "the live quote of the holding", |a| {
        a.chan.view.as_ref().is_some_and(|v| v.quotes.contains_key("600519"))
    });
    app.chan.trades.on_buy_fill("600519", 200, px("1030"), None, 1, day());
    app
}

#[test]
fn only_her_sell_decision_sells_and_the_fill_closes_the_lot_with_a_loss_event() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = holding_a_lot(&ctx, dir.path(), &gw);
    let mind = script(&mut app);
    // Without a round nothing sells her holding, however far under her cost the price is.
    mind.with(|m| m.offline = true);
    for n in 0..5 {
        tick(&ctx, &mut app, at(9, 30 + n, 0));
    }
    assert_eq!(gw.count("new"), 0, "nothing sells for her");
    // The round of the open: she decides to sell.
    mind.with(|m| m.offline = false);
    round(
        &ctx,
        &mut app,
        &mind,
        at(9, 35, 5),
        "action: sell\nsymbol: 600519\nqty: 200\nprice: market\nrule: R4",
        "跌回价值区下方，认错卖出",
    );
    until_tick(&ctx, &mut app, at(9, 35, 7), "her sale", |_| {
        gw.count("new 600519 Sell") == 1
    });
    assert!(gw
        .seen()
        .iter()
        .any(|s| s.starts_with("new 600519 Sell") && s.ends_with(" 200")));
    let before = app.chan.params.loss_streak;
    until_tick(&ctx, &mut app, at(9, 35, 8), "the order's number", |a| {
        a.chan.view.as_ref().is_some_and(|v| {
            v.orders
                .iter()
                .any(|o| o.symbol == "600519" && o.origin == Origin::Chan && o.order_id.is_some())
        })
    });
    gw.fill(order_id_of(&app, "600519"), 200, "1010.00");
    until_tick(&ctx, &mut app, at(9, 35, 9), "the lot to close", |a| {
        a.chan.trades.lots().is_empty()
    });
    let closed = &app.chan.trades.closed()[0];
    assert_eq!(
        (closed.qty, closed.exit_kind, closed.by.as_str()),
        (200, ExitKind::Manual, "chan")
    );
    assert!(closed.pnl.starts_with('-'), "a loss: {}", closed.pnl);
    assert!(app.chan.params.loss_streak > before, "the loss moved her parameters");
    assert!(said(&app, Speaker::Chan, ZH.msg_lot_closed));
}

#[test]
fn an_after_hours_order_is_queued_and_shown_as_queued_then_released() {
    let gw = FakeGateway::start();
    gw.set(|s| {
        s.cash = vec![cash_of("1000000")];
        s.queue_new = true;
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    app.chan.watchlist.add("600519", AddedBy::Chan, 1, None).unwrap();
    let mind = script(&mut app);
    // The review round: she puts a limit order for the next day.
    round(
        &ctx,
        &mut app,
        &mind,
        at(15, 5, 1),
        "action: buy\nsymbol: 600519\nqty: 100\nprice: 990\nrule: R1\nconfidence: 60",
        "明天低开就接",
    );
    // The review chains: she has nothing more to do.
    mind.with(|m| m.reply("action: hold", ""));
    until_tick(&ctx, &mut app, at(15, 5, 4), "the end of the review", |a| {
        !a.chan.turns.is_active()
    });
    until_tick(&ctx, &mut app, at(15, 5, 5), "the order at the gateway", |_| {
        gw.count("new 600519 Buy") == 1
    });
    until_tick(&ctx, &mut app, at(15, 5, 6), "its number", |a| {
        a.chan
            .view
            .as_ref()
            .is_some_and(|v| v.orders.iter().any(|o| o.symbol == "600519" && o.order_id.is_some()))
    });
    let id = order_id_of(&app, "600519");
    // The queue took it: it waits for the next open.
    until_tick(&ctx, &mut app, at(15, 5, 7), "the queued notice", |a| {
        said(a, Speaker::System, "队列单：600519 买入 100 股")
    });
    let view = app.chan.view.clone().unwrap();
    let queued = view.orders.iter().find(|o| o.order_id == Some(id)).unwrap();
    assert!(queued.queued && queued.origin == Origin::Chan);
    // The queue lets it go.
    gw.status(id, OrdStatus::New, "");
    until_tick(&ctx, &mut app, at(15, 5, 8), "the release", |a| {
        said(a, Speaker::System, "队列单已送出：600519 买入 100 股")
    });
    // The journal of the day has the review, and the order is hers still.
    let journal = app
        .chan
        .workspace
        .as_ref()
        .map(|w| {
            w.dir()
                .join("journal")
                .join(format!("{}.md", date_of(day()).unwrap().format("%Y-%m-%d")))
        })
        .unwrap();
    let text = std::fs::read_to_string(journal).unwrap_or_default();
    assert!(text.contains("buy 600519") && text.contains("明天低开就接"), "{text}");
}

#[test]
fn a_server_reject_is_fed_back_into_the_next_prompt() {
    let gw = FakeGateway::start();
    gw.set(|s| s.cash = vec![cash_of("1000000")]);
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw);
    app.chan.watchlist.add("600519", AddedBy::Chan, 1, None).unwrap();
    let mind = script(&mut app);
    round(
        &ctx,
        &mut app,
        &mind,
        at(9, 35, 5),
        "action: buy\nsymbol: 600519\nqty: 100\nprice: 1000\nrule: R2",
        "试一手",
    );
    until_tick(&ctx, &mut app, at(9, 35, 10), "its number", |a| {
        a.chan
            .view
            .as_ref()
            .is_some_and(|v| v.orders.iter().any(|o| o.symbol == "600519" && o.order_id.is_some()))
    });
    let id = order_id_of(&app, "600519");
    gw.push(Downstream::OrderStatus(OrderStatus {
        full_account: ACCOUNT.parse().unwrap(),
        order_id: id,
        client_order_id: String::new(),
        client_ref: 0,
        ord_status: OrdStatus::Rejected,
        reject_code: RejectCode::RiskRejected.as_u16(),
        ts_us: now_us(),
        text: "资金不足".to_string(),
    }));
    until_tick(&ctx, &mut app, at(9, 35, 11), "the rejection", |a| {
        said_any(a, "资金不足")
    });
    // Her parameters felt it, and she may say a word.
    until_tick(&ctx, &mut app, at(9, 35, 12), "her word", |_| {
        mind.with(|m| m.told.iter().any(|t| t.contains("拒绝")))
    });
    // The rejection asks for a round, whose prompt carries the reason.
    until_tick(
        &ctx,
        &mut app,
        at(9, 36, 30),
        "the round the rejection asked for",
        |_| mind.with(|m| m.asked.len() == 2),
    );
    let prompt = mind.with(|m| m.asked[1].2.clone());
    assert!(
        prompt.contains("【最近事件】") && prompt.contains("资金不足"),
        "{prompt}"
    );
}

#[test]
fn pausing_stops_turns_and_sends_nothing() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = holding_a_lot(&ctx, dir.path(), &gw);
    let mind = script(&mut app);
    app.chan.toggle_pause(at(9, 59, 0));
    assert!(said(&app, Speaker::System, ZH.msg_paused));
    // Neither the open check nor a routine round starts, and nothing is sent.
    for n in 0..6 {
        tick(&ctx, &mut app, at(9, 35, n));
    }
    assert!(mind.with(|m| m.asked.is_empty()), "no round while she is paused");
    assert_eq!((gw.count("new"), gw.count("cancel")), (0, 0));
    // Resumed, the rounds go on.
    app.chan.toggle_pause(at(9, 35, 6));
    assert!(said(&app, Speaker::System, ZH.msg_resumed));
    until_tick(&ctx, &mut app, at(9, 35, 7), "a round", |_| {
        mind.with(|m| !m.asked.is_empty())
    });
}

#[test]
fn restarting_keeps_the_origins_lots_and_watch_list_and_leaves_an_old_stops_file_alone() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = holding_a_lot(&ctx, dir.path(), &gw);
    app.chan
        .watchlist
        .add("600519", AddedBy::Chan, 1, Some("放量".to_string()))
        .unwrap();
    // A stops.json with a stop far above the market sits in the working folder.
    let stops_file = app.chan.workspace.as_ref().unwrap().dir().join("stops.json");
    let old =
        "{ \"version\": 1, \"stops\": { \"600519\": { \"stop\": \"2000\", \"set_by\": \"chan\", \"set_us\": 1 } } }\n";
    std::fs::write(&stops_file, old).unwrap();
    let mind = script(&mut app);
    // She sells part of it, at a limit above the market.
    round(
        &ctx,
        &mut app,
        &mind,
        at(9, 35, 5),
        "action: sell\nsymbol: 600519\nqty: 100\nprice: 1050\nrule: R4",
        "冲高先卖一半",
    );
    until_tick(&ctx, &mut app, at(9, 35, 7), "her sale", |_| {
        gw.count("new 600519 Sell") == 1
    });
    until_tick(&ctx, &mut app, at(9, 35, 8), "its number", |a| {
        a.chan.view.as_ref().is_some_and(|v| {
            v.orders
                .iter()
                .any(|o| o.symbol == "600519" && o.origin == Origin::Chan && o.order_id.is_some())
        })
    });
    let id = order_id_of(&app, "600519");
    // The files are written, then the window is gone.
    until(&ctx, &mut app, "the files written", |a| {
        !a.chan.trades.is_dirty() && !a.chan.origins.is_dirty() && !a.chan.watchlist.is_dirty()
    });
    drop(app);
    let ctx2 = egui::Context::default();
    let mut again = logged_in(&ctx2, dir.path(), &gw);
    assert_eq!(again.chan.trades.lots_remaining("600519"), 200);
    assert_eq!(again.chan.trades.decisions().len(), 1, "her sale is on record");
    assert_eq!(again.chan.origins.origin_of(Some(id), None), Origin::Chan);
    assert!(again.chan.watchlist.contains("600519"));
    assert!(!again.chan.pause.paused, "a restart does not begin paused");
    // The old stops file is neither read nor written: it is as it was, and nothing sells at its
    // price, far above the market.
    let mind = script(&mut again);
    mind.with(|m| m.offline = true);
    for n in 0..5 {
        tick(&ctx2, &mut again, at(10, n, 0));
    }
    assert_eq!(gw.count("new 600519 Sell"), 1);
    assert_eq!(std::fs::read_to_string(&stops_file).unwrap(), old);
}

#[test]
fn the_space_bar_pauses_and_resumes_her_and_closing_warns_only_while_she_has_an_open_order() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = holding_a_lot(&ctx, dir.path(), &gw);
    let key = |pressed: bool| egui::Event::Key {
        key: egui::Key::Space,
        physical_key: Some(egui::Key::Space),
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    assert!(!app.chan.pause.paused);
    support::frame(&ctx, &mut app, vec![key(true), key(false)]);
    assert!(app.chan.pause.paused, "the space bar pauses her");
    support::frame(&ctx, &mut app, vec![key(true), key(false)]);
    assert!(!app.chan.pause.paused, "and resumes her");
    // So does the button left of her name under the figure, and the space bar still works after it.
    let all = support::frame(&ctx, &mut app, Vec::new());
    let (_, name, size) = all
        .iter()
        .find(|(t, p, _)| *t == kunlun_chan::i18n::name() && p.x < kunlun_chan::layout::LEFT_WIDTH && p.y > 60.0)
        .expect("her name plate");
    let at = egui::pos2(name.x - 18.0, name.y + size.y / 2.0);
    let click = |pressed: bool| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for paused in [true, false, true] {
        support::frame(&ctx, &mut app, vec![egui::Event::PointerMoved(at)]);
        support::frame(&ctx, &mut app, vec![click(true)]);
        support::frame(&ctx, &mut app, vec![click(false)]);
        assert_eq!(app.chan.pause.paused, paused, "a click switches");
    }
    support::frame(&ctx, &mut app, vec![key(true), key(false)]);
    assert!(!app.chan.pause.paused);
    // A holding of hers alone is nothing to warn about.
    assert!(!app.needs_close_warning());
    // An open order of hers is: closing leaves it unattended.
    app.trading.send_order(NewOrderRequest::limit(
        Market::CnA,
        "600519",
        Side::Sell,
        px("1100"),
        100,
    ));
    let hers = app
        .trading
        .orders
        .rows(true)
        .iter()
        .find(|o| o.symbol == "600519" && o.client_ref.is_some())
        .and_then(|o| o.client_ref)
        .expect("the order was sent from this window");
    app.chan.origins.record_sent(hers, Origin::Chan, day());
    until(&ctx, &mut app, "her order numbered", |a| {
        a.chan.view.as_ref().is_some_and(|v| {
            v.orders
                .iter()
                .any(|o| o.origin == Origin::Chan && o.is_open() && o.order_id.is_some())
        })
    });
    assert!(app.needs_close_warning());
    // Once it is filled, there is nothing to warn about again.
    gw.fill(order_id_of(&app, "600519"), 100, "1100.00");
    until(&ctx, &mut app, "her order done", |a| !a.needs_close_warning());
}
