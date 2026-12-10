//! The watch list the player and the character keep together, and the attention list made of it:
//! the watch list followed by the A-shares held that it does not name. The watch list is kept in
//! `watchlist.json`.
//!
//! ```json
//! { "version": 1,
//!   "items": [ { "symbol": "600519", "by": "player", "added_us": 1, "reason": null },
//!              { "symbol": "300750", "by": "chan",   "added_us": 2, "reason": "a note" } ] }
//! ```
//!
//! The player may add [`PLAYER_MAX`] symbols by hand; the character's own additions and the list's
//! total have no limit.

use kunlun_trading_app::model::market::market_symbol;
use serde::{Deserialize, Serialize};

use super::view::Holding;

/// Symbols the player may add by hand.
pub const PLAYER_MAX: usize = 5;
/// Version of the file.
const VERSION: u32 = 1;

/// Who put a symbol on the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AddedBy {
    /// The player
    Player,
    /// The character
    Chan,
}

/// One symbol of the watch list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchItem {
    /// Six-digit code
    pub symbol: String,
    /// Who added it
    pub by: AddedBy,
    /// When it was added (unix microseconds)
    pub added_us: u64,
    /// Why, in the character's words
    pub reason: Option<String>,
}

/// Why a symbol was not added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchError {
    /// It is not a six-digit A-share code
    NotAShare,
    /// It is on the list already
    Duplicate,
    /// The player has added as many as they may by hand
    PlayerFull,
}

/// Why a symbol is in the attention list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttentionReason {
    /// It is on the watch list
    Watched(AddedBy),
    /// It is only held
    HeldOnly,
}

/// One symbol of the attention list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionItem {
    /// Six-digit code
    pub symbol: String,
    /// Why it is there
    pub reason: AttentionReason,
}

/// The watch list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Watchlist {
    items: Vec<WatchItem>,
    dirty: bool,
}

/// The file's contents.
#[derive(Serialize, Deserialize)]
struct WatchFile {
    version: u32,
    items: Vec<WatchItem>,
}

impl Watchlist {
    /// Puts `symbol` on the list.
    pub fn add(&mut self, symbol: &str, by: AddedBy, now_us: u64, reason: Option<String>) -> Result<(), WatchError> {
        let symbol = market_symbol(symbol).ok_or(WatchError::NotAShare)?;
        if self.contains(&symbol) {
            return Err(WatchError::Duplicate);
        }
        if by == AddedBy::Player && self.items.iter().filter(|i| i.by == AddedBy::Player).count() >= PLAYER_MAX {
            return Err(WatchError::PlayerFull);
        }
        self.items.push(WatchItem {
            symbol,
            by,
            added_us: now_us,
            reason,
        });
        self.dirty = true;
        Ok(())
    }

