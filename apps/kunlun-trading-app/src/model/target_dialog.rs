//! The target dialog of an A-share symbol: the side, amount and note being set, the preview of that
//! target against the day's trades, the working orders and the account, and what became of the
//! change sent to the position service.
//!
//! # Symbol
//!
//! A dialog opened for a symbol ([`TargetDialog::open`]) keeps it. A dialog for a new target
//! ([`TargetDialog::new_target`]) has a code field instead: the symbol is the code typed when it is
//! a six-digit A-share symbol ([`market_symbol`]), and none otherwise; without one nothing is
//! previewed and nothing can be sent ([`Blocked::NoCode`], [`Blocked::NotAShare`]). When the code
//! names another symbol the dialog is based on that symbol's row of the targets answer: an active
//! target fills the fields; without one the fields keep what was typed, unless they came from the
//! previous symbol's target, which empties them. The code is fixed while a change waits.
//!
//! # Fields
//!
//! The dialog opens with the symbol's active target (side, amount, note), or empty on the buy
//! side, and keeps the symbol's row of the targets answer as it was then. A change is based on
//! that row's version (0 without a row), so a change made elsewhere in between is answered as a
//! conflict instead of being overwritten; a change sent again after no answer carries the same
//! version. The amount takes thousands separators and at most two decimals and is rewritten with
//! separators when the field is left; the note is optional, at most [`MAX_TARGET_NOTE_LEN`] bytes
//! without its surrounding spaces.
//!
//! # Preview
//!
//! For the side and amount typed ([`TargetDialog::preview`]): the target quantity at the plan's
//! previous close, as on the plan tab ([`super::plan_price`]), and the amount it comes to, that
//! amount's share of the account's equity, the day's trades
//! and the completion signed by that side, the working orders of that side and the gap after them
//! ([`TargetFigures`]). Two things are pointed out and never refused: a sell target with nothing
//! to sell, and an estimated amount above the equity.
//!
//! # Answers
//!
//! | Answer to the change | The dialog |
//! |---|---|
//! | status 0 | closes; the row answered is the symbol's row from then on |
//! | 5013 | stays with the symbol's row as it is now: side, amount, note and version reloaded |
//! | 5014, or a `Reject 4005` of the change | stays and says why by the server's rules: A-shares only, an amount above [`MAX_TARGET_AMOUNT`], [`MAX_TARGETS`] active targets |
//! | 6000, 6001, 6003, or no answer within [`QUERY_TIMEOUT_US`] | stays: the position service is unavailable; saving again is allowed |
//! | 4004, or a `Reject 4004` of the change | stays: the server does not support targets |
//! | any other status (2206 …) | stays and names the status |
//! | not sent, or the connection dropped | stays and names the error |
//!
//! A `Reject` that refuses a change carries no request ID; it ends the change that waits, the only
//! one the dialog sends at a time.

use kunlun_client::{
    Amount, ClientError, Market, Price, QueryResult, RejectCode, Side, TargetRequest, TargetSnapshot,
    MAX_TARGET_NOTE_LEN,
};

use super::input::FieldError;
use super::market::market_symbol;
use super::money::{cents, grouped};
use super::plan_price::PlanPrice;
use super::positions::QUERY_TIMEOUT_US;
use super::targets::{ratio_bp, Legs, TargetFigures};
use super::ticket::parse_amount;
use super::working::Working;

/// Largest amount of a target the position service takes by default (10,000,000,000.00).
pub const MAX_TARGET_AMOUNT: Amount = Amount(10_000_000_000 * 10_000_000_000);

/// Active targets an account may hold for one target day by default.
pub const MAX_TARGETS: usize = 200;

/// What a button of the dialog sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Sets the target to the side and amount typed
    Save,
    /// Clears the target
    Clear,
}

/// Why the position service did not take a change, by its rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefuseReason {
    /// Targets exist for A-shares only
    Market,
    /// The amount is above [`MAX_TARGET_AMOUNT`]
    Amount,
    /// The account holds [`MAX_TARGETS`] active targets of other symbols
    Count,
    /// None of these; the status as it came
    Other(u16),
}

/// What became of the last change.
#[derive(Debug, Clone)]
pub enum TargetOutcome {
    /// Changed elsewhere first; the dialog now shows the symbol's row as it is
    Conflict,
    /// Not taken, for this reason
    Refused(RefuseReason),
    /// The position service is unavailable: this status, or no answer in time
    Unavailable(Option<u16>),
    /// The server does not support targets
    Unsupported,
    /// Answered with another status
    Failed(u16),
    /// Not sent, or the connection dropped
    Error(ClientError),
}

