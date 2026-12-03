//! kunlun-secret: generates the secret values that `configs/*/clients.toml`,
//! `configs/*/data/data.toml`, `configs/*/quote/quote.toml`, and `configs/*/account/account.toml`
//! read from `.env`, the gateway's TLS certificates, and the signing key and signatures of
//! trading-App updates.
//!
//! ```text
//! kunlun-secret hash-password [--password <p>]     argon2id hash for KUNLUN_CLIENT_<ACCOUNT>_PASSWORD_HASH or KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH
//! kunlun-secret dma-secret                         random hex secret for KUNLUN_DMA_<ACCOUNT>_API_SECRET
//! kunlun-secret db-password                        random hex password for KUNLUN_DB_PASSWORD, KUNLUN_SYSTEM_DB_PASSWORD or KUNLUN_QUOTE_DB_PASSWORD
//! kunlun-secret clordid-key                        random hex master key for KUNLUN_CLORDID_KEY
//! kunlun-secret env-example [--fill] [--password <p>] [--output <file> [--force]]
//!                                                  print or write the .env template, optionally with fresh values
//! kunlun-secret tls-cert init-ca --name <cn> [--days 3650 | --not-after <time>] --out-dir <dir> [--force]
//!                                                  long-lived CA: ca.pem (for clients), ca.key (keep offline)
//! kunlun-secret tls-cert issue-server --ca-dir <dir> --san <host> [--san <host>...]
//!                                     [--days 825 | --not-after <time>|ca] --out-dir <dir> [--force]
//!                                                  gateway certificate: server.pem (with the CA), server.key
//! kunlun-secret tls-cert show <pem> [--json]       subject, SANs, validity and fingerprint of each certificate
//! kunlun-secret update-key generate --out-dir <dir> [--name update] [--password-stdin]
//!                                                  trading-App update signing key: <name>.key (encrypted, keep
//!                                                  offline), <name>.pub (embedded by the App)
//! kunlun-secret sign-update [--key <file.key>] [--password-stdin] <version-dir>...
//!                                                  check each version directory and write update-manifest.json.minisig
//! kunlun-secret verify-update --pub <file.pub> [--pub <file.pub>] <version-dir>...
//!                                                  the App's check: signature, trusted comment and every file
//! kunlun-secret sign-file [--key <file.key>] [--password-stdin] <file>...
//!                                                  sign any file with the same key: <file>.minisig, which the
//!                                                  minisign tool verifies (minisign -Vm <file> -p update.pub)
//! kunlun-secret verify-file --pubkey <file.pub> [--pubkey <file.pub>] <file>...
//!                                                  check <file>.minisig of each file
//! ```
//!
//! Values go to stdout and hints to stderr, so `kunlun-secret dma-secret > file` stores only
//! the value. Without `--password`, the password is read from stdin: with echo turned off
//! (and asked twice) when stdin is a terminal, otherwise as one line.
//!
//! `tls-cert` never prompts: `init-ca` and `issue-server` print a summary of the new certificate
//! to stdout and the written paths to stderr, and refuse to replace existing outputs without
//! `--force`. Private keys only go to their files (mode 0600 on Unix), never to stdout or stderr.
//! The validity ends after `--days` days, or at the `--not-after` time instead: an RFC 3339 time
//! (`2027-01-31T23:59:59+08:00`), a date `YYYY-MM-DD` meaning 23:59:59 UTC+08:00 that day, or, for
//! `issue-server` only, `ca` for the same second as the CA. A server certificate never ends after
//! its CA.
//!
//! The update key's password is never a command-line argument. `update-key generate` asks for it
//! twice and `sign-update` once, with echo turned off; stdin must then be a terminal. With
//! `--password-stdin` both read it as one line from stdin instead (scripts and tests).
//! `update-key generate` never replaces a file. `sign-update` takes the key from `--key` or
//! `$KUNLUN_UPDATE_SIGNING_KEY`, checks every directory before asking for the password, signs
//! nothing when one of them fails, and replaces older signatures. `verify-update` checks every
//! directory and reports each; any failure makes the exit status 2. `sign-file` takes the key and
//! the password like `sign-update`, signs every file with one password prompt, replaces older
//! `<file>.minisig` files, and signs nothing when a file cannot be read. `verify-file` reports each
//! file and exits with 2 when any fails.
//!
//! Exit status: 0 on success, 2 on any failure (including usage errors and refusing to replace
//! a file).

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand};
use kunlun_common::tls_cert::{NotAfter, DEFAULT_CA_DAYS, DEFAULT_SERVER_DAYS};
use kunlun_secret::{tls, update};

