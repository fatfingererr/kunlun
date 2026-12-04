//! The About window, opened from the settings menu in the status bar or from the link under the
//! login card, [`ABOUT_WIDTH`] wide. From top to bottom, each section after the first below a
//! separator ([`window`]):
//!
//! - the App's name and its logo, centred, above a table about the App ([`identity_rows`]): its
//!   version (`版本` `v0.2.1`), the commit, build date and target it was built from (`构建`
//!   `fd4a5fc，2026-12-04，x86_64-pc-windows-msvc`), the author, Twitter and the issue tracker, the
//!   copyright notice, the license, the license of the embedded fonts and the file of the
//!   third-party licenses;
//! - the connection settings, read only ([`connection_table`]);
//! - the update ([`update`]);
//! - the disclaimer ([`disclaimer`]), at the bottom.
//!
//! Both tables ([`table`]) are striped, with two columns: the label in small grey type, the value in
//! small type beside it, selectable and wrapped at the window's edge. Their label columns are as
//! wide as the widest label of both ([`label_width`]), so the values of the two tables line up.
//! The values that are the same in both languages (the author's, the copyright notice, the fonts'
//! license, the third-party file) are constants of this module, not in the text tables. No value is
//! a link.
//!
//! The connection table has the server address (`服务器` `100.64.0.7:8888`), the certificate file
//! the last check found usable, its name and when it ends (`凭证证书` `<path>`, `凭证名称`
//! `CN=…`, `凭证到期` `2027/06/30 23:59`; `Cert file`, `Cert name` and `Cert expires` in English:
//! "CA" says little to most users), and the connection file the settings come from (`连接设置`
//! `<path>`). Below the table, centred, is what the login card says about connection settings that
//! cannot be used or about the certificate.
//!
//! The update section ([`update`]) has the "Check for updates" button, which counts down instead
//! while logins and checks pause after a certificate failure, and one line per status:
//! checking, up to date, a newer version (its version, its download size and the Download button,
//! disabled with the reason when downloads are not possible; release notes a release may carry are
//! not shown), the download's progress bar with Cancel, retrying after a lost connection,
//! verifying, ready to install ([`ready`]: "Restart and install", which opens the dialog of
//! [`super::install`], and "Install at next start"), or why the last check or download failed.
//!
//! The disclaimer ([`disclaimer`]) has a heading and five numbered points in small type, left
//! aligned: simulation only, not investment advice, provided as is under the MIT License, not for
//! other people's money or a regulated business, and no affiliation with exchanges, data providers
//! or financial institutions of the same name. Its box scrolls when the points are taller than
//! [`DISCLAIMER_HEIGHT`].

use egui::{Align, Button, Grid, Label, Layout, ProgressBar, RichText, ScrollArea, TextStyle, Ui, WidgetText};
use kunlun_common::wire::update::ReleaseSummary;

use super::login::{ca_notice, cert_time, problem_notice};
use super::{centered_row, error, hint, logo};
use crate::app::TradingApp;
use crate::build_info;
use crate::config::{CaCheck, FileOrigin};
use crate::i18n::Texts;
use crate::model::timefmt::now_us;
use crate::theme;
use crate::update::{Blocker, UpdateFailure, UpdateStatus};

/// The author.
pub const AUTHOR: &str = "Ricky Wang";

/// The author's Twitter account.
pub const TWITTER: &str = "@fatfingererr";

/// Where problems are reported.
pub const ISSUES: &str = "https://github.com/fatfingererr/kunlun/issues";

/// The copyright notice of the App, as the repository's LICENSE states it. The table shows it
/// without its leading `Copyright `, which is the row's label.
pub const COPYRIGHT: &str = "Copyright (c) 2026 Ruei-Ci Wang (Ricky Wang) and kunlun contributors";

/// The license of the embedded fonts.
pub const FONT_LICENSE: &str = "SIL Open Font License 1.1";

