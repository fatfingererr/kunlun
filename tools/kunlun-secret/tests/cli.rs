//! Runs the kunlun-secret binary and checks its output.

use std::io::Write;
use std::process::{Command, Output, Stdio};

use kunlun_common::customer::verify_password;

fn run(args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kunlun-secret"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kunlun-secret");
    {
        let mut pipe = child.stdin.take().expect("stdin pipe");
        if let Some(text) = stdin {
            write_stdin(&mut pipe, text);
        }
    }
    child.wait_with_output().expect("wait for kunlun-secret")
}

/// Writes `text` to the child's standard input. A command that fails before it reads its input exits
/// and closes the pipe; its exit status and output are what the test checks, so a closed pipe is no error.
fn write_stdin(pipe: &mut std::process::ChildStdin, text: &str) {
    if let Err(e) = pipe.write_all(text.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "write stdin: {e}");
    }
}

fn stdout(out: &Output) -> String {
    assert!(
        out.status.success(),
        "exit {:?}, stderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout.clone()).expect("utf-8 stdout")
}

#[test]
fn hash_password_from_flag_and_from_piped_stdin() {
    let from_flag = stdout(&run(&["hash-password", "--password", "flag-pw"], None));
    let hash = from_flag.trim_end();
    assert_eq!(from_flag.lines().count(), 1, "only the hash goes to stdout");
    assert!(verify_password(hash, "flag-pw"));

    let from_stdin = stdout(&run(&["hash-password"], Some("piped-pw\r\n")));
    assert!(verify_password(from_stdin.trim_end(), "piped-pw"));
    assert!(!verify_password(from_stdin.trim_end(), "piped-pw\r"));

    // Windows PowerShell puts a byte order mark in front of text piped to a program.
    let from_powershell = stdout(&run(&["hash-password"], Some("\u{feff}piped-pw\r\n")));
    assert!(verify_password(from_powershell.trim_end(), "piped-pw"));
}

#[test]
fn empty_password_is_rejected() {
    let out = run(&["hash-password"], Some("\n"));
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("must not be empty"));
}

#[test]
fn dma_secret_prints_hex_and_a_signing_hint() {
    let out = run(&["dma-secret"], None);
    let secret = stdout(&out);
    let secret = secret.trim_end();
    assert_eq!(secret.len(), 64);
    assert_eq!(hex::decode(secret).expect("hex").len(), 32);
    assert_eq!(secret, secret.to_ascii_lowercase());
    assert!(String::from_utf8_lossy(&out.stderr).contains("signs its login"));
}

#[test]
fn clordid_key_prints_hex_and_a_rotation_hint() {
    let out = run(&["clordid-key"], None);
    let key = stdout(&out);
    let key = key.trim_end();
    assert_eq!(key.len(), 64);
    assert_eq!(hex::decode(key).expect("hex").len(), 32);
    assert_eq!(key, key.to_ascii_lowercase());
    assert_ne!(key, stdout(&run(&["clordid-key"], None)).trim_end());
    let hint = String::from_utf8_lossy(&out.stderr);
    assert!(
        hint.contains("KUNLUN_CLORDID_KEY") && hint.contains("between trading days"),
        "{hint}"
    );
}

#[test]
fn env_example_prints_the_template_or_filled_values() {
    assert_eq!(stdout(&run(&["env-example"], None)), kunlun_secret::ENV_EXAMPLE);

    let filled = stdout(&run(&["env-example", "--fill"], Some("fill-pw\n")));
    assert!(!filled.contains("replace-with-output"));
    let vars = kunlun_common::config::env::parse_dotenv(&filled, "filled").unwrap();
    let hash = &vars
        .iter()
        .find(|(k, _)| k == "KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH")
        .unwrap()
        .1;
    assert!(verify_password(hash, "fill-pw"));
}

#[test]
fn env_example_writes_the_output_file_without_bom() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".env");
    let path_arg = path.to_str().unwrap();
    let out = run(&["env-example", "--password", "file-pw", "--output", path_arg], None);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes.starts_with(&[0xef, 0xbb, 0xbf]));
    assert!(!bytes.contains(&b'\r'));
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH='$argon2id$"));
    assert!(!text.contains("replace-with-output"));

    let again = run(&["env-example", "--output", path_arg], None);
    assert_eq!(
        again.status.code(),
        Some(2),
        "an existing file is not replaced without --force"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let forced = run(&["env-example", "--output", path_arg, "--force"], None);
    assert!(forced.status.success());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), kunlun_secret::ENV_EXAMPLE);
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Neither stream may carry a private key.
fn assert_no_key_output(out: &Output) {
    let all = format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(out));
    assert!(!all.contains("PRIVATE KEY"), "{all}");
}

