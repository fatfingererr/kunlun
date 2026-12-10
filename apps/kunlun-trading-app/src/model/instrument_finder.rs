//! The instrument finder: the A-shares of the instrument master narrowed down by industry, board
//! and a code or a name in part. It is opened with the button beside the symbol field of the new
//! order form ([`crate::ui::instrument_finder`]).
//!
//! The text finds codes that start with it when it is digits, and otherwise names it is part of, as
//! the symbol field's own list does ([`super::instruments`]), but every match and not the first
//! ones. The industries are those the master's rows name, `group·industry` or one name alone
//! ([`levels`]): their groups are listed, each with how many instruments the text and the board leave
//! in it, and under the group that was picked its industries.

use std::collections::BTreeMap;

use kunlun_client::{Board, InstrumentItem};

use super::instruments::{search_key, InstrumentBook};

/// What stands between the name of a group and the one of an industry in it.
pub const SEPARATOR: char = '·';

/// The group and the own name of `industry`, the same for one that is in no group.
pub fn levels(industry: &str) -> (&str, &str) {
    industry.split_once(SEPARATOR).unwrap_or((industry, industry))
}

/// What the list is narrowed down to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndustryPick {
    /// Every industry of this group
    Group(String),
    /// This industry, as the master names it
    One(String),
    /// The instruments without an industry
    Without,
}

impl IndustryPick {
    /// Whether an instrument of `industry` is in the pick.
    fn holds(&self, industry: Option<&str>) -> bool {
        match self {
            IndustryPick::Group(name) => industry.is_some_and(|i| levels(i).0 == name),
            IndustryPick::One(name) => industry == Some(name.as_str()),
            IndustryPick::Without => industry.is_none(),
        }
    }

    /// The group that is picked, or that the industry picked is in.
    fn group(&self) -> Option<&str> {
        match self {
            IndustryPick::Group(name) => Some(name),
            IndustryPick::One(name) => Some(levels(name).0),
            IndustryPick::Without => None,
        }
    }
}

/// What the finder was asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstrumentFinder {
    /// Whether its window is open
    pub open: bool,
    /// The text typed
    pub query: String,
    /// Only this board
    pub board: Option<Board>,
    /// Only this group or industry
    pub industry: Option<IndustryPick>,
    /// The window opened in this frame: its text field takes the keyboard
    pub opened: bool,
}

/// What the finder shows.
#[derive(Debug, Default, PartialEq)]
pub struct Found<'a> {
    /// The instruments, in code order
    pub rows: Vec<&'a InstrumentItem>,
    /// Every group with the instruments the text and the board leave in it, the fullest first, the
    /// industries of the one picked after it in the same order, and the instruments without an
    /// industry last. Empty while the master names no industry
    pub industries: Vec<(IndustryPick, usize)>,
    /// Instruments the text and the board leave, over all industries
    pub total: usize,
    /// Whether the master names the industry of any instrument
    pub classified: bool,
}

impl InstrumentFinder {
    /// Opens the window; what was asked for last is still there.
    pub fn open(&mut self) {
        self.open = true;
        self.opened = true;
    }

    /// The instruments of `book` that fit, and their industries.
    pub fn find<'a>(&self, book: &'a InstrumentBook) -> Found<'a> {
        let Some(set) = book.set() else {
            return Found::default();
        };
        let key = search_key(&self.query);
        let digits = !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
        let fits = |item: &InstrumentItem| {
            self.board.is_none_or(|b| item.board() == Some(b))
                && (key.is_empty()
                    || (digits && item.symbol.starts_with(&key))
                    || (!digits && search_key(&item.name).contains(&key)))
        };
        let mut found = Found {
            classified: set.items.iter().any(|i| i.industry.is_some()),
            ..Found::default()
        };
        let mut counts: BTreeMap<Option<&str>, usize> = BTreeMap::new();
        for item in set.items.iter().filter(|i| fits(i)) {
            let industry = item.industry.as_deref();
            *counts.entry(industry).or_default() += 1;
            found.total += 1;
            if self.industry.as_ref().is_none_or(|p| p.holds(industry)) {
                found.rows.push(item);
            }
        }
        if !found.classified {
            return found;
        }
        let without = counts.remove(&None);
        let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
        for (name, n) in &counts {
            *groups.entry(levels(name.unwrap_or_default()).0).or_default() += n;
        }
        let fullest = |mut list: Vec<(&'_ str, usize)>| {
            list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            list.into_iter()
                .map(|(name, n)| (name.to_string(), n))
                .collect::<Vec<_>>()
        };
        let open = self.industry.as_ref().and_then(IndustryPick::group);
        for (group, n) in fullest(groups.into_iter().collect()) {
            let inside: Vec<(&str, usize)> = counts
                .iter()
                .filter_map(|(name, n)| Some(((*name)?, *n)))
                .filter(|(name, _)| open == Some(group.as_str()) && levels(name).0 == group && *name != group)
                .collect();
            found.industries.push((IndustryPick::Group(group), n));
            let inside = fullest(inside).into_iter();
            found
                .industries
                .extend(inside.map(|(name, n)| (IndustryPick::One(name), n)));
        }
        found.industries.extend(without.map(|n| (IndustryPick::Without, n)));
        found
    }
}