/// The file of the third-party licenses, in the App's folder.
pub const THIRD_PARTY_FILE: &str = "licenses/THIRD_PARTY_LICENSES.html";

/// The values of the table about the App that are the same in both languages, for the check that
/// the embedded fonts draw them.
#[cfg(test)]
pub const AS_IS: [&str; 6] = [AUTHOR, TWITTER, ISSUES, COPYRIGHT, FONT_LICENSE, THIRD_PARTY_FILE];

/// Width of the window's contents.
const ABOUT_WIDTH: f32 = 400.0;

/// Size of the logo under the App's name.
const LOGO_SIZE: f32 = 64.0;

/// Height of the disclaimer's points beyond which their box scrolls.
const DISCLAIMER_HEIGHT: f32 = 150.0;

/// What a button of the update section asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateAction {
    Check,
    Download,
    Cancel,
    InstallNow,
    InstallLater,
}

/// Draws the About window while it is open; the button in its title bar closes it.
pub fn window(app: &mut TradingApp, ctx: &egui::Context) {
    if !app.about_open {
        return;
    }
    let t = app.t();
    let mut open = true;
    let mut action = None;
    egui::Window::new(t.about_title)
        .id(egui::Id::new("about"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(ABOUT_WIDTH);
            let identity = identity_rows(t);
            let connection = connection_table(t, app);
            let labels = identity.iter().chain(&connection.rows).map(|(label, _)| *label);
            let label_width = label_width(ui, labels);
            ui.vertical_centered(|ui| {
                ui.heading(t.app_title);
                ui.add_space(4.0);
                logo::show(ui, LOGO_SIZE);
                ui.add_space(4.0);
                table(ui, "about_identity", label_width, &identity);
                ui.separator();
                table(ui, "about_connection", label_width, &connection.rows);
                for (text, problem) in &connection.notices {
                    let color = if *problem { theme::WARN } else { theme::HINT };
                    selectable(ui, RichText::new(text).small().color(color));
                }
                ui.separator();
                action = update(ui, t, app);
                ui.separator();
                disclaimer(ui, t);
            });
        });
    match action {
        Some(UpdateAction::Check) => app.check_for_update(),
        Some(UpdateAction::Download) => {
            // A refused download keeps its button disabled with the reason; nothing else to do.
            let _ = app.download_update();
        }
        Some(UpdateAction::Cancel) => app.cancel_update_download(),
        Some(UpdateAction::InstallNow) => app.ask_install(),
        Some(UpdateAction::InstallLater) => app.install_later(),
        None => {}
    }
    if !open {
        app.about_open = false;
    }
}

/// The rows of the table about the App, `(label, value)` from top to bottom: version, build, author,
/// Twitter, issues, copyright, license, embedded fonts, third-party licenses.
pub(crate) fn identity_rows(t: &Texts) -> Vec<(&'static str, String)> {
    vec![
        (t.about_version, build_info::version_text()),
        (t.about_build, build_info::about_line(t.about_build_value)),
        (t.about_author, AUTHOR.to_string()),
        (t.about_twitter, TWITTER.to_string()),
        (t.about_issues, ISSUES.to_string()),
        (
            t.about_copyright,
            COPYRIGHT.strip_prefix("Copyright ").unwrap_or(COPYRIGHT).to_string(),
        ),
        (t.about_license, t.about_license_value.to_string()),
        (t.about_fonts, FONT_LICENSE.to_string()),
        (t.about_third_party, THIRD_PARTY_FILE.to_string()),
    ]
}

/// Width of the widest of `labels` in the type of the tables' labels.
fn label_width<'a>(ui: &Ui, labels: impl Iterator<Item = &'a str>) -> f32 {
    let font = TextStyle::Small.resolve(ui.style());
    labels
        .map(|label| {
            ui.painter()
                .layout_no_wrap(label.to_string(), font.clone(), theme::HINT)
                .size()
                .x
        })
        .fold(0.0, f32::max)
}