#[test]
fn tls_cert_init_ca_issue_server_and_show() {
    let dir = tempfile::tempdir().unwrap();
    let ca_dir = dir.path().join("ca");
    let gw_dir = dir.path().join("gateway");
    let (ca_arg, gw_arg) = (ca_dir.to_str().unwrap(), gw_dir.to_str().unwrap());

    let out = run(
        &["tls-cert", "init-ca", "--name", "kunlun test CA", "--out-dir", ca_arg],
        None,
    );
    let summary = stdout(&out);
    assert_no_key_output(&out);
    assert!(
        summary.contains("subject:     CN=kunlun test CA") && summary.contains("ca:          yes"),
        "{summary}"
    );
    assert!(stderr(&out).contains("keep ca.key offline"), "{}", stderr(&out));
    let ca_pem = std::fs::read_to_string(ca_dir.join("ca.pem")).unwrap();
    assert!(!ca_pem.contains("PRIVATE KEY"));
    assert!(std::fs::read_to_string(ca_dir.join("ca.key"))
        .unwrap()
        .contains("BEGIN PRIVATE KEY"));
    let ca_info = kunlun_common::tls_cert::inspect(&ca_pem).unwrap();
    assert!(summary.contains(&ca_info.sha256_fingerprint));

    let again = run(&["tls-cert", "init-ca", "--name", "other", "--out-dir", ca_arg], None);
    assert_eq!(
        again.status.code(),
        Some(2),
        "an existing CA is not replaced without --force"
    );
    assert!(stderr(&again).contains("--force"), "{}", stderr(&again));
    assert_eq!(std::fs::read_to_string(ca_dir.join("ca.pem")).unwrap(), ca_pem);

    let issue = [
        "tls-cert",
        "issue-server",
        "--ca-dir",
        ca_arg,
        "--san",
        "localhost",
        "--san",
        "127.0.0.1",
        "--out-dir",
        gw_arg,
    ];
    let out = run(&issue, None);
    let summary = stdout(&out);
    assert_no_key_output(&out);
    assert!(summary.contains("sans:        localhost, 127.0.0.1"), "{summary}");
    let server_pem = std::fs::read_to_string(gw_dir.join("server.pem")).unwrap();
    assert!(server_pem.ends_with(&ca_pem), "server.pem carries the CA certificate");
    assert!(std::fs::read_to_string(gw_dir.join("server.key"))
        .unwrap()
        .contains("BEGIN PRIVATE KEY"));

    let again = run(&issue, None);
    assert_eq!(
        again.status.code(),
        Some(2),
        "an existing server certificate is not replaced without --force"
    );
    assert_eq!(std::fs::read_to_string(gw_dir.join("server.pem")).unwrap(), server_pem);
    let forced = run(&[&issue[..], &["--force"]].concat(), None);
    assert!(forced.status.success(), "{}", stderr(&forced));
    let reissued = std::fs::read_to_string(gw_dir.join("server.pem")).unwrap();
    assert_ne!(reissued, server_pem);
    assert!(reissued.ends_with(&ca_pem), "re-issued by the same CA");

    let server_path = gw_dir.join("server.pem");
    let out = run(&["tls-cert", "show", server_path.to_str().unwrap(), "--json"], None);
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let list = json.as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["subject"], "CN=localhost");
    assert_eq!(
        list[0]["subject_alt_names"],
        serde_json::json!(["localhost", "127.0.0.1"])
    );
    assert_eq!(list[0]["is_ca"], false);
    assert_eq!(list[1]["sha256_fingerprint"], ca_info.sha256_fingerprint.as_str());
    assert!(
        (3649..=3650).contains(&list[1]["days_remaining"].as_i64().unwrap()),
        "{}",
        list[1]["days_remaining"]
    );

    let ca_path = ca_dir.join("ca.pem");
    let text = stdout(&run(&["tls-cert", "show", ca_path.to_str().unwrap()], None));
    assert!(
        text.contains("issuer:      CN=kunlun test CA") && !text.contains("certificate 1 of"),
        "{text}"
    );

    let key_path = ca_dir.join("ca.key");
    let out = run(&["tls-cert", "show", key_path.to_str().unwrap()], None);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(stderr(&out).contains("no certificate"), "{}", stderr(&out));
    assert_no_key_output(&out);
}

