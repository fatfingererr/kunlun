//! The announcement codes and their texts, the text rules, the time rules and the wire forms.

use std::collections::{BTreeMap, BTreeSet};

use chrono_tz::Tz;

use super::catalog::{check_params, check_value, render, MARKET_NAMES, SERVICE_NAMES};
use super::schedule::local_instant;
use super::*;
use crate::instrument::gb2312::is_displayable;
use crate::wire::client::{Notification, NotificationKind};

const SH: Tz = chrono_tz::Asia::Shanghai;
const MIN: i64 = 60_000_000;

/// 2026-11-18 08:00:00 in Shanghai (00:00 UTC), a Wednesday.
const NOW: i64 = 1_794_960_000_000_000;

fn params(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn placeholders(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        let tail = &rest[i + 1..];
        let Some(j) = tail.find('}') else { break };
        out.insert(tail[..j].to_string());
        rest = &tail[j + 1..];
    }
    out
}

#[test]
fn the_catalog_has_thirteen_unique_codes_in_their_categories() {
    assert_eq!(ANNOUNCEMENT_CATALOG.len(), 13);
    let codes: BTreeSet<u16> = ANNOUNCEMENT_CATALOG.iter().map(|e| e.code).collect();
    let slugs: BTreeSet<&str> = ANNOUNCEMENT_CATALOG.iter().map(|e| e.slug).collect();
    assert_eq!((codes.len(), slugs.len()), (13, 13), "codes and slugs are unique");
    for e in ANNOUNCEMENT_CATALOG {
        assert_eq!(
            Category::of_code(e.code),
            Some(e.category),
            "{} is in its thousands' category",
            e.slug
        );
        assert_eq!(lookup_code(e.code).map(|x| x.slug), Some(e.slug));
        assert_eq!(lookup(e.slug).map(|x| x.code), Some(e.code));
        assert_eq!(lookup(&e.code.to_string()).map(|x| x.code), Some(e.code));
        assert_eq!(lookup(&code_text(e.code)).map(|x| x.code), Some(e.code));
        if e.is_custom() {
            assert_eq!(e.slug, "custom");
            continue;
        }
        let names: BTreeSet<String> = e.params.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(
            placeholders(e.zh_cn),
            names,
            "{}: the zh-CN placeholders are its parameters",
            e.slug
        );
        assert_eq!(
            placeholders(e.en),
            names,
            "{}: the en placeholders are its parameters",
            e.slug
        );
        assert!(
            e.zh_cn.chars().all(is_displayable),
            "{}: zh-CN in GB2312 and ASCII",
            e.slug
        );
        assert!(
            e.en.chars().all(|c| c.is_ascii() && !c.is_ascii_control()),
            "{}: en in printable ASCII",
            e.slug
        );
        check_text(LANG_ZH_CN, e.zh_cn, MAX_TEXT_CHARS, MAX_TEXT_LINES).unwrap();
        check_text(LANG_EN, e.en, MAX_TEXT_CHARS, MAX_TEXT_LINES).unwrap();
    }
    assert_eq!(code_text(1001), "A1001");
    assert_eq!(code_text(9000), "A9000");
    assert!(lookup("A1006").is_none() && lookup("nothing").is_none() && lookup("").is_none());
    let maint: Vec<u16> = ANNOUNCEMENT_CATALOG
        .iter()
        .filter(|e| e.category == Category::Maintenance)
        .map(|e| e.code)
        .collect();
    assert_eq!(maint, [1001, 1002, 1003, 1004, 1005]);
    let info: Vec<&str> = ANNOUNCEMENT_CATALOG
        .iter()
        .filter(|e| e.severity == Severity::Info)
        .map(|e| e.slug)
        .collect();
    assert_eq!(
        info,
        [
            "maintenance_done",
            "service_recovered",
            "market_data_recovered",
            "market_holiday",
            "risk_policy_changed",
            "app_release_available",
            "custom"
        ]
    );
    // Every name a client shows is in the font.
    for (_, zh, en) in SERVICE_NAMES.iter().chain(MARKET_NAMES.iter()) {
        assert!(zh.chars().all(is_displayable) && en.is_ascii());
    }
    for c in Category::ALL {
        assert!(c.zh_cn().chars().all(is_displayable) && c.en().is_ascii());
        assert_eq!(Category::parse(c.as_str()), Some(c));
    }
    for s in Severity::ALL {
        assert!(s.zh_cn().chars().all(is_displayable) && s.en().is_ascii());
        assert_eq!(Severity::parse(s.as_str()), Some(s));
    }
}

