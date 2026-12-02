//! What a start of the App does about an update: before the window opens ([`at_start`]), and once
//! it drew its first frame ([`confirm`]).
//!
//! | `state.json` at start | Running version | Then |
//! |---|---|---|
//! | `applying-waiting`, `applying` | any | an apply step that stopped half-way, when no apply step holds `apply.lock` and no other App holds `app.lock`: its journal is undone ([`super::apply::recover`]) and the state says `rolled_back`, handled as below. When the undo put back the running executable itself (this process is the new version, the files are the previous one), the restored executable is started with `--update-failed <reason>` and this process ends without a window |
//! | `applied` | the new one | confirmed after the first frame: `confirmed`, a notice and a log line `updated from X to Y`, the journal removed, and `staging-<to>/` and `helper-<to>/` removed in the background (the apply step may still be ending; what cannot be removed is left for a later start). `backup-<from>/` stays until the next update |
//! | `confirmed` | the new one | what the update left (`staging-<to>/`, `helper-<to>/`, the journal) removed; what is still in use stays for a later start |
//! | `rolled_back` | any | the state, `staging-<to>/`, `helper-<to>/` and the journal are removed; when the running version is the previous one, a notice says the update failed, with the reason |
//! | none, with `--update-failed <reason>` | | the notice, with the reason and without the version |
//! | `staged` | | left to the updater ([`super::Updater`]): the window offers to install the staged version |
//!
//! Without an update in progress (no state, `confirmed`, `rolled_back`), every `helper-*` directory
//! is removed as well.
//! `--updated-from <from>` names the version the new one replaced; the confirmation itself goes by
//! `state.json`, so a new version started by hand after an apply step that died also confirms.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::thread::JoinHandle;
use std::time::Duration;

use kunlun_common::client_update::AppVersion;

use super::apply::{recover, Recovery, Timing, ARG_UPDATE_FAILED, REASON_INTERRUPTED};
use super::launch::Launcher;
use super::layout::InstallLayout;
use super::state::{self, Phase, UpdateRecord};

/// Tries of the background removal of an update's leftovers.
const CLEANUP_TRIES: u32 = 15;
/// Pause between two tries.
const CLEANUP_PAUSE: Duration = Duration::from_secs(1);

/// An update that was rolled back, for the notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolledBack {
    /// The version restored
    pub from: String,
    /// The version that failed; `?` when unknown
    pub to: String,
    /// Why ([`super::apply`]'s reasons)
    pub reason: String,
}

/// What [`at_start`] found for the window.
#[derive(Debug, Clone, Default)]
pub struct StartReport {
    /// The installation directory, when known
    pub layout: Option<InstallLayout>,
    /// The record to confirm once the first frame is drawn
    pub confirm: Option<UpdateRecord>,
    /// The update that was rolled back
    pub rolled_back: Option<RolledBack>,
}

/// What the start does next.
#[derive(Debug)]
pub enum StartAction {
    /// Open the window
    Continue(StartReport),
    /// The restored executable was started; this process ends
    Relaunched,
}

/// Handles the update state at the start of the App running `exe` from `dir`, version `current`;
/// `update_failed` is the reason given with `--update-failed`. See the module documentation.
pub fn at_start(
    dir: Option<&Path>,
    exe: Option<&Path>,
    current: AppVersion,
    update_failed: Option<&str>,
    launcher: &dyn Launcher,
) -> StartAction {
    let mut report = StartReport::default();
    let mut had_state = false;
    if let Some(dir) = dir {
        let layout = InstallLayout::new(dir);
        if let Some(action) = recover_interrupted(&layout, exe, launcher) {
            return action;
        }
        had_state = take_state(&layout, current, &mut report);
        report.layout = Some(layout);
    }
    if !had_state {
        if let Some(reason) = update_failed {
            tracing::warn!("gui.update: rolled_back reason={reason} note=\"given on the command line\"");
            report.rolled_back = Some(RolledBack {
                from: current.to_string(),
                to: "?".into(),
                reason: reason.to_string(),
            });
        }
    }
    StartAction::Continue(report)
}

/// Undoes an interrupted apply step; `Some` when this process is to end.
fn recover_interrupted(layout: &InstallLayout, exe: Option<&Path>, launcher: &dyn Launcher) -> Option<StartAction> {
    match recover(layout, Timing::default().rename_budget) {
        Recovery::Nothing => None,
        Recovery::Running => {
            tracing::info!("gui.update: apply.running note=\"an apply step holds apply.lock; nothing undone\"");
            None
        }
        Recovery::InUse => {
            tracing::info!("gui.update: recover.skipped note=\"another App runs from this folder\"");
            None
        }
        Recovery::Failed(e) => {
            tracing::error!("gui.update: recover.failed err=\"{e}\" note=\"tried again at the next start\"");
            None
        }
        Recovery::Undone { record, undone } => {
            let reason = record.reason.clone().unwrap_or_else(|| REASON_INTERRUPTED.into());
            tracing::warn!(
                "gui.update: recovered from={} to={} reason={reason} restored={} env={}",
                record.from,
                record.to,
                undone.restored.len(),
                undone.env
            );
            let exe = exe?;
            let own = relative_path(layout.install_dir(), exe)?;
            if !undone.restored.iter().any(|p| p.eq_ignore_ascii_case(&own)) {
                return None;
            }
            let args = [OsString::from(ARG_UPDATE_FAILED), OsString::from(reason)];
            match launcher.launch(exe, &args, layout.install_dir()) {
                Ok(child) => {
                    tracing::info!("gui.update: relaunched pid={} exe=\"{}\" note=\"this executable was replaced by the restored one\"", child.id(), exe.display());
                    Some(StartAction::Relaunched)
                }
                Err(e) => {
                    tracing::error!("gui.update: relaunch.failed exe=\"{}\" err=\"{e}\"", exe.display());
                    None
                }
            }
        }
    }
}

