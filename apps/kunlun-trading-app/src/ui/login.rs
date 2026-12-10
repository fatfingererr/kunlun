//! Login screen: while logged out the window shows, below the status bar, one block in its
//! middle ([`screen`]): the logo and the App's name above a card with the form ([`show`]). The form
//! has the account, with live validation, the masked password, and "Remember account and
//! password", which a successful login applies to the `.env` next to the executable
//! ([`crate::config::EnvStore`]); the box is disabled, saying why, where that file cannot be written. The server, its backup ports and
//! the CA certificate come from the connection settings ([`crate::config::ConnectionConfig`]); the
//! card does not show them (the status bar's light and the About window do, read only).
//!
//! Under the heading the card shows the latest maintenance notice received while it is in effect
//! (`最近的维护公告：系统维护升级中，预计 5 分钟后恢复。` with `预计 16:25 结束` below it,
//! [`maintenance_notice`]), also after the session ended, so that a login that fails during the
//! maintenance tells why.
//!
//! Above the button the card says what keeps a login from working ([`problem_notice`],
//! [`ca_notice`]): connection settings that cannot be used, which also disable the button; a CA
//! certificate that is missing or cannot be used, while the button stays usable and checks the
//! certificate again ([`crate::app::TradingApp::start_login`]); a CA certificate that ends soon, as a
//! hint. While logins pause after a certificate failure the button counts the seconds down. Below
//! the button is the outcome of the last try ([`failure_notice`]): a server certificate that cannot
//! be verified, or a server that cannot be reached, is explained with whom to contact and the SDK's
//! text in small type; a rejected login shows the localised reason, the reject code with its slug,
//! and the server's English text. Each message that asks the user to contact the operator names the
//! log file, with a link under it (`打开日志目录`) that shows the file in the file manager, selected
//! where the system can, so that it can be sent to the operator ([`crate::ui::reveal_file`]).
//!
//! Under the card, in small type, a line says what the App is for (learning, research and
//! simulation; not investment advice), with a link below it that opens the About window, which holds
//! the whole disclaimer ([`disclaimer_line`]).

use std::path::Path;

use chrono::{DateTime, Utc};
use egui::{Align, Button, Checkbox, Frame, Grid, Label, Layout, Rect, RichText, ScrollArea, TextEdit, Ui, UiBuilder};
use kunlun_client::{ClientError, Lang};
use kunlun_common::tls_inspect::InspectError;

use super::announce_banner::until;
use super::{centered_row, error, error_summary, field_error, hint, logo};
use crate::app::{Conn, TradingApp};
use crate::config::{ports_text, CaCheck, CaFault, ConnProblem};
use crate::i18n::Texts;
use crate::model::announcements::{ms_of, Announcements};
use crate::model::input::parse_account;
use crate::model::timefmt::{date_minute, now_us};
use crate::theme;

/// Width of the card's contents; the card adds its margins.
pub(crate) const CARD_WIDTH: f32 = 400.0;

/// Inner margin of the card.
const CARD_MARGIN: f32 = 20.0;

/// Size of the logo above the card.
const LOGO_SIZE: f32 = 56.0;

/// Size of the App's name under the logo.
const NAME_SIZE: f32 = 22.0;

/// A message of the login card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    /// The message
    pub text: String,
    /// Whether it stops the login (red); a hint otherwise
    pub stops: bool,
    /// Whether the log file is named below it
    pub with_log: bool,
}

/// A time of a certificate in `tz`: `2027/01/31 23:59`.
pub(crate) fn cert_time(at: DateTime<Utc>, tz: &str) -> String {
    date_minute(u64::try_from(at.timestamp_micros()).unwrap_or(0), tz)
}

/// What the card says about connection settings that cannot be used.
pub(crate) fn problem_notice(t: &Texts, p: &ConnProblem) -> Notice {
    let file = p
        .file
        .as_deref()
        .map_or_else(|| t.login_conn_env.to_string(), |f| f.display().to_string());
    Notice {
        text: t.login_conn_invalid.replace("{file}", &file).replace("{key}", &p.what),
        stops: true,
        with_log: true,
    }
}