/// A striped table of `(label, value)` rows: the labels in small grey type in a column at least
/// `label_width` wide, the values in small type beside them, selectable and wrapped at the window's
/// edge.
fn table(ui: &mut Ui, id_salt: &str, label_width: f32, rows: &[(&'static str, String)]) {
    Grid::new(id_salt)
        .num_columns(2)
        .striped(true)
        .min_col_width(label_width)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for (label, value) in rows {
                ui.label(RichText::new(*label).small().color(theme::HINT));
                ui.add(Label::new(RichText::new(value).small()).selectable(true).wrap());
                ui.end_row();
            }
        });
}

/// The disclaimer's five points, in order.
pub(crate) fn disclaimer_points(t: &Texts) -> [&'static str; 5] {
    [
        t.disclaimer_simulation,
        t.disclaimer_advice,
        t.disclaimer_as_is,
        t.disclaimer_regulated,
        t.disclaimer_affiliation,
    ]
}

/// The disclaimer: its heading, then its points left aligned in small type, in a box that scrolls
/// once they are taller than [`DISCLAIMER_HEIGHT`].
fn disclaimer(ui: &mut Ui, t: &Texts) {
    ui.label(RichText::new(t.about_disclaimer).strong());
    ui.add_space(2.0);
    ScrollArea::vertical()
        .id_salt("about_disclaimer")
        .max_height(DISCLAIMER_HEIGHT)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                for point in disclaimer_points(t) {
                    selectable(ui, RichText::new(point).small());
                    ui.add_space(2.0);
                }
            });
        });
}

/// A label whose text can be selected and copied.
fn selectable(ui: &mut Ui, text: impl Into<WidgetText>) {
    ui.add(Label::new(text).selectable(true));
}

/// The connection section, read only: the rows of its table and the notices below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionTable {
    /// `(label, value)`, top to bottom: the server; the certificate's file, name and end when the
    /// check found it usable; the connection file
    pub rows: Vec<(&'static str, String)>,
    /// `(text, problem)`: what is wrong with the connection settings, else what the login card says
    /// about the certificate; a problem is drawn in the warning colour
    pub notices: Vec<(String, bool)>,
}

/// The connection section's table and notices ([`ConnectionTable`]).
pub(crate) fn connection_table(t: &Texts, app: &TradingApp) -> ConnectionTable {
    let c = &app.cfg.connection;
    let mut rows = vec![(t.about_server, c.addr.clone())];
    let mut notices = Vec::new();
    if let Some(p) = &c.problem {
        notices.push((problem_notice(t, p).text, true));
    } else {
        if let CaCheck::Usable {
            path,
            subject,
            not_after,
            ..
        } = &c.ca
        {
            rows.push((t.about_cert, path.display().to_string()));
            rows.push((t.about_cert_name, subject.clone()));
            rows.push((t.about_cert_expiry, cert_time(*not_after, &app.cfg.tz)));
        }
        if let Some(n) = ca_notice(t, &c.ca, &app.cfg.tz) {
            notices.push((n.text, n.stops));
        }
    }
    let file = c
        .file
        .as_deref()
        .map_or_else(|| t.none.to_string(), |p| p.display().to_string());
    let file = if c.origin == FileOrigin::Defaults {
        t.about_connection_defaults.replace("{file}", &file)
    } else {
        file
    };
    rows.push((t.about_connection, file));
    ConnectionTable { rows, notices }
}

