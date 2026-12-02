//! Checking a release: the manifest against its signature ([`verify_manifest`], pure), and a
//! version directory on disk against its manifest ([`check_version_dir`]).
//!
//! [`check_version_dir`] reads `update-manifest.json` (at most [`MAX_MANIFEST_BYTES`]), handles
//! the signature as the [`SignatureCheck`] asks, validates the manifest, and then checks every
//! listed file:
//!
//! - every segment of its path exists, intermediate segments are directories, the last one is a
//!   regular file, and none is a symbolic link or junction (so nothing listed can lead out of the
//!   directory);
//! - its size equals `size`, and its SHA-256, streamed in 64 KiB blocks, equals `sha256`.
//!
//! Files in the directory that the manifest does not list (the manifest and its signature, a
//! `YANKED` marker, anything else) are not looked at.
//!
//! | Caller | [`SignatureCheck`] |
//! |---|---|
//! | The App (the staging directory before applying), kunlun-secret `verify-update` and after signing | [`SignatureCheck::Verify`] with the trusted public keys |
//! | kunlun-system with `require_signature` (it holds no public key) | [`SignatureCheck::RequirePresent`] |
//! | kunlun-system without `require_signature`; kunlun-secret before signing | [`SignatureCheck::Skip`] |

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::manifest::{ManifestError, ManifestFile, UpdateManifest, MANIFEST_FILE, MAX_MANIFEST_BYTES, SIGNATURE_FILE};
use super::signature::{
    parse_signature, verify_signature, KeyId, SignatureError, SignatureInfo, TrustedComment, TrustedKeys,
    MAX_SIGNATURE_BYTES,
};

/// Block size of [`sha256_file`].
const HASH_BLOCK: usize = 64 * 1024;

/// What [`check_version_dir`] requires of `update-manifest.json.minisig`.
#[derive(Debug, Clone, Copy)]
pub enum SignatureCheck<'a> {
    /// Present, and verifying with one of these keys; its trusted comment names the manifest's
    /// app, version and platform.
    Verify(&'a TrustedKeys),
    /// Present and well-formed, with a trusted comment naming the manifest's app, version and
    /// platform; not verified (no public key at hand).
    RequirePresent,
    /// Not read.
    Skip,
}

/// A version directory whose manifest and files check out.
#[derive(Debug, Clone)]
pub struct CheckedVersion {
    /// The validated manifest
    pub manifest: UpdateManifest,
    /// Raw bytes of `update-manifest.json`, exactly as signed and as served
    pub manifest_bytes: Vec<u8>,
    /// Text of `update-manifest.json.minisig`; `None` with [`SignatureCheck::Skip`]
    pub signature: Option<String>,
    /// The trusted key that verified the signature; only with [`SignatureCheck::Verify`]
    pub key_id: Option<KeyId>,
}

/// A manifest whose signature verified with a trusted key.
#[derive(Debug, Clone)]
pub struct VerifiedManifest {
    /// The validated manifest
    pub manifest: UpdateManifest,
    /// The trusted key that verified it
    pub key_id: KeyId,
}