/// Why a button of the dialog is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// A change waits for its answer
    Pending,
    /// The server serves no targets
    NotServed,
    /// The code field of a new target is empty
    NoCode,
    /// The code typed is not a six-digit A-share symbol
    NotAShare,
    /// The amount cannot be used
    Amount(FieldError),
    /// The note is longer than [`MAX_TARGET_NOTE_LEN`] bytes
    NoteTooLong,
    /// The symbol has no target to clear
    NoTarget,
}

/// What the preview reads from the rest of the application, every frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DialogInputs {
    /// Latest price of the symbol (the price of its positions row)
    pub latest: Option<Price>,
    /// The price the target quantity is worked out at: the plan's previous close
    /// ([`super::plan_price`])
    pub plan: Option<PlanPrice>,
    /// The day's buy and sell totals of the symbol (its row of the targets answer)
    pub legs: Legs,
    /// Working orders of the side being set
    pub same: Working,
    /// Working orders of the other side
    pub opposite: Working,
    /// The account's equity
    pub equity: Option<Amount>,
    /// Shares that may be sold (T+1, less the working sells)
    pub sellable: u64,
}

/// The preview of the target typed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Preview {
    /// Figures of the side and amount typed; `None` while the amount cannot be used
    pub figures: Option<TargetFigures>,
    /// The estimated amount's share of the equity, in basis points
    pub of_equity_bp: Option<i64>,
    /// The estimated amount is above the equity
    pub over_equity: bool,
    /// A sell target and nothing may be sold
    pub nothing_to_sell: bool,
}

/// Why the position service refused a change of `amount` (`None` for a clear) of a symbol of
/// `market` with `others` active targets of other symbols, answered `code`.
pub fn refuse_reason(market: Market, amount: Option<Amount>, others: usize, code: u16) -> RefuseReason {
    if market != Market::CnA {
        RefuseReason::Market
    } else if amount.is_some_and(|a| a > MAX_TARGET_AMOUNT) {
        RefuseReason::Amount
    } else if amount.is_some() && others >= MAX_TARGETS {
        RefuseReason::Count
    } else {
        RefuseReason::Other(code)
    }
}

/// The change waiting for its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingChange {
    request_id: u32,
    sent_us: u64,
    kind: ChangeKind,
}

/// The target dialog of one A-share symbol.
#[derive(Debug, Clone)]
pub struct TargetDialog {
    /// The symbol; `None` while the code typed names none
    symbol: Option<String>,
    /// Code field text of a new target; `None` for a dialog opened for a symbol
    code: Option<String>,
    /// The symbol's row of the targets answer the next change is based on
    row: Option<TargetSnapshot>,
    /// Side being set
    pub side: Side,
    /// Amount field text
    pub amount_text: String,
    /// Note field text
    pub note: String,
    pending: Option<PendingChange>,
    outcome: Option<TargetOutcome>,
}

impl TargetDialog {
    /// The dialog of `symbol` whose row of the targets answer is `row`.
    pub fn open(symbol: impl Into<String>, row: Option<TargetSnapshot>) -> TargetDialog {
        TargetDialog::with(Some(symbol.into()), None, row)
    }

    /// The dialog of a new target whose code field starts with `code`; `row_of` gives the row of
    /// the targets answer of the symbol the code names.
    pub fn new_target(code: impl Into<String>, row_of: impl FnOnce(&str) -> Option<TargetSnapshot>) -> TargetDialog {
        let code = code.into();
        let symbol = market_symbol(&code);
        let row = symbol.as_deref().and_then(row_of);
        TargetDialog::with(symbol, Some(code), row)
    }

    fn with(symbol: Option<String>, code: Option<String>, row: Option<TargetSnapshot>) -> TargetDialog {
        let mut d = TargetDialog {
            symbol,
            code,
            row: None,
            side: Side::Buy,
            amount_text: String::new(),
            note: String::new(),
            pending: None,
            outcome: None,
        };
        d.load(row);
        d
    }

    /// Bases the dialog on `row`: an active target fills the fields, none empties amount and note.
    fn load(&mut self, row: Option<TargetSnapshot>) {
        match row.as_ref().and_then(|r| r.side.map(|side| (side, r))) {
            Some((side, r)) => {
                self.side = side;
                self.amount_text = grouped(r.amount);
                self.note = r.note.clone();
            }
            None => {
                self.amount_text.clear();
                self.note.clear();
            }
        }
        self.row = row;
    }

