//! Manifest signatures in the minisign format (Ed25519 over the BLAKE2b-512 hash of the raw
//! manifest bytes).
//!
//! `update-manifest.json.minisig` has the four lines of a minisign signature:
//!
//! ```text
//! untrusted comment: <free text, not covered by any signature>
//! base64("ED" || key id (8 bytes) || Ed25519 signature of BLAKE2b-512(update-manifest.json))
//! trusted comment: kunlun-trading-app version=0.0.2 platform=windows
//! base64(Ed25519 signature of (the signature above || the trusted comment text))
//! ```
//!
//! # Trusted comment
//!
//! The trusted comment is covered by the second (global) signature, so it binds the signature to
//! one release: a valid signature of an older manifest cannot be passed off as a newer version or
//! as another platform's release. The format is
//!
//! ```text
//! <app> version=<MAJOR.MINOR.PATCH> platform=<platform>
//! ```
//!
//! [`TrustedComment`]'s `Display` (and [`trusted_comment`]) writes exactly this; the signer uses
//! it. [`TrustedComment::parse`] reads the app name, then `key=value` tokens separated by single
//! spaces: `version` and `platform` must each appear once, and any other key is accepted and
//! ignored so that a later signer may add informational keys (such as a timestamp). Verification
//! requires app, version and platform to equal the manifest's.
//!
//! # Keys
//!
//! A minisign public key file (`.pub`) holds an untrusted comment line and the base64 of
//! `"Ed" || key id || Ed25519 public key`. The App trusts at most [`MAX_TRUSTED_KEYS`] keys (the
//! signing key and its backup); a signature names its key by key id, which is shown as
//! 16 uppercase hex digits like minisign does ([`KeyId`]).
//!
//! Only pre-hashed signatures (`ED`, what minisign has written by default since 0.8) are accepted;
//! legacy `Ed` signatures over the raw message are refused.

use std::fmt;
use std::str::FromStr;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;

use super::manifest::{is_valid_app_name, is_valid_platform, UpdateManifest};
use super::version::AppVersion;

/// Most public keys one verifier trusts at the same time (signing key and backup).
pub const MAX_TRUSTED_KEYS: usize = 2;
/// Upper bound of a signature file; larger files are refused unread.
pub const MAX_SIGNATURE_BYTES: u64 = 4096;

const UNTRUSTED_COMMENT_PREFIX: &str = "untrusted comment:";
const TRUSTED_COMMENT_PREFIX: &str = "trusted comment: ";
/// Algorithm of public keys and of legacy signatures.
const ALG_ED25519: [u8; 2] = *b"Ed";
/// Algorithm of pre-hashed signatures.
const ALG_PREHASHED: [u8; 2] = *b"ED";
/// Algorithm, key id and public key.
const PUBLIC_KEY_BYTES: usize = 2 + 8 + 32;
/// Algorithm, key id and signature.
const SIGNATURE_BYTES: usize = 2 + 8 + 64;
const GLOBAL_SIGNATURE_BYTES: usize = 64;
/// Longest trusted comment echoed back in an error.
const MAX_ECHOED_COMMENT: usize = 120;

/// Key id of a minisign key pair (8 random bytes chosen when the key was generated).
///
/// Displayed as 16 uppercase hex digits of the little-endian number, the way minisign prints it
/// (`minisign public key 0123456789ABCDEF`); [`FromStr`] reads that form back in any letter case.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyId([u8; 8]);

impl KeyId {
    /// Key id from its 8 bytes as stored in keys and signatures.
    pub const fn from_bytes(bytes: [u8; 8]) -> Self {
        Self(bytes)
    }

    /// The 8 bytes as stored in keys and signatures.
    pub const fn to_bytes(self) -> [u8; 8] {
        self.0
    }

    fn from_slice(bytes: &[u8]) -> Self {
        let mut id = [0u8; 8];
        id.copy_from_slice(&bytes[..8]);
        Self(id)
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016X}", u64::from_le_bytes(self.0))
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId({self})")
    }
}

