//! Banners of system announcements, below the status bar: one for each announcement of `warning`
//! and above ([`Announcements::banners`]), a lasting one while it is in effect, an instant one,
//! which has no end, until it is closed; critical ones first in red, then the newest, at most
//! [`MAX_BANNERS`]. The others are summed up as `另有 n 则`, which opens the notifications tab,
//! where every announcement is listed in full. A banner shows the tag (`【公告】`), the text in the
//! interface language (the other language when it has none), when a lasting announcement is
//! expected to end (`预计 16:25 结束`, [`until`]) and `×`, which closes it as long as the App runs
//! ([`Announcements::dismiss`]). No dialog is opened, and without banners the panel is not drawn.
//!
//! The tag and the expected end are shared with the notifications tab, the status bar and the login
//! screen.

use egui::{Frame, Margin, RichText};
use kunlun_client::{Announcement, Lang};

use super::hint;
use crate::app::{Tab, TradingApp};
use crate::i18n::Texts;
use crate::model::announcements::{ms_of, Announcements, Key};
use crate::model::timefmt::{date_minute, now_us};
use crate::theme;

/// Banners shown at most; the others are counted.
pub(crate) const MAX_BANNERS: usize = 2;

/// The button that closes a banner (U+00D7, in the embedded GB2312 font).
pub(crate) const CLOSE: &str = "×";

/// The tag before an announcement's text: `【公告】`, `[Announcement] `.
pub(crate) fn tag(t: &Texts, lang: Lang) -> String {
    match lang {
        Lang::ZhCn => format!("【{}】", t.announce_tag),
        Lang::En => format!("[{}] ", t.announce_tag),
    }
}

/// The end `end_ms` of an announcement in `tz`: `16:25` on the day of `now_us`, `11/19 16:25` on
/// another day.
pub(crate) fn end_time(end_ms: i64, now_us: u64, tz: &str) -> String {
    let end = date_minute(u64::try_from(end_ms).unwrap_or(0).saturating_mul(1_000), tz);
    if end.len() != 16 {
        return end;
    }
    if date_minute(now_us, tz).get(..10) == end.get(..10) {
        end[11..].to_string()
    } else {
        end[5..].to_string()
    }
}

/// When a lasting announcement is expected to end (`预计 16:25 结束`); `None` for an instant one.
pub(crate) fn until(t: &Texts, tz: &str, a: &Announcement, now_us: u64) -> Option<String> {
    let end = a.end_ms.filter(|_| !a.is_flash())?;
    Some(t.announce_until.replace("{time}", &end_time(end, now_us, tz)))
}

/// One banner as drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Banner {
    /// The announcement's key, for closing it
    pub key: Key,
    /// [`tag`]
    pub tag: String,
    /// The text in the interface language, else in the other one
    pub text: String,
    /// [`until`]
    pub until: Option<String>,
    /// Drawn in red
    pub critical: bool,
}

/// The banners at `now_us` in `lang`, times in `tz`, at most [`MAX_BANNERS`], and the line that
/// counts the others (`另有 1 则`) when there are more.
pub(crate) fn banners(
    t: &Texts,
    lang: Lang,
    tz: &str,
    ann: &Announcements,
    now_us: u64,
) -> (Vec<Banner>, Option<String>) {
    let all = ann.banners(ms_of(now_us));
    let rows = all
        .iter()
        .take(MAX_BANNERS)
        .map(|a| Banner {
            key: a.key(),
            tag: tag(t, lang),
            text: a.text(lang).to_string(),
            until: until(t, tz, a, now_us),
            critical: a.sev.rank() >= 2,
        })
        .collect();
    let more = all.len().saturating_sub(MAX_BANNERS);
    (
        rows,
        (more > 0).then(|| t.announce_more.replace("{n}", &more.to_string())),
    )
}