#[test]
fn parameters_are_checked_by_name_and_kind() {
    let upgrade = lookup("maintenance_upgrade").unwrap();
    check_params(upgrade, &params(&[("minutes", "5")])).unwrap();
    assert_eq!(check_params(upgrade, &params(&[])).unwrap_err().reason, "missing_param");
    assert_eq!(
        check_params(upgrade, &params(&[("minutes", "5"), ("at", "16:00")]))
            .unwrap_err()
            .reason,
        "unknown_param"
    );
    assert_eq!(
        check_params(upgrade, &params(&[("minutes", "five")]))
            .unwrap_err()
            .reason,
        "bad_param"
    );
    assert_eq!(
        check_params(upgrade, &params(&[("minutes", "-5")])).unwrap_err().reason,
        "bad_param"
    );
    let long = "1".repeat(65);
    assert_eq!(
        check_params(upgrade, &params(&[("minutes", &long)]))
            .unwrap_err()
            .reason,
        "bad_param"
    );
    assert_eq!(
        check_params(lookup("maintenance_done").unwrap(), &params(&[("minutes", "5")]))
            .unwrap_err()
            .reason,
        "unknown_param"
    );
    for (kind, good, bad) in [
        (ParamKind::Time, "16:00", "16h"),
        (ParamKind::Time, "2026-11-19T16:00:00+08:00", "2026-11-19 16:00"),
        (ParamKind::Date, "2026-11-19", "2026-11-31"),
        (ParamKind::Version, "0.0.6", "0.0"),
        (ParamKind::Service, "dispatch", "kunlun-dispatch"),
        (ParamKind::Market, "cna", "nyse"),
        (ParamKind::Int, "10", "1.5"),
    ] {
        assert!(check_value(kind, good).is_ok(), "{good}");
        assert!(check_value(kind, bad).is_err(), "{bad}");
    }
}

