//! The retry queue of writes (the manager-app's "pending" panel).
//!
//! Every write ([`kunlun_common::manager::Op::is_write`]) carries a JSON `request_id`, the
//! idempotency key kunlun-system keeps per user. The first attempt is sent at once; when its
//! answer says the write was not applied for a passing reason (a code the error catalog marks
//! retriable: E6100 `store_unavailable`, E6102, …) or the answer was lost with the connection,
//! the write enters the queue and is sent again with the same `request_id` and parameters on the
//! [`crate::RetryPolicy`] schedule, only while a session is up, until an answer settles it.
//!
//! | State | Meaning | Actions |
//! |---|---|---|
//! | `retrying` | The last answer said "not applied" (E6100 `data_unavailable`, `data_starting`, …) | stop |
//! | `in_doubt` | The write may be committed: kunlun-system reports its write set unconfirmed, or the answer was lost | none (cannot be stopped) |
//! | `done` | Applied (or the original result of an earlier attempt, `replayed`) | — (entry removed) |
//! | `failed` | A code that is not retried, the queue was full, or retrying was stopped | — (entry removed) |
//! | `timed_out` | Still not settled when the retry time limit ran out | resubmit with a new id, discard |
//!
//! At most [`crate::RetryPolicy::queue`] entries are `retrying` or `in_doubt`; a new write
//! beyond that fails at once with [`Error::QueueFull`] and is not sent. A write whose answer was
//! lost always enters the queue (it may be committed).
//!
//! The queue serializes as a [`QueueSnapshot`] for the manager-app to keep (its localStorage):
//! the parameters of a call are kept only when they hold no password or token, so a call with a
//! password comes back as an entry that can be shown and discarded but not resent. Restored
//! entries younger than the time limit resume; older ones are only shown (`timed_out`).
//!
//! [`PendingQueue`] is the state machine without I/O or clock: every method takes the current
//! time, and the jitter point of a new wait, as arguments.

use std::collections::HashMap;

use kunlun_common::error_catalog;
use kunlun_common::manager::{Call, InDoubtRef, ManagerError, Reply};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::error::Error;
use crate::retry::RetryPolicy;

/// Version of the [`QueueSnapshot`] format.
pub const QUEUE_SNAPSHOT_VERSION: u32 = 1;

/// State of a queue entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    /// Waiting for the next attempt; the last answer said the write was not applied.
    Retrying,
    /// Waiting for the next attempt; the write may be committed. Cannot be stopped.
    InDoubt,
    /// Applied; the entry leaves the queue.
    Done,
    /// Not applied and not retried; the entry leaves the queue.
    Failed,
    /// Not settled within the time limit; kept until resubmitted or discarded.
    TimedOut,
}

/// One entry as the manager-app shows and keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueEntry {
    /// Idempotency key (the call's JSON `request_id`); identifies the entry.
    pub request_id: String,
    /// Operation name (`account.create`, …).
    pub op: String,
    /// What the operation is about (account, fund code, user id, transaction, task id), when the
    /// parameters name it.
    pub target: String,
    /// State.
    pub state: EntryState,
    /// Attempts sent so far.
    pub attempt: u32,
    /// When the next attempt goes out (Unix milliseconds); `null` while one is under way or
    /// when none follows.
    pub next_at_ms: Option<i64>,
    /// Why the last attempt did not settle the write: the E6100 reason (`data_unavailable`,
    /// `data_starting`, `in_doubt`, `degraded`), another retriable code's slug,
    /// `connection_lost`, `timeout`, `disconnected`, or `stopped` / `queue_full` for a failure.
    pub reason: Option<String>,
    /// First submission (Unix milliseconds).
    pub created_at_ms: i64,
    /// End of the retry time limit (Unix milliseconds).
    pub deadline_ms: i64,
    /// The last error answer.
    pub last_error: Option<ManagerError>,
    /// The write set kunlun-system reported unconfirmed for this write.
    pub in_doubt: Option<InDoubtRef>,
    /// Whether retrying can be stopped (only `retrying`).
    pub stoppable: bool,
    /// Whether the call was kept, so the entry can resume after a restore or be resubmitted.
    pub resumable: bool,
    /// The call (`op`, `params`, `request_id`); absent when its parameters hold a password or
    /// a token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Value>,
}

/// The queue as kept between runs of the manager-app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueSnapshot {
    /// [`QUEUE_SNAPSHOT_VERSION`].
    pub version: u32,
    /// When the snapshot was taken (Unix milliseconds).
    pub saved_at_ms: i64,
    /// Entries in submission order.
    pub entries: Vec<QueueEntry>,
}

impl Default for QueueSnapshot {
    fn default() -> Self {
        Self {
            version: QUEUE_SNAPSHOT_VERSION,
            saved_at_ms: 0,
            entries: Vec::new(),
        }
    }
}

impl QueueSnapshot {
    /// JSON text.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }

    /// Decode JSON text.
    pub fn from_json(text: &str) -> Result<Self, Error> {
        let s: Self = serde_json::from_str(text).map_err(|e| Error::Decode(format!("queue snapshot: {e}")))?;
        if s.version != QUEUE_SNAPSHOT_VERSION {
            return Err(Error::Decode(format!(
                "queue snapshot version {} is not {QUEUE_SNAPSHOT_VERSION}",
                s.version
            )));
        }
        Ok(s)
    }
}

/// A change of one entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QueueChange {
    /// The entry after the change.
    pub entry: QueueEntry,
    /// The entry left the queue (`done`, `failed`, or discarded / resubmitted).
    pub removed: bool,
    /// The result of a `done` write (kept in memory only: it may hold a one-time password).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// The result is the original one of an earlier attempt.
    pub replayed: bool,
}

/// The settled answer of a request.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Answer {
    /// The `result` JSON.
    pub result: Value,
    /// The original result of an earlier attempt of the same `request_id`.
    pub replayed: bool,
    /// Idempotency key (writes).
    pub request_id: Option<String>,
    /// Attempts sent.
    pub attempts: u32,
}

