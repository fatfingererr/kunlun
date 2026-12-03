//! Trading-App update signing: the minisign key pair whose public half the App embeds, signatures
//! of version directories made by pack-client, and their verification, built on
//! [`kunlun_common::client_update`].
//!
//! | Function | Reads | Writes |
//! |---|---|---|
//! | [`generate_key`] | — | `<name>.key` (secret key, encrypted with a password), `<name>.pub` (public key) |
//! | [`check_secret_key_text`], [`SigningKey::unlock`] | `<name>.key` and its password | — |
//! | [`check_unsigned`] | a version directory | — |
//! | [`sign_checked`], [`sign_version_dir`] | a version directory | `update-manifest.json.minisig` |
//! | [`load_trusted_keys`], [`verify_version_dir`] | `.pub` files, a version directory | — |
//! | [`sign_file`] | any file | `<file>.minisig` |
//! | [`load_public_keys`], [`verify_file`] | `.pub` files, a file and its `<file>.minisig` | — |
//!
//! - Keys and signatures are in minisign's own formats (written by the `minisign` crate), so the
//!   minisign tool reads them too: `minisign -Vm update-manifest.json -p update.pub` verifies a
//!   signed manifest. The secret key is encrypted with a key derived from the password by scrypt,
//!   as minisign does; since the key id inside is encrypted as well, the `.key` file's untrusted
//!   comment repeats it.
//! - [`generate_key`] never replaces a file, creates the secret key with mode `0600` on Unix, and
//!   reads both files back (open with the password, sign a probe, verify it with the `.pub` file)
//!   before reporting success.
//! - Signing refuses secret keys without a password.
//! - A directory is signed only after its manifest and every listed file check out; the exact
//!   manifest bytes that were checked are signed, with the trusted comment of
//!   [`trusted_comment`]. An older signature is replaced through a temporary file, and the written
//!   signature is verified again, with every file, by the same check the App runs
//!   ([`SignatureCheck::Verify`]); a signature that fails it is removed.
//! - [`sign_file`] signs any file (a release's `SHA256SUMS`, say) with the same key into
//!   `<file>.minisig`, in the same pre-hashed format, with the trusted comment `file=<file name>`;
//!   `minisign -Vm <file> -p update.pub` verifies it. The signature is verified again before it
//!   stays. [`verify_file`] checks `<file>.minisig` against one or two public keys and accepts any
//!   trusted comment.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use kunlun_common::client_update::{
    check_layout, check_version_dir, trusted_comment, verify_signature, CheckedVersion, KeyId, SignatureCheck,
    TrustedKey, TrustedKeys, SIGNATURE_FILE,
};

use crate::files::{write_new, write_replacing};

/// Default file name (without extension) of a generated key pair.
pub const DEFAULT_KEY_NAME: &str = "update";
/// Environment variable naming the secret key `sign-update` uses without `--key`.
pub const SIGNING_KEY_ENV: &str = "KUNLUN_UPDATE_SIGNING_KEY";
/// Repository directory whose `.pub` files the trading App embeds as its trusted keys.
pub const APP_KEYS_DIR: &str = "apps/kunlun-trading-app/update-keys";

/// Secret key layout: signature, KDF and checksum algorithms, scrypt salt, ops and memory limits,
/// then the (encrypted) key id, key pair and checksum.
const SECRET_KEY_BYTES: usize = 2 + 2 + 2 + 32 + 8 + 8 + 8 + 64 + 32;
/// Message signed when a new key pair is read back.
const PROBE: &[u8] = b"kunlun-secret update key probe";
/// Trusted comment of the probe signature (a valid release comment of no real release).
const PROBE_COMMENT: &str = "kunlun-secret version=0.0.0 platform=probe";

/// A key pair written by [`generate_key`].
#[derive(Debug, Clone)]
pub struct GeneratedKey {
    /// Key id, as minisign prints it
    pub key_id: KeyId,
    /// The public key's base64 line
    pub public_key: String,
    /// `<name>.key`
    pub secret_path: PathBuf,
    /// `<name>.pub`
    pub public_path: PathBuf,
}