/// The update section; returns the button pressed. Rows of several widgets are centred by
/// [`centered_row`], each under a salt of its own.
fn update(ui: &mut Ui, t: &Texts, app: &TradingApp) -> Option<UpdateAction> {
    let updater = &app.updater;
    let status = updater.status();
    let mut action = None;
    let cooldown = app.cooldown_left_s(now_us());
    centered_row(ui, "update_status", |ui| {
        let label = cooldown.map_or_else(
            || t.update_check.to_string(),
            |s| t.update_check_cooldown.replace("{s}", &s.to_string()),
        );
        if ui
            .add_enabled(updater.can_check() && cooldown.is_none(), Button::new(label))
            .clicked()
        {
            action = Some(UpdateAction::Check);
        }
        match status {
            UpdateStatus::Idle | UpdateStatus::Failed { .. } => {}
            UpdateStatus::Checking => {
                ui.spinner();
                ui.label(t.update_checking);
            }
            UpdateStatus::UpToDate => {
                ui.label(RichText::new(t.update_latest).color(theme::OK));
            }
            UpdateStatus::Available(offer)
            | UpdateStatus::Downloading(offer)
            | UpdateStatus::Retrying { offer, .. }
            | UpdateStatus::Verifying(offer) => {
                ui.label(RichText::new(version_text(t, &offer.version.to_string())).strong());
            }
            UpdateStatus::Ready(version) => {
                ui.label(RichText::new(version_text(t, &version.to_string())).strong());
            }
        }
    });
    if !updater.platform_supported() {
        hint(ui, t.update_unsupported);
        return action;
    }
    match status {
        UpdateStatus::Available(offer) => {
            release(ui, t, offer);
            if download_button(ui, t, app) {
                action = Some(UpdateAction::Download);
            }
        }
        UpdateStatus::Downloading(_) => {
            let progress = updater.progress().unwrap_or_default();
            centered_row(ui, "update_progress", |ui| {
                let text = t.update_downloading.replace("{p}", &progress.percent().to_string());
                ui.add(ProgressBar::new(progress.fraction()).text(text).desired_width(280.0));
                if ui.button(t.update_cancel).clicked() {
                    action = Some(UpdateAction::Cancel);
                }
            });
            if progress.files > 0 {
                hint(
                    ui,
                    t.update_file
                        .replace("{i}", &progress.file.max(1).to_string())
                        .replace("{n}", &progress.files.to_string()),
                );
            }
        }
        UpdateStatus::Retrying { attempt, of, .. } => {
            centered_row(ui, "update_retrying", |ui| {
                ui.spinner();
                ui.label(
                    t.update_retrying
                        .replace("{n}", &attempt.to_string())
                        .replace("{max}", &of.to_string()),
                );
                if ui.button(t.update_cancel).clicked() {
                    action = Some(UpdateAction::Cancel);
                }
            });
        }
        UpdateStatus::Verifying(_) => {
            centered_row(ui, "update_verifying", |ui| {
                ui.spinner();
                ui.label(t.update_verifying);
            });
        }
        UpdateStatus::Ready(_) => {
            if let Some(picked) = ready(ui, t, app.install_deferred) {
                action = Some(picked);
            }
        }
        UpdateStatus::Failed { failure, offer } => {
            error(ui, t.update_failed.replace("{reason}", &failure_text(t, failure)));
            if let Some(offer) = offer {
                release(ui, t, offer);
                if download_button(ui, t, app) {
                    action = Some(UpdateAction::Download);
                }
            }
        }
        UpdateStatus::Idle | UpdateStatus::Checking | UpdateStatus::UpToDate => {}
    }
    action
}

/// `Version {v} is available` with `version`.
fn version_text(t: &Texts, version: &str) -> String {
    t.update_available.replace("{v}", version)
}

/// The download size of an offered release; its release notes are not shown.
fn release(ui: &mut Ui, t: &Texts, offer: &ReleaseSummary) {
    hint(ui, t.update_size.replace("{size}", &size_text(offer.total_bytes)));
}

/// The Download button, disabled with the reason below it when a download cannot start; returns
/// whether it was pressed.
fn download_button(ui: &mut Ui, t: &Texts, app: &TradingApp) -> bool {
    let blocker = app.download_blocker();
    let pressed = ui
        .add_enabled(blocker.is_none(), Button::new(t.update_download))
        .clicked();
    if let Some(blocker) = blocker {
        hint(ui, blocker_text(t, blocker));
    }
    pressed
}

