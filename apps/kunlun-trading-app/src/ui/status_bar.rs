//! Status bar: the clock (`YYYY/MM/DD (weekday) HH:MM:SS` at UTC+8, redrawn every second),
//! connection state with the logout button next to it, while not logged in (logged out, logging in,
//! reconnecting) `系统维护中` after it as long as a maintenance notice is in effect
//! ([`maintenance_badge`]; hovering it shows the notice and when it is expected to end), account,
//! the instrument master held ([`instrument_line`]), and on the right
//! the connection light and the heartbeat round trip (`12.3 ms`, [`link_light`]), the screenshot
//! menu with the note on the last screenshot ([`super::screenshot`]), and last the settings menu.
//! The settings menu holds the language submenu, which lists every language by its own name
//! with the current one selected, and "About…", which opens the About window. When a newer version
//! is known to be available, the settings button and the About item carry a small dot.
//!
//! The light shows while a session exists: green while the last heartbeat round trip is under
//! 100 ms, yellow under 300 ms, red from 300 ms on and while not logged in (reconnecting, closed),
//! grey until a round trip is measured. The round trip is written only while logged in. Hovering
//! either says how the connection stands, the server address (`服务器：{addr}`, read only, from the
//! connection settings), the round trip, and what the colours mean. The client measures the round trip at
//! each heartbeat, sent after 15 s without traffic, so the light changes at most that often; a
//! connection that answers nothing for 30 s is reconnected, which turns it red.
//!
//! The instrument master's part says how many instruments are held and how the master stands,
//! without its day: `5223 个商品 (最新)` for the server's master of today (or the newest one on a
//! day without trading), `5223 个商品 (更新中)` in grey while only the codes and names kept on this
//! computer are held, until the server's is read; in the warning colour with why when the server's
//! is not today's on a trading day (`5223 个商品 (今日未更新)`, `(今日更新失败)`). `商品档读取中…`
//! while the first reading runs, `商品档尚未就绪` or `商品档读取失败` without one, `服务器未提供商品档`
//! (grey) from a server without it. Hovering it shows the trading day, the version's phase, rows and
//! publication time (for the one kept here, when it was saved and what it lacks), how today stands,
//! why the last reading failed; a click reads it again.

use std::time::Duration;

use egui::{Align, Color32, Layout, Response, RichText, Sense, Ui};
use kunlun_client::i18n::{describe_instruments_outcome, describe_instruments_result};
use kunlun_client::{ConnState, Describe, InstrumentsResult, Lang, TodayStatus};

use super::announce_banner::until;
use super::error_summary;
use crate::app::{Conn, TradingApp};
use crate::i18n::{weekdays, Texts, LANGUAGES};
use crate::model::announcements::{ms_of, Announcements};
use crate::model::instruments::{month_day, Failure, InstrumentBook};
use crate::model::timefmt::{clock, date_minute, now_us};
use crate::theme;

/// What the status bar says about the instrument master.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstrumentLine {
    pub text: String,
    /// `None` for the normal text colour
    pub color: Option<Color32>,
    pub hover: String,
}

/// Why the last reading of the instrument master failed, as the status bar's hover says it.
pub(crate) fn failure_text(lang: Lang, f: &Failure) -> String {
    match f {
        Failure::Answer { result, reject_code } => {
            describe_instruments_outcome(*result, *reject_code, lang).to_string()
        }
        Failure::Partial => describe_instruments_result(InstrumentsResult::Unavailable.as_u8(), lang).to_string(),
        Failure::Error(e) => error_summary(lang, e),
    }
}

