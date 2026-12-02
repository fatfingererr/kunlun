//! Target day: the trading day a new target belongs to.
//!
//! A change made on a trading day before the market's last session ends belongs to that day;
//! any later change belongs to the next trading day. A trading day is a trading weekday of the
//! market ([`MarketParams::trading_weekdays`]) that the calendar does not list as a holiday.
//!
//! | Situation (market local time) | Target day |
//! |---|---|
//! | trading day, before the end of the latest session (A-shares: 15:00) | today |
//! | trading day, at or after that end | the next trading day |
//! | weekend or holiday | the next trading day |
//! | no sessions configured | today on every trading day, all day |
//! | no trading day within [`SEARCH_DAYS`] days | the next trading weekday, logged as `calendar.exhausted` |
//!
//! The day of a change is never earlier than the market's trading day in the engine
//! ([`TargetCalendar::effective_day`]): while a pass over reply's FIX log holds the rollover back,
//! or a fill of the next day rolled the market early, the engine's day decides.
//!
//! [`target_day`] is a pure function of the local time, the market parameters, and a calendar.
//! [`TargetCalendar`] is the engine's handle on the shared [`PositionCalendar`]: kunlun-quote's
//! trading calendar, the cache of it, the holidays of `[targets] holidays_file`, or none (trading
//! weekdays only), behind a [`SwappableCalendar`] that is replaced as a whole, so every decision
//! reads the calendar in use at that moment.

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use kunlun_common::market::{HolidayCalendar, MarketParams, SwappableCalendar, TradingCalendar};
use serde_json::Value;
use tracing::warn;

use super::calendar::{read_holiday_file, CalendarOrigin, PositionCalendar};
use crate::engine::day::date_key;

/// Days after today searched for the next trading day.
pub const SEARCH_DAYS: u32 = 366;

/// End of the market's latest session (local time); `None` without sessions.
pub fn session_close(params: &MarketParams) -> Option<NaiveTime> {
    params.sessions.iter().map(|w| w.end).max()
}

/// Whether `date` is a trading day of the market of `params`: a trading weekday that `cal` does
/// not list as a holiday.
pub fn is_trading_day(params: &MarketParams, cal: &dyn TradingCalendar, date: NaiveDate) -> bool {
    params.is_trading_weekday(date) && cal.is_trading_day(params.market, date)
}

/// The target day at `now_local` and whether the search ran out of days (the day is then the next
/// trading weekday, or the next calendar day when the market has no trading weekday).
pub fn target_day_checked(
    now_local: NaiveDateTime,
    params: &MarketParams,
    cal: &dyn TradingCalendar,
) -> (NaiveDate, bool) {
    let today = params.trading_date_at_local(now_local);
    let before_close = session_close(params).is_none_or(|close| now_local.time() < close);
    if before_close && is_trading_day(params, cal, today) {
        return (today, false);
    }
    let mut d = today;
    for _ in 0..SEARCH_DAYS {
        d = d.succ_opt().unwrap_or(d);
        if is_trading_day(params, cal, d) {
            return (d, false);
        }
    }
    let mut d = today;
    for _ in 0..7 {
        d = d.succ_opt().unwrap_or(d);
        if params.is_trading_weekday(d) {
            return (d, true);
        }
    }
    (today.succ_opt().unwrap_or(today), true)
}

/// The target day of a change made at `now_local` (market local time).
pub fn target_day(now_local: NaiveDateTime, params: &MarketParams, cal: &dyn TradingCalendar) -> NaiveDate {
    target_day_checked(now_local, params, cal).0
}

/// The calendar the engine decides target days with: a handle on the shared
/// [`PositionCalendar`] (clones share it).
#[derive(Clone, Debug, Default)]
pub struct TargetCalendar {
    shared: Arc<PositionCalendar>,
}

impl From<PositionCalendar> for TargetCalendar {
    fn from(cal: PositionCalendar) -> Self {
        Self { shared: Arc::new(cal) }
    }
}

impl TargetCalendar {
    /// Trading weekdays only.
    pub fn weekdays() -> Self {
        Self::default()
    }

    /// The A-share holidays of `cal`, read from `file`.
    pub fn from_file(file: &Path, cal: HolidayCalendar) -> Self {
        Self::from(PositionCalendar::from_file(file, cal))
    }

    /// Read the A-share holidays of `file` (one `YYYY-MM-DD` per line); the file must exist.
    pub fn load(file: &Path) -> Result<Self, String> {
        Ok(Self::from_file(file, read_holiday_file(file)?))
    }