/// The staged version, waiting to be installed, with the buttons that install it now or at the next
/// start; `deferred` once the next start was picked. Returns the button pressed.
fn ready(ui: &mut Ui, t: &Texts, deferred: bool) -> Option<UpdateAction> {
    ui.label(RichText::new(t.update_ready).color(theme::OK));
    let mut action = None;
    centered_row(ui, "update_ready", |ui| {
        if ui.button(RichText::new(t.update_install_now).strong()).clicked() {
            action = Some(UpdateAction::InstallNow);
        }
        if ui.add_enabled(!deferred, Button::new(t.update_install_later)).clicked() {
            action = Some(UpdateAction::InstallLater);
        }
    });
    if deferred {
        hint(ui, t.update_next_start);
    }
    action
}

/// Why a download cannot start.
pub(crate) fn blocker_text(t: &Texts, blocker: Blocker) -> &'static str {
    match blocker {
        Blocker::Platform => t.update_unsupported,
        Blocker::NoKeys => t.update_no_keys,
        Blocker::UnknownDir => t.update_no_dir,
        Blocker::ReadOnly => t.update_read_only,
        Blocker::OtherInstance => t.update_other_instance,
        Blocker::Connection => t.update_connection,
    }
}

/// Why the last check or download failed.
pub(crate) fn failure_text(t: &Texts, failure: &UpdateFailure) -> String {
    match failure {
        UpdateFailure::NotServed => t.update_err_not_served.to_string(),
        UpdateFailure::Unavailable => t.update_err_unavailable.to_string(),
        UpdateFailure::Busy => t.update_err_busy.to_string(),
        UpdateFailure::Server { code, slug } => t.update_err_server.replace("{slug}", &format!("{code} {slug}")),
        UpdateFailure::NoAnswer => t.update_err_no_answer.to_string(),
        UpdateFailure::Connection => t.update_err_connection.to_string(),
        UpdateFailure::Lost => t.update_err_lost.to_string(),
        UpdateFailure::Certificate => t.update_err_certificate.to_string(),
        UpdateFailure::Protocol => t.update_err_protocol.to_string(),
        UpdateFailure::SizeExceeded => t.update_err_size.to_string(),
        UpdateFailure::Security => t.update_err_security.to_string(),
        UpdateFailure::Corrupt => t.update_err_corrupt.to_string(),
        UpdateFailure::NoSpace { needed } => t.update_err_space.replace("{size}", &size_text(*needed)),
        UpdateFailure::Disk => t.update_err_disk.to_string(),
        UpdateFailure::Config => t.update_err_config.to_string(),
        UpdateFailure::Ca => t.update_err_ca.to_string(),
        UpdateFailure::Platform => t.update_unsupported.to_string(),
    }
}

