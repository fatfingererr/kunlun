//! The release catalog: which versions `[client_update] root` offers, per platform.
//!
//! A scan reads `<root>/<platform>/` for every configured platform:
//!
//! | Entry | Outcome |
//! |---|---|
//! | A directory whose name is not a strict `MAJOR.MINOR.PATCH` (`.incoming-0.0.3`, `0.0.3-rc1`, `old`) | ignored (listed as such) |
//! | A strict name that is a symbolic link or not a directory | skipped |
//! | A version directory holding a `YANKED` file | skipped (`yanked`) |
//! | A version directory whose `update-manifest.json` is missing or invalid, is not the trading App's, names another platform or version, lists a protected path, or one of whose listed files is missing, of another size or another SHA-256 (an incomplete copy) | skipped, with the reason |
//! | A version directory without `update-manifest.json.minisig` while `require_signature` is on, or with a signature whose trusted comment names another release | skipped |
//! | Everything else | offered |
//!
//! Anything else in the platform directory (plain files) is not looked at. A missing root or
//! platform directory offers nothing; a root that cannot be read makes the catalog unavailable
//! (E6000).
//!
//! Checking a version hashes every listed file, so the result is cached per version directory
//! together with the size and modification time of the manifest, the signature and every listed
//! file; a later scan stats those files and reuses the result while none of them changed. A
//! directory that changes while it is being checked is skipped and checked again by the next
//! scan. Scans run on the blocking thread pool, one at a time: a hello starts one when the last
//! scan is older than `rescan_ms` (or the catalog was marked stale because a served file changed),
//! and `POST /admin/client-update/rescan` starts one at once.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};

use kunlun_common::client_update::{
    check_layout, check_version_dir, join_manifest_path, AppVersion, SignatureCheck, UpdateManifest, MANIFEST_FILE,
    SIGNATURE_FILE, TRADING_APP_NAME,
};
use sha2::{Digest, Sha256};
use tracing::{debug, info, warn};

use crate::config::ClientUpdateConfig;

/// Name of the marker file that withdraws a version.
pub const YANKED_FILE: &str = "YANKED";

/// Size and modification time of a file, compared to tell whether it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    /// Size in bytes.
    pub size: u64,
    /// Modification time, where the file system keeps one.
    pub modified: Option<SystemTime>,
}

impl Stamp {
    /// Stamp of `meta`.
    pub fn of(meta: &fs::Metadata) -> Self {
        Self {
            size: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

/// An offered version.
#[derive(Debug)]
pub struct Release {
    /// Platform directory.
    pub platform: String,
    /// The version directory.
    pub dir: PathBuf,
    /// Its validated manifest.
    pub manifest: UpdateManifest,
    /// `update-manifest.json` exactly as stored.
    pub manifest_text: String,
    /// SHA-256 (lowercase hex) of `manifest_text`'s bytes.
    pub manifest_sha256: String,
    /// `update-manifest.json.minisig` exactly as stored, when the directory has one.
    pub signature: Option<String>,
    /// Stamp of every listed file when it was checked, by manifest path.
    pub stamps: HashMap<String, Stamp>,
}

impl Release {
    /// The version.
    pub fn version(&self) -> AppVersion {
        self.manifest.version
    }
}

/// A version directory that is not offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// Directory name (the version).
    pub dir: String,
    /// Why.
    pub reason: String,
}

/// The catalog of one platform.
#[derive(Debug, Clone, Default)]
pub struct PlatformCatalog {
    /// Platform directory name.
    pub platform: String,
    /// Offered versions, newest first.
    pub releases: Vec<Arc<Release>>,
    /// Version directories not offered, by name.
    pub skipped: Vec<Skipped>,
    /// Directories whose name is not a version.
    pub ignored: Vec<String>,
    /// Why the platform directory could not be read.
    pub error: Option<String>,
}

/// State of the root at the last scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootState {
    /// Not scanned yet.
    Unscanned,
    /// A readable directory.
    Ok,
    /// Does not exist: nothing is offered.
    Missing,
    /// Cannot be read: the catalog is unavailable.
    Error(String),
}

impl RootState {
    /// Text form for the administration interface.
    pub fn as_text(&self) -> String {
        match self {
            RootState::Unscanned => "unscanned".into(),
            RootState::Ok => "ok".into(),
            RootState::Missing => "missing".into(),
            RootState::Error(e) => format!("error: {e}"),
        }
    }
}

/// The result of one scan.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// When the scan started (Unix milliseconds); `None` before the first scan.
    pub scanned_at_ms: Option<u64>,
    /// How long the scan took.
    pub scan_ms: u64,
    /// The root.
    pub root: RootState,
    /// Every configured platform, in configuration order.
    pub platforms: Vec<PlatformCatalog>,
}

