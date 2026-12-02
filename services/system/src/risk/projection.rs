//! The `risk` column of `sys_account`: the account's risk settings, the settings version, and who
//! set what.
//!
//! ```json
//! { "version": 8, "day": "2026-11-10",
//!   "limits": [ { "ccy": "CNY", "mode": "pct", "pct_bp": 5000, "set_us": 1762740000000000 } ],
//!   "funding_adj": [ { "ccy": "CNY", "amount": "-200000", "generation": 12 } ],
//!   "levels": { "cna": [ { "symbol": "600519", "upper": { "qty": 3000 }, "set_us": 1762740100000000 } ] },
//!   "set_by": { "limit:CNY": 2, "level:cna:600519": 3 },
//!   "changed_us": 1762740100000000, "changed_by": 3 }
//! ```
//!
//! The settings part is a [`RiskSettings`] (the `trading` view carries it without the other
//! members). `version` grows by one with every write and is kept when the settings go back to the
//! defaults, so the column is `null` only for an account whose settings were never written.
//!
//! The limits and the levels are the account's until the manager changes them or sets them back
//! to the defaults: settings written on an earlier risk day are the settings of every later one,
//! stamped with that day at the same version ([`carried`]), and so are their authors. The funding
//! adjustments belong to the day they were made on and are not carried.

use std::collections::BTreeMap;

use kunlun_common::risk::{RiskDay, RiskSettings};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::model::Account;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Meta {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    set_by: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changed_us: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changed_by: Option<u64>,
}

/// The `risk` column of one account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Projection {
    /// The settings; `None` for an account whose settings were never written (or a column that
    /// does not read as settings).
    pub settings: Option<RiskSettings>,
    /// The user who set each limit or symbol (`limit:{ccy}`, `level:{market}:{symbol}`).
    pub set_by: BTreeMap<String, u64>,
    /// Time of the newest change.
    pub changed_us: Option<i64>,
    /// Who made it; `None` for kunlun-system.
    pub changed_by: Option<u64>,
}

impl Projection {
    /// The column of `a`.
    pub fn of(a: &Account) -> Self {
        a.risk.as_ref().map(Self::from_value).unwrap_or_default()
    }

    /// The projection of a stored value.
    pub fn from_value(v: &Value) -> Self {
        let settings = serde_json::from_value::<RiskSettings>(v.clone()).ok();
        let meta = serde_json::from_value::<Meta>(v.clone()).unwrap_or_default();
        Self {
            settings,
            set_by: meta.set_by,
            changed_us: meta.changed_us,
            changed_by: meta.changed_by,
        }
    }

    /// The stored value; `None` without settings.
    pub fn to_value(&self) -> Option<Value> {
        let s = self.settings.as_ref()?;
        let mut v = serde_json::to_value(s).ok()?;
        let meta = Meta {
            set_by: self.set_by.clone(),
            changed_us: self.changed_us,
            changed_by: self.changed_by,
        };
        if let (Value::Object(m), Ok(Value::Object(extra))) = (&mut v, serde_json::to_value(meta)) {
            m.extend(extra);
        }
        Some(v)
    }

    /// The settings version (0: never written).
    pub fn version(&self) -> u64 {
        self.settings.as_ref().map_or(0, |s| s.version)
    }

    /// The settings of `day`: the stored ones as they stand on that day ([`carried`]); none set
    /// without stored settings.
    pub fn for_day(&self, day: RiskDay) -> RiskSettings {
        match &self.settings {
            Some(s) => carried(s, day),
            None => RiskSettings::new(0, day),
        }
    }

    /// Who set `key` (`None`: kunlun-system or nobody).
    pub fn set_by(&self, key: &str) -> Option<u64> {
        self.set_by.get(key).copied()
    }

    /// The projection after a write that leaves `settings` (the next version), made at `now_us`
    /// by `user`, which set the keys of `set` and cleared those of `cleared`. The authors of the
    /// other keys stay, also when the write is made on a later day.
    pub fn next(
        &self,
        settings: RiskSettings,
        now_us: i64,
        user: Option<u64>,
        set: &[String],
        cleared: &[String],
    ) -> Self {
        let mut set_by = self.set_by.clone();
        for k in cleared {
            set_by.remove(k);
        }
        for k in set {
            match user {
                Some(u) => {
                    set_by.insert(k.clone(), u);
                }
                None => {
                    set_by.remove(k);
                }
            }
        }
        Self {
            settings: Some(settings),
            set_by,
            changed_us: Some(now_us),
            changed_by: user,
        }
    }
}

/// The settings `s` as they stand on risk day `day`: themselves on their own day; on a later day
/// their limits and levels at the same version, stamped with `day`, without the funding
/// adjustments of their day; on an earlier day none set.
pub fn carried(s: &RiskSettings, day: RiskDay) -> RiskSettings {
    if s.day == day {
        s.clone()
    } else if s.day > day {
        RiskSettings::new(s.version, day)
    } else {
        RiskSettings {
            day,
            funding_adj: Vec::new(),
            ..s.clone()
        }
    }
}