/// The status bar's part about the instrument master `book` on `today` (`YYYYMMDD`, Shanghai), times
/// in `tz`; `running` while a reading runs. `None` before anything was asked.
pub(crate) fn instrument_line(
    t: &Texts,
    lang: Lang,
    book: &InstrumentBook,
    running: bool,
    today: u32,
    tz: &str,
) -> Option<InstrumentLine> {
    let mut hover = Vec::new();
    if book.not_served() {
        let text = describe_instruments_outcome(
            InstrumentsResult::Unavailable.as_u8(),
            kunlun_client::RejectCode::UnsupportedMessage.as_u16(),
            lang,
        );
        return Some(InstrumentLine {
            text: text.to_string(),
            color: Some(theme::HINT),
            hover: t.inst_reload_hint.to_string(),
        });
    }
    let status = book.today_status(today);
    // How many, and how the master held stands: `5223 个商品 (最新)`.
    let count = |n: usize, state: &str| t.inst_status.replace("{n}", &n.to_string()).replace("{state}", state);
    let (text, color) = match book.set() {
        Some(set) if book.saved_us().is_some() => {
            // The codes and names kept on this computer, until the server's master is read.
            hover.push(t.inst_trading_day.replace("{day}", &month_day(set.trading_day)));
            hover.push(
                t.inst_saved_hint
                    .replace("{time}", &date_minute(book.saved_us().unwrap_or_default(), tz)),
            );
            hover.push(t.inst_rows.replace("{n}", &set.len().to_string()));
            (count(set.len(), t.inst_updating), Some(theme::HINT))
        }
        Some(set) => {
            hover.push(t.inst_trading_day.replace("{day}", &month_day(set.trading_day)));
            if let Some(phase) = set.phase {
                hover.push(phase.describe(lang).to_string());
            }
            hover.push(t.inst_rows.replace("{n}", &set.len().to_string()));
            if set.published_us > 0 {
                hover.push(
                    t.inst_published
                        .replace("{time}", &date_minute(set.published_us.unsigned_abs(), tz)),
                );
            }
            if book.prices_current(today) {
                (count(set.len(), t.inst_latest), None)
            } else {
                (
                    count(set.len(), status.unwrap_or(TodayStatus::NotStarted).describe(lang)),
                    Some(theme::WARN),
                )
            }
        }
        None if running => (t.inst_status_loading.to_string(), Some(theme::HINT)),
        None if book.failure().is_some() => (t.inst_status_failed.to_string(), Some(theme::WARN)),
        None if book.latest().is_some() => (
            describe_instruments_result(InstrumentsResult::NotFound.as_u8(), lang).to_string(),
            Some(theme::PENDING),
        ),
        None => return None,
    };
    if let Some(s) = status {
        hover.push(s.describe(lang).to_string());
    }
    if let Some(f) = book.failure() {
        hover.push(t.inst_last_error.replace("{reason}", &failure_text(lang, f)));
    }
    hover.push(t.inst_reload_hint.to_string());
    Some(InstrumentLine {
        text,
        color,
        hover: hover.join("\n"),
    })
}

/// What the status bar says about maintenance at `now_us`, times in `tz`: `系统维护中` and, for its
/// hover, the maintenance notice in effect with when it is expected to end; `None` while logged in
/// or without a notice in effect.
pub(crate) fn maintenance_badge(
    t: &Texts,
    lang: Lang,
    tz: &str,
    logged_in: bool,
    ann: &Announcements,
    now_us: u64,
) -> Option<(String, String)> {
    if logged_in {
        return None;
    }
    let a = ann.maintenance(ms_of(now_us))?;
    let mut hover = vec![a.text(lang).to_string()];
    hover.extend(until(t, tz, a, now_us));
    Some((t.announce_maintenance.to_string(), hover.join("\n")))
}

/// Draws the status bar's word on maintenance, if any.
fn maintenance(ui: &mut Ui, badge: Option<&(String, String)>) {
    if let Some((text, hover)) = badge {
        ui.label(RichText::new(text).strong().color(theme::WARN))
            .on_hover_text(hover);
    }
}

/// Round trips of this many milliseconds and more light the connection yellow.
pub(crate) const SLOW_MS: u128 = 100;
/// Round trips of this many milliseconds and more light it red.
pub(crate) const POOR_MS: u128 = 300;
/// Radius of the connection light.
pub(crate) const LIGHT_RADIUS: f32 = 4.5;