impl FromStr for KeyId {
    type Err = SignatureError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(SignatureError::InvalidKeyId);
        }
        let value = u64::from_str_radix(s, 16).map_err(|_| SignatureError::InvalidKeyId)?;
        Ok(Self(value.to_le_bytes()))
    }
}

/// A public key the verifier trusts.
#[derive(Clone)]
pub struct TrustedKey {
    id: KeyId,
    base64: String,
    key: minisign_verify::PublicKey,
}

impl fmt::Debug for TrustedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl TrustedKey {
    /// Key from the base64 line of a minisign public key (56 characters starting with `RW`).
    pub fn from_base64(line: &str) -> Result<Self, SignatureError> {
        let line = line.trim();
        let bytes = BASE64
            .decode(line)
            .map_err(|_| SignatureError::InvalidPublicKey("not base64"))?;
        if bytes.len() != PUBLIC_KEY_BYTES {
            return Err(SignatureError::InvalidPublicKey("wrong length"));
        }
        if bytes[..2] != ALG_ED25519 {
            return Err(SignatureError::InvalidPublicKey("not an Ed25519 minisign key"));
        }
        let key = minisign_verify::PublicKey::from_base64(line)
            .map_err(|_| SignatureError::InvalidPublicKey("not a minisign public key"))?;
        Ok(Self {
            id: KeyId::from_slice(&bytes[2..10]),
            base64: line.to_string(),
            key,
        })
    }

    /// Key from the text of a minisign `.pub` file: an `untrusted comment:` line, then the base64
    /// line. A UTF-8 byte order mark, CRLF line endings and trailing blank lines are accepted.
    pub fn from_pub_file(text: &str) -> Result<Self, SignatureError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut lines = text.lines();
        let comment = lines.next().unwrap_or_default();
        if !comment.starts_with(UNTRUSTED_COMMENT_PREFIX) {
            return Err(SignatureError::InvalidPublicKey(
                "the first line is not an untrusted comment",
            ));
        }
        let line = lines
            .next()
            .filter(|l| !l.trim().is_empty())
            .ok_or(SignatureError::InvalidPublicKey("the key line is missing"))?;
        let key = Self::from_base64(line)?;
        if lines.any(|l| !l.trim().is_empty()) {
            return Err(SignatureError::InvalidPublicKey("unexpected text after the key"));
        }
        Ok(key)
    }

    /// Key id.
    pub fn id(&self) -> KeyId {
        self.id
    }

    /// The base64 line of the key.
    pub fn to_base64(&self) -> &str {
        &self.base64
    }
}

/// The public keys a verifier trusts: one to [`MAX_TRUSTED_KEYS`], distinct key ids.
#[derive(Debug, Clone)]
pub struct TrustedKeys {
    keys: Vec<TrustedKey>,
}

impl TrustedKeys {
    /// Trust `keys`.
    pub fn new(keys: Vec<TrustedKey>) -> Result<Self, SignatureError> {
        if keys.is_empty() {
            return Err(SignatureError::NoTrustedKeys);
        }
        if keys.len() > MAX_TRUSTED_KEYS {
            return Err(SignatureError::TooManyTrustedKeys(keys.len()));
        }
        for (i, key) in keys.iter().enumerate() {
            if keys[..i].iter().any(|k| k.id == key.id) {
                return Err(SignatureError::DuplicateKey(key.id));
            }
        }
        Ok(Self { keys })
    }

    /// Trust the keys of these `.pub` file texts.
    pub fn from_pub_files<I, S>(texts: I) -> Result<Self, SignatureError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let keys = texts
            .into_iter()
            .map(|t| TrustedKey::from_pub_file(t.as_ref()))
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(keys)
    }

    /// The trusted keys, in the order given.
    pub fn keys(&self) -> &[TrustedKey] {
        &self.keys
    }

    /// The key with key id `id`.
    pub fn get(&self, id: KeyId) -> Option<&TrustedKey> {
        self.keys.iter().find(|k| k.id == id)
    }
}

