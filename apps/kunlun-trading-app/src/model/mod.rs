//! Window-independent state: order list, report log, notifications, log buffer, form
//! input, A-share quantities in lots, the live price of the order form's symbol, the chart's
//! bars, the volume profile anchored on swing points and the volume tone of the chart's bars,
//! the price lines of the open orders, the average-cost line of the position and the fills on the
//! chart ([`order_lines`], [`cost_line`], [`fill_marks`]), time formatting, and the positions tab:
//! positions with live PnL from the latest 5-minute bar and when they are asked for again
//! ([`positions`]), the PnL of a position split into what it held to yesterday, what the position
//! of the open made today and what today's trades made ([`day_pnl`]), the max drawdown and
//! recovery factor of the positions and of the account read at the live price ([`drawdown`]), the
//! target fields of a symbol ([`targets`]), the working orders of a symbol and side
//! ([`working`]), the market-data subscriptions shared by the order form and the
//! positions ([`subscriptions`]), the target dialog with its preview and the answers to a target
//! change ([`target_dialog`]), the buy and sell order windows with their linked inputs,
//! sellable quantity and cash check ([`ticket`]), the account's risk control as the plan tab
//! and the order windows read it ([`risk`]), the account's tasks with their live figures and
//! notices ([`tasks`]), and the daily A-share instrument master with when it is read, the code
//! search and the price hints of the new order form ([`instruments`]), the finder that narrows it down
//! by industry, board and text ([`instrument_finder`]), and the step
//! of the price fields' arrows ([`price_step`]); an A-share replace done as a
//! cancel and a new order ([`amend`]), the chart's bars kept between loads ([`bar_cache`]), right
//! clicks on the chart told apart into single and double ones ([`chart_clicks`]), the chart's price
//! zoom ([`price_zoom`]), the previous close the plan's target quantities are worked out at
//! ([`plan_price`]), the quantity shortcuts of the new order form ([`qty_shortcuts`]) and the
//! names, crops and PNG files of screenshots ([`screenshot`]); the system announcements with their
//! banners and the maintenance notice ([`announcements`]); the columns the tabs hide
//! ([`columns`]), kept for each account on this computer ([`column_store`]); the codes and names
//! of the last instrument master read, kept for the next run ([`instrument_store`]); the folder
//! `cache/` both are kept in ([`cache_file`]); the tables a tab exports ([`export`]), drawn with
//! the embedded fonts into an image ([`table_image`]) and onto the pages of a PDF ([`pdf`]); the
//! lines, objects and marks a host that embeds the App asks the chart and the position
//! table to show ([`extra_layer`], [`chart_objects`], [`row_marks`]); the objects are placed by
//! time and price on the chart's axis ([`chart`]).
//!
//! Nothing here depends on egui, so every rule is unit-tested without a window.

pub mod amend;
pub mod announcements;
pub mod bar_cache;
pub mod brand;
pub mod cache_file;
pub mod chart;
pub mod chart_clicks;
pub mod chart_objects;
pub mod column_store;
pub mod columns;
pub mod cost_line;
pub mod day_pnl;
pub mod drawdown;
pub mod export;
pub mod extra_layer;
pub mod fill_marks;
pub mod host_tab;
pub mod input;
pub mod instrument_finder;
pub mod instrument_store;
pub mod instruments;
pub mod log;
pub mod lots;
pub mod market;
pub mod money;
pub mod notices;
pub mod order_lines;
pub mod orders;
pub mod pdf;
pub mod plan_price;
pub mod positions;
pub mod price_step;
pub mod price_zoom;
pub mod qty_shortcuts;
pub mod reports;
pub mod risk;
pub mod row_marks;
pub mod screenshot;
pub mod subscriptions;
pub mod table_image;
pub mod target_dialog;
pub mod targets;
pub mod tasks;
pub mod ticket;
pub mod timefmt;
pub mod volume_profile;
pub mod volume_tone;
pub mod working;

#[cfg(test)]
mod tests;
