//! The `<decision>` block of a reply: what the character decided, read from text. Pure. A reply that
//! has no block, more than one, or a block that cannot be read is no decision at all; the caller
//! treats it as `hold`.
//!
//! ```text
//! <decision>
//! action: buy            # buy | sell | cancel | watch | unwatch | hold
//! symbol: 600519
//! qty: 200
//! price: market          # or a limit price
//! order_id:              # for cancel
//! rule: R2
//! confidence: 70
//! </decision>
//! One line for the player.
//! ```
//!
//! A key the block does not know, such as `stop` or `target`, is passed over: A-shares take market
//! and limit orders only, and a position is left by a `sell`.

use kunlun_client::Price;
use kunlun_trading_app::model::input::parse_price;

/// The marker of a reply that has nothing to say.
pub const SILENT: &str = "[SILENT]";
/// The most characters of a line said to the player that are shown.
pub const SAY_SHOWN: usize = 120;
/// The most characters of a rule's name kept.
pub const RULE_MAX: usize = 20;
/// The most characters of the reason of a watch kept.
pub const REASON_MAX: usize = 40;

const OPEN: &str = "<decision>";
const CLOSE: &str = "</decision>";

/// What the block does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Buy shares
    Buy,
    /// Sell shares
    Sell,
    /// Cancel an order or a queued order
    Cancel,
    /// Put a symbol on the watch list
    Watch,
    /// Take a symbol off the watch list
    Unwatch,
    /// Do nothing
    Hold,
}

impl Action {
    /// The word of the block.
    pub fn word(self) -> &'static str {
        match self {
            Action::Buy => "buy",
            Action::Sell => "sell",
            Action::Cancel => "cancel",
            Action::Watch => "watch",
            Action::Unwatch => "unwatch",
            Action::Hold => "hold",
        }
    }

    fn from_word(word: &str) -> Option<Action> {
        Some(match word {
            "buy" => Action::Buy,
            "sell" => Action::Sell,
            "cancel" => Action::Cancel,
            "watch" => Action::Watch,
            "unwatch" => Action::Unwatch,
            "hold" => Action::Hold,
            _ => return None,
        })
    }
}

/// How an order is priced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriceSpec {
    /// At the market
    Market,
    /// At most (buy) or at least (sell) this price
    Limit(Price),
}

/// What the block decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What to do
    pub action: Action,
    /// The symbol, six digits
    pub symbol: Option<String>,
    /// Shares
    pub qty: Option<u64>,
    /// The price of an order
    pub price: Option<PriceSpec>,
    /// The order to cancel
    pub order_id: Option<u64>,
    /// The rule it follows, or the reason of a watch
    pub rule: Option<String>,
    /// How sure, 0 to 100
    pub confidence: Option<u8>,
}

impl Decision {
    fn of(action: Action) -> Self {
        Decision {
            action,
            symbol: None,
            qty: None,
            price: None,
            order_id: None,
            rule: None,
            confidence: None,
        }
    }
}

/// Why a block is no decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionError {
    /// There is no complete block
    Missing,
    /// There is more than one
    Multiple,
    /// The action is none of the six
    BadAction(String),
    /// A field the action needs is not there
    MissingField(&'static str),
    /// A field cannot be read
    BadValue {
        /// The key
        key: &'static str,
        /// What it holds
        value: String,
    },
}

impl DecisionError {
    /// A short name for the log; it carries no text of the reply.
    pub fn kind(&self) -> &'static str {
        match self {
            DecisionError::Missing => "missing",
            DecisionError::Multiple => "multiple",
            DecisionError::BadAction(_) => "bad_action",
            DecisionError::MissingField(_) => "missing_field",
            DecisionError::BadValue { .. } => "bad_value",
        }
    }
}

/// A reply read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// The decision, or why there is none
    pub decision: Result<Decision, DecisionError>,
    /// The text outside the block on one line, without the silent marker
    pub say: String,
    /// The text outside the block as written, trimmed, without the silent marker
    pub body: String,
    /// The reply is the silent marker alone
    pub silent: bool,
}