/// The release a signature is bound to, carried in its trusted comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedComment {
    /// `app` of the manifest
    pub app: String,
    /// `version` of the manifest
    pub version: AppVersion,
    /// `platform` of the manifest
    pub platform: String,
}

impl TrustedComment {
    /// The comment a signature of `manifest` carries.
    pub fn for_manifest(manifest: &UpdateManifest) -> Self {
        Self {
            app: manifest.app.clone(),
            version: manifest.version,
            platform: manifest.platform.clone(),
        }
    }

    /// Whether this comment names the app, version and platform of `manifest`.
    pub fn matches(&self, manifest: &UpdateManifest) -> bool {
        self.app == manifest.app && self.version == manifest.version && self.platform == manifest.platform
    }

    /// Read a trusted comment (the text after `trusted comment: `); see the module documentation.
    pub fn parse(text: &str) -> Result<Self, SignatureError> {
        let invalid = |reason: &'static str| SignatureError::InvalidComment {
            comment: text.chars().take(MAX_ECHOED_COMMENT).collect(),
            reason,
        };
        let mut tokens = text.split(' ');
        let app = tokens
            .next()
            .filter(|app| is_valid_app_name(app))
            .ok_or_else(|| invalid("expected the app name first"))?;
        let mut version = None;
        let mut platform = None;
        for token in tokens {
            let (key, value) = token
                .split_once('=')
                .filter(|(k, _)| !k.is_empty())
                .ok_or_else(|| invalid("expected key=value tokens after the app name"))?;
            match key {
                "version" => {
                    if version.is_some() {
                        return Err(invalid("version is given twice"));
                    }
                    version = Some(value.parse::<AppVersion>().map_err(|_| invalid("invalid version"))?);
                }
                "platform" => {
                    if platform.is_some() {
                        return Err(invalid("platform is given twice"));
                    }
                    if !is_valid_platform(value) {
                        return Err(invalid("invalid platform"));
                    }
                    platform = Some(value.to_string());
                }
                _ => {}
            }
        }
        Ok(Self {
            app: app.to_string(),
            version: version.ok_or_else(|| invalid("version is missing"))?,
            platform: platform.ok_or_else(|| invalid("platform is missing"))?,
        })
    }
}

impl fmt::Display for TrustedComment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} version={} platform={}", self.app, self.version, self.platform)
    }
}

/// The trusted comment the signer writes for `manifest`, e.g.
/// `kunlun-trading-app version=0.0.2 platform=windows`.
pub fn trusted_comment(manifest: &UpdateManifest) -> String {
    TrustedComment::for_manifest(manifest).to_string()
}

/// A well-formed signature file; [`parse_signature`] checks only its form, [`verify_signature`]
/// also its signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureInfo {
    /// The key the signature names
    pub key_id: KeyId,
    /// Its trusted comment
    pub comment: TrustedComment,
}

