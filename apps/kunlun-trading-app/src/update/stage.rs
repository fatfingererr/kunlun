//! Downloading a release into `.update/staging-<to>/` and verifying it ([`run`]).
//!
//! | Step | What happens |
//! |---|---|
//! | Start | `.update/` is created; `staging-*` directories of other versions are removed, and so is a `staged` state (written again at the end); the volume needs [`needed_space`] (twice the release) free, unless its free space cannot be read |
//! | Connect | every attempt opens a new update connection and sends the hello; the connection tries the endpoint's address and then its backup ports while one cannot be connected to, never after a hello was sent |
//! | Manifest | fetched on every connection. Its SHA-256 must be the one the server announced, its signature must verify with a trusted key and name the manifest's app, version and platform, and the manifest must be the offered version of this App, platform and target, newer than the running version ([`check_release`]). The manifest and signature texts are written into the staging directory; a staging directory holding another manifest is emptied first |
//! | Files | in manifest order. A staged file with the manifest's size and SHA-256 is kept. Otherwise `<path>.partial` is continued from its length (its bytes hashed first; one longer than the manifest's size starts again), hashing what arrives; when complete its size and SHA-256 are compared with the manifest and it is renamed to the staged path (executable on Unix when the manifest says so) |
//! | Verify | the staging directory is checked once more: the signature and every file ([`check_version_dir`]) |
//! | Done | `state.json` says `staged` from the running version to the new one |
//!
//! | Failure | Staged bytes | Then |
//! |---|---|---|
//! | The connection is lost (network, timeout, closed), or a hello is answered 6000 or 6003 | kept | a new connection after each of the retry delays (1 s, 3 s, 10 s); after the last, [`DownloadFailure::Lost`]. A connection that fails before any hello of the run was answered is not tried again ([`DownloadFailure::Unreachable`]): a gateway that predates update connections counts every one against the client's address |
//! | 6001 (`downloads_busy`) | kept | the same file is asked for again on the same connection after `retry_after_ms` (100 ms to 30 s), at most 5 times; not a lost connection |
//! | 4005 `unknown_version` | staging removed | [`DownloadFailure::Withdrawn`]: the release is no longer offered |
//! | 4005 `bad_offset` | that partial removed | the file again from its start, once |
//! | Another server error | kept | [`DownloadFailure::Refused`] |
//! | A file's SHA-256 or size differs | that file removed | downloaded once more; a second time [`DownloadFailure::Corrupt`], staging removed |
//! | More bytes than a file's size | that partial removed | [`DownloadFailure::SizeExceeded`] |
//! | The manifest or its signature does not verify | staging removed | [`DownloadFailure::Security`], no retry |
//! | The cancel flag | kept | [`DownloadFailure::Cancelled`] within about 100 ms |
//! | A local write fails | kept | [`DownloadFailure::Disk`] |
//!
//! A later run continues from what was kept.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use kunlun_client::update::{Endpoint, UpdateClientError, UpdateConnection, UpdateTimeouts};
use kunlun_common::client_update::{
    check_file, check_version_dir, verify_manifest, AppVersion, CheckError, ManifestFile, SignatureCheck, TrustedKeys,
    UpdateManifest, MANIFEST_FILE, SIGNATURE_FILE, TRADING_APP_NAME,
};
use kunlun_common::wire::update::{
    Hello, ReleaseSummary, UpdateError, REASON_BAD_OFFSET, REASON_DOWNLOADS_BUSY, REASON_FILE_IN_FLIGHT,
    REASON_UNKNOWN_VERSION,
};
use sha2::{Digest, Sha256};

use super::disk::{available_space, needed_space};
use super::layout::{partial_path, staged_path, InstallLayout};
use super::state::{self, Phase, UpdateRecord};