impl Parsed {
    /// What is said to the player, cut to [`SAY_SHOWN`] characters.
    pub fn shown(&self) -> String {
        cut(&self.say, SAY_SHOWN)
    }
}

/// `text` of at most `max` characters, with an ellipsis where it was cut.
pub fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// Whether `text` alone is the silent marker.
pub fn is_silent(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case(SILENT)
}

/// Positions of `needle` in `hay` ignoring ASCII case; the bytes of both stay aligned because only
/// ASCII letters change.
fn find_all(hay: &str, needle: &str) -> Vec<usize> {
    let (h, n) = (hay.to_ascii_lowercase(), needle.to_ascii_lowercase());
    h.match_indices(&n).map(|(i, _)| i).collect()
}

/// Reads a reply.
pub fn parse(reply: &str) -> Parsed {
    let opens = find_all(reply, OPEN);
    let closes = find_all(reply, CLOSE);
    let (decision, outside) = match (opens.as_slice(), closes.first()) {
        ([], _) => (Err(DecisionError::Missing), reply.to_string()),
        ([_, _, ..], _) => (Err(DecisionError::Multiple), without_blocks(reply, &opens, &closes)),
        ([open], Some(close)) if close > open => {
            let inner = &reply[open + OPEN.len()..*close];
            let outside = format!("{}\n{}", &reply[..*open], &reply[close + CLOSE.len()..]);
            (read_block(inner), outside)
        }
        _ => (Err(DecisionError::Missing), reply.to_string()),
    };
    let silent = is_silent(&outside);
    let body = outside.replace(SILENT, "").trim().to_string();
    let say = body.split_whitespace().collect::<Vec<_>>().join(" ");
    Parsed {
        decision,
        say,
        body,
        silent,
    }
}

/// `reply` with every block cut out.
fn without_blocks(reply: &str, opens: &[usize], closes: &[usize]) -> String {
    let mut out = String::new();
    let mut at = 0;
    for open in opens {
        if *open < at {
            continue;
        }
        out.push_str(&reply[at..*open]);
        match closes.iter().find(|c| **c > *open) {
            Some(close) => at = close + CLOSE.len(),
            None => {
                at = reply.len();
                break;
            }
        }
    }
    out.push_str(&reply[at.min(reply.len())..]);
    out
}

/// The `key: value` lines of a block, without comments and blank lines.
fn lines_of(inner: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for raw in inner.lines() {
        let line = strip_comment(raw);
        let Some(at) = line.find([':', '：']) else {
            continue;
        };
        let key = line[..at].trim().to_ascii_lowercase();
        let value = line[at..].trim_start_matches([':', '：']).trim().to_string();
        if !key.is_empty() {
            out.push((key, value));
        }
    }
    out
}

/// `line` without a trailing comment: a `#` at the start or after a blank starts one.
fn strip_comment(line: &str) -> &str {
    let mut prev_blank = true;
    for (i, c) in line.char_indices() {
        if c == '#' && prev_blank {
            return &line[..i];
        }
        prev_blank = c.is_whitespace();
    }
    line
}

fn bad(key: &'static str, value: &str) -> DecisionError {
    DecisionError::BadValue {
        key,
        value: cut(value, 40),
    }
}

/// A six-digit code.
fn symbol_of(value: &str) -> Result<String, DecisionError> {
    let v = value.trim();
    if v.len() == 6 && v.bytes().all(|b| b.is_ascii_digit()) {
        Ok(v.to_string())
    } else {
        Err(bad("symbol", value))
    }
}

/// A whole number of shares, with an optional trailing 股.
fn qty_of(value: &str) -> Result<u64, DecisionError> {
    let v = value.trim().trim_end_matches('股').trim();
    match v.parse::<u64>() {
        Ok(q) if q > 0 => Ok(q),
        _ => Err(bad("qty", value)),
    }
}