/// Why a manifest or version directory was refused.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// Reading failed for another reason than a missing file.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path being read
        path: PathBuf,
        /// The error
        #[source]
        source: io::Error,
    },
    /// No `update-manifest.json`.
    #[error("{MANIFEST_FILE} is missing")]
    MissingManifest,
    /// No `update-manifest.json.minisig` although one is required.
    #[error("{SIGNATURE_FILE} is missing (the version is not signed)")]
    MissingSignature,
    /// The manifest or signature file exceeds its size limit.
    #[error("{file} is larger than {limit} bytes")]
    FileTooLarge {
        /// File name
        file: &'static str,
        /// The limit
        limit: u64,
    },
    /// The signature file is not UTF-8.
    #[error("{SIGNATURE_FILE} is not UTF-8 text")]
    SignatureNotText,
    /// The manifest is invalid.
    #[error("{MANIFEST_FILE}: {0}")]
    Manifest(#[from] ManifestError),
    /// The signature is malformed, untrusted, does not verify, or names another release.
    #[error("{SIGNATURE_FILE}: {0}")]
    Signature(#[from] SignatureError),
    /// A listed file does not exist (or a directory on its path is a file).
    #[error("{0} is missing")]
    MissingFile(String),
    /// A listed path is a directory or another non-regular file.
    #[error("{0} is not a regular file")]
    NotAFile(String),
    /// A listed path, or a directory on it, is a symbolic link or junction.
    #[error("{0} is or passes through a symbolic link")]
    Link(String),
    /// A listed file has another size.
    #[error("{path} has {actual} bytes, the manifest says {expected}")]
    SizeMismatch {
        /// The path
        path: String,
        /// Size in the manifest
        expected: u64,
        /// Size on disk
        actual: u64,
    },
    /// A listed file has another SHA-256.
    #[error("{0} does not match its SHA-256 in the manifest")]
    HashMismatch(String),
    /// The directory is not `<platform>/<version>` of its manifest.
    #[error("the directory is {found}, the manifest is for {expected}")]
    Layout {
        /// `<platform>/<version>` of the manifest
        expected: String,
        /// The last two components of the directory
        found: String,
    },
}

/// Verify `signature_text` against the raw manifest bytes with `keys`, then parse and validate the
/// manifest and require the signed trusted comment to name its app, version and platform.
pub fn verify_manifest(
    manifest_bytes: &[u8],
    signature_text: &str,
    keys: &TrustedKeys,
) -> Result<VerifiedManifest, CheckError> {
    let info = verify_signature(manifest_bytes, signature_text, keys)?;
    let manifest = UpdateManifest::parse(manifest_bytes)?;
    require_matching_comment(&info, &manifest)?;
    Ok(VerifiedManifest {
        manifest,
        key_id: info.key_id,
    })
}

/// Read the form of `signature_text` without verifying it and require its trusted comment to name
/// `manifest`'s app, version and platform (catches a signature copied from another release).
pub fn check_signature_form(manifest: &UpdateManifest, signature_text: &str) -> Result<SignatureInfo, CheckError> {
    let info = parse_signature(signature_text)?;
    require_matching_comment(&info, manifest)?;
    Ok(info)
}

fn require_matching_comment(info: &SignatureInfo, manifest: &UpdateManifest) -> Result<(), SignatureError> {
    if info.comment.matches(manifest) {
        Ok(())
    } else {
        Err(SignatureError::CommentMismatch {
            signed: info.comment.to_string(),
            expected: TrustedComment::for_manifest(manifest).to_string(),
        })
    }
}

/// Check the version directory `dir`; see the module documentation.
pub fn check_version_dir(dir: &Path, signature: SignatureCheck<'_>) -> Result<CheckedVersion, CheckError> {
    let manifest_bytes = read_limited(&dir.join(MANIFEST_FILE), MAX_MANIFEST_BYTES, MANIFEST_FILE)?
        .ok_or(CheckError::MissingManifest)?;
    let (manifest, signature_text, key_id) = match signature {
        SignatureCheck::Skip => (UpdateManifest::parse(&manifest_bytes)?, None, None),
        SignatureCheck::RequirePresent => {
            let text = read_signature(dir)?;
            let manifest = UpdateManifest::parse(&manifest_bytes)?;
            check_signature_form(&manifest, &text)?;
            (manifest, Some(text), None)
        }
        SignatureCheck::Verify(keys) => {
            let text = read_signature(dir)?;
            let verified = verify_manifest(&manifest_bytes, &text, keys)?;
            (verified.manifest, Some(text), Some(verified.key_id))
        }
    };
    check_files(dir, &manifest)?;
    Ok(CheckedVersion {
        manifest,
        manifest_bytes,
        signature: signature_text,
        key_id,
    })
}

fn read_signature(dir: &Path) -> Result<String, CheckError> {
    let bytes = read_limited(&dir.join(SIGNATURE_FILE), MAX_SIGNATURE_BYTES, SIGNATURE_FILE)?
        .ok_or(CheckError::MissingSignature)?;
    String::from_utf8(bytes).map_err(|_| CheckError::SignatureNotText)
}

/// Contents of `path`, `None` when it does not exist; more than `limit` bytes is an error.
fn read_limited(path: &Path, limit: u64, name: &'static str) -> Result<Option<Vec<u8>>, CheckError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(CheckError::Io {
                path: path.to_path_buf(),
                source,
            })
        }
    };
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| CheckError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() as u64 > limit {
        return Err(CheckError::FileTooLarge { file: name, limit });
    }
    Ok(Some(bytes))
}