/// A size in bytes for people: `12.3 MB` from one MiB on, else whole `KB` (at least 1).
pub(crate) fn size_text(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB {
        format!("{:.1} MB", bytes as f64 / MIB as f64)
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};

    #[test]
    fn the_disclaimer_lists_its_points_in_order_and_the_copyright_follows_the_license_file() {
        for t in [&EN, &ZH_CN] {
            let points = disclaimer_points(t);
            for (i, point) in points.iter().enumerate() {
                assert!(point.starts_with(&format!("{}. ", i + 1)), "{point:?}");
            }
        }
        assert!(disclaimer_points(&ZH_CN)[4].contains("昆仑银行"));
        let license = include_str!("../../../../LICENSE");
        assert!(
            license.lines().any(|l| l.trim_end() == COPYRIGHT),
            "LICENSE states {COPYRIGHT:?}"
        );
    }

    #[test]
    fn the_table_about_the_app_names_version_build_author_copyright_and_licenses() {
        let zh = identity_rows(&ZH_CN);
        let labels: Vec<&str> = zh.iter().map(|(label, _)| *label).collect();
        assert_eq!(
            labels,
            [
                "版本",
                "构建",
                "作者",
                "Twitter",
                "问题反馈",
                "版权",
                "许可证",
                "内嵌字体",
                "第三方许可证"
            ]
        );
        let values: Vec<&str> = zh.iter().map(|(_, value)| value.as_str()).collect();
        assert_eq!(values[0], format!("v{}", build_info::VERSION));
        assert_eq!(values[1], build_info::about_line("{commit}，{date}，{target}"));
        assert_eq!(
            values[2..],
            [
                "Ricky Wang",
                "@fatfingererr",
                "https://github.com/fatfingererr/kunlun/issues",
                "(c) 2026 Ruei-Ci Wang (Ricky Wang) and kunlun contributors",
                "MIT 许可证",
                "SIL Open Font License 1.1",
                "licenses/THIRD_PARTY_LICENSES.html",
            ]
        );
        let en = identity_rows(&EN);
        let labels: Vec<&str> = en.iter().map(|(label, _)| *label).collect();
        assert_eq!(
            labels,
            [
                "Version",
                "Build",
                "Author",
                "Twitter",
                "Issues",
                "Copyright",
                "License",
                "Embedded fonts",
                "Third-party licenses"
            ]
        );
        assert_eq!(en[1].1, build_info::about_line("{commit}, {date}, {target}"));
        assert_eq!(en[6].1, "MIT License");
        // Every value but the build line and the license is the same in both languages.
        for (i, ((_, z), (_, e))) in zh.iter().zip(&en).enumerate() {
            assert_eq!(z == e, i != 1 && i != 6, "row {i}: {z:?} / {e:?}");
        }
    }

    #[test]
    fn sizes_are_shown_in_kb_or_mb() {
        assert_eq!(size_text(0), "1 KB");
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(1024), "1 KB");
        assert_eq!(size_text(1025), "2 KB");
        assert_eq!(size_text(1024 * 1024), "1.0 MB");
        assert_eq!(size_text(12_900_000), "12.3 MB");
    }

    #[test]
    fn every_failure_and_blocker_has_a_text_in_both_languages() {
        let failures = [
            UpdateFailure::NotServed,
            UpdateFailure::Unavailable,
            UpdateFailure::Busy,
            UpdateFailure::Server {
                code: 9000,
                slug: "internal_error".into(),
            },
            UpdateFailure::NoAnswer,
            UpdateFailure::Connection,
            UpdateFailure::Lost,
            UpdateFailure::Certificate,
            UpdateFailure::Protocol,
            UpdateFailure::SizeExceeded,
            UpdateFailure::Security,
            UpdateFailure::Corrupt,
            UpdateFailure::NoSpace {
                needed: 30 * 1024 * 1024,
            },
            UpdateFailure::Disk,
            UpdateFailure::Config,
            UpdateFailure::Ca,
            UpdateFailure::Platform,
        ];
        for t in [&EN, &ZH_CN] {
            for f in &failures {
                let text = failure_text(t, f);
                assert!(!text.is_empty() && !text.contains('{'), "{f:?}: {text:?}");
            }
        }
        assert_eq!(
            failure_text(
                &ZH_CN,
                &UpdateFailure::Server {
                    code: 9000,
                    slug: "internal_error".into()
                }
            ),
            "服务器错误 9000 internal_error"
        );
        assert_eq!(
            failure_text(
                &EN,
                &UpdateFailure::NoSpace {
                    needed: 30 * 1024 * 1024
                }
            ),
            "not enough disk space; 30.0 MB needed"
        );
        assert_eq!(
            failure_text(&ZH_CN, &UpdateFailure::Config),
            "连接设置无效，请联系管理员"
        );
        assert_eq!(
            failure_text(&ZH_CN, &UpdateFailure::Ca),
            "CA 证书无法使用，请联系管理员"
        );
        assert_eq!(
            blocker_text(&ZH_CN, Blocker::ReadOnly),
            "请将程序目录移到可写入的位置后手动更新"
        );
        assert_eq!(blocker_text(&ZH_CN, Blocker::OtherInstance), "另一个程序实例正在运行");
        assert_eq!(
            blocker_text(&ZH_CN, Blocker::Connection),
            "连接设置或 CA 证书无法使用时不下载更新"
        );
        for b in [
            Blocker::Platform,
            Blocker::NoKeys,
            Blocker::UnknownDir,
            Blocker::ReadOnly,
            Blocker::OtherInstance,
            Blocker::Connection,
        ] {
            assert!(!blocker_text(&EN, b).is_empty());
        }
    }

    #[test]
    fn the_connection_table_shows_the_server_the_ca_and_the_file() {
        use crate::config::{AppConfig, ConnProblem, ConnectionConfig};

        let dir = tempfile::tempdir().unwrap();
        let ca_file = dir.path().join("certs").join("ca.pem");
        std::fs::create_dir_all(ca_file.parent().unwrap()).unwrap();
        let ca = kunlun_common::tls_cert::generate_ca("kunlun gateway CA test", 3650).unwrap();
        std::fs::write(&ca_file, &ca.cert_pem).unwrap();
        let ctx = egui::Context::default();
        let mut connection = ConnectionConfig::for_test("100.64.0.7:8888", &ca_file, &[8889, 8890]);
        connection.file = Some(dir.path().join("connection.env"));
        connection.origin = FileOrigin::ExeDir;
        let mut app = TradingApp::new(
            &ctx,
            AppConfig::for_test(|_| None, dir.path()).with_connection(connection),
            Default::default(),
            None,
        );
        app.lang = kunlun_client::Lang::ZhCn;
        let table = connection_table(&ZH_CN, &app);
        assert!(table.notices.is_empty(), "{table:?}");
        let labels: Vec<&str> = table.rows.iter().map(|(label, _)| *label).collect();
        assert_eq!(labels, ["服务器", "凭证证书", "凭证名称", "凭证到期", "连接设置"]);
        let values: Vec<&str> = table.rows.iter().map(|(_, value)| value.as_str()).collect();
        assert_eq!(values[0], "100.64.0.7:8888");
        assert_eq!(values[1], ca_file.display().to_string());
        assert_eq!(values[2], "CN=kunlun gateway CA test");
        // `YYYY/MM/DD HH:MM`, in the App's time zone.
        assert!(
            values[3].len() == 16 && values[3].as_bytes()[4] == b'/' && values[3].as_bytes()[13] == b':',
            "{}",
            values[3]
        );
        assert_eq!(values[4], dir.path().join("connection.env").display().to_string());

        // Without a CA certificate: no CA rows, what the login card says below the table; without a
        // connection file: the defaults.
        let missing = ConnectionConfig::for_test("100.64.0.7:8888", &dir.path().join("none.pem"), &[]);
        app.cfg.connection = ConnectionConfig {
            file: Some(dir.path().join("connection.env")),
            ..missing
        };
        let table = connection_table(&ZH_CN, &app);
        assert_eq!(
            table.rows,
            [
                ("服务器", "100.64.0.7:8888".to_string()),
                (
                    "连接设置",
                    format!("内置默认值（未找到 {}）", dir.path().join("connection.env").display())
                ),
            ]
        );
        assert_eq!(
            table.notices,
            [(
                "无法登录：目录下找不到连接服务器所需的证书文件 (ca.pem)".to_string(),
                true
            )]
        );
        // Settings that cannot be used are named instead of the CA certificate.
        app.cfg.connection.problem = Some(ConnProblem {
            file: Some(dir.path().join("connection.env")),
            what: "KUNLUN_GATEWAY_ADDR".into(),
        });
        let table = connection_table(&EN, &app);
        let labels: Vec<&str> = table.rows.iter().map(|(label, _)| *label).collect();
        assert_eq!(labels, ["Server", "Connection settings"]);
        assert_eq!(table.notices.len(), 1, "{table:?}");
        assert!(
            table.notices[0].1
                && table.notices[0]
                    .0
                    .starts_with("The connection settings are not valid ("),
            "{table:?}"
        );
    }
}