/// Read the form of a `.minisig` text: four lines, a pre-hashed Ed25519 signature, a trusted
/// comment in the format above, and a global signature of the right length. Nothing is verified,
/// so the result is only as trustworthy as the file's origin.
pub fn parse_signature(text: &str) -> Result<SignatureInfo, SignatureError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    let (Some(untrusted), Some(signature), Some(trusted), Some(global)) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return Err(SignatureError::InvalidSignature("expected four lines"));
    };
    if lines.any(|l| !l.trim().is_empty()) {
        return Err(SignatureError::InvalidSignature(
            "unexpected text after the global signature",
        ));
    }
    if !untrusted.starts_with(UNTRUSTED_COMMENT_PREFIX) {
        return Err(SignatureError::InvalidSignature(
            "the first line is not an untrusted comment",
        ));
    }
    let signature = BASE64
        .decode(signature.trim())
        .map_err(|_| SignatureError::InvalidSignature("the signature line is not base64"))?;
    if signature.len() != SIGNATURE_BYTES {
        return Err(SignatureError::InvalidSignature("the signature has the wrong length"));
    }
    match [signature[0], signature[1]] {
        ALG_PREHASHED => {}
        ALG_ED25519 => return Err(SignatureError::Legacy),
        _ => return Err(SignatureError::InvalidSignature("unknown signature algorithm")),
    }
    let comment = trusted
        .strip_prefix(TRUSTED_COMMENT_PREFIX)
        .ok_or(SignatureError::InvalidSignature(
            "the third line is not a trusted comment",
        ))?;
    let global = BASE64
        .decode(global.trim())
        .map_err(|_| SignatureError::InvalidSignature("the global signature is not base64"))?;
    if global.len() != GLOBAL_SIGNATURE_BYTES {
        return Err(SignatureError::InvalidSignature(
            "the global signature has the wrong length",
        ));
    }
    Ok(SignatureInfo {
        key_id: KeyId::from_slice(&signature[2..10]),
        comment: TrustedComment::parse(comment)?,
    })
}

/// Verify a `.minisig` text against the raw manifest bytes with the trusted key it names. Returns
/// the key id and the (now authenticated) trusted comment; whether the comment matches the
/// manifest's content is left to the caller (`check::verify_manifest` does both).
pub fn verify_signature(
    manifest_bytes: &[u8],
    signature_text: &str,
    keys: &TrustedKeys,
) -> Result<SignatureInfo, SignatureError> {
    let info = parse_signature(signature_text)?;
    let key = keys.get(info.key_id).ok_or(SignatureError::UnknownKey(info.key_id))?;
    let text = signature_text.strip_prefix('\u{feff}').unwrap_or(signature_text);
    let signature = minisign_verify::Signature::decode(text)
        .map_err(|_| SignatureError::InvalidSignature("not a minisign signature"))?;
    key.key
        .verify(manifest_bytes, &signature, false)
        .map_err(|_| SignatureError::Mismatch(info.key_id))?;
    Ok(info)
}