/// The connection light before the round trip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkLight {
    pub color: Color32,
    /// The round trip as written, `35.4 ms`; `None` while not logged in or not measured yet
    pub rtt: Option<String>,
    /// How the connection stands, the server, the round trip and what the colours mean
    pub hover: String,
}

/// The light of a session in `state` whose last heartbeat round trip took `rtt`, to the server
/// `addr`. The colour follows the round trip as written, to a tenth of a millisecond.
pub(crate) fn link_light(t: &Texts, lang: Lang, state: ConnState, rtt: Option<Duration>, addr: &str) -> LinkLight {
    let tenths = rtt
        .filter(|_| state == ConnState::LoggedIn)
        .map(|r| (r.as_micros() + 50) / 100);
    let (color, how) = match (state, tenths) {
        (ConnState::LoggedIn, Some(d)) if d < SLOW_MS * 10 => (theme::OK, t.link_good.to_string()),
        (ConnState::LoggedIn, Some(d)) if d < POOR_MS * 10 => (theme::PENDING, t.link_slow.to_string()),
        (ConnState::LoggedIn, Some(_)) => (theme::WARN, t.link_poor.to_string()),
        (ConnState::LoggedIn, None) => (theme::HINT, t.link_unmeasured.to_string()),
        (other, _) => (theme::WARN, other.describe(lang).to_string()),
    };
    let rtt = tenths.map(|d| format!("{}.{} ms", d / 10, d % 10));
    let mut hover = vec![how, t.status_server.replace("{addr}", addr)];
    if let Some(r) = &rtt {
        hover.push(t.link_rtt.replace("{rtt}", r));
    }
    hover.push(t.link_legend.to_string());
    LinkLight {
        color,
        rtt,
        hover: hover.join("\n"),
    }
}

/// What was picked in the settings menu this frame.
#[derive(Default)]
struct MenuPick {
    /// A language
    lang: Option<Lang>,
    /// "About…"
    about: bool,
}

/// Draws the status bar.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let lang = app.lang;
    let mut logout = false;
    let mut reload = false;
    let mut pick = MenuPick::default();
    let mut shot = None;
    ui.horizontal(|ui| {
        let now = now_us();
        ui.monospace(clock(now, weekdays(lang)));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_micros(1_000_000 - now % 1_000_000));
        ui.separator();
        let logged_in = app.session().is_some_and(|s| s.state() == ConnState::LoggedIn);
        let badge = maintenance_badge(t, lang, &app.cfg.tz, logged_in, &app.announcements, now);
        match &app.conn {
            Conn::Idle => {
                ui.label(RichText::new(t.status_logged_out).color(theme::HINT));
                maintenance(ui, badge.as_ref());
            }
            Conn::Connecting(_) => {
                ui.spinner();
                ui.label(RichText::new(t.status_logging_in).color(theme::PENDING));
                maintenance(ui, badge.as_ref());
            }
            Conn::Active(s) => {
                let state = s.state();
                let color = match state {
                    ConnState::LoggedIn => theme::OK,
                    ConnState::Connecting | ConnState::Reconnecting => theme::PENDING,
                    ConnState::Closed => theme::WARN,
                };
                ui.label(RichText::new(state.describe(lang)).color(color));
                maintenance(ui, badge.as_ref());
                if ui.button(t.logout).clicked() {
                    logout = true;
                }
                ui.separator();
                ui.label(format!(
                    "{}: {}",
                    t.status_account,
                    s.account().map(|a| a.to_string()).unwrap_or_default()
                ));
                let today = kunlun_client::shanghai_day_number(i64::try_from(now).unwrap_or(i64::MAX));
                let running = app.instrument_schedule.running();
                if let Some(line) = instrument_line(t, lang, &app.instruments, running, today, &app.cfg.tz) {
                    ui.separator();
                    let mut text = RichText::new(line.text);
                    if let Some(c) = line.color {
                        text = text.color(c);
                    }
                    let shown = ui
                        .add(egui::Label::new(text).sense(Sense::click()))
                        .on_hover_text(line.hover);
                    if shown.clicked() && !running {
                        reload = true;
                    }
                }
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            settings_menu(ui, t, lang, app.update_available, &mut pick);
            shot = super::screenshot::menu(ui, t, &app.screenshots);
            if let Some(s) = app.session() {
                let light = link_light(t, lang, s.state(), s.last_rtt(), &s.addr);
                // Right to left: the round trip, then the light before it.
                if let Some(rtt) = &light.rtt {
                    ui.monospace(rtt).on_hover_text(light.hover.as_str());
                }
                let (rect, dot) = ui.allocate_exact_size(egui::Vec2::splat(2.0 * LIGHT_RADIUS), Sense::hover());
                ui.painter().circle_filled(rect.center(), LIGHT_RADIUS, light.color);
                dot.on_hover_text(light.hover);
            }
        });
    });
    if let Some(l) = pick.lang {
        app.set_lang(l);
    }
    if pick.about {
        app.about_open = true;
    }
    if reload {
        app.reload_instruments();
    }
    if let Some(picked) = shot {
        super::screenshot::act(app, picked, ui.ctx());
    }
    if logout {
        app.logout();
    }
}

