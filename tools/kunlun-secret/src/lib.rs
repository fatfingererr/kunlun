//! kunlun-secret: generates the secret values that `clients.toml` reads from `.env`, the
//! gateway's TLS certificates, and the signing key and signatures of trading-App updates.
//!
//! - [`hash_password`]: argon2id PHC string for `KUNLUN_CLIENT_<ACCOUNT>_PASSWORD_HASH` and
//!   `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` (the first manager-app admin of kunlun-system),
//!   produced by `kunlun_common::customer::hash_password` (the same algorithm and default
//!   parameters that `customer::Authenticator` verifies against).
//! - [`generate_dma_secret`]: random 32-byte HMAC key as lowercase hex for
//!   `KUNLUN_DMA_<ACCOUNT>_API_SECRET`.
//! - [`generate_db_password`]: random 32-byte value as lowercase hex (64 characters) for
//!   `KUNLUN_DB_PASSWORD`, the MySQL password of kunlun-data, `KUNLUN_SYSTEM_DB_PASSWORD`, the
//!   password of the system domain's database kept by kunlun-data, and
//!   `KUNLUN_QUOTE_DB_PASSWORD`, the MySQL password of kunlun-quote.
//! - [`generate_clordid_key`]: random 32-byte master key as lowercase hex (64 characters) for
//!   `KUNLUN_CLORDID_KEY`, the key of the ClOrdIDs kunlun-account assigns.
//! - [`env_example`]: the repository's `.env.example`, optionally with every secret filled in.
//! - [`tls`]: a long-lived private CA (`ca.pem`, `ca.key`) and gateway server certificates
//!   issued by it (`server.pem`, `server.key`; referenced by `KUNLUN_TLS_CERT` / `KUNLUN_TLS_KEY`),
//!   and certificate summaries.
//! - [`update`]: the minisign key pair that signs trading-App updates (`update.key`, kept offline
//!   and encrypted with a password; `update.pub`, embedded by the App), signatures of version
//!   directories (`update-manifest.json.minisig`), and their verification with the App's check.

mod files;
pub mod tls;
pub mod update;

use std::fmt::Write as _;

use anyhow::{anyhow, ensure, Result};
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;

/// Length of a generated DMA API secret in bytes.
pub const DMA_SECRET_BYTES: usize = 32;

/// Random bytes in a generated database password (hex-encoded to twice as many characters).
pub const DB_PASSWORD_BYTES: usize = 32;

/// Bytes of a ClOrdID master key (hex-encoded to 64 characters).
pub const CLORDID_KEY_BYTES: usize = 32;

/// The `.env` template shipped at the repository root.
pub const ENV_EXAMPLE: &str = include_str!("../../../.env.example");

/// argon2id PHC hash of `password` (random salt, default parameters m=19456 KiB, t=2, p=1).
pub fn hash_password(password: &str) -> Result<String> {
    ensure!(!password.is_empty(), "the password must not be empty");
    kunlun_common::customer::hash_password(password).map_err(|e| anyhow!("argon2 hashing failed: {e}"))
}