/// Where the outcome of a write goes.
pub(crate) type Waiter = oneshot::Sender<Result<Answer, Error>>;

/// What one attempt came back with.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// A complete answer.
    Answer(Box<Reply<Value>>),
    /// Sent, but no answer: the connection ended (`connection_lost`) or the answer was too late
    /// (`timeout`). The write may be committed.
    Lost(&'static str),
    /// Not sent: no session.
    NotSent,
}

/// Work for the caller after a state change, done outside the queue's lock.
#[derive(Debug)]
pub(crate) enum Effect {
    /// Settle a waiting caller.
    Resolve(Waiter, Result<Answer, Error>),
    /// Announce a change.
    Changed(Box<QueueChange>),
}

struct Item {
    /// The call with every parameter; `None` for a restored entry whose parameters were not kept.
    call: Option<Call>,
    /// The call without secrets, as shown and kept.
    call_json: Option<Value>,
    op: String,
    target: String,
    state: EntryState,
    /// Shown in the queue (after the first attempt failed to settle the write).
    visible: bool,
    attempt: u32,
    /// Retries scheduled so far (the `n` of the wait formula).
    retries: u32,
    next_at_ms: Option<i64>,
    reason: Option<String>,
    created_at_ms: i64,
    last_error: Option<ManagerError>,
    in_doubt: Option<InDoubtRef>,
    in_flight: bool,
    stopped: bool,
    waiter: Option<Waiter>,
    order: u64,
}

/// The retry queue's state machine.
pub(crate) struct PendingQueue {
    policy: RetryPolicy,
    items: HashMap<String, Item>,
    order: u64,
}

/// Keys whose values are never kept in a snapshot.
fn is_secret_key(key: &str) -> bool {
    key.contains("password") || key == "token" || key.ends_with("_token")
}

fn has_secret(v: &Value) -> bool {
    match v {
        Value::Object(m) => m
            .iter()
            .any(|(k, v)| (is_secret_key(k) && !v.is_null()) || has_secret(v)),
        Value::Array(a) => a.iter().any(has_secret),
        _ => false,
    }
}

/// The call as JSON, unless its parameters hold a secret.
pub(crate) fn shareable_call(call: &Call) -> Option<Value> {
    let v: Value = serde_json::from_slice(&call.encode().ok()?).ok()?;
    (!has_secret(&v)).then_some(v)
}

/// What the parameters of `call` are about.
fn target_of(call: &Call) -> String {
    let v = serde_json::to_value(&call.op).unwrap_or(Value::Null);
    let params = &v["params"];
    for key in [
        "full_account",
        "fund_code",
        "code",
        "user_id",
        "txn_uid",
        "task_id",
        "username",
        "fund",
    ] {
        match &params[key] {
            Value::String(s) if !s.is_empty() => {
                return s.clone();
            }
            Value::Number(n) => {
                return n.to_string();
            }
            _ => {}
        }
    }
    String::new()
}

impl PendingQueue {
    pub(crate) fn new(policy: RetryPolicy) -> Self {
        Self {
            policy,
            items: HashMap::new(),
            order: 0,
        }
    }

    /// Entries waiting for a retry (`retrying` or `in_doubt`).
    pub(crate) fn queued(&self) -> usize {
        self.items
            .values()
            .filter(|i| i.visible && matches!(i.state, EntryState::Retrying | EntryState::InDoubt))
            .count()
    }

    fn deadline(&self, item: &Item) -> i64 {
        item.created_at_ms
            .saturating_add(i64::try_from(self.policy.max_ms).unwrap_or(i64::MAX))
    }

    fn view(&self, request_id: &str, item: &Item) -> QueueEntry {
        QueueEntry {
            request_id: request_id.to_string(),
            op: item.op.clone(),
            target: item.target.clone(),
            state: item.state,
            attempt: item.attempt,
            next_at_ms: item.next_at_ms,
            reason: item.reason.clone(),
            created_at_ms: item.created_at_ms,
            deadline_ms: self.deadline(item),
            last_error: item.last_error.clone(),
            in_doubt: item.in_doubt.clone(),
            stoppable: item.state == EntryState::Retrying,
            resumable: item.call.is_some() && item.call_json.is_some(),
            call: item.call_json.clone(),
        }
    }

    fn changed(&self, request_id: &str) -> Option<Effect> {
        let item = self.items.get(request_id)?;
        item.visible.then(|| {
            Effect::Changed(Box::new(QueueChange {
                entry: self.view(request_id, item),
                removed: false,
                result: None,
                replayed: false,
            }))
        })
    }

    /// Starts the first attempt of a write: the bytes to send. Fails with
    /// [`Error::QueueFull`] when the queue is full, and refuses a `request_id` already queued.
    pub(crate) fn begin(&mut self, call: Call, waiter: Waiter, now_ms: i64) -> Result<Vec<u8>, Error> {
        let Some(request_id) = call.request_id.clone() else {
            return Err(Error::Config(format!(
                "{} changes state and needs a request_id",
                call.op.name()
            )));
        };
        if self.items.contains_key(&request_id) {
            return Err(Error::Config(format!(
                "request {request_id} is already in the retry queue"
            )));
        }
        if self.queued() >= self.policy.queue {
            return Err(Error::QueueFull {
                limit: self.policy.queue,
            });
        }
        let bytes = call
            .encode()
            .map_err(|e| Error::Protocol(format!("cannot encode {}: {e}", call.op.name())))?;
        self.order += 1;
        let item = Item {
            call_json: shareable_call(&call),
            op: call.op.name().to_string(),
            target: target_of(&call),
            call: Some(call),
            state: EntryState::Retrying,
            visible: false,
            attempt: 1,
            retries: 0,
            next_at_ms: None,
            reason: None,
            created_at_ms: now_ms,
            last_error: None,
            in_doubt: None,
            in_flight: true,
            stopped: false,
            waiter: Some(waiter),
            order: self.order,
        };
        self.items.insert(request_id, item);
        Ok(bytes)
    }