    /// The shared calendar: kunlun-quote's calendars are applied to it.
    pub fn shared(&self) -> &Arc<PositionCalendar> {
        &self.shared
    }

    /// Where the trading days come from.
    pub fn origin(&self) -> CalendarOrigin {
        self.shared.origin()
    }

    /// The calendar read by every target-day decision.
    pub fn calendar(&self) -> &SwappableCalendar {
        self.shared.calendar()
    }

    /// Whether `day` (`YYYYMMDD`) is a trading day of the market of `params`
    /// ([`PositionCalendar::is_trading_day`]); `None` for a key that is not a date.
    pub fn is_trading_day(&self, params: &MarketParams, day: u32) -> Option<bool> {
        self.shared.is_trading_day(params, day)
    }

    /// Target day (`YYYYMMDD`) of a change of the market of `params` made at `now`, by the rule
    /// alone.
    pub fn rule_day(&self, now: DateTime<Utc>, params: &MarketParams) -> u32 {
        let local = params.local_time(now).unwrap_or_else(|_| now.naive_utc());
        let (day, exhausted) = target_day_checked(local, params, self.calendar());
        if exhausted {
            warn!(
                "position.targets: calendar.exhausted market={} day={} hint=\"no trading day within {SEARCH_DAYS} days; the next trading weekday is used\"",
                params.market.as_str(),
                date_key(day)
            );
        }
        date_key(day)
    }

    /// Target day (`YYYYMMDD`) of a change made at `now`: the rule's day, or the market's trading
    /// day in the engine (`engine_day`) when that is later.
    pub fn effective_day(&self, now: DateTime<Utc>, params: &MarketParams, engine_day: Option<u32>) -> u32 {
        later_day(self.rule_day(now, params), engine_day)
    }

    /// State for `/admin/targets` ([`PositionCalendar::status`]).
    pub fn status(&self) -> Value {
        self.shared.status()
    }
}

/// `rule_day`, or `engine_day` when that is later.
pub fn later_day(rule_day: u32, engine_day: Option<u32>) -> u32 {
    engine_day.map_or(rule_day, |d| d.max(rule_day))
}