/// `<out_dir>/<name>.key` and `<out_dir>/<name>.pub`.
pub fn key_paths(out_dir: &Path, name: &str) -> (PathBuf, PathBuf) {
    (out_dir.join(format!("{name}.key")), out_dir.join(format!("{name}.pub")))
}

fn validate_key_name(name: &str) -> Result<()> {
    ensure!(
        (1..=64).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
        "invalid key name {name:?}: use 1-64 of A-Z a-z 0-9 _ - (the file name without extension)"
    );
    Ok(())
}

/// Create a key pair encrypted with `password` as `<name>.key` and `<name>.pub` in `out_dir`
/// (created when missing). Existing files are never replaced.
pub fn generate_key(out_dir: &Path, name: &str, password: &str) -> Result<GeneratedKey> {
    validate_key_name(name)?;
    ensure!(!password.is_empty(), "the password must not be empty");
    let (secret_path, public_path) = key_paths(out_dir, name);
    let existing: Vec<String> = [&secret_path, &public_path]
        .iter()
        .filter(|p| p.symlink_metadata().is_ok())
        .map(|p| p.display().to_string())
        .collect();
    if !existing.is_empty() {
        bail!("refusing to replace {}", existing.join(" and "));
    }
    std::fs::create_dir_all(out_dir).with_context(|| format!("creating {}", out_dir.display()))?;

    let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_encrypted_keypair(Some(password.to_string()))
        .map_err(|e| anyhow!("generating the key pair: {e}"))?;
    let key_id = key_id_of(&pk)?;
    let secret_text = sk
        .to_box(Some(&format!(
            "kunlun update signing key {key_id}, minisign encrypted secret key"
        )))
        .map_err(|e| anyhow!("encoding the secret key: {e}"))?
        .into_string();
    let public_text = public_key_file(&pk, key_id);

    write_new(&secret_path, &secret_text, 0o600)?;
    let written = write_new(&public_path, &public_text, 0o644)
        .and_then(|()| read_back(&secret_path, &public_path, password, key_id));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&secret_path);
        let _ = std::fs::remove_file(&public_path);
        return Err(e.context("the new key pair was removed"));
    }
    Ok(GeneratedKey {
        key_id,
        public_key: pk.to_base64(),
        secret_path,
        public_path,
    })
}

/// Open the written secret key with the password and verify a probe signed with it against the
/// written public key file.
fn read_back(secret_path: &Path, public_path: &Path, password: &str, key_id: KeyId) -> Result<()> {
    let key = SigningKey::unlock(&read_text(secret_path)?, password)?;
    ensure!(key.key_id() == key_id, "the secret key reads back with another key id");
    let trusted = TrustedKeys::from_pub_files([read_text(public_path)?])?;
    let signature = key.sign(PROBE, PROBE_COMMENT)?;
    let info =
        verify_signature(PROBE, &signature, &trusted).context("verifying a probe signature with the new public key")?;
    ensure!(info.key_id == key_id, "the probe verified with another key");
    Ok(())
}

fn key_id_of(pk: &minisign::PublicKey) -> Result<KeyId> {
    let bytes: [u8; 8] = pk
        .keynum()
        .try_into()
        .map_err(|_| anyhow!("unexpected key id length"))?;
    Ok(KeyId::from_bytes(bytes))
}

/// Text of a minisign public key file, with the untrusted comment the minisign tool writes.
fn public_key_file(pk: &minisign::PublicKey, key_id: KeyId) -> String {
    format!("untrusted comment: minisign public key {key_id}\n{}\n", pk.to_base64())
}