/// Pauses before the connections that resume a download after a lost one.
pub const RETRY_DELAYS: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(10)];
/// Answers 6001 `downloads_busy` waited out per file.
const MAX_BUSY_WAITS: u32 = 5;
/// Wait after a 6001 without `retry_after_ms`.
const DEFAULT_BUSY_WAIT: Duration = Duration::from_secs(5);
/// Bounds of the wait after a 6001.
const BUSY_WAIT_MIN: Duration = Duration::from_millis(100);
const BUSY_WAIT_MAX: Duration = Duration::from_secs(30);
/// Longest sleep between two looks at the cancel flag while pausing.
const PAUSE_SLICE: Duration = Duration::from_millis(50);
/// Block size when hashing a partial file.
const HASH_BLOCK: usize = 64 * 1024;

/// What to download, from where, and how to verify it.
#[derive(Debug, Clone)]
pub struct DownloadJob {
    /// The installation directory
    pub layout: InstallLayout,
    /// Where the release is fetched
    pub endpoint: Endpoint,
    /// The hello of every connection: this App's version, platform and target
    pub hello: Hello,
    /// The release the server offered
    pub offer: ReleaseSummary,
    /// The keys a release must be signed with
    pub keys: TrustedKeys,
    /// Timeouts of the connections
    pub timeouts: UpdateTimeouts,
    /// Pauses before resuming after a lost connection, one per retry ([`RETRY_DELAYS`])
    pub retry_delays: Vec<Duration>,
}

/// Progress of a download, written by its thread and read by the window.
#[derive(Debug, Default)]
pub struct Counters {
    /// Bytes of the release staged so far
    pub done: AtomicU64,
    /// Bytes of the release
    pub total: AtomicU64,
    /// The file being downloaded, from 1
    pub file: AtomicU32,
    /// Files of the release
    pub files: AtomicU32,
}

impl Counters {
    /// The values now.
    pub fn snapshot(&self) -> Progress {
        Progress {
            file: self.file.load(Ordering::Relaxed),
            files: self.files.load(Ordering::Relaxed),
            done: self.done.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
        }
    }
}

/// Progress of a download at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    /// The file being downloaded, from 1 (0 before the first)
    pub file: u32,
    /// Files of the release
    pub files: u32,
    /// Bytes staged
    pub done: u64,
    /// Bytes of the release
    pub total: u64,
}

impl Progress {
    /// Share done, `0.0..=1.0`; an empty release is done.
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            1.0
        } else {
            (self.done.min(self.total) as f64 / self.total as f64) as f32
        }
    }

    /// Whole percent done, rounded down.
    pub fn percent(&self) -> u32 {
        if self.total == 0 {
            return 100;
        }
        u32::try_from(u128::from(self.done.min(self.total)) * 100 / u128::from(self.total)).unwrap_or(100)
    }
}

/// A change of phase while a download runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageEvent {
    /// Downloading (again, after a pause)
    Downloading,
    /// The connection was lost; retry `attempt` of `of` comes after a pause
    Retrying {
        /// The retry, from 1
        attempt: u32,
        /// Retries in all
        of: u32,
    },
    /// Every file is staged; the staging directory is checked
    Verifying,
}

/// A release staged and verified, waiting to be installed; what the apply step starts from.
#[derive(Debug, Clone)]
pub struct StagedRelease {
    /// The version that was running when it was staged
    pub from: AppVersion,
    /// Its version
    pub to: AppVersion,
    /// `.update/staging-<to>/`
    pub dir: PathBuf,
    /// Its verified manifest
    pub manifest: UpdateManifest,
}

/// Why a download ended without a staged release. `Display` is English, for the log.
#[derive(Debug, thiserror::Error)]
pub enum DownloadFailure {
    /// The cancel flag was set.
    #[error("cancelled")]
    Cancelled,
    /// The connection was lost and the retries are used up.
    #[error("the connection was lost: {0}")]
    Lost(UpdateClientError),
    /// The first connection failed before any hello was answered; it is not tried again.
    #[error("no answer from the server: {0}")]
    Unreachable(UpdateClientError),
    /// The server refused a request.
    #[error("refused by the server: {0}")]
    Refused(UpdateError),
    /// The server no longer offers the release.
    #[error("the release is no longer offered")]
    Withdrawn,
    /// The manifest or its signature does not verify.
    #[error("security check failed: {0}")]
    Security(String),
    /// A file did not match its manifest entry twice, or the staged release no longer checks out.
    #[error("corrupt download: {0}")]
    Corrupt(String),
    /// The server sent more bytes of a file than the manifest gives it.
    #[error("{0}: the server sent more bytes than the manifest gives the file")]
    SizeExceeded(String),
    /// The volume has less free space than the download asks for.
    #[error("not enough disk space: {needed} bytes needed, {available} available")]
    NoSpace {
        /// Bytes asked for
        needed: u64,
        /// Bytes free
        available: u64,
    },
    /// Writing the staging directory failed.
    #[error("{0}")]
    Disk(String),
    /// The connection could not be used (certificate, address, protocol).
    #[error("{0}")]
    Client(UpdateClientError),
}

