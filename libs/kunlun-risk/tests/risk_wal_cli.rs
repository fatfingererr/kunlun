//! The `risk-wal` binary on an engine directory.

use std::process::Command;

use kunlun_risk::{Engine, RiskConfig};

fn risk_wal(args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_risk-wal"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
fn inspect_dump_truncate_and_usage() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = RiskConfig {
        wal_prealloc_mb: 1,
        ..RiskConfig::default()
    };
    let gen = Engine::open(dir.path(), &cfg).unwrap().generation();
    let path = dir.path().to_str().unwrap();

    let (code, out) = risk_wal(&["inspect", path]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("snapshot: gen={gen} last_lsn=0")), "{out}");

    let (code, out) = risk_wal(&["dump", path]);
    assert_eq!(code, 0);
    let first: serde_json::Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(first["name"], "checkpoint");

    let file = dir.path().join(format!("risk-{gen}.wal"));
    let (code, out) = risk_wal(&["truncate", file.to_str().unwrap(), "--at", "0"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("removes 1 readable record(s)") && out.contains("nothing changed"),
        "{out}"
    );
    let (code, _) = risk_wal(&["truncate", file.to_str().unwrap(), "--at", "9", "--yes"]);
    assert_eq!(code, 1);
    let (code, _) = risk_wal(&["truncate", file.to_str().unwrap()]);
    assert_eq!(code, 2);
}