    /// Removes an entry with its final state and settles its caller.
    fn finish(
        &mut self,
        request_id: &str,
        state: EntryState,
        reason: Option<String>,
        outcome: Result<Answer, Error>,
    ) -> Vec<Effect> {
        let Some(mut item) = self.items.remove(request_id) else {
            return Vec::new();
        };
        item.state = state;
        item.in_flight = false;
        item.next_at_ms = None;
        if reason.is_some() {
            item.reason = reason;
        }
        let mut out = Vec::new();
        if item.visible {
            let (result, replayed) = match &outcome {
                Ok(a) => (Some(a.result.clone()), a.replayed),
                Err(_) => (None, false),
            };
            out.push(Effect::Changed(Box::new(QueueChange {
                entry: self.view(request_id, &item),
                removed: true,
                result,
                replayed,
            })));
        }
        if let Some(w) = item.waiter.take() {
            out.push(Effect::Resolve(w, outcome));
        }
        out
    }

    /// Stops retrying an entry for good when its time limit ran out.
    fn time_out(&mut self, request_id: &str) -> Vec<Effect> {
        let Some(item) = self.items.get_mut(request_id) else {
            return Vec::new();
        };
        item.state = EntryState::TimedOut;
        item.next_at_ms = None;
        item.in_flight = false;
        item.stopped = false;
        let waiter = item.waiter.take();
        let last_error = item.last_error.clone().map(Box::new);
        let mut out: Vec<Effect> = self.changed(request_id).into_iter().collect();
        if let Some(w) = waiter {
            out.push(Effect::Resolve(
                w,
                Err(Error::RetryTimedOut {
                    request_id: request_id.to_string(),
                    last_error,
                }),
            ));
        }
        out
    }

    /// The write was not settled: queue (or keep) it for the next attempt.
    #[allow(clippy::too_many_arguments)]
    fn reschedule(
        &mut self,
        request_id: &str,
        in_doubt: bool,
        reason: String,
        error: Option<ManagerError>,
        retry_after_ms: Option<u64>,
        now_ms: i64,
        spread: f64,
    ) -> Vec<Effect> {
        let queued = self.queued();
        let limit = self.policy.queue;
        let Some(item) = self.items.get(request_id) else {
            return Vec::new();
        };
        let state = if in_doubt {
            EntryState::InDoubt
        } else {
            EntryState::Retrying
        };
        if !item.visible && state == EntryState::Retrying && queued >= limit {
            return self.finish(
                request_id,
                EntryState::Failed,
                Some("queue_full".into()),
                Err(Error::QueueFull { limit }),
            );
        }
        if item.stopped && state == EntryState::Retrying {
            return self.finish(
                request_id,
                EntryState::Failed,
                Some("stopped".into()),
                Err(Error::Stopped {
                    request_id: request_id.to_string(),
                }),
            );
        }
        let deadline = self.deadline(item);
        let policy = self.policy.clone();
        let item = self.items.get_mut(request_id).expect("present");
        item.visible = true;
        item.state = state;
        item.stopped = false;
        item.reason = Some(reason);
        item.in_doubt = error.as_ref().and_then(|e| e.in_doubt.clone());
        if error.is_some() {
            item.last_error = error;
        }
        if now_ms >= deadline {
            return self.time_out(request_id);
        }
        item.retries += 1;
        let wait = i64::try_from(policy.delay_ms(item.retries, retry_after_ms, spread)).unwrap_or(i64::MAX);
        item.next_at_ms = Some(now_ms.saturating_add(wait).min(deadline));
        self.changed(request_id).into_iter().collect()
    }

    /// Settles or reschedules an entry after one attempt.
    pub(crate) fn on_outcome(&mut self, request_id: &str, outcome: Outcome, now_ms: i64, spread: f64) -> Vec<Effect> {
        let Some(item) = self.items.get_mut(request_id) else {
            return Vec::new();
        };
        item.in_flight = false;
        match outcome {
            Outcome::Answer(reply) => match (reply.result, reply.error) {
                (_, Some(e)) if error_catalog::is_retriable(e.code) => {
                    let reason = e.reason.clone().unwrap_or_else(|| e.slug.clone());
                    let in_doubt = e.in_doubt.is_some();
                    let after = e.retry_after_ms;
                    self.reschedule(request_id, in_doubt, reason, Some(e), after, now_ms, spread)
                }
                (_, Some(e)) => self.finish(request_id, EntryState::Failed, None, Err(Error::Server(Box::new(e)))),
                (Some(result), None) => {
                    let attempts = item.attempt;
                    let answer = Answer {
                        result,
                        replayed: reply.replayed,
                        request_id: Some(request_id.to_string()),
                        attempts,
                    };
                    self.finish(request_id, EntryState::Done, None, Ok(answer))
                }
                (None, None) => {
                    let e = Error::Protocol("an answer without result or error".into());
                    self.finish(request_id, EntryState::Failed, None, Err(e))
                }
            },
            Outcome::Lost(why) => self.reschedule(request_id, true, why.to_string(), None, None, now_ms, spread),
            Outcome::NotSent => {
                item.attempt = item.attempt.saturating_sub(1);
                let was_visible = item.visible;
                if !was_visible {
                    if self.queued() >= self.policy.queue {
                        let limit = self.policy.queue;
                        return self.finish(
                            request_id,
                            EntryState::Failed,
                            Some("queue_full".into()),
                            Err(Error::QueueFull { limit }),
                        );
                    }
                    let item = self.items.get_mut(request_id).expect("present");
                    item.visible = true;
                    item.state = EntryState::Retrying;
                }
                let item = self.items.get_mut(request_id).expect("present");
                if item.stopped && item.state == EntryState::Retrying {
                    return self.finish(
                        request_id,
                        EntryState::Failed,
                        Some("stopped".into()),
                        Err(Error::Stopped {
                            request_id: request_id.to_string(),
                        }),
                    );
                }
                item.reason = Some("disconnected".into());
                item.next_at_ms = Some(now_ms);
                self.changed(request_id).into_iter().collect()
            }
        }
    }