impl DownloadFailure {
    /// Whether the staging directory is removed after this failure.
    pub fn discards_staging(&self) -> bool {
        matches!(
            self,
            DownloadFailure::Withdrawn | DownloadFailure::Security(_) | DownloadFailure::Corrupt(_)
        )
    }
}

/// How one attempt ended.
enum Step {
    /// The connection was lost: another attempt may continue.
    Lost(UpdateClientError),
    /// The download ends.
    Fail(DownloadFailure),
}

impl From<DownloadFailure> for Step {
    fn from(f: DownloadFailure) -> Self {
        Step::Fail(f)
    }
}

fn disk(what: impl std::fmt::Display, e: io::Error) -> DownloadFailure {
    DownloadFailure::Disk(format!("{what}: {e}"))
}

fn security(reason: impl Into<String>) -> Step {
    Step::Fail(DownloadFailure::Security(reason.into()))
}

/// What the attempts of one run share.
#[derive(Default)]
struct RunState {
    /// A hello of this run was answered: the server speaks the update protocol.
    answered: bool,
    /// Files that did not match their manifest entry once.
    mismatched: HashSet<String>,
}

/// Downloads `job.offer` into its staging directory and verifies it; see the module documentation.
/// `report` hears every change of phase; `counters` follow the bytes.
pub fn run(
    job: &DownloadJob,
    counters: &Counters,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(StageEvent),
) -> Result<StagedRelease, DownloadFailure> {
    let to = job.offer.version;
    let staging = job.layout.staging_dir(to);
    let update_dir = job.layout.update_dir();
    fs::create_dir_all(&update_dir).map_err(|e| disk(update_dir.display(), e))?;
    remove_stale(&job.layout, to);
    check_space(job)?;
    counters.total.store(job.offer.total_bytes, Ordering::Relaxed);
    counters.files.store(job.offer.files, Ordering::Relaxed);
    counters.file.store(0, Ordering::Relaxed);
    counters.done.store(0, Ordering::Relaxed);
    tracing::info!(
        "gui.update: download.start version={to} files={} bytes={} addr={}",
        job.offer.files,
        job.offer.total_bytes,
        job.endpoint.addr()
    );

    let mut run_state = RunState::default();
    let mut retries = 0usize;
    let result = loop {
        match attempt(job, &staging, counters, cancel, report, &mut run_state) {
            Ok(staged) => {
                break Ok(staged);
            }
            Err(Step::Lost(e)) if run_state.answered && retries < job.retry_delays.len() => {
                let delay = job.retry_delays[retries];
                retries += 1;
                tracing::warn!(
                    "gui.update: download.retry version={to} attempt={retries} of={} delay_ms={} err=\"{e}\"",
                    job.retry_delays.len(),
                    delay.as_millis()
                );
                report(StageEvent::Retrying {
                    attempt: retries as u32,
                    of: job.retry_delays.len() as u32,
                });
                if let Err(Step::Fail(f)) = pause(delay, cancel) {
                    break Err(f);
                }
                report(StageEvent::Downloading);
            }
            Err(Step::Lost(e)) if run_state.answered => {
                break Err(DownloadFailure::Lost(e));
            }
            Err(Step::Lost(e)) => {
                break Err(DownloadFailure::Unreachable(e));
            }
            Err(Step::Fail(f)) => {
                break Err(f);
            }
        }
    };
    match &result {
        Ok(staged) => tracing::info!(
            "gui.update: download.staged version={to} dir=\"{}\"",
            staged.dir.display()
        ),
        Err(f) if f.discards_staging() => {
            tracing::warn!("gui.update: download.failed version={to} staging=removed err=\"{f}\"");
            discard(&job.layout, to);
        }
        Err(f) => tracing::warn!("gui.update: download.failed version={to} staging=kept err=\"{f}\""),
    }
    result
}