/// Why the CA certificate file cannot be used, times in `tz`.
pub(crate) fn fault_text(t: &Texts, fault: &CaFault, tz: &str) -> String {
    match fault {
        CaFault::Unreadable(e) => t.ca_fault_unreadable.replace("{err}", e),
        CaFault::Inspect(InspectError::PrivateKey) => t.ca_fault_private_key.to_string(),
        CaFault::Inspect(e) => t.ca_fault_not_certificate.replace("{err}", &e.to_string()),
        CaFault::NotCa { subject } => t.ca_fault_not_ca.replace("{subject}", subject),
        CaFault::NotYetValid { not_before } => t.ca_fault_not_yet_valid.replace("{date}", &cert_time(*not_before, tz)),
    }
}

/// What the card says about the CA certificate as `check` found it, times in `tz`; `None` while it
/// is usable and does not end soon. A missing certificate is named by its file alone: the user only
/// has to put `ca.pem` back into the App's folder, so the log file is not named.
pub(crate) fn ca_notice(t: &Texts, check: &CaCheck, tz: &str) -> Option<Notice> {
    let (text, stops, with_log) = match check {
        CaCheck::Usable { expiring: false, .. } => {
            return None;
        }
        CaCheck::Usable { not_after, .. } => (
            t.login_ca_expiring.replace("{date}", &cert_time(*not_after, tz)),
            false,
            false,
        ),
        CaCheck::Missing => (t.login_ca_missing.to_string(), true, false),
        CaCheck::Unusable { path, fault } => (
            t.login_ca_unusable
                .replace("{path}", &path.display().to_string())
                .replace("{reason}", &fault_text(t, fault, tz)),
            true,
            true,
        ),
        CaCheck::Expired { not_after, .. } => (
            t.login_ca_expired.replace("{date}", &cert_time(*not_after, tz)),
            true,
            false,
        ),
    };
    Some(Notice { text, stops, with_log })
}

/// What the card says about a login that ended with `e`, when it is a certificate failure or a
/// server that cannot be reached at `addr` and its `backup_ports`; `None` for the other errors.
pub(crate) fn failure_notice(t: &Texts, e: &ClientError, addr: &str, backup_ports: &[u16]) -> Option<Notice> {
    match e {
        ClientError::Tls(_) => Some(Notice {
            text: t.login_tls_failed.to_string(),
            stops: true,
            with_log: true,
        }),
        ClientError::Io(_) | ClientError::Timeout(_) => {
            let text = if backup_ports.is_empty() {
                t.login_unreachable_alone.replace("{addr}", addr)
            } else {
                t.login_unreachable
                    .replace("{addr}", addr)
                    .replace("{ports}", &ports_text(backup_ports))
            };
            Some(Notice {
                text,
                stops: true,
                with_log: false,
            })
        }
        _ => None,
    }
}

/// The latest maintenance notice in effect at `now_us`, in `lang`, times in `tz`:
/// `最近的维护公告：{text}` and when it is expected to end; `None` without one.
pub(crate) fn maintenance_notice(
    t: &Texts,
    lang: Lang,
    tz: &str,
    ann: &Announcements,
    now_us: u64,
) -> Option<(String, Option<String>)> {
    let a = ann.maintenance(ms_of(now_us))?;
    Some((
        t.announce_last_maintenance.replace("{text}", a.text(lang)),
        until(t, tz, a, now_us),
    ))
}

/// Whether the login button can be pressed at `now` (unix microseconds): a valid account, connection
/// settings that can be used, and no pause after a certificate failure. A CA certificate that cannot
/// be used leaves it usable: the login checks the certificate again first.
pub(crate) fn ready(app: &TradingApp, now: u64) -> bool {
    parse_account(&app.login.account).is_ok()
        && app.cfg.connection.problem.is_none()
        && app.cooldown_left_s(now).is_none()
}

/// The line that names the log file `log`.
pub(crate) fn log_line(t: &Texts, log: Option<&Path>) -> String {
    t.login_log_path.replace(
        "{log}",
        &log.map_or_else(|| t.log_file_none.to_string(), |p| p.display().to_string()),
    )
}