fn read_text(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

/// Check that `text` is a password-protected minisign Ed25519 secret key, before asking for its
/// password.
pub fn check_secret_key_text(text: &str) -> Result<()> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    ensure!(
        lines.next().is_some_and(|l| l.starts_with("untrusted comment:")),
        "not a minisign secret key (the first line is not an untrusted comment)"
    );
    let bytes = BASE64
        .decode(lines.next().unwrap_or_default().trim())
        .map_err(|_| anyhow!("not a minisign secret key (the key line is not base64)"))?;
    ensure!(
        bytes.len() == SECRET_KEY_BYTES,
        "not a minisign secret key (a public key or signature file?)"
    );
    ensure!(bytes[..2] == *b"Ed", "not an Ed25519 minisign secret key");
    match &bytes[2..4] {
        b"Sc" => {}
        [0, 0] => {
            bail!("the secret key is not protected by a password; create a protected one with `update-key generate`")
        }
        _ => bail!("the secret key is encrypted with an unsupported method"),
    }
    ensure!(bytes[4..6] == *b"B2", "the secret key has an unsupported checksum");
    Ok(())
}

/// An opened secret key.
pub struct SigningKey {
    secret: minisign::SecretKey,
    public: minisign::PublicKey,
    key_id: KeyId,
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningKey")
            .field("key_id", &self.key_id)
            .finish_non_exhaustive()
    }
}

impl SigningKey {
    /// Open the secret key file text `text` with `password`.
    pub fn unlock(text: &str, password: &str) -> Result<Self> {
        check_secret_key_text(text)?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let boxed = minisign::SecretKeyBox::from_string(text).map_err(|e| anyhow!("reading the secret key: {e}"))?;
        let secret = minisign::SecretKey::from_box(boxed, Some(password.to_string())).map_err(|e| match e.kind() {
            minisign::ErrorKind::Verify => anyhow!("wrong password for the secret key"),
            _ => anyhow!("opening the secret key: {e}"),
        })?;
        let public =
            minisign::PublicKey::from_secret_key(&secret).map_err(|e| anyhow!("deriving the public key: {e}"))?;
        let key_id = key_id_of(&public)?;
        Ok(Self { secret, public, key_id })
    }

    /// Key id.
    pub fn key_id(&self) -> KeyId {
        self.key_id
    }

    /// The matching public key as the only trusted key.
    pub fn trusted_keys(&self) -> Result<TrustedKeys> {
        let key = TrustedKey::from_base64(&self.public.to_base64())?;
        Ok(TrustedKeys::new(vec![key])?)
    }

    /// minisign signature text of `data` with `trusted_comment`.
    pub fn sign(&self, data: &[u8], trusted_comment: &str) -> Result<String> {
        let untrusted = format!("signature from kunlun update signing key {}", self.key_id);
        minisign::sign(
            Some(&self.public),
            &self.secret,
            Cursor::new(data),
            Some(trusted_comment),
            Some(&untrusted),
        )
        .map(minisign::SignatureBox::into_string)
        .map_err(|e| anyhow!("signing: {e}"))
    }
}

/// Check a version directory before signing: manifest and every listed file, signature ignored.
pub fn check_unsigned(dir: &Path) -> Result<CheckedVersion> {
    Ok(check_version_dir(dir, SignatureCheck::Skip)?)
}

/// Sign the manifest bytes of `checked` (from [`check_unsigned`] on `dir`), write the signature,
/// and verify the directory again with `key`'s public key.
pub fn sign_checked(key: &SigningKey, dir: &Path, checked: &CheckedVersion) -> Result<CheckedVersion> {
    let signature = key.sign(&checked.manifest_bytes, &trusted_comment(&checked.manifest))?;
    let path = dir.join(SIGNATURE_FILE);
    write_replacing(&path, &signature, 0o644)?;
    let verified = key
        .trusted_keys()
        .and_then(|keys| Ok(check_version_dir(dir, SignatureCheck::Verify(&keys))?))
        .and_then(|verified| {
            ensure!(
                verified.manifest_bytes == checked.manifest_bytes,
                "update-manifest.json changed while it was being signed"
            );
            Ok(verified)
        });
    if verified.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    verified.context("the new signature does not verify and was removed")
}