/// Removes the staging directory of `to` and a `staged` state naming it.
pub fn discard(layout: &InstallLayout, to: AppVersion) {
    let dir = layout.staging_dir(to);
    if let Err(e) = fs::remove_dir_all(&dir) {
        if e.kind() != io::ErrorKind::NotFound {
            tracing::warn!(
                "gui.update: staging.remove.failed dir=\"{}\" err=\"{e}\"",
                dir.display()
            );
        }
    }
    if let Ok(Some(record)) = state::load(&layout.state_file()) {
        if record.phase == Phase::Staged && record.to == to {
            if let Err(e) = state::remove(&layout.state_file()) {
                tracing::warn!("gui.update: state.remove.failed err=\"{e}\"");
            }
        }
    }
}

/// Removes staging directories of other versions than `to`, and a `staged` state: the run writes
/// it again once the staging directory is complete and verified.
fn remove_stale(layout: &InstallLayout, to: AppVersion) {
    match layout.staging_dirs() {
        Ok(dirs) => {
            for (version, dir) in dirs.into_iter().filter(|(v, _)| *v != Some(to)) {
                match fs::remove_dir_all(&dir) {
                    Ok(()) => tracing::info!(
                        "gui.update: staging.stale.removed dir=\"{}\" version={version:?}",
                        dir.display()
                    ),
                    Err(e) => tracing::warn!(
                        "gui.update: staging.stale.remove.failed dir=\"{}\" err=\"{e}\"",
                        dir.display()
                    ),
                }
            }
        }
        Err(e) => tracing::warn!("gui.update: staging.list.failed err=\"{e}\""),
    }
    if let Ok(Some(record)) = state::load(&layout.state_file()) {
        if record.phase == Phase::Staged {
            match state::remove(&layout.state_file()) {
                Ok(()) => tracing::info!(
                    "gui.update: state.cleared to={} note=\"written again once the download is verified\"",
                    record.to
                ),
                Err(e) => tracing::warn!("gui.update: state.remove.failed err=\"{e}\""),
            }
        }
    }
}

fn check_space(job: &DownloadJob) -> Result<(), DownloadFailure> {
    let needed = needed_space(job.offer.total_bytes);
    match available_space(&job.layout.update_dir()) {
        Ok(available) if available < needed => Err(DownloadFailure::NoSpace { needed, available }),
        Ok(_) => Ok(()),
        Err(e) => {
            tracing::warn!("gui.update: disk.space.unknown err=\"{e}\" note=\"downloading without the check\"");
            Ok(())
        }
    }
}

/// Sleeps `delay`, looking at the cancel flag at least every [`PAUSE_SLICE`].
fn pause(delay: Duration, cancel: &AtomicBool) -> Result<(), Step> {
    let until = Instant::now() + delay;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(Step::Fail(DownloadFailure::Cancelled));
        }
        let now = Instant::now();
        if now >= until {
            return Ok(());
        }
        std::thread::sleep((until - now).min(PAUSE_SLICE));
    }
}

/// How a failed hello ends the attempt.
fn opened(e: UpdateClientError, run_state: &mut RunState) -> Step {
    match e {
        UpdateClientError::Server(err) => {
            run_state.answered = true;
            if matches!(err.code, 6000 | 6003) {
                Step::Lost(UpdateClientError::Server(err))
            } else {
                Step::Fail(DownloadFailure::Refused(err))
            }
        }
        e if e.is_connection_lost() => Step::Lost(e),
        e => Step::Fail(DownloadFailure::Client(e)),
    }
}

