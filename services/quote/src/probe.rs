//! `kunlun-quote --probe-only`: one request to every source of the configured A-share chain (the
//! primary, then each fallback in rank order), each with its own request timeout; each answer's
//! classification and latency printed, then exit. A start-up self-check of the sources and the
//! network path that does not touch subscriptions.
//!
//! ```text
//! kunlun-quote probe: source=tencent symbol=600519 exchange=sse datalen=3 endpoint="https://..." role=primary rank=0
//! kunlun-quote probe: outcome=ok http=200 elapsed.ms=231 bars=3 source_clock=2026-11-03T02:36:40Z skew.ms=49000
//! kunlun-quote probe: bar end=2026-11-03 10:35:00 open=1700.00 high=1711.00 low=1699.50 close=1710.00 volume=300 final=true
//! kunlun-quote probe: source=eastmoney symbol=600519 exchange=sse datalen=3 endpoint="https://..." role=fallback rank=1
//! kunlun-quote probe: outcome=anomaly kind=connect http=0 elapsed.ms=1203 detail="..."
//! kunlun-quote probe: source=sina symbol=600519 exchange=sse datalen=3 endpoint="https://..." role=fallback rank=2
//! kunlun-quote probe: outcome=ok ...
//! ```
//!
//! The symbol is `--symbol`, else the first watchlist symbol, else the first A-share instrument of
//! the instrument file, else `600519`. The exit code is 0 when bars came back from every source
//! probed and 5 otherwise.

use std::time::Instant;

use chrono::{DateTime, Utc};
use kunlun_common::market::Exchange;

use crate::app::{build_source, QuoteError};
use crate::config::{QuoteConfig, SourceKind};
use crate::core::clock::Clock;
use crate::markets::cna::schedule::regular_datalen;
use crate::markets::cna::source::{clock_now, normalize, AnomalyKind, BarFetch, BarRules, FetchOutcome};
use crate::markets::cna::{role_name, CnaInstruments};

/// Symbol used when nothing else names one.
pub const DEFAULT_SYMBOL: &str = "600519";

/// Result of a probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    /// Printed lines.
    pub lines: Vec<String>,
    /// Whether bars came back from every source probed.
    pub ok: bool,
}

/// The symbol to probe.
pub fn probe_symbol(cfg: &QuoteConfig, given: Option<&str>, instruments: &CnaInstruments) -> String {
    given
        .map(str::to_string)
        .or_else(|| cfg.markets.cna.watchlist.first().cloned())
        .or_else(|| instruments.first())
        .unwrap_or_else(|| DEFAULT_SYMBOL.to_string())
}

/// Send one request to every source of the chain, in rank order, and describe the answers.
pub async fn probe(cfg: &QuoteConfig, symbol: Option<&str>, clock: &Clock) -> Result<ProbeReport, QuoteError> {
    let cna = &cfg.markets.cna;
    let params = cna.market_params();
    let instruments = CnaInstruments::load(cfg.instruments_path().as_deref(), &params).map_err(QuoteError::Config)?;
    let symbol = probe_symbol(cfg, symbol, &instruments);
    let (exchange, scale) = instruments
        .resolve(&symbol)
        .map_err(|v| QuoteError::Config(format!("symbol {symbol:?} is not an A-share symbol ({v:?})")))?;
    let mut report = ProbeReport {
        lines: Vec::new(),
        ok: true,
    };
    for (rank, kind) in cna.source.kinds().into_iter().enumerate() {
        let (lines, ok) = probe_one(cfg, kind, rank, &symbol, exchange, scale, clock).await?;
        report.lines.extend(lines);
        report.ok &= ok;
    }
    Ok(report)
}