    /// Entries whose time limit ran out while waiting: `timed_out`.
    pub(crate) fn expire(&mut self, now_ms: i64) -> Vec<Effect> {
        let due: Vec<String> = self
            .items
            .iter()
            .filter(|(_, i)| {
                i.visible
                    && !i.in_flight
                    && matches!(i.state, EntryState::Retrying | EntryState::InDoubt)
                    && now_ms >= self.deadline(i)
            })
            .map(|(k, _)| k.clone())
            .collect();
        due.iter().flat_map(|k| self.time_out(k)).collect()
    }

    /// Entries due for an attempt: marked under way; their bytes to send.
    pub(crate) fn take_due(&mut self, now_ms: i64) -> (Vec<(String, Vec<u8>)>, Vec<Effect>) {
        let mut due: Vec<(u64, String)> = self
            .items
            .iter()
            .filter(|(_, i)| {
                i.visible
                    && !i.in_flight
                    && i.call.is_some()
                    && matches!(i.state, EntryState::Retrying | EntryState::InDoubt)
                    && i.next_at_ms.is_some_and(|t| t <= now_ms)
                    && now_ms < self.deadline(i)
            })
            .map(|(k, i)| (i.order, k.clone()))
            .collect();
        due.sort();
        let mut sends = Vec::new();
        let mut effects = Vec::new();
        for (_, k) in due {
            let item = self.items.get_mut(&k).expect("present");
            let Some(bytes) = item.call.as_ref().and_then(|c| c.encode().ok()) else {
                continue;
            };
            item.in_flight = true;
            item.attempt += 1;
            item.next_at_ms = None;
            effects.extend(self.changed(&k));
            sends.push((k, bytes));
        }
        (sends, effects)
    }

    /// When the queue next needs attention: the earliest time limit, and with a session up
    /// (`online`) the earliest next attempt.
    pub(crate) fn next_wake(&self, online: bool) -> Option<i64> {
        self.items
            .values()
            .filter(|i| i.visible && !i.in_flight && matches!(i.state, EntryState::Retrying | EntryState::InDoubt))
            .map(|i| {
                let next = if online {
                    i.next_at_ms.unwrap_or(i64::MAX)
                } else {
                    i64::MAX
                };
                next.min(self.deadline(i))
            })
            .min()
    }

    /// Sends a waiting entry's next attempt at once (kunlun-system reported progress on it).
    pub(crate) fn hurry(&mut self, request_id: &str, now_ms: i64) -> bool {
        match self.items.get_mut(request_id) {
            Some(i) if i.visible && !i.in_flight && matches!(i.state, EntryState::Retrying | EntryState::InDoubt) => {
                i.next_at_ms = Some(now_ms);
                true
            }
            _ => false,
        }
    }

    /// Stops retrying a `retrying` entry. An attempt under way still settles it if it succeeds.
    pub(crate) fn stop(&mut self, request_id: &str) -> Result<Vec<Effect>, Error> {
        let unknown = || Error::UnknownEntry {
            request_id: request_id.to_string(),
        };
        let item = self
            .items
            .get_mut(request_id)
            .filter(|i| i.visible)
            .ok_or_else(unknown)?;
        match item.state {
            EntryState::InDoubt => Err(Error::NotStoppable {
                request_id: request_id.to_string(),
            }),
            EntryState::Retrying if item.in_flight => {
                item.stopped = true;
                Ok(Vec::new())
            }
            EntryState::Retrying => Ok(self.finish(
                request_id,
                EntryState::Failed,
                Some("stopped".into()),
                Err(Error::Stopped {
                    request_id: request_id.to_string(),
                }),
            )),
            _ => Err(unknown()),
        }
    }

    /// Removes a `timed_out` entry.
    pub(crate) fn discard(&mut self, request_id: &str) -> Result<Vec<Effect>, Error> {
        match self.items.get(request_id) {
            Some(i) if i.visible && i.state == EntryState::TimedOut => {
                Ok(self.finish(request_id, EntryState::TimedOut, None, Err(Error::Closed)))
            }
            _ => Err(Error::UnknownEntry {
                request_id: request_id.to_string(),
            }),
        }
    }

    /// Removes a `timed_out` entry to resubmit its call (with a new id, by the caller).
    pub(crate) fn take_for_resubmit(&mut self, request_id: &str) -> Result<(Call, Vec<Effect>), Error> {
        let call = match self.items.get(request_id) {
            Some(i) if i.visible && i.state == EntryState::TimedOut => i.call.clone(),
            _ => {
                return Err(Error::UnknownEntry {
                    request_id: request_id.to_string(),
                });
            }
        };
        let Some(call) = call else {
            return Err(Error::NotResumable {
                request_id: request_id.to_string(),
            });
        };
        let effects = self.finish(request_id, EntryState::TimedOut, None, Err(Error::Closed));
        Ok((call, effects))
    }