    /// The symbol; `None` while the code typed names none.
    pub fn symbol(&self) -> Option<&str> {
        self.symbol.as_deref()
    }

    /// The code field's text of a new target; `None` for a dialog opened for a symbol.
    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    /// Takes the code field's `text` of a new target (see the module documentation); `row_of`
    /// gives the row of the targets answer of the symbol it names. Nothing changes for a dialog
    /// opened for a symbol, or while a change waits.
    pub fn set_code(&mut self, text: String, row_of: impl FnOnce(&str) -> Option<TargetSnapshot>) {
        if self.code.is_none() || self.pending.is_some() {
            return;
        }
        let symbol = market_symbol(&text);
        self.code = Some(text);
        if symbol == self.symbol {
            return;
        }
        let row = symbol.as_deref().and_then(row_of);
        if row.as_ref().is_some_and(TargetSnapshot::has_target) || self.has_target() {
            self.load(row);
        } else {
            self.row = row;
        }
        self.symbol = symbol;
        self.outcome = None;
    }

    /// Why the code field names no symbol: empty, or not an A-share symbol; `None` once it names
    /// one.
    pub fn code_blocked(&self) -> Option<Blocked> {
        if self.symbol.is_some() {
            return None;
        }
        let empty = self.code.as_deref().is_none_or(|c| c.trim().is_empty());
        Some(if empty { Blocked::NoCode } else { Blocked::NotAShare })
    }

    /// The symbol's row the next change is based on.
    pub fn row(&self) -> Option<&TargetSnapshot> {
        self.row.as_ref()
    }

    /// Version the next change is based on: the row's, 0 without a row.
    pub fn base_rev(&self) -> u32 {
        self.row.as_ref().map_or(0, |r| r.rev)
    }

    /// Whether the row carries an active target.
    pub fn has_target(&self) -> bool {
        self.row.as_ref().is_some_and(TargetSnapshot::has_target)
    }

    /// The amount typed.
    pub fn amount(&self) -> Result<Amount, FieldError> {
        parse_amount(&self.amount_text)
    }

    /// Rewrites a valid amount with thousands separators (after the field is left).
    pub fn tidy_amount(&mut self) {
        if let Ok(a) = self.amount() {
            self.amount_text = grouped(a);
        }
    }

    /// The note sent: the field without its surrounding spaces.
    pub fn note_text(&self) -> &str {
        self.note.trim()
    }

    /// Whether the note is longer than the server takes.
    pub fn note_too_long(&self) -> bool {
        self.note_text().len() > MAX_TARGET_NOTE_LEN
    }

    /// Request ID of the change waiting for its answer.
    pub fn pending(&self) -> Option<u32> {
        self.pending.map(|p| p.request_id)
    }

    /// What became of the last change; `None` before one or while one waits.
    pub fn outcome(&self) -> Option<&TargetOutcome> {
        self.outcome.as_ref()
    }

    /// Why the button sending `kind` is off, with `served` whether the server serves targets.
    pub fn blocked(&self, kind: ChangeKind, served: bool) -> Option<Blocked> {
        if self.pending.is_some() {
            return Some(Blocked::Pending);
        }
        if !served {
            return Some(Blocked::NotServed);
        }
        if let Some(b) = self.code_blocked() {
            return Some(b);
        }
        match kind {
            ChangeKind::Save => {
                if let Err(e) = self.amount() {
                    return Some(Blocked::Amount(e));
                }
            }
            ChangeKind::Clear if !self.has_target() => {
                return Some(Blocked::NoTarget);
            }
            ChangeKind::Clear => {}
        }
        self.note_too_long().then_some(Blocked::NoteTooLong)
    }

    /// The change the button of `kind` sends; `None` without a symbol or when the amount cannot be
    /// used.
    pub fn request(&self, kind: ChangeKind) -> Option<TargetRequest> {
        let symbol = self.symbol.as_deref()?;
        let req = match kind {
            ChangeKind::Save => {
                let minor = u64::try_from(cents(self.amount().ok()?)).ok()?;
                TargetRequest::set(Market::CnA, symbol, self.side, minor, self.base_rev())
            }
            ChangeKind::Clear => TargetRequest::clear(Market::CnA, symbol, self.base_rev()),
        };
        Some(req.with_note(self.note_text()))
    }

    /// The change of `kind` went out as `request_id` at `now_us`.
    pub fn on_sent(&mut self, request_id: u32, kind: ChangeKind, now_us: u64) {
        self.pending = Some(PendingChange {
            request_id,
            sent_us: now_us,
            kind,
        });
        self.outcome = None;
    }