/// Check every file of `manifest` in `dir`, in manifest order; stops at the first problem.
pub fn check_files(dir: &Path, manifest: &UpdateManifest) -> Result<(), CheckError> {
    manifest.files.iter().try_for_each(|file| check_file(dir, file))
}

/// Check one listed file in `dir`: path, file type, size and SHA-256.
pub fn check_file(dir: &Path, file: &ManifestFile) -> Result<(), CheckError> {
    let mut path = dir.to_path_buf();
    let mut segments = file.path.split('/').peekable();
    while let Some(segment) = segments.next() {
        path.push(segment);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                return Err(CheckError::MissingFile(file.path.clone()));
            }
            Err(source) => return Err(CheckError::Io { path, source }),
        };
        if meta.file_type().is_symlink() {
            return Err(CheckError::Link(file.path.clone()));
        }
        if segments.peek().is_some() {
            if !meta.is_dir() {
                return Err(CheckError::MissingFile(file.path.clone()));
            }
        } else {
            if !meta.is_file() {
                return Err(CheckError::NotAFile(file.path.clone()));
            }
            if meta.len() != file.size {
                return Err(CheckError::SizeMismatch {
                    path: file.path.clone(),
                    expected: file.size,
                    actual: meta.len(),
                });
            }
        }
    }
    let (size, sha256) = sha256_file(&path).map_err(|source| CheckError::Io {
        path: path.clone(),
        source,
    })?;
    if size != file.size {
        return Err(CheckError::SizeMismatch {
            path: file.path.clone(),
            expected: file.size,
            actual: size,
        });
    }
    if sha256 != file.sha256 {
        return Err(CheckError::HashMismatch(file.path.clone()));
    }
    Ok(())
}

/// Byte count and SHA-256 (64 lowercase hex characters) of the file at `path`, streamed.
pub fn sha256_file(path: &Path) -> io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BLOCK];
    let mut total: u64 = 0;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                total += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// Require `dir` to be laid out as `.../<platform>/<version>` of `manifest` (compares names only,