impl Snapshot {
    fn unscanned(platforms: &[String]) -> Self {
        Self {
            scanned_at_ms: None,
            scan_ms: 0,
            root: RootState::Unscanned,
            platforms: platforms
                .iter()
                .map(|p| PlatformCatalog {
                    platform: p.clone(),
                    ..PlatformCatalog::default()
                })
                .collect(),
        }
    }

    /// The catalog of `platform`, when it is configured.
    pub fn platform(&self, platform: &str) -> Option<&PlatformCatalog> {
        self.platforms.iter().find(|p| p.platform == platform)
    }

    /// The newest offered version of `platform` built for `target`.
    pub fn latest_for(&self, platform: &str, target: &str) -> Option<&Arc<Release>> {
        self.platform(platform)?
            .releases
            .iter()
            .find(|r| r.manifest.supports_target(target))
    }

    /// The offered `version` of `platform`.
    pub fn release(&self, platform: &str, version: AppVersion) -> Option<&Arc<Release>> {
        self.platform(platform)?
            .releases
            .iter()
            .find(|r| r.version() == version)
    }

    /// Why the catalog cannot answer for `platform`: the root or the platform directory cannot be
    /// read.
    pub fn unavailable(&self, platform: &str) -> Option<String> {
        if let RootState::Error(e) = &self.root {
            return Some(format!("the release root cannot be read: {e}"));
        }
        self.platform(platform)
            .and_then(|p| p.error.clone())
            .map(|e| format!("the {platform} release directory cannot be read: {e}"))
    }
}

/// A version directory's last check.
#[derive(Debug, Clone)]
struct CachedDir {
    manifest: Option<Stamp>,
    signature: Option<Stamp>,
    require_signature: bool,
    files: Vec<(String, Option<Stamp>)>,
    outcome: Result<Arc<Release>, String>,
    /// Whether a later scan may reuse the outcome while the stamps stay the same.
    reusable: bool,
}

/// What a scan logs about: skip reasons by `platform/version` and the offered versions.
#[derive(Debug, Default)]
struct Logged {
    skips: HashMap<String, String>,
    offered: String,
    root: Option<RootState>,
}

struct ScanState {
    scanned: Option<Instant>,
    cache: HashMap<PathBuf, CachedDir>,
    logged: Logged,
}

/// The catalog of `[client_update] root`.
pub struct Catalog {
    root: PathBuf,
    platforms: Vec<String>,
    require_signature: bool,
    rescan_every: Duration,
    stale: AtomicBool,
    current: RwLock<Arc<Snapshot>>,
    state: tokio::sync::Mutex<ScanState>,
}

impl Catalog {
    /// The catalog of `cfg`, not scanned yet.
    pub fn new(cfg: &ClientUpdateConfig) -> Self {
        Self {
            root: cfg.root.clone(),
            platforms: cfg.platforms.clone(),
            require_signature: cfg.require_signature,
            rescan_every: Duration::from_millis(cfg.rescan_ms),
            stale: AtomicBool::new(false),
            current: RwLock::new(Arc::new(Snapshot::unscanned(&cfg.platforms))),
            state: tokio::sync::Mutex::new(ScanState {
                scanned: None,
                cache: HashMap::new(),
                logged: Logged::default(),
            }),
        }
    }

    /// The release root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The configured platforms.
    pub fn platforms(&self) -> &[String] {
        &self.platforms
    }