/// [`check_unsigned`], then [`sign_checked`].
pub fn sign_version_dir(key: &SigningKey, dir: &Path) -> Result<CheckedVersion> {
    let checked = check_unsigned(dir)?;
    sign_checked(key, dir, &checked)
}

/// Trust the public key files `paths` (one or two).
pub fn load_trusted_keys(paths: &[PathBuf]) -> Result<TrustedKeys> {
    let keys = paths
        .iter()
        .map(|p| TrustedKey::from_pub_file(&read_text(p)?).with_context(|| p.display().to_string()))
        .collect::<Result<Vec<_>>>()?;
    Ok(TrustedKeys::new(keys)?)
}

/// Verify a signed version directory the way the App does: signature with one of `keys`, trusted
/// comment, manifest, every file.
pub fn verify_version_dir(keys: &TrustedKeys, dir: &Path) -> Result<CheckedVersion> {
    Ok(check_version_dir(dir, SignatureCheck::Verify(keys))?)
}

/// Extension of the signature file written next to a signed file.
pub const FILE_SIGNATURE_EXT: &str = "minisig";

/// `<file>.minisig`, next to `file`.
pub fn file_signature_path(file: &Path) -> PathBuf {
    let mut name = file.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".{FILE_SIGNATURE_EXT}"));
    file.with_file_name(name)
}

fn file_name_of(file: &Path) -> Result<String> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .with_context(|| format!("{} has no file name", file.display()))?;
    ensure!(
        !name.chars().any(char::is_control),
        "the file name of {} holds control characters",
        file.display()
    );
    Ok(name)
}

/// Sign `file` with `key` into `<file>.minisig` (an older one is replaced through a temporary
/// file), verify the written signature, and return its path. A signature that does not verify
/// is removed.
pub fn sign_file(key: &SigningKey, file: &Path) -> Result<PathBuf> {
    let name = file_name_of(file)?;
    ensure!(file.is_file(), "{} is not a file", file.display());
    let data = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let signature = key.sign(&data, &format!("file={name}"))?;
    let path = file_signature_path(file);
    write_replacing(&path, &signature, 0o644)?;
    let verified = verify_file(std::slice::from_ref(&key.public), file);
    if let Err(e) = verified {
        let _ = std::fs::remove_file(&path);
        return Err(e.context("the new signature does not verify and was removed"));
    }
    Ok(path)
}

/// The signature of a file that [`verify_file`] accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVerified {
    /// Key id of the key that signed
    pub key_id: KeyId,
    /// The signed trusted comment
    pub trusted_comment: String,
}

/// Read the public key files `paths` (one or two) for [`verify_file`].
pub fn load_public_keys(paths: &[PathBuf]) -> Result<Vec<minisign::PublicKey>> {
    ensure!(!paths.is_empty(), "no public key given");
    ensure!(
        paths.len() <= 2,
        "{} public keys given; at most two are used",
        paths.len()
    );
    paths
        .iter()
        .map(|p| {
            let text = read_text(p)?;
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            let boxed = minisign::PublicKeyBox::from_string(text).map_err(|e| anyhow!("{e}"))?;
            minisign::PublicKey::from_box(boxed)
                .map_err(|e| anyhow!("not a minisign public key: {e}"))
                .with_context(|| p.display().to_string())
        })
        .collect()
}