/// One request to the source of `kind` at `rank` in the chain; the lines and whether bars came
/// back.
async fn probe_one(
    cfg: &QuoteConfig,
    kind: SourceKind,
    rank: usize,
    symbol: &str,
    exchange: Exchange,
    scale: u8,
    clock: &Clock,
) -> Result<(Vec<String>, bool), QuoteError> {
    let cna = &cfg.markets.cna;
    let rules = BarRules::of(cna, scale).map_err(QuoteError::Config)?;
    let tz = rules.tz;
    let (source, label) = build_source(cfg, kind, clock)?;
    let datalen = regular_datalen(cna.schedule.cycle_s, cna.schedule.bar_period_s);
    let endpoint = cna.source.endpoint(kind).map_or(label, |(url, _)| url.to_string());
    let mut lines = vec![format!(
        "kunlun-quote probe: source={} symbol={symbol} exchange={} datalen={datalen} endpoint=\"{endpoint}\" role={} rank={rank}",
        source.name(),
        exchange.as_str(),
        role_name(rank)
    )];
    let req = BarFetch {
        symbol: symbol.to_string(),
        exchange,
        period_s: cna.schedule.bar_period_s,
        datalen,
        timeout_ms: cna.source.timeout_of(kind),
    };
    let started = Instant::now();
    let outcome = source.fetch(&req).await;
    let elapsed = started.elapsed().as_millis();
    let now = clock.now_us();
    let ok = matches!(outcome, FetchOutcome::Bars { .. });
    match outcome {
        FetchOutcome::Bars { bars, http_status, server_now_us, .. } => {
            let (judge, skew) = clock_now(server_now_us, now);
            let source_clock = server_now_us
                .and_then(DateTime::<Utc>::from_timestamp_micros)
                .map_or_else(|| "-".to_string(), |t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            lines.push(
                format!(
                    "kunlun-quote probe: outcome=ok http={http_status} elapsed.ms={elapsed} bars={} source_clock={source_clock} skew.ms={}",
                    bars.len(),
                    skew.map_or_else(|| "-".to_string(), |s| s.to_string())
                )
            );
            for raw in &bars {
                let end = DateTime::<Utc>::from_timestamp_micros(raw.bar_end_us).map(|t| t.with_timezone(&tz).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
                match normalize(raw, &rules, judge) {
                    Ok(n) =>
                        lines.push(
                            format!(
                                "kunlun-quote probe: bar end={end} open={} high={} low={} close={} volume={} final={}",
                                n.bar.open,
                                n.bar.high,
                                n.bar.low,
                                n.bar.close,
                                n.bar.volume,
                                n.bar.is_final
                            )
                        ),
                    Err(e) => lines.push(format!("kunlun-quote probe: bar end={end} rejected={} detail=\"{e:?}\"", e.reason())),
                }
            }
        }
        FetchOutcome::Unknown { http_status } => lines.push(format!("kunlun-quote probe: outcome=unknown http={http_status} elapsed.ms={elapsed} hint=\"the source does not know {symbol}\"")),
        FetchOutcome::Empty { http_status } => lines.push(format!("kunlun-quote probe: outcome=empty http={http_status} elapsed.ms={elapsed}")),
        FetchOutcome::Anomaly { kind, http_status, detail } =>
            lines.push(
                format!(
                    "kunlun-quote probe: outcome={} kind={} http={http_status} elapsed.ms={elapsed} detail=\"{}\"",
                    if matches!(kind, AnomalyKind::Blocked(_)) { "blocked" } else { "anomaly" },
                    kind.as_str(),
                    detail.replace('"', "'")
                )
            ),
    }
    Ok((lines, ok))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[tokio::test]
    async fn probes_the_file_source() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = QuoteConfig {
            base_dir: dir.path().to_path_buf(),
            ..QuoteConfig::default()
        };
        cfg.markets.cna.source.kind = SourceKind::File;
        cfg.markets.cna.source.bars_dir = "bars".into();
        std::fs::create_dir_all(dir.path().join("bars")).unwrap();
        std::fs::write(
            dir.path().join("bars").join("600519.json"),
            r#"[{"day":"2026-11-02 09:35:00","open":"1700.000","high":"1711.000","low":"1699.500","close":"1710.000","volume":"300"}]"#
        ).unwrap();
        let tz: chrono_tz::Tz = "Asia/Shanghai".parse().unwrap();
        let now = tz
            .with_ymd_and_hms(2026, 11, 2, 10, 0, 0)
            .single()
            .unwrap()
            .timestamp_micros();
        let clock = Clock::from_fn(move || now);
        let r = probe(&cfg, None, &clock).await.unwrap();
        assert!(r.ok, "{:?}", r.lines);
        assert!(
            r.lines[0].contains("source=file symbol=600519 exchange=sse datalen=3"),
            "{:?}",
            r.lines
        );
        assert!(r.lines[0].ends_with("role=primary rank=0"), "{:?}", r.lines);
        assert!(
            r.lines[1].starts_with("kunlun-quote probe: outcome=ok http=0"),
            "{:?}",
            r.lines
        );
        assert_eq!(r.lines[2], "kunlun-quote probe: bar end=2026-11-02 09:35:00 open=1700.00 high=1711.00 low=1699.50 close=1710.00 volume=300 final=true");
        assert_eq!(r.lines.len(), 3, "no fallback configured");
        let r = probe(&cfg, Some("000001"), &clock).await.unwrap();
        assert!(!r.ok && r.lines[1].contains("outcome=unknown"), "{:?}", r.lines);
        assert!(probe(&cfg, Some("EURUSD"), &clock).await.is_err());
        cfg.markets.cna.watchlist = vec!["601318".into()];
        assert_eq!(probe_symbol(&cfg, None, &CnaInstruments::default()), "601318");
        // A scripted source cannot be built from the configuration.
        cfg.markets.cna.source.fallback = vec![SourceKind::Scripted];
        assert_eq!(probe(&cfg, Some("600519"), &clock).await.unwrap_err().exit_code(), 2);
    }
}