    /// Takes `symbol` off the list; whether it was on it.
    pub fn remove(&mut self, symbol: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.symbol != symbol);
        let removed = self.items.len() != before;
        self.dirty |= removed;
        removed
    }

    /// Whether `symbol` is on the list.
    pub fn contains(&self, symbol: &str) -> bool {
        self.items.iter().any(|i| i.symbol == symbol)
    }

    /// The symbols, in the order they were added.
    pub fn items(&self) -> &[WatchItem] {
        &self.items
    }

    /// The item of `symbol`.
    pub fn get(&self, symbol: &str) -> Option<&WatchItem> {
        self.items.iter().find(|i| i.symbol == symbol)
    }

    /// Number of symbols the player added.
    pub fn player_count(&self) -> usize {
        self.items.iter().filter(|i| i.by == AddedBy::Player).count()
    }

    /// Whether the player may add another symbol by hand.
    pub fn player_may_add(&self) -> bool {
        self.player_count() < PLAYER_MAX
    }

    /// The symbols to look at, in the order the tabs and the prompt list them: the watch list (the
    /// player's symbols before the character's, each by when it was added), then the holdings the
    /// list does not name, in their order.
    pub fn attention(&self, holdings: &[Holding]) -> Vec<AttentionItem> {
        let mut watched: Vec<&WatchItem> = self.items.iter().collect();
        watched.sort_by_key(|i| (i.by, i.added_us));
        let mut out: Vec<AttentionItem> = watched
            .into_iter()
            .map(|i| AttentionItem {
                symbol: i.symbol.clone(),
                reason: AttentionReason::Watched(i.by),
            })
            .collect();
        for h in holdings {
            if !self.contains(&h.symbol) && !out.iter().any(|a| a.symbol == h.symbol) {
                out.push(AttentionItem {
                    symbol: h.symbol.clone(),
                    reason: AttentionReason::HeldOnly,
                });
            }
        }
        out
    }

    /// Forgets everything (another account logs in).
    pub fn clear(&mut self) {
        *self = Watchlist::default();
    }

    /// Whether the list changed since [`Watchlist::mark_saved`].
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The file was written.
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// The file's text.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(&WatchFile {
            version: VERSION,
            items: self.items.clone(),
        })
        .unwrap_or_default();
        text.push('\n');
        text
    }

    /// The list of a file's text; an error names what is wrong with it. Items that are not
    /// A-share codes and repeated ones are left out.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let file: WatchFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if file.version != VERSION {
            return Err(format!("version {} is not {VERSION}", file.version));
        }
        let mut list = Watchlist::default();
        for item in file.items {
            if let Some(symbol) = market_symbol(&item.symbol) {
                if !list.contains(&symbol) {
                    list.items.push(WatchItem { symbol, ..item });
                }
            }
        }
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(symbol: &str) -> Holding {
        Holding {
            symbol: symbol.into(),
            name: None,
            qty: 100,
            q_open: 100,
            sellable_today: 100,
            avg_cost: None,
            last: None,
            prev_close: None,
            unrealized: None,
            has_target: false,
        }
    }

    #[test]
    fn watchlist_limits_only_what_the_player_adds_by_hand() {
        let mut w = Watchlist::default();
        for i in 0..PLAYER_MAX {
            w.add(&format!("60000{i}"), AddedBy::Player, 1, None).unwrap();
        }
        assert!(!w.player_may_add());
        assert_eq!(w.add("601000", AddedBy::Player, 2, None), Err(WatchError::PlayerFull));
        // The character adds as many as she wants, 100 of them.
        for i in 0..100 {
            w.add(&format!("{:06}", 300_000 + i), AddedBy::Chan, 3, Some("a note".into()))
                .unwrap();
        }
        assert_eq!(w.items().len(), PLAYER_MAX + 100);
        assert_eq!(w.player_count(), PLAYER_MAX);
        // Taking one of the player's off makes room again.
        assert!(w.remove("600000"));
        assert!(!w.remove("600000"));
        assert!(w.player_may_add());
        w.add("601000", AddedBy::Player, 4, None).unwrap();
        // A symbol is on the list once.
        assert_eq!(w.add("601000", AddedBy::Chan, 5, None), Err(WatchError::Duplicate));
    }

    #[test]
    fn watchlist_rejects_what_is_not_a_six_digit_a_share_code() {
        let mut w = Watchlist::default();
        for bad in ["", "6005", "6005190", "EURUSD", "60051x", "60 0519", "000000x"] {
            assert_eq!(
                w.add(bad, AddedBy::Player, 1, None),
                Err(WatchError::NotAShare),
                "{bad:?}"
            );
        }
        assert!(!w.is_dirty() && w.items().is_empty());
        w.add("600519", AddedBy::Player, 1, None).unwrap();
        assert!(w.is_dirty());
    }

    #[test]
    fn watchlist_attention_puts_watched_first_then_holdings_not_watched() {
        let mut w = Watchlist::default();
        w.add("300750", AddedBy::Chan, 1, None).unwrap();
        w.add("600519", AddedBy::Player, 2, None).unwrap();
        w.add("000858", AddedBy::Player, 3, None).unwrap();
        w.add("688981", AddedBy::Chan, 4, None).unwrap();
        let holdings = [held("600519"), held("000001"), held("600036")];
        let attention = w.attention(&holdings);
        let listed: Vec<(&str, AttentionReason)> = attention.iter().map(|a| (a.symbol.as_str(), a.reason)).collect();
        assert_eq!(
            listed,
            [
                ("600519", AttentionReason::Watched(AddedBy::Player)),
                ("000858", AttentionReason::Watched(AddedBy::Player)),
                ("300750", AttentionReason::Watched(AddedBy::Chan)),
                ("688981", AttentionReason::Watched(AddedBy::Chan)),
                ("000001", AttentionReason::HeldOnly),
                ("600036", AttentionReason::HeldOnly),
            ]
        );
        // A held symbol taken off the list stays among the attention as held only.
        w.remove("600519");
        assert_eq!(w.attention(&holdings)[3].reason, AttentionReason::HeldOnly);
        assert!(Watchlist::default().attention(&[]).is_empty());
    }

    #[test]
    fn watchlist_json_round_trips() {
        let mut w = Watchlist::default();
        w.add("600519", AddedBy::Player, 1_796_000_000_000_000, None).unwrap();
        w.add(
            "300750",
            AddedBy::Chan,
            1_796_003_000_000_000,
            Some("breaking out".into()),
        )
        .unwrap();
        let text = w.to_json();
        assert!(
            text.contains("\"by\": \"player\"") && text.contains("\"by\": \"chan\""),
            "{text}"
        );
        assert!(text.contains("\"reason\": null"), "{text}");
        let mut back = Watchlist::from_json(&text).unwrap();
        assert!(!back.is_dirty());
        back.dirty = w.dirty;
        assert_eq!(back, w);
        // Another version or no JSON is refused; bad codes and repeats are dropped.
        assert!(Watchlist::from_json("{\"version\":9,\"items\":[]}").is_err());
        assert!(Watchlist::from_json("{").is_err());
        let messy = "{\"version\":1,\"items\":[\
            {\"symbol\":\"600519\",\"by\":\"player\",\"added_us\":1,\"reason\":null},\
            {\"symbol\":\"600519\",\"by\":\"chan\",\"added_us\":2,\"reason\":null},\
            {\"symbol\":\"BAD\",\"by\":\"chan\",\"added_us\":3,\"reason\":null}]}";
        let list = Watchlist::from_json(messy).unwrap();
        assert_eq!(list.items().len(), 1);
        assert_eq!(list.items()[0].by, AddedBy::Player);
    }
}