    /// Puts back the entries of a snapshot: `retrying` and `in_doubt` entries younger than the
    /// time limit with their call resume (due at once), every other entry is only shown as
    /// `timed_out`. Entries already queued, and settled ones, are skipped.
    pub(crate) fn restore(&mut self, snapshot: &QueueSnapshot, now_ms: i64) -> Vec<Effect> {
        let mut out = Vec::new();
        for e in &snapshot.entries {
            if self.items.contains_key(&e.request_id) || matches!(e.state, EntryState::Done | EntryState::Failed) {
                continue;
            }
            let call = e
                .call
                .as_ref()
                .and_then(|v| serde_json::to_vec(v).ok())
                .and_then(|b| Call::decode(&b).ok())
                .map(|mut c| {
                    c.request_id = Some(e.request_id.clone());
                    c
                });
            let call_json = call.as_ref().and_then(shareable_call);
            self.order += 1;
            let mut item = Item {
                call,
                call_json,
                op: e.op.clone(),
                target: e.target.clone(),
                state: EntryState::TimedOut,
                visible: true,
                attempt: e.attempt,
                retries: e.attempt,
                next_at_ms: None,
                reason: e.reason.clone(),
                created_at_ms: e.created_at_ms,
                last_error: e.last_error.clone(),
                in_doubt: e.in_doubt.clone(),
                in_flight: false,
                stopped: false,
                waiter: None,
                order: self.order,
            };
            let deadline = self.deadline(&item);
            if matches!(e.state, EntryState::Retrying | EntryState::InDoubt) && item.call.is_some() && now_ms < deadline
            {
                item.state = e.state;
                item.next_at_ms = Some(e.next_at_ms.unwrap_or(now_ms).max(now_ms).min(deadline));
            }
            self.items.insert(e.request_id.clone(), item);
            out.extend(self.changed(&e.request_id));
        }
        out
    }

    /// The shown entries, in submission order.
    pub(crate) fn snapshot(&self, now_ms: i64) -> QueueSnapshot {
        let mut items: Vec<(&String, &Item)> = self.items.iter().filter(|(_, i)| i.visible).collect();
        items.sort_by_key(|(_, i)| (i.created_at_ms, i.order));
        QueueSnapshot {
            version: QUEUE_SNAPSHOT_VERSION,
            saved_at_ms: now_ms,
            entries: items.into_iter().map(|(k, i)| self.view(k, i)).collect(),
        }
    }

    /// Settles every waiting caller with [`Error::Closed`]; the entries stay.
    pub(crate) fn close(&mut self) -> Vec<Effect> {
        self.items
            .values_mut()
            .filter_map(|i| i.waiter.take())
            .map(|w| Effect::Resolve(w, Err(Error::Closed)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::manager::ops::{AccountCreate, AccountUpdate, Op, UserResetPassword};
    use kunlun_common::manager::{ManagerErrorCode, Secret, StoreUnavailableReason};
    use serde_json::json;
    use tokio::sync::oneshot::Receiver;

    const T0: i64 = 1_762_300_000_000;

    fn create(rid: &str) -> Call {
        Call::write(
            rid,
            Op::AccountCreate(AccountCreate {
                fund_code: "B001".into(),
                name: "Client".into(),
                markets: vec![],
                password: None,
            }),
        )
    }

    fn queue(limit: usize) -> PendingQueue {
        PendingQueue::new(RetryPolicy {
            queue: limit,
            ..RetryPolicy::default()
        })
    }

    fn begin(q: &mut PendingQueue, call: Call, now: i64) -> (Vec<u8>, Receiver<Result<Answer, Error>>) {
        let (tx, rx) = oneshot::channel();
        (q.begin(call, tx, now).unwrap(), rx)
    }

    fn unavailable(reason: StoreUnavailableReason, after: u64) -> Outcome {
        answer(Reply::err(ManagerError::store_unavailable(reason, after, T0)))
    }

    fn answer(r: Reply<Value>) -> Outcome {
        Outcome::Answer(Box::new(r))
    }

    fn ok(v: Value) -> Outcome {
        answer(Reply::ok(v))
    }

    /// Changes of the effects, as (request_id, state, removed).
    fn changes(effects: &[Effect]) -> Vec<(String, EntryState, bool)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Changed(c) => Some((c.entry.request_id.clone(), c.entry.state, c.removed)),
                Effect::Resolve(..) => None,
            })
            .collect()
    }

    fn resolve(effects: Vec<Effect>) {
        for e in effects {
            if let Effect::Resolve(w, r) = e {
                let _ = w.send(r);
            }
        }
    }

