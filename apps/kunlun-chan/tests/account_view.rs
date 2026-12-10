//! The account as the window sees it, against an in-process gateway: who sent each order, what the
//! feed tells of the orders, the subscriptions the attention list may take, the bars of a long
//! list, the tabs and the files of the working folder. Time is passed to the state by the tests
//! where it matters, so none of them waits for a clock.

mod support;

use std::path::Path;
use std::time::Duration;

use kunlun_chan::app::ChanApp;
use kunlun_chan::chan::feed::{MAX_INFLIGHT, RESERVE};
use kunlun_chan::chan::messages::Speaker;
use kunlun_chan::chan::view::{AccountView, Origin, Restriction};
use kunlun_chan::chan::watchlist::AddedBy;
use kunlun_chan::i18n::ZH;
use kunlun_chan::ui::chat_panel;
use kunlun_client::{Market, NewOrderRequest, OrdStatus, Side};
use kunlun_common::wire::client::{Downstream, OrderStatus};
use kunlun_trading_app::i18n::texts;
use kunlun_trading_app::model::subscriptions::MARKET_SUB_LIMIT;
use kunlun_trading_app::model::timefmt::now_us;

use self::support::fake_gateway::{cash_of, order_snapshot, position, px, target, FakeGateway, ACCOUNT};
use self::support::{frame, login, until, window};

const OTHER_ACCOUNT: &str = "A0010000002";

/// A window logged in to `gw` whose day's orders are in.
fn logged_in(ctx: &egui::Context, dir: &Path, gw: &FakeGateway, account: &str) -> ChanApp {
    let mut app = window(ctx, dir, gw);
    login(&mut app, account);
    until(ctx, &mut app, "the orders of the day", |a| {
        a.chan.view.is_some() && a.chan.orders_ready()
    });
    app
}

/// What the state does in a frame, with the time given: the trading App takes its events, the
/// state takes the models, the feed starts what is due. A real moment is slept between steps so that
/// the threads and the gateway get their turn.
fn step(ctx: &egui::Context, app: &mut ChanApp, now: u64) {
    app.trading.pump(ctx);
    app.chan.observe(&app.trading, now);
    app.chan.feed(&app.trading, now);
    std::thread::sleep(Duration::from_millis(5));
}

/// The `client_ref` of the order of `symbol` this window sent and the gateway has not numbered.
fn client_ref_of(app: &ChanApp, symbol: &str) -> u32 {
    app.trading
        .orders
        .rows(true)
        .iter()
        .find(|o| o.symbol == symbol && o.client_ref.is_some())
        .and_then(|o| o.client_ref)
        .expect("the order was sent from this window")
}

fn said(app: &ChanApp, speaker: Speaker, needle: &str) -> bool {
    app.chan
        .messages
        .visible()
        .any(|m| m.speaker == speaker && m.text.contains(needle))
}