#[test]
fn tls_cert_rejects_bad_input() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_string();

    let no_san = run(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("a"),
            "--out-dir",
            &path("gw"),
        ],
        None,
    );
    assert_eq!(no_san.status.code(), Some(2));
    assert_eq!(
        run(
            &[
                "tls-cert",
                "init-ca",
                "--name",
                "x",
                "--days",
                "0",
                "--out-dir",
                &path("a")
            ],
            None
        )
        .status
        .code(),
        Some(2)
    );
    let missing_ca = run(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("none"),
            "--san",
            "localhost",
            "--out-dir",
            &path("gw"),
        ],
        None,
    );
    assert_eq!(missing_ca.status.code(), Some(2));
    assert!(!dir.path().join("gw").join("server.key").exists());

    // A CA certificate with another CA's key.
    for name in ["a", "b"] {
        assert!(
            run(&["tls-cert", "init-ca", "--name", name, "--out-dir", &path(name)], None)
                .status
                .success()
        );
    }
    std::fs::copy(dir.path().join("b").join("ca.key"), dir.path().join("a").join("ca.key")).unwrap();
    let out = run(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("a"),
            "--san",
            "localhost",
            "--out-dir",
            &path("gw"),
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("does not belong"), "{}", stderr(&out));
    assert!(!dir.path().join("gw").join("server.pem").exists());

    let bad_name = run(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("b"),
            "--san",
            "not a host",
            "--out-dir",
            &path("gw"),
        ],
        None,
    );
    assert_eq!(bad_name.status.code(), Some(2));
}

/// `show --json` of the PEM file at `path`.
fn show_json(path: &std::path::Path) -> Vec<serde_json::Value> {
    let out = run(&["tls-cert", "show", path.to_str().unwrap(), "--json"], None);
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    json.as_array().unwrap().clone()
}

#[test]
fn tls_cert_not_after_takes_dates_times_and_ca() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_string();

    // A date is 23:59:59 UTC+08:00 of that day.
    let out = run(
        &[
            "tls-cert",
            "init-ca",
            "--name",
            "kunlun dated CA",
            "--not-after",
            "2099-01-31",
            "--out-dir",
            &path("ca"),
        ],
        None,
    );
    let summary = stdout(&out);
    assert_no_key_output(&out);
    assert!(summary.contains("not after:   2099-01-31T15:59:59Z"), "{summary}");
    let ca = show_json(&dir.path().join("ca").join("ca.pem"));
    assert_eq!(ca.len(), 1);
    assert_eq!(ca[0]["not_after"], "2099-01-31T15:59:59Z");
    assert_eq!(ca[0]["is_ca"], true);
    assert_eq!(ca[0]["subject"], "CN=kunlun dated CA");

    // `ca` ends the server certificate in the same second as the CA.
    let out = run(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("ca"),
            "--san",
            "localhost",
            "--san",
            "127.0.0.1",
            "--not-after",
            "ca",
            "--out-dir",
            &path("gw"),
        ],
        None,
    );
    assert_no_key_output(&out);
    let chain = show_json(&dir.path().join("gw").join("server.pem"));
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[0]["not_after"], "2099-01-31T15:59:59Z");
    assert_eq!(chain[0]["issuer"], "CN=kunlun dated CA");
    assert_eq!(chain[0]["is_ca"], false);
    assert_eq!(
        chain[0]["subject_alt_names"],
        serde_json::json!(["localhost", "127.0.0.1"])
    );
    assert_eq!(chain[1]["sha256_fingerprint"], ca[0]["sha256_fingerprint"]);

    // The CA's own second given as RFC 3339 in another offset is allowed; one second later is not.
    let equal = run(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("ca"),
            "--san",
            "localhost",
            "--not-after",
            "2099-01-31T23:59:59+08:00",
            "--out-dir",
            &path("equal"),
        ],
        None,
    );
    assert!(equal.status.success(), "{}", stderr(&equal));
    assert_eq!(
        show_json(&dir.path().join("equal").join("server.pem"))[0]["not_after"],
        "2099-01-31T15:59:59Z"
    );
    let later = run(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("ca"),
            "--san",
            "localhost",
            "--not-after",
            "2099-02-01T00:00:00+08:00",
            "--out-dir",
            &path("later"),
        ],
        None,
    );
    assert_eq!(later.status.code(), Some(2));
    assert!(stderr(&later).contains("outlive the CA"), "{}", stderr(&later));
    assert!(!dir.path().join("later").join("server.key").exists());

    // An RFC 3339 time is kept to the second.
    let out = run(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("ca"),
            "--san",
            "gw.example.com",
            "--not-after",
            "2098-06-30T12:34:56Z",
            "--out-dir",
            &path("rfc"),
        ],
        None,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        show_json(&dir.path().join("rfc").join("server.pem"))[0]["not_after"],
        "2098-06-30T12:34:56Z"
    );
    let out = run(
        &[
            "tls-cert",
            "init-ca",
            "--name",
            "kunlun rfc CA",
            "--not-after",
            "2098-06-30T20:00:00+08:00",
            "--out-dir",
            &path("rfc-ca"),
        ],
        None,
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        show_json(&dir.path().join("rfc-ca").join("ca.pem"))[0]["not_after"],
        "2098-06-30T12:00:00Z"
    );
}

