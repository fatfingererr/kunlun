//! Embedded fonts.
//!
//! Both fonts are compiled into the executable, so the interface looks the same in any
//! directory and on machines without Chinese fonts; nothing is read from the file system.
//! Noto Sans SC (GB2312 subset) comes first in the Proportional family and Noto Sans Mono
//! (ASCII subset) first in the Monospace family; each falls back to the other. The Mono
//! subset also carries `◻`, which egui draws for characters no font has. See
//! `assets/fonts/README.md` for sources and the subsetting commands.

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

const SANS_SC: &str = "NotoSansSC-GB2312";
const MONO: &str = "NotoSansMono-ASCII";

/// Noto Sans SC, GB2312 subset: the interface's text, also that of the table exports
/// ([`crate::model::table_image`]).
pub(crate) static SANS_SC_BYTES: &[u8] = include_bytes!("../assets/fonts/NotoSansSC-Regular-GB2312.otf");
/// Noto Sans Mono, ASCII subset: numbers and codes, also in the table exports.
pub(crate) static MONO_BYTES: &[u8] = include_bytes!("../assets/fonts/NotoSansMono-Regular-ASCII.ttf");

/// Font definitions with only the embedded fonts.
pub fn definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::empty();
    defs.font_data
        .insert(SANS_SC.to_string(), Arc::new(FontData::from_static(SANS_SC_BYTES)));
    defs.font_data
        .insert(MONO.to_string(), Arc::new(FontData::from_static(MONO_BYTES)));
    defs.families
        .insert(FontFamily::Proportional, vec![SANS_SC.to_string(), MONO.to_string()]);
    defs.families
        .insert(FontFamily::Monospace, vec![MONO.to_string(), SANS_SC.to_string()]);
    defs
}

/// Installs the embedded fonts into `ctx`.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(definitions());
}

#[cfg(test)]
mod tests {
    use egui::epaint::text::Fonts;
    use egui::epaint::{AlphaFromCoverage, Color32};
    use egui::FontId;
    use kunlun_client::common::announce::catalog::{MARKET_NAMES, SERVICE_NAMES};
    use kunlun_client::common::announce::ANNOUNCEMENT_CATALOG;
    use kunlun_client::common::error_catalog::ERROR_CATALOG;
    use kunlun_client::common::wire::WireError;
    use kunlun_client::i18n::{
        describe_bars_result, describe_expiry_reason, describe_instruments_outcome, describe_instruments_result,
        describe_market_notice_kind, describe_market_reject_reason, describe_market_state, describe_notification_kind,
        describe_reject_code, describe_slug, instrument_flag_labels,
    };
    use kunlun_client::{
        AnnouncementCategory, AnnouncementSeverity, Board, ClientError, ConnState, DayStatus, Describe,
        DisconnectReason, ExecSource, ExecType, Flags, GoalCmp, GoalKind, InstrumentPhase, InstrumentStatus, Lang,
        LimitSource, Market, OrdStatus, OrdType, QueueRefusal, QueueStatus, QueuedInfo, RejectCode, RiskRefusal,
        RiskRefusalKind, Side, TaskField, TaskStatus, TimeInForce, TodayStatus,
    };

    use kunlun_common::instrument::gb2312::{is_gb2312, outside_gb2312};

    use super::*;
    use crate::i18n::{EN, LANGUAGES, ZH_CN};
    use crate::ui::about::{AUTHOR_LINES, COPYRIGHT};

