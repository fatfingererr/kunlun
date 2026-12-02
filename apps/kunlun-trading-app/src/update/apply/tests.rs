//! The apply step, its roll-back and recovery, the handoff from the running App, the start of the
//! App after an update, and the window's install dialog, all in temporary installation
//! directories. Processes are stand-ins ([`Recording`]): nothing is started and no window opens.
//!
//! The fixture is an installation of 0.0.1 (its manifest, package files, and the user's `.env`,
//! certificates, logs and own files) with 0.0.2 staged and signed by a test key: 0.0.2 replaces
//! the executables, the template and the README, adds `docs/new/guide.md` in a new folder, and no
//! longer has `docs/old.md`. Installing it makes 14 moves: `docs/old.md` to the backup, then
//! backup and install of each replaced file, a single install of the new document, the manifest
//! and its signature last.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use kunlun_common::client_update::{
    trusted_comment, AppVersion, ManifestFile, UpdateManifest, MANIFEST_FILE, MANIFEST_FORMAT, SIGNATURE_FILE,
    TRADING_APP_NAME,
};
use sha2::{Digest, Sha256};

use super::*;
use crate::app::{InstallFlow, TradingApp};
use crate::config::{parse_args, AppConfig, ConnectionConfig};
use crate::model::log::LogLevel;
use crate::model::notices::{NoticeKind, UpdateNotice};
use crate::update::current_version;
use crate::update::handoff::{self, HandoffError, HandoffState};
use crate::update::launch::tests::{Behaviour, FakeProcess, Recording, Refusing};
use crate::update::stage::StagedRelease;
use crate::update::startup::{self, StartAction, StartReport};
use crate::update::tests::{next_version, platform, texts, TestKey};
use crate::update::updater::{Install, UpdateStatus, Updater};

const FROM: AppVersion = AppVersion::new(0, 0, 1);
const TO: AppVersion = AppVersion::new(0, 0, 2);
const EXE: &str = "kunlun-trading-app.exe";
const DATE: &str = "2026-11-20";
const OLD_TEMPLATE: &str = "# Gateway address\nKUNLUN_GATEWAY_ADDR=\n\n# Interface language\nKUNLUN_GUI_LANG=\n\n# Time zone\nKUNLUN_GUI_TZ=\n";
/// The gateway part of [`OLD_TEMPLATE`]; 0.0.2's template adds the backup ports right after it.
const OLD_GATEWAY: &str = "# Gateway address\nKUNLUN_GATEWAY_ADDR=\n";
const NEW_KEY_NOTE: &str = "# Backup ports of the gateway; empty means 8889,8890, none means no backup port";
const NEW_KEY: &str = "KUNLUN_GATEWAY_BACKUP_PORTS";
/// The App's own template.
const APP_TEMPLATE: &str = include_str!("../../../package/.env.example");
const ENV: &str = "# mine\r\nKUNLUN_GATEWAY_ADDR=gw.example.com:8888\r\nKUNLUN_PASSWORD=\"s3cret #1\"\r\n";
/// Moves the fixture's installation makes.
const MOVES: usize = 14;