/// Verify `<file>.minisig` against `file` with the one of `keys` the signature names. Only
/// pre-hashed signatures are accepted; the trusted comment is authenticated and returned, not
/// interpreted.
pub fn verify_file(keys: &[minisign::PublicKey], file: &Path) -> Result<FileVerified> {
    let sig_path = file_signature_path(file);
    let text = read_text(&sig_path)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let signature = minisign::SignatureBox::from_string(text)
        .map_err(|e| anyhow!("{} is not a minisign signature: {e}", sig_path.display()))?;
    let id_bytes: [u8; 8] = signature
        .keynum()
        .try_into()
        .map_err(|_| anyhow!("{} has an unexpected key id length", sig_path.display()))?;
    let key_id = KeyId::from_bytes(id_bytes);
    let key = keys
        .iter()
        .find(|k| k.keynum() == signature.keynum())
        .ok_or_else(|| anyhow!("signed with key {key_id}, which is not one of the given public keys"))?;
    ensure!(file.is_file(), "{} is not a file", file.display());
    let reader = std::fs::File::open(file).with_context(|| format!("reading {}", file.display()))?;
    minisign::verify(key, &signature, reader, true, false, false)
        .map_err(|_| anyhow!("the signature does not match the file (key {key_id})"))?;
    let trusted_comment = signature
        .trusted_comment()
        .map_err(|e| anyhow!("reading the trusted comment: {e}"))?;
    Ok(FileVerified {
        key_id,
        trusted_comment,
    })
}

/// A warning when `dir` is not laid out as `<platform>/<version>` of its manifest (kunlun-system
/// serves a version directory only under that name).
pub fn layout_warning(dir: &Path, checked: &CheckedVersion) -> Option<String> {
    let absolute = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    check_layout(&absolute, &checked.manifest).err().map(|e| e.to_string())
}

