//! The `risk-wal` functions on a real engine directory.

use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::Ccy;
use kunlun_common::risk::RiskMode;

use super::*;
use crate::tool;
use crate::wal;

#[test]
fn inspect_dump_and_truncate() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(&[(Market::CnA, RiskMode::Enforce)]);
    let mut e = open(dir.path(), &cfg);
    let d = day("2026-11-10");
    e.expect_day(d);
    e.on_baseline(&baseline(
        d,
        &[Market::CnA],
        vec![account_row(
            vec![cash(Ccy::CNY, "100000", "0")],
            vec![pos(Market::CnA, "600519", 1000, 1000)],
        )],
    ))
    .unwrap();
    assert_pass(&e.check_new_order(&acct(), &limit_order(1, Market::CnA, "600519", Side::Buy, "10.00", 100)));
    e.apply_report(&acct(), &trade(1, "600519", Side::Buy, 100, "9.99", 1))
        .unwrap();
    let (gen, last) = (e.generation(), e.last_lsn());
    drop(e);

    let report = tool::inspect(dir.path()).unwrap();
    assert!(!report.has_problems());
    let text = report.render();
    assert!(
        text.contains(&format!("snapshot: gen={gen} ")) && text.contains("day=2026-11-10 accounts=1"),
        "{text}"
    );
    assert!(text.contains(&format!("risk-{gen}.wal: gen={gen} records=3")), "{text}");

    let lines = tool::dump(dir.path(), 0).unwrap();
    let names: Vec<&str> = lines.iter().filter_map(|l| l["name"].as_str()).collect();
    assert!(
        names.contains(&"day_started") && names.contains(&"order_held") && names.contains(&"filled"),
        "{names:?}"
    );
    let last_line = lines.last().unwrap();
    assert_eq!(
        (last_line["lsn"].as_u64(), last_line["record"]["order_id"].as_u64()),
        (Some(last), Some(1))
    );
    assert_eq!(tool::dump(dir.path(), last).unwrap().len(), 1);

    let file = wal::wal_path(dir.path(), gen);
    let shown = tool::truncate(&file, last, false).unwrap();
    assert!(
        shown.contains("removes 1 readable record(s)") && shown.contains("nothing changed"),
        "{shown}"
    );
    assert_eq!(wal::scan(&file).unwrap().last_lsn(), Some(last));
    assert!(tool::truncate(&file, last + 5, true).is_err());
    tool::truncate(&file, last, true).unwrap();
    let e = open(dir.path(), &cfg);
    assert_eq!(e.last_lsn(), last - 1);
    assert_eq!(pool(&e, Ccy::CNY).used, amt("1000"));
}