/// Files of a version: path, content, executable.
type PackageFiles = Vec<(&'static str, Vec<u8>, bool)>;

/// Files of the installed version: path, content, executable.
fn old_files() -> Vec<(&'static str, Vec<u8>, bool)> {
    vec![
        (".env.example", OLD_TEMPLATE.into(), false),
        ("README.md", b"old readme\n".to_vec(), false),
        ("docs/old.md", b"only in 0.0.1\n".to_vec(), false),
        ("kunlun-cli.exe", b"old cli".to_vec(), true),
        (EXE, b"old app".to_vec(), true),
    ]
}

/// Files of the staged version.
fn new_files() -> Vec<(&'static str, Vec<u8>, bool)> {
    vec![
        (".env.example", new_template().into_bytes(), false),
        ("README.md", b"new readme\n".to_vec(), false),
        ("docs/new/guide.md", b"new in 0.0.2\n".to_vec(), false),
        ("kunlun-cli.exe", b"new cli".to_vec(), true),
        (EXE, b"new app".to_vec(), true),
    ]
}

/// The template of 0.0.2: [`OLD_TEMPLATE`] with the backup ports after the gateway address.
fn new_template() -> String {
    OLD_TEMPLATE.replacen(OLD_GATEWAY, &format!("{OLD_GATEWAY}\n{NEW_KEY_NOTE}\n{NEW_KEY}=\n"), 1)
}

/// The user's files, never touched.
const USER_FILES: [(&str, &str); 5] = [
    ("ca.pem", "user ca"),
    ("certs/ca.pem", "user certs ca"),
    ("logs/old.log", "a log"),
    ("notes.txt", "my notes"),
    ("docs/mine.md", "my own document in a package folder"),
];

fn manifest_of(version: AppVersion, files: &[(&'static str, Vec<u8>, bool)]) -> UpdateManifest {
    UpdateManifest {
        format: MANIFEST_FORMAT,
        app: TRADING_APP_NAME.into(),
        version,
        platform: platform().into(),
        targets: vec![crate::build_info::TARGET.into()],
        published_at: "2026-11-20T08:00:00Z".into(),
        commit: "1a2b3c4".into(),
        entry: EXE.into(),
        env_template: ".env.example".into(),
        notes: None,
        files: files
            .iter()
            .map(|(path, content, exec)| ManifestFile {
                path: path.to_string(),
                size: content.len() as u64,
                sha256: hex::encode(Sha256::digest(content)),
                exec: *exec,
            })
            .collect(),
        build: None,
    }
}

fn write(path: &Path, content: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// What lists the installed version's files.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OldList {
    Manifest,
    Sha256Sums,
}

/// An installation of `from` with `to` staged.
struct Fixture {
    /// Removed with the fixture
    _dir: tempfile::TempDir,
    layout: InstallLayout,
    key: TestKey,
    from: AppVersion,
    to: AppVersion,
    manifest: UpdateManifest,
    manifest_text: String,
    signature: String,
}

impl Fixture {
    fn new() -> Self {
        Self::between(FROM, TO, OldList::Manifest)
    }

    fn between(from: AppVersion, to: AppVersion, list: OldList) -> Self {
        Self::build(from, to, list, old_files(), new_files())
    }

    /// An installation of [`FROM`] whose manifest lists `installed`, with [`TO`] staged with `staged`.
    fn with_files(installed: PackageFiles, staged: PackageFiles) -> Self {
        Self::build(FROM, TO, OldList::Manifest, installed, staged)
    }

    fn build(from: AppVersion, to: AppVersion, list: OldList, installed: PackageFiles, staged: PackageFiles) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let install = dir.path().join("kunlun app");
        let layout = InstallLayout::new(&install);
        for (path, content, _) in &installed {
            write(&join_manifest_path(&install, path), content);
        }
        match list {
            OldList::Manifest => {
                write(
                    &install.join(MANIFEST_FILE),
                    serde_json::to_vec_pretty(&manifest_of(from, &installed)).unwrap(),
                );
                write(&install.join(SIGNATURE_FILE), "old signature");
            }
            OldList::Sha256Sums => {
                let mut lines: Vec<String> = installed
                    .iter()
                    .map(|(p, c, _)| format!("{}  {p}", hex::encode(Sha256::digest(c))))
                    .collect();
                lines.push(format!("{}  ca.pem", "ab".repeat(32)));
                write(&install.join(plan::SHA256SUMS), lines.join("\n") + "\n");
            }
        }
        write(&install.join(ENV_FILE), ENV);
        for (path, content) in USER_FILES {
            write(&join_manifest_path(&install, path), content);
        }
        // A backup of an earlier update, which this one replaces.
        write(&layout.backup_dir(AppVersion::new(0, 0, 0)).join("README.md"), "older");

        let key = TestKey::new();
        let staging = layout.staging_dir(to);
        let files = staged;
        for (path, content, _) in &files {
            write(&join_manifest_path(&staging, path), content);
        }
        let manifest = manifest_of(to, &files);
        let manifest_text = serde_json::to_string_pretty(&manifest).unwrap();
        let signature = key.sign(manifest_text.as_bytes(), &trusted_comment(&manifest));
        write(&staging.join(MANIFEST_FILE), &manifest_text);
        write(&staging.join(SIGNATURE_FILE), &signature);
        state::store(&layout.state_file(), &UpdateRecord::new(Phase::Staged, from, to)).unwrap();
        Self {
            _dir: dir,
            layout,
            key,
            from,
            to,
            manifest,
            manifest_text,
            signature,
        }
    }

    fn install(&self) -> &Path {
        self.layout.install_dir()
    }

    fn job(&self) -> ApplyJob {
        ApplyJob {
            layout: self.layout.clone(),
            from: self.from,
            to: self.to,
            keys: Some(self.key.trusted()),
            platform: platform().into(),
            target: crate::build_info::TARGET.into(),
            entry: EXE.into(),
            date: DATE.into(),
            timing: Timing {
                lock_wait: Duration::from_secs(5),
                poll: Duration::from_millis(10),
                rename_budget: Duration::from_secs(2),
                confirm_wait: Duration::from_secs(5),
            },
            fault: None,
        }
    }

    /// Every file of the installation outside `.update/`, by its `/`-separated path.
    fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                if rel == ".update" {
                    continue;
                }
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(self.install(), self.install(), &mut out);
        out
    }

    fn read(&self, path: &str) -> Vec<u8> {
        fs::read(join_manifest_path(self.install(), path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn backup(&self, path: &str) -> Vec<u8> {
        fs::read(join_manifest_path(&self.layout.backup_dir(self.from), path))
            .unwrap_or_else(|e| panic!("backup {path}: {e}"))
    }

    fn state(&self) -> UpdateRecord {
        state::load(&self.layout.state_file()).unwrap().expect("a state")
    }

    /// Whether the staged release still verifies, as after an undo.
    fn staging_verifies(&self) -> bool {
        check_version_dir(
            &self.layout.staging_dir(self.to),
            SignatureCheck::Verify(&self.key.trusted()),
        )
        .is_ok()
    }

    fn staged(&self) -> StagedRelease {
        StagedRelease {
            from: self.from,
            to: self.to,
            dir: self.layout.staging_dir(self.to),
            manifest: self.manifest.clone(),
        }
    }
}

/// What the stand-in for the new version does when it is started.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NewApp {
    /// Writes `confirmed` at once and runs
    Confirms,
    /// Runs without confirming
    Hangs,
    /// Ends at once
    Exits,
    /// Cannot be started
    CannotStart,
}

/// The stand-ins of a run: the launches, whether the new version was killed, and the state the
/// new version found when it was started.
struct Stand {
    launcher: Arc<Recording>,
    killed: Arc<AtomicBool>,
    seen: Arc<Mutex<Option<UpdateRecord>>>,
}

impl Stand {
    fn new(layout: &InstallLayout, new_app: NewApp) -> Self {
        let killed = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(None));
        let (state_file, killed2, seen2) = (layout.state_file(), killed.clone(), seen.clone());
        let behaviour: Behaviour = Box::new(
            move |_: &Path, args: &[OsString], _: &Path| -> std::io::Result<Box<dyn Launched>> {
                if args.first().map(|a| a.to_string_lossy().into_owned()).as_deref() != Some(ARG_UPDATED_FROM) {
                    // The previous version, started after a roll-back.
                    return Ok(Box::new(FakeProcess::running()));
                }
                let record = state::load(&state_file).unwrap();
                *seen2.lock().unwrap() = record.clone();
                match new_app {
                    NewApp::Confirms => {
                        let record = record.unwrap();
                        state::store(
                            &state_file,
                            &UpdateRecord::new(Phase::Confirmed, record.from, record.to),
                        )
                        .unwrap();
                        Ok(Box::new(FakeProcess {
                            exit: None,
                            killed: killed2.clone(),
                        }))
                    }
                    NewApp::Hangs => Ok(Box::new(FakeProcess {
                        exit: None,
                        killed: killed2.clone(),
                    })),
                    NewApp::Exits => Ok(Box::new(FakeProcess::ended("exit code: 3"))),
                    NewApp::CannotStart => Err(std::io::Error::other("no such file")),
                }
            },
        );
        Self {
            launcher: Arc::new(Recording::new(behaviour)),
            killed,
            seen,
        }
    }

    /// Launches: program, arguments.
    fn launches(&self) -> Vec<(PathBuf, Vec<String>)> {
        self.launcher.launches().into_iter().map(|(p, a, _)| (p, a)).collect()
    }
}

fn updated_from(f: &Fixture) -> (PathBuf, Vec<String>) {
    (f.install().join(EXE), vec![ARG_UPDATED_FROM.into(), f.from.to_string()])
}

fn update_failed(f: &Fixture, reason: &str) -> (PathBuf, Vec<String>) {
    (f.install().join(EXE), vec![ARG_UPDATE_FAILED.into(), reason.into()])
}

/// Everything of a roll-back: the installation as before, the staged release back in staging,
/// `rolled_back` with `reason`, no journal, no new folder.
fn assert_rolled_back(f: &Fixture, before: &BTreeMap<String, Vec<u8>>, reason: &str) {
    assert_eq!(&f.snapshot(), before, "the installation is as it was");
    assert!(f.staging_verifies(), "the staged release is back in staging");
    let record = f.state();
    assert_eq!(
        (record.phase, record.from, record.to, record.reason.as_deref()),
        (Phase::RolledBack, f.from, f.to, Some(reason))
    );
    assert!(!f.layout.journal_file().exists());
    assert!(
        !f.install().join("docs").join("new").exists(),
        "the folder the update created is gone"
    );
}

// ------------------------------------------------------------------------------- the apply step

#[test]
fn a_staged_release_is_installed_and_the_new_version_confirms() {
    let f = Fixture::new();
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    assert_eq!(run(&f.job(), stand.launcher.as_ref()), Outcome::Confirmed);

    // The new files are in place, the removed one is gone, the user's files are untouched.
    for (path, content, _) in new_files() {
        assert_eq!(f.read(path), content, "{path}");
    }
    assert!(!f.install().join("docs").join("old.md").exists());
    for (path, content) in USER_FILES {
        assert_eq!(f.read(path), content.as_bytes(), "{path}");
    }
    // The installed manifest is the new one, so the next update knows these files.
    assert_eq!(f.read(MANIFEST_FILE), f.manifest_text.as_bytes());
    assert_eq!(f.read(SIGNATURE_FILE), f.signature.as_bytes());
    // The backup holds what was replaced or removed, and the .env before the merge.
    for (path, content, _) in old_files() {
        assert_eq!(f.backup(path), content, "{path}");
    }
    assert_eq!(
        f.backup(MANIFEST_FILE),
        serde_json::to_vec_pretty(&manifest_of(FROM, &old_files())).unwrap()
    );
    assert_eq!(f.backup(SIGNATURE_FILE), b"old signature");
    assert_eq!(f.backup(ENV_FILE), ENV.as_bytes());
    assert!(
        !f.layout.backup_dir(AppVersion::new(0, 0, 0)).exists(),
        "one backup generation is kept"
    );
    // .env: the key new in 0.0.2 is added at the end with its comment and an empty value, in the
    // file's CRLF; nothing else. The empty value is the default backup ports.
    let env = String::from_utf8(f.read(ENV_FILE)).unwrap();
    assert_eq!(
        env,
        format!(
            "{ENV}\r\n{}\r\n{NEW_KEY_NOTE}\r\n{NEW_KEY}=\r\n",
            envmerge::marker(TO, DATE)
        )
    );
    // The App ignores the connection keys of `.env`, with a note; the connection comes from the
    // connection file, here the defaults (the fixture has none).
    let (connection, _) = ConnectionConfig::resolve(None, Some(f.install()), f.install(), |_| None, chrono::Utc::now());
    let cfg = AppConfig::from_lookup(
        |k| {
            kunlun_common::config::env::parse_dotenv(&env, ".env")
                .unwrap()
                .into_iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v)
        },
        connection,
    );
    assert_eq!(
        (cfg.connection.addr.as_str(), cfg.connection.backup_ports.as_slice()),
        (crate::config::DEFAULT_GATEWAY_ADDR, [8889, 8890].as_slice())
    );
    assert_eq!(
        cfg.notes,
        vec![(
            LogLevel::Warn,
            "config: KUNLUN_GATEWAY_ADDR in .env is ignored; the connection comes from connection.env".to_string()
        )]
    );
    // The new version was started in the installation directory after `applied`, and confirmed.
    assert_eq!(stand.launches(), [updated_from(&f)]);
    assert_eq!(stand.launcher.launches()[0].2, f.install());
    assert_eq!(
        stand.seen.lock().unwrap().as_ref().map(|r| r.phase),
        Some(Phase::Applied)
    );
    assert_eq!(f.state().phase, Phase::Confirmed);
    assert!(!f.layout.journal_file().exists());
    assert!(!stand.killed.load(Ordering::SeqCst));
}

#[test]
fn an_env_of_a_template_without_a_key_gains_only_its_empty_key() {
    // The App's template, and the same without the block of one key (its comment lines, the key,
    // the blank line after it).
    const KEY: &str = "KUNLUN_GUI_BAR_CACHE_SYMBOLS";
    let key_line = format!("{KEY}=\n");
    let at = APP_TEMPLATE.find(&key_line).expect("the template has the key");
    let start = APP_TEMPLATE[..at].rfind("\n\n").expect("a blank line above the block") + 2;
    let end = at + key_line.len() + 1;
    assert_eq!(&APP_TEMPLATE[end - 1..end], "\n", "a blank line after the block");
    let before = format!("{}{}", &APP_TEMPLATE[..start], &APP_TEMPLATE[end..]);
    assert!(!before.contains(KEY));
    let comments: Vec<&str> = APP_TEMPLATE[start..at].lines().collect();
    assert!(
        !comments.is_empty() && comments.iter().all(|l| l.starts_with('#')),
        "{comments:?}"
    );

    let merged = envmerge::merge(ENV, APP_TEMPLATE, Some(&before), envmerge::MIGRATIONS, TO, DATE).unwrap();
    assert_eq!(merged.added, [KEY]);
    let added = comments.iter().map(|c| format!("{c}\r\n")).collect::<String>();
    assert_eq!(
        merged.text,
        format!("{ENV}\r\n{}\r\n{added}{KEY}=\r\n", envmerge::marker(TO, DATE))
    );
}

#[test]
fn the_app_template_has_no_connection_setting_and_an_env_keeps_its_old_ones() {
    // The connection comes from connection.env: the template lists none of its keys, nor the
    // unsupported KUNLUN_ALLOW_INSECURE_DEV, so a merge never adds them.
    for key in crate::config::CONNECTION_KEYS
        .into_iter()
        .chain(["KUNLUN_ALLOW_INSECURE_DEV"])
    {
        assert!(!APP_TEMPLATE.contains(&format!("\n{key}=")), "{key}");
    }
    assert!(
        APP_TEMPLATE.contains("connection.env"),
        "the template says where the connection comes from"
    );
    // An .env of an older package keeps its connection lines as they are.
    let merged = envmerge::merge(ENV, APP_TEMPLATE, Some(OLD_TEMPLATE), envmerge::MIGRATIONS, TO, DATE).unwrap();
    assert!(
        merged
            .added
            .iter()
            .all(|k| !crate::config::CONNECTION_KEYS.contains(&k.as_str())),
        "{:?}",
        merged.added
    );
    assert!(merged.text.starts_with(ENV), "{}", merged.text);
}

#[test]
fn a_connection_file_of_the_new_version_is_added_or_replaced_and_the_ca_files_stay() {
    const CONNECTION: &str = "connection.env";
    let new_connection =
        b"KUNLUN_GATEWAY_ADDR=gw.example.com:8888\nKUNLUN_GATEWAY_BACKUP_PORTS=\nKUNLUN_TLS_CA=certs/ca.pem;ca.pem\n"
            .to_vec();
    // A manifest lists its files sorted by path.
    let with_connection = |files: PackageFiles, content: &[u8]| {
        let mut files = files;
        files.push((CONNECTION, content.to_vec(), false));
        files.sort_by(|a, b| a.0.cmp(b.0));
        files
    };
    // Installed without one, and with an older one (listed, or a copy of its own nobody listed).
    let old_connection = b"KUNLUN_GATEWAY_ADDR=old.example.com:8888\n".to_vec();
    let cases: [(&str, PackageFiles, Option<&[u8]>); 3] = [
        ("added", old_files(), None),
        ("replaced", with_connection(old_files(), &old_connection), None),
        ("replaced unlisted", old_files(), Some(&old_connection)),
    ];
    for (case, installed, unlisted) in cases {
        let f = Fixture::with_files(installed.clone(), with_connection(new_files(), &new_connection));
        if let Some(content) = unlisted {
            write(&f.install().join(CONNECTION), content);
        }
        let had = f.install().join(CONNECTION).exists();
        let stand = Stand::new(&f.layout, NewApp::Confirms);
        assert_eq!(run(&f.job(), stand.launcher.as_ref()), Outcome::Confirmed, "{case}");
        assert_eq!(
            f.read(CONNECTION),
            new_connection,
            "{case}: the new version's file is in place"
        );
        if had {
            assert_eq!(
                f.backup(CONNECTION),
                old_connection,
                "{case}: the one replaced is in the backup"
            );
        }
        // The CA certificates are protected: never replaced, removed or backed up.
        assert_eq!(
            (f.read("ca.pem"), f.read("certs/ca.pem")),
            (b"user ca".to_vec(), b"user certs ca".to_vec()),
            "{case}"
        );
        assert!(
            !f.layout.backup_dir(f.from).join("certs").join("ca.pem").exists()
                && !f.layout.backup_dir(f.from).join("ca.pem").exists(),
            "{case}"
        );
        assert_eq!(f.read(MANIFEST_FILE), f.manifest_text.as_bytes(), "{case}");
    }
}

#[test]
fn without_a_manifest_the_installed_files_come_from_sha256sums() {
    let f = Fixture::between(FROM, TO, OldList::Sha256Sums);
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    assert_eq!(run(&f.job(), stand.launcher.as_ref()), Outcome::Confirmed);
    assert!(!f.install().join("docs").join("old.md").exists());
    assert_eq!(f.backup("docs/old.md"), b"only in 0.0.1\n");
    // SHA256SUMS lists ca.pem, a protected path: it stays. SHA256SUMS itself is not in 0.0.2.
    assert_eq!(f.read("ca.pem"), b"user ca");
    assert!(f.install().join(plan::SHA256SUMS).exists());
    assert_eq!(f.read(MANIFEST_FILE), f.manifest_text.as_bytes());
    assert!(
        !f.layout.backup_dir(FROM).join(MANIFEST_FILE).exists(),
        "there was no manifest to back up"
    );
}

#[test]
fn the_previous_version_comes_back_when_the_new_one_does_not_confirm() {
    for (new_app, reason) in [
        (NewApp::Hangs, REASON_NOT_CONFIRMED),
        (NewApp::Exits, REASON_EXITED),
        (NewApp::CannotStart, REASON_START),
    ] {
        let f = Fixture::new();
        let before = f.snapshot();
        let stand = Stand::new(&f.layout, new_app);
        let mut job = f.job();
        job.timing.confirm_wait = Duration::from_millis(300);
        assert_eq!(run(&job, stand.launcher.as_ref()), Outcome::RolledBack(reason.into()));
        assert_rolled_back(&f, &before, reason);
        assert_eq!(f.read(ENV_FILE), ENV.as_bytes(), "{reason}: .env is back as it was");
        assert_eq!(
            stand.launches(),
            [updated_from(&f), update_failed(&f, reason)],
            "{reason}"
        );
        assert_eq!(
            stand.killed.load(Ordering::SeqCst),
            new_app == NewApp::Hangs,
            "{reason}: a new version still running is ended"
        );
    }
}

#[test]
fn a_move_that_fails_midway_rolls_everything_back() {
    for k in [0, 1, 2, 5, 9, MOVES - 1] {
        let f = Fixture::new();
        let before = f.snapshot();
        let stand = Stand::new(&f.layout, NewApp::Confirms);
        let mut job = f.job();
        job.fault = Some(Fault::FailAfter(k));
        assert_eq!(
            run(&job, stand.launcher.as_ref()),
            Outcome::RolledBack(REASON_FILES.into()),
            "after {k} moves"
        );
        assert_rolled_back(&f, &before, REASON_FILES);
        assert_eq!(
            stand.launches(),
            [update_failed(&f, REASON_FILES)],
            "after {k} moves: no new version, the previous one again"
        );
    }
}

#[test]
fn a_crash_after_any_number_of_moves_is_undone_from_the_journal() {
    for k in 0..MOVES {
        let f = Fixture::new();
        let before = f.snapshot();
        let stand = Stand::new(&f.layout, NewApp::Confirms);
        let mut job = f.job();
        job.fault = Some(Fault::CrashAfter(k));
        assert_eq!(run(&job, stand.launcher.as_ref()), Outcome::Crashed);
        assert_eq!(
            f.state().phase,
            Phase::Applying,
            "after {k} moves the state says applying"
        );
        let journal = Journal::load(&f.layout.journal_file()).unwrap().unwrap();
        assert!(journal.steps.len() >= k, "after {k} moves: {:?}", journal.steps);
        match recover(&f.layout, Duration::from_secs(2)) {
            Recovery::Undone { record, undone } => {
                assert_eq!(record.reason.as_deref(), Some(REASON_INTERRUPTED));
                assert!(undone.failures.is_empty(), "{:?}", undone.failures);
            }
            other => panic!("after {k} moves: {other:?}"),
        }
        assert_rolled_back(&f, &before, REASON_INTERRUPTED);
        assert!(
            matches!(recover(&f.layout, Duration::from_secs(2)), Recovery::Nothing),
            "nothing more to undo"
        );
        assert!(stand.launches().is_empty());
    }
}

#[test]
fn the_apply_step_waits_for_the_app_to_end_and_touches_nothing_when_it_stays() {
    let f = Fixture::new();
    let before = f.snapshot();
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    let running_app = AppLock::acquire(&f.layout).unwrap();
    let mut job = f.job();
    job.timing.lock_wait = Duration::from_millis(300);
    assert_eq!(run(&job, stand.launcher.as_ref()), Outcome::OldAppStillRunning);
    assert_eq!(f.snapshot(), before);
    assert!(f.staging_verifies());
    assert!(
        f.layout.backup_dir(AppVersion::new(0, 0, 0)).exists(),
        "not even the old backup was removed"
    );
    let record = f.state();
    assert_eq!(
        (record.phase, record.reason.as_deref()),
        (Phase::RolledBack, Some(REASON_OLD_APP))
    );
    assert!(
        stand.launches().is_empty(),
        "the App that still runs is not started again"
    );

    // An App that ends while the step waits: the step goes on once its lock is free.
    let state_file = f.layout.state_file();
    let ender = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !matches!(state::load(&state_file), Ok(Some(r)) if r.phase == Phase::ApplyingWaiting) {
            assert!(
                std::time::Instant::now() < deadline,
                "the step never said applying-waiting"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(running_app);
    });
    assert_eq!(run(&f.job(), stand.launcher.as_ref()), Outcome::Confirmed);
    ender.join().unwrap();
}

#[test]
fn a_second_apply_step_is_refused_while_one_runs() {
    let f = Fixture::new();
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    let _other = AppLock::acquire_apply(&f.layout).unwrap();
    assert_eq!(run(&f.job(), stand.launcher.as_ref()), Outcome::Busy);
    assert_eq!(
        f.state().phase,
        Phase::Staged,
        "the state of the running step is not touched"
    );
    assert!(stand.launches().is_empty());
}

#[test]
fn a_staged_release_that_no_longer_checks_out_is_not_installed() {
    type Spoil = fn(&Fixture, &mut ApplyJob);
    let spoils: [(&str, Spoil); 4] = [
        ("a changed file", |f, _| {
            write(&f.layout.staging_dir(f.to).join("README.md"), "tampered")
        }),
        ("no keys", |_, job| job.keys = None),
        ("another key", |_, job| job.keys = Some(TestKey::new().trusted())),
        ("another platform", |_, job| job.platform = "plan9".into()),
    ];
    for (what, spoil) in spoils {
        let f = Fixture::new();
        let before = f.snapshot();
        let stand = Stand::new(&f.layout, NewApp::Confirms);
        let mut job = f.job();
        spoil(&f, &mut job);
        assert_eq!(
            run(&job, stand.launcher.as_ref()),
            Outcome::RolledBack(REASON_VERIFY.into()),
            "{what}"
        );
        assert_eq!(f.snapshot(), before, "{what}");
        assert_eq!(f.state().reason.as_deref(), Some(REASON_VERIFY), "{what}");
        assert_eq!(stand.launches(), [update_failed(&f, REASON_VERIFY)], "{what}");
    }
}

#[test]
fn an_env_the_merge_refuses_stays_and_a_missing_one_is_not_created() {
    let f = Fixture::new();
    let broken = "KUNLUN_PASSWORD=\"s3cret\" trailing\r\n";
    write(&f.install().join(ENV_FILE), broken);
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    assert_eq!(
        run(&f.job(), stand.launcher.as_ref()),
        Outcome::Confirmed,
        "a refused merge does not stop the update"
    );
    assert_eq!(f.read(ENV_FILE), broken.as_bytes());
    assert_eq!(f.backup(ENV_FILE), broken.as_bytes());

    let f = Fixture::new();
    fs::remove_file(f.install().join(ENV_FILE)).unwrap();
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    assert_eq!(run(&f.job(), stand.launcher.as_ref()), Outcome::Confirmed);
    assert!(!f.install().join(ENV_FILE).exists());
}

#[test]
fn a_folder_with_the_users_files_is_never_moved() {
    // The user made a folder where 0.0.1 had docs/old.md: it stays, and the update goes on.
    let f = Fixture::new();
    fs::remove_file(f.install().join("docs").join("old.md")).unwrap();
    write(&f.install().join("docs").join("old.md").join("mine.txt"), "mine");
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    assert_eq!(run(&f.job(), stand.launcher.as_ref()), Outcome::Confirmed);
    assert_eq!(f.read("docs/old.md/mine.txt"), b"mine");
    // One where 0.0.2 puts a file: the update is rolled back.
    let f = Fixture::new();
    let before = f.snapshot();
    write(
        &f.install().join("docs").join("new").join("guide.md").join("mine.txt"),
        "mine",
    );
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    assert_eq!(
        run(&f.job(), stand.launcher.as_ref()),
        Outcome::RolledBack(REASON_FILES.into())
    );
    let mut expected = before;
    expected.insert("docs/new/guide.md/mine.txt".into(), b"mine".to_vec());
    assert_eq!(f.snapshot(), expected);
}

/// A file another program holds open (an antivirus scan) cannot be renamed on Windows until it is
/// closed; the step tries again and succeeds.
#[cfg(windows)]
#[test]
fn a_file_another_program_holds_open_for_a_moment_is_still_replaced() {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_SHARE_READ` only: no rename while the handle is open.
    const FILE_SHARE_READ: u32 = 0x1;
    let f = Fixture::new();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(f.install().join("kunlun-cli.exe"))
        .unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        drop(held);
    });
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    let mut job = f.job();
    job.timing.rename_budget = Duration::from_secs(10);
    assert_eq!(run(&job, stand.launcher.as_ref()), Outcome::Confirmed);
    releaser.join().unwrap();
    assert_eq!(f.read("kunlun-cli.exe"), b"new cli");
    assert_eq!(f.backup("kunlun-cli.exe"), b"old cli");
}

#[cfg(unix)]
#[test]
fn executables_are_made_executable_before_they_move() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let staging = f.layout.staging_dir(f.to);
    for path in [EXE, "kunlun-cli.exe", "README.md"] {
        fs::set_permissions(join_manifest_path(&staging, path), fs::Permissions::from_mode(0o644)).unwrap();
    }
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    assert_eq!(run(&f.job(), stand.launcher.as_ref()), Outcome::Confirmed);
    let mode = |path: &str| {
        fs::metadata(join_manifest_path(f.install(), path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(EXE), 0o755);
    assert_eq!(mode("kunlun-cli.exe"), 0o755);
    assert_eq!(mode("README.md"), 0o644);
}

#[test]
fn the_apply_mode_refuses_arguments_it_cannot_use_and_recovers_without_a_window() {
    let f = Fixture::new();
    let target = f.install().display().to_string();
    let args = |list: &[&str]| parse_args(list.iter().map(OsString::from));
    // Without --target nothing is read or logged.
    assert_eq!(main(&args(&["--apply-update"])), ExitCode::from(2));
    // A missing or malformed version: nothing is touched.
    for bad in [
        args(&[
            "--apply-update",
            "--target",
            &target,
            "--from",
            "0.0.1",
            "--from-the-future",
        ]),
        args(&[
            "--apply-update",
            "--target",
            &target,
            "--from",
            "v0.0.1",
            "--to",
            "0.0.2",
        ]),
    ] {
        assert_eq!(apply_main(&bad, f.install(), "UTC"), ExitCode::from(2));
        assert_eq!(f.state().phase, Phase::Staged);
    }
    // --recover undoes an interrupted step and starts nothing.
    let before = f.snapshot();
    let mut job = f.job();
    job.fault = Some(Fault::CrashAfter(9));
    assert_eq!(run(&job, &Refusing), Outcome::Crashed);
    assert_ne!(f.snapshot(), before);
    let recover_args = args(&["--apply-update", "--recover", "--target", &target, "--unknown-flag"]);
    assert_eq!(apply_main(&recover_args, f.install(), "UTC"), ExitCode::SUCCESS);
    assert_rolled_back(&f, &before, REASON_INTERRUPTED);
    assert_eq!(
        apply_main(&recover_args, f.install(), "UTC"),
        ExitCode::SUCCESS,
        "nothing to undo is fine"
    );
}

#[test]
fn the_apply_step_logs_in_the_time_zone_of_the_installation() {
    if std::env::var_os("KUNLUN_GUI_TZ").is_some() {
        return;
    }
    let f = Fixture::new();
    assert_eq!(install_tz(f.install()), DEFAULT_TZ);
    write(&f.install().join(ENV_FILE), "KUNLUN_GUI_TZ=UTC\n");
    assert_eq!(install_tz(f.install()), "UTC");
    write(&f.install().join(ENV_FILE), "KUNLUN_GUI_TZ=Mars/Olympus\n");
    assert_eq!(install_tz(f.install()), DEFAULT_TZ);
    assert_eq!(
        own_entry(&f.layout, f.to),
        std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy()
    );
}

// ------------------------------------------------------------------------- the start of the App

fn report(action: StartAction) -> StartReport {
    match action {
        StartAction::Continue(report) => report,
        StartAction::Relaunched => panic!("relaunched"),
    }
}

#[test]
fn a_start_after_a_crash_undoes_it_and_starts_the_restored_executable() {
    let f = Fixture::new();
    let before = f.snapshot();
    let mut job = f.job();
    // The executable was replaced at the tenth move.
    job.fault = Some(Fault::CrashAfter(MOVES - 1));
    assert_eq!(run(&job, &Refusing), Outcome::Crashed);
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    let exe = f.install().join(EXE);
    assert!(matches!(
        startup::at_start(Some(f.install()), Some(&exe), f.to, None, stand.launcher.as_ref()),
        StartAction::Relaunched
    ));
    assert_eq!(stand.launches(), [update_failed(&f, REASON_INTERRUPTED)]);
    assert_eq!(f.snapshot(), before);

    // A crash before the executable moved: the start undoes it and goes on.
    let f = Fixture::new();
    let mut job = f.job();
    job.fault = Some(Fault::CrashAfter(3));
    assert_eq!(run(&job, &Refusing), Outcome::Crashed);
    let exe = f.install().join(EXE);
    let found = report(startup::at_start(
        Some(f.install()),
        Some(&exe),
        f.from,
        None,
        &Refusing,
    ));
    let rolled = found.rolled_back.expect("the notice");
    assert_eq!(
        (rolled.from.as_str(), rolled.to.as_str(), rolled.reason.as_str()),
        ("0.0.1", "0.0.2", REASON_INTERRUPTED)
    );
    assert!(
        state::load(&f.layout.state_file()).unwrap().is_none(),
        "the state is removed once told"
    );
    assert!(!f.layout.staging_dir(f.to).exists(), "and so is the staging directory");
}

#[test]
fn a_start_while_the_apply_step_runs_or_another_app_runs_undoes_nothing() {
    let f = Fixture::new();
    let mut job = f.job();
    job.fault = Some(Fault::CrashAfter(5));
    assert_eq!(run(&job, &Refusing), Outcome::Crashed);
    let after_crash = f.snapshot();
    {
        let _apply = AppLock::acquire_apply(&f.layout).unwrap();
        let found = report(startup::at_start(Some(f.install()), None, f.from, None, &Refusing));
        assert!(found.rolled_back.is_none() && found.confirm.is_none());
    }
    {
        let _app = AppLock::acquire(&f.layout).unwrap();
        assert!(matches!(recover(&f.layout, Duration::from_secs(1)), Recovery::InUse));
    }
    assert_eq!(f.snapshot(), after_crash);
    assert_eq!(f.state().phase, Phase::Applying);
}

#[test]
fn a_start_after_a_roll_back_tells_it_and_cleans_up() {
    let f = Fixture::new();
    let mut job = f.job();
    job.fault = Some(Fault::FailAfter(4));
    let stand = Stand::new(&f.layout, NewApp::Confirms);
    assert_eq!(
        run(&job, stand.launcher.as_ref()),
        Outcome::RolledBack(REASON_FILES.into())
    );
    write(&f.layout.helper_dir(f.to).join(EXE), "helper");
    // Another running version only cleans up.
    let found = report(startup::at_start(
        Some(f.install()),
        None,
        AppVersion::new(9, 9, 9),
        None,
        &Refusing,
    ));
    assert!(found.rolled_back.is_none());
    assert!(!f.layout.helper_dir(f.to).exists() && !f.layout.staging_dir(f.to).exists());
    // Without a state, the reason on the command line is told without the version.
    let found = report(startup::at_start(
        Some(f.install()),
        None,
        f.from,
        Some(REASON_EXITED),
        &Refusing,
    ));
    let rolled = found.rolled_back.unwrap();
    assert_eq!((rolled.to.as_str(), rolled.reason.as_str()), ("?", REASON_EXITED));
    // Without a directory, too.
    let found = report(startup::at_start(None, None, f.from, Some(REASON_START), &Refusing));
    assert_eq!(found.rolled_back.map(|r| r.reason), Some(REASON_START.to_string()));
}

#[test]
fn a_new_version_confirms_only_an_applied_update_of_itself() {
    let f = Fixture::new();
    state::store(&f.layout.state_file(), &UpdateRecord::new(Phase::Applied, f.from, f.to)).unwrap();
    write(&f.layout.helper_dir(f.to).join(EXE), "helper");
    write(&f.layout.journal_file(), "{}");
    // The previous version does not confirm.
    assert!(
        report(startup::at_start(Some(f.install()), None, f.from, None, &Refusing))
            .confirm
            .is_none()
    );
    let found = report(startup::at_start(Some(f.install()), None, f.to, None, &Refusing));
    let record = found.confirm.clone().expect("the update to confirm");
    assert!(
        f.layout.helper_dir(f.to).exists(),
        "an update in progress keeps its helper"
    );
    assert!(startup::confirm(&f.layout, &record).unwrap());
    assert_eq!(f.state().phase, Phase::Confirmed);
    assert!(!f.layout.journal_file().exists());
    assert!(!startup::confirm(&f.layout, &record).unwrap(), "only once");
    // A later start removes what is left.
    let found = report(startup::at_start(Some(f.install()), None, f.to, None, &Refusing));
    assert!(found.confirm.is_none() && found.rolled_back.is_none());
    assert!(!f.layout.helper_dir(f.to).exists() && !f.layout.staging_dir(f.to).exists());
    assert!(
        f.layout.backup_dir(AppVersion::new(0, 0, 0)).exists(),
        "backups stay until the next update"
    );
}

// --------------------------------------------------------------------------------- the handoff

/// A launcher whose apply step writes `applying-waiting` when `report` is set, and runs.
fn helper_stand(layout: &InstallLayout, report: bool) -> Arc<Recording> {
    let state_file = layout.state_file();
    Arc::new(Recording::new(Box::new(
        move |_: &Path, args: &[OsString], _: &Path| -> std::io::Result<Box<dyn Launched>> {
            let arg = |i: usize| args[i].to_string_lossy().into_owned();
            assert_eq!(arg(0), ARG_APPLY);
            if report {
                let (from, to) = (arg(4).parse().unwrap(), arg(6).parse().unwrap());
                state::store(&state_file, &UpdateRecord::new(Phase::ApplyingWaiting, from, to)).unwrap();
            }
            Ok(Box::new(FakeProcess::running()))
        },
    )))
}

#[test]
fn the_handoff_copies_the_new_executable_out_and_waits_for_its_report() {
    let f = Fixture::new();
    // A copy of an earlier try is replaced.
    write(&f.layout.helper_dir(f.to).join("stale.exe"), "stale");
    let launcher = helper_stand(&f.layout, true);
    let mut handoff = handoff::start(&f.layout, &f.staged(), launcher.as_ref(), Duration::from_secs(5)).unwrap();
    let helper = f.layout.helper_dir(f.to).join(EXE);
    assert_eq!(fs::read(&helper).unwrap(), b"new app");
    assert!(!f.layout.helper_dir(f.to).join("stale.exe").exists());
    assert!(f.staging_verifies(), "the staged copy stays for the apply step");
    let (program, args, cwd) = launcher.launches().remove(0);
    assert_eq!(program, helper);
    let target = f.install().display().to_string();
    assert_eq!(
        args,
        [
            ARG_APPLY,
            ARG_TARGET,
            target.as_str(),
            ARG_FROM,
            "0.0.1",
            ARG_TO,
            "0.0.2"
        ]
    );
    assert_eq!(cwd, f.install());
    assert_eq!(handoff.poll(), HandoffState::Ready);
}

#[test]
fn a_silent_or_ended_apply_step_leaves_the_release_staged() {
    let f = Fixture::new();
    let launcher = helper_stand(&f.layout, false);
    let mut handoff = handoff::start(&f.layout, &f.staged(), launcher.as_ref(), Duration::from_millis(100)).unwrap();
    assert_eq!(handoff.poll(), HandoffState::Waiting);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        handoff.poll(),
        HandoffState::Failed(HandoffError::Silent(Duration::from_millis(100)))
    );
    assert_eq!(f.state().phase, Phase::Staged);

    let ended: Behaviour = Box::new(
        |_: &Path, _: &[OsString], _: &Path| -> std::io::Result<Box<dyn Launched>> {
            Ok(Box::new(FakeProcess::ended("exit code: 2")))
        },
    );
    let mut handoff = handoff::start(&f.layout, &f.staged(), &Recording::new(ended), Duration::from_secs(5)).unwrap();
    assert_eq!(
        handoff.poll(),
        HandoffState::Failed(HandoffError::Ended("exit code: 2".into()))
    );
    assert!(matches!(
        handoff::start(&f.layout, &f.staged(), &Refusing, Duration::from_secs(5)),
        Err(HandoffError::Start(_))
    ));
    fs::remove_file(f.layout.staging_dir(f.to).join(EXE)).unwrap();
    assert!(matches!(
        handoff::start(&f.layout, &f.staged(), &Refusing, Duration::from_secs(5)),
        Err(HandoffError::Copy(_))
    ));
}

// ---------------------------------------------------------------------------------- the window

fn window_app(f: &Fixture, ctx: &egui::Context, launcher: Arc<Recording>) -> TradingApp {
    let updater = Updater::new(
        Install::open(Some(f.install())),
        Some(f.key.trusted()),
        Some(platform()),
    );
    assert_eq!(updater.status(), &UpdateStatus::Ready(f.to));
    let cfg = AppConfig::for_test(|_| None, f.install());
    TradingApp::new(ctx, cfg, Default::default(), None)
        .with_launcher(launcher)
        .with_updater(updater)
}

fn screen() -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1360.0, 860.0))),
        ..Default::default()
    }
}

#[test]
fn the_window_offers_the_staged_version_and_closes_once_the_apply_step_reports() {
    let f = Fixture::between(current_version(), next_version(), OldList::Manifest);
    let version = f.to.to_string();
    let ctx = egui::Context::default();
    let launcher = helper_stand(&f.layout, true);
    let mut app = window_app(&f, &ctx, launcher.clone());

    // At the start, before the login: install now or later.
    assert!(matches!(app.install, InstallFlow::Confirm { at_start: true }));
    let shown = texts(&ctx, &mut app);
    for line in [
        format!("Install version {version}?"),
        "Restart and install".into(),
        "Later".into(),
    ] {
        assert!(shown.contains(&line), "{line:?} in {shown:?}");
    }
    assert!(
        !shown.iter().any(|t| t.contains("open orders")),
        "no trading connection yet: {shown:?}"
    );
    app.install_later();
    app.about_open = true;
    let shown = texts(&ctx, &mut app);
    assert!(
        shown
            .iter()
            .any(|t| t == "The new version will be installed at the next start"),
        "{shown:?}"
    );
    assert_eq!(f.state().phase, Phase::Staged);

    // From the About window: install now, at the next start, or cancel; in Chinese.
    app.ask_install();
    app.lang = kunlun_client::Lang::ZhCn;
    let shown = texts(&ctx, &mut app);
    for line in [
        format!("安装 {version}？"),
        "立即重启并安装".into(),
        "下次启动时安装".into(),
        "取消".into(),
    ] {
        assert!(shown.contains(&line), "{line:?} in {shown:?}");
    }

    // Install now: the apply step starts from helper-<to>; once it reports the window closes.
    app.install_now();
    assert!(matches!(app.install, InstallFlow::Starting(_)));
    assert_eq!(launcher.launches()[0].0, f.layout.helper_dir(f.to).join(EXE));
    let out = ctx.run(screen(), |ctx| app.frame(ctx));
    assert!(matches!(app.install, InstallFlow::Closing));
    assert!(
        out.viewport_output
            .values()
            .any(|v| v.commands.contains(&egui::ViewportCommand::Close)),
        "the window closes"
    );
}

#[test]
fn an_apply_step_that_does_not_take_over_leaves_the_app_running() {
    let f = Fixture::between(current_version(), next_version(), OldList::Manifest);
    let ctx = egui::Context::default();
    let ended: Behaviour = Box::new(
        |_: &Path, _: &[OsString], _: &Path| -> std::io::Result<Box<dyn Launched>> {
            Ok(Box::new(FakeProcess::ended("exit code: 1")))
        },
    );
    let mut app = window_app(&f, &ctx, Arc::new(Recording::new(ended)));
    app.install_now();
    let out = ctx.run(screen(), |ctx| app.frame(ctx));
    assert!(matches!(app.install, InstallFlow::Failed(HandoffError::Ended(_))));
    assert!(!out
        .viewport_output
        .values()
        .any(|v| v.commands.contains(&egui::ViewportCommand::Close)));
    let shown = texts(&ctx, &mut app);
    assert!(
        shown
            .iter()
            .any(|t| t == "The installer did not start: the new version could not be started"),
        "{shown:?}"
    );
    assert_eq!(f.state().phase, Phase::Staged, "the release stays ready");
    assert_eq!(app.updater.status(), &UpdateStatus::Ready(f.to));
    app.close_install();
    assert!(matches!(app.install, InstallFlow::Idle));
}

#[test]
fn a_new_version_confirms_after_its_first_frame_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let layout = InstallLayout::new(dir.path());
    let (from, to) = (AppVersion::new(0, 0, 0), current_version());
    write(&layout.staging_dir(to).join("left.txt"), "left");
    state::store(&layout.state_file(), &UpdateRecord::new(Phase::Applied, from, to)).unwrap();
    write(&layout.helper_dir(to).join(EXE), "helper");
    let found = report(startup::at_start(
        Some(dir.path()),
        None,
        to,
        Some("ignored: the state says applied"),
        &Refusing,
    ));
    assert!(found.confirm.is_some() && found.rolled_back.is_none());
    let ctx = egui::Context::default();
    let cfg = AppConfig::for_test(|_| None, dir.path());
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_update_start(found);
    let _ = ctx.run(screen(), |ctx| app.frame(ctx));
    assert_eq!(
        state::load(&layout.state_file()).unwrap().unwrap().phase,
        Phase::Applied,
        "not before a frame was drawn"
    );
    let _ = ctx.run(screen(), |ctx| app.frame(ctx));
    assert_eq!(
        state::load(&layout.state_file()).unwrap().unwrap().phase,
        Phase::Confirmed
    );
    app.update_cleanup.take().expect("the cleanup runs").join().unwrap();
    assert!(!layout.staging_dir(to).exists() && !layout.helper_dir(to).exists());
    let notice = app.notices.newest_first().next().expect("a notice");
    assert!(
        matches!(&notice.kind, NoticeKind::Update(UpdateNotice::Updated { from: f, to: t }) if *f == from.to_string() && *t == to.to_string()),
        "{:?}",
        notice.kind
    );
    let (message, _) = crate::ui::notices::message(&crate::i18n::ZH_CN, kunlun_client::Lang::ZhCn, notice);
    assert_eq!(message, format!("已从 {from} 更新到 {to}"));
}

#[test]
fn the_notice_of_a_roll_back_names_the_versions_and_stays_after_a_logout() {
    let rolled = startup::RolledBack {
        from: "0.0.1".into(),
        to: "0.0.2".into(),
        reason: REASON_EXITED.into(),
    };
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir().unwrap();
    let cfg = AppConfig::for_test(|_| None, dir.path());
    let start = StartReport {
        layout: None,
        confirm: None,
        rolled_back: Some(rolled),
    };
    let mut app = TradingApp::new(&ctx, cfg, Default::default(), None).with_update_start(start);
    app.logout();
    let notice = app.notices.newest_first().next().expect("kept");
    let (zh, _) = crate::ui::notices::message(&crate::i18n::ZH_CN, kunlun_client::Lang::ZhCn, notice);
    assert_eq!(zh, "更新到 0.0.2 失败，已恢复 0.0.1：新版本启动后立即退出");
    let (en, _) = crate::ui::notices::message(&crate::i18n::EN, kunlun_client::Lang::En, notice);
    assert_eq!(
        en,
        "The update to 0.0.2 failed and 0.0.1 was restored: the new version ended right after it started"
    );
    // Every reason of the apply step has its own text; one this version does not know is shown as it is.
    for reason in [
        REASON_OLD_APP,
        REASON_LOCK,
        REASON_VERIFY,
        REASON_FILES,
        REASON_START,
        REASON_EXITED,
        REASON_NOT_CONFIRMED,
        REASON_INTERRUPTED,
    ] {
        for t in [&crate::i18n::EN, &crate::i18n::ZH_CN] {
            assert_ne!(crate::ui::notices::reason_text(t, reason), reason);
        }
    }
    assert_eq!(
        crate::ui::notices::reason_text(&crate::i18n::ZH_CN, "a_future_reason"),
        "a_future_reason"
    );
}