/// The settings `trading` carries for an account on risk day `day`: its settings as they stand on
/// that day ([`carried`]), when they differ from the defaults; `None` otherwise.
pub fn published_settings(a: &Account, day: Option<RiskDay>) -> Option<RiskSettings> {
    let day = day?;
    let s = a
        .risk
        .as_ref()
        .and_then(|v| serde_json::from_value::<RiskSettings>(v.clone()).ok())?;
    Some(carried(&s, day)).filter(|s| !s.is_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::customer::AccountStatus;
    use kunlun_common::position::Ccy;
    use kunlun_common::risk::{FundingAdj, LimitInput, LimitSetting};
    use serde_json::json;

    fn account(risk: Option<Value>) -> Account {
        let full: kunlun_common::account_id::FullAccount = "B0010000001".parse().unwrap();
        Account {
            full_account: full,
            fund_code: "B001".into(),
            seq: 1,
            name: String::new(),
            status: AccountStatus::Active,
            markets: vec![],
            password_hash: None,
            must_change_password: false,
            dma: None,
            risk,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            closed_us: None,
            version: 1,
        }
    }

    #[test]
    fn the_column_keeps_settings_version_and_authors() {
        let d1: RiskDay = "2026-11-10".parse().unwrap();
        let d2: RiskDay = "2026-11-11".parse().unwrap();
        assert_eq!(Projection::of(&account(None)).version(), 0);
        assert_eq!(
            Projection::of(&account(Some(json!({"max_order": 100})))).version(),
            0,
            "a value that is not settings counts as none"
        );
        let mut s = RiskSettings::new(3, d1);
        s.limits.push(LimitSetting {
            ccy: Ccy::CNY,
            input: LimitInput::Pct { bp: 5000 },
            set_us: Some(9),
        });
        let p = Projection::default().next(s.clone(), 9, Some(2), &["limit:CNY".into()], &[]);
        let v = p.to_value().unwrap();
        assert_eq!(
            (
                v["version"].clone(),
                v["set_by"]["limit:CNY"].clone(),
                v["changed_by"].clone()
            ),
            (json!(3), json!(2), json!(2))
        );
        let a = account(Some(v));
        let back = Projection::of(&a);
        assert_eq!(back, p);
        assert_eq!(
            published_settings(&a, Some(d1)),
            Some(s.clone()),
            "the extra members stay out of the settings"
        );
        assert_eq!(published_settings(&a, None), None);
        assert_eq!(back.for_day(d1), s);
        // The next day keeps the limit at the same version, stamped with that day.
        let on_d2 = RiskSettings { day: d2, ..s.clone() };
        assert_eq!(
            (published_settings(&a, Some(d2)), back.for_day(d2)),
            (Some(on_d2.clone()), on_d2.clone())
        );
        // A write on the next day keeps the authors of what it does not touch.
        let later = back.next(
            RiskSettings { version: 4, ..on_d2 },
            11,
            Some(7),
            &["level:cna:600519".into()],
            &[],
        );
        assert_eq!(
            (later.set_by.get("limit:CNY"), later.set_by.get("level:cna:600519")),
            (Some(&2), Some(&7))
        );
        // Back to the defaults: the version stays, nothing is published, on that day or later.
        let cleared = back.next(RiskSettings::new(4, d1), 10, Some(5), &[], &["limit:CNY".into()]);
        let a = account(cleared.to_value());
        assert_eq!(
            (
                Projection::of(&a).version(),
                published_settings(&a, Some(d1)),
                cleared.set_by.len()
            ),
            (4, None, 0)
        );
        assert_eq!(published_settings(&a, Some(d2)), None);
        // kunlun-system's own change clears the author.
        let sys = back.next(RiskSettings::new(4, d2), 11, None, &["limit:CNY".into()], &[]);
        assert!(sys.set_by.is_empty() && sys.changed_by.is_none());
    }

    #[test]
    fn the_funding_adjustments_stay_on_their_day() {
        let (d1, d2): (RiskDay, RiskDay) = ("2026-11-10".parse().unwrap(), "2026-11-11".parse().unwrap());
        let mut s = RiskSettings::new(5, d1);
        s.limits.push(LimitSetting {
            ccy: Ccy::CNY,
            input: LimitInput::Pct { bp: 5000 },
            set_us: Some(9),
        });
        s.funding_adj.push(FundingAdj {
            ccy: Ccy::CNY,
            amount: "-200000".parse().unwrap(),
            generation: 12,
        });
        let next = carried(&s, d2);
        assert_eq!(
            (next.day, next.version, next.limits.clone(), next.funding_adj.len()),
            (d2, 5, s.limits.clone(), 0)
        );
        // Settings of only an adjustment are the defaults the next day.
        let only_adj = RiskSettings {
            limits: Vec::new(),
            ..s.clone()
        };
        let a = account(Projection::default().next(only_adj, 1, None, &[], &[]).to_value());
        assert!(published_settings(&a, Some(d1)).is_some());
        assert_eq!(published_settings(&a, Some(d2)), None);
        // An earlier day than the stored one: none set.
        assert_eq!(
            carried(&s, "2026-11-09".parse().unwrap()),
            RiskSettings::new(5, "2026-11-09".parse().unwrap())
        );
    }
}