/// The settings button and its menu: "Language" ("语言选择") opening a submenu with a radio item per
/// language (the current one selected), a separator, then "About…". `dot` marks the button and the
/// About item. The language item has no arrow: egui's `⏵` is in neither embedded font.
fn settings_menu(ui: &mut Ui, t: &Texts, current: Lang, dot: bool, pick: &mut MenuPick) {
    let menu = ui.menu_button(t.settings, |ui| {
        egui::containers::menu::SubMenuButton::from_button(egui::Button::new(t.language)).ui(ui, |ui| {
            for (lang, name) in LANGUAGES {
                if ui.radio(lang == current, name).clicked() {
                    pick.lang = Some(lang);
                    ui.close();
                }
            }
        });
        ui.separator();
        let about = ui.button(t.about);
        if dot {
            mark(ui, &about);
        }
        if about.clicked() {
            pick.about = true;
            ui.close();
        }
    });
    if dot {
        mark(ui, &menu.response);
    }
}

/// A small dot at the top-right corner of `response`'s widget.
fn mark(ui: &Ui, response: &Response) {
    let corner = response.rect.right_top() + egui::vec2(-3.0, 3.0);
    ui.painter().circle_filled(corner, 3.0, theme::WARN);
}

#[cfg(test)]
mod tests {
    use kunlun_client::{ClientError, DayStatus, InstrumentsPage, RejectCode};

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::instruments::tests::{book, head, items, DAY};
    use crate::model::instruments::InstrumentFetch;

    const TZ: &str = "Asia/Shanghai";

    fn line(book: &InstrumentBook, running: bool) -> Option<(String, Option<Color32>)> {
        instrument_line(&ZH_CN, Lang::ZhCn, book, running, DAY, TZ).map(|l| (l.text, l.color))
    }

