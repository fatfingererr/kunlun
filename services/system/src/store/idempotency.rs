//! Answers of writes by `(user, request_id)`, so a repeated request is answered with the original
//! result (`replayed: true`) instead of being applied twice.
//!
//! Entries live for `[store] idempotency_window_ms` (longer than a manager-app keeps retrying one
//! request). The store actor records an answer when its write set is confirmed, including a
//! write set that was in doubt and confirmed later; at start it reloads the answers of the window
//! from the audit trail ([`Idempotency::restore`]), where they are kept without one-time
//! passwords.

use std::collections::{HashMap, VecDeque};

use serde_json::Value;

/// One remembered answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remembered {
    /// Operation of the original request.
    pub op: String,
    /// Its result.
    pub result: Value,
    /// When it was confirmed.
    pub at_us: i64,
}

/// The answers of the window.
#[derive(Debug, Default)]
pub struct Idempotency {
    window_us: i64,
    map: HashMap<(u64, String), Remembered>,
    order: VecDeque<(i64, (u64, String))>,
}

impl Idempotency {
    /// Answers kept for `window_us`.
    pub fn new(window_us: i64) -> Self {
        Self {
            window_us,
            ..Self::default()
        }
    }

    /// The answer of `request_id` of `user`, if remembered.
    pub fn get(&self, user: u64, request_id: &str) -> Option<&Remembered> {
        self.map.get(&(user, request_id.to_string()))
    }

    /// Remembers an answer at `at_us`, dropping entries that left the window.
    pub fn put(&mut self, user: u64, request_id: &str, op: &str, result: Value, at_us: i64) {
        self.prune(at_us);
        let key = (user, request_id.to_string());
        self.order.push_back((at_us, key.clone()));
        self.map.insert(
            key,
            Remembered {
                op: op.to_string(),
                result,
                at_us,
            },
        );
    }

    /// Adds an answer read back from the audit trail, unless one is already known.
    pub fn restore(&mut self, user: u64, request_id: &str, op: &str, result: Value, at_us: i64) {
        if self.get(user, request_id).is_none() {
            self.put(user, request_id, op, result, at_us);
        }
    }

    /// Drops entries older than the window before `now_us`.
    pub fn prune(&mut self, now_us: i64) {
        while let Some((at, key)) = self.order.front() {
            if now_us - *at <= self.window_us {
                break;
            }
            if self.map.get(key).is_some_and(|r| r.at_us == *at) {
                self.map.remove(key);
            }
            self.order.pop_front();
        }
    }

    /// Entries remembered.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is remembered.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_are_kept_for_the_window() {
        let mut m = Idempotency::new(1_000);
        m.put(1, "r-1", "account.create", json!({"a": 1}), 100);
        m.restore(1, "r-1", "account.create", json!({"a": 2}), 150);
        assert_eq!(
            m.get(1, "r-1").unwrap().result,
            json!({"a": 1}),
            "a restored answer does not replace a live one"
        );
        assert!(m.get(2, "r-1").is_none(), "keys are per user");
        m.put(2, "r-1", "user.create", json!({}), 900);
        assert_eq!(m.len(), 2);
        m.prune(1_101);
        assert!(m.get(1, "r-1").is_none());
        assert!(m.get(2, "r-1").is_some());
        m.prune(10_000);
        assert!(m.is_empty());
    }
}