    /// The last scan's result, without scanning.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.current
            .read()
            .map(|s| s.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    /// Makes the next [`refresh`](Self::refresh) scan, whatever `rescan_ms` says.
    pub fn mark_stale(&self) {
        self.stale.store(true, Ordering::Relaxed);
    }

    /// The catalog, scanned first when `force`, when it was never scanned, when it is stale, or
    /// when the last scan is older than `rescan_ms`. Concurrent callers wait for one scan.
    pub async fn refresh(&self, force: bool) -> Arc<Snapshot> {
        let mut st = self.state.lock().await;
        let due =
            force || self.stale.load(Ordering::Relaxed) || st.scanned.is_none_or(|t| t.elapsed() >= self.rescan_every);
        if !due {
            return self.snapshot();
        }
        self.stale.store(false, Ordering::Relaxed);
        let started = Instant::now();
        let job = ScanJob {
            root: self.root.clone(),
            platforms: self.platforms.clone(),
            require_signature: self.require_signature,
            cache: std::mem::take(&mut st.cache),
        };
        let (snapshot, cache) = match tokio::task::spawn_blocking(move || job.run()).await {
            Ok(done) => done,
            Err(e) => {
                let mut s = Snapshot::unscanned(&self.platforms);
                s.root = RootState::Error(format!("the scan failed: {e}"));
                (s, HashMap::new())
            }
        };
        st.cache = cache;
        st.scanned = Some(started);
        let mut snapshot = snapshot;
        snapshot.scan_ms = started.elapsed().as_millis() as u64;
        log_changes(&mut st.logged, &self.root, &snapshot);
        let snapshot = Arc::new(snapshot);
        match self.current.write() {
            Ok(mut cur) => *cur = snapshot.clone(),
            Err(p) => *p.into_inner() = snapshot.clone(),
        }
        snapshot
    }
}

fn log_changes(logged: &mut Logged, root: &Path, s: &Snapshot) {
    if logged.root.as_ref() != Some(&s.root) {
        match &s.root {
            RootState::Missing => warn!(
                "system.update: catalog.root.missing root=\"{}\" (nothing is offered until it exists)",
                root.display()
            ),
            RootState::Error(e) => warn!(
                "system.update: catalog.root.unreadable root=\"{}\" err=\"{e}\"",
                root.display()
            ),
            RootState::Ok if logged.root.is_some() => {
                info!("system.update: catalog.root.ok root=\"{}\"", root.display())
            }
            _ => {}
        }
        logged.root = Some(s.root.clone());
    }
    let mut skips = HashMap::new();
    for p in &s.platforms {
        if let Some(e) = &p.error {
            skips.insert(p.platform.clone(), e.clone());
        }
        for k in &p.skipped {
            skips.insert(format!("{}/{}", p.platform, k.dir), k.reason.clone());
        }
    }
    for (dir, reason) in &skips {
        if logged.skips.get(dir) != Some(reason) {
            warn!("system.update: catalog.skip dir=\"{dir}\" reason=\"{reason}\"");
        }
    }
    logged.skips = skips;
    let offered = s
        .platforms
        .iter()
        .map(|p| {
            let versions: Vec<String> = p.releases.iter().map(|r| r.version().to_string()).collect();
            format!("{}=[{}]", p.platform, versions.join(","))
        })
        .collect::<Vec<_>>()
        .join(" ");
    if offered != logged.offered {
        info!("system.update: catalog.offered {offered} ms={}", s.scan_ms);
        logged.offered = offered;
    } else {
        debug!("system.update: catalog.scan unchanged ms={}", s.scan_ms);
    }
}

/// One scan, run on the blocking thread pool; takes the cache and hands back the new one.
struct ScanJob {
    root: PathBuf,
    platforms: Vec<String>,
    require_signature: bool,
    cache: HashMap<PathBuf, CachedDir>,
}

impl ScanJob {
    fn run(mut self) -> (Snapshot, HashMap<PathBuf, CachedDir>) {
        let scanned_at_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .ok();
        let mut snapshot = Snapshot::unscanned(&self.platforms);
        snapshot.scanned_at_ms = scanned_at_ms;
        let mut cache = HashMap::new();
        snapshot.root = match fs::metadata(&self.root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => RootState::Missing,
            Err(e) => RootState::Error(e.to_string()),
            Ok(m) if !m.is_dir() => RootState::Error("not a directory".into()),
            Ok(_) => RootState::Ok,
        };
        if snapshot.root != RootState::Ok {
            return (snapshot, cache);
        }
        for p in &mut snapshot.platforms {
            self.scan_platform(p, &mut cache);
        }
        (snapshot, cache)
    }