/// no file access; pass an absolute path).
pub fn check_layout(dir: &Path, manifest: &UpdateManifest) -> Result<(), CheckError> {
    let name = |p: Option<&Path>| p.and_then(Path::file_name).and_then(OsStr::to_str).map(str::to_string);
    let version = name(Some(dir));
    let platform = name(dir.parent());
    if version.as_deref() == Some(manifest.version.to_string().as_str())
        && platform.as_deref() == Some(manifest.platform.as_str())
    {
        return Ok(());
    }
    Err(CheckError::Layout {
        expected: format!("{}/{}", manifest.platform, manifest.version),
        found: format!(
            "{}/{}",
            platform.as_deref().unwrap_or("?"),
            version.as_deref().unwrap_or("?")
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::super::manifest::tests::sample;
    use super::super::manifest::{ManifestFile, MANIFEST_FORMAT};
    use super::super::signature::tests::TestKey;
    use super::super::signature::trusted_comment;
    use super::super::version::AppVersion;
    use super::*;

    /// Write `files` into `dir` and return a valid manifest listing them (entry `app.exe`).
    fn write_release(dir: &Path, files: &[(&str, &[u8])]) -> UpdateManifest {
        let mut manifest = sample();
        manifest.entry = "app.exe".to_string();
        manifest.files = files
            .iter()
            .map(|(path, content)| {
                let target = dir.join(path);
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::write(&target, content).unwrap();
                ManifestFile {
                    path: path.to_string(),
                    size: content.len() as u64,
                    sha256: hex::encode(Sha256::digest(content)),
                    exec: *path == "app.exe",
                }
            })
            .collect();
        manifest.files.sort_by(|a, b| a.path.cmp(&b.path));
        fs::write(dir.join(MANIFEST_FILE), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        manifest
    }

    fn release(dir: &Path) -> UpdateManifest {
        write_release(
            dir,
            &[
                ("app.exe", b"MZ executable bytes"),
                (".env.example", b"KUNLUN_GUI_LANG=\n"),
                ("docs/protocols/client-v1.md", b"# protocol\n"),
                ("empty.txt", b""),
            ],
        )
    }

    fn sign(dir: &Path, key: &TestKey) {
        let bytes = fs::read(dir.join(MANIFEST_FILE)).unwrap();
        let manifest = UpdateManifest::parse(&bytes).unwrap();
        fs::write(dir.join(SIGNATURE_FILE), key.sign(&bytes, &trusted_comment(&manifest))).unwrap();
    }

    fn keys(key: &TestKey) -> TrustedKeys {
        TrustedKeys::new(vec![key.trusted()]).unwrap()
    }

    #[test]
    fn unsigned_directory_checks_out_without_a_signature() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = release(dir.path());
        let checked = check_version_dir(dir.path(), SignatureCheck::Skip).unwrap();
        assert_eq!(checked.manifest, manifest);
        assert_eq!(
            checked.manifest_bytes,
            fs::read(dir.path().join(MANIFEST_FILE)).unwrap()
        );
        assert!(checked.signature.is_none() && checked.key_id.is_none());

        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::RequirePresent),
            Err(CheckError::MissingSignature)
        ));
        let key = TestKey::new();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::Verify(&keys(&key))),
            Err(CheckError::MissingSignature)
        ));
    }

    #[test]
    fn signed_directory_verifies() {
        let dir = tempfile::tempdir().unwrap();
        release(dir.path());
        let key = TestKey::new();
        sign(dir.path(), &key);
        let checked = check_version_dir(dir.path(), SignatureCheck::Verify(&keys(&key))).unwrap();
        assert_eq!(checked.key_id, Some(key.id()));
        assert_eq!(
            checked.signature.as_deref(),
            Some(fs::read_to_string(dir.path().join(SIGNATURE_FILE)).unwrap().as_str())
        );
        let present = check_version_dir(dir.path(), SignatureCheck::RequirePresent).unwrap();
        assert!(present.key_id.is_none() && present.signature.is_some());

        // Another key is not trusted.
        let other = TestKey::new();
        let err = check_version_dir(dir.path(), SignatureCheck::Verify(&keys(&other))).unwrap_err();
        assert!(
            matches!(err, CheckError::Signature(SignatureError::UnknownKey(id)) if id == key.id()),
            "{err}"
        );
    }

    #[test]
    fn tampered_manifest_or_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = release(dir.path());
        let key = TestKey::new();
        sign(dir.path(), &key);
        let trusted = keys(&key);

        // A file changed after packing (same size).
        fs::write(dir.path().join("docs/protocols/client-v1.md"), b"# PROTOCOL\n").unwrap();
        let err = check_version_dir(dir.path(), SignatureCheck::Verify(&trusted)).unwrap_err();
        assert!(
            matches!(&err, CheckError::HashMismatch(p) if p == "docs/protocols/client-v1.md"),
            "{err}"
        );
        fs::write(dir.path().join("docs/protocols/client-v1.md"), b"# protocol\n").unwrap();

        // The manifest re-written with the changed hash no longer matches its signature.
        fs::write(dir.path().join("app.exe"), b"MZ evil").unwrap();
        let app = manifest.files.iter_mut().find(|f| f.path == "app.exe").unwrap();
        app.size = 7;
        app.sha256 = hex::encode(Sha256::digest(b"MZ evil"));
        fs::write(
            dir.path().join(MANIFEST_FILE),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        let err = check_version_dir(dir.path(), SignatureCheck::Verify(&trusted)).unwrap_err();
        assert!(
            matches!(err, CheckError::Signature(SignatureError::Mismatch(_))),
            "{err}"
        );
        // Without signature verification the directory itself is consistent again.
        check_version_dir(dir.path(), SignatureCheck::Skip).unwrap();
        // The unverified signature form still names the right release, so only Verify catches it.
        check_version_dir(dir.path(), SignatureCheck::RequirePresent).unwrap();
    }

    #[test]
    fn signature_of_another_release_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = release(dir.path());
        let key = TestKey::new();
        let bytes = fs::read(dir.path().join(MANIFEST_FILE)).unwrap();
        // A correctly signed manifest whose trusted comment names an older version.
        let mut older = manifest.clone();
        older.version = AppVersion::new(0, 0, 1);
        fs::write(
            dir.path().join(SIGNATURE_FILE),
            key.sign(&bytes, &trusted_comment(&older)),
        )
        .unwrap();
        for check in [SignatureCheck::Verify(&keys(&key)), SignatureCheck::RequirePresent] {
            let err = check_version_dir(dir.path(), check).unwrap_err();
            match err {
                CheckError::Signature(SignatureError::CommentMismatch { signed, expected }) => {
                    assert_eq!(signed, "kunlun-trading-app version=0.0.1 platform=windows");
                    assert_eq!(expected, "kunlun-trading-app version=0.0.2 platform=windows");
                }
                other => panic!("{other}"),
            }
        }
        // Another platform.
        let mut mac = manifest.clone();
        mac.platform = "macos".into();
        fs::write(
            dir.path().join(SIGNATURE_FILE),
            key.sign(&bytes, &trusted_comment(&mac)),
        )
        .unwrap();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::Verify(&keys(&key))),
            Err(CheckError::Signature(SignatureError::CommentMismatch { .. }))
        ));
    }

    #[test]
    fn file_problems() {
        let dir = tempfile::tempdir().unwrap();
        release(dir.path());
        let check = || {
            check_version_dir(dir.path(), SignatureCheck::Skip)
                .unwrap_err()
                .to_string()
        };

        fs::write(dir.path().join("empty.txt"), b"x").unwrap();
        assert_eq!(check(), "empty.txt has 1 bytes, the manifest says 0");
        fs::write(dir.path().join("empty.txt"), b"").unwrap();

        fs::remove_file(dir.path().join(".env.example")).unwrap();
        assert_eq!(check(), ".env.example is missing");
        fs::create_dir(dir.path().join(".env.example")).unwrap();
        assert_eq!(check(), ".env.example is not a regular file");
        fs::remove_dir(dir.path().join(".env.example")).unwrap();
        fs::write(dir.path().join(".env.example"), b"KUNLUN_GUI_LANG=\n").unwrap();

        fs::remove_dir_all(dir.path().join("docs")).unwrap();
        fs::write(dir.path().join("docs"), b"a file where a directory belongs").unwrap();
        assert_eq!(check(), "docs/protocols/client-v1.md is missing");
        fs::remove_file(dir.path().join("docs")).unwrap();
        assert_eq!(check(), "docs/protocols/client-v1.md is missing");
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        release(dir.path());
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(outside.path().join("protocols")).unwrap();
        fs::write(outside.path().join("protocols/client-v1.md"), b"# protocol\n").unwrap();
        fs::rename(dir.path().join("docs"), dir.path().join("docs-moved")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("docs")).unwrap();
        let err = check_version_dir(dir.path(), SignatureCheck::Skip).unwrap_err();
        assert!(
            matches!(&err, CheckError::Link(p) if p == "docs/protocols/client-v1.md"),
            "{err}"
        );

        fs::remove_file(dir.path().join("docs")).unwrap();
        fs::rename(dir.path().join("docs-moved"), dir.path().join("docs")).unwrap();
        fs::rename(dir.path().join("app.exe"), dir.path().join("app.real")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("app.real"), dir.path().join("app.exe")).unwrap();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::Skip),
            Err(CheckError::Link(_))
        ));
    }

    #[test]
    fn manifest_and_signature_file_problems() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::Skip),
            Err(CheckError::MissingManifest)
        ));
        fs::write(
            dir.path().join(MANIFEST_FILE),
            vec![b' '; MAX_MANIFEST_BYTES as usize + 1],
        )
        .unwrap();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::Skip),
            Err(CheckError::FileTooLarge {
                file: MANIFEST_FILE,
                ..
            })
        ));
        fs::write(dir.path().join(MANIFEST_FILE), br#"{"format": 1}"#).unwrap();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::Skip),
            Err(CheckError::Manifest(ManifestError::Json(_)))
        ));

        release(dir.path());
        fs::write(
            dir.path().join(SIGNATURE_FILE),
            vec![b'a'; MAX_SIGNATURE_BYTES as usize + 1],
        )
        .unwrap();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::RequirePresent),
            Err(CheckError::FileTooLarge {
                file: SIGNATURE_FILE,
                ..
            })
        ));
        fs::write(dir.path().join(SIGNATURE_FILE), b"\xff\xfe").unwrap();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::RequirePresent),
            Err(CheckError::SignatureNotText)
        ));
        fs::write(dir.path().join(SIGNATURE_FILE), b"garbage").unwrap();
        assert!(matches!(
            check_version_dir(dir.path(), SignatureCheck::RequirePresent),
            Err(CheckError::Signature(SignatureError::InvalidSignature(_)))
        ));
        // A broken signature file does not matter when signatures are skipped.
        check_version_dir(dir.path(), SignatureCheck::Skip).unwrap();
    }

    #[test]
    fn verify_manifest_without_files() {
        let key = TestKey::new();
        let bytes = serde_json::to_vec(&sample()).unwrap();
        let sig = key.sign(&bytes, &trusted_comment(&sample()));
        let verified = verify_manifest(&bytes, &sig, &keys(&key)).unwrap();
        assert_eq!(verified.manifest, sample());
        assert_eq!(verified.key_id, key.id());

        // A validly signed but invalid manifest is still refused.
        let mut invalid = sample();
        invalid.files[0].path = ".env".into();
        let bytes = serde_json::to_vec(&invalid).unwrap();
        let sig = key.sign(&bytes, &trusted_comment(&invalid));
        assert!(matches!(
            verify_manifest(&bytes, &sig, &keys(&key)),
            Err(CheckError::Manifest(ManifestError::ProtectedPath(_)))
        ));
        let mut future = serde_json::to_value(sample()).unwrap();
        future["format"] = (MANIFEST_FORMAT + 1).into();
        let bytes = serde_json::to_vec(&future).unwrap();
        let sig = key.sign(&bytes, &trusted_comment(&sample()));
        assert!(matches!(
            verify_manifest(&bytes, &sig, &keys(&key)),
            Err(CheckError::Manifest(ManifestError::UnsupportedFormat(2)))
        ));
    }

    #[test]
    fn layout_names() {
        let m = sample();
        check_layout(Path::new("/srv/updates/trading-app/windows/0.0.2"), &m).unwrap();
        check_layout(Path::new("/srv/updates/trading-app/windows/0.0.2/"), &m).unwrap();
        check_layout(Path::new("windows/0.0.2"), &m).unwrap();
        let found = |p: &str| match check_layout(Path::new(p), &m) {
            Err(CheckError::Layout { expected, found }) => {
                assert_eq!(expected, "windows/0.0.2");
                found
            }
            other => panic!("{p}: {other:?}"),
        };
        assert_eq!(found("/srv/updates/macos/0.0.2"), "macos/0.0.2");
        assert_eq!(found("/srv/updates/windows/0.0.3"), "windows/0.0.3");
        assert_eq!(found("/srv/updates/windows/.incoming-0.0.2"), "windows/.incoming-0.0.2");
        assert_eq!(found("0.0.2"), "?/0.0.2");
    }

    #[test]
    fn sha256_of_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, b"").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            (
                0,
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_string()
            )
        );
        fs::write(&path, b"abc").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            (
                3,
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string()
            )
        );
        let big = vec![7u8; HASH_BLOCK * 3 + 5];
        fs::write(&path, &big).unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            (big.len() as u64, hex::encode(Sha256::digest(&big)))
        );
        assert!(sha256_file(&dir.path().join("missing")).is_err());
    }
}