/// A key, signature or trusted comment that is malformed or does not verify.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    /// A public key that cannot be read.
    #[error("invalid public key: {0}")]
    InvalidPublicKey(&'static str),
    /// A key id that is not 16 hex digits.
    #[error("invalid key id (expected 16 hex digits)")]
    InvalidKeyId,
    /// No key to verify with.
    #[error("no trusted public key")]
    NoTrustedKeys,
    /// More than [`MAX_TRUSTED_KEYS`] keys.
    #[error("{0} public keys given; at most {MAX_TRUSTED_KEYS} are trusted at a time")]
    TooManyTrustedKeys(usize),
    /// Two keys with one key id.
    #[error("public key {0} is given twice")]
    DuplicateKey(KeyId),
    /// A signature file that is not in the minisign format.
    #[error("invalid signature file: {0}")]
    InvalidSignature(&'static str),
    /// A legacy signature over the raw message.
    #[error("legacy minisign signatures (not pre-hashed) are not accepted")]
    Legacy,
    /// Signed by a key that is not trusted.
    #[error("signed with key {0}, which is not a trusted key")]
    UnknownKey(KeyId),
    /// The signature or the global signature does not verify.
    #[error("the signature does not match update-manifest.json (key {0})")]
    Mismatch(KeyId),
    /// A trusted comment not in the format above.
    #[error("invalid trusted comment {comment:?}: {reason}")]
    InvalidComment {
        /// The comment, cut to its first characters
        comment: String,
        /// What is wrong
        reason: &'static str,
    },
    /// A verified trusted comment naming another release than the manifest.
    #[error("the signature is for {signed:?}, but the manifest is {expected:?}")]
    CommentMismatch {
        /// The signed comment
        signed: String,
        /// The comment the manifest calls for
        expected: String,
    },
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Cursor;

    use super::super::manifest::tests::sample;
    use super::*;

    /// An unencrypted test key pair (no password, so no scrypt work).
    pub(crate) struct TestKey {
        pub pk: minisign::PublicKey,
        pub sk: minisign::SecretKey,
    }

    impl TestKey {
        pub(crate) fn new() -> Self {
            let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
            Self { pk, sk }
        }

        pub(crate) fn pub_file(&self) -> String {
            format!(
                "untrusted comment: minisign public key {}\n{}\n",
                self.id(),
                self.pk.to_base64()
            )
        }

        pub(crate) fn trusted(&self) -> TrustedKey {
            TrustedKey::from_pub_file(&self.pub_file()).unwrap()
        }

        pub(crate) fn id(&self) -> KeyId {
            KeyId::from_slice(self.pk.keynum())
        }

        pub(crate) fn sign(&self, data: &[u8], comment: &str) -> String {
            minisign::sign(
                Some(&self.pk),
                &self.sk,
                Cursor::new(data),
                Some(comment),
                Some("signature from a test key"),
            )
            .unwrap()
            .into_string()
        }
    }

    fn keys(list: &[&TestKey]) -> TrustedKeys {
        TrustedKeys::new(list.iter().map(|k| k.trusted()).collect()).unwrap()
    }

    #[test]
    fn trusted_comment_format() {
        let m = sample();
        assert_eq!(trusted_comment(&m), "kunlun-trading-app version=0.0.2 platform=windows");
        let parsed = TrustedComment::parse("kunlun-trading-app version=0.0.2 platform=windows").unwrap();
        assert_eq!(parsed, TrustedComment::for_manifest(&m));
        assert!(parsed.matches(&m));
        let reordered =
            TrustedComment::parse("kunlun-trading-app platform=windows timestamp=1763625600 version=0.0.2").unwrap();
        assert_eq!(reordered, parsed);

        let mut other = m.clone();
        other.version = AppVersion::new(0, 0, 3);
        assert!(!parsed.matches(&other));
        other = m.clone();
        other.platform = "macos".into();
        assert!(!parsed.matches(&other));
        other = m.clone();
        other.app = "kunlun-manager-app".into();
        assert!(!parsed.matches(&other));
    }

    #[test]
    fn malformed_trusted_comments() {
        for (comment, reason) in [
            ("", "expected the app name first"),
            ("version=0.0.2 platform=windows", "expected the app name first"),
            ("Kunlun version=0.0.2 platform=windows", "expected the app name first"),
            ("timestamp:1555779966\tfile:test", "expected the app name first"),
            (
                "kunlun-trading-app  version=0.0.2 platform=windows",
                "expected key=value tokens after the app name",
            ),
            (
                "kunlun-trading-app version=0.0.2 platform=windows ",
                "expected key=value tokens after the app name",
            ),
            (
                "kunlun-trading-app version 0.0.2 platform=windows",
                "expected key=value tokens after the app name",
            ),
            (
                "kunlun-trading-app =x version=0.0.2 platform=windows",
                "expected key=value tokens after the app name",
            ),
            ("kunlun-trading-app version=v0.0.2 platform=windows", "invalid version"),
            ("kunlun-trading-app version=0.0.2 platform=Windows", "invalid platform"),
            (
                "kunlun-trading-app version=0.0.2 version=0.0.3 platform=windows",
                "version is given twice",
            ),
            (
                "kunlun-trading-app version=0.0.2 platform=windows platform=macos",
                "platform is given twice",
            ),
            ("kunlun-trading-app platform=windows", "version is missing"),
            ("kunlun-trading-app version=0.0.2", "platform is missing"),
            ("kunlun-trading-app", "version is missing"),
        ] {
            match TrustedComment::parse(comment) {
                Err(SignatureError::InvalidComment { reason: r, .. }) => assert_eq!(r, reason, "{comment:?}"),
                other => panic!("{comment:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn key_id_display_matches_minisign() {
        let id = KeyId::from_bytes([0xEF, 0xCD, 0xAB, 0x89, 0x67, 0x45, 0x23, 0x01]);
        assert_eq!(id.to_string(), "0123456789ABCDEF");
        assert_eq!(format!("{id:?}"), "KeyId(0123456789ABCDEF)");
        assert_eq!("0123456789abcdef".parse::<KeyId>().unwrap(), id);
        assert_eq!("0123456789ABCDEF".parse::<KeyId>().unwrap(), id);
        assert!("0123456789ABCDE".parse::<KeyId>().is_err());
        assert!("+123456789ABCDEF".parse::<KeyId>().is_err());
        assert!("0123456789ABCDEG".parse::<KeyId>().is_err());

        let key = TestKey::new();
        let line = key.pk.to_box().unwrap().into_string();
        assert!(
            line.contains(&key.id().to_string()),
            "minisign names the key the same way: {line}"
        );
    }

    /// Public key and signatures of the message `test` made by the minisign tool, as used by the
    /// minisign-verify crate's tests: a pre-hashed signature and a legacy one.
    const VECTOR_PUBLIC_KEY: &str = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    const VECTOR_PREHASHED: &str = "untrusted comment: signature from minisign secret key
RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=
trusted comment: timestamp:1556193335\tfile:test
y/rUw2y8/hOUYjZU71eHp/Wo1KZ40fGy2VJEDl34XMJM+TX48Ss/17u3IvIfbVR1FkZZSNCisQbuQY+bHwhEBg==
";
    const VECTOR_LEGACY: &str = "untrusted comment: signature from minisign secret key
RWQf6LRCGA9i59SLOFxz6NxvASXDJeRtuZykwQepbDEGt87ig1BNpWaVWuNrm73YiIiJbq71Wi+dP9eKL8OC351vwIasSSbXxwA=
trusted comment: timestamp:1555779966\tfile:test
QtKMXWyYcwdpZAlPF7tE2ENJkRd1ujvKjlj1m9RtHTBnZPa5WKU5uWRs5GoP5M/VqE81QFuMKI5k/SfNQUaOAA==
";

    #[test]
    fn minisign_tool_vectors() {
        let key = TrustedKey::from_base64(VECTOR_PUBLIC_KEY).unwrap();
        assert_eq!(key.id().to_string(), "E7620F1842B4E81F");
        // The verifier accepts the minisign tool's pre-hashed signature ...
        let signature = minisign_verify::Signature::decode(VECTOR_PREHASHED).unwrap();
        key.key.verify(b"test", &signature, false).unwrap();
        assert!(key.key.verify(b"tesT", &signature, false).is_err());
        // ... whose default trusted comment is not a release comment, so it is no release signature.
        let keys = TrustedKeys::new(vec![key]).unwrap();
        assert!(matches!(
            verify_signature(b"test", VECTOR_PREHASHED, &keys),
            Err(SignatureError::InvalidComment { .. })
        ));
        // Legacy signatures are refused before any verification.
        assert_eq!(
            verify_signature(b"test", VECTOR_LEGACY, &keys),
            Err(SignatureError::Legacy)
        );
    }

    #[test]
    fn round_trip_with_the_minisign_crate() {
        let key = TestKey::new();
        let manifest = serde_json::to_vec(&sample()).unwrap();
        let sig = key.sign(&manifest, &trusted_comment(&sample()));
        let info = verify_signature(&manifest, &sig, &keys(&[&key])).unwrap();
        assert_eq!(info.key_id, key.id());
        assert_eq!(info.comment, TrustedComment::for_manifest(&sample()));
        assert_eq!(parse_signature(&sig).unwrap(), info);

        // CRLF line endings and a byte order mark do not change what was signed.
        let crlf = format!("\u{feff}{}", sig.replace('\n', "\r\n"));
        assert_eq!(verify_signature(&manifest, &crlf, &keys(&[&key])).unwrap(), info);
    }

    #[test]
    fn either_of_two_trusted_keys_verifies() {
        let primary = TestKey::new();
        let backup = TestKey::new();
        let both = keys(&[&primary, &backup]);
        let manifest = b"{}";
        let comment = "kunlun-trading-app version=0.0.2 platform=windows";
        assert_eq!(
            verify_signature(manifest, &primary.sign(manifest, comment), &both)
                .unwrap()
                .key_id,
            primary.id()
        );
        assert_eq!(
            verify_signature(manifest, &backup.sign(manifest, comment), &both)
                .unwrap()
                .key_id,
            backup.id()
        );

        let stranger = TestKey::new();
        assert_eq!(
            verify_signature(manifest, &stranger.sign(manifest, comment), &both),
            Err(SignatureError::UnknownKey(stranger.id()))
        );
    }

    #[test]
    fn tampering_is_detected() {
        let key = TestKey::new();
        let trusted = keys(&[&key]);
        let manifest = serde_json::to_vec(&sample()).unwrap();
        let comment = trusted_comment(&sample());
        let sig = key.sign(&manifest, &comment);

        let mut changed = manifest.clone();
        changed[10] ^= 1;
        assert_eq!(
            verify_signature(&changed, &sig, &trusted),
            Err(SignatureError::Mismatch(key.id()))
        );
        let mut extended = manifest.clone();
        extended.push(b'\n');
        assert_eq!(
            verify_signature(&extended, &sig, &trusted),
            Err(SignatureError::Mismatch(key.id()))
        );

        // A trusted comment edited after signing breaks the global signature.
        let edited = sig.replace("version=0.0.2", "version=0.0.9");
        assert_ne!(edited, sig);
        assert_eq!(
            verify_signature(&manifest, &edited, &trusted),
            Err(SignatureError::Mismatch(key.id()))
        );

        // The untrusted comment is not covered.
        let relabeled = sig.replace("signature from a test key", "anything else");
        assert!(verify_signature(&manifest, &relabeled, &trusted).is_ok());

        // A key id rewritten to another trusted key does not verify with that key.
        let other = TestKey::new();
        let both = keys(&[&key, &other]);
        let lines: Vec<&str> = sig.lines().collect();
        let mut raw = BASE64.decode(lines[1]).unwrap();
        raw[2..10].copy_from_slice(&other.id().to_bytes());
        let forged = format!("{}\n{}\n{}\n{}\n", lines[0], BASE64.encode(&raw), lines[2], lines[3]);
        assert_eq!(
            verify_signature(&manifest, &forged, &both),
            Err(SignatureError::Mismatch(other.id()))
        );
    }

    #[test]
    fn malformed_signature_files() {
        let key = TestKey::new();
        let sig = key.sign(b"{}", "kunlun-trading-app version=0.0.2 platform=windows");
        let lines: Vec<&str> = sig.lines().collect();
        let join = |l: &[&str]| l.join("\n");
        let invalid = |text: &str| match parse_signature(text) {
            Err(SignatureError::InvalidSignature(reason)) => reason,
            other => panic!("{text:?}: {other:?}"),
        };
        assert_eq!(invalid(""), "expected four lines");
        assert_eq!(invalid(&join(&lines[..3])), "expected four lines");
        assert_eq!(
            invalid(&format!("{sig}extra\n")),
            "unexpected text after the global signature"
        );
        assert_eq!(
            invalid(&join(&["comment", lines[1], lines[2], lines[3]])),
            "the first line is not an untrusted comment"
        );
        assert_eq!(
            invalid(&join(&[lines[0], "%%%", lines[2], lines[3]])),
            "the signature line is not base64"
        );
        assert_eq!(
            invalid(&join(&[lines[0], "RWQf6LRCGA9i5w==", lines[2], lines[3]])),
            "the signature has the wrong length"
        );
        assert_eq!(
            invalid(&join(&[lines[0], lines[1], "comment: x", lines[3]])),
            "the third line is not a trusted comment"
        );
        assert_eq!(
            invalid(&join(&[lines[0], lines[1], lines[2], "AAAA"])),
            "the global signature has the wrong length"
        );

        let mut raw = BASE64.decode(lines[1]).unwrap();
        raw[..2].copy_from_slice(b"Ed");
        let legacy = join(&[lines[0], &BASE64.encode(&raw), lines[2], lines[3]]);
        assert_eq!(parse_signature(&legacy), Err(SignatureError::Legacy));
        raw[..2].copy_from_slice(b"XX");
        let unknown = join(&[lines[0], &BASE64.encode(&raw), lines[2], lines[3]]);
        assert_eq!(invalid(&unknown), "unknown signature algorithm");
        assert!(parse_signature(&sig).is_ok());
    }

    #[test]
    fn trusted_key_sets() {
        let a = TestKey::new();
        let b = TestKey::new();
        let c = TestKey::new();
        assert_eq!(TrustedKeys::new(vec![]).unwrap_err(), SignatureError::NoTrustedKeys);
        assert_eq!(
            TrustedKeys::new(vec![a.trusted(), b.trusted(), c.trusted()]).unwrap_err(),
            SignatureError::TooManyTrustedKeys(3)
        );
        assert_eq!(
            TrustedKeys::new(vec![a.trusted(), a.trusted()]).unwrap_err(),
            SignatureError::DuplicateKey(a.id())
        );
        let set = TrustedKeys::from_pub_files([a.pub_file(), b.pub_file()]).unwrap();
        assert_eq!(
            set.keys().iter().map(TrustedKey::id).collect::<Vec<_>>(),
            [a.id(), b.id()]
        );
        assert_eq!(set.get(b.id()).unwrap().to_base64(), b.pk.to_base64());
        assert!(set.get(c.id()).is_none());
    }

    #[test]
    fn public_key_files() {
        let key = TestKey::new();
        let file = key.pub_file();
        assert_eq!(TrustedKey::from_pub_file(&file).unwrap().id(), key.id());
        assert_eq!(
            TrustedKey::from_pub_file(&format!("\u{feff}{}\r\n\r\n", file.replace('\n', "\r\n")))
                .unwrap()
                .id(),
            key.id()
        );
        // The minisign crate's own .pub layout is read as well.
        assert_eq!(
            TrustedKey::from_pub_file(&key.pk.to_box().unwrap().into_string())
                .unwrap()
                .id(),
            key.id()
        );

        let invalid = |text: &str| match TrustedKey::from_pub_file(text) {
            Err(SignatureError::InvalidPublicKey(reason)) => reason,
            other => panic!("{text:?}: {other:?}"),
        };
        assert_eq!(
            invalid(&key.pk.to_base64()),
            "the first line is not an untrusted comment"
        );
        assert_eq!(invalid("untrusted comment: x\n"), "the key line is missing");
        assert_eq!(invalid("untrusted comment: x\nnot-base64!\n"), "not base64");
        assert_eq!(invalid("untrusted comment: x\nRWQf6LRCGA9i5w==\n"), "wrong length");
        assert_eq!(invalid(&format!("{file}more\n")), "unexpected text after the key");
        let mut raw = BASE64.decode(key.pk.to_base64()).unwrap();
        raw[..2].copy_from_slice(b"XY");
        assert_eq!(
            invalid(&format!("untrusted comment: x\n{}\n", BASE64.encode(&raw))),
            "not an Ed25519 minisign key"
        );
        // A secret key file is not a public key.
        let secret = key.sk.to_box(None).unwrap().into_string();
        assert_eq!(invalid(&secret), "wrong length");
    }
}
