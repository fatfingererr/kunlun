//! Handing a staged release to the apply step: what the running App does when the user installs
//! the new version.
//!
//! [`start`] copies the staged executable (the manifest's `entry`) to `.update/helper-<to>/<entry>`
//! (mode 0o755 on Unix), out of the files the apply step moves, and starts that copy as
//! `--apply-update --target <install> --from <running> --to <staged>` in the installation
//! directory. [`Handoff::poll`], called once per frame so the window never waits, reports when the
//! apply step wrote `applying-waiting` to `state.json`: it now waits for this App to end, and the
//! window closes itself. An apply step that ends first, or that is silent for [`HANDOFF_WAIT`],
//! has failed: it is ended when it still runs, `state.json` says `staged` again, the App keeps
//! running and the release stays ready to install.

use std::ffi::OsString;
use std::fs;
use std::time::{Duration, Instant};

use kunlun_common::client_update::{join_manifest_path, AppVersion};

use super::apply::{ARG_APPLY, ARG_FROM, ARG_TARGET, ARG_TO};
use super::launch::{Launched, Launcher};
use super::layout::{staged_path, InstallLayout};
use super::stage::StagedRelease;
use super::state::{self, Phase, UpdateRecord};

/// Longest wait for the apply step to report.
pub const HANDOFF_WAIT: Duration = Duration::from_secs(5);

/// Why the apply step did not take over.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HandoffError {
    /// No release is staged
    #[error("no release is staged")]
    NotStaged,
    /// The executable could not be copied to `helper-<to>/`
    #[error("copying the new executable failed: {0}")]
    Copy(String),
    /// The copy could not be started
    #[error("the new executable could not be started: {0}")]
    Start(String),
    /// The apply step ended before it reported
    #[error("the apply step ended ({0}) before it reported")]
    Ended(String),
    /// The apply step did not report in time
    #[error("the apply step did not report within {} s", .0.as_secs())]
    Silent(Duration),
}

/// Where the handoff stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffState {
    /// The apply step has not reported yet
    Waiting,
    /// The apply step waits for this App to end: close the window now
    Ready,
    /// The apply step did not take over
    Failed(HandoffError),
}

/// A started apply step that has not reported yet.
pub struct Handoff {
    child: Box<dyn Launched>,
    layout: InstallLayout,
    from: AppVersion,
    to: AppVersion,
    deadline: Instant,
    wait: Duration,
}

/// Copies the staged executable of `staged` to `helper-<to>/` and starts it with `launcher`; the
/// apply step then has `wait` to report.
pub fn start(
    layout: &InstallLayout,
    staged: &StagedRelease,
    launcher: &dyn Launcher,
    wait: Duration,
) -> Result<Handoff, HandoffError> {
    let entry = &staged.manifest.entry;
    let source = staged_path(&staged.dir, entry);
    let helper_dir = layout.helper_dir(staged.to);
    // A copy left by an earlier try is replaced.
    match fs::remove_dir_all(&helper_dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(
                "gui.update: helper.stale.remove_failed dir=\"{}\" err=\"{e}\"",
                helper_dir.display()
            );
        }
        _ => {}
    }
    let helper = join_manifest_path(&helper_dir, entry);
    let copied = helper
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::copy(&source, &helper))
        .and_then(|_| set_executable(&helper));
    if let Err(e) = copied {
        return Err(HandoffError::Copy(format!(
            "{} to {}: {e}",
            source.display(),
            helper.display()
        )));
    }
    let args: Vec<OsString> = vec![
        ARG_APPLY.into(),
        ARG_TARGET.into(),
        layout.install_dir().as_os_str().to_owned(),
        ARG_FROM.into(),
        staged.from.to_string().into(),
        ARG_TO.into(),
        staged.to.to_string().into(),
    ];
    let child = launcher
        .launch(&helper, &args, layout.install_dir())
        .map_err(|e| HandoffError::Start(e.to_string()))?;
    tracing::info!(
        "gui.update: apply.started pid={} exe=\"{}\" from={} to={}",
        child.id(),
        helper.display(),
        staged.from,
        staged.to
    );
    Ok(Handoff {
        child,
        layout: layout.clone(),
        from: staged.from,
        to: staged.to,
        deadline: Instant::now() + wait,
        wait,
    })
}

impl Handoff {
    /// Looks at `state.json` and at the apply step without waiting; see the module documentation.
    pub fn poll(&mut self) -> HandoffState {
        if let Ok(Some(record)) = state::load(&self.layout.state_file()) {
            if record.to == self.to && matches!(record.phase, Phase::ApplyingWaiting | Phase::Applying) {
                tracing::info!("gui.update: apply.waiting_for_exit to={}", self.to);
                return HandoffState::Ready;
            }
        }
        let failure = match self.child.try_wait() {
            Ok(Some(how)) => Some(HandoffError::Ended(how)),
            Ok(None) if Instant::now() >= self.deadline => Some(HandoffError::Silent(self.wait)),
            Ok(None) => None,
            Err(e) => Some(HandoffError::Ended(e.to_string())),
        };
        match failure {
            Some(e) => {
                self.give_up(&e);
                HandoffState::Failed(e)
            }
            None => HandoffState::Waiting,
        }
    }

    /// Ends the apply step and puts back the `staged` state, so the release can be installed again.
    fn give_up(&mut self, e: &HandoffError) {
        tracing::warn!("gui.update: apply.not_started err=\"{e}\"");
        if let Err(e) = self.child.kill() {
            tracing::warn!("gui.update: apply.kill_failed err=\"{e}\"");
        }
        if let Err(e) = state::store(
            &self.layout.state_file(),
            &UpdateRecord::new(Phase::Staged, self.from, self.to),
        ) {
            tracing::warn!("gui.update: state.write_failed err=\"{e}\"");
        }
    }
}

#[cfg(unix)]
fn set_executable(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn set_executable(_path: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}