    #[test]
    fn the_status_bar_names_the_master_held_and_whether_it_is_today_s() {
        assert_eq!(line(&InstrumentBook::default(), false), None, "nothing asked yet");
        assert_eq!(
            line(&InstrumentBook::default(), true),
            Some(("商品档读取中…".to_string(), Some(theme::HINT)))
        );
        // Today's: how many instruments and the day, not the revision; the hover names the phase,
        // rows, publication and today.
        let today = book(DAY, 2, (DAY, DayStatus::Ready), items());
        let shown = instrument_line(&ZH_CN, Lang::ZhCn, &today, false, DAY, TZ).unwrap();
        assert_eq!((shown.text.as_str(), shown.color), ("8 个商品 (最新)", None));
        assert_eq!(
            shown.hover,
            "交易日 11/12\n确认版\n8 个商品\n2026/11/12 08:01 发布\n今日已更新\n点击重新读取商品档"
        );
        assert_eq!(
            instrument_line(&EN, Lang::En, &today, false, DAY, TZ).unwrap().text,
            "8 instruments (latest)"
        );
        let mut fewer = items();
        fewer.truncate(3);
        assert_eq!(
            line(&book(DAY, 1, (DAY, DayStatus::Ready), fewer), false),
            Some(("3 个商品 (最新)".to_string(), None))
        );
        // Yesterday's while today's is fetched, or after today's fetch gave up: why, as a warning.
        let pending = book(20_261_111, 1, (DAY, DayStatus::Pending), items());
        assert_eq!(
            line(&pending, false),
            Some(("8 个商品 (今日未更新)".to_string(), Some(theme::WARN)))
        );
        let failed = book(20_261_111, 1, (DAY, DayStatus::Failed), items());
        assert_eq!(
            line(&failed, false),
            Some(("8 个商品 (今日更新失败)".to_string(), Some(theme::WARN)))
        );
        // Not a trading day: the newest ready day is valid.
        let holiday = book(20_261_111, 1, (DAY, DayStatus::NonTrading), items());
        assert_eq!(line(&holiday, false), Some(("8 个商品 (最新)".to_string(), None)));
        // After midnight the master held is the previous day's.
        assert_eq!(
            instrument_line(&ZH_CN, Lang::ZhCn, &today, false, DAY + 1, TZ)
                .unwrap()
                .text,
            "8 个商品 (今日未更新)"
        );
    }

    #[test]
    fn the_status_bar_says_the_master_is_the_one_kept_on_this_computer() {
        use crate::model::instruments::tests::at;
        use kunlun_client::{InstrumentSet, Market};

        let mut b = InstrumentBook::from_saved(
            InstrumentSet::from_items(Market::CnA, 20_261_111, 1, items()),
            at(0, 8, 5),
        );
        // Also while the server's is read: grey, the day it is of, and on hover what it lacks.
        let shown = instrument_line(&ZH_CN, Lang::ZhCn, &b, true, DAY, TZ).unwrap();
        assert_eq!(
            (shown.text.as_str(), shown.color),
            ("8 个商品 (更新中)", Some(theme::HINT))
        );
        assert_eq!(
            shown.hover,
            "交易日 11/11\n本机于 2026/11/12 08:05 保存的商品档：只有代码、名称、板块与交易单位，读到服务器的商品档即取代；在此之前没有昨收、涨跌停、停牌与风险警示
8 个商品
点击重新读取商品档"
        );
        assert_eq!(
            instrument_line(&EN, Lang::En, &b, false, DAY, TZ).unwrap().text,
            "8 instruments (updating)"
        );
        // A reading that failed keeps it and says why.
        b.apply(Err(ClientError::Closed), DAY);
        let shown = instrument_line(&ZH_CN, Lang::ZhCn, &b, false, DAY, TZ).unwrap();
        assert_eq!(shown.text, "8 个商品 (更新中)");
        assert!(
            shown.hover.contains(
                "
上次读取："
            ),
            "{}",
            shown.hover
        );
    }

