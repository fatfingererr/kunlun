//! `kunlun-chan --check-character`: the check of a character pack runs before any window, setting
//! or login, and says what it found with its exit code. The program is started with every
//! `KUNLUN_*` variable removed from its environment and from a folder of its own, and the tests
//! look for what a start would have left behind.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Runs the program with `args` in `cwd`, without any `KUNLUN_*` variable; fails when it does not
/// end by itself within a minute (a window would not).
fn run(cwd: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kunlun-chan"));
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in std::env::vars() {
        if name.starts_with("KUNLUN_") {
            cmd.env_remove(name);
        }
    }
    let mut child = cmd.spawn().expect("the program starts");
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if child.try_wait().expect("the program can be waited for").is_some() {
            return child.wait_with_output().expect("its output");
        }
        if Instant::now() >= end {
            let _ = child.kill();
            panic!("the program did not end by itself");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The names in `dir`.
fn names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_folder_that_does_not_exist_exits_with_two_and_a_pack_with_problems_with_one() {
    let work = tempfile::tempdir().unwrap();
    let out = run(work.path(), &["--check-character", "no such folder"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("is not a folder"));

    // A folder with no clips and no licence files is a pack with problems.
    let pack = work.path().join("pack");
    std::fs::create_dir(&pack).unwrap();
    let out = run(work.path(), &["--check-character", pack.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let said = text(&out);
    assert!(
        said.contains("problem: idle_calm@1x: ") && said.contains("LICENSE is missing"),
        "{said}"
    );
    assert!(said.trim_end().ends_with("the pack has problems"));
}

#[test]
fn the_check_opens_no_window_reads_no_settings_and_writes_no_log() {
    let work = tempfile::tempdir().unwrap();
    let pack = work.path().join("pack");
    std::fs::create_dir(&pack).unwrap();
    // A settings file that would log in if it were read.
    std::fs::write(
        work.path().join(".env"),
        "KUNLUN_ACCOUNT=A0000000000\nKUNLUN_PASSWORD=never-used\nKUNLUN_GATEWAY_ADDR=127.0.0.1:1\n",
    )
    .unwrap();
    let before = {
        let mut n = names(work.path());
        n.sort();
        n
    };
    let out = run(work.path(), &["--check-character", pack.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let mut after = names(work.path());
    after.sort();
    assert_eq!(
        after, before,
        "the run left nothing behind: no logs, no accounts folder"
    );
    assert!(!text(&out).contains("login"), "{}", text(&out));
}