/// How a failed request ends the attempt.
fn failed(e: UpdateClientError) -> Step {
    match e {
        UpdateClientError::Server(err) if err.has_reason(REASON_UNKNOWN_VERSION) => {
            Step::Fail(DownloadFailure::Withdrawn)
        }
        UpdateClientError::Server(err) => Step::Fail(DownloadFailure::Refused(err)),
        UpdateClientError::Cancelled => Step::Fail(DownloadFailure::Cancelled),
        UpdateClientError::SizeExceeded { path, .. } => Step::Fail(DownloadFailure::SizeExceeded(path)),
        UpdateClientError::Sink(e) => Step::Fail(disk("writing a downloaded file", e)),
        e if e.is_connection_lost() => Step::Lost(e),
        e => Step::Fail(DownloadFailure::Client(e)),
    }
}

fn attempt(
    job: &DownloadJob,
    staging: &Path,
    counters: &Counters,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(StageEvent),
    run_state: &mut RunState,
) -> Result<StagedRelease, Step> {
    if cancel.load(Ordering::Acquire) {
        return Err(Step::Fail(DownloadFailure::Cancelled));
    }
    let mut conn = UpdateConnection::open(&job.endpoint, &job.hello, job.timeouts).map_err(|e| opened(e, run_state))?;
    run_state.answered = true;
    let manifest = fetch_manifest(&mut conn, job, staging)?;
    counters.files.store(
        u32::try_from(manifest.files.len()).unwrap_or(u32::MAX),
        Ordering::Relaxed,
    );
    counters.total.store(manifest.total_size(), Ordering::Relaxed);
    let mut base = 0u64;
    for (i, file) in manifest.files.iter().enumerate() {
        counters
            .file
            .store(u32::try_from(i + 1).unwrap_or(u32::MAX), Ordering::Relaxed);
        counters.done.store(base, Ordering::Relaxed);
        fetch_file(&mut conn, job, staging, file, base, counters, cancel, run_state)?;
        base = base.saturating_add(file.size);
        counters.done.store(base, Ordering::Relaxed);
    }
    conn.close();
    report(StageEvent::Verifying);
    let manifest = verify_staging(staging, &job.keys, job.offer.version)?;
    let record = UpdateRecord::new(Phase::Staged, job.hello.version, job.offer.version);
    let state_file = job.layout.state_file();
    state::store(&state_file, &record).map_err(|e| Step::Fail(disk(state_file.display(), e)))?;
    Ok(StagedRelease {
        from: job.hello.version,
        to: job.offer.version,
        dir: staging.to_path_buf(),
        manifest,
    })
}

/// Whether `manifest` is the release `to` of this App's platform and target (both from `hello`),
/// newer than the running version (`hello.version`).
pub fn check_release(manifest: &UpdateManifest, hello: &Hello, to: AppVersion) -> Result<(), String> {
    if manifest.app != TRADING_APP_NAME {
        return Err(format!("the manifest is for {}", manifest.app));
    }
    if manifest.version != to {
        return Err(format!(
            "the manifest is version {}, {to} was asked for",
            manifest.version
        ));
    }
    if manifest.platform != hello.platform {
        return Err(format!(
            "the manifest is for platform {}, this App runs on {}",
            manifest.platform, hello.platform
        ));
    }
    if !manifest.supports_target(&hello.target) {
        return Err(format!(
            "the release is not built for {} (targets {:?})",
            hello.target, manifest.targets
        ));
    }
    if manifest.version <= hello.version {
        return Err(format!(
            "version {} is not newer than the running {}",
            manifest.version, hello.version
        ));
    }
    Ok(())
}