/// How the login card names the log file: the line with its path, whether there is a file to show
/// (the link that opens its folder), and why the last try to open the folder failed.
struct LogLine<'a> {
    text: &'a str,
    file: bool,
    open_failed: Option<String>,
}

/// Draws `notice`, with the log file line below it when it names the log and, when there is a log
/// file, a link under that which shows it in the file manager, so that it can be sent to the
/// operator. Returns whether the link was clicked.
fn notice(ui: &mut Ui, t: &Texts, notice: &Notice, log: &LogLine) -> bool {
    let color = if notice.stops { theme::WARN } else { theme::PENDING };
    ui.label(RichText::new(&notice.text).color(color));
    if !notice.with_log {
        return false;
    }
    ui.add(Label::new(RichText::new(log.text).small().color(theme::HINT)).selectable(true));
    if !log.file {
        return false;
    }
    let clicked = ui.link(RichText::new(t.login_log_open).small()).clicked();
    if let Some(reason) = &log.open_failed {
        error(ui, t.login_log_open_failed.replace("{reason}", reason));
    }
    clicked
}

/// Draws the login screen in `ui` (the central panel): the logo, the App's name (a host's brand in
/// their place when it set one) and the card with the form, the block centred both ways. egui places a block by its top, so the block is placed by
/// its height in the last frame: drawn for the first time it is invisible for that frame, and one
/// whose height changed (an error shown or gone) is centred again in the next frame, which is asked
/// for. A window too low for the block scrolls it.
pub fn screen(app: &mut TradingApp, ui: &mut Ui) {
    let id = ui.id().with("login_block");
    let last: Option<f32> = ui.ctx().data(|d| d.get_temp(id));
    let room = ui.available_height();
    ScrollArea::vertical()
        .id_salt("login")
        .auto_shrink(false)
        .show(ui, |ui| {
            let card = Frame::window(ui.style()).inner_margin(CARD_MARGIN);
            let width = CARD_WIDTH + card.total_margin().sum().x;
            let left = ((ui.available_width() - width) / 2.0).max(0.0);
            let top = last.map_or(0.0, |height| ((room - height) / 2.0).max(0.0));
            let origin = ui.cursor().min + egui::vec2(left, top);
            let place = Rect::from_min_size(origin, egui::vec2(width, f32::INFINITY));
            let block = ui.scope_builder(
                UiBuilder::new().max_rect(place).layout(Layout::top_down(Align::Center)),
                |ui| {
                    if last.is_none() {
                        ui.set_invisible();
                    }
                    let name = match &app.brand {
                        Some(brand) => {
                            logo::show_png(ui, LOGO_SIZE, "host_logo", brand.logo_png);
                            brand.name.clone()
                        }
                        None => {
                            logo::show(ui, LOGO_SIZE);
                            app.t().app_title.to_string()
                        }
                    };
                    ui.add_space(4.0);
                    ui.label(RichText::new(name).size(NAME_SIZE).strong());
                    ui.add_space(12.0);
                    card.show(ui, |ui| {
                        ui.set_width(CARD_WIDTH);
                        ui.with_layout(Layout::top_down(Align::Min), |ui| show(app, ui));
                    });
                    ui.add_space(8.0);
                    if disclaimer_line(ui, app.t()) {
                        app.about_open = true;
                    }
                },
            );
            let height = block.response.rect.height();
            if last.is_none_or(|h| (h - height).abs() > 0.5) {
                ui.ctx().data_mut(|d| d.insert_temp(id, height));
                ui.ctx().request_repaint();
            }
        });
}

/// Draws the line under the card: what the App is for, in small grey type, and below it the link
/// to the whole disclaimer. Returns whether the link was clicked, which opens the About window.
fn disclaimer_line(ui: &mut Ui, t: &Texts) -> bool {
    hint(ui, t.login_disclaimer);
    ui.link(RichText::new(t.login_disclaimer_link).small()).clicked()
}