    fn entry<'a>(s: &'a QueueSnapshot, rid: &str) -> &'a QueueEntry {
        s.entries.iter().find(|e| e.request_id == rid).unwrap()
    }

    #[test]
    fn a_first_success_never_shows_in_the_queue() {
        let mut q = queue(20);
        let (bytes, mut rx) = begin(&mut q, create("r-1"), T0);
        assert_eq!(Call::decode(&bytes).unwrap(), create("r-1"));
        assert!(
            q.snapshot(T0).entries.is_empty(),
            "the first attempt is not a queue entry"
        );
        let effects = q.on_outcome("r-1", ok(json!({"account": {}})), T0 + 5, 0.0);
        assert!(changes(&effects).is_empty());
        resolve(effects);
        let a = rx.try_recv().unwrap().unwrap();
        assert_eq!(
            (a.attempts, a.replayed, a.request_id.as_deref()),
            (1, false, Some("r-1"))
        );
        assert_eq!(q.queued(), 0);
    }

    #[test]
    fn retries_keep_the_request_id_and_parameters_on_the_schedule() {
        let mut q = queue(20);
        let (first, mut rx) = begin(&mut q, create("r-1"), T0);
        let fx = q.on_outcome(
            "r-1",
            unavailable(StoreUnavailableReason::DataUnavailable, 1_000),
            T0,
            0.0,
        );
        assert_eq!(changes(&fx), vec![("r-1".into(), EntryState::Retrying, false)]);
        let mut now = T0;
        let mut waits = Vec::new();
        for n in 1..=6 {
            let e = entry(&q.snapshot(now), "r-1").clone();
            let reason = if n == 1 { "data_unavailable" } else { "data_starting" };
            assert_eq!(
                (e.state, e.attempt, e.reason.as_deref(), e.stoppable),
                (EntryState::Retrying, n, Some(reason), true)
            );
            let next = e.next_at_ms.unwrap();
            waits.push(next - now);
            assert!(q.take_due(next - 1).0.is_empty(), "nothing before its time");
            let (sends, _) = q.take_due(next);
            assert_eq!(
                sends,
                vec![("r-1".to_string(), first.clone())],
                "the same request_id and parameters"
            );
            assert!(q.take_due(next).0.is_empty(), "one attempt at a time");
            now = next;
            q.on_outcome("r-1", unavailable(StoreUnavailableReason::DataStarting, 500), now, 0.0);
        }
        assert_eq!(waits, [1_000, 2_000, 4_000, 8_000, 15_000, 15_000]);
        assert_eq!(entry(&q.snapshot(now), "r-1").reason.as_deref(), Some("data_starting"));
        // The seventh attempt succeeds with the original result.
        let (sends, _) = q.take_due(now + 15_000);
        assert_eq!(sends.len(), 1);
        let fx = q.on_outcome("r-1", answer(Reply::replayed(json!({"n": 1}))), now + 15_010, 0.0);
        assert_eq!(changes(&fx), vec![("r-1".into(), EntryState::Done, true)]);
        let done = fx
            .iter()
            .find_map(|e| {
                if let Effect::Changed(c) = e {
                    Some((**c).clone())
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!((done.result, done.replayed), (Some(json!({"n": 1})), true));
        resolve(fx);
        let a = rx.try_recv().unwrap().unwrap();
        assert_eq!((a.attempts, a.replayed), (8, true));
        assert!(q.snapshot(now).entries.is_empty());
    }

    #[test]
    fn jitter_and_the_retry_after_floor_set_the_wait() {
        let mut q = queue(20);
        let (_b, _rx) = begin(&mut q, create("r-1"), T0);
        q.on_outcome("r-1", unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 1.0);
        assert_eq!(entry(&q.snapshot(T0), "r-1").next_at_ms, Some(T0 + 1_200), "+20 %");
        q.take_due(T0 + 1_200);
        q.on_outcome(
            "r-1",
            unavailable(StoreUnavailableReason::DataUnavailable, 0),
            T0 + 1_200,
            -1.0,
        );
        assert_eq!(
            entry(&q.snapshot(T0), "r-1").next_at_ms,
            Some(T0 + 1_200 + 1_600),
            "-20 % of 2 s"
        );
        q.take_due(T0 + 2_800);
        // kunlun-system asks for 10 s (a degraded store): the floor wins over 4 s.
        q.on_outcome(
            "r-1",
            unavailable(StoreUnavailableReason::Degraded, 10_000),
            T0 + 2_800,
            0.0,
        );
        assert_eq!(entry(&q.snapshot(T0), "r-1").next_at_ms, Some(T0 + 12_800));
    }

    #[test]
    fn the_time_limit_ends_retrying_and_keeps_the_entry() {
        let mut q = PendingQueue::new(RetryPolicy {
            max_ms: 10_000,
            ..RetryPolicy::default()
        });
        let (_b, mut rx) = begin(&mut q, create("r-1"), T0);
        q.on_outcome(
            "r-1",
            unavailable(StoreUnavailableReason::DataUnavailable, 1_000),
            T0,
            0.0,
        );
        let mut now = T0;
        // 1 + 2 + 4 s, then the next wait (8 s) is cut at the limit.
        for _ in 0..3 {
            now = entry(&q.snapshot(now), "r-1").next_at_ms.unwrap();
            q.take_due(now);
            q.on_outcome(
                "r-1",
                unavailable(StoreUnavailableReason::DataUnavailable, 1_000),
                now,
                0.0,
            );
        }
        assert_eq!(now, T0 + 7_000);
        let e = entry(&q.snapshot(now), "r-1").clone();
        assert_eq!((e.next_at_ms, e.deadline_ms), (Some(T0 + 10_000), T0 + 10_000));
        assert_eq!(q.next_wake(true), Some(T0 + 10_000));
        assert_eq!(
            q.next_wake(false),
            Some(T0 + 10_000),
            "the time limit counts without a session too"
        );
        assert!(q.take_due(T0 + 10_000).0.is_empty(), "no attempt at the limit");
        let fx = q.expire(T0 + 10_000);
        assert_eq!(changes(&fx), vec![("r-1".into(), EntryState::TimedOut, false)]);
        resolve(fx);
        match rx.try_recv().unwrap() {
            Err(Error::RetryTimedOut { request_id, last_error }) => {
                assert_eq!((request_id.as_str(), last_error.map(|e| e.code)), ("r-1", Some(6100)))
            }
            other => panic!("{other:?}"),
        }
        let e = entry(&q.snapshot(T0 + 10_000), "r-1").clone();
        assert_eq!(
            (e.state, e.stoppable, e.resumable, e.next_at_ms),
            (EntryState::TimedOut, false, true, None)
        );
        assert_eq!(q.queued(), 0, "a timed-out entry does not count against the limit");
        assert_eq!(q.next_wake(true), None);
        // An attempt whose answer comes back after the limit times out too.
        let (_b, _rx) = begin(&mut q, create("r-2"), T0);
        let fx = q.on_outcome(
            "r-2",
            unavailable(StoreUnavailableReason::DataUnavailable, 0),
            T0 + 10_000,
            0.0,
        );
        assert_eq!(changes(&fx), vec![("r-2".into(), EntryState::TimedOut, false)]);
    }

    #[test]
    fn the_queue_limit_refuses_new_writes_but_keeps_writes_that_may_be_committed() {
        let mut q = queue(2);
        for rid in ["a", "b"] {
            let (_b, _rx) = begin(&mut q, create(rid), T0);
            q.on_outcome(rid, unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 0.0);
        }
        assert_eq!(q.queued(), 2);
        let (tx, _rx) = oneshot::channel();
        assert!(
            matches!(q.begin(create("c"), tx, T0), Err(Error::QueueFull { limit: 2 })),
            "a new write is not even sent"
        );
        // Writes already under way when the queue filled: one not applied fails, one lost is kept.
        let mut q = queue(1);
        let (_b, _ra) = begin(&mut q, create("x"), T0);
        let (_b, mut ry) = begin(&mut q, create("y"), T0);
        let (_b, _rz) = begin(&mut q, create("z"), T0);
        q.on_outcome("x", unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 0.0);
        let fx = q.on_outcome("y", unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 0.0);
        assert!(changes(&fx).is_empty(), "never shown");
        resolve(fx);
        assert!(matches!(ry.try_recv().unwrap(), Err(Error::QueueFull { limit: 1 })));
        let fx = q.on_outcome("z", Outcome::Lost("connection_lost"), T0, 0.0);
        assert_eq!(changes(&fx), vec![("z".into(), EntryState::InDoubt, false)]);
        assert_eq!(q.queued(), 2);
        // Over the limit nothing new gets in until the queue drains.
        let (tx, _rx) = oneshot::channel();
        assert!(matches!(q.begin(create("w"), tx, T0), Err(Error::QueueFull { .. })));
        let (tx, _rx) = oneshot::channel();
        assert!(
            matches!(q.begin(create("x"), tx, T0), Err(Error::Config(_))),
            "a request_id already queued"
        );
    }

    #[test]
    fn a_write_in_doubt_cannot_be_stopped_and_settles_with_the_original_result() {
        let mut q = queue(20);
        let (_b, mut rx) = begin(&mut q, create("r-1"), T0);
        let e = ManagerError::store_unavailable(StoreUnavailableReason::InDoubt, 1_000, T0)
            .with_request_id("r-1")
            .with_in_doubt(InDoubtRef {
                txn_uid: None,
                write_set_uid: "01JDWS".into(),
            });
        q.on_outcome("r-1", answer(Reply::err(e)), T0, 0.0);
        let s = entry(&q.snapshot(T0), "r-1").clone();
        assert_eq!(
            (s.state, s.stoppable, s.reason.as_deref()),
            (EntryState::InDoubt, false, Some("in_doubt"))
        );
        assert_eq!(s.in_doubt.unwrap().write_set_uid, "01JDWS");
        assert!(matches!(q.stop("r-1"), Err(Error::NotStoppable { .. })));
        q.take_due(T0 + 1_000);
        let fx = q.on_outcome(
            "r-1",
            answer(Reply::replayed(json!({"account": {"full_account": "B0010000001"}}))),
            T0 + 1_000,
            0.0,
        );
        assert_eq!(changes(&fx), vec![("r-1".into(), EntryState::Done, true)]);
        resolve(fx);
        assert!(rx.try_recv().unwrap().unwrap().replayed);
        // A lost answer is in doubt too; a later "not applied" answer makes it stoppable again.
        let (_b, _rx) = begin(&mut q, create("r-2"), T0);
        q.on_outcome("r-2", Outcome::Lost("timeout"), T0, 0.0);
        assert_eq!(entry(&q.snapshot(T0), "r-2").state, EntryState::InDoubt);
        q.take_due(T0 + 1_000);
        q.on_outcome(
            "r-2",
            unavailable(StoreUnavailableReason::DataUnavailable, 0),
            T0 + 1_000,
            0.0,
        );
        let s = entry(&q.snapshot(T0), "r-2").clone();
        assert_eq!((s.state, s.stoppable, s.in_doubt), (EntryState::Retrying, true, None));
    }

    #[test]
    fn stopping_a_retrying_write() {
        let mut q = queue(20);
        let (_b, mut rx) = begin(&mut q, create("r-1"), T0);
        q.on_outcome("r-1", unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 0.0);
        let fx = q.stop("r-1").unwrap();
        assert_eq!(changes(&fx), vec![("r-1".into(), EntryState::Failed, true)]);
        resolve(fx);
        assert!(matches!(rx.try_recv().unwrap(), Err(Error::Stopped { .. })));
        assert!(matches!(q.stop("r-1"), Err(Error::UnknownEntry { .. })));
        // Stopped while an attempt is under way: that attempt still settles it.
        let (_b, mut rx) = begin(&mut q, create("r-2"), T0);
        q.on_outcome("r-2", unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 0.0);
        q.take_due(T0 + 1_000);
        assert!(q.stop("r-2").unwrap().is_empty());
        let fx = q.on_outcome("r-2", ok(json!({})), T0 + 1_100, 0.0);
        assert_eq!(changes(&fx), vec![("r-2".into(), EntryState::Done, true)]);
        resolve(fx);
        assert!(rx.try_recv().unwrap().is_ok());
        let (_b, mut rx) = begin(&mut q, create("r-3"), T0);
        q.on_outcome("r-3", unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 0.0);
        q.take_due(T0 + 1_000);
        q.stop("r-3").unwrap();
        resolve(q.on_outcome(
            "r-3",
            unavailable(StoreUnavailableReason::DataUnavailable, 0),
            T0 + 1_100,
            0.0,
        ));
        assert!(matches!(rx.try_recv().unwrap(), Err(Error::Stopped { .. })));
    }

    #[test]
    fn codes_that_are_not_retriable_fail_at_once() {
        let mut q = queue(20);
        let (_b, mut rx) = begin(&mut q, create("r-1"), T0);
        let e = ManagerError::new(ManagerErrorCode::InsufficientBankBalance, "short");
        let fx = q.on_outcome("r-1", answer(Reply::err(e)), T0, 0.0);
        assert!(changes(&fx).is_empty(), "never queued");
        resolve(fx);
        match rx.try_recv().unwrap() {
            Err(Error::Server(e)) => assert_eq!(e.code, 5100),
            other => panic!("{other:?}"),
        }
        // A queued write that then gets a final error leaves the queue as failed.
        let (_b, mut rx) = begin(&mut q, create("r-2"), T0);
        q.on_outcome("r-2", unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 0.0);
        q.take_due(T0 + 1_000);
        let fx = q.on_outcome(
            "r-2",
            answer(Reply::err(ManagerError::new(ManagerErrorCode::StaleVersion, "v"))),
            T0 + 1_000,
            0.0,
        );
        assert_eq!(changes(&fx), vec![("r-2".into(), EntryState::Failed, true)]);
        resolve(fx);
        assert_eq!(rx.try_recv().unwrap().unwrap_err().code(), Some(4103));
        assert_eq!(q.queued(), 0);
    }

    #[test]
    fn a_write_not_sent_waits_for_the_session_without_counting_an_attempt() {
        let mut q = queue(20);
        let (_b, _rx) = begin(&mut q, create("r-1"), T0);
        let fx = q.on_outcome("r-1", Outcome::NotSent, T0, 0.0);
        assert_eq!(changes(&fx), vec![("r-1".into(), EntryState::Retrying, false)]);
        let e = entry(&q.snapshot(T0), "r-1").clone();
        assert_eq!(
            (e.attempt, e.next_at_ms, e.reason.as_deref()),
            (0, Some(T0), Some("disconnected"))
        );
        let (sends, _) = q.take_due(T0 + 50);
        assert_eq!(sends.len(), 1, "due as soon as a session is up");
        assert_eq!(entry(&q.snapshot(T0), "r-1").attempt, 1);
        assert!(!q.hurry("r-1", T0), "under way");
        q.on_outcome(
            "r-1",
            unavailable(StoreUnavailableReason::DataUnavailable, 0),
            T0 + 60,
            0.0,
        );
        assert!(q.hurry("r-1", T0 + 70));
        assert_eq!(entry(&q.snapshot(T0), "r-1").next_at_ms, Some(T0 + 70));
    }

    #[test]
    fn snapshots_keep_no_secrets_and_restore_young_entries() {
        let mut q = queue(20);
        let (_b, _r1) = begin(&mut q, create("young"), T0);
        q.on_outcome(
            "young",
            unavailable(StoreUnavailableReason::DataUnavailable, 0),
            T0,
            0.0,
        );
        let reset = Call::write(
            "pw",
            Op::UserResetPassword(UserResetPassword {
                user_id: 7,
                password: Some(Secret::new("a-secret-password")),
            }),
        );
        let (_b, _r2) = begin(&mut q, reset, T0 + 10);
        q.on_outcome("pw", Outcome::Lost("connection_lost"), T0 + 10, 0.0);
        let update = Call::write(
            "old",
            Op::AccountUpdate(AccountUpdate {
                full_account: "B0010000001".parse().unwrap(),
                version: 3,
                name: None,
                markets: None,
                status: None,
            }),
        );
        let (_b, _r3) = begin(&mut q, update, T0 + 20);
        q.on_outcome(
            "old",
            unavailable(StoreUnavailableReason::DataUnavailable, 0),
            T0 + 20,
            0.0,
        );
        let snap = q.snapshot(T0 + 30);
        let text = snap.to_json();
        assert!(!text.contains("a-secret-password"), "{text}");
        assert_eq!(
            snap.entries.iter().map(|e| e.request_id.as_str()).collect::<Vec<_>>(),
            ["young", "pw", "old"]
        );
        let pw = entry(&snap, "pw");
        assert_eq!(
            (pw.op.as_str(), pw.target.as_str(), pw.resumable, pw.call.is_none()),
            ("user.reset_password", "7", false, true)
        );
        assert_eq!(entry(&snap, "old").target, "B0010000001");
        let remove = Call::write(
            "task",
            Op::TaskRemove(kunlun_common::manager::ops::TaskRemove {
                task_id: 12,
                rev: 3,
                accounts: vec![],
                reason: None,
            }),
        );
        assert_eq!(target_of(&remove), "12", "a task write names its task");
        assert_eq!(entry(&snap, "young").call.as_ref().unwrap()["request_id"], "young");

        // The app restarts 9 minutes later; "old" was submitted earlier than the snapshot says.
        let mut back = QueueSnapshot::from_json(&text).unwrap();
        back.entries
            .iter_mut()
            .find(|e| e.request_id == "old")
            .unwrap()
            .created_at_ms = T0 - 120_000;
        let now = T0 + 540_000;
        let mut q = queue(20);
        let fx = q.restore(&back, now);
        assert_eq!(
            changes(&fx),
            vec![
                ("young".into(), EntryState::Retrying, false),
                ("pw".into(), EntryState::TimedOut, false),
                ("old".into(), EntryState::TimedOut, false)
            ]
        );
        let s = q.snapshot(now);
        assert_eq!(
            entry(&s, "young").next_at_ms,
            Some(now),
            "a young entry resumes at once"
        );
        let (sends, _) = q.take_due(now);
        assert_eq!(sends.len(), 1);
        assert_eq!(Call::decode(&sends[0].1).unwrap(), create("young"));
        assert!(q.restore(&back, now).is_empty(), "entries already queued are skipped");
        // Only shown: discard, or resubmit when the call was kept.
        assert!(matches!(q.take_for_resubmit("pw"), Err(Error::NotResumable { .. })));
        assert_eq!(
            changes(&q.discard("pw").unwrap()),
            vec![("pw".into(), EntryState::TimedOut, true)]
        );
        let (call, fx) = q.take_for_resubmit("old").unwrap();
        assert_eq!(
            (call.op.name(), changes(&fx)),
            ("account.update", vec![("old".into(), EntryState::TimedOut, true)])
        );
        assert!(
            matches!(q.discard("young"), Err(Error::UnknownEntry { .. })),
            "only timed-out entries are discarded"
        );
        assert!(QueueSnapshot::from_json("{\"version\":9,\"saved_at_ms\":0,\"entries\":[]}").is_err());
    }

    #[test]
    fn closing_settles_waiting_callers_and_keeps_the_entries() {
        let mut q = queue(20);
        let (_b, mut rx) = begin(&mut q, create("r-1"), T0);
        q.on_outcome("r-1", unavailable(StoreUnavailableReason::DataUnavailable, 0), T0, 0.0);
        resolve(q.close());
        assert!(matches!(rx.try_recv().unwrap(), Err(Error::Closed)));
        assert_eq!(q.snapshot(T0).entries.len(), 1);
    }
}