#[test]
fn texts_are_rendered_once_with_names_dates_and_times() {
    let r =
        |slug: &str, p: &[(&str, &str)]| render(lookup(slug).unwrap(), &params(p), &Texts::default(), SH, NOW).unwrap();
    let t = r("maintenance_upgrade", &[("minutes", "5")]);
    assert_eq!(t.zh_cn.as_deref(), Some("系统维护升级中，预计 5 分钟后恢复。"));
    assert_eq!(
        t.en.as_deref(),
        Some("System maintenance and upgrade in progress; expected back in about 5 minutes.")
    );
    let t = r("service_degraded", &[("service", "dispatch")]);
    assert_eq!(
        (t.zh_cn.as_deref(), t.en.as_deref()),
        (
            Some("分发服务暂时不稳定，正在处理。"),
            Some("Dispatch service is temporarily unstable; we are working on it.")
        )
    );
    let t = r("market_holiday", &[("market", "cna"), ("date", "2026-11-19")]);
    assert_eq!(
        (t.zh_cn.as_deref(), t.en.as_deref()),
        (
            Some("A股于 11月19日 休市。"),
            Some("China A-shares is closed on Nov 19.")
        )
    );
    // A local time stays as given; an instant reads HH:MM on the start's day, MM-DD HH:MM on another.
    let t = r("maintenance_restart", &[("at", "16:00"), ("minutes", "5")]);
    assert_eq!(
        t.zh_cn.as_deref(),
        Some("系统将于 16:00 重新启动，约 5 分钟内无法连接。")
    );
    let t = r(
        "maintenance_scheduled",
        &[("start", "2026-11-18T16:00:00+08:00"), ("end", "2026-11-19T01:30:00Z")],
    );
    assert_eq!(
        t.en.as_deref(),
        Some("Scheduled maintenance from 16:00 to 11-19 09:30; trading is unavailable during this time.")
    );
    // The operator's text takes the place of a language; blank ones do not count.
    let over = Texts {
        zh_cn: Some("今天提前收市。".into()),
        en: Some("   ".into()),
    };
    let t = render(lookup("maintenance_done").unwrap(), &params(&[]), &over, SH, NOW).unwrap();
    assert_eq!(
        (t.zh_cn.as_deref(), t.en.as_deref()),
        (
            Some("今天提前收市。"),
            Some("Maintenance is complete; services are back.")
        )
    );
    // custom: the operator's text only, at least one language.
    let custom = lookup("custom").unwrap();
    assert_eq!(
        render(custom, &params(&[]), &Texts::default(), SH, NOW)
            .unwrap_err()
            .reason,
        "text_missing"
    );
    let t = render(
        custom,
        &params(&[]),
        &Texts {
            zh_cn: None,
            en: Some("10 minutes to the close.".into()),
        },
        SH,
        NOW,
    )
    .unwrap();
    assert_eq!((t.zh_cn, t.en.as_deref()), (None, Some("10 minutes to the close.")));
}

#[test]
fn texts_have_limits_of_length_lines_and_characters() {
    check_text(LANG_ZH_CN, "测试公告", 300, 3).unwrap();
    check_text(LANG_ZH_CN, "第一行\n第二行\nline 3", 300, 3).unwrap();
    assert_eq!(
        check_text(LANG_ZH_CN, &"字".repeat(301), 300, 3).unwrap_err().reason,
        "text_too_long"
    );
    check_text(LANG_ZH_CN, &"字".repeat(300), 300, 3).unwrap();
    assert_eq!(
        check_text(LANG_EN, "a\nb\nc\nd", 300, 3).unwrap_err().reason,
        "text_too_many_lines"
    );
    assert_eq!(
        check_text(LANG_EN, "tab\there", 300, 3).unwrap_err().reason,
        "text_control_char"
    );
    assert_eq!(
        check_text(LANG_EN, "line\r\nnext", 300, 3).unwrap_err().reason,
        "text_control_char"
    );
    assert_eq!(check_text(LANG_EN, " ", 300, 3).unwrap_err().reason, "text_missing");
    let e = check_text(LANG_EN, "café – naïve", 300, 3).unwrap_err();
    assert_eq!(e.reason, "text_not_ascii");
    assert!(e.message.contains('é') && e.message.contains('–'), "{}", e.message);
    // Traditional characters and an emoji are outside GB2312; each is named once.
    let e = check_text(LANG_ZH_CN, "系統維護維護😀", 300, 3).unwrap_err();
    assert_eq!(e.reason, "text_outside_gb2312");
    assert!(
        e.message.contains("統 (U+7D71)") && e.message.contains("維") && e.message.contains("😀"),
        "{}",
        e.message
    );
    assert_eq!(e.message.matches('維').count(), 1);
    let many: String = "镕堃喆昇玥😀😁😂😃😄😅".chars().collect();
    let e = check_text(LANG_ZH_CN, &many, 300, 3).unwrap_err();
    assert_eq!(
        e.message.matches("(U+").count(),
        10,
        "at most ten are named: {}",
        e.message
    );
    assert_eq!(
        check_texts(&Texts::default(), 300, 3, true).unwrap_err().reason,
        "text_missing"
    );
    check_texts(&Texts::default(), 300, 3, false).unwrap();
    assert_eq!(host_operator("ops").unwrap(), "host:ops");
    assert_eq!(host_operator("  ").unwrap(), "host:unknown");
    assert!(host_operator(&"x".repeat(49)).is_err());
}

