//! kunlun-system's authoritative state of users, fund assignments, funds and accounts.
//!
//! The store actor is its only writer: it changes the state only after kunlun-data confirmed the
//! write set carrying the change (`committed` or `duplicate`), so the state always equals what
//! the database holds up to [`State::head_seq`]. Everything else reads it under a shared lock.
//!
//! Usernames are unique without regard to ASCII case (`Admin` and `admin` are one name).
//!
//! The state also holds the newest directory publication ([`DirectoryState`]): publications
//! are write sets like every change, so the next generation, the account views'
//! `pending_publish` and the shrink guard always see the publications confirmed so far.
//!
//! The fund banks and their ledger ([`crate::ledger::Ledger`]) are part of the state: every
//! transaction with its state, the bank cash and batches, the net allocations of the accounts.
//!
//! The risk baseline of the newest risk day ([`Baselines`]) is part of the state too, and the
//! current risk day follows the newest scheduled or catch-up publication
//! ([`State::risk_day`]); the risk settings of an account are its `risk` projection.
//!
//! The tasks of the funds ([`TaskBook`]) are part of the state as well: every task with its
//! assignments, written with [`Change::Task`].
//!
//! The one exception to "equals the database" are emergency suspensions not yet written to
//! kunlun-data ([`EmergencyMark`], kept in the emergency journal): the account records stay as
//! the database holds them, the marks say which are suspended on top
//! ([`State::effective_account`]), and the newest publication may be the emergency one that was
//! pushed. The publication head stays the database's, so the journal's records whose generation
//! the database already holds are known to be written.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::{AccountView, FundView, Role, UserRef, UserStatus, UserView};
use kunlun_common::system_store::{Row, TableRows};

use kunlun_common::directory::PublishReason;
use kunlun_common::risk::RiskDay;

use super::model::{Account, Assignment, Fund, Funding, User, MAX_ACCOUNT_SEQ, T_ACCOUNT, T_FUND, T_USER, T_USER_FUND};
use crate::directory::publication::{Publication, T_PUBLICATION};
use crate::ledger::{Ledger, LedgerDelta};
use crate::risk::baseline::{BaselineWrite, Baselines, T_RISK_BASELINE};
use crate::risk::risk_day_of;
use crate::tasks::book::{TaskBook, TaskWrite};

/// One change of the state, and the row it writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Insert or replace a user.
    User(User),
    /// Insert or replace a fund.
    Fund(Fund),
    /// Insert or replace an account.
    Account(Account),
    /// Assign a manager to a fund.
    Assign(Assignment),
    /// Remove a manager from a fund.
    Unassign {
        /// User.
        user_id: u64,
        /// Fund.
        fund_code: String,
    },
    /// A directory publication (its `directory_publication` row).
    Publication(Arc<Publication>),
    /// Ledger projections (`ledger_txn_state`, `bank_cash`, `bank_lot`, `account_funding`)
    /// and the transactions they belong to; their append-only rows travel in the write set's
    /// inserts.
    Ledger(Box<LedgerDelta>),
    /// `risk_baseline` rows of one risk day (a newer day replaces the one held).
    RiskBaseline(Box<BaselineWrite>),
    /// The `task` row and `task_account` rows of one task write (the revision and judgement
    /// rows travel in the write set's inserts).
    Task(Box<TaskWrite>),
}