/// Draws the banners below the status bar, when there are any: a click on `×` closes one, on the
/// count of the others opens the notifications tab.
pub fn show(app: &mut TradingApp, ctx: &egui::Context) {
    let t = app.t();
    let (rows, more) = banners(t, app.lang, &app.cfg.tz, &app.announcements, now_us());
    if rows.is_empty() {
        return;
    }
    let mut closed = None;
    let mut open_notices = false;
    egui::TopBottomPanel::top("announcements").show(ctx, |ui| {
        ui.add_space(2.0);
        for b in &rows {
            let (color, fill) = if b.critical {
                (theme::WARN, theme::ANNOUNCE_CRITICAL_BG)
            } else {
                (theme::PENDING, theme::ANNOUNCE_WARNING_BG)
            };
            Frame::new()
                .fill(fill)
                .inner_margin(Margin::symmetric(8, 4))
                .corner_radius(4.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&b.tag).strong().color(color));
                        ui.label(RichText::new(&b.text).strong());
                        if let Some(until) = &b.until {
                            hint(ui, until.as_str());
                        }
                        if ui.small_button(CLOSE).on_hover_text(t.announce_close).clicked() {
                            closed = Some(b.key.clone());
                        }
                    });
                });
            ui.add_space(2.0);
        }
        if let Some(more) = &more {
            if ui.link(more.as_str()).clicked() {
                open_notices = true;
            }
        }
    });
    if let Some(key) = closed {
        let held = app.announcements.dismiss(&key);
        tracing::info!(
            "gui.app: announce.closed id={} occ={} held={held}",
            key.0,
            key.1.as_deref().unwrap_or("-")
        );
    }
    if open_notices {
        app.tab = Tab::Notices;
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::AnnouncementSeverity;

    use super::*;
    use crate::i18n::{EN, ZH_CN};
    use crate::model::announcements::tests::{custom, ended, upgrade, START_MS, UPGRADE_EN, UPGRADE_ZH};

    const TZ: &str = "Asia/Shanghai";
    /// A minute after [`START_MS`] (16:20 in Shanghai), in microseconds.
    const NOW_US: u64 = (START_MS as u64 + 60_000) * 1_000;

    #[test]
    fn the_end_is_the_time_of_day_or_the_date_and_time() {
        assert_eq!(end_time(START_MS + 300_000, NOW_US, TZ), "16:25");
        assert_eq!(
            end_time(START_MS + 8 * 3_600_000, NOW_US, TZ),
            "11/19 00:20",
            "past midnight in Shanghai"
        );
        assert_eq!(end_time(START_MS + 300_000, NOW_US, "UTC"), "08:25");
        let a = upgrade(17, START_MS);
        assert_eq!(until(&ZH_CN, TZ, &a, NOW_US).as_deref(), Some("预计 16:25 结束"));
        assert_eq!(until(&EN, TZ, &a, NOW_US).as_deref(), Some("Until about 16:25"));
        let flash = custom(
            30,
            AnnouncementSeverity::Warning,
            START_MS,
            0,
            Some("五分钟后收盘。"),
            None,
        );
        assert_eq!(
            until(&ZH_CN, TZ, &flash, NOW_US),
            None,
            "an instant announcement has no end"
        );
        assert_eq!(
            (tag(&ZH_CN, Lang::ZhCn), tag(&EN, Lang::En)),
            ("【公告】".to_string(), "[Announcement] ".to_string())
        );
    }

    #[test]
    fn at_most_two_banners_are_shown_and_the_others_counted() {
        let mut ann = Announcements::default();
        let now = START_MS + 60_000;
        assert_eq!(banners(&ZH_CN, Lang::ZhCn, TZ, &ann, NOW_US), (Vec::new(), None));
        ann.on_wire(upgrade(17, START_MS), now);
        let (rows, more) = banners(&ZH_CN, Lang::ZhCn, TZ, &ann, NOW_US);
        assert_eq!(
            rows,
            [Banner {
                key: (17, None),
                tag: "【公告】".into(),
                text: UPGRADE_ZH.into(),
                until: Some("预计 16:25 结束".into()),
                critical: false
            }]
        );
        assert_eq!(more, None);
        // The language of the interface; the other one when it has none.
        assert_eq!(banners(&EN, Lang::En, TZ, &ann, NOW_US).0[0].text, UPGRADE_EN);
        ann.on_wire(
            custom(
                18,
                AnnouncementSeverity::Critical,
                START_MS,
                30,
                None,
                Some("Quotes are delayed."),
            ),
            now,
        );
        ann.on_wire(
            custom(
                19,
                AnnouncementSeverity::Warning,
                START_MS + 1_000,
                30,
                Some("行情服务暂时不稳定，正在处理。"),
                None,
            ),
            now,
        );
        ann.on_wire(
            custom(20, AnnouncementSeverity::Info, START_MS, 30, Some("一般消息"), None),
            now,
        );
        let (rows, more) = banners(&ZH_CN, Lang::ZhCn, TZ, &ann, NOW_US);
        assert_eq!(
            rows.iter()
                .map(|b| (b.key.0, b.text.as_str(), b.critical))
                .collect::<Vec<_>>(),
            [
                (18, "Quotes are delayed.", true),
                (19, "行情服务暂时不稳定，正在处理。", false),
            ]
        );
        assert_eq!(
            more.as_deref(),
            Some("另有 1 则"),
            "the maintenance notice is the third; info has none"
        );
        assert_eq!(banners(&EN, Lang::En, TZ, &ann, NOW_US).1.as_deref(), Some("1 more"));
        // An end takes its banner down; so does closing one; the end of the window takes the rest.
        ann.on_wire(
            ended(&custom(
                18,
                AnnouncementSeverity::Critical,
                START_MS,
                30,
                None,
                Some("Quotes are delayed."),
            )),
            now,
        );
        ann.dismiss(&(19, None));
        let (rows, more) = banners(&ZH_CN, Lang::ZhCn, TZ, &ann, NOW_US);
        assert_eq!(
            (rows.iter().map(|b| b.key.0).collect::<Vec<_>>(), more),
            (vec![17], None)
        );
        assert_eq!(
            banners(&ZH_CN, Lang::ZhCn, TZ, &ann, (START_MS as u64 + 300_000) * 1_000),
            (Vec::new(), None),
            "over at 16:25"
        );
    }

    #[test]
    fn an_instant_warning_has_a_banner_without_an_end_until_closed() {
        let mut ann = Announcements::default();
        let now = START_MS + 60_000;
        ann.on_wire(
            custom(
                30,
                AnnouncementSeverity::Info,
                START_MS,
                0,
                Some("今日提前收盘。"),
                None,
            ),
            now,
        );
        assert_eq!(
            banners(&ZH_CN, Lang::ZhCn, TZ, &ann, NOW_US),
            (Vec::new(), None),
            "info: none"
        );
        ann.on_wire(
            custom(
                31,
                AnnouncementSeverity::Warning,
                START_MS,
                0,
                Some("五分钟后收盘，请及时处理委托。"),
                None,
            ),
            now,
        );
        let shown = Banner {
            key: (31, None),
            tag: "【公告】".into(),
            text: "五分钟后收盘，请及时处理委托。".into(),
            until: None,
            critical: false,
        };
        assert_eq!(
            banners(&ZH_CN, Lang::ZhCn, TZ, &ann, NOW_US),
            (vec![shown.clone()], None)
        );
        let next_day = NOW_US + 24 * 3_600_000_000;
        assert_eq!(
            banners(&ZH_CN, Lang::ZhCn, TZ, &ann, next_day),
            (vec![shown], None),
            "no end of its own"
        );
        ann.dismiss(&(31, None));
        assert_eq!(banners(&ZH_CN, Lang::ZhCn, TZ, &ann, NOW_US), (Vec::new(), None));
    }
}