/// Draws the login form: its heading, the fields, what keeps a login from working, the button and
/// the outcome of the last try.
pub fn show(app: &mut TradingApp, ui: &mut Ui) {
    let t = app.t();
    let lang = app.lang;
    let connecting = matches!(app.conn, Conn::Connecting(_));
    let now = now_us();
    let cooldown = app.cooldown_left_s(now);
    let c = &app.cfg.connection;
    let problem = c.problem.as_ref().map(|p| problem_notice(t, p));
    // A CA certificate is only worth a word while the settings can be used at all.
    let ca = if problem.is_none() {
        ca_notice(t, &c.ca, &app.cfg.tz)
    } else {
        None
    };
    let failure = app
        .login
        .error
        .as_ref()
        .and_then(|e| failure_notice(t, e, &c.addr, &c.backup_ports));
    let log_text = log_line(t, app.log_file.as_deref());
    let log = LogLine {
        text: &log_text,
        file: app.log_file.is_some(),
        open_failed: app.login.log_open_failed.clone(),
    };
    let mut open_log = false;
    let maintenance = maintenance_notice(t, lang, &app.cfg.tz, &app.announcements, now);
    ui.vertical_centered(|ui| {
        ui.heading(t.login_heading);
    });
    ui.add_space(10.0);
    if let Some((text, end)) = maintenance {
        ui.label(RichText::new(text).color(theme::PENDING));
        if let Some(end) = end {
            hint(ui, end);
        }
        ui.add_space(8.0);
    }

    let can_remember = app.cfg.env_store.can_save();
    let form = &mut app.login;
    let account = parse_account(&form.account);
    let mut submit = false;
    ui.add_enabled_ui(!connecting, |ui| {
        Grid::new("login").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label(t.login_account);
            ui.vertical(|ui| {
                ui.add(
                    TextEdit::singleline(&mut form.account)
                        .char_limit(11)
                        .hint_text("A0010000001")
                        .desired_width(f32::INFINITY),
                );
                if let Err(e) = &account {
                    if !form.account.trim().is_empty() {
                        error(ui, field_error(t, *e));
                    }
                }
            });
            ui.end_row();

            ui.label(t.login_password);
            let pw = ui.add(
                TextEdit::singleline(&mut form.password)
                    .password(true)
                    .desired_width(f32::INFINITY),
            );
            if pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit = true;
            }
            ui.end_row();

            ui.label("");
            let remember = ui.add_enabled(can_remember, Checkbox::new(&mut form.remember, t.login_remember));
            if can_remember {
                remember.on_hover_text(t.login_remember_hint);
            } else {
                remember.on_disabled_hover_text(t.login_remember_unavailable);
            }
            ui.end_row();
        });
    });
    ui.add_space(10.0);
    for n in problem.iter().chain(ca.iter()) {
        open_log |= notice(ui, t, n, &log);
        ui.add_space(6.0);
    }

    let can_press = ready(app, now);
    if connecting {
        let cancel = centered_row(ui, "login_connecting", |ui| {
            ui.spinner();
            ui.label(t.login_connecting);
            ui.button(t.login_cancel).clicked()
        });
        if cancel {
            app.cancel_login();
        }
    } else {
        // As wide as the card, one and a half rows high; a button places its text by the layout.
        let size = egui::vec2(ui.available_width(), 1.5 * ui.spacing().interact_size.y);
        let label = cooldown.map_or_else(
            || t.login_button.to_string(),
            |s| t.login_cooldown.replace("{s}", &s.to_string()),
        );
        let button = Button::new(RichText::new(label).strong()).min_size(size);
        if ui
            .vertical_centered(|ui| ui.add_enabled(can_press, button).clicked())
            .inner
        {
            submit = true;
        }
    }
    if submit && can_press && !connecting {
        app.start_login();
    }

    if let Some(e) = &app.login.error {
        ui.add_space(8.0);
        match &failure {
            Some(n) => {
                open_log |= notice(ui, t, n, &log);
                hint(ui, e.to_string());
            }
            None => {
                ui.label(
                    RichText::new(format!("{}: {}", t.login_failed, error_summary(lang, e)))
                        .color(theme::WARN)
                        .strong(),
                );
                if let ClientError::LoginRejected { code, text } = e {
                    ui.label(format!("{}: {}", t.login_code, super::code_label(*code)));
                    ui.label(format!("{}: {text}", t.login_server_text));
                } else {
                    hint(ui, e.to_string());
                }
            }
        }
    }
    if open_log {
        app.open_log_folder();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::i18n::{EN, ZH_CN};

    const TZ: &str = "Asia/Shanghai";

    fn at(rfc3339: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(rfc3339).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn the_card_says_why_the_ca_certificate_cannot_be_used() {
        let end = at("2027-01-31T15:59:59Z");
        let path = PathBuf::from("C:\\kunlun\\certs\\ca.pem");
        let usable = |expiring| CaCheck::Usable {
            path: path.clone(),
            subject: "CN=kunlun gateway CA".into(),
            not_after: end,
            expiring,
        };
        assert_eq!(ca_notice(&ZH_CN, &usable(false), TZ), None, "nothing to say");
        let soon = ca_notice(&ZH_CN, &usable(true), TZ).unwrap();
        assert_eq!(
            soon,
            Notice {
                text: "CA 证书将于 2027/01/31 23:59 到期，请提前联系管理员。".into(),
                stops: false,
                with_log: false
            },
            "a hint only"
        );
        // A missing certificate: its file name only, without the log file.
        let missing = ca_notice(&ZH_CN, &CaCheck::Missing, TZ).unwrap();
        assert_eq!(
            missing,
            Notice {
                text: "无法登录：目录下找不到连接服务器所需的证书文件 (ca.pem)".into(),
                stops: true,
                with_log: false
            }
        );
        assert_eq!(
            ca_notice(&EN, &CaCheck::Missing, TZ).unwrap().text,
            "Cannot log in: the certificate file needed to connect to the server (ca.pem) is not in the App's folder"
        );
        let expired = ca_notice(
            &ZH_CN,
            &CaCheck::Expired {
                path: path.clone(),
                not_after: end,
            },
            TZ,
        )
        .unwrap();
        assert_eq!(
            (expired.text.as_str(), expired.stops, expired.with_log),
            (
                "CA 证书已于 2027/01/31 23:59 过期，无法连接服务器。请联系管理员索取新的证书。",
                true,
                false
            )
        );
        let unusable = |fault| {
            ca_notice(
                &ZH_CN,
                &CaCheck::Unusable {
                    path: path.clone(),
                    fault,
                },
                TZ,
            )
            .unwrap()
        };
        let n = unusable(CaFault::NotCa {
            subject: "CN=gateway-host".into(),
        });
        assert_eq!(
            n.text,
            "CA 证书文件无法使用（C:\\kunlun\\certs\\ca.pem）：CN=gateway-host 不是 CA 证书。请联系管理员。"
        );
        assert!(n.stops && n.with_log);
        assert!(unusable(CaFault::Inspect(InspectError::PrivateKey))
            .text
            .contains("：文件含有私钥，不是 CA 证书。"));
        assert!(unusable(CaFault::Inspect(InspectError::NoCertificate))
            .text
            .contains("：不是 PEM 格式的证书（no CERTIFICATE block found）。"));
        assert!(unusable(CaFault::Unreadable("denied".into()))
            .text
            .contains("：无法读取文件（denied）。"));
        assert!(unusable(CaFault::NotYetValid {
            not_before: at("2026-12-01T00:00:00Z")
        })
        .text
        .contains("：证书自 2026/12/01 08:00 起才生效。"));
    }

    #[test]
    fn the_card_shows_the_latest_maintenance_notice_while_it_lasts() {
        use crate::model::announcements::tests::{ended, upgrade, with, START_MS, UPGRADE_EN, UPGRADE_ZH};
        let at = |minutes: i64| ((START_MS + minutes * 60_000) as u64) * 1_000;
        let mut ann = Announcements::default();
        assert_eq!(maintenance_notice(&ZH_CN, Lang::ZhCn, TZ, &ann, at(1)), None);
        let a = upgrade(17, START_MS);
        ann.on_wire(a.clone(), START_MS + 60_000);
        // The session ended: the notice stays for the login screen.
        ann.clear();
        assert_eq!(
            maintenance_notice(&ZH_CN, Lang::ZhCn, TZ, &ann, at(1)),
            Some((
                format!("最近的维护公告：{UPGRADE_ZH}"),
                Some("预计 16:25 结束".to_string())
            ))
        );
        assert_eq!(
            maintenance_notice(&EN, Lang::En, TZ, &ann, at(1)),
            Some((
                format!("Last maintenance notice: {UPGRADE_EN}"),
                Some("Until about 16:25".to_string())
            ))
        );
        // A text in one language only is shown in either.
        let mut zh_only = Announcements::default();
        zh_only.on_wire(with(&a, |w| w.texts.en = None), START_MS + 60_000);
        assert_eq!(
            maintenance_notice(&EN, Lang::En, TZ, &zh_only, at(1)).map(|n| n.0),
            Some(format!("Last maintenance notice: {UPGRADE_ZH}"))
        );
        // Not after its end, nor once its tombstone came.
        assert_eq!(maintenance_notice(&ZH_CN, Lang::ZhCn, TZ, &ann, at(5)), None);
        ann.on_wire(ended(&a), START_MS + 120_000);
        assert_eq!(maintenance_notice(&ZH_CN, Lang::ZhCn, TZ, &ann, at(2)), None);
        // An instant maintenance warning has no end: never one in effect.
        let instant = with(&upgrade(18, START_MS), |w| {
            w.flash = true;
            w.end_ms = None;
        });
        ann.on_wire(instant, START_MS + 120_000);
        assert_eq!(maintenance_notice(&ZH_CN, Lang::ZhCn, TZ, &ann, at(2)), None);
    }

    #[test]
    fn the_card_says_what_stops_the_login_and_names_the_log() {
        let p = ConnProblem {
            file: Some(PathBuf::from("C:\\kunlun\\connection.env")),
            what: "KUNLUN_GATEWAY_ADDR".into(),
        };
        assert_eq!(
            problem_notice(&ZH_CN, &p),
            Notice {
                text: "连接设置无效（C:\\kunlun\\connection.env：KUNLUN_GATEWAY_ADDR）。请联系管理员重新安装。".into(),
                stops: true,
                with_log: true
            }
        );
        let env = ConnProblem {
            file: None,
            what: "KUNLUN_TLS_CA".into(),
        };
        assert_eq!(problem_notice(&EN, &env).text, "The connection settings are not valid (environment variable: KUNLUN_TLS_CA). Contact your operator to install the App again.");
        // A certificate failure and a server out of reach; other errors are shown as they were.
        let tls = failure_notice(
            &ZH_CN,
            &ClientError::Tls("TLS handshake failed: invalid peer certificate: UnknownIssuer".into()),
            "100.64.0.7:8888",
            &[8889, 8890],
        )
        .unwrap();
        assert_eq!(
            (tls.text.as_str(), tls.with_log),
            (
                "无法验证服务器证书：CA 证书与服务器不符，或服务器证书已过期。请联系管理员。",
                true
            )
        );
        let io = ClientError::Io(Arc::new(std::io::Error::from(std::io::ErrorKind::ConnectionRefused)));
        let far = failure_notice(&ZH_CN, &io, "100.64.0.7:8888", &[8889, 8890]).unwrap();
        assert_eq!(far.text, "无法连接服务器 100.64.0.7:8888（含备用端口 8889,8890）。请检查网络（例如 VPN 等网络）后再试；持续发生请联系管理员。");
        assert!(!far.with_log);
        assert_eq!(failure_notice(&EN, &ClientError::Timeout("login response"), "h:1", &[]).unwrap().text, "Cannot connect to the server h:1. Check the network (for example a VPN or similar network) and try again; contact your operator if it persists.");
        assert_eq!(
            failure_notice(
                &EN,
                &ClientError::LoginRejected {
                    code: 2200,
                    text: "bad".into()
                },
                "h:1",
                &[]
            ),
            None
        );
        assert_eq!(failure_notice(&EN, &ClientError::Closed, "h:1", &[]), None);
        // The log file, or that none is written.
        assert_eq!(
            log_line(&ZH_CN, Some(Path::new("C:\\kunlun\\logs\\a.log"))),
            "日志：C:\\kunlun\\logs\\a.log"
        );
        assert_eq!(log_line(&EN, None), "Log: not written");
    }
}
