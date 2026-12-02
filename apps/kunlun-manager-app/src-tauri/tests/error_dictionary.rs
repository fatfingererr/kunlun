//! The window's error-code dictionary (`src/i18n/error-codes.json`) against kunlun-common's error
//! catalog and the SDK's error kinds.
//!
//! - Every code a manager user can see has an entry: all Manager-audience codes of the catalog,
//!   the internal store codes that kunlun-system reports through E9200, and the login, protocol,
//!   gateway and system codes the manager path answers with.
//! - Every entry names a catalog code with the catalog's slug and retriable flag, has English
//!   and Simplified Chinese text, and a retriable entry carries a hint in both languages.
//! - Every kind of `kunlun_manager_client::Error` (and the shell's own kinds) has a text.

use std::collections::BTreeSet;

use kunlun_common::error_catalog::{lookup, ErrorAudience, ERROR_CATALOG};
use kunlun_common::manager::{CostBasisReason, ManagerError, ManagerErrorCode};
use kunlun_manager_client::Error;
use serde_json::Value;

const DICTIONARY: &str = include_str!("../../src/i18n/error-codes.json");

/// Codes outside the Manager audience that the manager path answers with: login refusals
/// (2200 wrong password, locked, bad token; 2201 disabled; 2205 not logged in), protocol
/// refusals (4004 unknown or unavailable operation, 4005 invalid field or rule), the gateway's
/// 6002 / 6003 at sign-in, and 9000 / 9002 (internal error, not found).
const MANAGER_PATH_CODES: &[u32] = &[2200, 2201, 2205, 4004, 4005, 6002, 6003, 9000, 9002];

fn dictionary() -> Value {
    serde_json::from_str(DICTIONARY).expect("error-codes.json is valid JSON")
}

fn has_texts(v: &Value) -> bool {
    ["en", "zh-CN"]
        .iter()
        .all(|l| v[*l].as_str().is_some_and(|s| !s.trim().is_empty()))
}

#[test]
fn every_code_a_manager_can_see_is_described() {
    let d = dictionary();
    let codes = d["codes"].as_object().expect("codes");
    let mut wanted: BTreeSet<u32> = ERROR_CATALOG
        .iter()
        .filter(|e| e.audience == ErrorAudience::Manager)
        .map(|e| e.code)
        .collect();
    wanted.extend(MANAGER_PATH_CODES);
    // The store's internal codes (9201 stale epoch, 9202 sequence gap) reach the user inside the
    // message of E9200 and in the store status; they are described too.
    wanted.extend([
        ManagerErrorCode::StoreStaleEpoch.code(),
        ManagerErrorCode::StoreSeqGap.code(),
    ]);
    let missing: Vec<u32> = wanted
        .iter()
        .copied()
        .filter(|c| !codes.contains_key(&c.to_string()))
        .collect();
    assert!(missing.is_empty(), "codes without a dictionary entry: {missing:?}");
    assert!(wanted.len() >= 19 + MANAGER_PATH_CODES.len(), "{} codes", wanted.len());
}

#[test]
fn entries_agree_with_the_catalog_and_have_both_languages() {
    let d = dictionary();
    for (code, entry) in d["codes"].as_object().expect("codes") {
        let n: u32 = code.parse().unwrap_or_else(|_| panic!("{code} is not a number"));
        let cat = lookup(n).unwrap_or_else(|| panic!("E{n} is not in the error catalog"));
        assert_eq!(entry["slug"].as_str(), Some(cat.slug), "slug of E{n}");
        assert_eq!(entry["retriable"].as_bool(), Some(cat.retriable), "retriable of E{n}");
        assert!(has_texts(entry), "E{n} needs en and zh-CN text");
        if cat.retriable {
            assert!(has_texts(&entry["hint"]), "retriable E{n} needs a hint in en and zh-CN");
        }
    }
}

#[test]
fn every_manager_error_code_variant_is_covered() {
    let d = dictionary();
    for code in 1..10_000u32 {
        if let Some(c) = ManagerErrorCode::from_code(code) {
            assert!(d["codes"].get(c.code().to_string()).is_some(), "{c:?}");
        }
    }
}

#[test]
fn every_sdk_error_kind_has_a_text() {
    let d = dictionary();
    let kinds = d["kinds"].as_object().expect("kinds");
    let e = || Box::new(ManagerError::from_code(6100, "x"));
    let samples = [
        Error::Io(std::sync::Arc::new(std::io::Error::other("x"))),
        Error::Tls("x".into()),
        Error::Protocol("x".into()),
        Error::Timeout("x"),
        Error::Disconnected,
        Error::Closed,
        Error::Config("x".into()),
        Error::LoginRejected(e()),
        Error::Server(e()),
        Error::QueueFull { limit: 20 },
        Error::RetryTimedOut {
            request_id: "r".into(),
            last_error: None,
        },
        Error::Stopped { request_id: "r".into() },
        Error::NotStoppable { request_id: "r".into() },
        Error::UnknownEntry { request_id: "r".into() },
        Error::NotResumable { request_id: "r".into() },
        Error::Decode("x".into()),
        Error::NotWaitingForLogin,
    ];
    for s in &samples {
        let kind = s.kind();
        assert!(
            kinds.get(kind).is_some_and(has_texts),
            "kind {kind} needs en and zh-CN text"
        );
    }
    // The shell's own kinds: no session, outside the shell, and sign-ins refused before they
    // were sent (`bridge::AppError`).
    for own in [
        "not_logged_in",
        "no_shell",
        "shell",
        "connection_invalid",
        "ca_missing",
        "ca_unusable",
        "ca_expired",
    ] {
        assert!(kinds.get(own).is_some_and(has_texts), "kind {own}");
    }
}

#[test]
fn reasons_carried_by_store_and_position_errors_are_described() {
    let d = dictionary();
    let reasons = d["reasons"].as_object().expect("reasons");
    for r in [
        "data_unavailable",
        "data_starting",
        "in_doubt",
        "degraded",
        "not_connected",
        "no_answer",
        "bad_answer",
        "unavailable",
    ] {
        assert!(reasons.get(r).is_some_and(has_texts), "reason {r}");
    }
    for (name, v) in reasons {
        assert!(has_texts(v), "reason {name}");
    }
}

#[test]
fn reasons_of_a_refused_cost_basis_are_described() {
    let d = dictionary();
    let reasons = d["reasons"].as_object().expect("reasons");
    for r in CostBasisReason::ALL {
        let v = reasons
            .get(r.as_str())
            .unwrap_or_else(|| panic!("reason {}", r.as_str()));
        assert!(has_texts(v), "reason {}", r.as_str());
        assert!(
            v["zh-CN"].as_str().is_some_and(|s| s.contains("成本计价")),
            "reason {} names 成本计价",
            r.as_str()
        );
    }
}