#[test]
fn tls_cert_not_after_rejects_bad_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
    assert!(
        run(&["tls-cert", "init-ca", "--name", "a", "--out-dir", &path("a")], None)
            .status
            .success()
    );

    let refused = |args: &[&str], expected: &str| {
        let out = run(args, None);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(stderr(&out).contains(expected), "{args:?}: {}", stderr(&out));
    };
    // --days and --not-after exclude each other.
    refused(
        &[
            "tls-cert",
            "init-ca",
            "--name",
            "x",
            "--days",
            "30",
            "--not-after",
            "2099-01-31",
            "--out-dir",
            &path("x"),
        ],
        "cannot be used with",
    );
    refused(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("a"),
            "--san",
            "localhost",
            "--days",
            "10",
            "--not-after",
            "ca",
            "--out-dir",
            &path("gw"),
        ],
        "cannot be used with",
    );
    // A CA cannot end with itself.
    refused(
        &[
            "tls-cert",
            "init-ca",
            "--name",
            "x",
            "--not-after",
            "ca",
            "--out-dir",
            &path("x"),
        ],
        "issue-server only",
    );
    // Past times, impossible dates and times without an offset.
    refused(
        &[
            "tls-cert",
            "init-ca",
            "--name",
            "x",
            "--not-after",
            "2020-01-01",
            "--out-dir",
            &path("x"),
        ],
        "not in the future",
    );
    refused(
        &[
            "tls-cert",
            "issue-server",
            "--ca-dir",
            &path("a"),
            "--san",
            "localhost",
            "--not-after",
            "2020-01-01T00:00:00Z",
            "--out-dir",
            &path("gw"),
        ],
        "not in the future",
    );
    for bad in ["2099-02-30", "2099-01-31T00:00:00", "31.01.2099", "next year"] {
        refused(
            &[
                "tls-cert",
                "init-ca",
                "--name",
                "x",
                "--not-after",
                bad,
                "--out-dir",
                &path("x"),
            ],
            "YYYY-MM-DD",
        );
    }
    assert!(!dir.path().join("x").exists(), "nothing was written");
    assert!(!dir.path().join("gw").exists(), "nothing was written");
}

fn run_env(args: &[&str], stdin: Option<&str>, env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kunlun-secret"));
    command.args(args).env_remove("KUNLUN_UPDATE_SIGNING_KEY");
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kunlun-secret");
    {
        let mut pipe = child.stdin.take().expect("stdin pipe");
        if let Some(text) = stdin {
            write_stdin(&mut pipe, text);
        }
    }
    child.wait_with_output().expect("wait for kunlun-secret")
}

