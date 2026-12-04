//! The update as the window sees it: [`Updater`] starts checks and downloads on their own threads
//! ([`super::task`]) and keeps the [`UpdateStatus`] the About window shows.
//!
//! ```text
//! Idle ──check──► Checking ──► UpToDate
//!                    │    └──► Failed(reason)
//!                    ▼
//!                 Available(release) ──download──► Downloading ──lost──► Retrying(k of 3) ──► Downloading
//!                    ▲                               │  │                       └─ after the last ─► Failed
//!                    └────────── cancel ─────────────┘  ▼
//!                                                    Verifying ──► Ready(version)     state.json: staged
//! ```
//!
//! - A check is one connection, started by the "Check for updates" button or once at start before
//!   the login when the settings ask for it ([`crate::config::AppConfig::update_check`]); it is never
//!   tried again by itself. Opening it tries the gateway's ports in turn while one cannot be
//!   connected to ([`crate::app::TradingApp::update_endpoint`]). A newer release (`latest` newer than the running version) is
//!   [`UpdateStatus::Available`]; an automatic check that fails goes back to [`UpdateStatus::Idle`]
//!   without showing an error. A check the window cannot start, because the connection settings
//!   or the CA certificate cannot be used, fails at once ([`Updater::refuse`]).
//! - A check started from the About window, or a download, that fails because the server
//!   certificate cannot be verified is noted for the window ([`Updater::take_certificate_failure`]),
//!   which then pauses its logins and checks. The automatic check at start is not: its failure
//!   stays quiet, and a CA certificate that does not fit the server shows at the first login.
//! - A download needs a platform with releases, built-in update keys and an installation directory
//!   whose lock this App holds ([`Install`]); otherwise [`Updater::download_blocker`] says why not
//!   ([`Blocker`]). Cancelling it goes back to
//!   [`UpdateStatus::Available`] and keeps what was staged; a release withdrawn while it downloads
//!   is checked for again at once.
//! - At start a `staged` state naming the running version as `from` and a staging directory that
//!   still verifies (signature and every file) is [`UpdateStatus::Ready`].
//! - A ready release is installed by the apply step: [`Updater::staged`] and [`Updater::layout`] are
//!   what the window hands over ([`super::handoff`]).
//! - A check that no longer offers the staged release forgets it: its staging directory and its
//!   state are removed.
//! - [`Updater::newer_known`] is true while a newer release is known: available, downloading,
//!   ready, or failed with the release still offered.

use std::path::Path;
use std::time::Duration;

use kunlun_client::update::{Endpoint, UpdateClientError, UpdateTimeouts};
use kunlun_client::{EventWaker, Lang};
use kunlun_common::client_update::{check_version_dir, AppVersion, SignatureCheck, TrustedKeys, TRADING_APP_NAME};
use kunlun_common::wire::update::{Hello, HelloResult, ReleaseSummary, UpdateError, MAX_BUILD_CHARS};

use super::layout::InstallLayout;
use super::lock::{AppLock, LockError};
use super::stage::{self, DownloadFailure, DownloadJob, Progress, StageEvent, StagedRelease, RETRY_DELAYS};
use super::state::{self, Phase};
use super::task::{DownloadMessage, PendingDownload, PendingUpdateCheck};
use crate::build_info;

/// Where the update stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    /// Nothing checked yet
    Idle,
    /// A check runs
    Checking,
    /// The running version is the newest offered
    UpToDate,
    /// A newer release is offered
    Available(ReleaseSummary),
    /// The release downloads; [`Updater::progress`] has the numbers
    Downloading(ReleaseSummary),
    /// The connection was lost; another one follows after a pause
    Retrying {
        /// The release
        offer: ReleaseSummary,
        /// The retry, from 1
        attempt: u32,
        /// Retries in all
        of: u32,
    },
    /// Every file is staged; the staging directory is checked
    Verifying(ReleaseSummary),
    /// The release is staged and verified, waiting to be installed
    Ready(AppVersion),
    /// The last check or download failed
    Failed {
        /// Why
        failure: UpdateFailure,
        /// The release still offered, when the download of one failed
        offer: Option<ReleaseSummary>,
    },
}