impl Change {
    /// Adds the row of the change to the write-set parts.
    pub fn add_rows(&self, inserts: &mut TableRows, upserts: &mut TableRows, deletes: &mut TableRows) {
        if let Change::Ledger(d) = self {
            d.add_rows(upserts);
            return;
        }
        if let Change::RiskBaseline(w) = self {
            upserts
                .entry(T_RISK_BASELINE.to_string())
                .or_default()
                .extend(w.rows.iter().map(|r| r.to_row()));
            return;
        }
        if let Change::Task(w) = self {
            w.add_rows(upserts);
            return;
        }
        let (part, table, row): (&mut TableRows, &str, Row) = match self {
            Change::User(u) => (upserts, T_USER, u.to_row()),
            Change::Fund(b) => (upserts, T_FUND, b.to_row()),
            Change::Account(a) => (upserts, T_ACCOUNT, a.to_row()),
            Change::Assign(g) => (upserts, T_USER_FUND, g.to_row()),
            Change::Unassign { user_id, fund_code } => (deletes, T_USER_FUND, Assignment::key_row(*user_id, fund_code)),
            Change::Publication(p) => (inserts, T_PUBLICATION, p.row()),
            Change::Ledger(_) | Change::RiskBaseline(_) | Change::Task(_) => return,
        };
        part.entry(table.to_string()).or_default().push(row);
    }
}

/// The newest directory publication and the generation numbering.
#[derive(Debug, Clone, Default)]
pub struct DirectoryState {
    publication_head: u64,
    last: Option<Arc<Publication>>,
    last_full_us: Option<i64>,
    last_daily_us: Option<i64>,
}

impl DirectoryState {
    /// The state after loading: kunlun-data's publication head, the newest publication, and
    /// the time of the newest full one.
    pub fn new(publication_head: u64, last: Option<Arc<Publication>>, last_full_us: Option<i64>) -> Self {
        let head = publication_head.max(last.as_ref().map_or(0, |p| p.generation()));
        let last_daily_us = last.as_ref().filter(|p| is_daily(p.reason())).map(|p| p.published_us());
        Self {
            publication_head: head,
            last,
            last_full_us,
            last_daily_us,
        }
    }

    /// With the time of the newest scheduled or catch-up publication.
    pub fn with_last_daily(mut self, us: Option<i64>) -> Self {
        self.last_daily_us = self.last_daily_us.max(us);
        self
    }

    /// Highest generation kunlun-data holds.
    pub fn publication_head(&self) -> u64 {
        self.publication_head
    }

    /// The generation the next publication takes (after the database's newest and the newest
    /// pushed one); generations never repeat.
    pub fn next_generation(&self) -> u64 {
        self.publication_head
            .max(self.last.as_ref().map_or(0, |p| p.generation()))
            + 1
    }

    /// The newest publication.
    pub fn last(&self) -> Option<&Arc<Publication>> {
        self.last.as_ref()
    }

    /// Time of the newest full publication (scheduled, catch-up, manual).
    pub fn last_full_us(&self) -> Option<i64> {
        self.last_full_us
    }

    /// Time of the newest scheduled or catch-up publication: the one that started the current
    /// risk day.
    pub fn last_daily_us(&self) -> Option<i64> {
        self.last_daily_us
    }
}

/// Whether a publication of `reason` starts a risk day (the day's scheduled or catch-up one).
pub fn is_daily(reason: PublishReason) -> bool {
    matches!(reason, PublishReason::Scheduled | PublishReason::CatchUp)
}

/// An account suspended through the emergency channel and not yet written to kunlun-data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmergencyMark {
    /// Version of the suspended account.
    pub version: u64,
    /// The emergency publication that carried the suspension.
    pub generation: u64,
    /// Journal record.
    pub record_uid: String,
    /// When.
    pub ts_us: i64,
}

/// The state.
#[derive(Debug, Clone, Default)]
pub struct State {
    users: BTreeMap<u64, User>,
    by_username: HashMap<String, u64>,
    funds: BTreeMap<String, Fund>,
    accounts: BTreeMap<FullAccount, Account>,
    assignments: BTreeMap<(u64, String), Assignment>,
    ledger: Ledger,
    directory: DirectoryState,
    risk: Baselines,
    tasks: TaskBook,
    emergency: BTreeMap<FullAccount, EmergencyMark>,
    head_seq: u64,
}

fn name_key(username: &str) -> String {
    username.to_ascii_lowercase()
}