/// One-line description of a checked version.
pub fn summary(checked: &CheckedVersion) -> String {
    let m = &checked.manifest;
    format!(
        "{} {} {} ({}), {} files, {} bytes",
        m.app,
        m.version,
        m.platform,
        m.targets.join(", "),
        m.files.len(),
        m.total_size()
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use kunlun_common::client_update::{
        sha256_file, AppVersion, CheckError, ManifestFile, SignatureError, UpdateManifest, MANIFEST_FILE,
        MANIFEST_FORMAT,
    };

    use super::*;

    /// A small version directory `windows/0.0.2` under `root`, as pack-client lays it out.
    fn release(root: &Path) -> PathBuf {
        let dir = root.join("windows").join("0.0.2");
        let files: &[(&str, &[u8], bool)] = &[
            ("kunlun-trading-app.exe", b"MZ trading app", true),
            ("kunlun-cli.exe", b"MZ cli", true),
            (".env.example", b"KUNLUN_GUI_LANG=\n", false),
            ("docs/error-codes.md", b"# codes\n", false),
        ];
        let mut listed = Vec::new();
        for (path, content, exec) in files {
            let target = dir.join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(&target, content).unwrap();
            let (size, sha256) = sha256_file(&target).unwrap();
            listed.push(ManifestFile {
                path: path.to_string(),
                size,
                sha256,
                exec: *exec,
            });
        }
        listed.sort_by(|a, b| a.path.cmp(&b.path));
        let manifest = UpdateManifest {
            format: MANIFEST_FORMAT,
            app: "kunlun-trading-app".into(),
            version: AppVersion::new(0, 0, 2),
            platform: "windows".into(),
            targets: vec!["x86_64-pc-windows-msvc".into()],
            published_at: "2026-11-20T08:00:00Z".into(),
            commit: "1a2b3c4".into(),
            entry: "kunlun-trading-app.exe".into(),
            env_template: ".env.example".into(),
            notes: None,
            files: listed,
            build: None,
        };
        fs::write(dir.join(MANIFEST_FILE), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        dir
    }

    fn signature_error(result: Result<CheckedVersion>) -> SignatureError {
        match result.unwrap_err().downcast::<CheckError>() {
            Ok(CheckError::Signature(e)) => e,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn generate_sign_verify_and_every_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let keys_dir = tmp.path().join("keys");
        let generated = generate_key(&keys_dir, DEFAULT_KEY_NAME, "correct horse").unwrap();
        assert_eq!(generated.secret_path, keys_dir.join("update.key"));
        assert_eq!(generated.public_path, keys_dir.join("update.pub"));
        let pub_text = fs::read_to_string(&generated.public_path).unwrap();
        assert_eq!(
            pub_text,
            format!(
                "untrusted comment: minisign public key {}\n{}\n",
                generated.key_id, generated.public_key
            )
        );
        let secret_text = fs::read_to_string(&generated.secret_path).unwrap();
        assert!(
            secret_text.starts_with(&format!(
                "untrusted comment: kunlun update signing key {}",
                generated.key_id
            )),
            "{secret_text}"
        );
        check_secret_key_text(&secret_text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&generated.secret_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // Wrong password.
        let err = SigningKey::unlock(&secret_text, "wrong horse").unwrap_err().to_string();
        assert!(err.contains("wrong password"), "{err}");
        let key = SigningKey::unlock(&secret_text, "correct horse").unwrap();
        assert_eq!(key.key_id(), generated.key_id);

        // Sign and verify with the public key file, as the App would.
        let dir = release(tmp.path());
        assert!(layout_warning(&dir, &check_unsigned(&dir).unwrap()).is_none());
        let signed = sign_version_dir(&key, &dir).unwrap();
        assert_eq!(signed.key_id, Some(generated.key_id));
        let sig_text = fs::read_to_string(dir.join(SIGNATURE_FILE)).unwrap();
        assert_eq!(
            sig_text.lines().nth(2),
            Some("trusted comment: kunlun-trading-app version=0.0.2 platform=windows")
        );
        let trusted = load_trusted_keys(std::slice::from_ref(&generated.public_path)).unwrap();
        let verified = verify_version_dir(&trusted, &dir).unwrap();
        assert_eq!(verified.key_id, Some(generated.key_id));
        assert_eq!(
            summary(&verified),
            "kunlun-trading-app 0.0.2 windows (x86_64-pc-windows-msvc), 4 files, 45 bytes"
        );

        // Re-signing replaces the signature (minisign signatures are randomized).
        sign_version_dir(&key, &dir).unwrap();
        assert_ne!(fs::read_to_string(dir.join(SIGNATURE_FILE)).unwrap(), sig_text);
        verify_version_dir(&trusted, &dir).unwrap();

        // A tampered file.
        let exe = dir.join("kunlun-cli.exe");
        fs::write(&exe, b"MZ evil").unwrap();
        let err = verify_version_dir(&trusted, &dir).unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CheckError>(), Some(CheckError::SizeMismatch { .. })),
            "{err:#}"
        );
        fs::write(&exe, b"MZ cl1").unwrap();
        let err = verify_version_dir(&trusted, &dir).unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CheckError>(), Some(CheckError::HashMismatch(p)) if p == "kunlun-cli.exe"),
            "{err:#}"
        );
        fs::write(&exe, b"MZ cli").unwrap();
        verify_version_dir(&trusted, &dir).unwrap();

        // A tampered manifest (one more byte of whitespace is enough).
        let manifest_path = dir.join(MANIFEST_FILE);
        let original = fs::read(&manifest_path).unwrap();
        let mut changed = original.clone();
        changed.push(b'\n');
        fs::write(&manifest_path, &changed).unwrap();
        assert_eq!(
            signature_error(verify_version_dir(&trusted, &dir)),
            SignatureError::Mismatch(generated.key_id)
        );
        fs::write(&manifest_path, &original).unwrap();

        // Another key, trusted instead of or next to the signing key.
        let other_dir = tmp.path().join("other");
        let other = generate_key(&other_dir, "backup", "other password").unwrap();
        let only_other = load_trusted_keys(std::slice::from_ref(&other.public_path)).unwrap();
        assert_eq!(
            signature_error(verify_version_dir(&only_other, &dir)),
            SignatureError::UnknownKey(generated.key_id)
        );
        let both = load_trusted_keys(&[other.public_path.clone(), generated.public_path.clone()]).unwrap();
        assert_eq!(verify_version_dir(&both, &dir).unwrap().key_id, Some(generated.key_id));

        // A valid signature whose trusted comment names another release.
        let older = key
            .sign(&original, "kunlun-trading-app version=0.0.1 platform=windows")
            .unwrap();
        fs::write(dir.join(SIGNATURE_FILE), older).unwrap();
        assert!(matches!(
            signature_error(verify_version_dir(&trusted, &dir)),
            SignatureError::CommentMismatch { .. }
        ));
        let mac = key
            .sign(&original, "kunlun-trading-app version=0.0.2 platform=macos")
            .unwrap();
        fs::write(dir.join(SIGNATURE_FILE), mac).unwrap();
        assert!(matches!(
            signature_error(verify_version_dir(&trusted, &dir)),
            SignatureError::CommentMismatch { .. }
        ));
    }

    #[test]
    fn generate_refuses_unsafe_inputs() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(generate_key(tmp.path(), "update", "")
            .unwrap_err()
            .to_string()
            .contains("must not be empty"));
        assert!(generate_key(tmp.path(), "../update", "pw")
            .unwrap_err()
            .to_string()
            .contains("invalid key name"));
        assert!(generate_key(tmp.path(), "update.key", "pw")
            .unwrap_err()
            .to_string()
            .contains("invalid key name"));
        assert!(generate_key(tmp.path(), "", "pw").is_err());

        fs::write(tmp.path().join("update.pub"), "keep me").unwrap();
        let err = generate_key(tmp.path(), "update", "pw").unwrap_err().to_string();
        assert!(
            err.contains("refusing to replace") && err.contains("update.pub"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(tmp.path().join("update.pub")).unwrap(), "keep me");
        assert!(
            !tmp.path().join("update.key").exists(),
            "nothing is written when one output exists"
        );
    }

    #[test]
    fn secret_key_text_checks() {
        let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let unencrypted = sk.to_box(None).unwrap().into_string();
        let err = check_secret_key_text(&unencrypted).unwrap_err().to_string();
        assert!(err.contains("not protected by a password"), "{err}");
        assert!(SigningKey::unlock(&unencrypted, "").is_err());

        let public = public_key_file(&pk, key_id_of(&pk).unwrap());
        let err = check_secret_key_text(&public).unwrap_err().to_string();
        assert!(err.contains("a public key or signature file"), "{err}");
        assert!(check_secret_key_text("").is_err());
        assert!(check_secret_key_text("untrusted comment: x\n%%%\n")
            .unwrap_err()
            .to_string()
            .contains("not base64"));
    }

    #[test]
    fn broken_directories_are_not_signed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = release(tmp.path());
        fs::remove_file(dir.join("docs/error-codes.md")).unwrap();
        let err = check_unsigned(&dir).unwrap_err().to_string();
        assert!(err.contains("docs/error-codes.md is missing"), "{err}");
        assert!(!dir.join(SIGNATURE_FILE).exists());

        // Directory names that do not match the manifest only warn.
        let tmp2 = tempfile::tempdir().unwrap();
        let good = release(tmp2.path());
        let renamed = tmp2.path().join("windows").join(".incoming-0.0.2");
        fs::rename(&good, &renamed).unwrap();
        let checked = check_unsigned(&renamed).unwrap();
        let warning = layout_warning(&renamed, &checked).unwrap();
        assert!(
            warning.contains("windows/.incoming-0.0.2") && warning.contains("windows/0.0.2"),
            "{warning}"
        );
    }

    #[test]
    fn sign_file_round_trip_and_every_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let generated = generate_key(&tmp.path().join("keys"), DEFAULT_KEY_NAME, "pw").unwrap();
        let key = SigningKey::unlock(&fs::read_to_string(&generated.secret_path).unwrap(), "pw").unwrap();
        let keys = load_public_keys(std::slice::from_ref(&generated.public_path)).unwrap();

        let file = tmp.path().join("SHA256SUMS");
        let content = b"0123abcd  kunlun-trading-app-0.1.0.zip
