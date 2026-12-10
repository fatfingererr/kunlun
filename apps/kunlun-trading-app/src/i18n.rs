//! Interface texts in English and Simplified Chinese.
//!
//! [`Texts`] has one field per text; [`EN`] and [`ZH_CN`] are struct literals, so a text
//! missing from either language is a compile error. Descriptions of reject codes, enum
//! values, connection states and SDK errors come from [`kunlun_client::i18n`]; this table
//! only holds the labels of the interface itself. Chinese uses mainland terminology.
//!
//! The language is switched at run time by picking the other table; nothing is cached.
//! [`LANGUAGES`] lists the languages for the settings menu, each named in its own language.
//! System log lines are not localised: they stay English, like the log file.

use kunlun_client::Lang;

macro_rules! texts {
    ($($(#[$attr:meta])* $field:ident),* $(,)?) => {
        /// Every interface label in one language.
        pub struct Texts {
            $($(#[$attr])* pub $field: &'static str,)*
        }

        impl Texts {
            /// Every text with its field name, in declaration order.
            #[cfg(test)]
            pub fn all(&self) -> Vec<(&'static str, &'static str)> {
                vec![$((stringify!($field), self.$field)),*]
            }
        }
    };
}

texts! {
    // General
    app_title, none, copy, close, colon, details, client_ref,
    // Tabs
    tab_orders,
    // The Reply tab is commented out of the tab bar.
    #[allow(dead_code)]
    tab_reports,
    tab_notices, tab_log,
    // Status bar
    status_logged_out, status_logging_in, status_server, status_account,
    logout,
    // The connection light before the round trip, and its hover
    link_good, link_slow, link_poor, link_unmeasured, link_rtt, link_legend,
    // Settings menu and the About window: the labels of its table about the App (and the values that
    // are translated: the build line and the license), and the labels of its read-only connection
    // table with the value of its last row when no connection file was found
    settings, language, about, about_title, about_version, about_build, about_build_value, about_author,
    about_twitter, about_issues, about_copyright, about_license, about_license_value, about_fonts,
    about_third_party, about_server, about_cert, about_cert_name, about_cert_expiry, about_connection,
    about_connection_defaults,
    // The disclaimer: its heading and its five points in the About window, and the login screen's
    // line with the link that opens them
    about_disclaimer, disclaimer_simulation, disclaimer_advice, disclaimer_as_is,
    disclaimer_regulated, disclaimer_affiliation, login_disclaimer, login_disclaimer_link,
    // Screenshots: the status bar's menu and the note on the last screenshot
    shot, shot_window, shot_chart, shot_save, shot_copied, shot_saved, shot_failed, shot_no_dir,
    shot_no_chart, shot_no_reply, shot_empty, shot_open_dir, shot_open_failed,
    // Updates, in the About window
    update_check, update_check_cooldown, update_checking, update_latest, update_available, update_size,
    update_download, update_downloading, update_file, update_cancel, update_retrying, update_verifying,
    update_ready, update_failed, update_unsupported, update_no_keys, update_read_only,
    update_other_instance, update_no_dir, update_connection,
    update_err_not_served, update_err_unavailable, update_err_busy, update_err_server,
    update_err_no_answer, update_err_connection, update_err_lost, update_err_certificate,
    update_err_protocol, update_err_size, update_err_security, update_err_corrupt, update_err_space,
    update_err_disk, update_err_config, update_err_ca,
    // Installing an update, and what it did
    update_install_now, update_install_later, update_later, update_install_prompt, update_open_orders,
    update_trading_hours, update_next_start, update_starting, update_start_failed, update_handoff_silent,
    update_updated, update_rolled_back, update_reason_old_app, update_reason_verify, update_reason_files,
    update_reason_start, update_reason_exited, update_reason_timeout, update_reason_interrupted,
    // Login
    login_heading, login_account, login_password, login_remember, login_remember_hint,
    login_remember_unavailable, login_button, login_cooldown, login_cancel,
    login_connecting, login_failed, login_code, login_server_text,
    // Login: what stops it, from the connection settings, the CA certificate or the last try
    login_conn_invalid, login_conn_env, login_ca_missing, login_ca_unusable, login_ca_expired,
    login_ca_expiring, login_tls_failed, login_unreachable, login_unreachable_alone, login_log_path,
    login_log_open, login_log_open_failed,
    // Why a CA certificate file cannot be used
    ca_fault_unreadable, ca_fault_private_key, ca_fault_not_certificate, ca_fault_not_ca,
    ca_fault_not_yet_valid,
    // Input errors
    err_required, err_account, err_price, err_price_positive, err_qty, err_lots, err_symbol,
    // New order
    order_heading, order_symbol, order_side, order_price, order_price_tick, order_hint_fx_price, order_qty,
    order_hint_fx_qty, order_submit, order_queued, send_failed, order_side_keys,
    // The arrows beside a price and the step between them
    price_up, price_down, price_step_hint, price_step_off,
    // The instrument finder: its button beside the symbol field, and its window
    find_button, find_button_hint, find_no_master, find_title, find_text_hint, find_all_boards, find_count,
    find_all_industries, find_without_industry, find_no_industries, find_col_name, find_col_industry,
    find_col_board, find_none,
    // Quantity shortcuts of the new order form
    qty_pct_base, qty_pct_no_plan, qty_pct_no_price,
    // The order windows' button that takes the mark as the price
    market_fill_hint,
    // Chart
    period_m1, period_m5, period_m15, period_m30, period_h1, period_h4, period_h8, period_d1,
    period_w1, period_mn1, chart_no_symbol, chart_loading, chart_empty, chart_trying, chart_retry_in,
    chart_prev_close, chart_volume, chart_days_loaded, chart_loading_more,
    chart_no_earlier,
    // Chart header controls, volume profile and volume tone
    chart_vp, chart_stick_right, chart_stick_right_hint, chart_price_zoom_hint,
    // The volume profile's parameters
    chart_vp_params, chart_vp_params_hint, chart_vp_params_title, chart_vp_left, chart_vp_left_hint,
    chart_vp_right, chart_vp_right_hint, chart_vp_rows, chart_vp_rows_hint, chart_vp_va_share,
    chart_vp_va_share_hint, chart_vp_row_width, chart_vp_row_width_hint, chart_vp_reset,
    chart_vp_reset_hint,
    chart_vp_segment, chart_vp_developing, chart_vp_bars,
    chart_vp_poc, chart_vp_va, chart_vp_none, chart_vp_no_pivot, chart_tone_ratio,
    chart_tone_heavy, chart_tone_light,
    // Replace and cancel
    replace_heading, cancel_heading, amend_target, amend_target_hint, amend_not_in_list, amend_new_price, amend_new_qty, replace_value_price,
    replace_value_qty,
    amend_send_replace, amend_send_cancel, replace_queued, cancel_queued,
    // A-share replace done by the window: cancel, then a new order
    amend_cancel_sent, amend_new_sent, amend_done, amend_busy, amend_no_price, amend_stop_filled,
    amend_stop_ended, amend_stop_rejected, amend_stop_timeout, amend_stop_nothing_left,
    amend_stop_not_sent, amend_stop_new_rejected,
    // Orders list
    orders_loading, orders_show_closed, orders_keyword, orders_empty, orders_no_match, orders_select_hint,
    orders_symbol_hint,
    orders_last_reject, col_order_id, col_client_order_id, col_market, col_side,
    col_price, col_qty, col_amount, col_avg_cost, col_status, ord_accepted, ord_partially_filled, ord_filled,
    ord_canceled, ord_queued, orders_release_at, orders_trading_day,
    col_updated, col_actions, action_cancel, action_replace, action_cancel_hint, action_replace_hint,
    action_cancel_pending, action_replace_pending, action_replace_selected,
    // Reports list
    reports_search, reports_search_hint, reports_kind, filter_all, kind_exec,
    kind_cancel_reject, reports_flagged_only, reports_page, reports_prev, reports_next,
    reports_matching, reports_empty, col_received, col_transact, col_reply_seq,
    col_exec_type, col_ord_status, col_last_fill, col_flags, flag_duplicate,
    flag_duplicate_tip, flag_resend_tip, flag_backfill_tip,
    // Report details
    detail_title, detail_raw, detail_server_text, detail_trading_day, detail_dedup_key,
    detail_reject_reason, detail_cxl_reason, detail_response_to, detail_orig_cl,
    detail_source, response_cancel, response_replace,
    // Notifications
    notice_reject, notice_order_rejected, notice_exec_rejected, notice_cancel_rejected,
    notice_replace_rejected, notice_undecodable, notice_disconnected, notice_release_at,
    notice_order, notice_code, notice_market, notice_time, notice_message, notice_copy_all,
    notice_copied, notice_empty, msg_new_order, msg_query, msg_target, msg_market, msg_bars, msg_other,
    // System announcements: the tag of the notifications and banners, an early end, the expected
    // end, the banners left out, the status bar's word on maintenance, closing a banner and the
    // login screen's maintenance notice
    announce_tag, announce_ended, announce_until, announce_more, announce_maintenance, announce_close,
    announce_last_maintenance,
    // System log
    log_follow, log_file, log_file_none, log_open_folder,
    // Positions and plan tabs: the tabs, their toolbars, the summary and status, the tables and
    // their hovers
    tab_positions, tab_plan, pos_add_target, pos_cash, pos_total_value, pos_exposure, pos_market_value,
    pos_equity, pos_day_pnl, pos_empty, plan_empty, pos_unavailable, pos_not_served, pos_timed_out,
    pos_targets_off,
    // Plan tab: the previous close the plan is worked out at, its header tip and its hover
    plan_col_prev_close, plan_prev_close_tip, plan_px_day, plan_px_market, plan_px_server, plan_px_master,
    plan_px_last_bar, plan_px_mark,
    // Funds tab: the trading limits per currency
    tab_funds, funds_empty,
    // The `设置` menu of a tab: the columns it shows
    cols_settings, cols_settings_hint, cols_fixed, cols_risk_only, cols_show_all, cols_summary, cols_table,
    // The 导出 menu right of a tab's 设置 and the sheet it exports
    export, export_hint, export_failed, export_too_large, export_subtitle, export_filters, export_with_closed, export_open_dir,
    pos_col_symbol, pos_col_qty, pos_col_avg_cost, pos_col_liq_cost, pos_col_last, pos_col_weight, pos_col_unrealized_prior,
    pos_col_realized_prior, pos_col_unrealized_day, pos_col_realized_day, pos_col_charges, pos_col_trading,
    pos_col_position_pnl_day, pos_col_position_pnl,
    pos_col_target, pos_col_target_amount, pos_col_target_qty, pos_col_traded, pos_col_traded_qty,
    pos_col_done, pos_col_working_rate, pos_col_aim_rate, pos_col_spread, pos_col_pnl_pct, pos_action_target, pos_action_open, pos_action_close,
    pos_class_cash, pos_class_margin, pos_class_short, pos_mark_forming, pos_mark_server,
    pos_tomorrow, pos_lots, pos_shares, pos_q_open, pos_sellable, pos_coverable, pos_working,
    pos_working_estimated, pos_avg_px, pos_server_value, pos_legs_unknown, pos_legs_partial,
    pos_round_since, pos_round_before_tracking, pos_round_closed, pos_round_ended, pos_round_prev,
    pos_target_day, pos_set_at, pos_prev_target, pos_note,
    pos_priced_at, pos_incl_working, pos_gap, pos_opposite,
    // Positions and plan tabs: the tips of the summary's labels and of the column headers
    pos_cash_tip, pos_total_value_tip, pos_value_tip, pos_equity_tip, pos_unrealized_prior_tip,
    pos_realized_prior_tip, pos_day_pnl_tip, pos_unrealized_day_tip, pos_realized_day_tip, pos_charges_tip,
    pos_trading_tip,
    pos_position_pnl_day_tip, pos_position_pnl_tip, pos_last_tip, pos_avg_cost_tip, pos_liq_cost_tip,
    pos_weight_tip, pos_spread_tip, pos_pnl_pct_tip, pos_exposure_tip, pos_working_rate_tip,
    pos_aim_rate_tip,
    // Positions and plan tabs: the max drawdown and recovery factor of the rows and of the summary,
    // the tips of their headers and labels, and the words of their hovers
    pos_col_mdd, pos_col_recovery, pos_mdd_tip, pos_recovery_tip, pos_mdd_account_tip,
    pos_recovery_account_tip, pos_dd_high, pos_dd_now, pos_dd_fall, pos_dd_prior, pos_dd_round_pnl,
    pos_dd_window_pnl, pos_dd_window_def, pos_dd_capital_note,
    pos_dd_pending, pos_dd_tiny,
    // Positions and plan tabs: the row buttons, the target dialog and the open and close order
    // windows
    pos_action_target_hint, pos_action_open_hint, pos_action_add_short_hint, pos_action_open_short_hint,
    pos_action_close_hint, pos_action_cover_hint,
    pos_cna_cash_only, pos_nothing_to_sell, pos_t1_tomorrow, pos_cover_working, pos_cover_odd_only, pos_dialog_open,
    pos_ticket_open, pos_add_target_hint, tgt_code_not_a_share,
    tgt_title, tgt_side, tgt_optional, tgt_note_too_long, tgt_preview, tgt_estimated, tgt_of_equity,
    tgt_traded, tgt_gap, tgt_after_working, tgt_last_change, tgt_waiting_price, tgt_over_equity,
    tgt_save, tgt_clear, tgt_cancel, tgt_saving, tgt_no_target, tgt_conflict, tgt_not_saved,
    tgt_unsupported, tgt_reason_market, tgt_reason_amount, tgt_reason_count,
    tkt_title_open, tkt_title_close,
    tkt_opposite, tkt_use_latest, tkt_amount, tkt_pct, tkt_order_amount, tkt_equals, tkt_of_equity,
    tkt_confirm, tkt_no_buy_target, tkt_no_sell_target, tkt_no_targets, tkt_target_reached, tkt_over_cash,
    tkt_over_cash_reduced, tkt_t1_unconfirmed, tkt_queue_hint, tkt_clamped, tkt_empty, tkt_zero,
    tkt_err_pct, tkt_cover_hint, tkt_add_short_hint, tkt_open_short_hint, tkt_cover_odd_lot,
    tkt_clamped_cover,
    // Plan and funds tabs: risk control (the plan tab's column groups, the risk columns and their
    // hovers, the funds tab's table of the limit pools) and the order windows' checks against it
    risk_group, target_group, risk_group_tip, target_group_tip, risk_col_ccy,
    risk_col_base, risk_col_lower, risk_col_upper, risk_col_range, risk_col_level, risk_range_tip,
    risk_level_tip,
    risk_limit, risk_used, risk_remaining, risk_synced, risk_waiting_sync, risk_shadow,
    risk_not_served, risk_unavailable, risk_timed_out, risk_unreadable, risk_market_off, risk_no_data,
    risk_none, risk_no_limit,
    risk_now, risk_engine_now, risk_working_buy, risk_working_sell, risk_set_as, risk_vs_base, risk_source,
    risk_source_default, risk_source_manager, risk_shares,
    risk_base_cash, risk_adj_margin, risk_adj_funding, risk_effective_base, risk_limit_set,
    risk_clamped, risk_markets, risk_previous_day,
    tkt_risk_day_limit, tkt_risk_above_upper, tkt_risk_below_lower, tkt_risk_not_sellable,
    tkt_risk_shadow,
    // Left panel: the trade and tasks tabs, the tasks tab's cards and the notices of tasks
    side_trade, side_trade_hint, side_tasks, task_empty, task_off, task_loading, task_unavailable,
    task_timed_out, task_unreadable, task_eval_header, task_refreshed, task_col_goal, task_col_today,
    task_col_now, task_col_left, task_deadline, task_days_left,
    task_eval_line, task_eval_unmet, task_eval_close, task_eval_mark, task_eval_cost_approx,
    task_eval_late, task_met_pending, task_revision, task_created, task_prev,
    task_changed_badge, task_symbol_hint, task_closed_group, task_ended,
    task_notice_new, task_notice_achieved, task_notice_missed, task_no_position, task_no_price,
    task_no_figures, task_qty_tip, task_created_by,
    // The instrument master (商品档): the column of code and name, the status bar, the new order
    // form's search and hints
    col_instrument, inst_status, inst_latest, inst_updating, inst_trading_day, inst_status_loading, inst_status_failed, inst_saved_hint,
    inst_reload_hint, inst_published, inst_rows, inst_last_error, inst_search_hint, inst_not_listed,
    inst_no_match, inst_unsupported, inst_outside,
}

/// Short weekday names, Monday first, for the status bar clock.
pub fn weekdays(lang: Lang) -> &'static [&'static str; 7] {
    match lang {
        Lang::En => &["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
        Lang::ZhCn => &["一", "二", "三", "四", "五", "六", "日"],
    }
}

/// English.
pub const EN: Texts = Texts {
    app_title: "Kunlun Trading Terminal",
    none: "—",
    copy: "Copy",
    close: "Close",
    colon: ": ",
    details: "Details",
    client_ref: "client_ref",

    tab_orders: "Orders",
    tab_reports: "Reply",
    tab_notices: "Notifications",
    tab_log: "System",

    status_logged_out: "Not logged in",
    status_logging_in: "Logging in…",
    status_server: "Server: {addr}",
    status_account: "Account",
    logout: "Log out",

    link_good: "Connection smooth",
    link_slow: "Connection slow",
    link_poor: "Connection very slow",
    link_unmeasured: "Round trip not measured yet",
    link_rtt: "Heartbeat round trip {rtt}",
    link_legend: "Green < 100 ms · yellow 100–300 ms · red ≥ 300 ms or not connected · grey not measured yet",

    settings: "Settings",
    language: "Language",
    about: "About…",
    about_title: "About",
    about_version: "Version",
    about_build: "Build",
    about_build_value: "{commit}, {date}, {target}",
    about_author: "Author",
    about_twitter: "Twitter",
    about_issues: "Issues",
    about_copyright: "Copyright",
    about_license: "License",
    about_license_value: "MIT License",
    about_fonts: "Embedded fonts",
    about_third_party: "Third-party licenses",
    about_server: "Server",
    about_cert: "Cert file",
    about_cert_name: "Cert name",
    about_cert_expiry: "Cert expires",
    about_connection: "Connection settings",
    about_connection_defaults: "Built-in defaults ({file} not found)",
    about_disclaimer: "Disclaimer",
    disclaimer_simulation: "1. For learning, research and simulation only. The matching engines are simulators: the App connects to no real broker or exchange, and no real trade is made.",
    disclaimer_advice: "2. Not investment advice. Prices, bars, profit and loss and risk figures may be delayed, wrong or incomplete.",
    disclaimer_as_is: "3. Provided \"as is\" under the MIT License, without warranty of any kind; the authors and contributors are not liable for any loss.",
    disclaimer_regulated: "4. Not for managing other people's money or running a regulated business. Whoever adapts it for live trading or offers it as a service must obtain the licenses and market-data permissions required.",
    disclaimer_affiliation: "5. Not affiliated with any exchange, data provider or financial institution, including those of the same name such as Bank of Kunlun.",
    login_disclaimer: "For learning, research and simulation only; not investment advice.",
    login_disclaimer_link: "Disclaimer",
    shot: "Screenshot",
    shot_window: "Whole app",
    shot_chart: "Price chart",
    shot_save: "Save",
    shot_copied: "Copied to the clipboard",
    shot_saved: "Saved {file}",
    shot_failed: "Screenshot failed: {reason}",
    shot_no_dir: "the program's directory is unknown",
    shot_no_chart: "the price chart is not shown",
    shot_no_reply: "the window sent no image",
    shot_empty: "the image taken is empty",
    shot_open_dir: "Open the save folder",
    shot_open_failed: "Could not open the save folder: {reason}",

    update_check: "Check for updates",
    update_check_cooldown: "Check for updates (again in {s} s)",
    update_checking: "Checking…",
    update_latest: "You have the latest version",
    update_available: "Version {v} is available",
    update_size: "Download size: {size}",
    update_download: "Download",
    update_downloading: "Downloading {p}%",
    update_file: "File {i} of {n}",
    update_cancel: "Cancel",
    update_retrying: "Connection lost; trying again ({n} of {max})",
    update_verifying: "Verifying…",
    update_ready: "Ready to install",
    update_failed: "Update failed: {reason}",
    update_unsupported: "Online updates are not available on this system",
    update_no_keys: "This build has no update keys; download new versions by hand",
    update_read_only: "Move the program folder to a writable location, then update by hand",
    update_other_instance: "Another instance of the program is running",
    update_no_dir: "The program folder cannot be determined",
    update_connection: "Updates are not downloaded while the connection settings or the CA certificate cannot be used",
    update_err_not_served: "the server does not offer updates",
    update_err_unavailable: "the update service is not available; try again later",
    update_err_busy: "too many downloads at the moment; try again later",
    update_err_server: "server error {slug}",
    update_err_no_answer: "the server closed the connection without an answer; it may not offer updates yet",
    update_err_connection: "cannot reach the server",
    update_err_lost: "the connection was lost; Download continues where it stopped",
    update_err_certificate: "the server certificate cannot be verified",
    update_err_protocol: "the server's answer is not valid",
    update_err_size: "the server sent more data than the file holds; the download stopped",
    update_err_security: "security check failed: the update is not signed by a trusted key; the download was deleted",
    update_err_corrupt: "a downloaded file failed its check twice; the download was deleted",
    update_err_space: "not enough disk space; {size} needed",
    update_err_disk: "the downloaded files cannot be written",
    update_err_config: "the connection settings are not valid; contact your operator",
    update_err_ca: "the CA certificate cannot be used; contact your operator",
    update_install_now: "Restart and install",
    update_install_later: "Install at next start",
    update_later: "Later",
    update_install_prompt: "Install version {v}?",
    update_open_orders: "{n} open orders stay on the server and are not canceled; log in again after the restart.",
    update_trading_hours: "The A-share market is in its trading hours: no order can be sent or canceled until you have logged in again.",
    update_next_start: "The new version will be installed at the next start",
    update_starting: "Starting the installer…",
    update_start_failed: "The installer did not start: {reason}",
    update_handoff_silent: "the installer did not answer within 5 seconds",
    update_updated: "Updated from {from} to {to}",
    update_rolled_back: "The update to {to} failed and {from} was restored: {reason}",
    update_reason_old_app: "the program did not end within 60 seconds",
    update_reason_verify: "the downloaded files failed their check",
    update_reason_files: "the program files could not be replaced",
    update_reason_start: "the new version could not be started",
    update_reason_exited: "the new version ended right after it started",
    update_reason_timeout: "the new version did not finish starting within 30 seconds",
    update_reason_interrupted: "the installation was interrupted",

    login_heading: "Log in",
    login_account: "Account",
    login_password: "Password",
    login_remember: "Remember account and password",
    login_remember_hint: "After a successful login, the account and password are saved in plain text to .env in the App's folder: anyone who can read that file can log in. Untick it and the saved password is removed at the next successful login.",
    login_remember_unavailable: "The settings file is not in the App's folder, so the account and password cannot be saved.",
    login_button: "Log in",
    login_cooldown: "Log in (again in {s} s)",
    login_cancel: "Cancel",
    login_connecting: "Connecting and logging in…",
    login_failed: "Login failed",
    login_code: "Code",
    login_server_text: "Server text",
    login_conn_invalid: "The connection settings are not valid ({file}: {key}). Contact your operator to install the App again.",
    login_conn_env: "environment variable",
    login_ca_missing: "Cannot log in: the certificate file needed to connect to the server (ca.pem) is not in the App's folder",
    login_ca_unusable: "The CA certificate file cannot be used ({path}): {reason}. Contact your operator.",
    login_ca_expired: "The CA certificate expired on {date}; the server cannot be reached. Contact your operator for a new certificate.",
    login_ca_expiring: "The CA certificate expires on {date}; contact your operator in good time.",
    login_tls_failed: "The server certificate cannot be verified: the CA certificate does not match the server, or the server certificate has expired. Contact your operator.",
    login_unreachable: "Cannot connect to the server {addr} (backup ports {ports} included). Check the network (for example a VPN or similar network) and try again; contact your operator if it persists.",
    login_unreachable_alone: "Cannot connect to the server {addr}. Check the network (for example a VPN or similar network) and try again; contact your operator if it persists.",
    login_log_path: "Log: {log}",
    login_log_open: "Open the log folder",
    login_log_open_failed: "Could not open the log folder: {reason}",
    ca_fault_unreadable: "the file cannot be read ({err})",
    ca_fault_private_key: "the file holds a private key, not a CA certificate",
    ca_fault_not_certificate: "not a PEM certificate ({err})",
    ca_fault_not_ca: "{subject} is not a CA certificate",
    ca_fault_not_yet_valid: "the certificate is valid only from {date}",

    err_required: "Required",
    err_account: "Must be 4 letters or digits followed by 7 digits",
    err_price: "Not a valid decimal number",
    err_price_positive: "Must be greater than 0",
    err_qty: "Must be a whole number greater than 0",
    err_lots: "Must be a whole number greater than 0",
    err_symbol: "1–16 printable ASCII characters without = or |",

    order_heading: "New order",
    order_symbol: "Symbol",
    order_side: "Side",
    order_price: "Price",
    order_price_tick: "Not on the 0.01 price tick; the order would be rejected",
    order_hint_fx_price: "FX prices usually have 5 decimals (3 for JPY pairs)",
    order_qty: "Quantity",
    order_hint_fx_qty: "In units of the base currency",
    order_submit: "Send order",
    order_queued: "Order sent",
    send_failed: "Not sent",
    order_side_keys: "Keys: L buys, S sells",
    price_up: "Raise the price by one step",
    price_down: "Lower the price by one step",
    price_step_hint: "How much the arrows move the price: from {min} to {max}, kept for each market",
    price_step_off: "Enter a symbol and a price first",
    find_button: "Find",
    find_button_hint: "Look up a symbol by industry, board, code or name",
    find_no_master: "The instrument master is not loaded yet",
    find_title: "Find an instrument",
    find_text_hint: "Code or name",
    find_all_boards: "All boards",
    find_count: "{n} found",
    find_all_industries: "All industries",
    find_without_industry: "Not classified",
    find_no_industries: "The server has sent no industries",
    find_col_name: "Name",
    find_col_industry: "Industry",
    find_col_board: "Board",
    find_none: "Nothing fits",
    qty_pct_base: "Of today's plan target quantity, {n} lots, rounded down",
    qty_pct_no_plan: "No plan for this symbol today",
    qty_pct_no_price: "No mark to work out the target quantity",

    market_fill_hint: "Put the mark into the price field",

    period_m1: "M1",
    period_m5: "M5",
    period_m15: "M15",
    period_m30: "M30",
    period_h1: "H1",
    period_h4: "H4",
    period_h8: "H8",
    period_d1: "D1",
    period_w1: "W1",
    period_mn1: "MN1",
    chart_no_symbol: "Enter an A-share symbol in the new order form to see its bars",
    chart_loading: "Loading bars…",
    chart_empty: "No bars on this day yet",
    chart_trying: "Trying to load price data…",
    chart_retry_in: "retrying in {s} s",
    chart_prev_close: "Prev close",
    chart_volume: "Vol",
    chart_days_loaded: "Days loaded",
    chart_loading_more: "Loading…",
    chart_no_earlier: "No earlier data",
    chart_vp: "Volume profile",
    chart_stick_right: "Stick right",
    chart_stick_right_hint: "While ticked, a chart moved away from the newest bar goes back once it has not moved for 3 seconds; the number of days and the price zoom stay, and prices moved up or down too unless it was more than 5% of its width back. The mouse wheel zooms with the right edge kept",
    chart_price_zoom_hint: "Drag up or down to zoom the prices: from the upper half, up shows fewer prices and down more; from the lower half the other way round. Double-click to fit them to the bars again",
    chart_vp_params: "Parameters",
    chart_vp_params_hint: "Change the volume profile's parameters",
    chart_vp_params_title: "Indicator parameters",
    chart_vp_left: "Pivot - left length",
    chart_vp_left_hint: "A swing high (low) needs a higher high (lower low) than this many bars before it; more bars give fewer swing points and longer segments",
    chart_vp_right: "Pivot - right length",
    chart_vp_right_hint: "A swing point also needs this many bars after it, so it is known that many bars later; more bars confirm it later and give fewer swing points",
    chart_vp_rows: "Volume profile - rows",
    chart_vp_rows_hint: "Rows a segment's price range is cut into (one row per tick when it has fewer ticks)",
    chart_vp_va_share: "Volume profile - value area width",
    chart_vp_va_share_hint: "Share of a segment's volume the value area holds, grown from the point of control (POC)",
    chart_vp_row_width: "Volume profile - POC width share",
    chart_vp_row_width_hint: "Length of a segment's fullest row in percent of the segment's width; changes the drawing only",
    chart_vp_reset: "Reset",
    chart_vp_reset_hint: "Back to the values of the settings (.env)",
    chart_vp_segment: "Segment",
    chart_vp_developing: "Developing",
    chart_vp_bars: "bars",
    chart_vp_poc: "POC",
    chart_vp_va: "VA",
    chart_vp_none: "no profile",
    chart_vp_no_pivot: "Not enough bars for a pivot yet",
    chart_tone_ratio: "Vol/MA",
    chart_tone_heavy: "Heavy",
    chart_tone_light: "Light",

    replace_heading: "Replace Order",
    cancel_heading: "Cancel Order",
    amend_target: "Order ID",
    amend_target_hint: "Click an order ID in the order list",
    amend_not_in_list: "Not in the order list",
    amend_new_price: "Change price",
    amend_new_qty: "Change quantity",
    replace_value_price: "New price",
    replace_value_qty: "New quantity",
    amend_send_replace: "Send replace",
    amend_send_cancel: "Send cancel",
    replace_queued: "Replace sent",
    cancel_queued: "Cancel sent",
    amend_cancel_sent: "Replacing: cancel sent, waiting for the confirmation…",
    amend_new_sent: "Replacing: cancelled, new order sent ({order})",
    amend_done: "Replaced: new order ID {id}",
    amend_busy: "A replace is in progress",
    amend_no_price: "The order has no limit price to send again",
    amend_stop_filled: "The order filled completely; no new order was sent",
    amend_stop_ended: "The order ended ({status}); no new order was sent",
    amend_stop_rejected: "The cancel was rejected; no new order was sent",
    amend_stop_timeout: "The cancel was not confirmed within 15 s; no new order was sent",
    amend_stop_nothing_left: "Nothing left after what filled; no new order was sent",
    amend_stop_not_sent: "Cancelled, but the new order was not sent",
    amend_stop_new_rejected: "Cancelled, but the new order was rejected",

    orders_loading: "Querying…",
    orders_show_closed: "Closed",
    orders_keyword: "Keyword",
    orders_empty: "No orders",
    orders_no_match: "No order matches the filters",
    orders_select_hint: "Click to fill in the replace and cancel panels",
    orders_symbol_hint: "Click to fill in the new order form",
    orders_last_reject: "Last rejection",
    col_order_id: "order_id",
    col_client_order_id: "Order ID",
    col_market: "Market",
    col_side: "Side",
    col_price: "Price",
    col_qty: "Qty (filled/total)",
    col_amount: "Filled amount",
    col_avg_cost: "Avg fill price",
    col_status: "Status",
    ord_accepted: "Accepted",
    ord_partially_filled: "Partially filled",
    ord_filled: "Filled",
    ord_canceled: "Canceled",
    ord_queued: "Queued",
    orders_release_at: "To be sent at",
    orders_trading_day: " (trading day {day})",
    col_updated: "Time",
    col_actions: "Actions",
    action_cancel: "Cancel",
    action_replace: "Replace",
    action_cancel_hint: "Cancel the order",
    action_replace_hint: "Replace: fill the replace and cancel panels with the order",
    action_cancel_pending: "Cancel sent, waiting for the answer",
    action_replace_pending: "Replace sent, waiting for the answer",
    action_replace_selected: "In the replace panel",

    reports_search: "Search",
    reports_search_hint: "Symbol, IDs or FIX text",
    reports_kind: "Message",
    filter_all: "All",
    kind_exec: "Execution report (35=8)",
    kind_cancel_reject: "Cancel reject (35=9)",
    reports_flagged_only: "Only duplicate, 43=Y or backfill",
    reports_page: "Page",
    reports_prev: "Previous",
    reports_next: "Next",
    reports_matching: "Matching",
    reports_empty: "No reports",
    col_received: "Received",
    col_transact: "Transact time (60)",
    col_reply_seq: "reply_seq",
    col_exec_type: "Exec type (150)",
    col_ord_status: "Order status (39)",
    col_last_fill: "Last fill",
    col_flags: "Flags",
    flag_duplicate: "Duplicate",
    flag_duplicate_tip: "Same (49, 56, 34) and trading day as an earlier report",
    flag_resend_tip: "43=Y: resent by the order service",
    flag_backfill_tip: "Recovered after a reconnect",

    detail_title: "Report details",
    detail_raw: "Raw FIX (SOH shown as |)",
    detail_server_text: "Server text (58)",
    detail_trading_day: "Trading day",
    detail_dedup_key: "Dedup key (49, 56, 34)",
    detail_reject_reason: "Reject reason (103)",
    detail_cxl_reason: "Cancel reject reason (102)",
    detail_response_to: "Response to (434)",
    detail_orig_cl: "Original order ID (41)",
    detail_source: "Source",
    response_cancel: "Cancel",
    response_replace: "Replace",

    notice_reject: "Request rejected",
    notice_order_rejected: "Order rejected",
    notice_exec_rejected: "Order rejected by the order service",
    notice_cancel_rejected: "Cancel rejected",
    notice_replace_rejected: "Replace rejected",
    notice_undecodable: "A message could not be decoded",
    notice_disconnected: "Disconnected",
    notice_release_at: "to be sent at {time}",
    notice_order: "Order",
    notice_code: "Code",
    notice_market: "Market",
    notice_time: "Time",
    notice_message: "Message",
    notice_copy_all: "Copy all",
    notice_copied: "Rows copied: {n}",
    notice_empty: "No notifications",
    msg_new_order: "New order",
    msg_query: "Query",
    msg_target: "Target",
    msg_market: "Market data",
    msg_bars: "Bars",
    msg_other: "Other",

    announce_tag: "Announcement",
    announce_ended: "Ended",
    announce_until: "Until about {time}",
    announce_more: "{n} more",
    announce_maintenance: "Under maintenance",
    announce_close: "Close",
    announce_last_maintenance: "Last maintenance notice: {text}",

    log_follow: "Stick to bottom",
    log_file: "Log file",
    log_file_none: "not written",
    log_open_folder: "Open folder",

    tab_positions: "Positions",
    tab_plan: "Plan",
    pos_add_target: "+ Target",
    pos_cash: "Funds",
    pos_total_value: "Market value",
    pos_exposure: "Exposure",
    pos_market_value: "Value",
    pos_equity: "Equity",
    pos_day_pnl: "Baseline P&L",
    pos_empty: "No positions",
    plan_empty: "No plans",
    pos_unavailable: "Position service unavailable",
    pos_not_served: "The server does not provide positions",
    pos_timed_out: "Position query timed out",
    pos_targets_off: "The server does not provide targets",
    plan_col_prev_close: "Prev close",
    plan_prev_close_tip: "Close of the trading day before the target day; it stays put while the day trades, and the target quantity is worked out at it",
    plan_px_day: "Previous close for {day}",
    plan_px_market: "market data",
    plan_px_server: "position service",
    plan_px_master: "instrument master",
    plan_px_last_bar: "No previous close yet: the close of the bar of {time}",
    plan_px_mark: "No previous close yet: the mark",
    tab_funds: "Funds",
    funds_empty: "No trading limits",
    cols_settings: "Settings",
    cols_settings_hint: "Choose the columns to show; kept on this computer for this account",
    cols_fixed: "Always shown",
    cols_risk_only: "Shown while the server provides risk control",
    cols_show_all: "Show all",
    cols_summary: "Summary",
    cols_table: "Table",
    export: "Export",
    export_hint: "Export this tab's table as a PNG or a PDF, as it is shown",
    export_failed: "Export failed: {reason}",
    export_too_large: "the table is too large for one image; save it as a PDF",
    export_subtitle: "Account {account} · {time}",
    export_filters: "Filters: {filters}",
    export_with_closed: "closed orders included",
    export_open_dir: "Open folder",
    pos_col_symbol: "Symbol",
    pos_col_qty: "Qty",
    pos_col_avg_cost: "Established cost",
    pos_col_liq_cost: "Liquidation cost",
    pos_col_last: "Mark",
    pos_col_weight: "Weight",
    pos_col_unrealized_prior: "Unrealized to yesterday",
    pos_col_realized_prior: "Realized to yesterday",
    pos_col_unrealized_day: "Today unrealized",
    pos_col_realized_day: "Today realized",
    pos_col_charges: "Fees and taxes",
    pos_col_trading: "Trading P&L",
    pos_col_position_pnl_day: "Today's P&L",
    pos_col_position_pnl: "P&L to date",
    pos_col_target: "Target",
    pos_col_target_amount: "Target amount",
    pos_col_target_qty: "Target qty",
    pos_col_traded: "Traded amount",
    pos_col_traded_qty: "Traded qty",
    pos_col_done: "Done",
    pos_col_working_rate: "Working",
    pos_col_aim_rate: "Covered",
    pos_col_spread: "%",
    pos_col_pnl_pct: "%",
    pos_action_target: "Target",
    pos_action_open: "Open",
    pos_action_close: "Close",
    pos_class_cash: "cash",
    pos_class_margin: "margin",
    pos_class_short: "short",
    pos_mark_forming: "·",
    pos_mark_server: "S",
    pos_tomorrow: "(tomorrow)",
    pos_lots: "lots",
    pos_shares: "Shares",
    pos_q_open: "At the open",
    pos_sellable: "Sellable (T+1)",
    pos_coverable: "To buy back",
    pos_working: "Working",
    pos_working_estimated: "Market orders valued at the mark",
    pos_avg_px: "Average price without charges",
    pos_round_since: "Since",
    pos_round_before_tracking: "Held before tracking",
    pos_round_closed: "Closed",
    pos_round_ended: "Round ended today",
    pos_round_prev: "Previous round ended today",
    pos_server_value: "Server value",
    pos_legs_unknown: "Today's fills are not known yet",
    pos_legs_partial: "Today's fills of some symbols are not known yet",
    pos_target_day: "Target day",
    pos_set_at: "Set at",
    pos_prev_target: "Before the last change",
    pos_note: "Note",
    pos_priced_at: "Priced at",
    pos_incl_working: "With working orders",
    pos_gap: "Gap after working orders",
    pos_opposite: "Working, other side",
    pos_cash_tip: "Deposits + realized P&L – cost of open positions",
    pos_total_value_tip: "Sum of (quantity × mark)",
    pos_value_tip: "Quantity × mark",
    pos_equity_tip: "Funds + market value",
    pos_unrealized_prior_tip: "Start-of-day position × (previous close – start-of-day cost)",
    pos_realized_prior_tip: "Realized P&L since the position was opened, fees and taxes included, before today",
    pos_day_pnl_tip: "Start-of-day position × (mark – previous close)",
    pos_unrealized_day_tip: "Unmatched quantity of the day × (mark – average unmatched price)",
    pos_realized_day_tip: "Round-trip quantity of the day × (average round-trip sell price – average round-trip buy price)",
    pos_charges_tip: "– today's fees – today's taxes",
    pos_trading_tip: "Today unrealized + today realized + fees and taxes",
    pos_position_pnl_day_tip: "Baseline P&L + trading P&L",
    pos_position_pnl_tip: "Realized to yesterday + unrealized to yesterday + today's P&L",
    pos_last_tip: "Close of the latest 5-minute bar; the server's mark without one",
    pos_avg_cost_tip: "FIFO cost of the position left (fees and taxes included) ÷ quantity",
    pos_liq_cost_tip: "Closes of the round (net of fees and taxes) ÷ quantity closed; starts again once the position is back to zero",
    pos_weight_tip: "|Value| ÷ sum of |value| of the positions",
    pos_spread_tip: "(Mark – established cost) ÷ established cost",
    pos_pnl_pct_tip: "P&L to date ÷ deposits",
    pos_exposure_tip: "Market value ÷ equity",
    pos_working_rate_tip: "Working quantity of the target's side ÷ target qty",
    pos_aim_rate_tip: "(Traded qty + working quantity of the target's side) ÷ target qty",
    pos_col_mdd: "Max drawdown",
    pos_col_recovery: "Recovery factor",
    pos_mdd_tip: "Largest fall of the round's P&L from its high ÷ deposits; starts again once the position is back to zero",
    pos_recovery_tip: "Round P&L ÷ max drawdown amount; 0.00 without a drawdown",
    pos_mdd_account_tip: "Largest fall of the P&L to date from its high ÷ deposits",
    pos_recovery_account_tip: "P&L since the start day ÷ max drawdown amount; 0.00 without a drawdown",
    pos_dd_high: "High",
    pos_dd_now: "Now",
    pos_dd_fall: "Drawdown",
    pos_dd_prior: "Max drawdown counted so far",
    pos_dd_round_pnl: "Round P&L",
    pos_dd_window_pnl: "P&L since the start day",
    pos_dd_window_def: "P&L since the start day = P&L to date – P&L to date on the start day",
    pos_dd_capital_note: "Over deposits",
    pos_dd_pending: "Starts at the next close",
    pos_dd_tiny: "is below 0.01%; recovery factor shown as 0.00",
    pos_action_target_hint: "Set or change the target",
    pos_action_open_hint: "Open: buy with a limit order for the day",
    pos_action_add_short_hint: "Open: sell to add to the short position with a limit order for the day",
    pos_action_open_short_hint: "Open: sell to open a short position with a limit order for the day",
    pos_action_close_hint: "Close: sell with a limit order for the day",
    pos_action_cover_hint: "Close: buy back the short position with a limit order for the day",
    pos_cna_cash_only: "A-share cash positions only",
    pos_nothing_to_sell: "Nothing to sell",
    pos_t1_tomorrow: "Bought today: sellable from the next trading day (T+1)",
    pos_cover_working: "Working buys already cover the short position",
    pos_cover_odd_only: "Less than a lot is left short: it cannot be bought back in lots",
    pos_dialog_open: "A target window is open",
    pos_ticket_open: "An order window is open",
    pos_add_target_hint: "Set a target for any A-share symbol",
    tgt_code_not_a_share: "Must be a 6-digit A-share symbol",
    tgt_title: "Target",
    tgt_side: "Side",
    tgt_optional: "(optional)",
    tgt_note_too_long: "At most {max} bytes",
    tgt_preview: "Preview",
    tgt_estimated: "Estimated amount",
    tgt_of_equity: "Of equity",
    tgt_traded: "Traded today",
    tgt_gap: "Gap",
    tgt_after_working: "(after working orders)",
    tgt_last_change: "Last change",
    tgt_waiting_price: "Waiting for the mark",
    tgt_over_equity: "Above the account's equity",
    tgt_save: "Save",
    tgt_clear: "Clear target",
    tgt_cancel: "Cancel",
    tgt_saving: "Saving…",
    tgt_no_target: "No target to clear",
    tgt_conflict: "The target was changed by another connection; it was loaded again",
    tgt_not_saved: "Target not saved",
    tgt_unsupported: "The server does not support targets",
    tgt_reason_market: "A-shares only",
    tgt_reason_amount: "Amount above the limit",
    tgt_reason_count: "Too many targets",
    tkt_title_open: "Open",
    tkt_title_close: "Close",
    tkt_opposite: "Other side",
    tkt_use_latest: "Use mark",
    tkt_amount: "Amount",
    tkt_pct: "Percentage",
    tkt_order_amount: "Order amount",
    tkt_equals: "=",
    tkt_of_equity: "Equity",
    tkt_confirm: "OK",
    tkt_no_buy_target: "No buy target",
    tkt_no_sell_target: "No sell target",
    tkt_no_targets: "No targets answer yet",
    tkt_target_reached: "Target reached counting the working orders",
    tkt_over_cash: "Above the available cash (available {avail})",
    tkt_over_cash_reduced: "Above the available cash (available {avail}, {safe} after the unreported buy orders)",
    tkt_t1_unconfirmed: "T+1 cannot be confirmed",
    tkt_queue_hint: "Outside trading hours: the order goes to the off-hours queue and is sent before the open",
    tkt_clamped: "Cut to the sellable quantity",
    tkt_empty: "Type an amount, a quantity or a percentage",
    tkt_zero: "The order is for no share",
    tkt_err_pct: "Must be from 0 to 999.99 with at most two decimals",
    tkt_cover_hint: "Buys back the short position",
    tkt_add_short_hint: "Adds to the short position",
    tkt_open_short_hint: "Opens a short position",
    tkt_cover_odd_lot: "The odd lot of {n} shares cannot be bought back in lots",
    tkt_clamped_cover: "Cut to the quantity to buy back",

    risk_group: "Risk",
    target_group: "Targets",
    risk_group_tip: "Risk control: today's limits set by the manager; orders beyond them are refused",
    target_group_tip: "Targets: plans only; they never refuse an order",
    risk_col_ccy: "Currency",
    risk_col_base: "Base",
    risk_col_lower: "Lower",
    risk_col_upper: "Upper",
    risk_col_range: "Inventory range",
    risk_col_level: "Current level",
    risk_range_tip: "The position must stay between the lower and the upper level: sells may not take it below the lower, buys not above the upper",
    risk_level_tip: "(quantity now – lower) ÷ (upper – lower)",
    risk_limit: "Limit",
    risk_used: "Used",
    risk_remaining: "Left",
    risk_synced: "Day started",
    risk_waiting_sync: "Waiting for the day's baseline",
    risk_shadow: "({markets} trial run)",
    risk_not_served: "The server does not provide risk control",
    risk_unavailable: "Risk control unavailable",
    risk_timed_out: "Risk query timed out",
    risk_unreadable: "The risk answer could not be read",
    risk_market_off: "Risk control is off for this market",
    risk_no_data: "No risk figures for this symbol",
    risk_none: "None",
    risk_no_limit: "No limit",
    risk_now: "Now",
    risk_engine_now: "Risk control's count",
    risk_working_buy: "Working buys",
    risk_working_sell: "Working sells",
    risk_set_as: "Set as",
    risk_vs_base: "against the base",
    risk_source: "Source",
    risk_source_default: "Default",
    risk_source_manager: "Manager",
    risk_shares: "shares",
    risk_base_cash: "Baseline cash",
    risk_adj_margin: "Unrealized loss deducted",
    risk_adj_funding: "Transfers since the baseline",
    risk_effective_base: "Effective baseline",
    risk_limit_set: "Limit set as",
    risk_clamped: "The amount set is above the effective baseline and counts as the baseline",
    risk_markets: "Markets",
    risk_previous_day: "Figures of {day}",
    tkt_risk_day_limit: "Above what is left of the day's limit (left {amount})",
    tkt_risk_above_upper: "Above the upper inventory level (can buy {n})",
    tkt_risk_below_lower: "Below the lower inventory level (can sell {n})",
    tkt_risk_not_sellable: "Not enough sellable quantity (sellable {n})",
    tkt_risk_shadow: "Risk control runs as a trial: nothing is refused",
    side_trade: "Trade",
    side_trade_hint: "The order form's symbol was filled in",
    side_tasks: "Tasks",
    task_empty: "No tasks",
    task_off: "The server does not provide tasks",
    task_loading: "Reading the tasks…",
    task_unavailable: "Tasks unavailable",
    task_timed_out: "Task query timed out",
    task_unreadable: "The tasks answer could not be read",
    task_eval_header: "08:00 evaluation {day}",
    task_refreshed: "read at {time}",
    task_col_goal: "Goal",
    task_col_today: "Today",
    task_col_now: "Now",
    task_col_left: "Left",
    task_deadline: "Deadline",
    task_days_left: "{n} days left",
    task_eval_line: "08:00 judgement",
    task_eval_unmet: "{n} not met",
    task_eval_close: "Close of {day}",
    task_eval_mark: "Previous close {price}",
    task_eval_cost_approx: "The average cost is approximate: shares were sold before the evaluation",
    task_eval_late: "The evaluation ran late",
    task_met_pending: "Met (to be confirmed at 08:00 tomorrow)",
    task_revision: "r{n} · changed {time} ({fields})",
    task_created: "r{n} · created {time}",
    task_prev: "Before, r{n}: {goals}, deadline {deadline}",
    task_changed_badge: "Changed",
    task_symbol_hint: "Fills the symbol into the order form; the chart follows",
    task_closed_group: "Finished (last {n} days)",
    task_ended: "ended {time}",
    task_notice_new: "New task: {symbol}",
    task_notice_achieved: "Task achieved: {symbol}",
    task_notice_missed: "Task missed: {symbol}",
    task_no_position: "No position, so no average cost",
    task_no_price: "No price, so no market value",
    task_no_figures: "Positions not read yet",
    task_qty_tip: "{lots} lots ({shares} shares)",
    task_created_by: "Created by {name}",
    col_instrument: "Instrument",
    inst_status: "{n} instruments ({state})",
    inst_latest: "latest",
    inst_updating: "updating",
    inst_trading_day: "Trading day {day}",
    inst_status_loading: "Instruments: reading…",
    inst_status_failed: "Instruments: not read",
    inst_saved_hint: "Saved on this computer at {time}: codes, names, boards and trading units only, until the server's instrument master is read; no previous close, price limits, suspension or risk marks before then",
    inst_reload_hint: "Click to read the instrument master again",
    inst_published: "Published {time}",
    inst_rows: "{n} instruments",
    inst_last_error: "Last reading: {reason}",
    inst_search_hint: "Type a code, or part of a name, and pick from the list",
    inst_not_listed: "Not in the instrument master",
    inst_no_match: "No name in the instrument master matches",
    inst_unsupported: "Not open for trading here",
    inst_outside: "Outside the price limits: the exchange will reject the order",
};

/// Simplified Chinese (mainland terminology).
pub const ZH_CN: Texts = Texts {
    app_title: "昆仑交易终端",
    none: "—",
    copy: "复制",
    close: "关闭",
    colon: "：",
    details: "详情",
    client_ref: "请求序号",

    tab_orders: "委托",
    tab_reports: "回报",
    tab_notices: "通知",
    tab_log: "系统",

    status_logged_out: "未登录",
    status_logging_in: "正在登录…",
    status_server: "服务器：{addr}",
    status_account: "账户",
    logout: "登出",

    link_good: "连接顺畅",
    link_slow: "连接偏慢",
    link_poor: "连接很慢",
    link_unmeasured: "尚未测得延迟",
    link_rtt: "心跳往返 {rtt}",
    link_legend: "绿 < 100 ms · 黄 100–300 ms · 红 ≥ 300 ms 或未连接 · 灰 尚未测得",

    settings: "设置",
    language: "语言选择",
    about: "关于…",
    about_title: "关于",
    about_version: "版本",
    about_build: "构建",
    about_build_value: "{commit}，{date}，{target}",
    about_author: "作者",
    about_twitter: "Twitter",
    about_issues: "问题反馈",
    about_copyright: "版权",
    about_license: "许可证",
    about_license_value: "MIT 许可证",
    about_fonts: "内嵌字体",
    about_third_party: "第三方许可证",
    about_server: "服务器",
    about_cert: "凭证证书",
    about_cert_name: "凭证名称",
    about_cert_expiry: "凭证到期",
    about_connection: "连接设置",
    about_connection_defaults: "内置默认值（未找到 {file}）",
    about_disclaimer: "免责声明",
    disclaimer_simulation: "1. 仅供学习、研究与模拟使用。撮合引擎是模拟器：本程序不连接任何真实的券商或交易所，也不进行真实交易。",
    disclaimer_advice: "2. 不构成投资建议。价格、K 线、盈亏与风控数字都可能延迟、错误或不完整。",
    disclaimer_as_is: "3. 依 MIT 许可证按“现状”提供，不附带任何保证；作者与贡献者不对任何损失负责。",
    disclaimer_regulated: "4. 不得用于管理他人资金或经营受监管业务。自行改造为实盘交易或对外提供服务者，须自行取得所需的执照与行情授权。",
    disclaimer_affiliation: "5. 与任何交易所、数据提供方或金融机构均无关联，包括昆仑银行等同名机构。",
    login_disclaimer: "仅供学习、研究与模拟使用，不构成投资建议。",
    login_disclaimer_link: "免责声明",
    shot: "截图",
    shot_window: "整个程序",
    shot_chart: "价格走势",
    shot_save: "保存",
    shot_copied: "已复制到剪贴板",
    shot_saved: "已保存 {file}",
    shot_failed: "截图失败：{reason}",
    shot_no_dir: "找不到程序所在目录",
    shot_no_chart: "价格走势未显示",
    shot_no_reply: "窗口没有返回画面",
    shot_empty: "截到的画面是空的",
    shot_open_dir: "打开保存目录",
    shot_open_failed: "无法打开保存目录：{reason}",

    update_check: "检查更新",
    update_check_cooldown: "检查更新（{s} 秒后可重试）",
    update_checking: "正在检查…",
    update_latest: "已是最新版本",
    update_available: "有新版本 {v}",
    update_size: "下载大小：{size}",
    update_download: "下载",
    update_downloading: "正在下载 {p}%",
    update_file: "第 {i}/{n} 个文件",
    update_cancel: "取消",
    update_retrying: "连接中断，正在重试（第 {n}/{max} 次）",
    update_verifying: "正在校验…",
    update_ready: "已准备安装",
    update_failed: "更新失败：{reason}",
    update_unsupported: "此系统不支持在线更新",
    update_no_keys: "此版本未内置更新密钥，请手动下载新版本",
    update_read_only: "请将程序目录移到可写入的位置后手动更新",
    update_other_instance: "另一个程序实例正在运行",
    update_no_dir: "无法确定程序所在的目录",
    update_connection: "连接设置或 CA 证书无法使用时不下载更新",
    update_err_not_served: "服务器未提供更新",
    update_err_unavailable: "更新服务暂时不可用，请稍后再试",
    update_err_busy: "下载人数过多，请稍后再试",
    update_err_server: "服务器错误 {slug}",
    update_err_no_answer: "服务器未响应就关闭了连接，可能尚未提供更新",
    update_err_connection: "无法连接服务器",
    update_err_lost: "连接中断，再按下载可从中断处继续",
    update_err_certificate: "无法验证服务器证书",
    update_err_protocol: "服务器的响应无效",
    update_err_size: "服务器发送的数据超出文件大小，已停止下载",
    update_err_security: "安全检查未通过：更新未经可信密钥签名，已删除下载内容",
    update_err_corrupt: "下载的文件两次校验失败，已删除下载内容",
    update_err_space: "磁盘空间不足，需要 {size}",
    update_err_disk: "无法写入下载的文件",
    update_err_config: "连接设置无效，请联系管理员",
    update_err_ca: "CA 证书无法使用，请联系管理员",
    update_install_now: "立即重启并安装",
    update_install_later: "下次启动时安装",
    update_later: "稍后",
    update_install_prompt: "安装 {v}？",
    update_open_orders: "当前有 {n} 笔未结委托：委托保留在服务器上，不会因关闭程序而撤销；重启后需要重新登录。",
    update_trading_hours: "当前为 A 股交易时段：重新登录前无法下单或撤单。",
    update_next_start: "新版本将在下次启动时安装",
    update_starting: "正在启动安装程序…",
    update_start_failed: "安装程序未能启动：{reason}",
    update_handoff_silent: "安装程序未在 5 秒内响应",
    update_updated: "已从 {from} 更新到 {to}",
    update_rolled_back: "更新到 {to} 失败，已恢复 {from}：{reason}",
    update_reason_old_app: "原程序未在 60 秒内退出",
    update_reason_verify: "下载的文件未通过校验",
    update_reason_files: "无法替换程序文件",
    update_reason_start: "无法启动新版本",
    update_reason_exited: "新版本启动后立即退出",
    update_reason_timeout: "新版本未在 30 秒内完成启动",
    update_reason_interrupted: "安装过程被中断",

    login_heading: "登录",
    login_account: "账户",
    login_password: "密码",
    login_remember: "记住账户密码",
    login_remember_hint: "登录成功后，账户与密码以明文保存到程序目录的 .env，能读取该文件的人都能登录。取消勾选后，下次登录成功时会删除已保存的密码。",
    login_remember_unavailable: "设置文件不在程序目录，无法保存账户与密码。",
    login_button: "登录",
    login_cooldown: "登录（{s} 秒后可重试）",
    login_cancel: "取消",
    login_connecting: "正在连接并登录…",
    login_failed: "登录失败",
    login_code: "代码",
    login_server_text: "服务器原文",
    login_conn_invalid: "连接设置无效（{file}：{key}）。请联系管理员重新安装。",
    login_conn_env: "环境变量",
    login_ca_missing: "无法登录：目录下找不到连接服务器所需的证书文件 (ca.pem)",
    login_ca_unusable: "CA 证书文件无法使用（{path}）：{reason}。请联系管理员。",
    login_ca_expired: "CA 证书已于 {date} 过期，无法连接服务器。请联系管理员索取新的证书。",
    login_ca_expiring: "CA 证书将于 {date} 到期，请提前联系管理员。",
    login_tls_failed: "无法验证服务器证书：CA 证书与服务器不符，或服务器证书已过期。请联系管理员。",
    login_unreachable: "无法连接服务器 {addr}（含备用端口 {ports}）。请检查网络（例如 VPN 等网络）后再试；持续发生请联系管理员。",
    login_unreachable_alone: "无法连接服务器 {addr}。请检查网络（例如 VPN 等网络）后再试；持续发生请联系管理员。",
    login_log_path: "日志：{log}",
    login_log_open: "打开日志目录",
    login_log_open_failed: "无法打开日志目录：{reason}",
    ca_fault_unreadable: "无法读取文件（{err}）",
    ca_fault_private_key: "文件含有私钥，不是 CA 证书",
    ca_fault_not_certificate: "不是 PEM 格式的证书（{err}）",
    ca_fault_not_ca: "{subject} 不是 CA 证书",
    ca_fault_not_yet_valid: "证书自 {date} 起才生效",

    err_required: "必填",
    err_account: "须为 4 位字母或数字加 7 位数字",
    err_price: "不是有效的十进制数",
    err_price_positive: "须大于 0",
    err_qty: "须为大于 0 的整数",
    err_lots: "须为大于 0 的整数",
    err_symbol: "1–16 个可打印 ASCII 字符，不含 = 和 |",

    order_heading: "下单",
    order_symbol: "商品代码",
    order_side: "买卖方向",
    order_price: "价格",
    order_price_tick: "不符合最小变动单位 0.01，将被拒单",
    order_hint_fx_price: "外汇价格通常为 5 位小数（日元货币对为 3 位）",
    order_qty: "数量",
    order_hint_fx_qty: "以基础货币为单位",
    order_submit: "发送委托",
    order_queued: "委托已发送",
    send_failed: "未发送",
    order_side_keys: "快捷键：L 买入，S 卖出",
    price_up: "价格往上一档",
    price_down: "价格往下一档",
    price_step_hint: "每按一次箭头变动的价格，可填 {min} 到 {max}，每个市场各记一个",
    price_step_off: "先填商品代码和价格",
    find_button: "查询",
    find_button_hint: "按产业、板块、代码或名称查找商品",
    find_no_master: "商品档还没有加载",
    find_title: "查询商品",
    find_text_hint: "代码或名称",
    find_all_boards: "全部板块",
    find_count: "共 {n} 个",
    find_all_industries: "全部产业",
    find_without_industry: "未分类",
    find_no_industries: "服务器未提供产业资料",
    find_col_name: "名称",
    find_col_industry: "产业",
    find_col_board: "板块",
    find_none: "没有符合的商品",
    qty_pct_base: "按今日计划的目标数量 {n} 手计算，无条件舍去",
    qty_pct_no_plan: "今日没有此代码的计划",
    qty_pct_no_price: "没有标价，无法算出目标数量",

    market_fill_hint: "把标价填入价格栏",

    period_m1: "1 分",
    period_m5: "5 分",
    period_m15: "15 分",
    period_m30: "30 分",
    period_h1: "1 小时",
    period_h4: "4 小时",
    period_h8: "8 小时",
    period_d1: "日线",
    period_w1: "周线",
    period_mn1: "月线",
    chart_no_symbol: "在下单表单中输入A股代码即可查看K线",
    chart_loading: "正在加载K线…",
    chart_empty: "当日暂无K线",
    chart_trying: "尝试加载价格数据中…",
    chart_retry_in: "{s} 秒后重试",
    chart_prev_close: "昨收",
    chart_volume: "量",
    chart_days_loaded: "已加载天数",
    chart_loading_more: "读取中…",
    chart_no_earlier: "无更早数据",
    chart_vp: "成交量分布",
    chart_stick_right: "靠右",
    chart_stick_right_hint: "勾选时，图表离开最新K线后，3 秒内没有再移动就自动回到最右边，天数和价格缩放不变；横移超过宽度 5% 时才一并恢复上下位置。滚轮缩放时固定右侧",
    chart_price_zoom_hint: "上下拖动缩放价格：在上半部往上拉放大（看到的价格更少），往下拉缩小（看到更多价格）；在下半部相反。双击恢复自动适配K线",
    chart_vp_params: "参数",
    chart_vp_params_hint: "调整成交量分布的参数",
    chart_vp_params_title: "指标参数",
    chart_vp_left: "枢纽点 - 左侧长度",
    chart_vp_left_hint: "高（低）枢纽点的最高价（最低价）须高于（低于）它左侧这么多根K线；越多枢纽点越少，区段越长",
    chart_vp_right: "枢纽点 - 右侧长度",
    chart_vp_right_hint: "枢纽点也须高于（低于）它右侧这么多根K线，所以要再等这么多根K线才确认；越多确认越晚，枢纽点越少",
    chart_vp_rows: "成交量分布 - 长度",
    chart_vp_rows_hint: "每个区段的价格范围分成几行（价位数少于行数时一个价位一行）",
    chart_vp_va_share: "成交量分布 - 价值区宽度",
    chart_vp_va_share_hint: "价值区包含区段成交量的比例，从控制点（POC）向两侧扩展",
    chart_vp_row_width: "成交量分布 - POC 占宽比例",
    chart_vp_row_width_hint: "区段内成交量最大的一行占区段宽度的百分比，只影响绘制",
    chart_vp_reset: "恢复默认",
    chart_vp_reset_hint: "回到设置（.env）里的数值",
    chart_vp_segment: "区段",
    chart_vp_developing: "发展中",
    chart_vp_bars: "根",
    chart_vp_poc: "POC",
    chart_vp_va: "价值区",
    chart_vp_none: "无分布",
    chart_vp_no_pivot: "K线不足，尚无枢轴点",
    chart_tone_ratio: "量/均量",
    chart_tone_heavy: "放量",
    chart_tone_light: "缩量",

    replace_heading: "改单",
    cancel_heading: "删单",
    amend_target: "委托编号",
    amend_target_hint: "点击委托列表中的委托编号",
    amend_not_in_list: "不在委托列表中",
    amend_new_price: "改价",
    amend_new_qty: "改量",
    replace_value_price: "新价格",
    replace_value_qty: "新数量",
    amend_send_replace: "发送改单",
    amend_send_cancel: "发送删单",
    replace_queued: "改单已发送",
    cancel_queued: "删单已发送",
    amend_cancel_sent: "改单中：删单已发送，等待确认…",
    amend_new_sent: "改单中：已删单，新单已发送（{order}）",
    amend_done: "改单完成：新委托编号 {id}",
    amend_busy: "改单进行中",
    amend_no_price: "原委托没有限价，无法重新下单",
    amend_stop_filled: "原委托已全部成交，未送新单",
    amend_stop_ended: "原委托已结束（{status}），未送新单",
    amend_stop_rejected: "删单被拒，未送新单",
    amend_stop_timeout: "删单 15 秒内未确认，未送新单",
    amend_stop_nothing_left: "扣除已成交后没有剩余数量，未送新单",
    amend_stop_not_sent: "已删单，但新单未能发送",
    amend_stop_new_rejected: "已删单，但新单被拒",

    orders_loading: "正在查询…",
    orders_show_closed: "已结束",
    orders_keyword: "关键字",
    orders_empty: "暂无委托",
    orders_no_match: "没有符合筛选的委托",
    orders_select_hint: "点击带入改单和删单",
    orders_symbol_hint: "点击带入下单",
    orders_last_reject: "最近一次拒绝",
    col_order_id: "委托号",
    col_client_order_id: "委托编号",
    col_market: "市场",
    col_side: "方向",
    col_price: "价格",
    col_qty: "数量",
    col_amount: "成交金额",
    col_avg_cost: "成交均价",
    col_status: "状态",
    ord_accepted: "委托成功",
    ord_partially_filled: "部分成交",
    ord_filled: "全部成交",
    ord_canceled: "删单成功",
    ord_queued: "中台收单",
    orders_release_at: "送出时间",
    orders_trading_day: "（交易日 {day}）",
    col_updated: "时间",
    col_actions: "操作",
    action_cancel: "删",
    action_replace: "改",
    action_cancel_hint: "删单",
    action_replace_hint: "改单：填入改单与删单面板",
    action_cancel_pending: "删单已发送，等待回复",
    action_replace_pending: "改单已发送，等待回复",
    action_replace_selected: "已在改单面板",

    reports_search: "搜索",
    reports_search_hint: "代码、编号或 FIX 原文",
    reports_kind: "消息类型",
    filter_all: "全部",
    kind_exec: "执行回报（35=8）",
    kind_cancel_reject: "删改单拒绝（35=9）",
    reports_flagged_only: "仅显示重复、43=Y 或补漏",
    reports_page: "页",
    reports_prev: "上一页",
    reports_next: "下一页",
    reports_matching: "符合条件",
    reports_empty: "暂无回报",
    col_received: "接收时间",
    col_transact: "交易时间（60）",
    col_reply_seq: "回报序号",
    col_exec_type: "执行类型（150）",
    col_ord_status: "委托状态（39）",
    col_last_fill: "本次成交",
    col_flags: "标记",
    flag_duplicate: "重复",
    flag_duplicate_tip: "与先前回报的 (49, 56, 34) 及交易日相同",
    flag_resend_tip: "43=Y：订单服务重发",
    flag_backfill_tip: "重新连接后补回",

    detail_title: "回报详情",
    detail_raw: "FIX 原文（SOH 显示为 |）",
    detail_server_text: "服务器原文（58）",
    detail_trading_day: "交易日",
    detail_dedup_key: "去重键（49, 56, 34）",
    detail_reject_reason: "拒绝原因（103）",
    detail_cxl_reason: "删改单拒绝原因（102）",
    detail_response_to: "被拒绝的请求（434）",
    detail_orig_cl: "原委托编号（41）",
    detail_source: "来源",
    response_cancel: "删单",
    response_replace: "改单",

    notice_reject: "请求被拒绝",
    notice_order_rejected: "委托被拒绝",
    notice_exec_rejected: "委托被订单服务拒绝",
    notice_cancel_rejected: "删单被拒绝",
    notice_replace_rejected: "改单被拒绝",
    notice_undecodable: "有消息无法解析",
    notice_disconnected: "连接已断开",
    notice_release_at: "{time} 送出",
    notice_order: "委托信息",
    notice_code: "代码",
    notice_market: "市场",
    notice_time: "时间",
    notice_message: "消息",
    notice_copy_all: "复制全部",
    notice_copied: "已复制 {n} 行",
    notice_empty: "暂无通知",
    msg_new_order: "新委托",
    msg_query: "查询",
    msg_target: "目标",
    msg_market: "行情订阅",
    msg_bars: "K线查询",
    msg_other: "其他",

    announce_tag: "公告",
    announce_ended: "已结束",
    announce_until: "预计 {time} 结束",
    announce_more: "另有 {n} 则",
    announce_maintenance: "系统维护中",
    announce_close: "关闭",
    announce_last_maintenance: "最近的维护公告：{text}",

    log_follow: "自动置底",
    log_file: "日志文件",
    log_file_none: "未写入",
    log_open_folder: "打开目录",

    tab_positions: "持仓",
    tab_plan: "计划",
    pos_add_target: "＋目标",
    pos_cash: "资金",
    pos_total_value: "总市值",
    pos_exposure: "持仓占比",
    pos_market_value: "市值",
    pos_equity: "总资产",
    pos_day_pnl: "基准损益",
    pos_empty: "暂无持仓",
    plan_empty: "暂无计划",
    pos_unavailable: "仓位服务暂不可用",
    pos_not_served: "服务器未提供仓位服务",
    pos_timed_out: "持仓查询超时",
    pos_targets_off: "服务器未提供目标功能",
    plan_col_prev_close: "昨收价",
    plan_prev_close_tip: "目标日前一交易日的收盘价，盘中不变；目标数量按此价格计算",
    plan_px_day: "{day} 的昨收",
    plan_px_market: "行情",
    plan_px_server: "仓位服务",
    plan_px_master: "商品档",
    plan_px_last_bar: "尚无昨收，按 {time} K 线收盘价",
    plan_px_mark: "尚无昨收，按标价",
    tab_funds: "资金",
    funds_empty: "暂无资金额度",
    cols_settings: "设置",
    cols_settings_hint: "选择要显示的列，按账号保存在本机",
    cols_fixed: "固定显示",
    cols_risk_only: "服务器提供风控时显示",
    cols_show_all: "全部显示",
    cols_summary: "汇总",
    cols_table: "表格",
    export: "导出",
    export_hint: "将此页的表格按所见导出为 PNG 或 PDF",
    export_failed: "导出失败：{reason}",
    export_too_large: "表格过大，无法存为一张图片，请改存 PDF",
    export_subtitle: "账号 {account} · {time}",
    export_filters: "筛选：{filters}",
    export_with_closed: "含已结束委托",
    export_open_dir: "打开目录",
    pos_col_symbol: "代码",
    pos_col_qty: "数量",
    pos_col_avg_cost: "建仓成本",
    pos_col_liq_cost: "平仓成本",
    pos_col_last: "标价",
    pos_col_weight: "贡献比率",
    pos_col_unrealized_prior: "至昨未实现",
    pos_col_realized_prior: "至昨已实现",
    pos_col_unrealized_day: "今日未实现",
    pos_col_realized_day: "今日已实现",
    pos_col_charges: "费税",
    pos_col_trading: "交易损益",
    pos_col_position_pnl_day: "今日盈亏",
    pos_col_position_pnl: "至今盈亏",
    pos_col_target: "目标方向",
    pos_col_target_amount: "目标金额",
    pos_col_target_qty: "目标数量",
    pos_col_traded: "成交金额",
    pos_col_traded_qty: "成交数量",
    pos_col_done: "完成率",
    pos_col_working_rate: "挂单率",
    pos_col_aim_rate: "目标率",
    pos_col_spread: "%",
    pos_col_pnl_pct: "%",
    pos_action_target: "计",
    pos_action_open: "建",
    pos_action_close: "平",
    pos_class_cash: "普通",
    pos_class_margin: "融资",
    pos_class_short: "融券",
    pos_mark_forming: "·",
    pos_mark_server: "S",
    pos_tomorrow: "(明日)",
    pos_lots: "手",
    pos_shares: "股数",
    pos_q_open: "开盘数量",
    pos_sellable: "可卖",
    pos_coverable: "可买回",
    pos_working: "在途",
    pos_working_estimated: "市价单以标价估算",
    pos_avg_px: "成交均价（不含费税）",
    pos_round_since: "起算日",
    pos_round_before_tracking: "上线前持仓",
    pos_round_closed: "平仓",
    pos_round_ended: "今日结束的一轮",
    pos_round_prev: "今日结束的上一轮",
    pos_server_value: "服务器值",
    pos_legs_unknown: "尚未获取当日成交数据",
    pos_legs_partial: "部分代码尚未获取当日成交数据",
    pos_target_day: "目标日",
    pos_set_at: "设置时间",
    pos_prev_target: "上次调整",
    pos_note: "备注",
    pos_priced_at: "计算价格",
    pos_incl_working: "含在途",
    pos_gap: "差额（扣在途）",
    pos_opposite: "反向在途",
    pos_cash_tip: "初始资金 + 已实现损益 – 持仓成本",
    pos_total_value_tip: "(数量 × 标价) 总和",
    pos_value_tip: "数量 × 标价",
    pos_equity_tip: "资金 + 总市值",
    pos_unrealized_prior_tip: "日初持仓 × (昨收 – 日初成本)",
    pos_realized_prior_tip: "开仓以来已实现损益 (含费税)，不含今日",
    pos_day_pnl_tip: "日初持仓 × (标价 – 昨收)",
    pos_unrealized_day_tip: "当日未配对数量 × (标价 – 未配对成交均价)",
    pos_realized_day_tip: "当日回转数量 × (回转卖出均价 – 回转买入均价)",
    pos_charges_tip: "– 今日手续费 – 今日税",
    pos_trading_tip: "今日未实现 + 今日已实现 + 费税",
    pos_position_pnl_day_tip: "基准损益 + 交易损益",
    pos_position_pnl_tip: "至昨已实现 + 至昨未实现 + 今日盈亏",
    pos_last_tip: "最新 5 分钟 K 线收盘价；没有时为服务器标价",
    pos_avg_cost_tip: "FIFO 剩余持仓成本（含费税）÷ 数量",
    pos_liq_cost_tip: "本轮平仓成交（扣费税）÷ 平仓数量，持仓归零后重新起算",
    pos_spread_tip: "(标价 – 建仓成本) ÷ 建仓成本",
    pos_pnl_pct_tip: "至今盈亏 ÷ 初始资金",
    pos_exposure_tip: "总市值 ÷ 总资产",
    pos_working_rate_tip: "目标方向的挂单数量 ÷ 目标数量",
    pos_aim_rate_tip: "(成交数量 + 目标方向的挂单数量) ÷ 目标数量",
    pos_weight_tip: "|市值| ÷ 各持仓 |市值| 总和",
    pos_col_mdd: "最大回撤",
    pos_col_recovery: "恢复因子",
    pos_mdd_tip: "本轮盈亏自高点的最大回落 ÷ 初始资金；持仓归零后重新起算",
    pos_recovery_tip: "本轮盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00",
    pos_mdd_account_tip: "至今盈亏自高点的最大回落 ÷ 初始资金",
    pos_recovery_account_tip: "区间盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00",
    pos_dd_high: "高点",
    pos_dd_now: "当前",
    pos_dd_fall: "回撤",
    pos_dd_prior: "已计入最大回撤",
    pos_dd_round_pnl: "本轮盈亏",
    pos_dd_window_pnl: "区间盈亏",
    pos_dd_window_def: "区间盈亏 = 至今盈亏 – 起算日 {day} 的至今盈亏",
    pos_dd_capital_note: "分母为初始资金",
    pos_dd_pending: "下次收盘后开始计算",
    pos_dd_tiny: "不足 0.01%，恢复因子记为 0.00",
    pos_action_target_hint: "设置或修改目标",
    pos_action_open_hint: "建仓：买入，限价，当日有效",
    pos_action_add_short_hint: "建仓：卖出，增加空头持仓，限价，当日有效",
    pos_action_open_short_hint: "建仓：卖出，建立空头持仓，限价，当日有效",
    pos_action_close_hint: "平仓：卖出，限价，当日有效",
    pos_action_cover_hint: "平仓：买入，买回空头持仓，限价，当日有效",
    pos_cna_cash_only: "仅支持 A 股普通持仓",
    pos_nothing_to_sell: "无可卖持仓",
    pos_t1_tomorrow: "今日买入，T+1 次日可卖",
    pos_cover_working: "在途买单已覆盖空头持仓",
    pos_cover_odd_only: "剩余空头不足一手，无法按手买回",
    pos_dialog_open: "目标窗口已打开",
    pos_ticket_open: "下单窗口已打开",
    pos_add_target_hint: "输入 A 股代码设置目标",
    tgt_code_not_a_share: "须为 6 位 A 股代码",
    tgt_title: "目标",
    tgt_side: "方向",
    tgt_optional: "（选填）",
    tgt_note_too_long: "最多 {max} 字节",
    tgt_preview: "试算",
    tgt_estimated: "预估成交额",
    tgt_of_equity: "占账户",
    tgt_traded: "今日成交",
    tgt_gap: "差额",
    tgt_after_working: "（已扣在途）",
    tgt_last_change: "上次调整",
    tgt_waiting_price: "等待标价",
    tgt_over_equity: "超过账户总资产",
    tgt_save: "保存",
    tgt_clear: "清除目标",
    tgt_cancel: "取消",
    tgt_saving: "正在保存…",
    tgt_no_target: "没有可清除的目标",
    tgt_conflict: "目标已被其他连接修改，已重新加载",
    tgt_not_saved: "目标未保存",
    tgt_unsupported: "服务器不支持目标",
    tgt_reason_market: "仅支持 A 股",
    tgt_reason_amount: "金额超过上限",
    tgt_reason_count: "目标数量已达上限",
    tkt_title_open: "建仓",
    tkt_title_close: "平仓",
    tkt_opposite: "反向",
    tkt_use_latest: "用标价",
    tkt_amount: "金额",
    tkt_pct: "百分比",
    tkt_order_amount: "委托金额",
    tkt_equals: "＝",
    tkt_of_equity: "账户",
    tkt_confirm: "确定",
    tkt_no_buy_target: "未设置买入目标",
    tkt_no_sell_target: "未设置卖出目标",
    tkt_no_targets: "尚未获取目标数据",
    tkt_target_reached: "已达成目标（含在途）",
    tkt_over_cash: "超过可用资金（可用 {avail}）",
    tkt_over_cash_reduced: "超过可用资金（可用 {avail}，扣除未回报买单后 {safe}）",
    tkt_t1_unconfirmed: "无法确认 T+1",
    tkt_queue_hint: "非交易时段：委托将进入中台收单，开盘前送出",
    tkt_clamped: "已按可卖数量调整",
    tkt_empty: "请输入金额、数量或百分比",
    tkt_zero: "委托数量为 0",
    tkt_err_pct: "须为 0 到 999.99，最多两位小数",
    tkt_cover_hint: "买回空头持仓",
    tkt_add_short_hint: "增加空头持仓",
    tkt_open_short_hint: "建立空头持仓",
    tkt_cover_odd_lot: "零股 {n} 股无法按手买回",
    tkt_clamped_cover: "已按可买回数量调整",

    risk_group: "风控",
    target_group: "目标",
    risk_group_tip: "风控：经理人设置的当日限制，超过会被拒单",
    target_group_tip: "目标：不强制的计划，不会拒单",
    risk_col_ccy: "币别",
    risk_col_base: "基准",
    risk_col_lower: "下限",
    risk_col_upper: "上限",
    risk_col_range: "库存要求",
    risk_col_level: "当前水平",
    risk_range_tip: "持仓须维持在下限 ~ 上限之间：卖出不得低于下限，买入不得高于上限",
    risk_level_tip: "(目前数量 – 下限) ÷ (上限 – 下限)",
    risk_limit: "额度",
    risk_used: "已用",
    risk_remaining: "剩余",
    risk_synced: "换日",
    risk_waiting_sync: "待换日同步",
    risk_shadow: "（{markets} 试运行）",
    risk_not_served: "服务器未提供风控",
    risk_unavailable: "风控服务暂不可用",
    risk_timed_out: "风控查询超时",
    risk_unreadable: "风控回答无法读取",
    risk_market_off: "该市场风控未启用",
    risk_no_data: "该代码没有风控数据",
    risk_none: "无",
    risk_no_limit: "不限",
    risk_now: "目前",
    risk_engine_now: "风控记录",
    risk_working_buy: "在途买入",
    risk_working_sell: "在途卖出",
    risk_set_as: "设置",
    risk_vs_base: "相对基准",
    risk_source: "来源",
    risk_source_default: "默认",
    risk_source_manager: "经理人",
    risk_shares: "股",
    risk_base_cash: "基准现金",
    risk_adj_margin: "扣除未实现亏损",
    risk_adj_funding: "换日后划拨",
    risk_effective_base: "有效基准",
    risk_limit_set: "额度设置",
    risk_clamped: "设置金额超过有效基准，按有效基准计",
    risk_markets: "适用市场",
    risk_previous_day: "以下为 {day} 的数据",
    tkt_risk_day_limit: "超过当日剩余额度（剩余 {amount}）",
    tkt_risk_above_upper: "超过库存上限（可买 {n}）",
    tkt_risk_below_lower: "低于库存下限（可卖 {n}）",
    tkt_risk_not_sellable: "可卖数量不足（可卖 {n}）",
    tkt_risk_shadow: "风控试运行中，不会拒单",
    side_trade: "交易",
    side_trade_hint: "下单表单的代码已更新",
    side_tasks: "任务",
    task_empty: "暂无任务",
    task_off: "服务器未提供任务功能",
    task_loading: "正在读取任务…",
    task_unavailable: "任务服务暂不可用",
    task_timed_out: "任务查询超时",
    task_unreadable: "任务回答无法读取",
    task_eval_header: "08:00 评估 {day}",
    task_refreshed: "刷新于 {time}",
    task_col_goal: "目标",
    task_col_today: "今日",
    task_col_now: "当前",
    task_col_left: "剩余",
    task_deadline: "期限",
    task_days_left: "剩 {n} 天",
    task_eval_line: "08:00 判定",
    task_eval_unmet: "未达成 {n} 项",
    task_eval_close: "收盘日 {day}",
    task_eval_mark: "昨收 {price}",
    task_eval_cost_approx: "平均成本为近似值：评估前已有卖出",
    task_eval_late: "评估未准时执行",
    task_met_pending: "已达标（待明日 08:00 确认）",
    task_revision: "r{n} · {time} 修改（{fields}）",
    task_created: "r{n} · {time} 创建",
    task_prev: "上一版 r{n}：{goals}，期限 {deadline}",
    task_changed_badge: "已修改",
    task_symbol_hint: "点击带入下单，走势图跟着切换",
    task_closed_group: "已结束（{n} 天内）",
    task_ended: "{time} 结束",
    task_notice_new: "新任务：{symbol}",
    task_notice_achieved: "任务达成：{symbol}",
    task_notice_missed: "任务未达成：{symbol}",
    task_no_position: "无持仓，无平均成本",
    task_no_price: "无价格，无法计算市值",
    task_no_figures: "持仓尚未读取",
    task_qty_tip: "{lots} 手（{shares} 股）",
    task_created_by: "创建人 {name}",
    col_instrument: "商品",
    inst_status: "{n} 个商品 ({state})",
    inst_latest: "最新",
    inst_updating: "更新中",
    inst_trading_day: "交易日 {day}",
    inst_status_loading: "商品档读取中…",
    inst_status_failed: "商品档读取失败",
    inst_saved_hint: "本机于 {time} 保存的商品档：只有代码、名称、板块与交易单位，读到服务器的商品档即取代；在此之前没有昨收、涨跌停、停牌与风险警示",
    inst_reload_hint: "点击重新读取商品档",
    inst_published: "{time} 发布",
    inst_rows: "{n} 个商品",
    inst_last_error: "上次读取：{reason}",
    inst_search_hint: "输入代码或名称的一部分，从列表中选择",
    inst_not_listed: "商品档中没有此代码",
    inst_no_match: "商品档中没有符合的名称",
    inst_unsupported: "暂不支持交易",
    inst_outside: "超出涨跌停，交易所将拒单",
};

/// Every language in the order the settings menu lists them, each named in its own language, so
/// the names are the same whichever language the interface is in.
pub const LANGUAGES: [(Lang, &str); 2] = [(Lang::ZhCn, "简体中文"), (Lang::En, "English")];

/// Texts of `lang`.
pub fn texts(lang: Lang) -> &'static Texts {
    match lang {
        Lang::En => &EN,
        Lang::ZhCn => &ZH_CN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Characters that exist only in Traditional Chinese; none may appear in zh-CN texts.
    const TRADITIONAL_ONLY: &str = "單號帳戶連線錯誤證務請訊態價買賣場過時間開關權據處檔應發體負餘額並說認啟協議變類數設網絡雙確頁複礙償將會從後條為與這";

    /// Words no zh-CN text uses, separated by spaces: Taiwanese usage whose mainland word the
    /// texts use instead (设置, 导出, 文件, 连接, 加载, 备用, 消息, 列, 返回, 点击), 部位 (a position
    /// is 持仓), and 钱包 and 分行 (the bank is 银行, the fund 基金). The client SDK
    /// (`sdk/client/rust/src/i18n.rs`) and the manager App (`src/i18n/translate.test.ts`) check
    /// their texts against the same list.
    const AVOIDED_WORDS: &str = "设定 汇出 档案 连线 载入 备援 讯息 栏位 回传 点选 部位 钱包 分行";

    #[test]
    fn chinese_avoids_the_listed_words() {
        for (name, text) in ZH_CN.all() {
            for word in AVOIDED_WORDS.split(' ') {
                assert!(!text.contains(word), "ZH_CN {name}: {word:?} in {text:?}");
            }
        }
    }

    #[test]
    fn the_sdk_and_the_manager_app_avoid_the_same_words() {
        let sdk = include_str!("../../../sdk/client/rust/src/i18n.rs");
        let manager = include_str!("../../kunlun-manager-app/src/i18n/translate.test.ts");
        assert!(
            sdk.contains(&format!("\"{AVOIDED_WORDS}\"")),
            "sdk/client/rust/src/i18n.rs lists other words"
        );
        assert!(
            manager.contains(&format!("'{AVOIDED_WORDS}'")),
            "the manager App's translate.test.ts lists other words"
        );
    }

    #[test]
    fn both_languages_fill_every_field() {
        let en = EN.all();
        let zh = ZH_CN.all();
        assert_eq!(en.len(), zh.len());
        assert!(en.len() >= 140, "only {} texts", en.len());
        for ((name, e), (_, z)) in en.iter().zip(&zh) {
            assert!(!e.trim().is_empty(), "EN {name} is empty");
            assert!(!z.trim().is_empty(), "ZH_CN {name} is empty");
            assert!(!e.contains('\n') && !z.contains('\n'), "{name} contains a line break");
        }
    }

    #[test]
    fn english_has_no_cjk_and_chinese_is_simplified() {
        for (name, text) in EN.all() {
            assert!(
                text.chars().all(|c| (c as u32) < 0x2E80),
                "EN {name} contains CJK: {text}"
            );
        }
        for (name, text) in ZH_CN.all() {
            for c in text.chars() {
                assert!(
                    !TRADITIONAL_ONLY.contains(c),
                    "ZH_CN {name}: Traditional character {c:?} in {text:?}"
                );
            }
        }
    }

    #[test]
    fn language_picks_its_table() {
        assert_eq!(texts(Lang::En).login_button, "Log in");
        assert_eq!(texts(Lang::ZhCn).login_button, "登录");
        assert_eq!(texts(Lang::ZhCn).action_cancel, "删");
        assert_eq!(texts(Lang::ZhCn).market_fill_hint, "把标价填入价格栏");
        assert_eq!((texts(Lang::En).period_m5, texts(Lang::ZhCn).period_m5), ("M5", "5 分"));
        assert_eq!(texts(Lang::ZhCn).err_lots, "须为大于 0 的整数");
        assert_eq!((texts(Lang::ZhCn).colon, texts(Lang::En).colon), ("：", ": "));
        for t in [&EN, &ZH_CN] {
            assert!(t.chart_retry_in.contains("{s}"), "the retry text takes the seconds");
            assert!(
                t.notice_copied.contains("{n}"),
                "the copy confirmation takes the number of rows"
            );
            assert!(
                t.notice_release_at.contains("{time}"),
                "the queued notice takes the time it is sent"
            );
            assert!(
                t.orders_trading_day.contains("{day}"),
                "the release hover takes the trading day"
            );
            assert!(t.shot_saved.contains("{file}"), "the saved note takes the file name");
            assert!(t.shot_failed.contains("{reason}"), "the failed note takes the reason");
            assert!(
                t.shot_open_failed.contains("{reason}"),
                "the folder's note takes the reason"
            );
            assert!(t.export_failed.contains("{reason}") && t.export_filters.contains("{filters}"));
            assert!(t.export_subtitle.contains("{account}") && t.export_subtitle.contains("{time}"));
            for field in ["{commit}", "{date}", "{target}"] {
                assert!(t.about_build_value.contains(field), "the build line takes {field}");
            }
        }
        assert_eq!(
            (texts(Lang::En).settings, texts(Lang::ZhCn).settings),
            ("Settings", "设置")
        );
        assert_eq!((texts(Lang::En).about, texts(Lang::ZhCn).about), ("About…", "关于…"));
        assert_eq!(
            (texts(Lang::En).language, texts(Lang::ZhCn).language),
            ("Language", "语言选择")
        );
        let zh = texts(Lang::ZhCn);
        assert_eq!(
            (zh.shot, zh.shot_window, zh.shot_chart, zh.copy, zh.shot_save),
            ("截图", "整个程序", "价格走势", "复制", "保存")
        );
        assert_eq!(
            (zh.export, texts(Lang::En).export, zh.export_failed),
            ("导出", "Export", "导出失败：{reason}")
        );
        assert_eq!(
            (zh.export_open_dir, texts(Lang::En).export_open_dir),
            ("打开目录", "Open folder")
        );
        assert_eq!(
            (
                zh.about_license,
                zh.about_license_value,
                zh.about_fonts,
                zh.about_third_party
            ),
            ("许可证", "MIT 许可证", "内嵌字体", "第三方许可证")
        );
        let en = texts(Lang::En);
        assert_eq!(
            (
                en.about_license,
                en.about_license_value,
                en.about_fonts,
                en.about_third_party
            ),
            ("License", "MIT License", "Embedded fonts", "Third-party licenses")
        );
        // The certificate rows say Cert, not CA, which few users know.
        assert_eq!(
            (zh.about_cert, zh.about_cert_name, zh.about_cert_expiry),
            ("凭证证书", "凭证名称", "凭证到期")
        );
        assert_eq!(
            (en.about_cert, en.about_cert_name, en.about_cert_expiry),
            ("Cert file", "Cert name", "Cert expires")
        );
    }

    #[test]
    fn the_disclaimer_has_its_five_points_in_both_languages() {
        // Each point in order, numbered, with the words it must carry.
        let points = |t: &Texts| {
            [
                t.disclaimer_simulation,
                t.disclaimer_advice,
                t.disclaimer_as_is,
                t.disclaimer_regulated,
                t.disclaimer_affiliation,
            ]
        };
        let en_words: [&[&str]; 5] = [
            &[
                "learning, research and simulation",
                "simulators",
                "no real broker or exchange",
            ],
            &["Not investment advice", "delayed, wrong or incomplete"],
            &["\"as is\"", "MIT License", "not liable"],
            &[
                "other people's money",
                "regulated business",
                "licenses and market-data permissions",
            ],
            &[
                "Not affiliated",
                "exchange",
                "data provider",
                "financial institution",
                "Bank of Kunlun",
            ],
        ];
        let zh_words: [&[&str]; 5] = [
            &["学习、研究与模拟", "模拟器", "不连接任何真实的券商或交易所"],
            &["不构成投资建议", "延迟、错误或不完整"],
            &["“现状”", "MIT 许可证", "不对任何损失负责"],
            &["他人资金", "受监管业务", "执照与行情授权"],
            &["无关联", "交易所", "数据提供方", "金融机构", "昆仑银行"],
        ];
        for (t, words) in [(&EN, en_words), (&ZH_CN, zh_words)] {
            for (i, (point, words)) in points(t).into_iter().zip(words).enumerate() {
                assert!(point.starts_with(&format!("{}. ", i + 1)), "{point:?}");
                for word in words {
                    assert!(point.contains(word), "{point:?} names {word:?}");
                }
            }
        }
        assert_eq!(
            (EN.about_disclaimer, ZH_CN.about_disclaimer),
            ("Disclaimer", "免责声明")
        );
        assert_eq!(
            (EN.login_disclaimer_link, ZH_CN.login_disclaimer_link),
            ("Disclaimer", "免责声明")
        );
        assert_eq!(ZH_CN.login_disclaimer, "仅供学习、研究与模拟使用，不构成投资建议。");
        assert_eq!(
            EN.login_disclaimer,
            "For learning, research and simulation only; not investment advice."
        );
    }

    #[test]
    fn update_texts_take_their_placeholders() {
        for t in [&EN, &ZH_CN] {
            let with: [(&str, &[&str]); 14] = [
                (t.update_check_cooldown, &["{s}"]),
                (t.update_available, &["{v}"]),
                (t.update_downloading, &["{p}"]),
                (t.update_size, &["{size}"]),
                (t.update_err_space, &["{size}"]),
                (t.update_file, &["{i}", "{n}"]),
                (t.update_retrying, &["{n}", "{max}"]),
                (t.update_failed, &["{reason}"]),
                (t.update_err_server, &["{slug}"]),
                (t.update_install_prompt, &["{v}"]),
                (t.update_open_orders, &["{n}"]),
                (t.update_start_failed, &["{reason}"]),
                (t.update_updated, &["{from}", "{to}"]),
                (t.update_rolled_back, &["{to}", "{from}", "{reason}"]),
            ];
            for (text, fields) in with {
                for field in fields {
                    assert!(text.contains(field), "{text:?} takes {field}");
                }
            }
            // Every other update text is shown as it is.
            for (name, text) in t.all().into_iter().filter(|(n, _)| n.starts_with("update_")) {
                let expected = with.iter().find(|(x, _)| *x == text).map_or(0, |(_, f)| f.len());
                assert_eq!(text.matches('{').count(), expected, "{name}: {text:?}");
            }
        }
        assert_eq!(ZH_CN.update_check, "检查更新");
        assert_eq!(ZH_CN.update_checking, "正在检查…");
        assert_eq!(ZH_CN.update_latest, "已是最新版本");
        assert_eq!(ZH_CN.update_available.replace("{v}", "0.0.2"), "有新版本 0.0.2");
        assert_eq!(ZH_CN.update_downloading.replace("{p}", "62"), "正在下载 62%");
        assert_eq!(ZH_CN.update_verifying, "正在校验…");
        assert_eq!(ZH_CN.update_ready, "已准备安装");
        assert_eq!(ZH_CN.update_failed.replace("{reason}", "x"), "更新失败：x");
        assert_eq!(ZH_CN.update_read_only, "请将程序目录移到可写入的位置后手动更新");
        assert_eq!(ZH_CN.update_other_instance, "另一个程序实例正在运行");
        assert_eq!(ZH_CN.update_connection, "连接设置或 CA 证书无法使用时不下载更新");
        assert_eq!(
            EN.update_connection,
            "Updates are not downloaded while the connection settings or the CA certificate cannot be used"
        );
        assert_eq!(
            (ZH_CN.update_err_config, EN.update_err_config),
            (
                "连接设置无效，请联系管理员",
                "the connection settings are not valid; contact your operator"
            )
        );
        assert_eq!(
            (ZH_CN.update_err_ca, EN.update_err_ca),
            (
                "CA 证书无法使用，请联系管理员",
                "the CA certificate cannot be used; contact your operator"
            )
        );
        assert_eq!(
            ZH_CN.update_check_cooldown.replace("{s}", "20"),
            "检查更新（20 秒后可重试）"
        );
        assert_eq!(ZH_CN.update_install_now, "立即重启并安装");
        assert_eq!(ZH_CN.update_install_later, "下次启动时安装");
        assert_eq!(ZH_CN.update_install_prompt.replace("{v}", "0.0.2"), "安装 0.0.2？");
        assert_eq!(
            ZH_CN.update_open_orders.replace("{n}", "3"),
            "当前有 3 笔未结委托：委托保留在服务器上，不会因关闭程序而撤销；重启后需要重新登录。"
        );
        assert_eq!(
            ZH_CN.update_updated.replace("{from}", "0.0.1").replace("{to}", "0.0.2"),
            "已从 0.0.1 更新到 0.0.2"
        );
        assert_eq!(
            ZH_CN
                .update_rolled_back
                .replace("{to}", "0.0.2")
                .replace("{from}", "0.0.1")
                .replace("{reason}", ZH_CN.update_reason_exited),
            "更新到 0.0.2 失败，已恢复 0.0.1：新版本启动后立即退出"
        );
        // U+2014 is outside the embedded GB2312 subset.
        for (name, text) in ZH_CN.all().into_iter().filter(|(n, _)| n.starts_with("update_")) {
            assert!(!text.contains('\u{2014}'), "{name}: {text:?}");
        }
    }

    #[test]
    fn the_login_texts_tell_the_user_to_contact_the_operator() {
        for t in [&EN, &ZH_CN] {
            let with: [(&str, &[&str]); 23] = [
                (t.login_cooldown, &["{s}"]),
                (t.login_conn_invalid, &["{file}", "{key}"]),
                (t.login_conn_env, &[]),
                (t.login_ca_missing, &[]),
                (t.login_ca_unusable, &["{path}", "{reason}"]),
                (t.login_ca_expired, &["{date}"]),
                (t.login_ca_expiring, &["{date}"]),
                (t.login_tls_failed, &[]),
                (t.login_unreachable, &["{addr}", "{ports}"]),
                (t.login_unreachable_alone, &["{addr}"]),
                (t.login_log_path, &["{log}"]),
                (t.login_log_open_failed, &["{reason}"]),
                (t.ca_fault_unreadable, &["{err}"]),
                (t.ca_fault_private_key, &[]),
                (t.ca_fault_not_certificate, &["{err}"]),
                (t.ca_fault_not_ca, &["{subject}"]),
                (t.ca_fault_not_yet_valid, &["{date}"]),
                // The About window's connection table: labels, and the value of a missing file.
                (t.about_server, &[]),
                (t.about_cert, &[]),
                (t.about_cert_name, &[]),
                (t.about_cert_expiry, &[]),
                (t.about_connection, &[]),
                (t.about_connection_defaults, &["{file}"]),
            ];
            for (text, fields) in with {
                assert_eq!(text.matches('{').count(), fields.len(), "{text:?}");
                for field in fields {
                    assert!(text.contains(field), "{text:?} takes {field}");
                }
            }
            // What the user cannot fix ends with whom to ask; a missing ca.pem names the file to put back.
            assert!(t.login_ca_missing.contains("(ca.pem)"), "{:?}", t.login_ca_missing);
            for text in [
                t.login_conn_invalid,
                t.login_ca_unusable,
                t.login_ca_expired,
                t.login_ca_expiring,
                t.login_tls_failed,
                t.login_unreachable,
            ] {
                assert!(text.contains("operator") || text.contains("管理员"), "{text:?}");
            }
        }
        let z = &ZH_CN;
        assert_eq!(
            z.login_ca_missing,
            "无法登录：目录下找不到连接服务器所需的证书文件 (ca.pem)"
        );
        assert_eq!(
            z.login_ca_unusable
                .replace("{path}", "C:\\k\\ca.pem")
                .replace("{reason}", "x"),
            "CA 证书文件无法使用（C:\\k\\ca.pem）：x。请联系管理员。"
        );
        assert_eq!(
            z.login_ca_expired.replace("{date}", "2027/01/31 23:59"),
            "CA 证书已于 2027/01/31 23:59 过期，无法连接服务器。请联系管理员索取新的证书。"
        );
        assert_eq!(
            z.login_ca_expiring.replace("{date}", "2027/01/31 23:59"),
            "CA 证书将于 2027/01/31 23:59 到期，请提前联系管理员。"
        );
        assert_eq!(
            z.login_conn_invalid
                .replace("{file}", "C:\\k\\connection.env")
                .replace("{key}", "KUNLUN_GATEWAY_ADDR"),
            "连接设置无效（C:\\k\\connection.env：KUNLUN_GATEWAY_ADDR）。请联系管理员重新安装。"
        );
        assert_eq!(
            z.login_tls_failed,
            "无法验证服务器证书：CA 证书与服务器不符，或服务器证书已过期。请联系管理员。"
        );
        assert_eq!(
            z.login_unreachable.replace("{addr}", "100.64.0.7:8888").replace("{ports}", "8889,8890"),
            "无法连接服务器 100.64.0.7:8888（含备用端口 8889,8890）。请检查网络（例如 VPN 等网络）后再试；持续发生请联系管理员。"
        );
        assert_eq!(z.login_log_path.replace("{log}", "logs\\a.log"), "日志：logs\\a.log");
        assert_eq!(
            (
                z.login_cooldown.replace("{s}", "20"),
                EN.login_cooldown.replace("{s}", "20")
            ),
            (
                "登录（20 秒后可重试）".to_string(),
                "Log in (again in 20 s)".to_string()
            )
        );
        assert_eq!(
            z.status_server.replace("{addr}", "100.64.0.7:8888"),
            "服务器：100.64.0.7:8888"
        );
    }

    #[test]
    fn the_positions_and_plan_tabs_use_the_requested_terms() {
        let z = &ZH_CN;
        assert_eq!((z.tab_positions, z.tab_plan), ("持仓", "计划"));
        // The PnL columns: baseline + trading = today; realized and unrealized to yesterday + today
        // = to date.
        let pnl = |t: &Texts| {
            [
                t.pos_col_unrealized_prior,
                t.pos_col_realized_prior,
                t.pos_day_pnl,
                t.pos_col_unrealized_day,
                t.pos_col_realized_day,
                t.pos_col_charges,
                t.pos_col_trading,
                t.pos_col_position_pnl_day,
                t.pos_col_position_pnl,
            ]
        };
        assert_eq!(
            pnl(z),
            [
                "至昨未实现",
                "至昨已实现",
                "基准损益",
                "今日未实现",
                "今日已实现",
                "费税",
                "交易损益",
                "今日盈亏",
                "至今盈亏"
            ]
        );
        assert_eq!(
            pnl(&EN),
            [
                "Unrealized to yesterday",
                "Realized to yesterday",
                "Baseline P&L",
                "Today unrealized",
                "Today realized",
                "Fees and taxes",
                "Trading P&L",
                "Today's P&L",
                "P&L to date",
            ]
        );
        // How each is made, in the headers' and the summary labels' tips: formulas only.
        let tips = |t: &Texts| {
            [
                t.pos_unrealized_prior_tip,
                t.pos_realized_prior_tip,
                t.pos_day_pnl_tip,
                t.pos_unrealized_day_tip,
                t.pos_realized_day_tip,
                t.pos_charges_tip,
                t.pos_trading_tip,
                t.pos_position_pnl_day_tip,
                t.pos_position_pnl_tip,
            ]
        };
        assert_eq!(
            tips(z),
            [
                "日初持仓 × (昨收 – 日初成本)",
                "开仓以来已实现损益 (含费税)，不含今日",
                "日初持仓 × (标价 – 昨收)",
                "当日未配对数量 × (标价 – 未配对成交均价)",
                "当日回转数量 × (回转卖出均价 – 回转买入均价)",
                "– 今日手续费 – 今日税",
                "今日未实现 + 今日已实现 + 费税",
                "基准损益 + 交易损益",
                "至昨已实现 + 至昨未实现 + 今日盈亏",
            ]
        );
        assert_eq!(
            tips(&EN),
            [
                "Start-of-day position × (previous close – start-of-day cost)",
                "Realized P&L since the position was opened, fees and taxes included, before today",
                "Start-of-day position × (mark – previous close)",
                "Unmatched quantity of the day × (mark – average unmatched price)",
                "Round-trip quantity of the day × (average round-trip sell price – average round-trip buy price)",
                "– today's fees – today's taxes",
                "Today unrealized + today realized + fees and taxes",
                "Baseline P&L + trading P&L",
                "Realized to yesterday + unrealized to yesterday + today's P&L",
            ]
        );
        assert_eq!(
            (z.pos_legs_unknown, z.pos_legs_partial),
            ("尚未获取当日成交数据", "部分代码尚未获取当日成交数据")
        );
        assert_eq!(
            (EN.pos_legs_unknown, EN.pos_legs_partial),
            (
                "Today's fills are not known yet",
                "Today's fills of some symbols are not known yet"
            )
        );
        // Minus signs are U+2013: the embedded font has no U+2212.
        for (name, text) in z.all().into_iter().chain(EN.all()) {
            assert!(!text.contains('\u{2212}'), "{name}: {text:?}");
        }
        assert_eq!(
            (z.pos_add_target, z.pos_empty, z.plan_empty),
            ("＋目标", "暂无持仓", "暂无计划")
        );
        assert_eq!(
            (
                z.pos_cash,
                z.pos_total_value,
                z.pos_equity,
                z.pos_market_value,
                z.pos_col_weight
            ),
            ("资金", "总市值", "总资产", "市值", "贡献比率")
        );
        assert_eq!(
            (z.pos_exposure, z.pos_exposure_tip, z.pos_pnl_pct_tip),
            ("持仓占比", "总市值 ÷ 总资产", "至今盈亏 ÷ 初始资金")
        );
        assert_eq!(
            (z.pos_col_last, z.tkt_use_latest, z.tgt_waiting_price),
            ("标价", "用标价", "等待标价")
        );
        assert_eq!(
            (z.pos_unavailable, z.pos_not_served, z.pos_timed_out),
            ("仓位服务暂不可用", "服务器未提供仓位服务", "持仓查询超时")
        );
        assert_eq!((z.pos_tomorrow, z.msg_target), ("(明日)", "目标"));
        // The tips of the summary's labels and of the column headers.
        assert_eq!(
            [z.pos_cash_tip, z.pos_total_value_tip, z.pos_value_tip, z.pos_equity_tip],
            [
                "初始资金 + 已实现损益 – 持仓成本",
                "(数量 × 标价) 总和",
                "数量 × 标价",
                "资金 + 总市值",
            ]
        );
        assert_eq!(
            (z.pos_last_tip, z.pos_avg_cost_tip, z.pos_weight_tip),
            (
                "最新 5 分钟 K 线收盘价；没有时为服务器标价",
                "FIFO 剩余持仓成本（含费税）÷ 数量",
                "|市值| ÷ 各持仓 |市值| 总和"
            )
        );
        // The established cost (the FIFO cost of the position left) and the liquidation cost (the
        // round's closes); the spread is taken from the established cost. The orders list's
        // average is the order's average fill price.
        assert_eq!(
            (z.pos_col_avg_cost, z.pos_col_liq_cost, z.col_avg_cost),
            ("建仓成本", "平仓成本", "成交均价")
        );
        assert_eq!(
            (EN.pos_col_avg_cost, EN.pos_col_liq_cost, EN.col_avg_cost),
            ("Established cost", "Liquidation cost", "Avg fill price")
        );
        assert_eq!(
            (z.pos_liq_cost_tip, z.pos_spread_tip),
            (
                "本轮平仓成交（扣费税）÷ 平仓数量，持仓归零后重新起算",
                "(标价 – 建仓成本) ÷ 建仓成本"
            )
        );
        assert_eq!(
            (EN.pos_avg_cost_tip, EN.pos_liq_cost_tip, EN.pos_spread_tip),
            (
                "FIFO cost of the position left (fees and taxes included) ÷ quantity",
                "Closes of the round (net of fees and taxes) ÷ quantity closed; starts again once the position is back to zero",
                "(Mark – established cost) ÷ established cost",
            )
        );
        assert_eq!(
            [
                z.pos_round_since,
                z.pos_round_before_tracking,
                z.pos_round_closed,
                z.pos_round_ended,
                z.pos_round_prev
            ],
            ["起算日", "上线前持仓", "平仓", "今日结束的一轮", "今日结束的上一轮"]
        );
        assert_eq!(EN.pos_round_before_tracking, "Held before tracking");
        // The tasks keep their average cost goal.
        assert!(!z
            .all()
            .iter()
            .any(|(name, text)| name.starts_with("task_") && (text.contains("建仓成本") || text.contains("平仓成本"))));
        // `最新价` is `标价` everywhere.
        for (name, text) in z.all() {
            assert!(!text.contains("最新价"), "{name}: {text:?}");
        }
        assert_eq!(
            (z.pos_add_target_hint, z.tgt_code_not_a_share),
            ("输入 A 股代码设置目标", "须为 6 位 A 股代码")
        );
        // One-character row buttons, like the order list's 删 and 改; the hover names the action and
        // the windows keep their full titles.
        assert_eq!(
            (z.pos_action_target, z.pos_action_open, z.pos_action_close),
            ("计", "建", "平")
        );
        assert_eq!(
            (
                z.pos_action_target_hint,
                z.pos_action_open_hint,
                z.pos_action_close_hint
            ),
            (
                "设置或修改目标",
                "建仓：买入，限价，当日有效",
                "平仓：卖出，限价，当日有效"
            )
        );
        assert_eq!(
            (z.tkt_title_open, z.tkt_title_close, z.tgt_title),
            ("建仓", "平仓", "目标")
        );
        for label in [
            z.pos_action_target,
            z.pos_action_open,
            z.pos_action_close,
            z.action_cancel,
            z.action_replace,
        ] {
            assert_eq!(label.chars().count(), 1, "{label}");
        }
        // English: short labels, the hover in full words.
        assert_eq!(
            (EN.tab_plan, EN.pos_col_weight, EN.plan_empty),
            ("Plan", "Weight", "No plans")
        );
        assert_eq!(
            (EN.pos_cash, EN.pos_total_value, EN.pos_col_last),
            ("Funds", "Market value", "Mark")
        );
        assert_eq!(EN.pos_cash_tip, "Deposits + realized P&L – cost of open positions");
        assert_eq!(
            (EN.pos_exposure, EN.pos_exposure_tip, EN.pos_pnl_pct_tip),
            ("Exposure", "Market value ÷ equity", "P&L to date ÷ deposits")
        );
        assert_eq!(
            (EN.pos_action_target, EN.pos_action_open, EN.pos_action_close),
            ("Target", "Open", "Close")
        );
        assert_eq!(
            (
                EN.pos_action_target_hint,
                EN.pos_action_open_hint,
                EN.pos_action_close_hint
            ),
            (
                "Set or change the target",
                "Open: buy with a limit order for the day",
                "Close: sell with a limit order for the day"
            )
        );
        assert_eq!((EN.tkt_title_open, EN.tkt_title_close), ("Open", "Close"));
        // The columns of both tabs, in the order the tables draw them; the plan is for its day, so
        // its headers do not say so.
        assert_eq!(
            crate::ui::positions::columns(z),
            [
                "操作",
                "商品",
                "数量",
                "贡献比率",
                "市值",
                "建仓成本",
                "平仓成本",
                "标价",
                "%",
                "至昨未实现",
                "至昨已实现",
                "基准损益",
                "今日未实现",
                "今日已实现",
                "费税",
                "交易损益",
                "今日盈亏",
                "至今盈亏",
                "%",
                "最大回撤",
                "恢复因子",
            ]
        );
        assert_eq!(
            crate::ui::plan::columns(z, false),
            [
                "操作",
                "商品",
                "数量",
                "昨收价",
                "目标方向",
                "目标金额",
                "成交金额",
                "目标数量",
                "成交数量",
                "完成率",
                "挂单率",
                "目标率"
            ]
        );
        assert_eq!(
            crate::ui::positions::columns(&EN),
            [
                "Actions",
                "Instrument",
                "Qty",
                "Weight",
                "Value",
                "Established cost",
                "Liquidation cost",
                "Mark",
                "%",
                "Unrealized to yesterday",
                "Realized to yesterday",
                "Baseline P&L",
                "Today unrealized",
                "Today realized",
                "Fees and taxes",
                "Trading P&L",
                "Today's P&L",
                "P&L to date",
                "%",
                "Max drawdown",
                "Recovery factor",
            ]
        );
        assert_eq!(
            crate::ui::plan::columns(&EN, false),
            [
                "Actions",
                "Instrument",
                "Qty",
                "Prev close",
                "Target",
                "Target amount",
                "Traded amount",
                "Target qty",
                "Traded qty",
                "Done",
                "Working",
                "Covered"
            ]
        );
        assert!(crate::ui::plan::columns(z, true).iter().all(|h| !h.contains("今日")));
        assert!(crate::ui::plan::columns(&EN, true)
            .iter()
            .all(|h| !h.to_lowercase().contains("today")));
        // The marks of the latest price are the same in both languages.
        assert_eq!(
            (EN.pos_mark_forming, EN.pos_mark_server),
            (z.pos_mark_forming, z.pos_mark_server)
        );
    }

    #[test]
    fn the_drawdown_texts_use_the_agreed_words() {
        let z = &ZH_CN;
        // The columns' names, as asked for, and the tips of the headers and the summary's labels.
        assert_eq!((z.pos_col_mdd, z.pos_col_recovery), ("最大回撤", "恢复因子"));
        assert_eq!(
            (EN.pos_col_mdd, EN.pos_col_recovery),
            ("Max drawdown", "Recovery factor")
        );
        assert_eq!(
            [
                z.pos_mdd_tip,
                z.pos_recovery_tip,
                z.pos_mdd_account_tip,
                z.pos_recovery_account_tip
            ],
            [
                "本轮盈亏自高点的最大回落 ÷ 初始资金；持仓归零后重新起算",
                "本轮盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00",
                "至今盈亏自高点的最大回落 ÷ 初始资金",
                "区间盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00",
            ]
        );
        assert_eq!(
            [EN.pos_mdd_tip, EN.pos_recovery_tip, EN.pos_mdd_account_tip, EN.pos_recovery_account_tip],
            [
                "Largest fall of the round's P&L from its high ÷ deposits; starts again once the position is back to zero",
                "Round P&L ÷ max drawdown amount; 0.00 without a drawdown",
                "Largest fall of the P&L to date from its high ÷ deposits",
                "P&L since the start day ÷ max drawdown amount; 0.00 without a drawdown",
            ]
        );
        // The words of the hovers.
        let words = |t: &Texts| {
            [
                t.pos_dd_high,
                t.pos_dd_now,
                t.pos_dd_fall,
                t.pos_dd_prior,
                t.pos_dd_round_pnl,
                t.pos_dd_window_pnl,
            ]
        };
        assert_eq!(
            words(z),
            ["高点", "当前", "回撤", "已计入最大回撤", "本轮盈亏", "区间盈亏"]
        );
        assert_eq!(
            words(&EN),
            [
                "High",
                "Now",
                "Drawdown",
                "Max drawdown counted so far",
                "Round P&L",
                "P&L since the start day"
            ]
        );
        // The row's `%`, the summary's and the max drawdowns are all over the deposits.
        assert_eq!(
            (z.pos_dd_capital_note, EN.pos_dd_capital_note),
            ("分母为初始资金", "Over deposits")
        );
        assert_eq!(
            (z.pos_dd_pending, EN.pos_dd_pending),
            ("下次收盘后开始计算", "Starts at the next close")
        );
        assert_eq!(
            (z.pos_dd_tiny, EN.pos_dd_tiny),
            (
                "不足 0.01%，恢复因子记为 0.00",
                "is below 0.01%; recovery factor shown as 0.00"
            )
        );
        // The definition of the account's P&L since its start day takes the day in Chinese.
        assert_eq!(
            z.pos_dd_window_def.replace("{day}", "2026-11-19"),
            "区间盈亏 = 至今盈亏 – 起算日 2026-11-19 的至今盈亏"
        );
        assert_eq!(
            EN.pos_dd_window_def,
            "P&L since the start day = P&L to date – P&L to date on the start day"
        );
        // The start day and the round that ended today are the liquidation cost's words.
        assert_eq!((z.pos_round_since, z.pos_round_ended), ("起算日", "今日结束的一轮"));
        // Every other drawdown text is shown as it is; the minus signs are U+2013.
        for (t, zh) in [(&EN, false), (&ZH_CN, true)] {
            for (name, text) in t
                .all()
                .into_iter()
                .filter(|(n, _)| n.starts_with("pos_dd_") || n.contains("_mdd") || n.contains("_recovery"))
            {
                let fields = usize::from(zh && name == "pos_dd_window_def");
                assert_eq!(text.matches('{').count(), fields, "{name}: {text:?}");
                assert!(!text.contains('\u{2212}') && !text.contains('\n'), "{name}: {text:?}");
            }
        }
    }

    #[test]
    fn the_target_dialog_and_the_order_windows_use_the_requested_terms() {
        let z = &ZH_CN;
        assert_eq!(
            (z.tgt_title, z.tgt_side, z.tgt_optional, z.tgt_preview),
            ("目标", "方向", "（选填）", "试算")
        );
        assert_eq!(
            (
                z.tgt_estimated,
                z.tgt_of_equity,
                z.tgt_traded,
                z.tgt_gap,
                z.tgt_after_working
            ),
            ("预估成交额", "占账户", "今日成交", "差额", "（已扣在途）")
        );
        assert_eq!(
            (z.tgt_save, z.tgt_clear, z.tgt_cancel, z.tgt_last_change),
            ("保存", "清除目标", "取消", "上次调整")
        );
        assert_eq!(z.tgt_conflict, "目标已被其他连接修改，已重新加载");
        assert_eq!(
            (z.tgt_not_saved, z.tgt_unsupported, z.pos_targets_off),
            ("目标未保存", "服务器不支持目标", "服务器未提供目标功能")
        );
        assert_eq!(
            (z.tgt_reason_market, z.tgt_reason_amount, z.tgt_reason_count),
            ("仅支持 A 股", "金额超过上限", "目标数量已达上限")
        );
        assert_eq!(
            (z.pos_nothing_to_sell, z.tgt_over_equity, z.tkt_t1_unconfirmed),
            ("无可卖持仓", "超过账户总资产", "无法确认 T+1")
        );
        // The order windows follow the row's direction: the open window of a short position sells
        // more, its close window buys it back.
        assert_eq!(
            (
                z.pos_action_add_short_hint,
                z.pos_action_open_short_hint,
                z.tkt_add_short_hint,
                z.tkt_open_short_hint,
                z.tkt_no_sell_target
            ),
            (
                "建仓：卖出，增加空头持仓，限价，当日有效",
                "建仓：卖出，建立空头持仓，限价，当日有效",
                "增加空头持仓",
                "建立空头持仓",
                "未设置卖出目标"
            )
        );
        assert_eq!(
            (EN.pos_action_add_short_hint, EN.tkt_no_sell_target),
            (
                "Open: sell to add to the short position with a limit order for the day",
                "No sell target"
            )
        );
        assert_eq!(
            (z.pos_action_cover_hint, z.tkt_cover_hint, z.pos_coverable),
            ("平仓：买入，买回空头持仓，限价，当日有效", "买回空头持仓", "可买回")
        );
        assert_eq!(
            (z.pos_cover_working, z.pos_cover_odd_only),
            ("在途买单已覆盖空头持仓", "剩余空头不足一手，无法按手买回")
        );
        assert_eq!(
            (z.tkt_cover_odd_lot.replace("{n}", "50"), z.tkt_clamped_cover),
            ("零股 50 股无法按手买回".to_string(), "已按可买回数量调整")
        );
        assert_eq!(
            EN.tkt_cover_odd_lot.replace("{n}", "50"),
            "The odd lot of 50 shares cannot be bought back in lots"
        );
        assert_eq!(
            (
                z.tkt_use_latest,
                z.tkt_amount,
                z.tkt_pct,
                z.tkt_order_amount,
                z.tkt_confirm
            ),
            ("用标价", "金额", "百分比", "委托金额", "确定")
        );
        assert_eq!(
            (z.tkt_no_buy_target, z.tkt_target_reached),
            ("未设置买入目标", "已达成目标（含在途）")
        );
        assert_eq!(z.tkt_queue_hint, "非交易时段：委托将进入中台收单，开盘前送出");
        assert_eq!(
            (z.pos_working_estimated, z.market_fill_hint),
            ("市价单以标价估算", "把标价填入价格栏")
        );
        for t in [&EN, &ZH_CN] {
            assert!(t.tgt_note_too_long.contains("{max}") && t.tkt_cover_odd_lot.contains("{n}"));
            assert!(t.tkt_over_cash.contains("{avail}") && !t.tkt_over_cash.contains("{safe}"));
            assert!(t.tkt_over_cash_reduced.contains("{avail}") && t.tkt_over_cash_reduced.contains("{safe}"));
        }
        assert_eq!(
            z.tkt_over_cash_reduced
                .replace("{avail}", "1,000,000.00")
                .replace("{safe}", "658,000.00"),
            "超过可用资金（可用 1,000,000.00，扣除未回报买单后 658,000.00）"
        );
    }

    #[test]
    fn risk_control_uses_the_requested_terms() {
        let z = &ZH_CN;
        assert_eq!(
            [z.risk_col_range, z.risk_col_level, z.risk_col_ccy],
            ["库存要求", "当前水平", "币别"]
        );
        // The words of the hovers.
        assert_eq!(
            [z.risk_col_base, z.risk_col_lower, z.risk_col_upper],
            ["基准", "下限", "上限"]
        );
        assert_eq!(
            [
                z.risk_limit,
                z.risk_used,
                z.risk_remaining,
                z.risk_synced,
                z.risk_waiting_sync
            ],
            ["额度", "已用", "剩余", "换日", "待换日同步"]
        );
        assert_eq!(
            (z.risk_not_served, z.risk_market_off, z.risk_shadow),
            ("服务器未提供风控", "该市场风控未启用", "（{markets} 试运行）")
        );
        assert_eq!((z.risk_source_default, z.risk_source_manager), ("默认", "经理人"));
        // The order windows' checks, as worded for the refusals they foresee.
        let checks = |t: &Texts| {
            [
                t.tkt_risk_above_upper,
                t.tkt_risk_below_lower,
                t.tkt_risk_day_limit,
                t.tkt_risk_not_sellable,
            ]
        };
        assert_eq!(
            checks(z).map(|c| c.split('（').next().unwrap_or_default()),
            ["超过库存上限", "低于库存下限", "超过当日剩余额度", "可卖数量不足"]
        );
        for t in [&EN, &ZH_CN] {
            assert!(
                t.risk_shadow.contains("{markets}")
                    && t.risk_previous_day.contains("{day}")
                    && t.tkt_risk_day_limit.contains("{amount}")
            );
            for check in [t.tkt_risk_above_upper, t.tkt_risk_below_lower, t.tkt_risk_not_sellable] {
                assert!(check.contains("{n}"), "{check}");
            }
            // Formulas take U+2013 for minus, which the embedded font has.
            assert!(t.risk_level_tip.contains('–'));
        }
        assert_eq!(EN.risk_shadow.replace("{markets}", "FX"), "(FX trial run)");
    }

    #[test]
    fn the_tasks_tab_uses_the_requested_terms() {
        let z = &ZH_CN;
        assert_eq!(
            [z.side_trade, z.side_tasks, z.task_empty, z.task_off],
            ["交易", "任务", "暂无任务", "服务器未提供任务功能"]
        );
        assert_eq!(z.side_trade_hint, "下单表单的代码已更新");
        assert_eq!(
            [z.task_col_goal, z.task_col_today, z.task_col_now, z.task_col_left],
            ["目标", "今日", "当前", "剩余"]
        );
        assert_eq!([z.task_deadline, z.task_eval_line], ["期限", "08:00 判定"]);
        assert_eq!(
            [z.task_met_pending, z.task_changed_badge],
            ["已达标（待明日 08:00 确认）", "已修改"]
        );
        assert_eq!(z.task_closed_group.replace("{n}", "7"), "已结束（7 天内）");
        assert_eq!(z.task_days_left.replace("{n}", "3"), "剩 3 天");
        assert_eq!(
            z.task_revision
                .replace("{n}", "2")
                .replace("{time}", "11/12 10:05")
                .replace("{fields}", "目标、期限"),
            "r2 · 11/12 10:05 修改（目标、期限）"
        );
        assert_eq!(
            z.task_notice_new.replace("{symbol}", "贵州茅台 (600519)"),
            "新任务：贵州茅台 (600519)"
        );
        assert_eq!(
            (
                z.task_notice_achieved.replace("{symbol}", "600519"),
                z.task_notice_missed.replace("{symbol}", "600519")
            ),
            ("任务达成：600519".to_string(), "任务未达成：600519".to_string())
        );
        for t in [&EN, &ZH_CN] {
            assert!(t.task_days_left.contains("{n}") && t.task_closed_group.contains("{n}"));
            assert!(
                t.task_revision.contains("{n}")
                    && t.task_revision.contains("{time}")
                    && t.task_revision.contains("{fields}")
            );
            assert!(
                t.task_created.contains("{n}") && t.task_created.contains("{time}") && t.task_ended.contains("{time}")
            );
            assert!(
                t.task_prev.contains("{goals}")
                    && t.task_prev.contains("{deadline}")
                    && t.task_qty_tip.contains("{shares}")
            );
            for notice in [t.task_notice_new, t.task_notice_achieved, t.task_notice_missed] {
                assert!(notice.contains("{symbol}"), "{notice}");
            }
        }
    }

    #[test]
    fn the_instrument_master_uses_the_requested_terms() {
        let z = &ZH_CN;
        // The column of code and name together; a code field keeps its label.
        assert_eq!((z.col_instrument, EN.col_instrument), ("商品", "Instrument"));
        assert_eq!((z.pos_col_symbol, z.order_symbol), ("代码", "商品代码"));
        assert_eq!(
            z.inst_status.replace("{n}", "5223").replace("{state}", z.inst_latest),
            "5223 个商品 (最新)"
        );
        assert_eq!(
            z.inst_status.replace("{n}", "5223").replace("{state}", z.inst_updating),
            "5223 个商品 (更新中)"
        );
        assert_eq!(z.inst_trading_day.replace("{day}", "11/26"), "交易日 11/26");
        assert_eq!(
            [z.inst_not_listed, z.inst_unsupported, z.inst_outside],
            ["商品档中没有此代码", "暂不支持交易", "超出涨跌停，交易所将拒单"]
        );
        for t in [&EN, &ZH_CN] {
            assert!(
                t.inst_status.contains("{n}")
                    && t.inst_status.contains("{state}")
                    && t.inst_trading_day.contains("{day}")
            );
            assert!(
                t.inst_published.contains("{time}")
                    && t.inst_rows.contains("{n}")
                    && t.inst_last_error.contains("{reason}")
            );
            assert!(t.inst_saved_hint.contains("{time}"));
        }
    }

    #[test]
    fn the_announcement_texts_use_the_agreed_words() {
        let z = &ZH_CN;
        assert_eq!(
            [
                z.announce_tag,
                z.announce_ended,
                z.announce_maintenance,
                z.announce_close
            ],
            ["公告", "已结束", "系统维护中", "关闭"]
        );
        assert_eq!(
            [
                EN.announce_tag,
                EN.announce_ended,
                EN.announce_maintenance,
                EN.announce_close
            ],
            ["Announcement", "Ended", "Under maintenance", "Close"]
        );
        assert_eq!(
            (
                z.announce_until.replace("{time}", "16:25"),
                EN.announce_until.replace("{time}", "16:25")
            ),
            ("预计 16:25 结束".to_string(), "Until about 16:25".to_string())
        );
        assert_eq!(
            (
                z.announce_more.replace("{n}", "2"),
                EN.announce_more.replace("{n}", "2")
            ),
            ("另有 2 则".to_string(), "2 more".to_string())
        );
        assert_eq!(
            z.announce_last_maintenance.replace("{text}", "系统维护升级中。"),
            "最近的维护公告：系统维护升级中。"
        );
        assert_eq!(
            EN.announce_last_maintenance.replace("{text}", "Back soon."),
            "Last maintenance notice: Back soon."
        );
        for t in [&EN, &ZH_CN] {
            let with: [(&str, &[&str]); 7] = [
                (t.announce_tag, &[]),
                (t.announce_ended, &[]),
                (t.announce_until, &["{time}"]),
                (t.announce_more, &["{n}"]),
                (t.announce_maintenance, &[]),
                (t.announce_close, &[]),
                (t.announce_last_maintenance, &["{text}"]),
            ];
            for (text, fields) in with {
                assert_eq!(text.matches('{').count(), fields.len(), "{text:?}");
                assert!(fields.iter().all(|f| text.contains(f)), "{text:?} takes {fields:?}");
            }
        }
    }

    #[test]
    fn the_menu_lists_every_language_once_named_in_its_own_language() {
        assert_eq!(LANGUAGES, [(Lang::ZhCn, "简体中文"), (Lang::En, "English")]);
        for lang in Lang::ALL {
            assert_eq!(
                LANGUAGES.iter().filter(|(l, _)| *l == lang).count(),
                1,
                "{lang} is listed once"
            );
        }
        assert_eq!(LANGUAGES.len(), Lang::ALL.len());
        let (_, zh) = LANGUAGES[0];
        assert!(
            zh.chars().all(|c| !TRADITIONAL_ONLY.contains(c)),
            "{zh} is Simplified Chinese"
        );
    }
}
