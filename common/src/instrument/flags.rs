//! [`Flags`] of an instrument row and the flags an exchange short name carries
//! ([`flags_from_name`]).
//!
//! | Bit | Flag | Name | Source |
//! |---|---|---|---|
//! | 0 | [`Flags::RISK_WARNING`] | `risk_warning` | name `ST…` or `*ST…` (风险警示) |
//! | 1 | [`Flags::DELISTING_RISK`] | `delisting_risk` | name `*ST…` (退市风险警示) |
//! | 2 | [`Flags::DELISTING_PERIOD`] | `delisting_period` | name ending in `退` or starting with `退市` (退市整理期) |
//! | 3 | [`Flags::NEW_LISTING`] | `new_listing` | name `N…` (first day) or `C…` (registration-based listing, days 2–5) |
//! | 4 | [`Flags::EX_DIVIDEND`] | `ex_dividend` | name `XD…` or `DR…` on SSE, or the day's ex-dividend list |
//! | 5 | [`Flags::EX_RIGHTS`] | `ex_rights` | name `XR…` or `DR…` on SSE, or the day's ex-dividend list (bonus or converted shares) |
//! | 6 | [`Flags::UNPROFITABLE`] | `unprofitable` | name suffix `-U` (not yet profitable) |
//! | 7 | [`Flags::WEIGHTED_VOTING`] | `weighted_voting` | name suffix `-W` (weighted voting rights) |
//! | 8 | [`Flags::NO_LIMIT`] | `no_limit` | no price limit that day (set with the limits, never from the name) |
//!
//! The name is stored as the source gives it (full-width letters and double spaces included); the
//! flags are derived once and kept apart from it. Bits a reader does not know are kept as they
//! are.

use std::fmt;
use std::ops::{BitOr, BitOrAssign};

use serde::{Deserialize, Serialize};

/// Flags of an instrument on one trading day (a set of bits; JSON and wire carry the number).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Flags(pub u16);

impl Flags {
    /// No flag.
    pub const NONE: Flags = Flags(0);
    /// Risk warning (ST or *ST).
    pub const RISK_WARNING: Flags = Flags(1 << 0);
    /// Delisting risk warning (*ST).
    pub const DELISTING_RISK: Flags = Flags(1 << 1);
    /// Delisting arrangement period.
    pub const DELISTING_PERIOD: Flags = Flags(1 << 2);
    /// Newly listed (`N` or `C` prefix).
    pub const NEW_LISTING: Flags = Flags(1 << 3);
    /// Ex-dividend day.
    pub const EX_DIVIDEND: Flags = Flags(1 << 4);
    /// Ex-rights day.
    pub const EX_RIGHTS: Flags = Flags(1 << 5);
    /// Not yet profitable (`-U`).
    pub const UNPROFITABLE: Flags = Flags(1 << 6);
    /// Weighted voting rights (`-W`).
    pub const WEIGHTED_VOTING: Flags = Flags(1 << 7);
    /// No price limit that day.
    pub const NO_LIMIT: Flags = Flags(1 << 8);

    /// Every flag with its name, in bit order.
    pub const ALL: [(Flags, &'static str); 9] = [
        (Flags::RISK_WARNING, "risk_warning"),
        (Flags::DELISTING_RISK, "delisting_risk"),
        (Flags::DELISTING_PERIOD, "delisting_period"),
        (Flags::NEW_LISTING, "new_listing"),
        (Flags::EX_DIVIDEND, "ex_dividend"),
        (Flags::EX_RIGHTS, "ex_rights"),
        (Flags::UNPROFITABLE, "unprofitable"),
        (Flags::WEIGHTED_VOTING, "weighted_voting"),
        (Flags::NO_LIMIT, "no_limit"),
    ];

    /// The bits.
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no bit is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// `self` together with the bits of `other`.
    pub const fn with(self, other: Flags) -> Flags {
        Flags(self.0 | other.0)
    }

    /// `self` without the bits of `other`.
    pub const fn without(self, other: Flags) -> Flags {
        Flags(self.0 & !other.0)
    }

    /// Names of the known flags that are set, in bit order.
    pub fn names(self) -> Vec<&'static str> {
        Self::ALL
            .iter()
            .filter(|(f, _)| self.contains(*f))
            .map(|(_, n)| *n)
            .collect()
    }