    #[test]
    fn the_status_bar_says_why_no_master_is_held() {
        // A server without it.
        let mut b = InstrumentBook::default();
        let rejected = InstrumentsPage {
            result: 1,
            reject_code: RejectCode::UnsupportedMessage.as_u16(),
            ..head(0, 0, (0, DayStatus::Pending))
        };
        b.apply(
            Ok(InstrumentFetch {
                head: rejected,
                set: None,
            }),
            DAY,
        );
        assert_eq!(
            line(&b, false),
            Some(("服务器未提供商品档".to_string(), Some(theme::HINT)))
        );
        // No ready day yet.
        let mut b = InstrumentBook::default();
        b.apply(
            Ok(InstrumentFetch {
                head: head(0, 0, (DAY, DayStatus::Pending)),
                set: None,
            }),
            DAY,
        );
        assert_eq!(
            line(&b, false),
            Some(("商品档尚未就绪".to_string(), Some(theme::PENDING)))
        );
        // A reading that failed names why on hover; one held stays shown.
        let mut b = InstrumentBook::default();
        b.apply(Err(ClientError::Timeout("instruments response")), DAY);
        let shown = instrument_line(&ZH_CN, Lang::ZhCn, &b, false, DAY, TZ).unwrap();
        assert_eq!(
            (shown.text.as_str(), shown.color),
            ("商品档读取失败", Some(theme::WARN))
        );
        assert!(
            shown.hover.starts_with("上次读取：") && shown.hover.ends_with("点击重新读取商品档"),
            "{}",
            shown.hover
        );
        let mut held = book(DAY, 2, (DAY, DayStatus::Ready), items());
        held.apply(Err(ClientError::Closed), DAY);
        let shown = instrument_line(&ZH_CN, Lang::ZhCn, &held, false, DAY, TZ).unwrap();
        assert_eq!(shown.text, "8 个商品 (最新)");
        assert!(shown.hover.contains("上次读取："), "{}", shown.hover);
    }

    #[test]
    fn the_status_bar_names_the_maintenance_while_not_logged_in() {
        use crate::model::announcements::tests::{custom, ended, upgrade, with, START_MS, UPGRADE_EN, UPGRADE_ZH};
        use kunlun_client::{AnnouncementCategory, AnnouncementSeverity};
        let mut ann = Announcements::default();
        let at = |minutes: i64| ((START_MS + minutes * 60_000) as u64) * 1_000;
        let badge = |ann: &Announcements, logged_in: bool, now: u64| {
            maintenance_badge(&ZH_CN, Lang::ZhCn, TZ, logged_in, ann, now)
        };
        assert_eq!(badge(&ann, false, at(1)), None, "no notice");
        let a = upgrade(17, START_MS);
        ann.on_wire(a.clone(), START_MS + 60_000);
        assert_eq!(badge(&ann, true, at(1)), None, "logged in: the banner says it");
        assert_eq!(
            badge(&ann, false, at(1)),
            Some(("系统维护中".to_string(), format!("{UPGRADE_ZH}\n预计 16:25 结束")))
        );
        assert_eq!(
            maintenance_badge(&EN, Lang::En, TZ, false, &ann, at(1)),
            Some((
                "Under maintenance".to_string(),
                format!("{UPGRADE_EN}\nUntil about 16:25")
            ))
        );
        assert_eq!(badge(&ann, false, at(5)), None, "over at its end");
        // After a logout it is still named; its end takes it away.
        ann.clear();
        assert!(badge(&ann, false, at(1)).is_some());
        ann.on_wire(ended(&a), START_MS + 60_000);
        assert_eq!(badge(&ann, false, at(1)), None);
        // `maintenance_done` and the other categories are no maintenance.
        let done = with(
            &custom(
                20,
                AnnouncementSeverity::Info,
                START_MS,
                10,
                Some("系统维护已完成，服务已恢复。"),
                None,
            ),
            |w| w.cat = AnnouncementCategory::Maintenance,
        );
        ann.on_wire(done, START_MS + 60_000);
        ann.on_wire(
            custom(
                21,
                AnnouncementSeverity::Critical,
                START_MS,
                10,
                Some("行情数据延迟。"),
                None,
            ),
            START_MS + 60_000,
        );
        assert_eq!(badge(&ann, false, at(1)), None);
        // An instant maintenance warning has no end, so it is never a maintenance in effect.
        let instant = with(&upgrade(22, START_MS), |w| {
            w.flash = true;
            w.end_ms = None;
        });
        ann.on_wire(instant, START_MS + 60_000);
        assert_eq!(badge(&ann, false, at(1)), None);
    }

    const ADDR: &str = "100.64.0.7:8888";

    /// The light's colour and round trip for a session in `state` whose last round trip took `us`
    /// microseconds.
    fn light(state: ConnState, us: Option<u64>) -> (Color32, Option<String>) {
        let l = link_light(&ZH_CN, Lang::ZhCn, state, us.map(Duration::from_micros), ADDR);
        (l.color, l.rtt)
    }