fn once(start_us: Option<i64>, minutes: Option<u32>, until_us: Option<i64>) -> ScheduleRequest {
    ScheduleRequest::Once {
        start_us,
        start_local: None,
        minutes,
        until_us,
    }
}

fn daily(at: &str, minutes: u32, from: Option<&str>, to: Option<&str>, days: Option<&str>) -> ScheduleRequest {
    ScheduleRequest::Daily {
        at: at.into(),
        minutes,
        from: from.map(Into::into),
        to: to.map(Into::into),
        days: days.map(Into::into),
    }
}

#[test]
fn one_time_rules_hold_one_window_or_one_instant() {
    let s = once(None, Some(5), None).resolve(SH, NOW).unwrap();
    assert_eq!(
        s,
        Schedule::Once {
            start_us: NOW,
            end_us: Some(NOW + 5 * MIN)
        }
    );
    assert!(!s.is_flash());
    assert_eq!(
        s.window_at(SH, NOW).map(|w| (w.start_us, w.end_us, w.occ)),
        Some((NOW, Some(NOW + 5 * MIN), None))
    );
    assert!(s.window_at(SH, NOW + 5 * MIN).is_none(), "the end is not in the window");
    assert_eq!(s.final_us(SH), Some(NOW + 5 * MIN));
    // Instant: no window, its start once.
    let f = once(Some(NOW + 10 * MIN), None, None).resolve(SH, NOW).unwrap();
    assert!(f.is_flash() && f.window_at(SH, NOW + 10 * MIN).is_none());
    assert_eq!(f.starts_between(SH, NOW, NOW + 10 * MIN).len(), 1);
    assert!(f.starts_between(SH, NOW + 10 * MIN, NOW + 20 * MIN).is_empty());
    assert_eq!(
        once(None, Some(0), None).resolve(SH, NOW).unwrap(),
        Schedule::Once {
            start_us: NOW,
            end_us: None
        }
    );
    // until instead of minutes.
    let u = once(Some(NOW + MIN), None, Some(NOW + 61 * MIN))
        .resolve(SH, NOW)
        .unwrap();
    assert_eq!(
        u,
        Schedule::Once {
            start_us: NOW + MIN,
            end_us: Some(NOW + 61 * MIN)
        }
    );
    // The local start time: today when still ahead, else tomorrow.
    let at = |hhmm: &str| {
        ScheduleRequest::Once {
            start_us: None,
            start_local: Some(hhmm.into()),
            minutes: Some(10),
            until_us: None,
        }
        .resolve(SH, NOW)
        .unwrap()
    };
    assert!(matches!(at("16:00"), Schedule::Once { start_us, .. } if start_us == NOW + 8 * 60 * MIN));
    assert!(matches!(at("07:00"), Schedule::Once { start_us, .. } if start_us == NOW + 23 * 60 * MIN));
    // Limits.
    once(None, Some(MAX_ONCE_MINUTES), None).resolve(SH, NOW).unwrap();
    let refused = |r: ScheduleRequest| r.resolve(SH, NOW).unwrap_err().reason;
    assert_eq!(refused(once(None, Some(MAX_ONCE_MINUTES + 1), None)), "bad_schedule");
    assert_eq!(
        refused(once(None, None, Some(NOW + (i64::from(MAX_ONCE_MINUTES) + 1) * MIN))),
        "bad_schedule"
    );
    assert_eq!(
        refused(once(None, Some(5), Some(NOW + MIN))),
        "bad_schedule",
        "minutes and until"
    );
    assert_eq!(
        refused(once(Some(NOW + 10 * MIN), None, Some(NOW + 5 * MIN))),
        "bad_schedule",
        "ends before it starts"
    );
    assert_eq!(
        refused(once(Some(NOW - 60 * MIN), Some(30), None)),
        "bad_schedule",
        "already over"
    );
    assert_eq!(
        refused(once(Some(NOW - 10 * MIN), None, None)),
        "bad_schedule",
        "an instant one in the past"
    );
    once(Some(NOW - 10 * MIN), Some(30), None).resolve(SH, NOW).unwrap();
    let both = ScheduleRequest::Once {
        start_us: Some(NOW),
        start_local: Some("16:00".into()),
        minutes: Some(5),
        until_us: None,
    };
    assert_eq!(refused(both), "bad_schedule");
}