impl UpdateStatus {
    /// The release offered, while one is.
    pub fn offer(&self) -> Option<&ReleaseSummary> {
        match self {
            UpdateStatus::Available(o)
            | UpdateStatus::Downloading(o)
            | UpdateStatus::Verifying(o)
            | UpdateStatus::Retrying { offer: o, .. } => Some(o),
            UpdateStatus::Failed { offer, .. } => offer.as_ref(),
            UpdateStatus::Idle | UpdateStatus::Checking | UpdateStatus::UpToDate | UpdateStatus::Ready(_) => None,
        }
    }
}

/// Why a check or a download failed, as the window says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateFailure {
    /// E4004: the gateway does not relay update connections
    NotServed,
    /// E6000, E6003: the update service cannot be reached at the moment
    Unavailable,
    /// E6001: every download slot is taken
    Busy,
    /// Another server error
    Server {
        /// Error catalog code
        code: u32,
        /// Its slug
        slug: String,
    },
    /// The server closed the connection without answering the hello (a gateway without updates)
    NoAnswer,
    /// The server could not be reached
    Connection,
    /// A download lost its connection and the retries are used up; pressing Download continues it
    Lost,
    /// The gateway certificate could not be verified
    Certificate,
    /// The server's answer broke the protocol
    Protocol,
    /// The server sent more bytes of a file than the manifest gives it
    SizeExceeded,
    /// The manifest or its signature does not verify; the download was removed
    Security,
    /// A file failed its check twice; the download was removed
    Corrupt,
    /// The volume lacks this many bytes of free space
    NoSpace {
        /// Bytes the download asks for
        needed: u64,
    },
    /// The staging directory cannot be written
    Disk,
    /// The connection settings are not usable
    Config,
    /// The CA certificate cannot be used: missing, not a CA certificate, or expired
    Ca,
    /// This system has no releases
    Platform,
}

impl UpdateFailure {
    /// The failure of a server's error answer.
    pub fn of_server(e: &UpdateError) -> Self {
        match e.code {
            4004 => UpdateFailure::NotServed,
            6000 | 6003 => UpdateFailure::Unavailable,
            6001 => UpdateFailure::Busy,
            code => UpdateFailure::Server {
                code,
                slug: e.slug.clone(),
            },
        }
    }

    /// The failure of a check.
    pub fn of_check(e: &UpdateClientError) -> Self {
        match e {
            UpdateClientError::Server(e) => Self::of_server(e),
            UpdateClientError::Closed => UpdateFailure::NoAnswer,
            UpdateClientError::Io(_) | UpdateClientError::Timeout(_) => UpdateFailure::Connection,
            UpdateClientError::Tls(_) => UpdateFailure::Certificate,
            UpdateClientError::Config(_) => UpdateFailure::Config,
            UpdateClientError::Sink(_) => UpdateFailure::Disk,
            UpdateClientError::Protocol(_) | UpdateClientError::SizeExceeded { .. } | UpdateClientError::Cancelled => {
                UpdateFailure::Protocol
            }
        }
    }

    /// The failure of a download.
    pub fn of_download(f: &DownloadFailure) -> Self {
        match f {
            DownloadFailure::Lost(UpdateClientError::Server(e)) | DownloadFailure::Refused(e) => Self::of_server(e),
            DownloadFailure::Lost(_) => UpdateFailure::Lost,
            DownloadFailure::Unreachable(e) => Self::of_check(e),
            DownloadFailure::Security(_) => UpdateFailure::Security,
            DownloadFailure::Corrupt(_) => UpdateFailure::Corrupt,
            DownloadFailure::SizeExceeded(_) => UpdateFailure::SizeExceeded,
            DownloadFailure::NoSpace { needed, .. } => UpdateFailure::NoSpace { needed: *needed },
            DownloadFailure::Disk(_) => UpdateFailure::Disk,
            DownloadFailure::Client(e) if e.is_connection_lost() => UpdateFailure::Lost,
            DownloadFailure::Client(e) => Self::of_check(e),
            DownloadFailure::Withdrawn | DownloadFailure::Cancelled => UpdateFailure::Protocol,
        }
    }
}