#[cfg(test)]
mod tests {
    use kunlun_client::DayStatus;

    use super::*;
    use crate::model::instruments::tests::{book, classified, items, DAY};

    fn codes(found: &Found<'_>) -> Vec<String> {
        found.rows.iter().map(|r| r.symbol.clone()).collect()
    }

    fn group(name: &str) -> IndustryPick {
        IndustryPick::Group(name.into())
    }

    fn one(name: &str) -> IndustryPick {
        IndustryPick::One(name.into())
    }

    /// The book of the tests with one share on the STAR market.
    fn master() -> InstrumentBook {
        let mut all = classified(items());
        for item in all.iter_mut().filter(|i| i.symbol == "688981") {
            item.board = Board::Star.as_u8();
        }
        book(DAY, 1, (DAY, DayStatus::Ready), all)
    }

    #[test]
    fn everything_is_listed_with_the_fullest_group_first_and_the_rest_last() {
        let b = master();
        let found = InstrumentFinder::default().find(&b);
        assert_eq!((found.rows.len(), found.total), (8, 8));
        assert_eq!(
            found.industries,
            [
                (group("银行"), 2),
                (group("电池"), 1),
                (group("食品饮料"), 1),
                (IndustryPick::Without, 4)
            ]
        );
        // Without a master there is nothing, and without industries no list of them.
        assert_eq!(
            InstrumentFinder::default().find(&InstrumentBook::default()),
            Found::default()
        );
        let plain = book(DAY, 1, (DAY, DayStatus::Ready), items());
        let found = InstrumentFinder::default().find(&plain);
        assert_eq!(
            (found.rows.len(), found.industries.len(), found.classified),
            (8, 0, false)
        );
        assert_eq!(levels("食品饮料·白酒"), ("食品饮料", "白酒"));
        assert_eq!(levels("电池"), ("电池", "电池"), "in no group");
    }

    #[test]
    fn the_industry_the_board_and_the_text_narrow_the_list_together() {
        let b = master();
        let mut f = InstrumentFinder {
            industry: Some(group("银行")),
            ..InstrumentFinder::default()
        };
        // The group picked opens to its industries, one of which narrows the list down further.
        let found = f.find(&b);
        assert_eq!(codes(&found), ["000001", "600000"]);
        assert_eq!(
            found.industries[..3],
            [
                (group("银行"), 2),
                (one("银行·国有大型银行"), 1),
                (one("银行·股份制银行"), 1)
            ]
        );
        f.industry = Some(one("银行·国有大型银行"));
        assert_eq!(codes(&f.find(&b)), ["000001"]);
        f.industry = Some(group("电池"));
        assert_eq!(codes(&f.find(&b)), ["300750"], "an industry in no group is its own");
        f.industry = Some(group("银行"));
        f.query = "60".into();
        let found = f.find(&b);
        assert_eq!(codes(&found), ["600000"]);
        assert_eq!(found.total, 3, "600000, 600001 and 600519 over all industries");
        assert_eq!(
            found.industries,
            [
                (group("银行"), 1),
                (one("银行·股份制银行"), 1),
                (group("食品饮料"), 1),
                (IndustryPick::Without, 1)
            ],
            "the other groups are still there to choose"
        );
        f.industry = Some(IndustryPick::Without);
        assert_eq!(codes(&f.find(&b)), ["600001"]);
        f.query = "399".into();
        assert!(f.find(&b).classified, "also when nothing fits");
        f = InstrumentFinder {
            query: "万科a".into(),
            ..InstrumentFinder::default()
        };
        assert_eq!(codes(&f.find(&b)), ["000002"], "a name in part, as it is typed");
        f = InstrumentFinder {
            board: Some(Board::Star),
            ..InstrumentFinder::default()
        };
        assert_eq!(codes(&f.find(&b)), ["688981"]);
    }

    #[test]
    fn opening_keeps_what_was_asked_for_last() {
        let mut f = InstrumentFinder {
            query: "60".into(),
            ..InstrumentFinder::default()
        };
        f.open();
        assert!(f.open && f.opened);
        assert_eq!(f.query, "60");
    }
}