    fn scan_platform(&mut self, out: &mut PlatformCatalog, cache: &mut HashMap<PathBuf, CachedDir>) {
        let pdir = self.root.join(&out.platform);
        let entries = match fs::read_dir(&pdir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(e) => {
                out.error = Some(e.to_string());
                return;
            }
        };
        let mut skipped = BTreeMap::new();
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    out.error = Some(e.to_string());
                    return;
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(e) => {
                    skipped.insert(name, format!("cannot read the entry: {e}"));
                    continue;
                }
            };
            if name.parse::<AppVersion>().is_err() {
                if file_type.is_dir() || file_type.is_symlink() {
                    out.ignored.push(name);
                }
                continue;
            }
            if file_type.is_symlink() {
                skipped.insert(
                    name,
                    "is a symbolic link; a version directory must be a real directory".into(),
                );
                continue;
            }
            if !file_type.is_dir() {
                skipped.insert(name, "is not a directory".into());
                continue;
            }
            let dir = pdir.join(&name);
            let cached = self.cache.remove(&dir);
            if fs::symlink_metadata(dir.join(YANKED_FILE)).is_ok() {
                // Kept, so taking the marker away again needs no new hashing.
                if let Some(c) = cached {
                    cache.insert(dir, c);
                }
                skipped.insert(name, "yanked".into());
                continue;
            }
            let checked = self.check_dir(&dir, &out.platform, cached);
            match &checked.outcome {
                Ok(r) => out.releases.push(r.clone()),
                Err(reason) => {
                    skipped.insert(name, reason.clone());
                }
            }
            cache.insert(dir, checked);
        }
        out.releases.sort_by_key(|r| std::cmp::Reverse(r.version()));
        out.ignored.sort();
        out.skipped = skipped
            .into_iter()
            .map(|(dir, reason)| Skipped { dir, reason })
            .collect();
    }

    /// Checks one version directory, reusing `cached` when none of its files changed.
    fn check_dir(&self, dir: &Path, platform: &str, cached: Option<CachedDir>) -> CachedDir {
        let manifest = stamp(&dir.join(MANIFEST_FILE));
        let signature = stamp(&dir.join(SIGNATURE_FILE));
        let uncacheable = |reason: String| CachedDir {
            manifest: None,
            signature: None,
            require_signature: self.require_signature,
            files: Vec::new(),
            outcome: Err(reason),
            reusable: false,
        };
        let (manifest, signature) = match (manifest, signature) {
            (Ok(m), Ok(s)) => (m, s),
            (Err(e), _) => return uncacheable(format!("{MANIFEST_FILE}: {e}")),
            (_, Err(e)) => return uncacheable(format!("{SIGNATURE_FILE}: {e}")),
        };
        if let Some(c) = cached {
            if c.reusable
                && c.manifest == manifest
                && c.signature == signature
                && c.require_signature == self.require_signature
            {
                let unchanged = c
                    .files
                    .iter()
                    .all(|(path, before)| stamp(&join_manifest_path(dir, path)).ok().flatten() == *before);
                if unchanged {
                    return c;
                }
            }
        }
        let listed = listed_files(dir);
        let before: Vec<(String, Option<Stamp>)> = listed
            .iter()
            .map(|p| (p.clone(), stamp(&join_manifest_path(dir, p)).ok().flatten()))
            .collect();
        let outcome = self.check_release(dir, platform, signature.is_some());
        let after: Vec<(String, Option<Stamp>)> = listed
            .iter()
            .map(|p| (p.clone(), stamp(&join_manifest_path(dir, p)).ok().flatten()))
            .collect();
        let still = (
            stamp(&dir.join(MANIFEST_FILE)).ok().flatten(),
            stamp(&dir.join(SIGNATURE_FILE)).ok().flatten(),
        );
        if before != after || still != (manifest, signature) {
            return uncacheable("the directory changed while it was being checked".into());
        }
        let outcome = outcome.map(|mut r| {
            r.stamps = after.iter().filter_map(|(p, s)| s.map(|s| (p.clone(), s))).collect();
            Arc::new(r)
        });
        CachedDir {
            manifest,
            signature,
            require_signature: self.require_signature,
            files: after,
            outcome,
            reusable: true,
        }
    }

    fn check_release(&self, dir: &Path, platform: &str, has_signature: bool) -> Result<Release, String> {
        let check = if self.require_signature || has_signature {
            SignatureCheck::RequirePresent
        } else {
            SignatureCheck::Skip
        };
        let checked = check_version_dir(dir, check).map_err(|e| e.to_string())?;
        check_layout(dir, &checked.manifest).map_err(|e| e.to_string())?;
        if checked.manifest.app != TRADING_APP_NAME {
            return Err(format!(
                "the manifest is for {:?}, not {TRADING_APP_NAME}",
                checked.manifest.app
            ));
        }
        let manifest_sha256 = hex::encode(Sha256::digest(&checked.manifest_bytes));
        let manifest_text =
            String::from_utf8(checked.manifest_bytes).map_err(|_| format!("{MANIFEST_FILE} is not UTF-8"))?;
        Ok(Release {
            platform: platform.to_string(),
            dir: dir.to_path_buf(),
            manifest: checked.manifest,
            manifest_text,
            manifest_sha256,
            signature: checked.signature,
            stamps: HashMap::new(),
        })
    }
}

/// Stamp of the file at `path` without following a final symbolic link: `None` when it does not
/// exist; a symbolic link is an error.
fn stamp(path: &Path) -> Result<Option<Stamp>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err("is a symbolic link".into()),
        Ok(m) => Ok(Some(Stamp::of(&m))),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Paths the manifest of `dir` lists, when it can be read; the check proper reads it again.
fn listed_files(dir: &Path) -> Vec<String> {
    fs::read(dir.join(MANIFEST_FILE))
        .ok()
        .and_then(|b| UpdateManifest::parse(&b).ok())
        .map(|m| m.files.into_iter().map(|f| f.path).collect())
        .unwrap_or_default()
}