/// Random DMA API secret: [`DMA_SECRET_BYTES`] bytes from the OS RNG, lowercase hex.
pub fn generate_dma_secret() -> String {
    let mut bytes = [0u8; DMA_SECRET_BYTES];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Random database password: [`DB_PASSWORD_BYTES`] bytes from the OS RNG, lowercase hex.
///
/// `.env` values are inserted into TOML verbatim, so the password must not contain quotes or
/// backslashes; hex digits are safe there and in a connection URL.
pub fn generate_db_password() -> String {
    let mut bytes = [0u8; DB_PASSWORD_BYTES];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Random ClOrdID master key: [`CLORDID_KEY_BYTES`] bytes from the OS RNG, lowercase hex.
///
/// Every kunlun-account instance serving the same accounts needs the same value, and it may
/// change only between trading days: two keys on one trading day are two different
/// permutations whose ClOrdIDs could collide.
pub fn generate_clordid_key() -> String {
    let mut bytes = [0u8; CLORDID_KEY_BYTES];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Kind of secret a `.env` variable holds, derived from its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    /// `KUNLUN_CLIENT_<ACCOUNT>_PASSWORD_HASH`, `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH`
    PasswordHash,
    /// `KUNLUN_DMA_<ACCOUNT>_API_SECRET`
    DmaSecret,
    /// `KUNLUN_DB_PASSWORD`, `KUNLUN_SYSTEM_DB_PASSWORD`, `KUNLUN_QUOTE_DB_PASSWORD`
    DbPassword,
    /// `KUNLUN_CLORDID_KEY`
    ClOrdIdKey,
}

/// Secret kind of a variable name; `None` for non-secret variables such as host addresses.
pub fn secret_kind(name: &str) -> Option<SecretKind> {
    if (name.starts_with("KUNLUN_CLIENT_") && name.ends_with("_PASSWORD_HASH"))
        || name == "KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH"
    {
        Some(SecretKind::PasswordHash)
    } else if name.starts_with("KUNLUN_DMA_") && name.ends_with("_API_SECRET") {
        Some(SecretKind::DmaSecret)
    } else if name == "KUNLUN_DB_PASSWORD" || name == "KUNLUN_SYSTEM_DB_PASSWORD" || name == "KUNLUN_QUOTE_DB_PASSWORD"
    {
        Some(SecretKind::DbPassword)
    } else if name == "KUNLUN_CLORDID_KEY" {
        Some(SecretKind::ClOrdIdKey)
    } else {
        None
    }
}

/// Whether a secret is optional, so that the configs may default it to empty and the service
/// starts without it: `KUNLUN_QUOTE_DB_PASSWORD` (kunlun-quote reads it only with
/// `KUNLUN_QUOTE_DB_BACKEND=mysql`), `KUNLUN_SYSTEM_DB_PASSWORD` (kunlun-data reads it only with
/// `KUNLUN_SYSTEM_DB_BACKEND=mysql`) and `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` (without it
/// kunlun-system creates no first admin). Every other secret is required.
pub fn secret_may_be_empty(name: &str) -> bool {
    name == "KUNLUN_QUOTE_DB_PASSWORD"
        || name == "KUNLUN_SYSTEM_DB_PASSWORD"
        || name == "KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH"
}

/// The `.env` template. With `password`, every password hash is replaced by a fresh hash of
/// that password (individually salted), every DMA secret by a fresh random secret, each
/// database password by a fresh random password, and the ClOrdID key by a fresh random key;
/// comments and the other variables are kept as they are.
pub fn env_example(password: Option<&str>) -> Result<String> {
    let Some(password) = password else {
        return Ok(ENV_EXAMPLE.to_string());
    };
    let mut out = String::with_capacity(ENV_EXAMPLE.len() + 1024);
    for line in ENV_EXAMPLE.lines() {
        let name = line
            .split_once('=')
            .map(|(k, _)| k.trim())
            .filter(|k| kunlun_common::config::env::is_valid_name(k));
        match name.and_then(|n| secret_kind(n).map(|kind| (n, kind))) {
            Some((name, SecretKind::PasswordHash)) => {
                let _ = writeln!(out, "{name}='{}'", hash_password(password)?);
            }
            Some((name, SecretKind::DmaSecret)) => {
                let _ = writeln!(out, "{name}='{}'", generate_dma_secret());
            }
            Some((name, SecretKind::DbPassword)) => {
                let _ = writeln!(out, "{name}='{}'", generate_db_password());
            }
            Some((name, SecretKind::ClOrdIdKey)) => {
                let _ = writeln!(out, "{name}='{}'", generate_clordid_key());
            }
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    use kunlun_common::account_id::FullAccount;
    use kunlun_common::config::env::{parse_dotenv, referenced_vars};
    use kunlun_common::customer::{AuthError, Authenticator, ClientRepository, FileClientRepository};

    use super::*;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn repo_with(hash: &str, secret: &str) -> FileClientRepository {
        let text = format!(
            "[[client]]\nfull_account = \"A0010000001\"\nmarkets = [\"fx\"]\npassword_hash = \"{hash}\"\n\
             [client.dma]\nuser_id = \"dma01\"\napi_secret = \"{secret}\"\nallowed_ips = [\"127.0.0.1\"]\n"
        );
        FileClientRepository::from_toml_str(&text).unwrap()
    }

    #[tokio::test]
    async fn hash_verifies_with_the_common_authenticator() {
        let hash = hash_password("correct horse").unwrap();
        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{hash}");
        let repo = repo_with(&hash, &generate_dma_secret());
        assert_eq!(repo.authenticate(&fa(), "correct horse").await, Ok(()));
        assert_eq!(
            repo.authenticate(&fa(), "wrong").await,
            Err(AuthError::InvalidCredentials)
        );
        assert_ne!(
            hash,
            hash_password("correct horse").unwrap(),
            "every hash has its own salt"
        );
        assert!(hash_password("").is_err());
    }

    #[test]
    fn dma_secret_is_lowercase_hex_of_32_bytes() {
        let s = generate_dma_secret();
        assert_eq!(s.len(), DMA_SECRET_BYTES * 2);
        assert!(s.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)), "{s}");
        assert_eq!(hex::decode(&s).unwrap().len(), DMA_SECRET_BYTES);
        assert_ne!(s, generate_dma_secret());
        let repo = repo_with(&hash_password("x").unwrap(), &s);
        let rec = repo.get(&fa()).unwrap();
        assert_eq!(
            rec.dma.as_ref().unwrap().secret_bytes().unwrap().len(),
            DMA_SECRET_BYTES
        );
    }

    #[test]
    fn db_password_is_lowercase_hex_and_filled_into_the_template() {
        let p = generate_db_password();
        assert_eq!(p.len(), 64);
        assert_eq!(p.len(), DB_PASSWORD_BYTES * 2);
        assert!(p.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)), "{p}");
        assert_ne!(p, generate_db_password());

        let vars = template_vars(&env_example(Some("dev-password")).unwrap());
        let filled = &vars["KUNLUN_DB_PASSWORD"];
        assert_eq!(filled.len(), 64, "{filled}");
        assert!(
            filled.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{filled}"
        );
        // The non-secret database settings keep their template values.
        assert_eq!(vars["KUNLUN_DB_BACKEND"], "sqlite");
        assert_eq!(vars["KUNLUN_DB_HOST"], "127.0.0.1");
        assert_eq!(vars["KUNLUN_DB_SSL_MODE"], "required");
        // kunlun-quote's password gets its own value; its store defaults to SQLite.
        let quote = &vars["KUNLUN_QUOTE_DB_PASSWORD"];
        assert_eq!(quote.len(), 64, "{quote}");
        assert_ne!(quote, filled);
        assert_eq!(vars["KUNLUN_QUOTE_DB_BACKEND"], "sqlite");
        assert_eq!(vars["KUNLUN_QUOTE_DB_NAME"], "kunlun_quote");
        // The system domain's database has its own password; it defaults to a local SQLite file.
        let system = &vars["KUNLUN_SYSTEM_DB_PASSWORD"];
        assert_eq!(system.len(), 64, "{system}");
        assert!(system != filled && system != quote);
        assert_eq!(vars["KUNLUN_SYSTEM_DB_BACKEND"], "sqlite");
        assert_eq!(vars["KUNLUN_SYSTEM_DB_USER"], "kunlun_sys");
    }

    #[test]
    fn clordid_key_is_64_hex_characters_and_filled_into_the_template() {
        let k = generate_clordid_key();
        assert_eq!(k.len(), 64);
        assert!(k.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)), "{k}");
        assert_eq!(hex::decode(&k).unwrap().len(), CLORDID_KEY_BYTES);
        assert_ne!(k, generate_clordid_key());

        assert_eq!(
            template_vars(ENV_EXAMPLE)["KUNLUN_CLORDID_KEY"],
            "replace-with-output-of-kunlun-secret-clordid-key"
        );
        let filled = &template_vars(&env_example(Some("dev-password")).unwrap())["KUNLUN_CLORDID_KEY"];
        assert_eq!(filled.len(), 64, "{filled}");
        assert!(filled.chars().all(|c| c.is_ascii_hexdigit()), "{filled}");
    }

    #[test]
    fn secret_kinds_follow_variable_names() {
        assert_eq!(
            secret_kind("KUNLUN_CLIENT_A0010000001_PASSWORD_HASH"),
            Some(SecretKind::PasswordHash)
        );
        assert_eq!(
            secret_kind("KUNLUN_DMA_A0010000001_API_SECRET"),
            Some(SecretKind::DmaSecret)
        );
        assert_eq!(secret_kind("KUNLUN_DB_PASSWORD"), Some(SecretKind::DbPassword));
        assert_eq!(secret_kind("KUNLUN_QUOTE_DB_PASSWORD"), Some(SecretKind::DbPassword));
        assert_eq!(secret_kind("KUNLUN_QUOTE_DB_USER"), None);
        assert!(secret_may_be_empty("KUNLUN_QUOTE_DB_PASSWORD"));
        assert_eq!(secret_kind("KUNLUN_SYSTEM_DB_PASSWORD"), Some(SecretKind::DbPassword));
        assert!(secret_may_be_empty("KUNLUN_SYSTEM_DB_PASSWORD"));
        assert_eq!(secret_kind("KUNLUN_SYSTEM_DB_USER"), None);
        assert!(
            !secret_may_be_empty("KUNLUN_DB_PASSWORD"),
            "kunlun-data needs its password with either backend"
        );
        assert_eq!(secret_kind("KUNLUN_CLORDID_KEY"), Some(SecretKind::ClOrdIdKey));
        assert_eq!(
            secret_kind("KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH"),
            Some(SecretKind::PasswordHash)
        );
        assert!(
            secret_may_be_empty("KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH"),
            "without it kunlun-system creates no first admin"
        );
        assert_eq!(secret_kind("KUNLUN_GATEWAY_HOST"), None);
        assert_eq!(secret_kind("KUNLUN_DB_HOST"), None);
        assert_eq!(secret_kind("KUNLUN_DB_USER"), None);
    }

    fn template_vars(text: &str) -> BTreeMap<String, String> {
        parse_dotenv(text, ".env.example").unwrap().into_iter().collect()
    }

    /// Value of a non-secret variable in the template, which is also its default in the configs:
    /// host addresses fall back to loopback, the gateway certificate files to "not set", the
    /// database settings to the local SQLite file (MySQL with TLS when switched on), and the quote
    /// store to its local SQLite file (MySQL `kunlun_quote` when switched on).
    fn expected_default(name: &str) -> &'static str {
        match name {
            "KUNLUN_TLS_CERT" | "KUNLUN_TLS_KEY" => "",
            "KUNLUN_DB_BACKEND" => "sqlite",
            "KUNLUN_DB_PORT" => "3306",
            "KUNLUN_DB_NAME" | "KUNLUN_DB_USER" => "kunlun",
            "KUNLUN_DB_SSL_MODE" => "required",
            "KUNLUN_DB_SQLITE_PATH" => "./data/data/kunlun.sqlite3",
            "KUNLUN_QUOTE_DB_BACKEND" => "sqlite",
            "KUNLUN_QUOTE_DB_PORT" => "3306",
            "KUNLUN_QUOTE_DB_NAME" | "KUNLUN_QUOTE_DB_USER" => "kunlun_quote",
            "KUNLUN_QUOTE_DB_SSL_MODE" => "required",
            "KUNLUN_QUOTE_DB_SQLITE_PATH" => "./data/quote/quote.sqlite3",
            "KUNLUN_QUOTE_DB_BUFFER_PATH" => "./data/quote/quote-buffer.sqlite3",
            "KUNLUN_SYSTEM_DB_BACKEND" => "sqlite",
            "KUNLUN_SYSTEM_DB_PORT" => "3306",
            "KUNLUN_SYSTEM_DB_NAME" => "kunlun_system",
            "KUNLUN_SYSTEM_DB_USER" => "kunlun_sys",
            "KUNLUN_SYSTEM_DB_SSL_MODE" => "required",
            "KUNLUN_SYSTEM_DB_SQLITE_PATH" => "./data/data/system.sqlite3",
            "KUNLUN_SYSTEM_DB_BUFFER_PATH" => "./data/data/system-buffer.sqlite3",
            _ if name.ends_with("_HOST") => "127.0.0.1",
            _ => panic!("{name} has no documented default"),
        }
    }

    #[test]
    fn template_is_valid_and_holds_no_secrets() {
        let vars = template_vars(ENV_EXAMPLE);
        for (name, value) in &vars {
            if secret_kind(name).is_some() {
                assert!(
                    value.starts_with("replace-with-output-of-kunlun-secret"),
                    "{name} must be a placeholder"
                );
            } else {
                assert_eq!(value, expected_default(name), "{name}");
            }
        }
        assert_eq!(vars.get("KUNLUN_TLS_CERT").map(String::as_str), Some(""));
        assert_eq!(vars.get("KUNLUN_TLS_KEY").map(String::as_str), Some(""));
        assert_eq!(env_example(None).unwrap(), ENV_EXAMPLE);
    }

    #[test]
    fn filled_template_hashes_the_password_and_loads_the_dev_clients_file() {
        let filled = env_example(Some("dev-password")).unwrap();
        let vars = template_vars(&filled);
        assert_eq!(
            vars.keys().collect::<Vec<_>>(),
            template_vars(ENV_EXAMPLE).keys().collect::<Vec<_>>()
        );
        assert!(!filled.contains("replace-with-output"));
        assert!(kunlun_common::customer::verify_password(
            &vars["KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH"],
            "dev-password"
        ));

        // The dev accounts carry no password: logins are checked against kunlun-system's directory.
        let clients = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/dev/clients.toml");
        let raw = std::fs::read_to_string(clients).unwrap();
        let text = kunlun_common::config::expand_env_with(&raw, "clients.toml", |n| vars.get(n).cloned()).unwrap();
        let repo = FileClientRepository::from_toml_str(&text).unwrap();
        assert_eq!(repo.len(), 5);
        assert!(repo.all().iter().all(|rec| rec.password_hash.is_none()));
    }

    fn config_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                config_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "toml") {
                out.push(path);
            }
        }
    }

    #[test]
    fn template_matches_the_variables_used_by_configs() {
        let mut files = Vec::new();
        config_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs"), &mut files);
        config_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy"), &mut files);
        assert!(!files.is_empty());
        let mut used = BTreeSet::new();
        for f in &files {
            for (name, default) in referenced_vars(&std::fs::read_to_string(f).unwrap()) {
                // Secrets have no defaults (an opt-in backend's secret defaults to empty); every
                // other variable falls back to its template value.
                match secret_kind(&name) {
                    Some(_) if secret_may_be_empty(&name) => {
                        assert_eq!(default.as_deref(), Some(""), "{name} in {}", f.display())
                    }
                    Some(_) => assert!(default.is_none(), "{name} in {} must not have a default", f.display()),
                    None => assert_eq!(
                        default.as_deref(),
                        Some(expected_default(&name)),
                        "{name} in {}",
                        f.display()
                    ),
                }
                used.insert(name);
            }
        }
        let documented: BTreeSet<String> = template_vars(ENV_EXAMPLE).into_keys().collect();
        assert_eq!(
            used, documented,
            "configs and .env.example must list the same variables"
        );
    }
}