fn price_of(value: &str) -> Result<PriceSpec, DecisionError> {
    let v = value.trim();
    if v.eq_ignore_ascii_case("market") || v == "市价" {
        return Ok(PriceSpec::Market);
    }
    parse_price(v).map(PriceSpec::Limit).map_err(|_| bad("price", value))
}

fn read_block(inner: &str) -> Result<Decision, DecisionError> {
    let lines = lines_of(inner);
    // The last line of a key wins; an empty value is a field that is not there.
    let get = |key: &str| {
        lines
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    };
    let word = get("action").ok_or(DecisionError::MissingField("action"))?;
    let action =
        Action::from_word(&word.to_ascii_lowercase()).ok_or_else(|| DecisionError::BadAction(cut(word, 20)))?;
    let mut d = Decision::of(action);
    d.symbol = get("symbol").map(symbol_of).transpose()?;
    d.qty = get("qty").map(qty_of).transpose()?;
    d.price = get("price").map(price_of).transpose()?;
    d.order_id = get("order_id")
        .map(|v| match v.trim().trim_start_matches('#').parse::<u64>() {
            Ok(id) if id > 0 => Ok(id),
            _ => Err(bad("order_id", v)),
        })
        .transpose()?;
    let rule_max = if action == Action::Watch { REASON_MAX } else { RULE_MAX };
    d.rule = get("rule").map(|v| v.chars().take(rule_max).collect());
    d.confidence = get("confidence")
        .map(|v| {
            v.trim()
                .trim_end_matches('%')
                .parse::<i64>()
                .map(|c| c.clamp(0, 100) as u8)
                .map_err(|_| bad("confidence", v))
        })
        .transpose()?;
    let need = |present: bool, key: &'static str| present.then_some(()).ok_or(DecisionError::MissingField(key));
    match action {
        Action::Buy | Action::Sell => {
            need(d.symbol.is_some(), "symbol")?;
            need(d.qty.is_some(), "qty")?;
            need(d.price.is_some(), "price")?;
        }
        Action::Cancel => need(d.order_id.is_some(), "order_id")?,
        Action::Watch | Action::Unwatch => need(d.symbol.is_some(), "symbol")?,
        Action::Hold => {}
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    fn block(lines: &str) -> String {
        format!("<decision>\n{lines}\n</decision>\nok")
    }

    fn decide(lines: &str) -> Result<Decision, DecisionError> {
        parse(&block(lines)).decision
    }

    #[test]
    fn decision_parse_accepts_every_action_with_its_required_fields() {
        let buy = decide("action: buy\nsymbol: 600519\nqty: 200\nprice: market").unwrap();
        assert_eq!(buy.action, Action::Buy);
        assert_eq!(buy.symbol.as_deref(), Some("600519"));
        assert_eq!((buy.qty, buy.price), (Some(200), Some(PriceSpec::Market)));
        assert_eq!((buy.rule, buy.confidence), (None, None));

        let full = decide("action: sell\nsymbol: 000001\nqty: 500\nprice: 11.31\nrule: R4\nconfidence: 70").unwrap();
        assert_eq!(full.action, Action::Sell);
        assert_eq!(full.price, Some(PriceSpec::Limit(px("11.31"))));
        assert_eq!((full.rule.as_deref(), full.confidence), (Some("R4"), Some(70)));

        let cancel = decide("action: cancel\norder_id: 9001").unwrap();
        assert_eq!(
            (cancel.action, cancel.order_id, cancel.symbol),
            (Action::Cancel, Some(9001), None)
        );
        let cancel = decide("action: cancel\norder_id: 9001\nsymbol: 600519").unwrap();
        assert_eq!(cancel.symbol.as_deref(), Some("600519"));

        let watch = decide("action: watch\nsymbol: 300750\nrule: R3 形成中").unwrap();
        assert_eq!(
            (watch.action, watch.rule.as_deref()),
            (Action::Watch, Some("R3 形成中"))
        );
        let unwatch = decide("action: unwatch\nsymbol: 300750").unwrap();
        assert_eq!(unwatch.action, Action::Unwatch);
        let hold = decide("action: hold").unwrap();
        assert_eq!(hold, Decision::of(Action::Hold));
        // The words are not case sensitive.
        assert_eq!(
            decide("ACTION: Buy\nSymbol: 600519\nQty: 100\nPrice: MARKET")
                .unwrap()
                .action,
            Action::Buy
        );
    }

    #[test]
    fn decision_parse_treats_missing_multiple_and_malformed_blocks_as_errors() {
        assert_eq!(parse("好的，我再看看。").decision, Err(DecisionError::Missing));
        assert_eq!(parse("").decision, Err(DecisionError::Missing));
        // An unclosed block is no block.
        assert_eq!(
            parse("<decision>\naction: hold\n").decision,
            Err(DecisionError::Missing)
        );
        let two = "<decision>\naction: hold\n</decision>\n<decision>\naction: buy\n</decision>";
        assert_eq!(parse(two).decision, Err(DecisionError::Multiple));
        assert_eq!(
            decide("action: dance"),
            Err(DecisionError::BadAction("dance".to_string()))
        );
        assert_eq!(decide("symbol: 600519"), Err(DecisionError::MissingField("action")));
        assert_eq!(
            decide("action: buy\nsymbol: 600519\nqty: 100"),
            Err(DecisionError::MissingField("price"))
        );
        assert_eq!(
            decide("action: buy\nqty: 100\nprice: market"),
            Err(DecisionError::MissingField("symbol"))
        );
        assert_eq!(decide("action: cancel"), Err(DecisionError::MissingField("order_id")));
        // A stop or a target is no action of the block: an unknown action, so no decision.
        for word in ["set_stop", "set_target"] {
            assert_eq!(
                decide(&format!(
                    "action: {word}\nsymbol: 600519\nstop: 1505.00\ntarget: 1560.00"
                )),
                Err(DecisionError::BadAction(word.to_string()))
            );
        }
        assert_eq!(decide("action: watch"), Err(DecisionError::MissingField("symbol")));
        let value = |key: &'static str, value: &str| {
            Err(DecisionError::BadValue {
                key,
                value: value.to_string(),
            })
        };
        assert_eq!(
            decide("action: buy\nsymbol: 60051\nqty: 100\nprice: market"),
            value("symbol", "60051")
        );
        assert_eq!(
            decide("action: buy\nsymbol: AAPL\nqty: 100\nprice: market"),
            value("symbol", "AAPL")
        );
        assert_eq!(
            decide("action: buy\nsymbol: 600519\nqty: 0\nprice: market"),
            value("qty", "0")
        );
        assert_eq!(
            decide("action: buy\nsymbol: 600519\nqty: -5\nprice: market"),
            value("qty", "-5")
        );
        assert_eq!(
            decide("action: buy\nsymbol: 600519\nqty: 100\nprice: cheap"),
            value("price", "cheap")
        );
        assert_eq!(
            decide("action: buy\nsymbol: 600519\nqty: 100\nprice: 0"),
            value("price", "0")
        );
        assert_eq!(decide("action: cancel\norder_id: abc"), value("order_id", "abc"));
        assert_eq!(decide("action: cancel\norder_id: 0"), value("order_id", "0"));
        assert_eq!(decide("action: hold\nconfidence: high"), value("confidence", "high"));
        // Whatever the error, the text outside is still there for the player.
        let p = parse("先说一句。\n<decision>\naction: dance\n</decision>\n再说一句。");
        assert!(p.decision.is_err());
        assert_eq!(p.say, "先说一句。 再说一句。");
        let p = parse("甲\n<decision>\naction: hold\n</decision>\n乙\n<decision>\naction: hold\n</decision>\n丙");
        assert_eq!(p.say, "甲 乙 丙");
    }

    #[test]
    fn decision_parse_strips_comments_unknown_keys_and_the_share_suffix() {
        let d = decide(
            "action: buy   # buy | sell\n# a whole line of comment\nsymbol: 600519\nqty: 200股 # lots\nprice: 1523.10\nmood: great\n\nconfidence: 130\nrule: R2 # rule\norder_id:",
        )
        .unwrap();
        assert_eq!(d.qty, Some(200));
        assert_eq!(d.price, Some(PriceSpec::Limit(px("1523.10"))));
        assert_eq!(d.confidence, Some(100), "a confidence is clamped to 0 to 100");
        assert_eq!(d.rule.as_deref(), Some("R2"));
        assert_eq!(d.order_id, None, "an empty value is no value");
        // A hash inside a word is not a comment.
        assert_eq!(
            decide("action: watch\nsymbol: 600519\nrule: C#2 setup")
                .unwrap()
                .rule
                .as_deref(),
            Some("C#2 setup")
        );
        // The last line of a key wins; a negative confidence is zero.
        assert_eq!(
            decide("action: hold\nconfidence: 20\nconfidence: -4")
                .unwrap()
                .confidence,
            Some(0)
        );
        // A long rule is cut to 20 characters, the reason of a watch to 40.
        let long = "字".repeat(60);
        let rule = decide(&format!(
            "action: buy\nsymbol: 600519\nqty: 100\nprice: market\nrule: {long}"
        ))
        .unwrap()
        .rule;
        assert_eq!(rule.unwrap().chars().count(), RULE_MAX);
        let reason = decide(&format!("action: watch\nsymbol: 600519\nrule: {long}"))
            .unwrap()
            .rule;
        assert_eq!(reason.unwrap().chars().count(), REASON_MAX);
        // Full-width colons and the tag in capitals are read too.
        let p = parse("<DECISION>\naction：hold\n</Decision>");
        assert_eq!(p.decision, Ok(Decision::of(Action::Hold)));
    }

    #[test]
    fn a_stop_or_a_target_in_a_buy_is_passed_over_whatever_it_holds() {
        let plain = decide("action: buy\nsymbol: 600519\nqty: 200\nprice: market\nrule: R2").unwrap();
        for extra in [
            "stop: 1505.00\ntarget: 1560.00",
            "stop: -1\ntarget: soon",
            "stop:\ntarget:",
        ] {
            let d = decide(&format!(
                "action: buy\nsymbol: 600519\nqty: 200\n{extra}\nprice: market\nrule: R2"
            ));
            assert_eq!(d, Ok(plain.clone()), "{extra}");
        }
    }

    #[test]
    fn decision_parse_takes_the_text_outside_the_block_as_the_say_and_detects_silent() {
        let p = parse("<decision>\naction: hold\n</decision>\n好耶，\n   我先看看！");
        assert_eq!(p.say, "好耶， 我先看看！");
        assert_eq!(p.body, "好耶，\n   我先看看！");
        assert!(!p.silent);
        let p = parse("前面一句\n<decision>\naction: hold\n</decision>\n后面一句");
        assert_eq!(p.say, "前面一句 后面一句");
        let p = parse("[SILENT]");
        assert!(p.silent);
        assert_eq!(p.say, "");
        assert_eq!(p.decision, Err(DecisionError::Missing));
        assert!(parse("  [silent] \n").silent);
        let p = parse("<decision>\naction: hold\n</decision>\n[SILENT]");
        assert!(p.silent);
        assert_eq!(p.decision, Ok(Decision::of(Action::Hold)));
        // A marker with words around it removes the marker and keeps the words.
        let p = parse("[SILENT] 其实有话说");
        assert!(!p.silent);
        assert_eq!(p.say, "其实有话说");
        // What is shown is cut to 120 characters.
        let long = "话".repeat(200);
        let p = parse(&format!("<decision>\naction: hold\n</decision>\n{long}"));
        assert_eq!(p.shown().chars().count(), SAY_SHOWN + 1);
        assert!(p.shown().ends_with('…'));
        assert_eq!(parse("短").shown(), "短");
    }
}