#[cfg(test)]
mod tests {
    use kunlun_common::market::{AlwaysOpen, Market, SessionKind, SessionWindow};

    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap()
    }

    fn date(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn cna() -> MarketParams {
        MarketParams::cna_default()
    }

    #[test]
    fn a_trading_day_ends_at_the_close_of_its_last_session() {
        let p = cna();
        assert_eq!(session_close(&p), NaiveTime::from_hms_opt(15, 0, 0));
        // 2026-11-05 is a Thursday.
        assert_eq!(target_day(at("2026-11-05 08:00"), &p, &AlwaysOpen), date("2026-11-05"));
        assert_eq!(target_day(at("2026-11-05 14:59"), &p, &AlwaysOpen), date("2026-11-05"));
        assert_eq!(target_day(at("2026-11-05 15:00"), &p, &AlwaysOpen), date("2026-11-06"));
        assert_eq!(target_day(at("2026-11-05 23:59"), &p, &AlwaysOpen), date("2026-11-06"));
    }

    #[test]
    fn weekends_and_holidays_move_to_the_next_trading_day() {
        let p = cna();
        // Friday after the close, Saturday, Sunday: Monday.
        assert_eq!(target_day(at("2026-11-06 16:00"), &p, &AlwaysOpen), date("2026-11-09"));
        assert_eq!(target_day(at("2026-11-07 10:00"), &p, &AlwaysOpen), date("2026-11-09"));
        assert_eq!(target_day(at("2026-11-08 23:00"), &p, &AlwaysOpen), date("2026-11-09"));
        // A holiday on Wednesday the 11th: Tuesday evening and Wednesday move to Thursday.
        let mut h = HolidayCalendar::new();
        h.add_holiday(Market::CnA, date("2026-11-11"));
        assert_eq!(target_day(at("2026-11-10 15:30"), &p, &h), date("2026-11-12"));
        assert_eq!(target_day(at("2026-11-11 10:00"), &p, &h), date("2026-11-12"));
        assert_eq!(target_day(at("2026-11-10 14:00"), &p, &h), date("2026-11-10"));
        // Holidays of another market do not count.
        let mut fx = HolidayCalendar::new();
        fx.add_holiday(Market::Fx, date("2026-11-11"));
        assert_eq!(target_day(at("2026-11-11 10:00"), &p, &fx), date("2026-11-11"));
    }

    #[test]
    fn markets_without_sessions_or_with_every_weekday_trade_all_day() {
        let mut p = cna();
        p.sessions.clear();
        assert_eq!(session_close(&p), None);
        assert_eq!(target_day(at("2026-11-05 23:59"), &p, &AlwaysOpen), date("2026-11-05"));
        assert_eq!(
            target_day(at("2026-11-07 12:00"), &p, &AlwaysOpen),
            date("2026-11-09"),
            "Saturday is still not a trading weekday"
        );
        p.trading_weekdays = vec![1, 2, 3, 4, 5, 6, 7];
        assert_eq!(target_day(at("2026-11-07 12:00"), &p, &AlwaysOpen), date("2026-11-07"));
        assert_eq!(target_day(at("2026-11-08 23:59"), &p, &AlwaysOpen), date("2026-11-08"));
        // Sessions that end earlier set an earlier close.
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        p.sessions = vec![SessionWindow {
            start: t(9, 0),
            end: t(11, 0),
            kind: SessionKind::Continuous,
        }];
        assert_eq!(target_day(at("2026-11-07 11:00"), &p, &AlwaysOpen), date("2026-11-08"));
    }

    #[test]
    fn a_calendar_without_trading_days_falls_back_to_the_weekdays() {
        struct Never;
        impl TradingCalendar for Never {
            fn is_trading_day(&self, _: Market, _: NaiveDate) -> bool {
                false
            }
        }
        let p = cna();
        assert_eq!(
            target_day_checked(at("2026-11-06 16:00"), &p, &Never),
            (date("2026-11-09"), true)
        );
        let mut none = cna();
        none.trading_weekdays.clear();
        assert_eq!(
            target_day_checked(at("2026-11-06 16:00"), &none, &AlwaysOpen),
            (date("2026-11-07"), true)
        );
    }

    #[test]
    fn the_engine_day_is_never_passed_over() {
        // Between midnight and the rollover the engine is still on Friday; the rule decides.
        let cal = TargetCalendar::weekdays();
        let p = cna();
        // 2026-11-06 16:02 UTC = Saturday 00:02 Shanghai.
        let sat = DateTime::parse_from_rfc3339("2026-11-06T16:02:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(cal.effective_day(sat, &p, Some(20261106)), 20261109);
        // 2026-11-09 16:02 UTC = Tuesday 00:02 Shanghai, the engine still on Monday.
        let tue = DateTime::parse_from_rfc3339("2026-11-09T16:02:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(cal.effective_day(tue, &p, Some(20261109)), 20261110);
        // A market rolled ahead of the clock (a fill of the next day) keeps its day.
        let mon = DateTime::parse_from_rfc3339("2026-11-09T02:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(cal.effective_day(mon, &p, Some(20261110)), 20261110);
        assert_eq!(cal.effective_day(mon, &p, None), 20261109);
        assert_eq!(later_day(20261109, Some(20261106)), 20261109);
    }

    #[test]
    fn the_holiday_file_must_exist_and_parse() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cna_holidays.txt");
        assert!(TargetCalendar::load(&file).unwrap_err().contains("no such file"));
        std::fs::write(&file, "# A-share holidays\n2026-11-11\n").unwrap();
        let cal = TargetCalendar::load(&file).unwrap();
        assert_eq!(cal.origin(), CalendarOrigin::File);
        assert!(!cal.calendar().is_trading_day(Market::CnA, date("2026-11-11")));
        let st = cal.status();
        assert_eq!(
            (
                st["origin"].as_str(),
                st["holidays"].as_u64(),
                st["last_holiday"].as_u64()
            ),
            (Some("file"), Some(1), Some(20261111))
        );
        // 2026-11-10 15:30 Shanghai = 07:30 UTC.
        let evening = DateTime::parse_from_rfc3339("2026-11-10T07:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(cal.rule_day(evening, &cna()), 20261112);
        assert_eq!(TargetCalendar::weekdays().rule_day(evening, &cna()), 20261111);
        assert_eq!(TargetCalendar::weekdays().status()["origin"], "weekdays");
        std::fs::write(&file, "2026-13-01\n").unwrap();
        assert!(TargetCalendar::load(&file).unwrap_err().contains("line 1"));
    }
}
