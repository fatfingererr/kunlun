//! What the launcher reports about its children: the view of every child for `/admin/launcher`
//! and `store.status`, the counters of `/metrics`, and a signal about kunlun-data for the store.
//!
//! The store watches [`DataSignal`]: when the launcher sees kunlun-data exit, the store treats
//! kunlun-data as unavailable at once instead of waiting for the K28 link to notice, and its
//! `store.mode` event carries the restarts in the window and whether the launcher gave up.

use std::sync::{Arc, Mutex, MutexGuard};

use kunlun_common::manager::model::{ChildState, LauncherChildView};
use tokio::sync::watch;

use crate::config::{ChildKind, LauncherConfig, RestartMode};

/// kunlun-data as the launcher sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataSignal {
    /// The launcher starts kunlun-data.
    pub managed: bool,
    /// The process is running (started, or ready).
    pub running: bool,
    /// Exits seen so far.
    pub exits: u64,
    /// The last exit status (`101`, `signal:9`).
    pub last_exit: Option<String>,
    /// Failures inside the restart window.
    pub restarts: u32,
    /// The launcher gave up restarting it.
    pub gave_up: bool,
}

#[derive(Debug, Clone)]
struct Entry {
    kind: ChildKind,
    view: LauncherChildView,
    restarts_total: u64,
}

struct Inner {
    enabled: bool,
    children: Mutex<Vec<Entry>>,
    data: watch::Sender<DataSignal>,
}

/// Shared status of the launcher's children (cheap to clone).
#[derive(Clone)]
pub struct LauncherStatus {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for LauncherStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LauncherStatus")
            .field("enabled", &self.inner.enabled)
            .finish_non_exhaustive()
    }
}

impl LauncherStatus {
    /// Every configured child, `disabled` when the launcher or the child is off.
    pub fn new(cfg: &LauncherConfig) -> Self {
        let children = cfg
            .specs()
            .into_iter()
            .map(|s| {
                let on = cfg.enabled && s.enabled;
                Entry {
                    kind: s.kind,
                    view: LauncherChildView {
                        name: s.kind.name().to_string(),
                        state: if on { ChildState::Starting } else { ChildState::Disabled },
                        pid: None,
                        restarts: 0,
                        restart_burst: if s.restart.mode == RestartMode::OnFailure {
                            s.restart.burst
                        } else {
                            0
                        },
                        last_exit_code: None,
                        last_exit_us: None,
                        next_restart_us: None,
                    },
                    restarts_total: 0,
                }
            })
            .collect();
        let data_on = cfg.enabled && cfg.data.enabled;
        let (data, _) = watch::channel(DataSignal {
            managed: data_on,
            ..DataSignal::default()
        });
        Self {
            inner: Arc::new(Inner {
                enabled: cfg.enabled,
                children: Mutex::new(children),
                data,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.inner.children.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Whether the launcher runs.
    pub fn enabled(&self) -> bool {
        self.inner.enabled
    }

    /// Every child, in start order.
    pub fn views(&self) -> Vec<LauncherChildView> {
        self.lock().iter().map(|e| e.view.clone()).collect()
    }

    /// One child.
    pub fn view(&self, kind: ChildKind) -> Option<LauncherChildView> {
        self.lock().iter().find(|e| e.kind == kind).map(|e| e.view.clone())
    }

    /// Restarts made so far, by child (`system_launcher_restarts_total`).
    pub fn restarts_total(&self) -> Vec<(&'static str, u64)> {
        self.lock().iter().map(|e| (e.kind.name(), e.restarts_total)).collect()
    }

    /// Changes of kunlun-data.
    pub fn watch_data(&self) -> watch::Receiver<DataSignal> {
        self.inner.data.subscribe()
    }

    /// The current kunlun-data signal.
    pub fn data(&self) -> DataSignal {
        self.inner.data.borrow().clone()
    }

    /// Changes the view of `kind`; `restarted` counts one more restart.
    pub fn update(&self, kind: ChildKind, restarted: bool, f: impl FnOnce(&mut LauncherChildView)) {
        let view = {
            let mut g = self.lock();
            let Some(e) = g.iter_mut().find(|e| e.kind == kind) else {
                return;
            };
            f(&mut e.view);
            if restarted {
                e.restarts_total += 1;
            }
            e.view.clone()
        };
        if kind == ChildKind::Data {
            let exited = matches!(
                view.state,
                ChildState::Exited | ChildState::Restarting | ChildState::GaveUp
            );
            self.inner.data.send_if_modified(|s| {
                let mut next = s.clone();
                next.running = matches!(view.state, ChildState::Starting | ChildState::Running);
                next.restarts = view.restarts;
                next.gave_up = view.state == ChildState::GaveUp;
                if exited && s.running {
                    next.exits += 1;
                    next.last_exit = Some(
                        view.last_exit_code
                            .map_or_else(|| "signal or unknown".to_string(), |c| c.to_string()),
                    );
                }
                let changed = next != *s;
                *s = next;
                changed
            });
        }
    }

    /// The process of `kind` was started: running, with its pid.
    pub fn started(&self, kind: ChildKind, pid: Option<u32>, restarted: bool) {
        self.update(kind, restarted, |v| {
            v.state = ChildState::Starting;
            v.pid = pid;
            v.next_restart_us = None;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_signal_counts_exits_and_follows_restarts() {
        let st = LauncherStatus::new(&LauncherConfig::default());
        assert_eq!(st.views().len(), 5);
        assert!(st.data().managed && !st.data().running);
        let mut rx = st.watch_data();
        st.started(ChildKind::Data, Some(7), false);
        assert!(st.data().running && rx.has_changed().unwrap());
        rx.borrow_and_update();
        st.update(ChildKind::Data, false, |v| {
            v.state = ChildState::Restarting;
            v.last_exit_code = Some(101);
            v.restarts = 1;
        });
        let d = st.data();
        assert_eq!(
            (d.running, d.exits, d.last_exit.as_deref(), d.restarts),
            (false, 1, Some("101"), 1)
        );
        st.started(ChildKind::Data, Some(8), true);
        assert_eq!(st.restarts_total()[0], ("data", 1));
        st.update(ChildKind::Data, false, |v| v.state = ChildState::GaveUp);
        assert!(st.data().gave_up && st.data().exits == 2);
        // Other children never touch the signal.
        let before = st.data();
        st.update(ChildKind::Reply, false, |v| v.state = ChildState::Exited);
        assert_eq!(st.data(), before);
        let off = LauncherStatus::new(&LauncherConfig {
            enabled: false,
            ..LauncherConfig::default()
        });
        assert!(!off.data().managed && off.views().iter().all(|v| v.state == ChildState::Disabled));
    }
}
