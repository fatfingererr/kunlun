//! The lines of the emergency journal and their text form.
//!
//! ```text
//! {"kind":"suspend","v":1,"seq":1,"record_uid":"01JE…","ts_us":…,"actor_user_id":1,"actor_username":"admin",
//!  "actor_role":"admin","peer_ip":"203.0.113.13","session_id":17,"request_id":"9a2e…","full_account":"B0010000002",
//!  "before":{"status":"active","version":7},"after":{"status":"suspended","version":8},"reason":"…",
//!  "generation":10,"base_generation":9,"published_us":…,"auth":{push},"trading":{push},"funding":{push},
//!  "digests":{"auth":"sha256:…","trading":"sha256:…","funding":"sha256:…"},"crc32":"5f1a09c2"}
//! {"kind":"persisted","v":1,"through_seq":1,"write_set_uid":"01JE…","crc32":"…"}
//! ```
//!
//! A `suspend` line carries everything needed to push the emergency publication again (its three
//! pushes, `funding` being the base's unchanged) and to write it to kunlun-data later. A
//! `persisted` line says that every `suspend` line up to `through_seq` is in the database.
//!
//! `crc32` is the CRC-32 (`crc32fast`) of the line's JSON without the `crc32` member, which is
//! always the last member: the line is that JSON with `,"crc32":"xxxxxxxx"` inserted before its
//! closing brace. Reading checks the CRC against the text as written, so it never depends on how
//! JSON members are ordered when serialized again.

use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::AccountStatus;
use kunlun_common::directory::{DirectoryPush, PublishReason, ViewDigests};
use kunlun_common::manager::model::Role;
use kunlun_common::manager::ops::EmergencySuspended;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::directory::publication::{Publication, PublicationMeta};
use crate::store::ulid;
use crate::store::write::Caller;

/// Version of the line format.
pub const LINE_VERSION: u32 = 1;

/// An account's status and version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusVersion {
    /// Status.
    pub status: AccountStatus,
    /// Version.
    pub version: u64,
}

/// One emergency suspension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuspendRecord {
    /// Line format.
    pub v: u32,
    /// Number of the suspension in this journal, from 1.
    pub seq: u64,
    /// ULID; also the `audit_uid` of its audit row.
    pub record_uid: String,
    /// When.
    pub ts_us: i64,
    /// Acting user (none for the host command line).
    #[serde(default)]
    pub actor_user_id: Option<u64>,
    /// Acting username.
    pub actor_username: String,
    /// Acting role.
    #[serde(default)]
    pub actor_role: Option<Role>,
    /// Address of the manager-app (or the host).
    #[serde(default)]
    pub peer_ip: Option<String>,
    /// Session.
    #[serde(default)]
    pub session_id: Option<u64>,
    /// Idempotency key.
    #[serde(default)]
    pub request_id: Option<String>,
    /// The account.
    pub full_account: FullAccount,
    /// Before.
    pub before: StatusVersion,
    /// After.
    pub after: StatusVersion,
    /// Why.
    pub reason: String,
    /// The emergency publication.
    pub generation: u64,
    /// The publication it was built on.
    pub base_generation: u64,
    /// Its publication time.
    pub published_us: i64,
    /// The `auth` push.
    pub auth: DirectoryPush,
    /// The `trading` push.
    pub trading: DirectoryPush,
    /// The `funding` push (the base's transfers; not pushed).
    pub funding: DirectoryPush,
    /// Digests of the three views.
    pub digests: ViewDigests,
}

impl SuspendRecord {
    /// The emergency publication of the record.
    pub fn publication(&self) -> Result<Publication, String> {
        let m = &self.auth.manifest;
        let meta = PublicationMeta {
            generation: self.generation,
            published_us: self.published_us,
            reason: PublishReason::Emergency,
            base_generation: Some(self.base_generation),
            actor_user_id: self.actor_user_id,
            ledger_hwm: m.ledger_hwm,
            effective_days: m.effective_days.clone(),
        };
        let p = Publication::from_pushes(
            meta,
            vec![self.auth.clone(), self.trading.clone(), self.funding.clone()],
        )?;
        if p.digests() != self.digests {
            return Err(format!("record {}: the digests do not match the pushes", self.seq));
        }
        Ok(p)
    }

    /// The answer of the suspension.
    pub fn result(&self, pending_persist: bool) -> EmergencySuspended {
        EmergencySuspended {
            full_account: self.full_account,
            generation: self.generation,
            record_uid: self.record_uid.clone(),
            pending_persist,
        }
    }

