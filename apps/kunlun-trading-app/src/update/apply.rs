//! The apply step: the executable of the new version, copied to `.update/helper-<to>/` and started by
//! the running App as `--apply-update --target <install> --from <from> --to <to>`, installs the
//! staged release once no App runs from the installation directory, starts the new version, and
//! puts the previous one back when anything goes wrong ([`run`]). It opens no window and reads no
//! `.env` of its own; it logs into `<install>/logs/`, one file per run, in the format of the App's
//! log, with times in the `KUNLUN_GUI_TZ` of the installation's `.env` (Asia/Shanghai without one).
//!
//! | Step | What happens | `state.json` |
//! |---|---|---|
//! | 1 | takes `.update/apply.lock` for the whole run; another apply step holding it ends this one | |
//! | 2 | waits for `.update/app.lock` (tried every 100 ms, at most 60 s) and keeps it: the App that started the step has ended, and no App starts from the directory while files move. After 60 s nothing is touched and the step ends | `applying-waiting`; `rolled_back` `old_app_still_running` |
//! | 3 | removes every `backup-*` directory, so one backup generation is kept: the one this run makes | `applying` |
//! | 4 | checks `staging-<to>/` once more: the signature with the keys built into this executable, the release (app, version, platform, target) and every file's size and SHA-256 | |
//! | 5 | moves the files of the plan ([`super::plan`]) with renames only: an installed file to `backup-<from>/<path>`, a staged file into its place; each move is written to the journal before it is made ([`super::journal`]) | |
//! | 6 | when the installation has a `.env`: copies it to `backup-<from>/.env`, merges it with the new `.env.example` and the previous one ([`super::envmerge::merge`]) and writes it through a temporary file; a file the merge refuses stays as it was, which the log notes | |
//! | 7 | releases `app.lock`, starts `<install>/<entry> --updated-from <from>` in the installation directory and waits at most 30 s for it to write `confirmed` | `applied` |
//! | 8 | confirmed: removes the journal and ends | `confirmed`, written by the new version |
//!
//! A failure in steps 3 to 7, a new version that ends before it confirms, or 30 s without a
//! confirmation roll back: the new version is ended when it still runs, the journal is undone in
//! reverse (staged files back to staging, backed-up files back in place, created directories
//! removed, `.env` from its backup), `state.json` says `rolled_back` with the reason, and once this
//! step's locks are released the previous version is started with `--update-failed <reason>`. When
//! part of the undo fails the state stays `applying` with the reason and the journal stays, so the
//! next start of the App undoes the rest ([`recover`]).
//!
//! `--apply-update --recover --target <install>` undoes an interrupted apply step and starts
//! nothing: the undo a start of the App also does by itself ([`super::startup`]).

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use kunlun_common::client_update::{
    check_version_dir, join_manifest_path, AppVersion, SignatureCheck, TrustedKeys, UpdateManifest, ENV_FILE,
    TRADING_APP_NAME,
};

use super::envmerge;
use super::journal::{self, exists, installed_path, move_path, Journal, Step, Undone};
use super::launch::{Launched, Launcher, ProcessLauncher};
use super::layout::InstallLayout;
use super::lock::{AppLock, LockError, WaitError};
use super::plan::{self, Action, ActionKind};
use super::state::{self, Phase, UpdateRecord};
use crate::config::Args;
use crate::model::timefmt::{date_time, is_known_zone, now_us, DEFAULT_TZ};

/// Starts the apply step.
pub const ARG_APPLY: &str = "--apply-update";
/// The installation directory of the apply step.
pub const ARG_TARGET: &str = "--target";
/// The version being replaced.
pub const ARG_FROM: &str = "--from";
/// The version being installed.
pub const ARG_TO: &str = "--to";
/// Undo an interrupted apply step instead.
pub const ARG_RECOVER: &str = "--recover";
/// Given to the new version: the version it replaced.
pub const ARG_UPDATED_FROM: &str = "--updated-from";
/// Given to the previous version after a roll-back: why.
pub const ARG_UPDATE_FAILED: &str = "--update-failed";