#[test]
fn daily_rules_open_one_window_a_day() {
    let s = daily("14:50", 10, None, Some("2026-11-30"), Some("weekdays"))
        .resolve(SH, NOW)
        .unwrap();
    assert_eq!(
        s,
        Schedule::Daily {
            at: "14:50".into(),
            minutes: 10,
            from: "2026-11-18".into(),
            to: "2026-11-30".into(),
            days: Days::Weekdays
        }
    );
    let open = NOW + (6 * 60 + 50) * MIN;
    assert!(s.window_at(SH, open - 1).is_none());
    let w = s.window_at(SH, open).unwrap();
    assert_eq!(
        (w.start_us, w.end_us, w.occ.as_deref()),
        (open, Some(open + 10 * MIN), Some("2026-11-18"))
    );
    assert!(s.window_at(SH, open + 10 * MIN).is_none());
    // The next occurrence skips the weekend: Thu 19, Fri 20, then Mon 23.
    let starts: Vec<String> = s
        .starts_between(SH, open, open + 5 * 24 * 60 * MIN)
        .into_iter()
        .filter_map(|w| w.occ)
        .collect();
    assert_eq!(starts, ["2026-11-19", "2026-11-20", "2026-11-23"]);
    assert_eq!(
        s.next_start(SH, open).and_then(|w| w.occ).as_deref(),
        Some("2026-11-19")
    );
    assert_eq!(s.last_window(SH).and_then(|w| w.occ).as_deref(), Some("2026-11-30"));
    // A window over midnight belongs to the date it started on.
    let late = daily("23:30", 60, None, None, None).resolve(SH, NOW).unwrap();
    let after_midnight = local_instant(
        SH,
        chrono::NaiveDate::from_ymd_opt(2026, 11, 19).unwrap(),
        chrono::NaiveTime::from_hms_opt(0, 10, 0).unwrap(),
    );
    assert_eq!(
        late.window_at(SH, after_midnight).and_then(|w| w.occ).as_deref(),
        Some("2026-11-18")
    );
    // Defaults: today to a year on, every day; an instant one every day.
    let d = daily("09:00", 0, None, None, None).resolve(SH, NOW).unwrap();
    assert_eq!(
        d,
        Schedule::Daily {
            at: "09:00".into(),
            minutes: 0,
            from: "2026-11-18".into(),
            to: "2027-11-18".into(),
            days: Days::All
        }
    );
    assert!(d.is_flash() && d.is_daily());
    // Limits.
    daily("00:00", MAX_DAILY_MINUTES, None, None, None)
        .resolve(SH, NOW)
        .unwrap();
    let refused = |r: ScheduleRequest| r.resolve(SH, NOW).unwrap_err().reason;
    assert_eq!(
        refused(daily("00:00", MAX_DAILY_MINUTES + 1, None, None, None)),
        "bad_schedule"
    );
    assert_eq!(
        refused(daily("09:00", 10, Some("2026-11-18"), Some("2027-11-20"), None)),
        "bad_schedule",
        "367 days"
    );
    daily("09:00", 10, Some("2026-11-18"), Some("2027-11-19"), None)
        .resolve(SH, NOW)
        .unwrap();
    assert_eq!(
        refused(daily("09:00", 10, Some("2026-11-20"), Some("2026-11-19"), None)),
        "bad_schedule",
        "to before from"
    );
    assert_eq!(
        refused(daily("09:00", 10, None, None, Some("trading_days"))),
        "bad_schedule"
    );
    assert_eq!(refused(daily("9:00", 10, None, None, None)), "bad_schedule");
    assert_eq!(
        refused(daily("07:00", 10, None, Some("2026-11-18"), None)),
        "bad_schedule",
        "today's occurrence is over"
    );
    assert_eq!(
        refused(daily(
            "09:00",
            10,
            Some("2026-11-21"),
            Some("2026-11-22"),
            Some("weekdays")
        )),
        "bad_schedule",
        "a weekend only"
    );
    // A 1440-minute window ends where the next begins.
    let whole = daily("00:00", MAX_DAILY_MINUTES, None, None, None)
        .resolve(SH, NOW)
        .unwrap();
    let today = whole.window_at(SH, NOW).unwrap();
    assert_eq!(
        whole.window_at(SH, today.end_us.unwrap()).unwrap().start_us,
        today.end_us.unwrap()
    );
}