    /// Every Simplified Chinese description the SDK can return.
    fn sdk_zh_cn_texts() -> Vec<&'static str> {
        let z = Lang::ZhCn;
        let mut v: Vec<&'static str> = ERROR_CATALOG.iter().filter_map(|e| describe_slug(e.slug, z)).collect();
        v.extend(RejectCode::ALL.iter().map(|c| c.describe(z)));
        v.push(describe_reject_code(4242, z));
        v.extend((0..=8).map(|k| describe_notification_kind(k, z)));
        // System announcements: categories and severities, and the texts kunlun-system renders
        // (their placeholders are ASCII), with the names of the services and markets they insert.
        v.extend(
            AnnouncementCategory::ALL
                .iter()
                .chain([&AnnouncementCategory::Other])
                .map(|x| x.describe(z)),
        );
        v.extend(
            AnnouncementSeverity::ALL
                .iter()
                .chain([&AnnouncementSeverity::Other])
                .map(|x| x.describe(z)),
        );
        v.extend(ANNOUNCEMENT_CATALOG.iter().map(|e| e.zh_cn));
        v.extend(SERVICE_NAMES.iter().chain(MARKET_NAMES.iter()).map(|(_, zh, _)| *zh));
        // The tasks tab: statuses, goals and the fields a revision changed.
        v.extend(TaskStatus::ALL.map(|x| x.describe(z)));
        v.extend(GoalKind::ALL.map(|x| x.describe(z)));
        v.extend(TaskField::ALL.map(|x| x.describe(z)));
        v.extend([GoalCmp::Gte, GoalCmp::Lte].map(|x| x.describe(z)));
        // Market data and bars: every known code and the generic text of an unknown one.
        v.extend((0..=6).map(|c| describe_market_state(c, z)));
        v.extend((0..=6).map(|k| describe_market_notice_kind(k, z)));
        v.extend((0..=5).map(|r| describe_market_reject_reason(r, z)));
        v.extend((0..=7).map(|r| describe_bars_result(r, z)));
        v.extend([Side::Buy, Side::Sell].map(|x| x.describe(z)));
        v.extend([OrdType::Market, OrdType::Limit].map(|x| x.describe(z)));
        v.extend([TimeInForce::Day, TimeInForce::Ioc, TimeInForce::Fok].map(|x| x.describe(z)));
        v.extend(Market::ALL.map(|x| x.describe(z)));
        v.extend(
            [
                OrdStatus::New,
                OrdStatus::PartiallyFilled,
                OrdStatus::Filled,
                OrdStatus::DoneForDay,
                OrdStatus::Canceled,
                OrdStatus::PendingCancel,
                OrdStatus::Rejected,
                OrdStatus::PendingNew,
                OrdStatus::Expired,
                OrdStatus::PendingReplace,
            ]
            .map(|x| x.describe(z)),
        );
        v.extend(
            [
                ExecType::New,
                ExecType::DoneForDay,
                ExecType::Canceled,
                ExecType::Replaced,
                ExecType::PendingCancel,
                ExecType::Rejected,
                ExecType::PendingNew,
                ExecType::Expired,
                ExecType::Restated,
                ExecType::PendingReplace,
                ExecType::Trade,
                ExecType::TradeCancel,
            ]
            .map(|x| x.describe(z)),
        );
        v.extend(
            [
                ConnState::Connecting,
                ConnState::LoggedIn,
                ConnState::Reconnecting,
                ConnState::Closed,
            ]
            .map(|x| x.describe(z)),
        );
        v.extend(
            [
                DisconnectReason::ServerClosed,
                DisconnectReason::HeartbeatTimeout,
                DisconnectReason::ServiceShutdown,
                DisconnectReason::Protocol(String::new()),
                DisconnectReason::Io(String::new()),
                DisconnectReason::ClientClosed,
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v.extend([ExecSource::Live, ExecSource::Backfill].map(|x| x.describe(z)));
        // The off-hours queue: what happened to a queued order, why it expired, refusals.
        let queued = |text: &str| QueueStatus::Queued(QueuedInfo::parse_text(text).unwrap());
        v.extend(
            [
                queued("queued release_at=2026-11-05T09:29:00+08:00 day=20261105"),
                queued("queued release_at=2026-11-05T09:29:00+08:00 day=20261105 replaced"),
                QueueStatus::CanceledInQueue,
                QueueStatus::ExpiredInQueue { reason: String::new() },
                QueueStatus::ReleaseRejected { reason: String::new() },
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v.extend(["not_released_in_window", "no_release_window", "operator", ""].map(|r| describe_expiry_reason(r, z)));
        v.extend(QueueRefusal::ALL.map(|x| x.describe(z)));
        // The instrument master: boards, statuses, flags, how today stands, why there is none.
        v.extend(Board::ALL.iter().map(|x| x.describe(z)));
        v.extend(InstrumentStatus::ALL.iter().map(|x| x.describe(z)));
        v.extend(LimitSource::ALL.iter().map(|x| x.describe(z)));
        v.extend(DayStatus::ALL.iter().map(|x| x.describe(z)));
        v.extend(InstrumentPhase::ALL.iter().map(|x| x.describe(z)));
        v.extend(
            [
                TodayStatus::Ready,
                TodayStatus::NotStarted,
                TodayStatus::Pending,
                TodayStatus::Failed,
                TodayStatus::NonTrading,
                TodayStatus::Unknown,
            ]
            .map(|x| x.describe(z)),
        );
        v.extend(instrument_flag_labels(Flags(u16::MAX), z));
        v.extend((0..=6).map(|r| describe_instruments_result(r, z)));
        v.push(describe_instruments_outcome(1, 4004, z));
        v.extend(
            [
                ClientError::Io(std::sync::Arc::new(std::io::Error::other("x"))),
                ClientError::Tls(String::new()),
                ClientError::Wire(WireError::UnknownType(0)),
                ClientError::Timeout("x"),
                ClientError::Closed,
                ClientError::Config(String::new()),
            ]
            .iter()
            .map(|x| x.describe(z)),
        );
        v
    }

    /// The sentences the SDK makes of refusals of risk control ([`RiskRefusal::describe`]), each
    /// kind with its figures, as the notifications and the order list show them.
    fn sdk_risk_refusals() -> Vec<String> {
        let refusals = [
            (
                5015,
                "risk: day_limit ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00",
            ),
            (
                5016,
                "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000",
            ),
            (
                5017,
                "release: risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0",
            ),
            (
                5018,
                "risk: not_sellable market=cna symbol=600519 sellable=800 order=1200",
            ),
            (5019, "risk: market_order market=fx side=buy"),
            (6000, "risk engine not ready: baseline pending"),
            (6000, "risk engine not ready: market cna"),
            (6000, "risk engine error: wal"),
        ];
        let mut out: Vec<String> = refusals
            .iter()
            .filter_map(|(code, text)| RiskRefusal::parse(*code, text))
            .map(|r| r.describe(Lang::ZhCn))
            .collect();
        assert_eq!(out.len(), refusals.len());
        out.extend(RiskRefusalKind::ALL.map(|k| k.describe(Lang::ZhCn).to_string()));
        out
    }

    /// Short names of shares as the instrument master carries them.
    const INSTRUMENT_NAMES: [&str; 12] = [
        "贵州茅台",
        "万  科Ａ",
        "*ST美丽",
        "ST海王",
        "国华退",
        "C钶锐",
        "XD方盛制",
        "粤芯半导-U",
        "燧原科技-U",
        "宁德时代",
        "中芯国际",
        "平安银行",
    ];

    fn fonts() -> Fonts {
        Fonts::new(4096, AlphaFromCoverage::default(), definitions())
    }

    #[test]
    fn every_interface_character_is_in_the_embedded_fonts() {
        let mut fonts = fonts();
        let sans = FontId::proportional(14.0);
        let mono = FontId::monospace(14.0);
        let mut texts: Vec<&str> = ZH_CN.all().into_iter().chain(EN.all()).map(|(_, t)| t).collect();
        texts.extend(sdk_zh_cn_texts());
        let refusals = sdk_risk_refusals();
        texts.extend(refusals.iter().map(String::as_str));
        texts.extend(LANGUAGES.map(|(_, name)| name));
        // Shown as they are in both languages.
        texts.extend(AUTHOR_LINES);
        texts.push(COPYRIGHT);
        // Short names of the instrument master as the exchanges give them: full-width letters,
        // double spaces, prefixes and suffixes.
        texts.extend(INSTRUMENT_NAMES);
        // Drawn by egui itself: password mask and elision; the dot of the trade tab; the separators
        // of the tasks tab's lines; the brackets of an announcement's tag and the button that closes
        // its banner.
        texts.push("•…");
        texts.push("·、，（）×√≥≤");
        texts.push("【】");
        texts.push(crate::ui::announce_banner::CLOSE);
        let mut checked = 0;
        for text in &texts {
            for c in text.chars().filter(|c| !c.is_control()) {
                assert!(
                    fonts.has_glyph(&sans, c),
                    "{c:?} (U+{:04X}) from {text:?} is missing in Noto Sans SC",
                    c as u32
                );
                checked += 1;
            }
        }
        assert!(checked > 2_000, "only {checked} characters checked");
        for c in (0x20u8..0x7F).map(char::from) {
            assert!(fonts.has_glyph(&mono, c), "{c:?} missing in the monospace family");
        }
        // Non-ASCII in FIX text or Chinese in a monospace field falls back to Noto Sans SC.
        assert!(fonts.has_glyph(&mono, '撤'));
    }

    #[test]
    fn every_gb2312_character_is_in_the_embedded_font() {
        // A name of the instrument master shows whole when it stays in ASCII and GB2312, which the
        // service that builds the master counts names outside of.
        let mut fonts = fonts();
        let sans = FontId::proportional(14.0);
        let gb2312: Vec<char> = (0u32..=0xFFFF)
            .filter_map(char::from_u32)
            .filter(|c| is_gb2312(*c))
            .collect();
        assert_eq!(gb2312.len(), 7_445);
        let missing: Vec<String> = gb2312
            .iter()
            .filter(|c| !fonts.has_glyph(&sans, **c))
            .map(|c| format!("U+{:04X}", u32::from(*c)))
            .collect();
        assert!(missing.is_empty(), "missing in Noto Sans SC: {missing:?}");
        for name in INSTRUMENT_NAMES {
            assert!(!outside_gb2312(name), "{name}");
        }
        // A name with a character outside the font is counted where the master is built.
        assert!(outside_gb2312("镕基科技"));
    }

    #[test]
    fn cjk_glyphs_are_rasterised() {
        // The Chinese font has CFF outlines; laying out text must put coverage into the atlas.
        let mut fonts = fonts();
        let inked = |fonts: &Fonts| fonts.image().pixels.iter().filter(|p| p.a() > 0).count();
        let before = inked(&fonts);
        let _ = fonts.with_pixels_per_point(1.0).layout_no_wrap(
            "撤单成交".to_string(),
            FontId::proportional(20.0),
            Color32::WHITE,
        );
        let after_cjk = inked(&fonts);
        assert!(
            after_cjk > before + 100,
            "CJK glyphs drew {} pixels",
            after_cjk - before
        );
        let _ = fonts.with_pixels_per_point(1.0).layout_no_wrap(
            "35=8|150=0".to_string(),
            FontId::monospace(20.0),
            Color32::WHITE,
        );
        assert!(inked(&fonts) > after_cjk + 50);
    }
}