/// A version directory `<root>/<platform>/0.0.2` as pack-client lays it out, unsigned.
fn update_release(root: &std::path::Path, platform: &str) -> std::path::PathBuf {
    use kunlun_common::client_update::{
        sha256_file, AppVersion, ManifestFile, UpdateManifest, MANIFEST_FILE, MANIFEST_FORMAT,
    };

    let dir = root.join(platform).join("0.0.2");
    let entry = if platform == "windows" {
        "kunlun-trading-app.exe"
    } else {
        "kunlun-trading-app"
    };
    let mut files = Vec::new();
    let contents: [(&str, &[u8]); 3] = [
        (entry, b"app binary"),
        (".env.example", b"KUNLUN_GUI_LANG=\n"),
        ("licenses/OFL.txt", b"OFL\n"),
    ];
    for (path, content) in contents {
        let target = dir.join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, content).unwrap();
        let (size, sha256) = sha256_file(&target).unwrap();
        files.push(ManifestFile {
            path: path.to_string(),
            size,
            sha256,
            exec: path == entry,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let targets = if platform == "windows" {
        vec!["x86_64-pc-windows-msvc".to_string()]
    } else {
        vec!["aarch64-apple-darwin".to_string(), "x86_64-apple-darwin".to_string()]
    };
    let manifest = UpdateManifest {
        format: MANIFEST_FORMAT,
        app: "kunlun-trading-app".into(),
        version: AppVersion::new(0, 0, 2),
        platform: platform.into(),
        targets,
        published_at: "2026-11-20T08:00:00Z".into(),
        commit: "1a2b3c4".into(),
        entry: entry.into(),
        env_template: ".env.example".into(),
        notes: None,
        files,
        build: None,
    };
    std::fs::write(dir.join(MANIFEST_FILE), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    dir
}

#[test]
fn update_key_sign_and_verify() {
    let tmp = tempfile::tempdir().unwrap();
    let keys = tmp.path().join("update-signing");
    let keys_arg = keys.to_str().unwrap();

    // Generate: the password comes from stdin (with the byte order mark Windows PowerShell puts in
    // front of piped text, which is not part of the password), the key id and public key go to stdout.
    let out = run_env(
        &["update-key", "generate", "--out-dir", keys_arg, "--password-stdin"],
        Some("\u{feff}signing pw\r\n"),
        &[],
    );
    let printed = stdout(&out);
    let key_id = printed
        .lines()
        .next()
        .unwrap()
        .strip_prefix("key id:     ")
        .unwrap()
        .to_string();
    assert_eq!(key_id.len(), 16);
    let pub_text = std::fs::read_to_string(keys.join("update.pub")).unwrap();
    assert!(
        pub_text.starts_with(&format!("untrusted comment: minisign public key {key_id}\n")),
        "{pub_text}"
    );
    assert!(printed.contains(pub_text.lines().nth(1).unwrap()));
    assert!(
        stderr(&out).contains("apps/kunlun-trading-app/update-keys"),
        "{}",
        stderr(&out)
    );
    assert!(!format!("{printed}{}", stderr(&out)).contains("signing pw"));

    // Never replaced; never prompted without a terminal; never an empty password.
    let secret = std::fs::read_to_string(keys.join("update.key")).unwrap();
    let again = run_env(
        &["update-key", "generate", "--out-dir", keys_arg, "--password-stdin"],
        Some("other\n"),
        &[],
    );
    assert_eq!(again.status.code(), Some(2));
    assert!(stderr(&again).contains("refusing to replace"), "{}", stderr(&again));
    assert_eq!(std::fs::read_to_string(keys.join("update.key")).unwrap(), secret);
    let no_tty = run_env(
        &["update-key", "generate", "--out-dir", keys_arg, "--name", "backup"],
        Some("pw\n"),
        &[],
    );
    assert_eq!(no_tty.status.code(), Some(2));
    assert!(stderr(&no_tty).contains("--password-stdin"), "{}", stderr(&no_tty));
    let empty = run_env(
        &[
            "update-key",
            "generate",
            "--out-dir",
            keys_arg,
            "--name",
            "backup",
            "--password-stdin",
        ],
        Some("\n"),
        &[],
    );
    assert_eq!(empty.status.code(), Some(2));
    assert!(stderr(&empty).contains("must not be empty"), "{}", stderr(&empty));
    assert!(!keys.join("backup.key").exists());

    // Sign two platforms with one password; the key comes from the environment.
    let updates = tmp.path().join("updates");
    let windows = update_release(&updates, "windows");
    let macos = update_release(&updates, "macos");
    let (win_arg, mac_arg) = (windows.to_str().unwrap(), macos.to_str().unwrap());
    let key_path = keys.join("update.key");
    let env = [("KUNLUN_UPDATE_SIGNING_KEY", key_path.to_str().unwrap())];
    let out = run_env(
        &["sign-update", "--password-stdin", win_arg, mac_arg],
        Some("signing pw\r\n"),
        &env,
    );
    let signed = stdout(&out);
    assert_eq!(signed.lines().count(), 2, "{signed}");
    assert!(
        signed.contains("kunlun-trading-app 0.0.2 windows (x86_64-pc-windows-msvc), 3 files"),
        "{signed}"
    );
    assert!(
        signed.contains("kunlun-trading-app 0.0.2 macos (aarch64-apple-darwin, x86_64-apple-darwin), 3 files"),
        "{signed}"
    );
    assert!(signed.contains(&format!("key {key_id}")), "{signed}");
    let signature = std::fs::read_to_string(windows.join("update-manifest.json.minisig")).unwrap();
    assert_eq!(
        signature.lines().nth(2),
        Some("trusted comment: kunlun-trading-app version=0.0.2 platform=windows")
    );

    // Verify both, as the App would.
    let pub_path = keys.join("update.pub");
    let pub_arg = pub_path.to_str().unwrap();
    let out = run_env(&["verify-update", "--pub", pub_arg, win_arg, mac_arg], None, &[]);
    let verified = stdout(&out);
    assert!(
        verified
            .lines()
            .all(|l| l.starts_with("ok ") && l.ends_with(&format!("key {key_id}"))),
        "{verified}"
    );
    assert_eq!(verified.lines().count(), 2);

    // A wrong password signs nothing.
    let before = std::fs::read_to_string(windows.join("update-manifest.json.minisig")).unwrap();
    let wrong = run_env(
        &[
            "sign-update",
            "--key",
            key_path.to_str().unwrap(),
            "--password-stdin",
            win_arg,
        ],
        Some("not it\n"),
        &[],
    );
    assert_eq!(wrong.status.code(), Some(2));
    assert!(stderr(&wrong).contains("wrong password"), "{}", stderr(&wrong));
    assert_eq!(
        std::fs::read_to_string(windows.join("update-manifest.json.minisig")).unwrap(),
        before
    );

    // A tampered file fails verification of that directory only; the exit status says so.
    std::fs::write(macos.join("licenses/OFL.txt"), b"ofl\n").unwrap();
    let out = run_env(&["verify-update", "--pub", pub_arg, win_arg, mac_arg], None, &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("ok {win_arg}")));
    assert!(
        stderr(&out).contains("licenses/OFL.txt does not match its SHA-256"),
        "{}",
        stderr(&out)
    );

    // A broken directory is refused before the password is read: nothing is signed.
    let out = run_env(
        &[
            "sign-update",
            "--key",
            key_path.to_str().unwrap(),
            "--password-stdin",
            win_arg,
            mac_arg,
        ],
        Some("signing pw\n"),
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("nothing was signed"), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(windows.join("update-manifest.json.minisig")).unwrap(),
        before
    );

    // A key that is not trusted.
    std::fs::write(macos.join("licenses/OFL.txt"), b"OFL\n").unwrap();
    let other = tmp.path().join("other");
    assert!(run_env(
        &[
            "update-key",
            "generate",
            "--out-dir",
            other.to_str().unwrap(),
            "--password-stdin"
        ],
        Some("x\n"),
        &[]
    )
    .status
    .success());
    let other_pub = other.join("update.pub");
    let out = run_env(
        &["verify-update", "--pub", other_pub.to_str().unwrap(), win_arg],
        None,
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("not a trusted key"), "{}", stderr(&out));
    let out = run_env(
        &[
            "verify-update",
            "--pub",
            other_pub.to_str().unwrap(),
            "--pub",
            pub_arg,
            win_arg,
        ],
        None,
        &[],
    );
    assert!(out.status.success(), "{}", stderr(&out));

    // Usage errors.
    let out = run_env(&["sign-update", "--password-stdin", win_arg], Some("signing pw\n"), &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("KUNLUN_UPDATE_SIGNING_KEY"), "{}", stderr(&out));
    let out = run_env(
        &["sign-update", "--key", pub_arg, "--password-stdin", win_arg],
        Some("signing pw\n"),
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("not a minisign secret key"), "{}", stderr(&out));
    let out = run_env(
        &["sign-update", "--key", key_path.to_str().unwrap(), win_arg],
        Some("signing pw\n"),
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--password-stdin"), "{}", stderr(&out));
    assert_eq!(
        run_env(&["verify-update", win_arg], None, &[]).status.code(),
        Some(2),
        "--pub is required"
    );
}

#[test]
fn sign_file_and_verify_file() {
    let tmp = tempfile::tempdir().unwrap();
    let keys = tmp.path().join("keys");
    let keys_arg = keys.to_str().unwrap();
    stdout(&run_env(
        &["update-key", "generate", "--out-dir", keys_arg, "--password-stdin"],
        Some("file pw\n"),
        &[],
    ));
    let key_path = keys.join("update.key");
    let key_arg = key_path.to_str().unwrap();
    let pub_path = keys.join("update.pub");
    let pub_arg = pub_path.to_str().unwrap();

    let sums = tmp.path().join("SHA256SUMS");
    let notes = tmp.path().join("notes.txt");
    std::fs::write(&sums, "00ff  a.zip\n").unwrap();
    std::fs::write(&notes, "notes\n").unwrap();
    let (sums_arg, notes_arg) = (sums.to_str().unwrap(), notes.to_str().unwrap());

    // The key comes from --key or the environment; one password for every file.
    let out = run_env(
        &["sign-file", "--key", key_arg, "--password-stdin", sums_arg, notes_arg],
        Some("file pw\n"),
        &[],
    );
    let signed = stdout(&out);
    assert_eq!(signed.lines().count(), 2, "{signed}");
    assert!(signed.contains(".minisig"), "{signed}");
    assert!(sums.with_file_name("SHA256SUMS.minisig").is_file());
    let env = [("KUNLUN_UPDATE_SIGNING_KEY", key_arg)];
    stdout(&run_env(
        &["sign-file", "--password-stdin", sums_arg],
        Some("file pw\n"),
        &env,
    ));

    let out = run_env(&["verify-file", "--pubkey", pub_arg, sums_arg, notes_arg], None, &[]);
    let verified = stdout(&out);
    assert_eq!(verified.lines().count(), 2, "{verified}");
    assert!(
        verified.lines().all(|l| l.starts_with("ok ") && l.contains("file=")),
        "{verified}"
    );

    // Tampered file: that one fails, the other is still reported; exit status 2.
    std::fs::write(&sums, "00ff  evil.zip\n").unwrap();
    let out = run_env(&["verify-file", "--pubkey", pub_arg, sums_arg, notes_arg], None, &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("ok {notes_arg}")));
    assert!(stderr(&out).contains("does not match"), "{}", stderr(&out));

    // Another public key.
    let other = tmp.path().join("other");
    stdout(&run_env(
        &[
            "update-key",
            "generate",
            "--out-dir",
            other.to_str().unwrap(),
            "--password-stdin",
        ],
        Some("pw\n"),
        &[],
    ));
    let other_pub = other.join("update.pub");
    let out = run_env(
        &["verify-file", "--pubkey", other_pub.to_str().unwrap(), notes_arg],
        None,
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("not one of the given public keys"),
        "{}",
        stderr(&out)
    );

    // A wrong password or a missing file signs nothing and writes no signature.
    std::fs::remove_file(notes.with_file_name("notes.txt.minisig")).unwrap();
    let out = run_env(
        &["sign-file", "--key", key_arg, "--password-stdin", notes_arg],
        Some("nope\n"),
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("wrong password"), "{}", stderr(&out));
    assert!(!notes.with_file_name("notes.txt.minisig").exists());
    let missing = tmp.path().join("missing");
    let out = run_env(
        &[
            "sign-file",
            "--key",
            key_arg,
            "--password-stdin",
            notes_arg,
            missing.to_str().unwrap(),
        ],
        Some("file pw\n"),
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("nothing was signed"), "{}", stderr(&out));
    assert!(!notes.with_file_name("notes.txt.minisig").exists());
    let out = run_env(&["sign-file", notes_arg], Some("x\n"), &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--key"), "{}", stderr(&out));
}