#[test]
fn daylight_saving_never_panics_and_occurrences_never_overlap() {
    let ny: Tz = chrono_tz::America::New_York;
    // 2026-03-08 02:30 does not exist in New York; 2026-11-01 01:30 exists twice.
    let gap = Schedule::Daily {
        at: "02:30".into(),
        minutes: 1440,
        from: "2026-03-07".into(),
        to: "2026-03-09".into(),
        days: Days::All,
    };
    let windows = gap.starts_between(ny, 1_772_000_000_000_000, 1_774_000_000_000_000);
    assert_eq!(windows.len(), 3);
    for pair in windows.windows(2) {
        assert!(pair[0].end_us.unwrap() <= pair[1].start_us, "{pair:?}");
    }
    let twice = Schedule::Daily {
        at: "01:30".into(),
        minutes: 30,
        from: "2026-10-31".into(),
        to: "2026-11-02".into(),
        days: Days::All,
    };
    assert_eq!(
        twice
            .starts_between(ny, 1_793_000_000_000_000, 1_794_000_000_000_000)
            .len(),
        3
    );
    assert!(twice.final_us(ny).is_some());
}

fn wire() -> AnnouncementWire {
    AnnouncementWire {
        v: 1,
        id: 17,
        rev: 1,
        occ: None,
        state: ItemState::Active,
        flash: false,
        code: 1001,
        slug: "maintenance_upgrade".into(),
        cat: Category::Maintenance,
        sev: Severity::Warning,
        start_ms: Some(1_794_990_000_000),
        end_ms: Some(1_794_990_300_000),
        params: params(&[("minutes", "5")]),
        texts: Texts::new(
            "系统维护升级中，预计 5 分钟后恢复。",
            "System maintenance and upgrade in progress; expected back in about 5 minutes.",
        ),
    }
}