";
        fs::write(&file, content).unwrap();
        let sig_path = sign_file(&key, &file).unwrap();
        assert_eq!(sig_path, tmp.path().join("SHA256SUMS.minisig"));
        assert_eq!(file_signature_path(&file), sig_path);
        let sig_text = fs::read_to_string(&sig_path).unwrap();
        assert_eq!(sig_text.lines().nth(2), Some("trusted comment: file=SHA256SUMS"));
        assert!(!sig_text.contains(&tmp.path().display().to_string()));

        let verified = verify_file(&keys, &file).unwrap();
        assert_eq!(verified.key_id, generated.key_id);
        assert_eq!(verified.trusted_comment, "file=SHA256SUMS");

        // Read back by an implementation that shares no code with the signer: a pre-hashed
        // signature (legacy ones are refused by `verify(.., false)`) that verifies against the public key.
        let public = minisign_verify::PublicKey::from_base64(&generated.public_key).unwrap();
        let decoded = minisign_verify::Signature::decode(&sig_text).unwrap();
        public.verify(content, &decoded, false).unwrap();
        assert_eq!(decoded.trusted_comment(), "file=SHA256SUMS");
        assert!(public.verify(b"other", &decoded, false).is_err());

        // Re-signing replaces the signature file.
        sign_file(&key, &file).unwrap();
        assert_ne!(fs::read_to_string(&sig_path).unwrap(), sig_text);
        verify_file(&keys, &file).unwrap();

        // A tampered file.
        fs::write(
            &file,
            b"0123abcd  evil.zip
",
        )
        .unwrap();
        let err = verify_file(&keys, &file).unwrap_err().to_string();
        assert!(err.contains("does not match"), "{err}");
        fs::write(&file, content).unwrap();
        verify_file(&keys, &file).unwrap();

        // A tampered trusted comment.
        let original = fs::read_to_string(&sig_path).unwrap();
        fs::write(&sig_path, original.replace("file=SHA256SUMS", "file=OTHER")).unwrap();
        assert!(verify_file(&keys, &file).is_err());
        fs::write(&sig_path, &original).unwrap();

        // Another key: not among the given keys, and a key that is given but did not sign.
        let other = generate_key(&tmp.path().join("other"), "backup", "pw2").unwrap();
        let only_other = load_public_keys(std::slice::from_ref(&other.public_path)).unwrap();
        let err = verify_file(&only_other, &file).unwrap_err().to_string();
        assert!(err.contains("not one of the given public keys"), "{err}");
        let both = load_public_keys(&[other.public_path.clone(), generated.public_path.clone()]).unwrap();
        assert_eq!(verify_file(&both, &file).unwrap().key_id, generated.key_id);

        // A missing signature, a file that is no signature, a missing file.
        let bare = tmp.path().join("bare.txt");
        fs::write(&bare, "x").unwrap();
        assert!(verify_file(&keys, &bare)
            .unwrap_err()
            .to_string()
            .contains("bare.txt.minisig"));
        fs::write(file_signature_path(&bare), "not a signature").unwrap();
        assert!(verify_file(&keys, &bare)
            .unwrap_err()
            .to_string()
            .contains("not a minisign signature"));
        assert!(sign_file(&key, &tmp.path().join("missing")).is_err());
        assert!(!tmp.path().join("missing.minisig").exists());
        assert!(sign_file(&key, tmp.path())
            .unwrap_err()
            .to_string()
            .contains("not a file"));

        // Public key files: none, too many, not a key.
        assert!(load_public_keys(&[]).is_err());
        let three = vec![generated.public_path.clone(); 3];
        assert!(load_public_keys(&three)
            .unwrap_err()
            .to_string()
            .contains("at most two"));
        assert!(load_public_keys(&[bare]).is_err());
    }
}