impl State {
    /// A state from loaded records at store head `head_seq`.
    pub fn from_parts(
        users: Vec<User>,
        assignments: Vec<Assignment>,
        funds: Vec<Fund>,
        accounts: Vec<Account>,
        funding: Vec<Funding>,
        head_seq: u64,
    ) -> Self {
        let mut s = Self {
            head_seq,
            ..Self::default()
        };
        for u in users {
            s.put_user(u);
        }
        for g in assignments {
            s.assignments.insert((g.user_id, g.fund_code.clone()), g);
        }
        for b in funds {
            s.funds.insert(b.code.clone(), b);
        }
        for a in accounts {
            s.accounts.insert(a.full_account, a);
        }
        s.ledger = Ledger::from_parts(Vec::new(), Vec::new(), Vec::new(), funding);
        s
    }

    /// The state with its ledger part.
    pub fn with_ledger(mut self, ledger: Ledger) -> Self {
        self.ledger = ledger;
        self
    }

    /// The fund banks and their ledger.
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// The state with its directory part.
    pub fn with_directory(mut self, directory: DirectoryState) -> Self {
        self.directory = directory;
        self
    }

    /// The state with the baseline of the newest risk day.
    pub fn with_risk(mut self, risk: Baselines) -> Self {
        self.risk = risk;
        self
    }

    /// The state with its tasks.
    pub fn with_tasks(mut self, tasks: TaskBook) -> Self {
        self.tasks = tasks;
        self
    }

    /// The tasks of the funds.
    pub fn tasks(&self) -> &TaskBook {
        &self.tasks
    }

    /// The baseline of the newest risk day stored.
    pub fn baselines(&self) -> &Baselines {
        &self.risk
    }

    /// The current risk day: the Asia/Shanghai date of the newest scheduled or catch-up
    /// publication; `None` before the first one.
    pub fn risk_day(&self) -> Option<RiskDay> {
        self.directory.last_daily_us.and_then(risk_day_of)
    }

    /// Store sequence the state reflects.
    pub fn head_seq(&self) -> u64 {
        self.head_seq
    }

    /// The directory publications.
    pub fn directory(&self) -> &DirectoryState {
        &self.directory
    }

    /// Raises the publication head to what kunlun-data reports (its newest stored generation).
    pub fn note_publication_head(&mut self, head: u64) {
        self.directory.publication_head = self.directory.publication_head.max(head);
    }

    /// Marks `full` suspended through the emergency channel; `publication` (the emergency one
    /// that was pushed) becomes the newest publication when it is newer.
    pub fn overlay_emergency(&mut self, full: FullAccount, mark: EmergencyMark, publication: Arc<Publication>) {
        self.emergency.insert(full, mark);
        let d = &mut self.directory;
        if d.last
            .as_ref()
            .is_none_or(|l| l.generation() < publication.generation())
        {
            d.last = Some(publication);
        }
    }

    /// The suspension of `full` has reached the database.
    pub fn clear_emergency(&mut self, full: &FullAccount) {
        self.emergency.remove(full);
    }

    /// Emergency suspensions not yet in the database.
    pub fn emergency_marks(&self) -> &BTreeMap<FullAccount, EmergencyMark> {
        &self.emergency
    }

    /// Whether `generation` is an emergency publication not yet in the database.
    pub fn is_pending_emergency_generation(&self, generation: u64) -> bool {
        self.emergency.values().any(|m| m.generation == generation)
    }