/// Why a download cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    /// This system has no releases
    Platform,
    /// The executable carries no update public key
    NoKeys,
    /// The directory of the executable is unknown
    UnknownDir,
    /// The installation directory is not writable (or has no file locks)
    ReadOnly,
    /// Another App runs from the same directory
    OtherInstance,
    /// The connection settings or the CA certificate cannot be used
    Connection,
}

/// The installation directory as the update can use it.
#[derive(Debug)]
pub enum Install {
    /// Writable, with `.update/app.lock` held by this App for as long as it runs
    Ready {
        /// Its paths
        layout: InstallLayout,
        /// The held lock, released when the App ends
        _lock: AppLock,
    },
    /// Not usable for downloads
    Unavailable(Blocker),
}

impl Install {
    /// Takes the lock of the directory `dir` (the executable's); `None` is an unknown directory.
    pub fn open(dir: Option<&Path>) -> Self {
        let Some(dir) = dir else {
            tracing::warn!("gui.update: install.unknown note=\"the folder of the executable is unknown; updates are not downloaded\"");
            return Install::Unavailable(Blocker::UnknownDir);
        };
        let layout = InstallLayout::new(dir);
        match AppLock::acquire(&layout) {
            Ok(lock) => {
                tracing::info!("gui.update: lock.held path=\"{}\"", lock.path().display());
                Install::Ready { layout, _lock: lock }
            }
            Err(e @ LockError::Held { .. }) => {
                tracing::warn!("gui.update: lock.held_elsewhere err=\"{e}\" note=\"another App runs from this folder; updates are not downloaded\"");
                Install::Unavailable(Blocker::OtherInstance)
            }
            Err(e) => {
                tracing::warn!("gui.update: install.not_writable err=\"{e}\" note=\"updates are not downloaded\"");
                Install::Unavailable(Blocker::ReadOnly)
            }
        }
    }

    /// Its paths, when usable.
    pub fn layout(&self) -> Option<&InstallLayout> {
        match self {
            Install::Ready { layout, .. } => Some(layout),
            Install::Unavailable(_) => None,
        }
    }
}

/// A download in progress and what started it.
struct Running {
    pending: PendingDownload,
    endpoint: Endpoint,
    hello: Hello,
    offer: ReleaseSummary,
}

/// Checks, downloads and the status of the update.
pub struct Updater {
    install: Install,
    keys: Option<TrustedKeys>,
    platform: Option<&'static str>,
    current: AppVersion,
    status: UpdateStatus,
    check: Option<(PendingUpdateCheck, bool)>,
    download: Option<Running>,
    staged: Option<StagedRelease>,
    timeouts: UpdateTimeouts,
    retry_delays: Vec<Duration>,
    /// A check or download failed on the server certificate since the window last asked
    certificate_failed: bool,
}

impl Updater {
    /// An updater for `install`, verifying releases with `keys`, for the releases of `platform`
    /// (`None`: this system has none). A staged release is taken up as described in the module
    /// documentation.
    pub fn new(install: Install, keys: Option<TrustedKeys>, platform: Option<&'static str>) -> Self {
        let mut updater = Self {
            install,
            keys,
            platform,
            current: super::current_version(),
            status: UpdateStatus::Idle,
            check: None,
            download: None,
            staged: None,
            timeouts: UpdateTimeouts::default(),
            retry_delays: RETRY_DELAYS.to_vec(),
            certificate_failed: false,
        };
        updater.restore_staged();
        updater
    }

    /// The updater of the App started from `exe_dir`: its lock, the built-in keys, this system's
    /// platform.
    pub fn prepare(exe_dir: Option<&Path>) -> Self {
        Self::new(Install::open(exe_dir), super::embedded_keys(), super::update_platform())
    }

    /// An updater that checks but downloads nothing (no installation directory, no keys); touches
    /// no file.
    pub fn unprepared() -> Self {
        Self::new(
            Install::Unavailable(Blocker::UnknownDir),
            None,
            super::update_platform(),
        )
    }

    /// The same updater with other pauses before resuming a download.
    #[cfg(test)]
    pub fn with_retry_delays(mut self, delays: Vec<Duration>) -> Self {
        self.retry_delays = delays;
        self
    }