    /// The change could not be sent.
    pub fn on_not_sent(&mut self, e: ClientError) {
        self.outcome = Some(TargetOutcome::Error(e));
    }

    /// Takes the answer to the change in flight, with `others` the active targets of other symbols;
    /// `true` when the dialog closes.
    pub fn on_answer(&mut self, result: Result<QueryResult, ClientError>, others: usize) -> bool {
        let kind = self.pending.take().map_or(ChangeKind::Save, |p| p.kind);
        let r = match result {
            Ok(r) => r,
            Err(e) => {
                self.outcome = Some(TargetOutcome::Error(e));
                return false;
            }
        };
        let status = r.status;
        self.outcome = Some(match status {
            0 => {
                return true;
            }
            s if s == RejectCode::TargetConflict.as_u16() => {
                if let Some(row) = r.targets.into_iter().next() {
                    self.load(Some(row));
                }
                TargetOutcome::Conflict
            }
            s if s == RejectCode::TargetRejected.as_u16() => TargetOutcome::Refused(self.reason(kind, others, s)),
            s if s == RejectCode::UnsupportedMessage.as_u16() => TargetOutcome::Unsupported,
            s if [
                RejectCode::ServiceNotReady,
                RejectCode::RateLimited,
                RejectCode::DownstreamUnavailable,
            ]
            .iter()
            .any(|c| c.as_u16() == s) =>
            {
                TargetOutcome::Unavailable(Some(s))
            }
            s => TargetOutcome::Failed(s),
        });
        false
    }

    /// A `Reject` of a target change arrived without a request ID (`code` 4004 from a server that
    /// does not know the message, 4005 for a malformed one): it ends the change that waits.
    pub fn on_reject(&mut self, code: u16, others: usize) {
        let Some(p) = self.pending.take() else {
            return;
        };
        self.outcome = Some(if code == RejectCode::UnsupportedMessage.as_u16() {
            TargetOutcome::Unsupported
        } else if code == RejectCode::InvalidField.as_u16() {
            TargetOutcome::Refused(self.reason(p.kind, others, code))
        } else {
            TargetOutcome::Failed(code)
        });
    }

    /// Ends the change unanswered for [`QUERY_TIMEOUT_US`] at `now_us`, with `served` whether the
    /// server serves targets; `true` when it did.
    pub fn on_tick(&mut self, now_us: u64, served: bool) -> bool {
        match self.pending {
            Some(p) if now_us.saturating_sub(p.sent_us) >= QUERY_TIMEOUT_US => {
                self.pending = None;
                self.outcome = Some(if served {
                    TargetOutcome::Unavailable(None)
                } else {
                    TargetOutcome::Unsupported
                });
                true
            }
            _ => false,
        }
    }

    /// Microseconds from `now_us` until the change in flight times out.
    pub fn expires_in(&self, now_us: u64) -> Option<u64> {
        self.pending
            .map(|p| (p.sent_us + QUERY_TIMEOUT_US).saturating_sub(now_us))
    }

    /// Why a change of `kind` was refused with `code`.
    fn reason(&self, kind: ChangeKind, others: usize, code: u16) -> RefuseReason {
        let amount = match kind {
            ChangeKind::Save => self.amount().ok(),
            ChangeKind::Clear => None,
        };
        refuse_reason(Market::CnA, amount, others, code)
    }