    /// `a` as it is in effect: suspended (with the suspension's version) while an emergency
    /// suspension of it waits for the database.
    pub fn effective_account<'a>(&self, a: &'a Account) -> Cow<'a, Account> {
        match self.emergency.get(&a.full_account) {
            Some(m) if a.status == kunlun_common::customer::AccountStatus::Active => {
                let mut s = a.clone();
                s.status = kunlun_common::customer::AccountStatus::Suspended;
                s.version = s.version.max(m.version);
                s.updated_us = s.updated_us.max(m.ts_us);
                Cow::Owned(s)
            }
            _ => Cow::Borrowed(a),
        }
    }

    /// Applies the changes of a confirmed write set ending at `seq_to`.
    pub fn apply(&mut self, changes: &[Change], seq_to: u64) {
        for c in changes {
            match c {
                Change::User(u) => self.put_user(u.clone()),
                Change::Fund(b) => {
                    self.funds.insert(b.code.clone(), b.clone());
                }
                Change::Account(a) => {
                    self.accounts.insert(a.full_account, a.clone());
                }
                Change::Assign(g) => {
                    self.assignments.insert((g.user_id, g.fund_code.clone()), g.clone());
                }
                Change::Unassign { user_id, fund_code } => {
                    self.assignments.remove(&(*user_id, fund_code.clone()));
                }
                Change::Ledger(d) => self.ledger.apply(d),
                Change::RiskBaseline(w) => self.risk.apply(w),
                Change::Task(w) => self.tasks.apply(w),
                Change::Publication(p) => {
                    let d = &mut self.directory;
                    d.publication_head = d.publication_head.max(p.generation());
                    if p.is_full() {
                        d.last_full_us = Some(d.last_full_us.map_or(p.published_us(), |t| t.max(p.published_us())));
                    }
                    if is_daily(p.reason()) {
                        d.last_daily_us = Some(d.last_daily_us.map_or(p.published_us(), |t| t.max(p.published_us())));
                    }
                    if d.last.as_ref().is_none_or(|l| l.generation() < p.generation()) {
                        d.last = Some(p.clone());
                    }
                }
            }
        }
        self.head_seq = self.head_seq.max(seq_to);
    }

    fn put_user(&mut self, u: User) {
        if let Some(old) = self.users.get(&u.id) {
            self.by_username.remove(&name_key(&old.username));
        }
        self.by_username.insert(name_key(&u.username), u.id);
        self.users.insert(u.id, u);
    }

    /// User by id.
    pub fn user(&self, id: u64) -> Option<&User> {
        self.users.get(&id)
    }

    /// User by login name (any ASCII case).
    pub fn user_by_name(&self, username: &str) -> Option<&User> {
        self.by_username
            .get(&name_key(username))
            .and_then(|id| self.users.get(id))
    }

    /// Every user, by id.
    pub fn users(&self) -> impl Iterator<Item = &User> {
        self.users.values()
    }

    /// The id the next user gets.
    pub fn next_user_id(&self) -> u64 {
        self.users.keys().next_back().map_or(1, |id| id + 1)
    }

    /// Whether any admin exists (active or not).
    pub fn has_admin(&self) -> bool {
        self.users.values().any(|u| u.role == Role::Admin)
    }

    /// Active admins.
    pub fn active_admins(&self) -> usize {
        self.users
            .values()
            .filter(|u| u.role == Role::Admin && u.status == UserStatus::Active)
            .count()
    }

    /// Funds assigned to `user_id`, by code.
    pub fn funds_of(&self, user_id: u64) -> Vec<String> {
        self.assignments
            .range((user_id, String::new())..)
            .take_while(|((u, _), _)| *u == user_id)
            .map(|((_, b), _)| b.clone())
            .collect()
    }

    /// Whether `user_id` is assigned to `fund`.
    pub fn is_assigned(&self, user_id: u64, fund: &str) -> bool {
        self.assignments.contains_key(&(user_id, fund.to_string()))
    }

    /// Managers assigned to `fund`, by id.
    pub fn managers_of(&self, fund: &str) -> Vec<UserRef> {
        self.assignments
            .keys()
            .filter(|(_, b)| b == fund)
            .filter_map(|(u, _)| self.users.get(u))
            .map(|u| UserRef {
                id: u.id,
                username: u.username.clone(),
                display_name: u.display_name.clone(),
            })
            .collect()
    }

    /// Fund by code.
    pub fn fund(&self, code: &str) -> Option<&Fund> {
        self.funds.get(code)
    }

    /// Every fund, by code.
    pub fn funds(&self) -> impl Iterator<Item = &Fund> {
        self.funds.values()
    }

    /// Account by number.
    pub fn account(&self, full: &FullAccount) -> Option<&Account> {
        self.accounts.get(full)
    }

    /// Every account, by number.
    pub fn accounts(&self) -> impl Iterator<Item = &Account> {
        self.accounts.values()
    }

    /// Accounts of `fund`, closed ones included.
    pub fn account_count(&self, fund: &str) -> u64 {
        self.accounts.values().filter(|a| a.fund_code == fund).count() as u64
    }

    /// Assets still allocated to `full` (non-zero net funding).
    pub fn open_funding(&self, full: &FullAccount) -> Vec<&Funding> {
        self.ledger
            .funding_of(full)
            .into_iter()
            .filter(|f| f.is_open())
            .collect()
    }

    /// The number a new account of `fund` gets: the fund's next number, moved past numbers
    /// some account already holds, so a number is never assigned twice. `None` when the fund
    /// has no seven-digit number left.
    pub fn next_account_seq(&self, fund: &Fund) -> Option<u32> {
        let mut seq = fund.next_account_seq.max(1);
        while seq <= MAX_ACCOUNT_SEQ {
            match FullAccount::from_fund_number(&fund.code, seq) {
                Ok(full) if !self.accounts.contains_key(&full) => return Some(seq),
                Ok(_) => seq += 1,
                Err(_) => return None,
            }
        }
        None
    }

    /// The view of user `u` with its assignments.
    pub fn user_view(&self, u: &User) -> UserView {
        UserView {
            id: u.id,
            username: u.username.clone(),
            display_name: u.display_name.clone(),
            role: u.role,
            status: u.status,
            must_change_password: u.must_change_password,
            funds: self.funds_of(u.id),
            locked_until_us: u.locked_until_us,
            created_us: u.created_us,
            created_by: u.created_by,
            updated_us: u.updated_us,
            last_login_us: u.last_login_us,
            version: u.version,
        }
    }

    /// The view of fund `b`.
    pub fn fund_view(&self, b: &Fund) -> FundView {
        FundView {
            code: b.code.clone(),
            name: b.name.clone(),
            status: b.status,
            next_account_seq: b.next_account_seq,
            account_count: self.account_count(&b.code),
            managers: self.managers_of(&b.code),
            risk_defaults: b.risk_defaults.clone(),
            created_us: b.created_us,
            created_by: b.created_by,
            updated_us: b.updated_us,
            version: b.version,
        }
    }

    /// Accounts whose current state the newest publication does not carry.
    pub fn pending_publish_count(&self) -> u64 {
        let day = self.risk_day();
        match self.directory.last() {
            Some(p) => self
                .accounts
                .values()
                .filter(|a| !p.carries(&self.effective_account(a), day))
                .count() as u64,
            None => self.accounts.len() as u64,
        }
    }

    /// The view of account `a` as it is in effect: `published_generation` is the newest
    /// publication when it carries the account's current state; otherwise the state waits for
    /// a publication (`pending_publish`). `pending_persist` marks an emergency suspension not
    /// yet in the database.
    pub fn account_view(&self, a: &Account) -> AccountView {
        let pending_persist = self.emergency.contains_key(&a.full_account);
        let a = self.effective_account(a);
        let a = a.as_ref();
        let published = self
            .directory
            .last()
            .filter(|p| p.carries(a, self.risk_day()))
            .map(|p| p.generation());
        AccountView {
            full_account: a.full_account,
            fund_code: a.fund_code.clone(),
            seq: a.seq,
            name: a.name.clone(),
            status: a.status,
            markets: a.markets.clone(),
            must_change_password: a.must_change_password,
            dma: a.dma.is_some(),
            risk: a.risk.clone(),
            created_us: a.created_us,
            created_by: a.created_by,
            updated_us: a.updated_us,
            closed_us: a.closed_us,
            version: a.version,
            published_generation: published,
            pending_publish: published.is_none(),
            pending_persist,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::customer::AccountStatus;
    use kunlun_common::manager::model::FundStatus;

    fn user(id: u64, name: &str, role: Role) -> User {
        User {
            id,
            username: name.into(),
            display_name: String::new(),
            role,
            status: UserStatus::Active,
            password_hash: "h".into(),
            must_change_password: false,
            failed_logins: 0,
            locked_until_us: None,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            last_login_us: None,
            version: 1,
        }
    }

    fn fund(code: &str, next: u32) -> Fund {
        Fund {
            code: code.into(),
            name: code.into(),
            status: FundStatus::Active,
            next_account_seq: next,
            risk_defaults: None,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            version: 1,
        }
    }

    fn account(full: &str) -> Account {
        let full: FullAccount = full.parse().unwrap();
        Account {
            full_account: full,
            fund_code: full.fund_str().to_string(),
            seq: full.account_number(),
            name: String::new(),
            status: AccountStatus::Active,
            markets: vec![],
            password_hash: None,
            must_change_password: false,
            dma: None,
            risk: None,
            created_us: 1,
            created_by: None,
            updated_us: 1,
            closed_us: None,
            version: 1,
        }
    }

    #[test]
    fn changes_apply_and_index() {
        let mut s = State::from_parts(
            vec![user(1, "admin", Role::Admin)],
            vec![],
            vec![fund("B001", 1)],
            vec![],
            vec![],
            5,
        );
        assert!(s.has_admin());
        assert_eq!(s.next_user_id(), 2);
        assert_eq!(s.user_by_name("ADMIN").map(|u| u.id), Some(1));
        let g = Assignment {
            user_id: 2,
            fund_code: "B001".into(),
            granted_us: 1,
            granted_by: Some(1),
        };
        s.apply(&[Change::User(user(2, "mgr01", Role::Manager)), Change::Assign(g)], 7);
        assert_eq!(s.head_seq(), 7);
        assert_eq!(s.funds_of(2), vec!["B001".to_string()]);
        assert_eq!(s.managers_of("B001").len(), 1);
        let mut renamed = user(2, "mgr02", Role::Manager);
        renamed.version = 2;
        s.apply(
            &[
                Change::User(renamed),
                Change::Unassign {
                    user_id: 2,
                    fund_code: "B001".into(),
                },
            ],
            8,
        );
        assert!(s.user_by_name("mgr01").is_none());
        assert_eq!(s.user_by_name("MGR02").map(|u| u.version), Some(2));
        assert!(s.funds_of(2).is_empty());
        let mut ins = TableRows::new();
        let mut up = TableRows::new();
        let mut del = TableRows::new();
        Change::Unassign {
            user_id: 2,
            fund_code: "B001".into(),
        }
        .add_rows(&mut ins, &mut up, &mut del);
        assert_eq!(del[T_USER_FUND].len(), 1);
        assert!(up.is_empty());
    }

    #[test]
    fn account_numbers_skip_taken_ones_and_run_out() {
        let s = State::from_parts(
            vec![],
            vec![],
            vec![fund("B001", 1)],
            vec![account("B0010000001"), account("B0010000002")],
            vec![],
            0,
        );
        assert_eq!(s.next_account_seq(&fund("B001", 1)), Some(3));
        assert_eq!(
            s.next_account_seq(&fund("B001", 0)),
            Some(3),
            "0000000 is never assigned"
        );
        assert_eq!(s.next_account_seq(&fund("B001", 9_999_999)), Some(9_999_999));
        assert_eq!(s.next_account_seq(&fund("B001", 10_000_000)), None);
        let full: FullAccount = "B0019999999".parse().unwrap();
        let s = State::from_parts(vec![], vec![], vec![], vec![account(&full.to_string())], vec![], 0);
        assert_eq!(s.next_account_seq(&fund("B001", 9_999_999)), None);
    }
}