    /// The same updater with other connection timeouts.
    #[cfg(test)]
    pub fn with_timeouts(mut self, timeouts: UpdateTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    fn restore_staged(&mut self) {
        let Some(layout) = self.install.layout() else {
            return;
        };
        let record = match state::load(&layout.state_file()) {
            Ok(Some(record)) => record,
            Ok(None) => {
                return;
            }
            Err(e) => {
                tracing::warn!("gui.update: state.unreadable err=\"{e}\"");
                return;
            }
        };
        if record.phase != Phase::Staged {
            tracing::info!(
                "gui.update: state phase={} from={} to={} reason={:?}",
                record.phase,
                record.from,
                record.to,
                record.reason
            );
            return;
        }
        if record.from != self.current || record.to <= self.current {
            tracing::info!(
                "gui.update: state.stale phase=staged from={} to={} running={}",
                record.from,
                record.to,
                self.current
            );
            return;
        }
        let (Some(keys), Some(platform)) = (&self.keys, self.platform) else {
            return;
        };
        let dir = layout.staging_dir(record.to);
        match check_version_dir(&dir, SignatureCheck::Verify(keys)) {
            Ok(c)
                if c.manifest.version == record.to
                    && c.manifest.platform == platform
                    && c.manifest.supports_target(build_info::TARGET) =>
            {
                tracing::info!(
                    "gui.update: staged.ready version={} dir=\"{}\"",
                    record.to,
                    dir.display()
                );
                self.status = UpdateStatus::Ready(record.to);
                self.staged = Some(StagedRelease {
                    from: record.from,
                    to: record.to,
                    dir,
                    manifest: c.manifest,
                });
            }
            Ok(c) => tracing::warn!(
                "gui.update: staged.invalid version={} err=\"the staging directory holds {} for {}\"",
                record.to,
                c.manifest.version,
                c.manifest.platform
            ),
            Err(e) => tracing::warn!("gui.update: staged.invalid version={} err=\"{e}\"", record.to),
        }
    }

    /// Where the update stands.
    pub fn status(&self) -> &UpdateStatus {
        &self.status
    }

    /// Progress of the running download.
    pub fn progress(&self) -> Option<Progress> {
        self.download.as_ref().map(|r| r.pending.progress())
    }

    /// The staged release waiting to be installed, with its verified manifest and directory: what
    /// installing now or at the next start works from.
    pub fn staged(&self) -> Option<&StagedRelease> {
        self.staged.as_ref()
    }

    /// The installation directory, when downloads can use it.
    pub fn layout(&self) -> Option<&InstallLayout> {
        self.install.layout()
    }

    /// Whether this system has releases.
    pub fn platform_supported(&self) -> bool {
        self.platform.is_some()
    }

    /// Whether a newer release is known: offered, downloading, staged, or failed while offered.
    pub fn newer_known(&self) -> bool {
        match &self.status {
            UpdateStatus::Available(_)
            | UpdateStatus::Downloading(_)
            | UpdateStatus::Retrying { .. }
            | UpdateStatus::Verifying(_)
            | UpdateStatus::Ready(_) => true,
            UpdateStatus::Failed { offer, .. } => offer.is_some(),
            UpdateStatus::Idle | UpdateStatus::Checking | UpdateStatus::UpToDate => false,
        }
    }

    /// Whether a download runs (the window then repaints every second).
    pub fn busy(&self) -> bool {
        self.download.is_some()
    }

    /// Whether a check may start now.
    pub fn can_check(&self) -> bool {
        self.platform.is_some() && self.check.is_none() && self.download.is_none()
    }

    /// The hello of this App in `lang`; `None` on a system without releases.
    pub fn hello(&self, lang: Lang) -> Option<Hello> {
        let platform = self.platform?;
        let mut hello = Hello::new(TRADING_APP_NAME, platform, build_info::TARGET, self.current);
        let commit = build_info::COMMIT;
        if commit.len() <= MAX_BUILD_CHARS && commit.bytes().all(|b| b.is_ascii_graphic()) {
            hello.build = Some(commit.to_string());
        }
        hello.lang = Some(lang.tag().to_string());
        Some(hello)
    }

    /// Checks `endpoint` for a newer release; `automatic` for the check at start.
    pub fn start_check(&mut self, endpoint: Endpoint, lang: Lang, waker: EventWaker, automatic: bool) {
        if self.check.is_some() || self.download.is_some() {
            return;
        }
        let Some(hello) = self.hello(lang) else {
            self.status = UpdateStatus::Failed {
                failure: UpdateFailure::Platform,
                offer: None,
            };
            return;
        };
        self.launch_check(endpoint, hello, waker, automatic);
    }

    /// Fails the check the window could not start, for `failure` ([`UpdateFailure::Config`] or
    /// [`UpdateFailure::Ca`]), as a check that failed; nothing happens while a check or download
    /// runs.
    pub fn refuse(&mut self, failure: UpdateFailure) {
        if self.check.is_some() || self.download.is_some() {
            return;
        }
        tracing::warn!("gui.update: check.refused reason={failure:?}");
        self.status = UpdateStatus::Failed { failure, offer: None };
    }

    /// Whether a check or download failed on the server certificate since the last call.
    pub fn take_certificate_failure(&mut self) -> bool {
        std::mem::take(&mut self.certificate_failed)
    }

    fn launch_check(&mut self, endpoint: Endpoint, hello: Hello, waker: EventWaker, automatic: bool) {
        tracing::info!(
            "gui.update: check.start addr={} automatic={automatic} version={} platform={} target={}",
            endpoint.addr(),
            hello.version,
            hello.platform,
            hello.target
        );
        match PendingUpdateCheck::start(endpoint, hello, self.timeouts, waker) {
            Ok(pending) => {
                self.check = Some((pending, automatic));
                self.status = UpdateStatus::Checking;
            }
            Err(e) => {
                tracing::error!("gui.update: check.thread.failed err=\"{e}\"");
                self.status = UpdateStatus::Failed {
                    failure: UpdateFailure::Connection,
                    offer: None,
                };
            }
        }
    }

    /// Why a download cannot start, if it cannot.
    pub fn download_blocker(&self) -> Option<Blocker> {
        if self.platform.is_none() {
            return Some(Blocker::Platform);
        }
        if self.keys.is_none() {
            return Some(Blocker::NoKeys);
        }
        if let Install::Unavailable(blocker) = &self.install {
            return Some(*blocker);
        }
        None
    }

    /// Downloads the offered release from `endpoint`. Refused with the [`Blocker`] when a download
    /// cannot start; nothing happens without an offered release or while a check or download runs.
    pub fn start_download(&mut self, endpoint: Endpoint, lang: Lang, waker: EventWaker) -> Result<(), Blocker> {
        if let Some(blocker) = self.download_blocker() {
            tracing::warn!("gui.update: download.refused reason={blocker:?}");
            return Err(blocker);
        }
        if self.check.is_some() || self.download.is_some() {
            return Ok(());
        }
        let Some(offer) = self.status.offer().cloned() else {
            return Ok(());
        };
        let (Some(layout), Some(keys), Some(hello)) = (self.install.layout(), self.keys.clone(), self.hello(lang))
        else {
            return Ok(());
        };
        let job = DownloadJob {
            layout: layout.clone(),
            endpoint: endpoint.clone(),
            hello: hello.clone(),
            offer: offer.clone(),
            keys,
            timeouts: self.timeouts,
            retry_delays: self.retry_delays.clone(),
        };
        match PendingDownload::start(job, waker) {
            Ok(pending) => {
                self.staged = None;
                self.status = UpdateStatus::Downloading(offer.clone());
                self.download = Some(Running {
                    pending,
                    endpoint,
                    hello,
                    offer,
                });
            }
            Err(e) => {
                tracing::error!("gui.update: download.thread.failed err=\"{e}\"");
                self.status = UpdateStatus::Failed {
                    failure: UpdateFailure::Disk,
                    offer: Some(offer),
                };
            }
        }
        Ok(())
    }

    /// Stops the running download; what was staged stays for the next one.
    pub fn cancel_download(&mut self) {
        if let Some(running) = &self.download {
            tracing::info!("gui.update: download.cancel version={}", running.offer.version);
            running.pending.cancel();
        }
    }

    /// Takes what the check and the download report; `waker` serves a check started after a
    /// withdrawn release. Returns whether the status changed.
    pub fn poll(&mut self, waker: &EventWaker) -> bool {
        let mut changed = false;
        if let Some(result) = self.check.as_ref().and_then(|(pending, _)| pending.poll()) {
            let automatic = self.check.take().is_some_and(|(_, automatic)| automatic);
            self.on_checked(result, automatic);
            changed = true;
        }
        while let Some(message) = self.download.as_ref().and_then(|r| r.pending.poll()) {
            changed = true;
            match message {
                DownloadMessage::Event(event) => self.on_stage_event(event),
                DownloadMessage::Done(result) => {
                    if let Some(running) = self.download.take() {
                        self.on_downloaded(*result, running, waker);
                    }
                }
            }
        }
        changed
    }

    fn on_checked(&mut self, result: Result<HelloResult, UpdateClientError>, automatic: bool) {
        if let Err(e) = &result {
            // The check at start is one quiet try: only a check the user asked for pauses the
            // logins, so a CA certificate that does not fit the server shows at the first login.
            self.certificate_failed |= !automatic && UpdateFailure::of_check(e) == UpdateFailure::Certificate;
        }
        match result {
            Ok(answer) => {
                let latest = answer
                    .latest
                    .as_ref()
                    .map_or_else(|| "none".to_string(), |l| l.version.to_string());
                tracing::info!(
                    "gui.update: check.done latest={latest} update_available={} running={}",
                    answer.update_available,
                    self.current
                );
                let newer = answer
                    .latest
                    .filter(|l| answer.update_available && l.version > self.current);
                match newer {
                    Some(offer) if self.staged.as_ref().is_some_and(|s| s.to == offer.version) => {
                        self.status = UpdateStatus::Ready(offer.version);
                    }
                    Some(offer) => {
                        self.forget_staged();
                        self.status = UpdateStatus::Available(offer);
                    }
                    None => {
                        self.forget_staged();
                        self.status = UpdateStatus::UpToDate;
                    }
                }
            }
            Err(e) if automatic => {
                tracing::info!("gui.update: check.failed automatic=true err=\"{e}\"");
                self.status = UpdateStatus::Idle;
            }
            Err(e) => {
                tracing::warn!("gui.update: check.failed err=\"{e}\"");
                self.status = UpdateStatus::Failed {
                    failure: UpdateFailure::of_check(&e),
                    offer: None,
                };
            }
        }
    }

    /// Drops the staged release the server no longer offers, with its staging directory and state.
    fn forget_staged(&mut self) {
        if let Some(staged) = self.staged.take() {
            tracing::info!(
                "gui.update: staged.dropped version={} reason=\"no longer the offered release\"",
                staged.to
            );
            if let Some(layout) = self.install.layout() {
                stage::discard(layout, staged.to);
            }
        }
    }

    fn on_stage_event(&mut self, event: StageEvent) {
        let Some(offer) = self.download.as_ref().map(|r| r.offer.clone()) else {
            return;
        };
        self.status = match event {
            StageEvent::Downloading => UpdateStatus::Downloading(offer),
            StageEvent::Retrying { attempt, of } => UpdateStatus::Retrying { offer, attempt, of },
            StageEvent::Verifying => UpdateStatus::Verifying(offer),
        };
    }

    fn on_downloaded(&mut self, result: Result<StagedRelease, DownloadFailure>, running: Running, waker: &EventWaker) {
        let Running {
            endpoint, hello, offer, ..
        } = running;
        match result {
            Ok(staged) => {
                self.status = UpdateStatus::Ready(staged.to);
                self.staged = Some(staged);
            }
            Err(DownloadFailure::Cancelled) => {
                self.status = UpdateStatus::Available(offer);
            }
            Err(DownloadFailure::Withdrawn) => {
                tracing::info!(
                    "gui.update: release.withdrawn version={} note=\"checking again\"",
                    offer.version
                );
                self.launch_check(endpoint, hello, waker.clone(), false);
            }
            Err(f) => {
                let failure = UpdateFailure::of_download(&f);
                self.certificate_failed |= failure == UpdateFailure::Certificate;
                self.status = UpdateStatus::Failed {
                    failure,
                    offer: Some(offer),
                };
            }
        }
    }
}
