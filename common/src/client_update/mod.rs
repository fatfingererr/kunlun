//! Trading-App updates: the release format shared by kunlun-system (catalog of version
//! directories), the trading App (download, verify, apply) and kunlun-secret (signing).
//!
//! A release is one version directory `<root>/<platform>/<MAJOR.MINOR.PATCH>/` holding the whole
//! package directory made by pack-client plus two files that describe it:
//!
//! | File | Content |
//! |---|---|
//! | [`MANIFEST_FILE`] | [`UpdateManifest`]: app, version, platform, targets, and every file with its size and SHA-256 |
//! | [`SIGNATURE_FILE`] | minisign signature (Ed25519) of the manifest's raw bytes, made offline; its trusted comment names app, version and platform ([`TrustedComment`]) |
//!
//! | Module | Contents |
//! |---|---|
//! | [`version`] | [`AppVersion`]: strict `MAJOR.MINOR.PATCH`, ordered by its three numbers |
//! | [`paths`] | Manifest path rules ([`validate_manifest_path`]) and the protected paths no update touches ([`is_protected_path`]) |
//! | [`manifest`] | [`UpdateManifest`], its validation and limits ([`MAX_FILES`], [`MAX_TOTAL_SIZE`]) |
//! | [`signature`] | Trusted public keys ([`TrustedKeys`]), the trusted comment format, signature verification |
//! | [`check`] | [`verify_manifest`] (signature, manifest, trusted comment) and [`check_version_dir`] (plus every listed file on disk) |
//!
//! Two layers protect a release. The SHA-256 of every file catches a damaged or incomplete copy.
//! The signature, made with an offline key and verified with public keys built into the App,
//! catches a manifest replaced on the server: an attacker who changes a file must also change its
//! hash in the manifest, which breaks the signature. kunlun-system holds no public key and only
//! requires the signature file to be present and well-formed.

pub mod check;
pub mod manifest;
pub mod paths;
pub mod signature;
pub mod version;

pub use check::{
    check_file, check_files, check_layout, check_signature_form, check_version_dir, sha256_file, verify_manifest,
    CheckError, CheckedVersion, SignatureCheck, VerifiedManifest,
};
pub use manifest::{
    is_valid_app_name, is_valid_platform, BuildInfo, ManifestError, ManifestFile, ReleaseNotes, UpdateManifest,
    MANIFEST_FILE, MANIFEST_FORMAT, MAX_FILES, MAX_MANIFEST_BYTES, MAX_TARGETS, MAX_TOTAL_SIZE, PLATFORM_MACOS,
    PLATFORM_WINDOWS, SIGNATURE_FILE, TRADING_APP_NAME,
};
pub use paths::{
    is_protected_path, join_manifest_path, validate_manifest_path, PathError, CA_FILE, CERTS_DIR, ENV_FILE, LOGS_DIR,
    UPDATE_DIR,
};
pub use signature::{
    parse_signature, trusted_comment, verify_signature, KeyId, SignatureError, SignatureInfo, TrustedComment,
    TrustedKey, TrustedKeys, MAX_SIGNATURE_BYTES, MAX_TRUSTED_KEYS,
};
pub use version::{AppVersion, ParseVersionError};