    /// The preview of the side and amount typed; nothing without a symbol.
    pub fn preview(&self, inputs: &DialogInputs) -> Preview {
        if self.symbol.is_none() {
            return Preview::default();
        }
        let figures = self.amount().ok().map(|a| {
            TargetFigures::compute(
                self.side,
                a,
                inputs.legs,
                inputs.plan.map(|p| p.price),
                inputs.same,
                inputs.opposite,
            )
        });
        let of_equity_bp = figures.and_then(|f| ratio_bp(f.estimated_amount?, inputs.equity?));
        Preview {
            figures,
            of_equity_bp,
            over_equity: of_equity_bp.is_some_and(|bp| bp > 10_000),
            nothing_to_sell: self.side == Side::Sell && inputs.sellable == 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Ccy, QueryKind, TargetAction, TargetSource};

    use super::*;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// The symbol's row: a buy target of 3,000,000.00 at version 4 with a note.
    fn row(side: Option<Side>, amount: &str, rev: u32) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: 20_261_109,
            side,
            amount: amt(amount),
            rev,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: 20_261_109,
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            note: "分三天建仓".into(),
        }
    }

    fn answer(status: u16, targets: Vec<TargetSnapshot>) -> Result<QueryResult, ClientError> {
        Ok(QueryResult {
            request_id: 7,
            kind: QueryKind::Targets,
            status,
            orders: vec![],
            replies: vec![],
            positions: vec![],
            intraday: vec![],
            rounds: vec![],
            drawdowns: vec![],
            pnl: vec![],
            pnl_drawdowns: vec![],
            order_pnls: vec![],
            targets,
            cash: vec![],
            risk_plan: None,
            tasks: None,
            parts: 1,
        })
    }

    fn sent(side: Side, amount: &str) -> TargetDialog {
        let mut d = TargetDialog::open("600519", Some(row(Some(Side::Buy), "3000000", 4)));
        d.side = side;
        d.amount_text = amount.into();
        d.on_sent(7, ChangeKind::Save, 1_000);
        d
    }

    #[test]
    fn the_dialog_opens_with_the_active_target_and_its_version() {
        let d = TargetDialog::open("600519", Some(row(Some(Side::Sell), "500000", 4)));
        assert_eq!(
            (d.symbol(), d.code(), d.side, d.amount_text.as_str(), d.note.as_str()),
            (Some("600519"), None, Side::Sell, "500,000.00", "分三天建仓")
        );
        assert_eq!(
            (d.base_rev(), d.has_target(), d.pending(), d.outcome().is_none()),
            (4, true, None, true)
        );
        // A cleared target: the version stays, the fields are empty.
        let d = TargetDialog::open("600519", Some(row(None, "0", 5)));
        assert_eq!(
            (
                d.side,
                d.amount_text.as_str(),
                d.note.as_str(),
                d.base_rev(),
                d.has_target()
            ),
            (Side::Buy, "", "", 5, false)
        );
        // No row: version 0.
        let d = TargetDialog::open("600000", None);
        assert_eq!((d.base_rev(), d.has_target(), d.row()), (0, false, None));
    }

    #[test]
    fn a_new_target_takes_its_symbol_from_the_code_typed() {
        // 600519 has a sell target of 500,000.00 at version 4; no other symbol has a row.
        let rows = [row(Some(Side::Sell), "500000", 4)];
        let row_of = |s: &str| rows.iter().find(|r| r.symbol == s).cloned();
        // Prefilled with the order form's symbol: its target fills the fields.
        let d = TargetDialog::new_target("600519", row_of);
        assert_eq!(
            (d.code(), d.symbol(), d.side, d.amount_text.as_str(), d.base_rev()),
            (Some("600519"), Some("600519"), Side::Sell, "500,000.00", 4)
        );
        assert_eq!(
            (
                d.code_blocked(),
                d.blocked(ChangeKind::Save, true),
                d.blocked(ChangeKind::Clear, true)
            ),
            (None, None, None)
        );

        // Empty: no symbol, nothing to send, nothing previewed.
        let mut d = TargetDialog::new_target("", row_of);
        assert_eq!(
            (d.code(), d.symbol(), d.base_rev(), d.has_target()),
            (Some(""), None, 0, false)
        );
        d.amount_text = "1000000".into();
        assert_eq!(
            (d.blocked(ChangeKind::Save, true), d.blocked(ChangeKind::Clear, true)),
            (Some(Blocked::NoCode), Some(Blocked::NoCode))
        );
        assert_eq!(
            d.blocked(ChangeKind::Save, false),
            Some(Blocked::NotServed),
            "the server's answer comes first"
        );
        assert_eq!(
            (d.request(ChangeKind::Save), d.request(ChangeKind::Clear)),
            (None, None)
        );
        assert_eq!(
            d.preview(&DialogInputs {
                latest: Some(px("10")),
                sellable: 0,
                ..DialogInputs::default()
            }),
            Preview::default()
        );
        // Not an A-share symbol: still none; what was typed stays.
        for code in ["60051", "6005190", "EURUSD", "abc", " "] {
            d.set_code(code.into(), row_of);
            let why = if code.trim().is_empty() {
                Blocked::NoCode
            } else {
                Blocked::NotAShare
            };
            assert_eq!(
                (d.symbol(), d.code_blocked(), d.amount_text.as_str()),
                (None, Some(why), "1000000"),
                "{code:?}"
            );
        }

        // A symbol without a row keeps the amount typed and saves on version 0, without a price too.
        d.set_code(" 600000 ".into(), row_of);
        assert_eq!(
            (d.symbol(), d.code(), d.amount_text.as_str(), d.base_rev()),
            (Some("600000"), Some(" 600000 "), "1000000", 0)
        );
        assert_eq!(d.blocked(ChangeKind::Save, true), None);
        assert_eq!(d.blocked(ChangeKind::Clear, true), Some(Blocked::NoTarget));
        assert_eq!(
            d.request(ChangeKind::Save),
            Some(TargetRequest::set(Market::CnA, "600000", Side::Buy, 100_000_000, 0).with_note(""))
        );
        let p = d.preview(&DialogInputs::default());
        assert_eq!(
            (p.figures.map(|f| f.lots), p.of_equity_bp),
            (Some(None), None),
            "no lots before a price"
        );

        // A symbol with a target: its fields and version, which leave again with it.
        d.set_code("600519".into(), row_of);
        assert_eq!(
            (
                d.side,
                d.amount_text.as_str(),
                d.note.as_str(),
                d.base_rev(),
                d.has_target()
            ),
            (Side::Sell, "500,000.00", "分三天建仓", 4, true)
        );
        d.set_code("600000".into(), row_of);
        assert_eq!(
            (
                d.side,
                d.amount_text.as_str(),
                d.note.as_str(),
                d.base_rev(),
                d.has_target()
            ),
            (Side::Sell, "", "", 0, false)
        );

        // A new symbol clears what the last change said; while a change waits the code stays.
        d.amount_text = "1000000".into();
        d.on_not_sent(ClientError::Closed);
        d.set_code("600036".into(), row_of);
        assert!(d.outcome().is_none());
        d.on_sent(3, ChangeKind::Save, 0);
        d.set_code("600519".into(), row_of);
        assert_eq!((d.symbol(), d.code()), (Some("600036"), Some("600036")));

        // A dialog opened for a symbol has no code field.
        let mut d = TargetDialog::open("600519", None);
        d.set_code("600000".into(), row_of);
        assert_eq!((d.code(), d.symbol(), d.code_blocked()), (None, Some("600519"), None));
    }

    #[test]
    fn the_fields_and_what_turns_the_buttons_off() {
        let mut d = TargetDialog::open("600000", None);
        assert_eq!(
            d.blocked(ChangeKind::Save, true),
            Some(Blocked::Amount(FieldError::Required))
        );
        assert_eq!(d.blocked(ChangeKind::Clear, true), Some(Blocked::NoTarget));
        for (text, e) in [
            ("0", FieldError::NotPositive),
            ("-5", FieldError::NotPositive),
            ("1.234", FieldError::Price),
            ("1,2", FieldError::Price),
            ("abc", FieldError::Price),
        ] {
            d.amount_text = text.into();
            assert_eq!(d.blocked(ChangeKind::Save, true), Some(Blocked::Amount(e)), "{text}");
        }
        d.amount_text = "2500000.5".into();
        assert_eq!(d.blocked(ChangeKind::Save, true), None);
        d.tidy_amount();
        assert_eq!(d.amount_text, "2,500,000.50");
        assert_eq!(
            d.blocked(ChangeKind::Save, false),
            Some(Blocked::NotServed),
            "the server serves no targets"
        );
        // 22 Chinese characters are 66 bytes; surrounding spaces do not count.
        d.note = "一".repeat(22);
        assert!(d.note_too_long());
        assert_eq!(d.blocked(ChangeKind::Save, true), Some(Blocked::NoteTooLong));
        d.note = format!("  {}  ", "一".repeat(21));
        assert!(!d.note_too_long());
        assert_eq!(d.note_text().len(), 63);
        d.on_sent(3, ChangeKind::Save, 0);
        assert_eq!(
            (d.blocked(ChangeKind::Save, true), d.blocked(ChangeKind::Clear, false)),
            (Some(Blocked::Pending), Some(Blocked::Pending))
        );
    }

    #[test]
    fn the_changes_carry_the_version_the_amount_in_cents_and_the_note() {
        let mut d = TargetDialog::open("600519", Some(row(Some(Side::Buy), "3000000", 4)));
        d.side = Side::Sell;
        d.amount_text = "2,500,000.5".into();
        d.note = " 分两天 ".into();
        let req = d.request(ChangeKind::Save).unwrap();
        assert_eq!(
            req,
            TargetRequest::set(Market::CnA, "600519", Side::Sell, 250_000_050, 4).with_note("分两天")
        );
        let req = d.request(ChangeKind::Clear).unwrap();
        assert_eq!(
            (req.action, req.base_rev, req.note.as_str()),
            (TargetAction::Clear, 4, "分两天")
        );
        d.amount_text = "x".into();
        assert_eq!(d.request(ChangeKind::Save), None);
    }

    #[test]
    fn answers_close_reload_or_say_why() {
        // Taken: the dialog closes.
        let mut d = sent(Side::Sell, "2500000");
        assert_eq!((d.pending(), d.expires_in(1_000)), (Some(7), Some(QUERY_TIMEOUT_US)));
        assert!(d.on_answer(answer(0, vec![row(Some(Side::Sell), "2500000", 5)]), 0));
        assert_eq!(d.pending(), None);

        // Changed elsewhere: the row as it is now fills the fields; the next change is based on it.
        let mut d = sent(Side::Sell, "2500000");
        let mut now = row(Some(Side::Buy), "1000000", 9);
        now.note = "其他终端".into();
        assert!(!d.on_answer(answer(5013, vec![now.clone()]), 0));
        assert!(matches!(d.outcome(), Some(TargetOutcome::Conflict)));
        assert_eq!(
            (d.side, d.amount_text.as_str(), d.note.as_str(), d.base_rev(), d.row()),
            (Side::Buy, "1,000,000.00", "其他终端", 9, Some(&now))
        );
        assert_eq!(d.blocked(ChangeKind::Save, true), None, "saving again is allowed");

        // Refused: the reason by the server's rules.
        let mut d = sent(Side::Buy, "20,000,000,000.01");
        d.on_answer(answer(5014, vec![]), 0);
        assert!(matches!(
            d.outcome(),
            Some(TargetOutcome::Refused(RefuseReason::Amount))
        ));
        let mut d = sent(Side::Buy, "1000000");
        d.on_answer(answer(5014, vec![]), MAX_TARGETS);
        assert!(matches!(d.outcome(), Some(TargetOutcome::Refused(RefuseReason::Count))));
        let mut d = sent(Side::Buy, "1000000");
        d.on_answer(answer(5014, vec![]), MAX_TARGETS - 1);
        assert!(matches!(
            d.outcome(),
            Some(TargetOutcome::Refused(RefuseReason::Other(5014)))
        ));

        // Unavailable, unsupported, any other status, an error.
        for code in [6000, 6001, 6003] {
            let mut d = sent(Side::Buy, "1000000");
            assert!(!d.on_answer(answer(code, vec![]), 0));
            assert!(
                matches!(d.outcome(), Some(TargetOutcome::Unavailable(Some(c))) if *c == code),
                "{code}"
            );
            assert_eq!(
                (d.pending(), d.base_rev(), d.blocked(ChangeKind::Save, true)),
                (None, 4, None),
                "{code}: sent again with the same version"
            );
        }
        let mut d = sent(Side::Buy, "1000000");
        d.on_answer(answer(4004, vec![]), 0);
        assert!(matches!(d.outcome(), Some(TargetOutcome::Unsupported)));
        let mut d = sent(Side::Buy, "1000000");
        d.on_answer(answer(2206, vec![]), 0);
        assert!(matches!(d.outcome(), Some(TargetOutcome::Failed(2206))));
        let mut d = sent(Side::Buy, "1000000");
        d.on_answer(Err(ClientError::Closed), 0);
        assert!(matches!(d.outcome(), Some(TargetOutcome::Error(ClientError::Closed))));
        // A new change clears what the last one said.
        d.on_sent(8, ChangeKind::Save, 2_000);
        assert!(d.outcome().is_none());
        let mut d = TargetDialog::open("600519", None);
        d.on_not_sent(ClientError::Closed);
        assert!(matches!(d.outcome(), Some(TargetOutcome::Error(_))));
    }

    #[test]
    fn a_reject_without_a_request_id_or_no_answer_ends_the_change() {
        let mut d = sent(Side::Buy, "1000000");
        d.on_reject(4004, 0);
        assert!(matches!(d.outcome(), Some(TargetOutcome::Unsupported)));
        assert_eq!(d.pending(), None);
        let mut d = sent(Side::Buy, "20,000,000,001");
        d.on_reject(4005, 0);
        assert!(matches!(
            d.outcome(),
            Some(TargetOutcome::Refused(RefuseReason::Amount))
        ));
        let mut d = sent(Side::Buy, "1000000");
        d.on_reject(4005, 0);
        assert!(matches!(
            d.outcome(),
            Some(TargetOutcome::Refused(RefuseReason::Other(4005)))
        ));
        // Nothing waits: nothing changes.
        let mut d = TargetDialog::open("600519", None);
        d.on_reject(4004, 0);
        assert!(d.outcome().is_none());

        // No answer for 15 s: unavailable, or unsupported once the server is known not to serve targets.
        let mut d = sent(Side::Buy, "1000000");
        assert!(!d.on_tick(1_000 + QUERY_TIMEOUT_US - 1, true));
        assert_eq!(d.expires_in(1_000 + QUERY_TIMEOUT_US - 1), Some(1));
        assert!(d.on_tick(1_000 + QUERY_TIMEOUT_US, true));
        assert!(matches!(d.outcome(), Some(TargetOutcome::Unavailable(None))));
        assert_eq!((d.pending(), d.expires_in(0)), (None, None));
        assert!(!d.on_tick(u64::MAX, true));
        let mut d = sent(Side::Buy, "1000000");
        assert!(d.on_tick(1_000 + QUERY_TIMEOUT_US, false));
        assert!(matches!(d.outcome(), Some(TargetOutcome::Unsupported)));
        // A clear is never refused for its amount.
        let mut d = TargetDialog::open("600519", Some(row(Some(Side::Buy), "3000000", 4)));
        d.amount_text = "20,000,000,001".into();
        d.on_sent(9, ChangeKind::Clear, 0);
        d.on_answer(answer(5014, vec![]), MAX_TARGETS);
        assert!(matches!(
            d.outcome(),
            Some(TargetOutcome::Refused(RefuseReason::Other(5014)))
        ));
    }

    #[test]
    fn refusals_follow_the_servers_rules() {
        assert_eq!(refuse_reason(Market::Fx, Some(amt("1")), 0, 5014), RefuseReason::Market);
        assert_eq!(
            refuse_reason(Market::CnA, Some(MAX_TARGET_AMOUNT), MAX_TARGETS - 1, 5014),
            RefuseReason::Other(5014)
        );
        assert_eq!(
            refuse_reason(Market::CnA, Some(MAX_TARGET_AMOUNT + amt("0.01")), 0, 5014),
            RefuseReason::Amount
        );
        assert_eq!(
            refuse_reason(Market::CnA, Some(amt("1")), MAX_TARGETS, 5014),
            RefuseReason::Count
        );
        assert_eq!(
            refuse_reason(Market::CnA, None, MAX_TARGETS, 5014),
            RefuseReason::Other(5014)
        );
        assert_eq!(MAX_TARGET_AMOUNT, amt("10000000000"));
    }

    #[test]
    fn the_preview_follows_the_side_and_amount_typed() {
        // Example 2 at a previous close of 1,710.00 with 2 lots working on the buy side; equity
        // 5,988,000.00.
        let inputs = DialogInputs {
            latest: Some(px("1712.00")),
            plan: crate::model::plan_price::tests::prev_close("1710.00"),
            legs: Legs {
                buy_qty: 1_000,
                buy_amt: amt("1705000"),
                sell_qty: 200,
                sell_amt: amt("342400"),
            },
            same: Working {
                shares: 200,
                amount: amt("342000"),
                estimated: false,
            },
            opposite: Working::default(),
            equity: Some(amt("5988000")),
            sellable: 1_600,
        };
        let mut d = TargetDialog::open("600519", None);
        d.amount_text = "3,000,000".into();
        let p = d.preview(&inputs);
        let f = p.figures.unwrap();
        assert_eq!(
            (f.lots, f.estimated_amount, f.traded, f.traded_shares),
            (Some(18), Some(amt("3078000")), amt("1362600"), 800)
        );
        assert_eq!(
            (f.done_text(), f.gap, f.qty_gap),
            ("45%".to_string(), amt("1295400"), Some(800))
        );
        assert_eq!(
            (p.of_equity_bp, p.over_equity, p.nothing_to_sell),
            (Some(5_140), false, false)
        );
        // Above the equity, and a sell target with nothing to sell: pointed out only.
        d.amount_text = "6,000,000".into();
        d.side = Side::Sell;
        let p = d.preview(&DialogInputs {
            sellable: 0,
            same: Working::default(),
            ..inputs
        });
        assert_eq!((p.over_equity, p.nothing_to_sell), (true, true));
        assert_eq!(p.figures.unwrap().traded, amt("-1362600"), "signed by the side typed");
        assert_eq!(d.blocked(ChangeKind::Save, true), None);
        // No amount, no price, no equity.
        d.amount_text.clear();
        assert_eq!(d.preview(&inputs).figures, None);
        d.amount_text = "100000".into();
        let p = d.preview(&DialogInputs {
            plan: None,
            equity: None,
            ..inputs
        });
        assert_eq!(
            (p.figures.unwrap().lots, p.of_equity_bp, p.over_equity),
            (None, None, false)
        );
    }
}