    #[test]
    fn the_light_follows_the_round_trip_as_written() {
        let logged_in = |us: u64| light(ConnState::LoggedIn, Some(us));
        let at = |color: Color32, rtt: &str| (color, Some(rtt.to_string()));
        assert_eq!(logged_in(35_400), at(theme::OK, "35.4 ms"));
        assert_eq!(logged_in(0), at(theme::OK, "0.0 ms"));
        // Green under 100 ms, yellow under 300 ms, red from there, as the tenths written say.
        assert_eq!(logged_in(99_949), at(theme::OK, "99.9 ms"));
        assert_eq!(logged_in(99_950), at(theme::PENDING, "100.0 ms"));
        assert_eq!(logged_in(299_949), at(theme::PENDING, "299.9 ms"));
        assert_eq!(logged_in(299_950), at(theme::WARN, "300.0 ms"));
        assert_eq!(logged_in(1_234_500), at(theme::WARN, "1234.5 ms"));
        // Grey before the first round trip; red and no round trip while not logged in.
        assert_eq!(light(ConnState::LoggedIn, None), (theme::HINT, None));
        for state in [ConnState::Connecting, ConnState::Reconnecting, ConnState::Closed] {
            assert_eq!(light(state, Some(35_400)), (theme::WARN, None), "{state:?}");
            assert_eq!(light(state, None), (theme::WARN, None), "{state:?}");
        }
    }

    #[test]
    fn the_light_names_the_server_on_hover() {
        let hover = |t: &Texts, lang: Lang, state: ConnState, us: Option<u64>| {
            link_light(t, lang, state, us.map(Duration::from_micros), ADDR).hover
        };
        let legend = "绿 < 100 ms · 黄 100–300 ms · 红 ≥ 300 ms 或未连接 · 灰 尚未测得";
        assert_eq!(
            hover(&ZH_CN, Lang::ZhCn, ConnState::LoggedIn, Some(35_400)),
            format!("连接顺畅\n服务器：{ADDR}\n心跳往返 35.4 ms\n{legend}")
        );
        assert_eq!(
            hover(&ZH_CN, Lang::ZhCn, ConnState::LoggedIn, Some(150_000)),
            format!("连接偏慢\n服务器：{ADDR}\n心跳往返 150.0 ms\n{legend}")
        );
        assert_eq!(
            hover(&ZH_CN, Lang::ZhCn, ConnState::LoggedIn, Some(450_000)),
            format!("连接很慢\n服务器：{ADDR}\n心跳往返 450.0 ms\n{legend}")
        );
        assert_eq!(
            hover(&ZH_CN, Lang::ZhCn, ConnState::LoggedIn, None),
            format!("尚未测得延迟\n服务器：{ADDR}\n{legend}")
        );
        // While not logged in: the state, no round trip; the server stays named.
        assert_eq!(
            hover(&ZH_CN, Lang::ZhCn, ConnState::Reconnecting, Some(35_400)),
            format!("正在重新连接\n服务器：{ADDR}\n{legend}")
        );
        assert_eq!(
            hover(&EN, Lang::En, ConnState::LoggedIn, Some(35_400)),
            format!(
                "Connection smooth\nServer: {ADDR}\nHeartbeat round trip 35.4 ms\n{}",
                EN.link_legend
            )
        );
        // The legend states the thresholds the colours use.
        for t in [&EN, &ZH_CN] {
            assert!(
                t.link_legend.contains(&format!("< {SLOW_MS} ms"))
                    && t.link_legend.contains(&format!("{SLOW_MS}–{POOR_MS} ms")),
                "{}",
                t.link_legend
            );
            assert!(
                t.link_legend.contains(&format!("≥ {POOR_MS} ms"))
                    && t.status_server.contains("{addr}")
                    && t.link_rtt.contains("{rtt}")
            );
        }
    }
}