#[test]
fn a_chan_session_shows_orders_of_all_three_origins() {
    let gw = FakeGateway::start();
    gw.set(|s| {
        s.orders
            .push(order_snapshot(5, "600519", Side::Sell, "1688", 200, OrdStatus::New));
        s.cash = vec![cash_of("1000000")];
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    // What was there at the login is learned, not told.
    assert!(!app.chan.messages.visible().any(|m| m.text.contains("600519")));

    // The player sends one from the window's forms; the program's own order is recorded as hers.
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
    let day = kunlun_trading_app::model::positions::shanghai_day(now_us()).unwrap();
    app.chan.origins.record_sent(hers, Origin::Chan, day);
    until(&ctx, &mut app, "both orders numbered", |a| {
        a.chan.view.as_ref().is_some_and(|v| {
            v.orders
                .iter()
                .filter(|o| o.order_id.is_some() && o.client_ref.is_some())
                .count()
                == 2
        })
    });
    let view = app.chan.view.clone().unwrap();
    let origin = |symbol: &str| view.orders.iter().find(|o| o.symbol == symbol).map(|o| o.origin);
    assert_eq!(origin("600519"), Some(Origin::Other));
    assert_eq!(origin("000001"), Some(Origin::Player));
    assert_eq!(origin("300750"), Some(Origin::Chan));
    assert!(said(&app, Speaker::Player, "000001 100 股限价买入 @11.50"));
    assert!(said(&app, Speaker::Chan, "300750 100 股限价买入 @200.00"));

    // The marks are kept: a new window of the same folder and account finds them again.
    until(&ctx, &mut app, "the marks written", |a| {
        !a.chan.origins.is_dirty() && a.chan.workspace.is_some()
    });
    let ctx2 = egui::Context::default();
    let again = logged_in(&ctx2, dir.path(), &gw, ACCOUNT);
    let id_of = |symbol: &str| view.orders.iter().find(|o| o.symbol == symbol).and_then(|o| o.order_id);
    assert_eq!(again.chan.origins.origin_of(id_of("300750"), None), Origin::Chan);
    assert_eq!(again.chan.origins.origin_of(id_of("000001"), None), Origin::Player);
    assert_eq!(again.chan.origins.origin_of(Some(5), None), Origin::Other);
}

#[test]
fn account_view_lists_only_a_share_orders_and_holdings_and_flags_restricted_symbols() {
    let gw = FakeGateway::start();
    gw.set(|s| {
        // 300 shares of 600519 with 200 at the open, 50 of them sold today; a flat position; an FX one.
        let mut bought_today = position("600519", 300);
        bought_today.q_open = 200;
        let mut fx = position("EURUSD", 1000);
        (fx.market, fx.ccy) = (Market::Fx, kunlun_client::Ccy::USD);
        s.positions = vec![bought_today, position("000001", 100), position("600036", 0), fx];
        s.targets = vec![target("600519", 50)];
        s.cash = vec![cash_of("1000000")];
        let mut fx_order = order_snapshot(6, "EURUSD", Side::Buy, "1", 1000, OrdStatus::New);
        (fx_order.market, fx_order.price) = (Market::Fx, kunlun_client::Price::new(108_345, 5).unwrap());
        s.orders = vec![
            order_snapshot(5, "000300", Side::Sell, "10", 100, OrdStatus::New),
            fx_order,
        ];
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    // The equity is the cash and the A-shares at their latest prices.
    let worth = |v: &AccountView| {
        let mut sum = v.cash?;
        for h in &v.holdings {
            let price = h.last.or(h.prev_close)?;
            sum += kunlun_client::Amount::per_unit(&price).saturating_mul_qty(h.qty);
        }
        Some(sum)
    };
    until(&ctx, &mut app, "the positions, targets, orders, cash and prices", |a| {
        a.chan.view.as_ref().is_some_and(|v| {
            v.holdings.len() == 2
                && !v.restricted.is_empty()
                && v.orders.len() == 1
                && v.day_pnl.is_some()
                && worth(v).is_some()
                && v.equity == worth(v)
        })
    });
    let view = app.chan.view.clone().unwrap();
    let mut held: Vec<(&str, i64, i64)> = view
        .holdings
        .iter()
        .map(|h| (h.symbol.as_str(), h.qty, h.sellable_today))
        .collect();
    held.sort_unstable();
    // The shares bought today may not be sold: 200 at the open less the 50 sold.
    assert_eq!(held, [("000001", 100, 100), ("600519", 300, 150)]);
    assert!(view.holding("600519").unwrap().has_target && !view.holding("000001").unwrap().has_target);
    assert_eq!(view.restricted.len(), 1);
    assert_eq!(view.restricted.get("600519"), Some(&Restriction::Target));
    // Only the A-share order is listed; the FX position and order are told apart.
    assert_eq!(view.orders.len(), 1);
    assert_eq!(view.orders[0].symbol, "000300");
    assert!(view.has_fx);
    let cash: kunlun_client::Amount = "1000000".parse().unwrap();
    assert_eq!(view.cash, Some(cash));
    assert_eq!(view.equity, worth(&view));
    assert!(view.day_pnl.is_some());
}

#[test]
fn a_queued_order_is_shown_as_queued_and_then_as_released() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    // Another terminal leaves an order in the off-hours queue.
    gw.set(|s| {
        s.orders.push(order_snapshot(
            900,
            "600519",
            Side::Buy,
            "1688",
            300,
            OrdStatus::PendingNew,
        ));
    });
    gw.push(Downstream::OrderStatus(OrderStatus {
        full_account: ACCOUNT.parse().unwrap(),
        order_id: 900,
        client_order_id: "Nchan0000900".into(),
        client_ref: 0,
        ord_status: OrdStatus::PendingNew,
        reject_code: 0,
        ts_us: now_us(),
        text: "queued release_at=2030-01-02T09:29:00+08:00 day=20300102".into(),
    }));
    until(&ctx, &mut app, "the queued order", |a| {
        said(a, Speaker::System, "队列单：600519 买入 300 股，将于09:29送出")
    });
    let view = app.chan.view.clone().unwrap();
    let queued = view.orders.iter().find(|o| o.order_id == Some(900)).unwrap();
    assert!(queued.queued && queued.origin == Origin::Other && queued.release_at_us.is_some());
    assert!(said(
        &app,
        Speaker::Other,
        "600519 300 股限价买入 @1,688.00（其他终端）"
    ));
    // It is sent: the queue lets it go.
    gw.status(900, OrdStatus::New, "");
    until(&ctx, &mut app, "the release", |a| {
        said(a, Speaker::System, "队列单已送出：600519 买入 300 股")
    });
    let view = app.chan.view.clone().unwrap();
    assert!(!view.orders.iter().find(|o| o.order_id == Some(900)).unwrap().queued);
}

#[test]
fn fills_of_two_terminals_are_told_apart_by_origin() {
    let gw = FakeGateway::start();
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (ctx_a, ctx_b) = (egui::Context::default(), egui::Context::default());
    let mut a = logged_in(&ctx_a, dir_a.path(), &gw, ACCOUNT);
    let mut b = logged_in(&ctx_b, dir_b.path(), &gw, ACCOUNT);
    a.trading.send_order(NewOrderRequest::limit(
        Market::CnA,
        "000001",
        Side::Buy,
        px("11.50"),
        300,
    ));
    // The other terminal learns of it without the request's number: it is another terminal's.
    until(&ctx_a, &mut a, "the order on both terminals", |a| {
        frame(&ctx_b, &mut b, Vec::new());
        said(a, Speaker::Player, "000001 300 股限价买入 @11.50")
            && said(&b, Speaker::Other, "000001 300 股限价买入 @11.50（其他终端）")
    });
    let number = |a: &ChanApp| {
        a.chan
            .view
            .as_ref()
            .and_then(|v| v.orders.iter().find(|o| o.symbol == "000001").and_then(|o| o.order_id))
    };
    until(&ctx_a, &mut a, "the order's number", |a| number(a).is_some());
    let order_id = number(&a).unwrap();
    gw.fill(order_id, 100, "11.50");
    until(&ctx_a, &mut a, "the fill on both terminals", |a| {
        frame(&ctx_b, &mut b, Vec::new());
        said(a, Speaker::Fill, "成交 000001 买入 100 股 @11.50（你）")
            && said(&b, Speaker::Fill, "成交 000001 买入 100 股 @11.50（其他终端）")
    });
    // The rest fills at another price: the price told is that of the 200 shares alone.
    gw.fill(order_id, 200, "11.80");
    until(&ctx_a, &mut a, "the second fill", |a| {
        frame(&ctx_b, &mut b, Vec::new());
        said(a, Speaker::Fill, "成交 000001 买入 200 股 @11.80（你）")
    });
}

#[test]
fn the_feed_subscribes_within_the_budget_and_polls_the_rest() {
    let gw = FakeGateway::start();
    let held: Vec<String> = (0..5).map(|i| format!("60000{i}")).collect();
    gw.set(|s| {
        s.positions = held.iter().map(|h| position(h, 100)).collect();
        s.cash = vec![cash_of("1000000")];
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    until(&ctx, &mut app, "the positions", |a| {
        a.chan.view.as_ref().is_some_and(|v| v.holdings.len() == 5) && a.trading.subs.sent().len() == 5
    });
    let watched: Vec<String> = (0..30).map(|i| format!("{:06}", 300_000 + i)).collect();
    for symbol in &watched {
        app.chan.watchlist.add(symbol, AddedBy::Chan, 1, None).unwrap();
    }
    // 35 symbols read, one a second of the state's time.
    let mut now = now_us();
    let mut steps = 0;
    while !held
        .iter()
        .chain(&watched)
        .all(|s| app.chan.feed.bars_of(s).is_some_and(|c| !c.bars.is_empty()))
    {
        now += 1_000_000;
        step(&ctx, &mut app, now);
        steps += 1;
        assert!(steps < 400, "the bars of every symbol were not read");
    }
    let sent = app.trading.subs.sent().clone();
    assert_eq!(sent.len(), 5);
    assert_eq!(app.chan.mine.len(), MARKET_SUB_LIMIT - 5 - RESERVE);
    assert!(app.chan.mine.is_disjoint(&sent), "a symbol is held once for both");
    assert!(
        gw.max_active() <= MARKET_SUB_LIMIT - RESERVE,
        "the connection held {} symbols",
        gw.max_active()
    );
    // What got no place is read all the same, and the trading App's own subscriptions are as before.
    assert!(gw.count("bars ") >= 35);
    assert!(held.iter().all(|h| sent.contains(h)));
    assert!(app.chan.feed.staleness(now).is_some());
}

#[test]
fn the_feed_paces_polls_and_refreshes_the_stalest_first_when_there_are_many() {
    let gw = FakeGateway::start();
    let held = ["600000", "600001", "600002"];
    gw.set(|s| {
        s.positions = held.iter().map(|h| position(h, 100)).collect();
        s.cash = vec![cash_of("1000000")];
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    until(&ctx, &mut app, "the positions", |a| {
        a.chan.view.as_ref().is_some_and(|v| v.holdings.len() == 3)
    });
    for i in 0..120 {
        app.chan
            .watchlist
            .add(&format!("{:06}", 300_000 + i), AddedBy::Chan, 1, None)
            .unwrap();
    }
    let before = gw.count("bars ");
    let mut now = now_us();
    for _ in 0..30 {
        now += 1_000_000;
        step(&ctx, &mut app, now);
        assert!(app.chan.feed.running() <= MAX_INFLIGHT);
        // What runs is answered before the next second begins, however busy the machine is.
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while app.chan.feed.running() > 0 && std::time::Instant::now() < end {
            step(&ctx, &mut app, now);
        }
    }
    let started = gw.count("bars ") - before;
    assert!((10..=31).contains(&started), "{started} reads in 30 seconds");
    // The held symbols came first.
    let first: std::collections::BTreeSet<String> = gw
        .seen()
        .iter()
        .filter_map(|s| s.strip_prefix("bars ").map(str::to_string))
        .take(3)
        .collect();
    assert_eq!(first, held.iter().map(|s| s.to_string()).collect());
    // The list is longer than what was read: the oldest data is as old as the first read.
    assert!(app.chan.feed.len() == 123);
    assert!(app.chan.feed.staleness(now).is_some());
}

#[test]
fn the_watch_tab_click_moves_the_chart_symbol() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    app.chan.watchlist.add("600519", AddedBy::Player, 1, None).unwrap();
    app.chan.watchlist.add("300750", AddedBy::Chan, 2, None).unwrap();
    // Standing still and with every price in, so that the click lands where the text was read: the
    // strip scrolls, and a price that comes late moves what stands right of it.
    app.chan.config.marquee = false;
    until(&ctx, &mut app, "the two entries with their prices", |a| {
        let drawn = frame(&ctx, a, Vec::new());
        ["600519 ", "300750 "]
            .iter()
            .all(|code| drawn.iter().any(|(t, _, _)| t.starts_with(code) && t.contains('%')))
    });
    let tab = frame(&ctx, &mut app, Vec::new())
        .into_iter()
        .find(|(t, _, _)| t.starts_with("300750"))
        .unwrap();
    let at = tab.1 + tab.2 / 2.0;
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&ctx, &mut app, vec![egui::Event::PointerMoved(at)]);
    frame(&ctx, &mut app, vec![button(true)]);
    frame(&ctx, &mut app, vec![button(false)]);
    assert_eq!(app.trading.order_form.symbol, "300750");
    // The chart follows once the symbol has stayed for the debounce time; the trading App then holds
    // the symbol's subscription, which the program had until then, and does not drop it.
    until(&ctx, &mut app, "the chart", |a| a.trading.subs.is_sent("300750"));
    until(&ctx, &mut app, "the program's hold given up", |a| {
        !a.chan.mine.contains("300750")
    });
    assert!(!gw.seen().iter().any(|s| s.starts_with("unsub") && s.contains("300750")));
}

#[test]
fn the_chan_frame_with_a_session_draws_the_three_columns() {
    let gw = FakeGateway::start();
    gw.set(|s| s.positions = vec![position("600519", 200)]);
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    until(&ctx, &mut app, "the position in the watch strip", |a| {
        frame(&ctx, a, Vec::new())
            .iter()
            .any(|(t, _, _)| t.starts_with("600519"))
    });
    let drawn = frame(&ctx, &mut app, Vec::new());
    let has = |text: &str| drawn.iter().any(|(t, _, _)| t == text);
    let t = texts(kunlun_client::Lang::ZhCn);
    // The character at the left, the trading tabs with the messages first at the right, the chat
    // under the chart.
    assert!(has(ZH.app_title), "the name plate");
    let orders_title = t.tab_orders;
    let orders = drawn
        .iter()
        .find(|(s, _, _)| s.starts_with(orders_title))
        .expect("the tabs of the trading column");
    let messages = drawn
        .iter()
        .find(|(s, _, _)| s == ZH.tab_messages)
        .expect("the messages tab");
    assert!(messages.1.x < orders.1.x, "the messages tab comes first");
    assert!(app.trading.host_tab_selected(), "and is in view at start");
    assert!(has(ZH.chat_title), "the chat");
    assert!(has(ZH.watch_add), "the button of the watch strip");
    assert!(
        drawn.iter().any(|(t, _, _)| t.contains(ACCOUNT)),
        "the account in the top bar"
    );
    assert!(!has(ZH.logged_out));
    // The position that is not on the watch list is in the strip, without a code tag.
    assert!(drawn.iter().any(|(t, _, _)| t.starts_with("600519")));
    assert!(!has("持"));
}

#[test]
fn the_watch_list_follows_the_account_and_the_working_folder() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    app.chan.watchlist.add("600519", AddedBy::Player, 1, None).unwrap();
    until(&ctx, &mut app, "the list written", |a| !a.chan.watchlist.is_dirty());
    let mine = app.chan.workspace.as_ref().unwrap().dir().to_path_buf();
    assert!(mine.ends_with(Path::new("accounts").join(ACCOUNT).join("kunlun-chan")));
    assert!(mine.join("watchlist.json").is_file());

    // Another account has its own list in its own folder.
    app.trading.logout();
    frame(&ctx, &mut app, Vec::new());
    assert!(app.chan.workspace.is_none() && app.chan.view.is_none());
    login(&mut app, OTHER_ACCOUNT);
    until(&ctx, &mut app, "the other account", |a| a.chan.orders_ready());
    assert!(app.chan.watchlist.items().is_empty());
    assert!(app
        .chan
        .workspace
        .as_ref()
        .unwrap()
        .dir()
        .to_string_lossy()
        .contains(OTHER_ACCOUNT));

    // The first account's list is back at its next login.
    app.trading.logout();
    frame(&ctx, &mut app, Vec::new());
    login(&mut app, ACCOUNT);
    until(&ctx, &mut app, "the first account again", |a| a.chan.orders_ready());
    assert!(app.chan.watchlist.contains("600519"));

    // A new working folder is used from the next login; the old one is left as it was.
    let moved = tempfile::tempdir().unwrap();
    app.chan
        .set_workspace_root(&moved.path().display().to_string())
        .unwrap();
    assert!(Path::new(&mine).join("watchlist.json").is_file());
    app.trading.logout();
    frame(&ctx, &mut app, Vec::new());
    login(&mut app, ACCOUNT);
    until(&ctx, &mut app, "the moved folder", |a| a.chan.orders_ready());
    let now = app.chan.workspace.as_ref().unwrap().dir().to_path_buf();
    assert!(now.starts_with(moved.path()), "{now:?}");
    assert!(app.chan.watchlist.items().is_empty(), "the new folder starts empty");
    assert!(mine.join("watchlist.json").is_file());
    assert!(dir.path().join("config").join("chan.toml").is_file());
}

#[test]
fn the_chat_opens_at_its_default_height_and_keeps_it_from_frame_to_frame() {
    let gw = FakeGateway::start();
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = logged_in(&ctx, dir.path(), &gw, ACCOUNT);
    let top_of_chat = |shown: &[(String, egui::Pos2, egui::Vec2)]| {
        shown
            .iter()
            .filter(|(t, _, _)| t == ZH.chat_title)
            .map(|(_, p, _)| p.y)
            .next()
            .expect("the chat's title")
    };
    for _ in 0..3 {
        frame(&ctx, &mut app, Vec::new());
    }
    let first = top_of_chat(&frame(&ctx, &mut app, Vec::new()));
    for _ in 0..40 {
        frame(&ctx, &mut app, Vec::new());
    }
    let later = top_of_chat(&frame(&ctx, &mut app, Vec::new()));
    assert!((first - later).abs() < 0.5, "the chat moved from {first} to {later}");
    // In the window of the size it opens with, the chat is the height asked for and its title sits
    // at the top of it; the chart has what is left.
    let chat = egui::containers::panel::PanelState::load(&ctx, egui::Id::new("kc_chat"))
        .expect("the chat's panel")
        .rect;
    assert!(
        (chat.height() - chat_panel::HEIGHT).abs() < 0.5,
        "the chat is {} high",
        chat.height()
    );
    assert!(
        (chat.top()..chat.top() + 10.0).contains(&later),
        "the chat's title is at {later}, its panel at {}",
        chat.top()
    );
}