/// kunlun secret helper.
#[derive(Debug, Parser)]
#[command(
    name = "kunlun-secret",
    version,
    about = "kunlun secret helper: password hashes, DMA API secrets, the database password, and the ClOrdID key for .env, the gateway's TLS certificates, and the signing key and signatures of trading-App updates"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print an argon2id hash of a password (value of KUNLUN_CLIENT_<ACCOUNT>_PASSWORD_HASH or KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH)
    HashPassword {
        /// password; read from stdin when omitted (no echo on a terminal)
        #[arg(long)]
        password: Option<String>,
    },
    /// Print a random 32-byte DMA API secret as lowercase hex (value of KUNLUN_DMA_<ACCOUNT>_API_SECRET)
    DmaSecret,
    /// Print a random 32-byte database password as lowercase hex (value of KUNLUN_DB_PASSWORD, KUNLUN_SYSTEM_DB_PASSWORD or KUNLUN_QUOTE_DB_PASSWORD)
    DbPassword,
    /// Print a random 32-byte ClOrdID master key as lowercase hex (value of KUNLUN_CLORDID_KEY)
    ClordidKey,
    /// Print the .env template (.env.example)
    EnvExample {
        /// fill every password hash, DMA secret, database password, and the ClOrdID key with freshly generated values
        #[arg(long)]
        fill: bool,
        /// password to hash for every account (implies --fill); read from stdin with --fill when omitted
        #[arg(long)]
        password: Option<String>,
        /// write the result to this file (UTF-8 without BOM, LF line endings) instead of stdout
        #[arg(long)]
        output: Option<PathBuf>,
        /// replace the output file when it already exists
        #[arg(long, requires = "output")]
        force: bool,
    },
    /// Create and inspect the gateway's TLS certificates (private CA and server certificate)
    TlsCert {
        #[command(subcommand)]
        command: TlsCertCommand,
    },
    /// Create the minisign key pair that signs trading-App updates
    UpdateKey {
        #[command(subcommand)]
        command: UpdateKeyCommand,
    },
    /// Sign trading-App version directories made by pack-client: checks the manifest and every file, then writes update-manifest.json.minisig
    SignUpdate {
        /// password-protected secret key from `update-key generate`; defaults to $KUNLUN_UPDATE_SIGNING_KEY
        #[arg(long, value_name = "FILE")]
        key: Option<PathBuf>,
        /// read the key's password as one line from stdin instead of prompting on the terminal
        #[arg(long)]
        password_stdin: bool,
        /// version directories, e.g. dist/updates/windows/0.0.2 (the password is asked once for all)
        #[arg(value_name = "VERSION_DIR", required = true)]
        dirs: Vec<PathBuf>,
    },
    /// Verify signed version directories as the trading App does: signature, trusted comment, manifest and every file
    VerifyUpdate {
        /// trusted public key file from `update-key generate` (repeatable, at most two: the signing key and its backup)
        #[arg(long = "pub", value_name = "FILE", required = true)]
        public_keys: Vec<PathBuf>,
        /// version directories, e.g. dist/updates/windows/0.0.2
        #[arg(value_name = "VERSION_DIR", required = true)]
        dirs: Vec<PathBuf>,
    },
    /// Sign any file with the update signing key: writes <file>.minisig (minisign format, verified by `minisign -Vm <file> -p update.pub`)
    SignFile {
        /// password-protected secret key from `update-key generate`; defaults to $KUNLUN_UPDATE_SIGNING_KEY
        #[arg(long, value_name = "FILE")]
        key: Option<PathBuf>,
        /// read the key's password as one line from stdin instead of prompting on the terminal
        #[arg(long)]
        password_stdin: bool,
        /// files to sign, e.g. SHA256SUMS (the password is asked once for all)
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,
    },
    /// Verify <file>.minisig of each file against a public key
    VerifyFile {
        /// trusted public key file, e.g. apps/kunlun-trading-app/update-keys/update.pub (repeatable, at most two)
        #[arg(long = "pubkey", value_name = "FILE", required = true)]
        public_keys: Vec<PathBuf>,
        /// files to verify; each needs <file>.minisig next to it
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum UpdateKeyCommand {
    /// Create <name>.key (secret key encrypted with a password; keep it offline) and <name>.pub (public key the App embeds); existing files are never replaced
    Generate {
        /// directory for the two files (created when missing)
        #[arg(long)]
        out_dir: PathBuf,
        /// file name without extension, e.g. update-backup for the backup key
        #[arg(long, default_value = update::DEFAULT_KEY_NAME)]
        name: String,
        /// read the new password as one line from stdin instead of prompting twice on the terminal
        #[arg(long)]
        password_stdin: bool,
    },
}

#[derive(Debug, Subcommand)]
enum TlsCertCommand {
    /// Create a long-lived CA: ca.pem (handed to clients) and ca.key (kept offline)
    InitCa {
        /// CA common name, e.g. "kunlun gateway CA"
        #[arg(long)]
        name: String,
        /// validity in days
        #[arg(long, default_value_t = DEFAULT_CA_DAYS, conflicts_with = "not_after")]
        days: u32,
        /// end of validity instead of --days: an RFC 3339 time such as 2027-01-31T23:59:59+08:00, or a date YYYY-MM-DD meaning 23:59:59 UTC+08:00 that day
        #[arg(long, value_name = "TIME", value_parser = parse_ca_not_after)]
        not_after: Option<NotAfter>,
        /// directory for ca.pem and ca.key (created when missing)
        #[arg(long)]
        out_dir: PathBuf,
        /// replace an existing ca.pem / ca.key
        #[arg(long)]
        force: bool,
    },
    /// Issue a gateway server certificate with an existing CA: server.pem (server certificate, then the CA) and server.key
    IssueServer {
        /// directory that holds ca.pem and ca.key
        #[arg(long)]
        ca_dir: PathBuf,
        /// DNS name or IP address clients connect to (repeatable; the first one is also the subject name)
        #[arg(long = "san", value_name = "HOST", required = true)]
        sans: Vec<String>,
        /// validity in days (at most the CA's remaining validity)
        #[arg(long, default_value_t = DEFAULT_SERVER_DAYS, conflicts_with = "not_after")]
        days: u32,
        /// end of validity instead of --days, at most the CA's: ca for the same second as the CA, an RFC 3339 time such as 2027-01-31T23:59:59+08:00, or a date YYYY-MM-DD meaning 23:59:59 UTC+08:00 that day
        #[arg(long, value_name = "TIME|ca", value_parser = parse_server_not_after)]
        not_after: Option<NotAfter>,
        /// directory for server.pem and server.key (created when missing)
        #[arg(long)]
        out_dir: PathBuf,
        /// replace an existing server.pem / server.key
        #[arg(long)]
        force: bool,
    },
    /// Print subject, issuer, SANs, validity and SHA-256 fingerprint of every certificate in a PEM file
    Show {
        /// PEM file, e.g. ca.pem or server.pem
        pem: PathBuf,
        /// print a JSON array (one object per certificate) instead of text
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kunlun-secret: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(command: Command) -> Result<()> {
    match command {
        Command::HashPassword { password } => {
            let password = match password {
                Some(p) => p,
                None => read_password()?,
            };
            let hash = kunlun_secret::hash_password(&password)?;
            println!("{hash}");
            eprintln!("hint: store it in .env in single quotes, e.g. KUNLUN_CLIENT_<ACCOUNT>_PASSWORD_HASH='<hash>'");
        }
        Command::DmaSecret => {
            println!("{}", kunlun_secret::generate_dma_secret());
            eprintln!(
                "hint: store it in .env as KUNLUN_DMA_<ACCOUNT>_API_SECRET; the DMA client signs its login \
                 with the same value"
            );
        }
        Command::DbPassword => {
            println!("{}", kunlun_secret::generate_db_password());
            eprintln!(
                "hint: store it in .env as KUNLUN_DB_PASSWORD (kunlun-data), KUNLUN_SYSTEM_DB_PASSWORD (kunlun-data's system store) or \
                 KUNLUN_QUOTE_DB_PASSWORD (kunlun-quote) and give the MySQL user (KUNLUN_DB_USER, KUNLUN_SYSTEM_DB_USER or \
                 KUNLUN_QUOTE_DB_USER) the same password"
            );
        }
        Command::ClordidKey => {
            println!("{}", kunlun_secret::generate_clordid_key());
            eprintln!(
                "hint: store it in .env on the account host as KUNLUN_CLORDID_KEY; every account instance serving the same \
                 accounts needs the same value, and it may change only between trading days"
            );
        }
        Command::EnvExample {
            fill,
            password,
            output,
            force,
        } => {
            if let Some(path) = &output {
                if path.exists() && !force {
                    bail!("{} already exists; pass --force to replace it", path.display());
                }
            }
            let password = match (fill, password) {
                (_, Some(p)) => Some(p),
                (true, None) => Some(read_password()?),
                (false, None) => None,
            };
            let text = kunlun_secret::env_example(password.as_deref())?;
            match output {
                Some(path) => {
                    // Written by the tool itself so the bytes do not depend on shell redirection
                    // (Windows PowerShell 5.1 would write UTF-16 or add a BOM).
                    std::fs::write(&path, text.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
                    eprintln!("wrote {}; keep it out of version control", path.display());
                }
                None => {
                    print!("{text}");
                    std::io::stdout().flush().context("writing to stdout")?;
                }
            }
        }
        Command::TlsCert { command } => run_tls_cert(command)?,
        Command::UpdateKey {
            command:
                UpdateKeyCommand::Generate {
                    out_dir,
                    name,
                    password_stdin,
                },
        } => {
            run_update_key_generate(&out_dir, &name, password_stdin)?;
        }
        Command::SignUpdate {
            key,
            password_stdin,
            dirs,
        } => run_sign_update(key, password_stdin, &dirs)?,
        Command::VerifyUpdate { public_keys, dirs } => run_verify_update(&public_keys, &dirs)?,
        Command::SignFile {
            key,
            password_stdin,
            files,
        } => run_sign_file(key, password_stdin, &files)?,
        Command::VerifyFile { public_keys, files } => run_verify_file(&public_keys, &files)?,
    }
    Ok(())
}

fn run_update_key_generate(out_dir: &std::path::Path, name: &str, password_stdin: bool) -> Result<()> {
    let (secret_path, public_path) = update::key_paths(out_dir, name);
    for path in [&secret_path, &public_path] {
        ensure!(
            path.symlink_metadata().is_err(),
            "refusing to replace {}",
            path.display()
        );
    }
    let password = read_key_password(password_stdin, "Password for the new key: ", true)?;
    let key = update::generate_key(out_dir, name, &password)?;
    print_stdout(&format!("key id:     {}\npublic key: {}\n", key.key_id, key.public_key))?;
    eprintln!("wrote {} and {}", key.secret_path.display(), key.public_path.display());
    eprintln!(
        "hint: copy {} into {}/ of the repository so the App trusts it (at most two keys: the signing key and its backup); \
         keep {} and its password offline, never on a build machine or server",
        public_path.file_name().unwrap_or_default().to_string_lossy(),
        update::APP_KEYS_DIR,
        secret_path.file_name().unwrap_or_default().to_string_lossy()
    );
    Ok(())
}

/// The secret key file of `--key`, else `$KUNLUN_UPDATE_SIGNING_KEY`, read and checked (its
/// password is not asked yet).
fn read_signing_key_file(key: Option<PathBuf>) -> Result<(PathBuf, String)> {
    let key_path = match key {
        Some(path) => path,
        None => match std::env::var_os(update::SIGNING_KEY_ENV) {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => bail!("pass --key <file.key> or set {}", update::SIGNING_KEY_ENV),
        },
    };
    let key_text = std::fs::read_to_string(&key_path).with_context(|| format!("reading {}", key_path.display()))?;
    update::check_secret_key_text(&key_text).with_context(|| key_path.display().to_string())?;
    Ok((key_path, key_text))
}

fn run_sign_update(key: Option<PathBuf>, password_stdin: bool, dirs: &[PathBuf]) -> Result<()> {
    let (key_path, key_text) = read_signing_key_file(key)?;

    // Every directory is checked before the password is asked, so a broken one costs no typing.
    let mut checked = Vec::with_capacity(dirs.len());
    let mut failed = 0;
    for dir in dirs {
        match update::check_unsigned(dir) {
            Ok(version) => {
                if let Some(warning) = update::layout_warning(dir, &version) {
                    eprintln!(
                        "warning: {}: {warning}; kunlun-system serves it only under that name",
                        dir.display()
                    );
                }
                checked.push(version);
            }
            Err(e) => {
                eprintln!("kunlun-secret: {}: {e:#}", dir.display());
                failed += 1;
            }
        }
    }
    if failed > 0 {
        bail!(
            "{failed} of {} directories do not check out; nothing was signed",
            dirs.len()
        );
    }

    let password = read_key_password(password_stdin, &format!("Password for {}: ", key_path.display()), false)?;
    let key = update::SigningKey::unlock(&key_text, &password).with_context(|| key_path.display().to_string())?;
    let mut failed = 0;
    for (dir, version) in dirs.iter().zip(&checked) {
        match update::sign_checked(&key, dir, version) {
            Ok(signed) => println!(
                "signed {}: {}, key {}",
                dir.display(),
                update::summary(&signed),
                key.key_id()
            ),
            Err(e) => {
                eprintln!("kunlun-secret: {}: {e:#}", dir.display());
                failed += 1;
            }
        }
    }
    ensure!(failed == 0, "{failed} of {} directories were not signed", dirs.len());
    Ok(())
}

fn run_sign_file(key: Option<PathBuf>, password_stdin: bool, files: &[PathBuf]) -> Result<()> {
    let (key_path, key_text) = read_signing_key_file(key)?;

    // Every file is read before the password is asked, so a missing one costs no typing.
    let unreadable: Vec<&PathBuf> = files.iter().filter(|f| !f.is_file()).collect();
    for file in &unreadable {
        eprintln!("kunlun-secret: {}: not a file", file.display());
    }
    ensure!(
        unreadable.is_empty(),
        "{} of {} files cannot be signed; nothing was signed",
        unreadable.len(),
        files.len()
    );

    let password = read_key_password(password_stdin, &format!("Password for {}: ", key_path.display()), false)?;
    let key = update::SigningKey::unlock(&key_text, &password).with_context(|| key_path.display().to_string())?;
    let mut failed = 0;
    for file in files {
        match update::sign_file(&key, file) {
            Ok(path) => println!("signed {}: {}, key {}", file.display(), path.display(), key.key_id()),
            Err(e) => {
                eprintln!("kunlun-secret: {}: {e:#}", file.display());
                failed += 1;
            }
        }
    }
    ensure!(failed == 0, "{failed} of {} files were not signed", files.len());
    Ok(())
}

fn run_verify_file(public_keys: &[PathBuf], files: &[PathBuf]) -> Result<()> {
    let keys = update::load_public_keys(public_keys)?;
    let mut failed = 0;
    for file in files {
        match update::verify_file(&keys, file) {
            Ok(verified) => println!(
                "ok {}: key {}, {}",
                file.display(),
                verified.key_id,
                verified.trusted_comment
            ),
            Err(e) => {
                eprintln!("kunlun-secret: {}: {e:#}", file.display());
                failed += 1;
            }
        }
    }
    ensure!(failed == 0, "{failed} of {} files failed verification", files.len());
    Ok(())
}

fn run_verify_update(public_keys: &[PathBuf], dirs: &[PathBuf]) -> Result<()> {
    let keys = update::load_trusted_keys(public_keys)?;
    let mut failed = 0;
    for dir in dirs {
        match update::verify_version_dir(&keys, dir) {
            Ok(version) => {
                let key_id = version.key_id.map(|id| id.to_string()).unwrap_or_default();
                println!("ok {}: {}, key {key_id}", dir.display(), update::summary(&version));
                if let Some(warning) = update::layout_warning(dir, &version) {
                    eprintln!(
                        "warning: {}: {warning}; kunlun-system serves it only under that name",
                        dir.display()
                    );
                }
            }
            Err(e) => {
                eprintln!("kunlun-secret: {}: {e:#}", dir.display());
                failed += 1;
            }
        }
    }
    ensure!(
        failed == 0,
        "{failed} of {} directories failed verification",
        dirs.len()
    );
    Ok(())
}

/// The update key's password: one line from stdin with `from_stdin`, otherwise typed on the
/// terminal without echo (twice with `confirm`). Never empty.
fn read_key_password(from_stdin: bool, prompt: &str, confirm: bool) -> Result<String> {
    let password = if from_stdin {
        read_stdin_line()?
    } else {
        ensure!(
            std::io::stdin().is_terminal(),
            "stdin is not a terminal; pass --password-stdin to read the password from stdin"
        );
        let first = prompt_hidden(prompt)?;
        if confirm && first != prompt_hidden("Repeat password: ")? {
            bail!("the passwords do not match");
        }
        first
    };
    ensure!(!password.is_empty(), "the password must not be empty");
    Ok(password)
}

/// `--not-after` of `init-ca`: a time or a date; `ca` is refused, a CA cannot follow itself.
fn parse_ca_not_after(text: &str) -> std::result::Result<NotAfter, String> {
    match parse_server_not_after(text)? {
        NotAfter::Ca => Err("ca applies to issue-server only; give a time or a date YYYY-MM-DD".into()),
        not_after => Ok(not_after),
    }
}

/// `--not-after` of `issue-server`: a time, a date, or `ca`.
fn parse_server_not_after(text: &str) -> std::result::Result<NotAfter, String> {
    text.parse::<NotAfter>().map_err(|e| e.to_string())
}

fn run_tls_cert(command: TlsCertCommand) -> Result<()> {
    match command {
        TlsCertCommand::InitCa {
            name,
            days,
            not_after,
            out_dir,
            force,
        } => {
            let ca = tls::init_ca(&name, not_after.unwrap_or(NotAfter::Days(days)), &out_dir, force)?;
            print_stdout(&tls::format_text(std::slice::from_ref(&ca.info)))?;
            eprintln!("wrote {} and {}", ca.cert_path.display(), ca.key_path.display());
            eprintln!(
                "hint: hand out {} only (client packages, kunlun-cli --ca); keep {} offline, never on the gateway host or a website",
                tls::CA_CERT_FILE,
                tls::CA_KEY_FILE
            );
        }
        TlsCertCommand::IssueServer {
            ca_dir,
            sans,
            days,
            not_after,
            out_dir,
            force,
        } => {
            let server = tls::issue_server(
                &ca_dir,
                &sans,
                not_after.unwrap_or(NotAfter::Days(days)),
                &out_dir,
                force,
            )?;
            print_stdout(&tls::format_text(std::slice::from_ref(&server.info)))?;
            eprintln!("wrote {} and {}", server.cert_path.display(), server.key_path.display());
            eprintln!(
                "hint: install both on the gateway host and set KUNLUN_TLS_CERT and KUNLUN_TLS_KEY in its .env; clients keep using the same {}",
                tls::CA_CERT_FILE
            );
        }
        TlsCertCommand::Show { pem, json } => {
            let infos = tls::show(&pem)?;
            print_stdout(
                &(if json {
                    tls::format_json(&infos)
                } else {
                    tls::format_text(&infos)
                }),
            )?;
        }
    }
    Ok(())
}

fn print_stdout(text: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes()).context("writing to stdout")?;
    out.flush().context("writing to stdout")
}

/// Read the password from stdin: hidden and confirmed on a terminal, one line otherwise.
fn read_password() -> Result<String> {
    if !std::io::stdin().is_terminal() {
        return read_stdin_line();
    }
    let first = prompt_hidden("Password: ")?;
    let second = prompt_hidden("Repeat password: ")?;
    if first != second {
        bail!("the passwords do not match");
    }
    Ok(first)
}

fn prompt_hidden(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    std::io::stderr().flush().ok();
    let line = tty::read_line_without_echo().context("reading the password from the terminal")?;
    Ok(trim_newline(line))
}

/// One password line from stdin, without its line ending and without the UTF-8 byte order mark
/// that Windows PowerShell puts in front of text piped to a program (a password typed at the
/// prompt never has one, so keeping it would make the two disagree).
fn read_stdin_line() -> Result<String> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("reading the password from stdin")?;
    let line = trim_newline(line);
    Ok(match line.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => line,
    })
}

fn trim_newline(mut s: String) -> String {
    while s.ends_with(['\n', '\r']) {
        s.pop();
    }
    s
}

#[cfg(unix)]
mod tty {
    use std::io::BufRead;

    /// Read one line from the terminal on stdin with echo turned off; the terminal mode is
    /// restored before returning.
    pub fn read_line_without_echo() -> std::io::Result<String> {
        let fd = libc::STDIN_FILENO;
        // SAFETY: `termios` is plain data; tcgetattr fills it for the terminal on `fd`.
        let mut term: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: `fd` is stdin and `term` is a valid, writable termios.
        if unsafe { libc::tcgetattr(fd, &mut term) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let original = term;
        term.c_lflag &= !libc::ECHO;
        // Echo the final newline so the next output starts on a fresh line.
        term.c_lflag |= libc::ECHONL;
        // SAFETY: `term` is a valid termios derived from the current settings of `fd`.
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &term) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut line = String::new();
        let result = std::io::stdin().lock().read_line(&mut line);
        // SAFETY: restores the settings read above on the same descriptor.
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, &original);
        }
        result.map(|_| line)
    }
}

#[cfg(windows)]
mod tty {
    use std::io::BufRead;

    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, CONSOLE_MODE, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
    };

    /// Read one line from the console on stdin with echo turned off; the console mode is
    /// restored before returning.
    pub fn read_line_without_echo() -> std::io::Result<String> {
        // SAFETY: GetStdHandle has no preconditions; the handle is owned by the process.
        let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let mut mode: CONSOLE_MODE = 0;
        // SAFETY: `handle` is the stdin console handle and `mode` is a valid out-pointer.
        if unsafe { GetConsoleMode(handle, &mut mode) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: only the echo flag of the mode read above is changed.
        if unsafe { SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut line = String::new();
        let result = std::io::stdin().lock().read_line(&mut line);
        // SAFETY: restores the mode read above on the same handle.
        unsafe {
            SetConsoleMode(handle, mode);
        }
        // The newline typed by the user was not echoed.
        eprintln!();
        result.map(|_| line)
    }
}

#[cfg(not(any(unix, windows)))]
mod tty {
    use std::io::BufRead;

    /// Platforms without a known terminal API read the line with echo.
    pub fn read_line_without_echo() -> std::io::Result<String> {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        Ok(line)
    }
}