fn fetch_manifest(conn: &mut UpdateConnection, job: &DownloadJob, staging: &Path) -> Result<UpdateManifest, Step> {
    let to = job.offer.version;
    let reply = conn.manifest(to).map_err(failed)?;
    let announced = conn
        .hello()
        .latest
        .as_ref()
        .filter(|l| l.version == to)
        .map_or(job.offer.manifest_sha256.clone(), |l| l.manifest_sha256.clone());
    let sha = hex::encode(Sha256::digest(reply.manifest.as_bytes()));
    if sha != announced {
        return Err(security(format!(
            "the manifest's SHA-256 {sha} is not the {announced} the server announced"
        )));
    }
    let signature = reply.signature.ok_or_else(|| security("the release is not signed"))?;
    let verified =
        verify_manifest(reply.manifest.as_bytes(), &signature, &job.keys).map_err(|e| security(e.to_string()))?;
    check_release(&verified.manifest, &job.hello, to).map_err(security)?;
    prepare_staging(staging, &reply.manifest, &signature).map_err(|e| Step::Fail(disk(staging.display(), e)))?;
    tracing::info!(
        "gui.update: manifest.verified version={to} key={} files={} bytes={}",
        verified.key_id,
        verified.manifest.files.len(),
        verified.manifest.total_size()
    );
    Ok(verified.manifest)
}

/// Makes `staging` hold `manifest` and `signature`; a staging directory with another manifest, or
/// with none, is emptied first, since its files may belong to another release.
fn prepare_staging(staging: &Path, manifest: &str, signature: &str) -> io::Result<()> {
    let manifest_path = staging.join(MANIFEST_FILE);
    match fs::read(&manifest_path) {
        Ok(old) if old == manifest.as_bytes() => {}
        Ok(_) => {
            tracing::info!(
                "gui.update: staging.reset dir=\"{}\" reason=\"another manifest\"",
                staging.display()
            );
            fs::remove_dir_all(staging)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if staging.exists() {
                tracing::info!(
                    "gui.update: staging.reset dir=\"{}\" reason=\"no manifest\"",
                    staging.display()
                );
                fs::remove_dir_all(staging)?;
            }
        }
        Err(e) => {
            return Err(e);
        }
    }
    fs::create_dir_all(staging)?;
    write_if_changed(&manifest_path, manifest.as_bytes())?;
    write_if_changed(&staging.join(SIGNATURE_FILE), signature.as_bytes())
}

fn write_if_changed(path: &Path, content: &[u8]) -> io::Result<()> {
    if fs::read(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    fs::write(path, content)
}

/// A writer that hashes what it writes.
struct HashingWriter<'a> {
    file: &'a mut File,
    hasher: &'a mut Sha256,
}