/// `path` relative to `dir` as a manifest path (`/`-separated); `None` outside `dir`.
fn relative_path(dir: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(dir).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Reads `state.json` into `report`, cleaning up after a finished or rolled-back update; returns
/// whether there was a state. Without an update in progress, every `helper-*` directory is
/// removed: one still in use stays for a later start.
fn take_state(layout: &InstallLayout, current: AppVersion, report: &mut StartReport) -> bool {
    let record = match state::load(&layout.state_file()) {
        Ok(record) => record,
        Err(e) => {
            tracing::warn!("gui.update: state.unreadable err=\"{e}\"");
            return true;
        }
    };
    let had_state = record.is_some();
    let in_progress = record.as_ref().is_some_and(|r| {
        matches!(
            r.phase,
            Phase::Staged | Phase::ApplyingWaiting | Phase::Applying | Phase::Applied
        )
    });
    match record {
        Some(record) if record.phase == Phase::Applied && record.to == current => {
            tracing::info!(
                "gui.update: applied from={} to={} note=\"confirmed once the window is drawn\"",
                record.from,
                record.to
            );
            report.confirm = Some(record);
        }
        Some(record) if record.phase == Phase::Confirmed && record.to == current => {
            cleanup(layout.clone(), record.to, 1, Duration::ZERO);
        }
        Some(record) if record.phase == Phase::RolledBack => {
            let reason = record.reason.clone().unwrap_or_default();
            tracing::warn!(
                "gui.update: rolled_back from={} to={} reason={reason} running={current}",
                record.from,
                record.to
            );
            if record.from == current {
                report.rolled_back = Some(RolledBack {
                    from: record.from.to_string(),
                    to: record.to.to_string(),
                    reason,
                });
            }
            if let Err(e) = state::remove(&layout.state_file()) {
                tracing::warn!("gui.update: state.remove_failed err=\"{e}\"");
            }
            cleanup(layout.clone(), record.to, 1, Duration::ZERO);
        }
        _ => {}
    }
    if !in_progress {
        for (_, dir) in layout.helper_dirs().unwrap_or_default() {
            if let Err(e) = fs::remove_dir_all(&dir) {
                tracing::info!(
                    "gui.update: helper.remove.deferred dir=\"{}\" err=\"{e}\"",
                    dir.display()
                );
            }
        }
    }
    had_state
}

/// Writes `confirmed` for `record` when `state.json` still says `applied` for the same versions, and
/// removes the journal; returns whether it did. The window calls it once it drew its first frame.
pub fn confirm(layout: &InstallLayout, record: &UpdateRecord) -> std::io::Result<bool> {
    match state::load(&layout.state_file()) {
        Ok(Some(now)) if now.phase == Phase::Applied && now.from == record.from && now.to == record.to => {}
        _ => {
            return Ok(false);
        }
    }
    state::store(
        &layout.state_file(),
        &UpdateRecord::new(Phase::Confirmed, record.from, record.to),
    )?;
    if let Err(e) = state::remove(&layout.journal_file()) {
        tracing::warn!("gui.update: journal.remove_failed err=\"{e}\"");
    }
    Ok(true)
}

/// Removes what the update to `to` left (`staging-<to>/`, `helper-<to>/`, the journal) on a thread
/// of its own, trying again while the apply step still runs from `helper-<to>/`.
pub fn cleanup_in_background(layout: InstallLayout, to: AppVersion) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("kunlun-update-cleanup".into())
        .spawn(move || cleanup(layout, to, CLEANUP_TRIES, CLEANUP_PAUSE))
        .map_err(|e| tracing::warn!("gui.update: cleanup.thread.failed err=\"{e}\""))
        .ok()
}

/// Removes `staging-<to>/`, `helper-<to>/` and the journal, at most `tries` times `pause` apart;
/// what is left is removed at a later start.
fn cleanup(layout: InstallLayout, to: AppVersion, tries: u32, pause: Duration) {
    if let Err(e) = state::remove(&layout.journal_file()) {
        tracing::warn!("gui.update: journal.remove_failed err=\"{e}\"");
    }
    let dirs = [layout.staging_dir(to), layout.helper_dir(to)];
    for attempt in 1..=tries {
        let left: Vec<String> = dirs
            .iter()
            .filter(|dir| dir.exists())
            .filter_map(|dir| fs::remove_dir_all(dir).err().map(|e| format!("{}: {e}", dir.display())))
            .collect();
        if left.is_empty() {
            return;
        }
        if attempt == tries {
            tracing::info!("gui.update: cleanup.deferred left={left:?} note=\"removed at a later start\"");
            return;
        }
        std::thread::sleep(pause);
    }
}