#[test]
fn the_client_text_round_trips_and_reads_newer_formats() {
    let w = wire();
    let text = w.to_text().unwrap();
    assert_eq!(
        text,
        r#"{"v":1,"id":17,"rev":1,"occ":null,"state":"active","flash":false,"code":1001,"slug":"maintenance_upgrade","cat":"maintenance","sev":"warning","start_ms":1794990000000,"end_ms":1794990300000,"params":{"minutes":"5"},"texts":{"zh-CN":"系统维护升级中，预计 5 分钟后恢复。","en":"System maintenance and upgrade in progress; expected back in about 5 minutes."}}"#
    );
    assert_eq!(AnnouncementWire::from_text(&text).unwrap(), w);
    // A notification of kind 8 carries it; ts_ms is the start.
    let n = w.to_notification(5).unwrap();
    assert_eq!(
        (n.kind, n.market, n.ts_ms),
        (NotificationKind::Announcement as u16, None, 1_794_990_000_000)
    );
    assert_eq!(AnnouncementWire::from_notification(&n), Some(w.clone()));
    assert_eq!(
        AnnouncementWire::from_notification(&Notification { kind: 1, ..n.clone() }),
        None
    );
    // Unknown members are ignored.
    let extra = text.replacen("\"v\":1,", "\"v\":1,\"color\":\"red\",\"links\":[1,2],", 1);
    assert_eq!(AnnouncementWire::from_text(&extra).unwrap(), w);
    // A newer format: what reads, reads; the rest falls back.
    let v2 = r#"{"v":2,"id":"seventeen","rev":3,"state":"paused","sev":"critical","start_ms":10,"end_ms":20,"texts":{"en":"later"},"cat":"weather"}"#;
    let w2 = AnnouncementWire::from_text(v2).unwrap();
    assert!(w2.is_newer_format());
    assert_eq!(
        (w2.id, w2.rev, w2.sev, w2.start_ms, w2.end_ms, w2.text(true), w2.cat),
        (0, 3, Severity::Critical, Some(10), Some(20), "later", Category::Other)
    );
    assert!(AnnouncementWire::from_text(r#"{"id":1}"#).is_err(), "v is required");
    assert!(AnnouncementWire::from_text("not json").is_err());
    // Too long for the wire: refused, never cut.
    let mut big = wire();
    big.texts = Texts::new("字".repeat(300), "x".repeat(300));
    big.params = (0..40).map(|i| (format!("p{i}"), "v".repeat(64))).collect();
    assert!(big.to_text().unwrap_err().contains("4096"));
    // Text fallbacks: the language asked for, the other, the slug.
    let mut only_en = wire();
    only_en.texts.zh_cn = None;
    assert_eq!(
        only_en.text(true),
        "System maintenance and upgrade in progress; expected back in about 5 minutes."
    );
    only_en.texts.en = None;
    assert_eq!(only_en.text(true), "maintenance_upgrade");
}

#[test]
fn a_tombstone_keeps_the_key_and_the_window_one_rev_higher() {
    let live = wire();
    let tomb = AnnouncementWire {
        rev: 2,
        state: ItemState::Ended,
        ..wire()
    };
    assert_eq!(live.key(), tomb.key());
    assert!(tomb.is_ended() && !live.is_ended());
    assert_eq!((tomb.start_ms, tomb.end_ms), (live.start_ms, live.end_ms));
    let text = tomb.to_text().unwrap();
    assert!(text.contains(r#""rev":2,"occ":null,"state":"ended""#), "{text}");
    assert!(
        live.is_live_at(1_794_990_000_000)
            && !live.is_live_at(1_794_990_300_000)
            && !tomb.is_live_at(1_794_990_000_000)
    );
    let flash = AnnouncementWire {
        flash: true,
        end_ms: None,
        ..wire()
    };
    assert!(
        !flash.is_live_at(1_794_990_000_000),
        "an instant one is never in a window"
    );
}

#[test]
fn k25_messages_carry_boot_and_counters() {
    assert_eq!(boot_text(0x9f2c_1a7e_5b3d_4c11), "9f2c1a7e5b3d4c11");
    assert_eq!(boot_text(1), "0000000000000001");
    let sub = AnnounceSubscribe::new("kunlun-dispatch");
    assert_eq!(
        String::from_utf8(sub.to_json().unwrap()).unwrap(),
        r#"{"action":"subscribe_announcements","service":"kunlun-dispatch"}"#
    );
    let ok = AnnounceSubscribeAnswer::from_reply(br#"{"ok":true,"boot":"9f2c1a7e5b3d4c11","set_rev":42}"#).unwrap();
    assert_eq!(
        (ok.ok, ok.boot.as_deref(), ok.set_rev),
        (true, Some("9f2c1a7e5b3d4c11"), Some(42))
    );
    let old =
        AnnounceSubscribeAnswer::from_reply(br#"{"ok":false,"error":"subscribe channel does not support action: x"}"#)
            .unwrap();
    assert!(!old.ok && old.error.is_some());
    let set: AnnouncePush = AnnouncePush::Set {
        boot: "9f2c1a7e5b3d4c11".into(),
        set_rev: 42,
        now_ms: 7,
        items: vec![wire()],
    };
    let payload = set.payload().unwrap();
    assert_eq!(payload[0], 0x08);
    assert!(payload[1..]
        .starts_with(br#"{"type":"set","boot":"9f2c1a7e5b3d4c11","set_rev":42,"now_ms":7,"items":[{"v":1,"#));
    assert_eq!(AnnouncePush::<AnnouncementWire>::from_payload(&payload).unwrap(), set);
    assert_eq!(
        AnnouncePush::<AnnouncementWire>::from_payload(&payload[1..]).unwrap(),
        set,
        "without the first byte too"
    );
    // Passed on as JSON values, every member survives.
    let raw = AnnouncePush::<serde_json::Value>::from_payload(&payload).unwrap();
    let AnnouncePush::Set { items, .. } = &raw else {
        panic!("not a set")
    };
    assert_eq!(items[0]["texts"]["zh-CN"], "系统维护升级中，预计 5 分钟后恢复。");
    assert_eq!(raw.boot(), "9f2c1a7e5b3d4c11");
    let flash: AnnouncePush = AnnouncePush::Flash {
        boot: "1".into(),
        flash_seq: 7,
        now_ms: 1,
        item: AnnouncementWire {
            flash: true,
            end_ms: None,
            ..wire()
        },
    };
    assert!(String::from_utf8(flash.payload().unwrap()[1..].to_vec())
        .unwrap()
        .starts_with(r#"{"type":"flash","boot":"1","flash_seq":7,"now_ms":1,"item":{"#));
    let ack = AnnounceAck::Set {
        boot: "9f2c1a7e5b3d4c11".into(),
        set_rev: 42,
        service: "kunlun-dispatch".into(),
        sessions: 37,
        new_items: 1,
        ended_items: 0,
    };
    let text = String::from_utf8(ack.to_json().unwrap()).unwrap();
    assert_eq!(
        text,
        r#"{"type":"set","boot":"9f2c1a7e5b3d4c11","set_rev":42,"service":"kunlun-dispatch","sessions":37,"new_items":1,"ended_items":0}"#
    );
    assert_eq!(AnnounceAck::from_json(text.as_bytes()).unwrap(), ack);
    let mut prefixed = vec![0x09];
    prefixed
        .extend_from_slice(br#"{"type":"flash","boot":"b","flash_seq":7,"service":"kunlun-dispatch","sessions":37}"#);
    assert!(matches!(
        AnnounceAck::from_json(&prefixed).unwrap(),
        AnnounceAck::Flash {
            flash_seq: 7,
            sessions: 37,
            ..
        }
    ));
    assert!(AnnounceAck::from_json(b"{}").is_err());
}

#[test]
fn severities_rank_categories_name_and_audiences_include() {
    assert!(
        !Severity::Info.is_banner()
            && Severity::Warning.is_banner()
            && Severity::Critical.is_banner()
            && Severity::Other.is_banner()
    );
    assert!(Severity::Critical.rank() > Severity::Warning.rank());
    let unknown: Severity = serde_json::from_str("\"emergency\"").unwrap();
    assert_eq!(unknown, Severity::Other);
    assert_eq!(Severity::parse("emergency"), None);
    assert!(Audience::All.includes_clients() && Audience::All.includes_managers());
    assert!(Audience::Clients.includes_clients() && !Audience::Clients.includes_managers());
    assert!(!Audience::Managers.includes_clients() && Audience::Managers.includes_managers());
    assert_eq!(Audience::parse("all"), Some(Audience::All));
    assert_eq!(Audience::default(), Audience::All);
    assert!(
        State::Scheduled.is_live() && State::Active.is_live() && !State::Ended.is_live() && !State::Expired.is_live()
    );
    assert_eq!(Category::of_code(4001), Some(Category::Trading));
    assert_eq!(Category::of_code(7001), None);
}