impl Write for HashingWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Opens `path` for appending; returns it, the hash of what it holds and its length. A file
/// longer than `size` is removed and started again.
fn open_partial(path: &Path, size: u64) -> io::Result<(File, Sha256, u64)> {
    let mut hasher = Sha256::new();
    let mut len = 0u64;
    match File::open(path) {
        Ok(mut existing) => {
            if existing.metadata()?.len() > size {
                drop(existing);
                tracing::info!(
                    "gui.update: partial.too_long path=\"{}\" note=\"starting again\"",
                    path.display()
                );
                fs::remove_file(path)?;
            } else {
                let mut buf = vec![0u8; HASH_BLOCK];
                loop {
                    match existing.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            hasher.update(&buf[..n]);
                            len += n as u64;
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) => {
                            return Err(e);
                        }
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(e);
        }
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    Ok((file, hasher, len))
}

fn is_busy(e: &UpdateError) -> bool {
    e.has_reason(REASON_DOWNLOADS_BUSY) || e.has_reason(REASON_FILE_IN_FLIGHT)
}

fn busy_wait(e: &UpdateError) -> Duration {
    e.retry_after_ms
        .map_or(DEFAULT_BUSY_WAIT, Duration::from_millis)
        .clamp(BUSY_WAIT_MIN, BUSY_WAIT_MAX)
}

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

/// Stages one file; see the module documentation.
#[allow(clippy::too_many_arguments)]
fn fetch_file(
    conn: &mut UpdateConnection,
    job: &DownloadJob,
    staging: &Path,
    file: &ManifestFile,
    base: u64,
    counters: &Counters,
    cancel: &AtomicBool,
    run_state: &mut RunState,
) -> Result<(), Step> {
    let staged = staged_path(staging, &file.path);
    if fs::symlink_metadata(&staged).is_ok() {
        match check_file(staging, file) {
            Ok(()) => {
                return Ok(());
            }
            Err(e) => {
                tracing::info!(
                    "gui.update: staged.mismatch path={} err=\"{e}\" note=\"downloading again\"",
                    file.path
                );
                fs::remove_file(&staged).map_err(|e| disk(staged.display(), e))?;
            }
        }
    }
    let partial = partial_path(staging, &file.path);
    if let Some(parent) = partial.parent() {
        fs::create_dir_all(parent).map_err(|e| disk(parent.display(), e))?;
    }
    let (mut busy, mut restarted) = (0u32, false);
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(Step::Fail(DownloadFailure::Cancelled));
        }
        let (mut out, mut hasher, offset) =
            open_partial(&partial, file.size).map_err(|e| disk(partial.display(), e))?;
        counters.done.store(base + offset, Ordering::Relaxed);
        if offset < file.size {
            let result = {
                let mut sink = HashingWriter {
                    file: &mut out,
                    hasher: &mut hasher,
                };
                let progress = |pos: u64| counters.done.store(base + pos, Ordering::Relaxed);
                conn.download(
                    job.offer.version,
                    &file.path,
                    offset,
                    file.size,
                    &mut sink,
                    progress,
                    cancel,
                )
            };
            if let Err(e) = result {
                drop(out);
                match e {
                    UpdateClientError::Server(err) if is_busy(&err) && busy < MAX_BUSY_WAITS => {
                        busy += 1;
                        let wait = busy_wait(&err);
                        tracing::info!(
                            "gui.update: download.busy path={} wait_ms={} times={busy}",
                            file.path,
                            wait.as_millis()
                        );
                        pause(wait, cancel)?;
                        continue;
                    }
                    UpdateClientError::Server(err) if err.has_reason(REASON_BAD_OFFSET) && !restarted => {
                        restarted = true;
                        tracing::info!(
                            "gui.update: download.bad_offset path={} offset={offset} note=\"starting the file again\"",
                            file.path
                        );
                        fs::remove_file(&partial).map_err(|e| disk(partial.display(), e))?;
                        continue;
                    }
                    e @ UpdateClientError::SizeExceeded { .. } => {
                        let _ = fs::remove_file(&partial);
                        return Err(failed(e));
                    }
                    e => {
                        return Err(failed(e));
                    }
                }
            }
        }
        out.sync_all().map_err(|e| disk(partial.display(), e))?;
        drop(out);
        let len = fs::metadata(&partial).map_err(|e| disk(partial.display(), e))?.len();
        if len == file.size && hex::encode(hasher.finalize()) == file.sha256 {
            fs::rename(&partial, &staged).map_err(|e| disk(staged.display(), e))?;
            set_executable(&staged, file.exec).map_err(|e| disk(staged.display(), e))?;
            return Ok(());
        }
        fs::remove_file(&partial).map_err(|e| disk(partial.display(), e))?;
        if !run_state.mismatched.insert(file.path.clone()) {
            return Err(Step::Fail(DownloadFailure::Corrupt(format!(
                "{} does not match the manifest a second time",
                file.path
            ))));
        }
        tracing::warn!(
            "gui.update: file.mismatch path={} bytes={len} note=\"downloading it once more\"",
            file.path
        );
    }
}

/// Checks the staged release once more: signature and every file.
fn verify_staging(staging: &Path, keys: &TrustedKeys, to: AppVersion) -> Result<UpdateManifest, Step> {
    match check_version_dir(staging, SignatureCheck::Verify(keys)) {
        Ok(checked) if checked.manifest.version == to => Ok(checked.manifest),
        Ok(checked) => Err(security(format!(
            "the staged manifest is version {}, not {to}",
            checked.manifest.version
        ))),
        Err(e @ CheckError::Io { .. }) => Err(Step::Fail(DownloadFailure::Disk(e.to_string()))),
        Err(
            e @ (CheckError::Signature(_)
            | CheckError::Manifest(_)
            | CheckError::MissingManifest
            | CheckError::MissingSignature
            | CheckError::SignatureNotText
            | CheckError::FileTooLarge { .. }),
        ) => Err(security(e.to_string())),
        Err(e) => Err(Step::Fail(DownloadFailure::Corrupt(e.to_string()))),
    }
}