/// The App that started the apply step did not end within the wait.
pub const REASON_OLD_APP: &str = "old_app_still_running";
/// `app.lock` could not be taken at all.
pub const REASON_LOCK: &str = "lock_failed";
/// The staged release did not pass its check.
pub const REASON_VERIFY: &str = "verify_failed";
/// A file could not be moved, or the state not written.
pub const REASON_FILES: &str = "files_failed";
/// The new version could not be started.
pub const REASON_START: &str = "start_failed";
/// The new version ended before it confirmed.
pub const REASON_EXITED: &str = "new_version_exited";
/// The new version did not confirm in time.
pub const REASON_NOT_CONFIRMED: &str = "not_confirmed";
/// The apply step stopped half-way (power loss, a killed process).
pub const REASON_INTERRUPTED: &str = "interrupted";

/// The waits of the apply step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// Longest wait for `app.lock`
    pub lock_wait: Duration,
    /// Pause between two looks at a lock or at `state.json`
    pub poll: Duration,
    /// Longest time one rename is tried while another process has the file open (Windows)
    pub rename_budget: Duration,
    /// Longest wait for the new version's confirmation
    pub confirm_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            lock_wait: Duration::from_secs(60),
            poll: Duration::from_millis(100),
            rename_budget: Duration::from_secs(30),
            confirm_wait: Duration::from_secs(30),
        }
    }
}

/// A fault a test injects into the moves.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The move after this many moves fails
    FailAfter(usize),
    /// The process dies after this many moves: nothing is undone and the state is not changed
    CrashAfter(usize),
}

/// One run of the apply step.
#[derive(Debug, Clone)]
pub struct ApplyJob {
    /// The installation directory
    pub layout: InstallLayout,
    /// The version being replaced
    pub from: AppVersion,
    /// The version being installed
    pub to: AppVersion,
    /// The keys the staged release must be signed with; `None` refuses every release
    pub keys: Option<TrustedKeys>,
    /// The platform the release must be for
    pub platform: String,
    /// The target triple the release must be built for
    pub target: String,
    /// The executable to start after a roll-back when the installed version names none
    pub entry: String,
    /// `YYYY-MM-DD` for the marker of keys added to `.env`
    pub date: String,
    /// The waits
    pub timing: Timing,
    /// A fault to inject
    #[cfg(test)]
    pub fault: Option<Fault>,
}

/// How the apply step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The new version runs and confirmed
    Confirmed,
    /// The previous version was put back, for this reason
    RolledBack(String),
    /// The App that started the step did not end; nothing was touched
    OldAppStillRunning,
    /// Another apply step runs
    Busy,
    /// Nothing could be done, not even recording why
    Failed(String),
    /// The injected crash happened
    #[cfg(test)]
    Crashed,
}