    /// The flag of a name; `None` for a name this version does not know.
    pub fn from_name(name: &str) -> Option<Flags> {
        Self::ALL.iter().find(|(_, n)| *n == name).map(|(f, _)| *f)
    }
}

impl BitOr for Flags {
    type Output = Flags;

    fn bitor(self, rhs: Flags) -> Flags {
        self.with(rhs)
    }
}

impl BitOrAssign for Flags {
    fn bitor_assign(&mut self, rhs: Flags) {
        *self = self.with(rhs);
    }
}

impl fmt::Display for Flags {
    /// Names joined by `,` (`risk_warning,delisting_risk`); `-` when empty; unknown bits as
    /// `0x…`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<String> = self.names().into_iter().map(str::to_string).collect();
        let known = Self::ALL.iter().fold(0u16, |acc, (f, _)| acc | f.0);
        if self.0 & !known != 0 {
            parts.push(format!("0x{:04X}", self.0 & !known));
        }
        if parts.is_empty() {
            f.write_str("-")
        } else {
            f.write_str(&parts.join(","))
        }
    }
}

/// Prefixes an SSE short name carries on an ex-date, with their flags.
const EX_PREFIXES: [(&str, Flags); 3] = [
    ("XD", Flags::EX_DIVIDEND),
    ("XR", Flags::EX_RIGHTS),
    ("DR", Flags(Flags::EX_DIVIDEND.0 | Flags::EX_RIGHTS.0)),
];

/// The flags of an exchange short name.
///
/// | Name | Flags |
/// |---|---|
/// | `*ST美丽` | risk warning, delisting risk |
/// | `ST海王` | risk warning |
/// | `国华退`, `退市观典` | delisting period |
/// | `N菊乐`, `C钶锐` | new listing |
/// | `XD方盛制` / `XR…` / `DR…` | ex-dividend / ex-rights / both |
/// | `粤芯半导-U`, `…-W`, `…-UW` | not yet profitable, weighted voting, both |
/// | `万  科Ａ` | none |
///
/// ```
/// use kunlun_common::instrument::{ flags_from_name, Flags };
///
/// assert_eq!(flags_from_name("*ST美丽"), Flags::RISK_WARNING | Flags::DELISTING_RISK);
/// assert_eq!(flags_from_name("贵州茅台"), Flags::NONE);
/// ```
pub fn flags_from_name(name: &str) -> Flags {
    let name = name.trim();
    let mut flags = Flags::NONE;
    let mut rest = name;
    for (prefix, f) in EX_PREFIXES {
        if let Some(r) = name.strip_prefix(prefix) {
            flags |= f;
            rest = r;
            break;
        }
    }
    // `S` marks a share structure reform never completed (`S*ST…`, `SST…`).
    let core = rest
        .strip_prefix('S')
        .filter(|r| r.starts_with("ST") || r.starts_with("*ST"))
        .unwrap_or(rest);
    if core.starts_with("*ST") {
        flags |= Flags::RISK_WARNING | Flags::DELISTING_RISK;
    } else if core.starts_with("ST") {
        flags |= Flags::RISK_WARNING;
    }
    if name.ends_with('退') || name.starts_with("退市") {
        flags |= Flags::DELISTING_PERIOD;
    }
    let mut chars = name.chars();
    if let (Some('N' | 'C'), Some(second)) = (chars.next(), chars.next()) {
        if !second.is_ascii() {
            flags |= Flags::NEW_LISTING;
        }
    }
    if let Some((_, suffix)) = name.rsplit_once('-') {
        if (1..=3).contains(&suffix.len()) && suffix.bytes().all(|b| b.is_ascii_uppercase()) {
            if suffix.contains('U') {
                flags |= Flags::UNPROFITABLE;
            }
            if suffix.contains('W') {
                flags |= Flags::WEIGHTED_VOTING;
            }
        }
    }
    flags
}