    /// Who suspended.
    pub fn caller(&self) -> Caller {
        Caller {
            user_id: self.actor_user_id,
            username: self.actor_username.clone(),
            role: self.actor_role,
            peer_ip: self.peer_ip.clone(),
            session_id: self.session_id,
            client_version: None,
        }
    }
}

/// The suspensions up to `through_seq` are in the database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedRecord {
    /// Line format.
    pub v: u32,
    /// Last suspension written.
    pub through_seq: u64,
    /// The write set that wrote them.
    pub write_set_uid: String,
}

/// One journal line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JournalLine {
    /// An emergency suspension.
    Suspend(Box<SuspendRecord>),
    /// Suspensions written to the database.
    Persisted(PersistedRecord),
}

const CRC_PREFIX: &str = ",\"crc32\":\"";
/// `,"crc32":"xxxxxxxx"}`
const CRC_TAIL: usize = CRC_PREFIX.len() + 8 + 2;

/// The text of a line (without the newline).
pub fn encode_line(line: &JournalLine) -> Result<String, serde_json::Error> {
    let body = serde_json::to_string(line)?;
    let crc = crc32fast::hash(body.as_bytes());
    let open = &body[..body.len() - 1];
    Ok(format!("{open}{CRC_PREFIX}{crc:08x}\"}}"))
}

/// A line read back: its CRC must match the text, then it must decode.
pub fn decode_line(text: &str) -> Result<JournalLine, String> {
    if text.len() < CRC_TAIL + 2 || !text.is_char_boundary(text.len() - CRC_TAIL) {
        return Err("the line is too short or has no crc32 member".into());
    }
    let (head, tail) = text.split_at(text.len() - CRC_TAIL);
    let hex = tail
        .strip_prefix(CRC_PREFIX)
        .and_then(|t| t.strip_suffix("\"}"))
        .ok_or("the line does not end with its crc32 member")?;
    let want = u32::from_str_radix(hex, 16).map_err(|_| format!("crc32 {hex:?} is not hexadecimal"))?;
    let body = format!("{head}}}");
    let got = crc32fast::hash(body.as_bytes());
    if got != want {
        return Err(format!("crc32 {hex} does not match the line ({got:08x})"));
    }
    serde_json::from_str(&body).map_err(|e| format!("the line is not a journal record: {e}"))
}

/// The `write_set_uid` of the write set of the suspensions from `first` to `last` (their
/// `record_uid`s): the time of `first` and 80 bits of a hash of both, so every resend of the
/// same records, also after a restart, carries the same uid and is answered `duplicate`.
pub fn write_set_uid(first: &str, last: &str) -> String {
    let time = ulid::decode(first).unwrap_or(0) >> 80;
    let digest = Sha256::digest(format!("emergency:{first}:{last}").as_bytes());
    let mut b = [0u8; 16];
    b[6..].copy_from_slice(&digest[..10]);
    ulid::encode((time << 80) | u128::from_be_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::manager::check::check_ulid;

    #[test]
    fn lines_carry_a_crc_of_their_text() {
        let line = JournalLine::Persisted(PersistedRecord {
            v: LINE_VERSION,
            through_seq: 3,
            write_set_uid: "01JE00000000000000000000W7".into(),
        });
        let text = encode_line(&line).unwrap();
        assert!(
            text.starts_with(
                r#"{"kind":"persisted","v":1,"through_seq":3,"write_set_uid":"01JE00000000000000000000W7","crc32":""#
            ),
            "{text}"
        );
        assert_eq!(decode_line(&text).unwrap(), line);
        let flipped = text.replace("\"through_seq\":3", "\"through_seq\":4");
        assert!(decode_line(&flipped).unwrap_err().contains("does not match"));
        assert!(decode_line(&text[..text.len() - 3]).is_err(), "a torn line");
        assert!(decode_line("").is_err());
        assert!(decode_line("{\"kind\":\"persisted\",\"crc32\":\"zzzzzzzz\"}").is_err());
        // Non-ASCII text (a Chinese reason) is part of the CRC as UTF-8.
        let cut = "原因原因原因原因原因原因原因原因原因";
        assert!(decode_line(cut).is_err());
    }

    #[test]
    fn write_set_uids_depend_on_the_records_only() {
        let a = "01JE00000000000000000000E1";
        let b = "01JE00000000000000000000E2";
        let one = write_set_uid(a, b);
        check_ulid("uid", &one).unwrap();
        assert_eq!(one, write_set_uid(a, b));
        assert_ne!(one, write_set_uid(a, a));
        assert_eq!(&one[..10], &a[..10], "the time of the first record");
    }
}