/// Why installing stopped.
enum Failure {
    /// Roll back for this reason, with this detail for the log
    Stop(&'static str, String),
    /// The injected crash
    #[cfg(test)]
    Crash,
}

fn files(what: impl std::fmt::Display) -> Failure {
    Failure::Stop(REASON_FILES, what.to_string())
}

/// Runs the apply step of `job`; see the module documentation. Processes are started with
/// `launcher`.
pub fn run(job: &ApplyJob, launcher: &dyn Launcher) -> Outcome {
    tracing::info!(
        "gui.apply: start from={} to={} install=\"{}\"",
        job.from,
        job.to,
        job.layout.install_dir().display()
    );
    let (outcome, previous) = apply(job, launcher);
    // Started only now that both locks are released, so its start finds no apply step running.
    if let Some((entry, reason)) = previous {
        launch_previous(&job.layout, launcher, &entry, &reason);
    }
    tracing::info!("gui.apply: end outcome={outcome:?}");
    outcome
}

/// The steps under `apply.lock`; returns the outcome and, after a roll-back, the executable to start
/// and why.
fn apply(job: &ApplyJob, launcher: &dyn Launcher) -> (Outcome, Option<(String, String)>) {
    let layout = &job.layout;
    let _apply_lock = match AppLock::acquire_apply(layout) {
        Ok(lock) => lock,
        Err(e @ LockError::Held { .. }) => {
            tracing::warn!("gui.apply: busy err=\"{e}\" note=\"another apply step runs\"");
            return (Outcome::Busy, None);
        }
        Err(e) => {
            tracing::error!("gui.apply: apply_lock.failed err=\"{e}\"");
            return (Outcome::Failed(e.to_string()), None);
        }
    };
    let state_file = layout.state_file();
    if let Err(e) = state::store(
        &state_file,
        &UpdateRecord::new(Phase::ApplyingWaiting, job.from, job.to),
    ) {
        tracing::error!("gui.apply: state.write_failed err=\"{e}\"");
        return (Outcome::Failed(e.to_string()), None);
    }
    tracing::info!(
        "gui.apply: waiting lock=\"{}\" timeout_s={}",
        layout.lock_file().display(),
        job.timing.lock_wait.as_secs()
    );
    let app_lock = match AppLock::wait(layout, job.timing.lock_wait, job.timing.poll) {
        Ok(lock) => lock,
        Err(WaitError::TimedOut(waited)) => {
            tracing::warn!(
                "gui.apply: old_app.still_running waited_s={} note=\"nothing was changed\"",
                waited.as_secs()
            );
            store_rolled_back(layout, job, REASON_OLD_APP);
            return (Outcome::OldAppStillRunning, None);
        }
        Err(WaitError::Lock(e)) => {
            tracing::error!("gui.apply: app_lock.failed err=\"{e}\" note=\"nothing was changed\"");
            store_rolled_back(layout, job, REASON_LOCK);
            return (
                Outcome::RolledBack(REASON_LOCK.into()),
                Some((job.entry.clone(), REASON_LOCK.into())),
            );
        }
    };
    tracing::info!("gui.apply: old_app.ended");
    let mut journal = Journal::new(job.from, job.to);
    let mut entries = Entries { old: None, new: None };
    let installed = match install(job, &mut journal, &mut entries) {
        Ok(manifest) => manifest,
        #[cfg(test)]
        Err(Failure::Crash) => {
            return (Outcome::Crashed, None);
        }
        Err(Failure::Stop(reason, detail)) => {
            tracing::error!("gui.apply: failed reason={reason} err=\"{detail}\"");
            let entry = roll_back(job, &journal, reason, &entries);
            drop(app_lock);
            return (Outcome::RolledBack(reason.into()), Some((entry, reason.into())));
        }
    };
    drop(app_lock);

    let program = installed_path(layout, &installed.entry);
    let args = [OsString::from(ARG_UPDATED_FROM), OsString::from(job.from.to_string())];
    let reason = match launcher.launch(&program, &args, layout.install_dir()) {
        Ok(child) => {
            tracing::info!(
                "gui.apply: new_version.started pid={} exe=\"{}\"",
                child.id(),
                program.display()
            );
            match await_confirmation(job, child) {
                None => {
                    if let Err(e) = state::remove(&layout.journal_file()) {
                        tracing::warn!("gui.apply: journal.remove_failed err=\"{e}\"");
                    }
                    tracing::info!("gui.apply: confirmed from={} to={}", job.from, job.to);
                    return (Outcome::Confirmed, None);
                }
                Some(reason) => reason,
            }
        }
        Err(e) => {
            tracing::error!(
                "gui.apply: new_version.start_failed exe=\"{}\" err=\"{e}\"",
                program.display()
            );
            REASON_START
        }
    };
    // The new version is gone; its lock is released when it ends.
    let relocked = AppLock::wait(layout, Duration::from_secs(10), job.timing.poll);
    if let Err(e) = &relocked {
        tracing::warn!("gui.apply: app_lock.not_retaken err=\"{e}\" note=\"rolling back all the same\"");
    }
    let entry = roll_back(job, &journal, reason, &entries);
    drop(relocked);
    (Outcome::RolledBack(reason.into()), Some((entry, reason.into())))
}

/// The entries of the installed version and of the new one, once known.
struct Entries {
    old: Option<String>,
    new: Option<String>,
}

/// Steps 3 to 6: returns the new manifest once every file is in place and `.env` is merged, with
/// `state.json` saying `applied`.
fn install(job: &ApplyJob, journal: &mut Journal, entries: &mut Entries) -> Result<UpdateManifest, Failure> {
    let layout = &job.layout;
    state::store(
        &layout.state_file(),
        &UpdateRecord::new(Phase::Applying, job.from, job.to),
    )
    .map_err(|e| files(format!("state.json: {e}")))?;
    clear_backups(layout, job.from)?;
    let manifest = verify_staging(job)?;
    entries.new = Some(manifest.entry.clone());
    let installed = plan::installed_files(layout.install_dir());
    entries.old = installed.manifest.as_ref().map(|m| m.entry.clone());
    let actions = plan::plan(&manifest, &installed.paths);
    tracing::info!(
        "gui.apply: plan installed_list={} replace={} remove={}",
        installed.source.label(),
        actions.iter().filter(|a| a.kind == ActionKind::Replace).count(),
        actions.iter().filter(|a| a.kind == ActionKind::Remove).count()
    );
    execute(job, &actions, journal)?;
    merge_env(job, &manifest, installed.manifest.as_ref(), journal);
    state::store(
        &layout.state_file(),
        &UpdateRecord::new(Phase::Applied, job.from, job.to),
    )
    .map_err(|e| files(format!("state.json: {e}")))?;
    tracing::info!("gui.apply: applied moves={}", journal.steps.len());
    Ok(manifest)
}

/// Removes every `backup-*` directory; one that cannot be removed fails the step only when it is
/// the one this run fills.
fn clear_backups(layout: &InstallLayout, from: AppVersion) -> Result<(), Failure> {
    let ours = layout.backup_dir(from);
    for (_, dir) in layout
        .backup_dirs()
        .map_err(|e| files(format!("listing the backups: {e}")))?
    {
        match fs::remove_dir_all(&dir) {
            Ok(()) => tracing::info!("gui.apply: backup.removed dir=\"{}\"", dir.display()),
            Err(e) if dir == ours => {
                return Err(files(format!("{}: {e}", dir.display())));
            }
            Err(e) => tracing::warn!("gui.apply: backup.remove_failed dir=\"{}\" err=\"{e}\"", dir.display()),
        }
    }
    Ok(())
}

/// The staged release, checked once more with this executable's keys.
fn verify_staging(job: &ApplyJob) -> Result<UpdateManifest, Failure> {
    let refuse = |detail: String| Failure::Stop(REASON_VERIFY, detail);
    let keys = job
        .keys
        .as_ref()
        .ok_or_else(|| refuse("this executable has no update keys".into()))?;
    let staging = job.layout.staging_dir(job.to);
    let checked = check_version_dir(&staging, SignatureCheck::Verify(keys))
        .map_err(|e| refuse(format!("{}: {e}", staging.display())))?;
    let m = checked.manifest;
    if m.app != TRADING_APP_NAME || m.version != job.to || m.platform != job.platform || !m.supports_target(&job.target)
    {
        return Err(refuse(format!(
            "the staged release is {} {} for {} {:?}, expected {TRADING_APP_NAME} {} for {} {}",
            m.app, m.version, m.platform, m.targets, job.to, job.platform, job.target
        )));
    }
    tracing::info!(
        "gui.apply: staging.verified version={} key={:?} files={}",
        m.version,
        checked.key_id,
        m.files.len()
    );
    Ok(m)
}

/// Step 5: the moves of `actions`, each recorded in `journal` first.
fn execute(job: &ApplyJob, actions: &[Action], journal: &mut Journal) -> Result<(), Failure> {
    let layout = &job.layout;
    let staging = layout.staging_dir(job.to);
    let backup = layout.backup_dir(job.from);
    let journal_file = layout.journal_file();
    fs::create_dir_all(&backup).map_err(|e| files(format!("{}: {e}", backup.display())))?;
    journal
        .store(&journal_file)
        .map_err(|e| files(format!("journal.json: {e}")))?;
    let budget = job.timing.rename_budget;
    let mut moves = 0usize;
    for action in actions {
        let path = action.path.as_str();
        let placed = installed_path(layout, path);
        if exists(&placed) {
            if fs::read_dir(&placed).is_ok_and(|mut entries| entries.next().is_some()) {
                // A folder with files in it holds the user's files: a file to remove stays, a file to
                // put there cannot be put.
                if action.kind == ActionKind::Remove {
                    tracing::warn!("gui.apply: remove.skipped path={path} reason=\"a folder with files in it\"");
                    continue;
                }
                return Err(files(format!(
                    "{path}: a folder with files in it is where the update puts a file"
                )));
            }
            let saved = join_manifest_path(&backup, path);
            check_fault(job, moves)?;
            create_parents(&saved).map_err(|e| files(format!("{}: {e}", saved.display())))?;
            journal
                .record(Step::Backup { path: path.into() }, &journal_file)
                .map_err(|e| files(format!("journal.json: {e}")))?;
            move_path(&placed, &saved, budget).map_err(|e| files(format!("{path} to the backup: {e}")))?;
            moves += 1;
        }
        if action.kind == ActionKind::Remove {
            continue;
        }
        let staged = join_manifest_path(&staging, path);
        set_executable(&staged, action.exec).map_err(|e| files(format!("{}: {e}", staged.display())))?;
        make_dirs(layout, path, journal, &journal_file)?;
        check_fault(job, moves)?;
        journal
            .record(Step::Install { path: path.into() }, &journal_file)
            .map_err(|e| files(format!("journal.json: {e}")))?;
        move_path(&staged, &placed, budget).map_err(|e| files(format!("{path} into place: {e}")))?;
        moves += 1;
    }
    Ok(())
}

#[cfg(test)]
fn check_fault(job: &ApplyJob, moves: usize) -> Result<(), Failure> {
    match job.fault {
        Some(Fault::FailAfter(n)) if n == moves => Err(files("injected fault")),
        Some(Fault::CrashAfter(n)) if n == moves => Err(Failure::Crash),
        _ => Ok(()),
    }
}

#[cfg(not(test))]
fn check_fault(_job: &ApplyJob, _moves: usize) -> Result<(), Failure> {
    Ok(())
}

fn create_parents(path: &Path) -> io::Result<()> {
    path.parent().map_or(Ok(()), fs::create_dir_all)
}

/// Creates the missing folders above the manifest path `path` in the installation directory,
/// recording each first.
fn make_dirs(layout: &InstallLayout, path: &str, journal: &mut Journal, journal_file: &Path) -> Result<(), Failure> {
    let segments: Vec<&str> = path.split('/').collect();
    for depth in 1..segments.len() {
        let dir = segments[..depth].join("/");
        let full = installed_path(layout, &dir);
        if exists(&full) {
            continue;
        }
        journal
            .record(Step::Mkdir { path: dir.clone() }, journal_file)
            .map_err(|e| files(format!("journal.json: {e}")))?;
        fs::create_dir(&full).map_err(|e| files(format!("{dir}: {e}")))?;
    }
    Ok(())
}

/// Mode 0o755 when `exec`, on Unix.
#[cfg(unix)]
fn set_executable(path: &Path, exec: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if exec {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_executable(_path: &Path, _exec: bool) -> io::Result<()> {
    Ok(())
}

/// Step 6: merges `.env` when there is one; never fails the update, the old file working as before.
fn merge_env(job: &ApplyJob, manifest: &UpdateManifest, old_manifest: Option<&UpdateManifest>, journal: &mut Journal) {
    let layout = &job.layout;
    let env = layout.install_dir().join(ENV_FILE);
    match fs::symlink_metadata(&env) {
        Ok(m) if m.is_file() => {}
        Ok(_) => {
            tracing::warn!("gui.apply: env.skipped reason=\"not a regular file\"");
            return;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            tracing::info!("gui.apply: env.none note=\"no .env next to the executable; none is created\"");
            return;
        }
        Err(e) => {
            tracing::warn!("gui.apply: env.unreadable err=\"{e}\"");
            return;
        }
    }
    let backup = layout.backup_dir(job.from);
    if let Err(e) = fs::copy(&env, backup.join(ENV_FILE)) {
        tracing::warn!("gui.apply: env.not_merged reason=\"the backup copy failed\" err=\"{e}\"");
        return;
    }
    let Ok(old) = fs::read(&env).map(String::from_utf8) else {
        tracing::warn!("gui.apply: env.not_merged reason=\"unreadable\"");
        return;
    };
    let Ok(old) = old else {
        tracing::warn!("gui.apply: env.not_merged reason=\"not UTF-8 text\"");
        return;
    };
    let template = match fs::read_to_string(installed_path(layout, &manifest.env_template)) {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("gui.apply: env.not_merged reason=\"the new template cannot be read\" err=\"{e}\"");
            return;
        }
    };
    let old_template_path = old_manifest.map_or(manifest.env_template.as_str(), |m| m.env_template.as_str());
    let old_template = fs::read_to_string(join_manifest_path(&backup, old_template_path)).ok();
    match envmerge::merge(
        &old,
        &template,
        old_template.as_deref(),
        envmerge::MIGRATIONS,
        job.to,
        &job.date,
    ) {
        Ok(merged) if !merged.changed() => {
            tracing::info!("gui.apply: env.unchanged old_template={}", old_template.is_some())
        }
        Ok(merged) => {
            if let Err(e) = journal.record(Step::Env, &layout.journal_file()) {
                tracing::warn!("gui.apply: env.not_merged reason=\"the journal cannot be written\" err=\"{e}\"");
                return;
            }
            match envmerge::write_env(&env, &merged.text) {
                Ok(()) => tracing::info!(
                    "gui.apply: env.merged added={:?} renamed={:?} old_template={}",
                    merged.added,
                    merged.renamed,
                    old_template.is_some()
                ),
                Err(e) => tracing::warn!("gui.apply: env.not_merged reason=\"the write failed\" err=\"{e}\""),
            }
        }
        // The error names lines and keys only.
        Err(e) => tracing::warn!("gui.apply: env.not_merged err=\"{e}\" note=\"the .env stays as it was\""),
    }
}

/// Step 7: waits for `confirmed`; `None` once it is there, else the reason to roll back. A new
/// version that did not confirm is ended.
fn await_confirmation(job: &ApplyJob, mut child: Box<dyn Launched>) -> Option<&'static str> {
    let deadline = Instant::now() + job.timing.confirm_wait;
    let reason = loop {
        if confirmed(job) {
            return None;
        }
        match child.try_wait() {
            Ok(Some(how)) => {
                // It may have confirmed just before it ended.
                if confirmed(job) {
                    return None;
                }
                tracing::warn!("gui.apply: new_version.ended how=\"{how}\" note=\"it did not confirm\"");
                break REASON_EXITED;
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("gui.apply: new_version.unknown err=\"{e}\""),
        }
        if Instant::now() >= deadline {
            tracing::warn!(
                "gui.apply: new_version.not_confirmed waited_s={}",
                job.timing.confirm_wait.as_secs()
            );
            break REASON_NOT_CONFIRMED;
        }
        std::thread::sleep(job.timing.poll);
    };
    if let Err(e) = child.kill() {
        tracing::warn!("gui.apply: new_version.kill_failed err=\"{e}\"");
    }
    Some(reason)
}

fn confirmed(job: &ApplyJob) -> bool {
    matches!(state::load(&job.layout.state_file()), Ok(Some(r)) if r.phase == Phase::Confirmed && r.to == job.to)
}

/// Undoes `journal` and records the roll-back; returns the executable of the previous version to
/// start.
fn roll_back(job: &ApplyJob, journal: &Journal, reason: &str, entries: &Entries) -> String {
    let layout = &job.layout;
    let undone = journal::undo(layout, journal, job.timing.rename_budget);
    tracing::info!(
        "gui.apply: rolled_back reason={reason} restored={} env={}",
        undone.restored.len(),
        undone.env
    );
    if undone.failures.is_empty() {
        if let Err(e) = state::remove(&layout.journal_file()) {
            tracing::warn!("gui.apply: journal.remove_failed err=\"{e}\"");
        }
        store_rolled_back(layout, job, reason);
    } else {
        tracing::error!(
            "gui.apply: undo.incomplete failures={:?} note=\"the next start of the App undoes the rest\"",
            undone.failures
        );
        let record = UpdateRecord::new(Phase::Applying, job.from, job.to).with_reason(reason);
        if let Err(e) = state::store(&layout.state_file(), &record) {
            tracing::error!("gui.apply: state.write_failed err=\"{e}\"");
        }
    }
    entries
        .old
        .clone()
        .or_else(|| entries.new.clone())
        .unwrap_or_else(|| job.entry.clone())
}

fn store_rolled_back(layout: &InstallLayout, job: &ApplyJob, reason: &str) {
    let record = UpdateRecord::new(Phase::RolledBack, job.from, job.to).with_reason(reason);
    if let Err(e) = state::store(&layout.state_file(), &record) {
        tracing::error!("gui.apply: state.write_failed err=\"{e}\"");
    }
}

/// Starts the previous version with `--update-failed <reason>`.
fn launch_previous(layout: &InstallLayout, launcher: &dyn Launcher, entry: &str, reason: &str) {
    let program = installed_path(layout, entry);
    let args = [OsString::from(ARG_UPDATE_FAILED), OsString::from(reason)];
    match launcher.launch(&program, &args, layout.install_dir()) {
        Ok(child) => tracing::info!(
            "gui.apply: previous.started pid={} exe=\"{}\"",
            child.id(),
            program.display()
        ),
        Err(e) => tracing::error!(
            "gui.apply: previous.start_failed exe=\"{}\" err=\"{e}\"",
            program.display()
        ),
    }
}

/// What [`recover`] found and did.
#[derive(Debug)]
pub enum Recovery {
    /// No apply step was interrupted
    Nothing,
    /// The apply step is still running: it holds `apply.lock`
    Running,
    /// Another App runs from the directory; nothing was undone
    InUse,
    /// The journal was undone; the record says `rolled_back`
    Undone {
        /// The record written
        record: UpdateRecord,
        /// What the undo did
        undone: Undone,
    },
    /// The undo could not run or did not finish; the state and the journal stay for the next try
    Failed(String),
}

/// Undoes an apply step that stopped half-way: when `state.json` says `applying-waiting` or
/// `applying` and no apply step holds `apply.lock`, the journal is undone with both locks held and
/// the state says `rolled_back` with the reason it carried, else `interrupted`.
pub fn recover(layout: &InstallLayout, budget: Duration) -> Recovery {
    let interrupted = |record: &UpdateRecord| matches!(record.phase, Phase::ApplyingWaiting | Phase::Applying);
    let state_file = layout.state_file();
    if !matches!(state::load(&state_file), Ok(Some(record)) if interrupted(&record)) {
        return Recovery::Nothing;
    }
    let _apply_lock = match AppLock::acquire_apply(layout) {
        Ok(lock) => lock,
        Err(LockError::Held { .. }) => {
            return Recovery::Running;
        }
        Err(e) => {
            return Recovery::Failed(e.to_string());
        }
    };
    // Read again under the lock: the step may have ended in between.
    let record = match state::load(&state_file) {
        Ok(Some(record)) if interrupted(&record) => record,
        Ok(_) => {
            return Recovery::Nothing;
        }
        Err(e) => {
            return Recovery::Failed(e.to_string());
        }
    };
    let _app_lock = match AppLock::acquire(layout) {
        Ok(lock) => lock,
        Err(LockError::Held { .. }) => {
            return Recovery::InUse;
        }
        Err(e) => {
            return Recovery::Failed(e.to_string());
        }
    };
    let journal = match Journal::load(&layout.journal_file()) {
        Ok(Some(journal)) => journal,
        Ok(None) => Journal::new(record.from, record.to),
        Err(e) => {
            return Recovery::Failed(format!("journal.json: {e}"));
        }
    };
    let undone = journal::undo(layout, &journal, budget);
    if !undone.failures.is_empty() {
        return Recovery::Failed(format!("{:?}", undone.failures));
    }
    let reason = record.reason.clone().unwrap_or_else(|| REASON_INTERRUPTED.to_string());
    let rolled = UpdateRecord::new(Phase::RolledBack, record.from, record.to).with_reason(reason);
    if let Err(e) = state::store(&state_file, &rolled) {
        return Recovery::Failed(format!("state.json: {e}"));
    }
    if let Err(e) = state::remove(&layout.journal_file()) {
        tracing::warn!("gui.update: journal.remove_failed err=\"{e}\"");
    }
    Recovery::Undone { record: rolled, undone }
}

/// `--apply-update`: logs into the target's `logs/` and runs the apply step, or with `--recover`
/// the undo of an interrupted one. Exits 0 when the new version confirmed (or the undo finished),
/// 1 otherwise, 2 for arguments that cannot be used.
pub fn main(args: &Args) -> ExitCode {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let Some(target) = args.target.as_deref() else {
        eprintln!("kunlun-trading-app: {ARG_APPLY} needs {ARG_TARGET} <installation directory>");
        return ExitCode::from(2);
    };
    let target = if target.is_absolute() {
        target.to_path_buf()
    } else {
        cwd.join(target)
    };
    let tz = install_tz(&target);
    let logging = crate::logging::init(&tz, Some(&target), &cwd);
    let code = apply_main(args, &target, &tz);
    drop(logging);
    code
}

fn apply_main(args: &Args, target: &Path, tz: &str) -> ExitCode {
    tracing::info!(
        "gui.apply: mode version={} commit={} target=\"{}\" recover={}",
        crate::build_info::VERSION,
        crate::build_info::COMMIT,
        target.display(),
        args.recover
    );
    for arg in &args.unknown {
        tracing::warn!("gui.apply: arg.ignored value={arg:?}");
    }
    let layout = InstallLayout::new(target);
    if args.recover {
        return match recover(&layout, Timing::default().rename_budget) {
            Recovery::Nothing => {
                tracing::info!("gui.apply: recover.nothing");
                ExitCode::SUCCESS
            }
            Recovery::Undone { record, undone } => {
                tracing::info!(
                    "gui.apply: recover.undone from={} to={} restored={} env={}",
                    record.from,
                    record.to,
                    undone.restored.len(),
                    undone.env
                );
                ExitCode::SUCCESS
            }
            other => {
                tracing::warn!("gui.apply: recover.not_done result={other:?}");
                ExitCode::FAILURE
            }
        };
    }
    let version = |name: &str, value: Option<&String>| -> Option<AppVersion> {
        match value.map(|v| v.parse::<AppVersion>()) {
            Some(Ok(v)) => Some(v),
            Some(Err(e)) => {
                tracing::error!("gui.apply: arg.invalid name={name} err=\"{e}\"");
                None
            }
            None => {
                tracing::error!("gui.apply: arg.missing name={name}");
                None
            }
        }
    };
    let (Some(from), Some(to)) = (version(ARG_FROM, args.from.as_ref()), version(ARG_TO, args.to.as_ref())) else {
        return ExitCode::from(2);
    };
    let job = ApplyJob {
        layout: layout.clone(),
        from,
        to,
        keys: super::embedded_keys(),
        platform: super::update_platform().unwrap_or_default().to_string(),
        target: crate::build_info::TARGET.to_string(),
        entry: own_entry(&layout, to),
        date: date_time(now_us(), tz).get(..10).unwrap_or_default().to_string(),
        timing: Timing::default(),
        #[cfg(test)]
        fault: None,
    };
    match run(&job, &ProcessLauncher::default()) {
        Outcome::Confirmed => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

/// The manifest path of this executable inside `helper-<to>/` (where the App copies it), else its
/// file name: the entry to start after a roll-back when the installed version names none.
fn own_entry(layout: &InstallLayout, to: AppVersion) -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    let relative = exe.strip_prefix(layout.helper_dir(to)).ok().map(|rel| {
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    });
    relative
        .filter(|r| !r.is_empty())
        .or_else(|| exe.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "kunlun-trading-app".to_string())
}

/// The display time zone of the installation: `KUNLUN_GUI_TZ` from the process environment, else
/// from the `.env` next to the executable, when it names a known zone; Asia/Shanghai otherwise.
/// The file is only read.
fn install_tz(install: &Path) -> String {
    const TZ_KEY: &str = "KUNLUN_GUI_TZ";
    std::env::var(TZ_KEY)
        .ok()
        .or_else(|| {
            fs::read_to_string(install.join(ENV_FILE))
                .ok()
                .and_then(|text| envmerge::value_of(&text, TZ_KEY))
        })
        .map(|tz| tz.trim().to_string())
        .filter(|tz| is_known_zone(tz))
        .unwrap_or_else(|| DEFAULT_TZ.to_string())
}

#[cfg(test)]
pub(crate) mod tests;
