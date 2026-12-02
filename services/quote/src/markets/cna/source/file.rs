//! [`FileBars`]: A-share bars from `{bars_dir}/{symbol}.json`, files in the K-line endpoint's own
//! format (a JSON array of `{day, open, high, low, close, volume}` strings, oldest first; `null`
//! for an unknown symbol). Used where the service must not reach the internet: development,
//! the compose cluster and end-to-end tests.
//!
//! | File | Outcome |
//! |---|---|
//! | missing | the symbol is unknown |
//! | `null` | the symbol is unknown |
//! | `[]`, or no bar ended yet with `follow_clock` | no bars |
//! | not the endpoint's format | a body anomaly |
//! | bars | the newest `datalen` of them |
//!
//! - A file is read again when its modification time or length changes, so a test or an
//!   operator can append bars while the service runs.
//! - With `follow_clock = true` only bars whose end has passed by the service's clock are
//!   returned, so a file holding a whole day "grows" a bar every five minutes.
//! - There is no source clock: completion is judged by the service's clock.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use async_trait::async_trait;
use chrono_tz::Tz;

use super::sina::classify;
use super::{AnomalyKind, BarFetch, CnaBarSource, FetchOutcome, RawBar};
use crate::core::clock::Clock;

/// Modification time and length of a file: its content is read again when they change.
type FileStamp = (Option<SystemTime>, u64);

/// Parsed content of one file.
#[derive(Debug, Clone)]
enum Content {
    Bars(Vec<RawBar>),
    Unknown,
    Empty,
    Bad(String),
}

/// Bars from files.
pub struct FileBars {
    dir: PathBuf,
    follow_clock: bool,
    tz: Tz,
    clock: Clock,
    cache: Mutex<HashMap<String, (FileStamp, Content)>>,
}

impl FileBars {
    /// Files of `dir`; with `follow_clock`, only bars ended by `clock`.
    pub fn new(dir: PathBuf, follow_clock: bool, tz: Tz, clock: Clock) -> Self {
        Self {
            dir,
            follow_clock,
            tz,
            clock,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Directory of the files.
    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    fn content(&self, symbol: &str) -> Result<Content, String> {
        let path = self.dir.join(format!("{symbol}.json"));
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Content::Unknown);
            }
            Err(e) => {
                return Err(format!("{}: {e}", path.display()));
            }
        };
        let key = (meta.modified().ok(), meta.len());
        if let Ok(cache) = self.cache.lock() {
            if let Some((k, c)) = cache.get(symbol) {
                if *k == key {
                    return Ok(c.clone());
                }
            }
        }
        let body = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let content = match classify(200, &body, &[], &self.tz, 0, None) {
            FetchOutcome::Bars { bars, .. } => Content::Bars(bars),
            FetchOutcome::Unknown { .. } => Content::Unknown,
            FetchOutcome::Empty { .. } => Content::Empty,
            FetchOutcome::Anomaly { detail, .. } => Content::Bad(format!("{}: {detail}", path.display())),
        };
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(symbol.to_string(), (key, content.clone()));
        }
        Ok(content)
    }
}

#[async_trait]
impl CnaBarSource for FileBars {
    fn name(&self) -> &'static str {
        "file"
    }

    async fn fetch(&self, req: &BarFetch) -> FetchOutcome {
        let started = Instant::now();
        let content = match self.content(&req.symbol) {
            Ok(c) => c,
            Err(detail) => {
                return FetchOutcome::Anomaly {
                    kind: AnomalyKind::Connect,
                    http_status: 0,
                    detail,
                };
            }
        };
        let bars = match content {
            Content::Unknown => {
                return FetchOutcome::Unknown { http_status: 0 };
            }
            Content::Empty => {
                return FetchOutcome::Empty { http_status: 0 };
            }
            Content::Bad(detail) => {
                return FetchOutcome::Anomaly {
                    kind: AnomalyKind::Body,
                    http_status: 0,
                    detail,
                };
            }
            Content::Bars(b) => b,
        };
        let now = self.clock.now_us();
        let mut bars: Vec<RawBar> = bars
            .into_iter()
            .filter(|b| !self.follow_clock || b.bar_end_us <= now)
            .collect();
        let keep = usize::try_from(req.datalen).unwrap_or(usize::MAX);
        if bars.len() > keep {
            bars.drain(..bars.len() - keep);
        }
        if bars.is_empty() {
            return FetchOutcome::Empty { http_status: 0 };
        }
        let elapsed_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        FetchOutcome::Bars {
            bars,
            http_status: 0,
            elapsed_ms,
            server_now_us: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use kunlun_common::market::Exchange;

    fn tz() -> Tz {
        "Asia/Shanghai".parse().unwrap()
    }

    fn sh(h: u32, m: u32) -> i64 {
        tz().with_ymd_and_hms(2026, 11, 2, h, m, 0)
            .single()
            .unwrap()
            .timestamp_micros()
    }

    fn req(symbol: &str, datalen: u32) -> BarFetch {
        BarFetch {
            symbol: symbol.into(),
            exchange: Exchange::Sse,
            period_s: 300,
            datalen,
            timeout_ms: 5_000,
        }
    }

    const DAY: &str = r#"[{"day":"2026-11-02 09:35:00","open":"10.000","high":"10.100","low":"9.900","close":"10.050","volume":"1000"},
{"day":"2026-11-02 09:40:00","open":"10.050","high":"10.200","low":"10.000","close":"10.100","volume":"2000"},
{"day":"2026-11-02 09:45:00","open":"10.100","high":"10.100","low":"10.000","close":"10.000","volume":"3000"}]"#;

    #[tokio::test]
    async fn files_follow_the_clock_and_are_read_again_when_changed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("600519.json"), DAY).unwrap();
        std::fs::write(dir.path().join("699999.json"), "null").unwrap();
        std::fs::write(dir.path().join("000002.json"), "[]").unwrap();
        std::fs::write(dir.path().join("000003.json"), "<html>").unwrap();
        let now = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(sh(9, 41)));
        let n2 = now.clone();
        let src = FileBars::new(
            dir.path().to_path_buf(),
            true,
            tz(),
            Clock::from_fn(move || n2.load(std::sync::atomic::Ordering::Relaxed)),
        );
        assert_eq!(src.name(), "file");
        match src.fetch(&req("600519", 10)).await {
            FetchOutcome::Bars {
                bars,
                http_status: 0,
                server_now_us: None,
                ..
            } => {
                assert_eq!(
                    bars.iter().map(|b| b.bar_end_us).collect::<Vec<_>>(),
                    vec![sh(9, 35), sh(9, 40)],
                    "09:45 has not ended yet"
                );
            }
            other => panic!("{other:?}"),
        }
        now.store(sh(10, 0), std::sync::atomic::Ordering::Relaxed);
        match src.fetch(&req("600519", 2)).await {
            FetchOutcome::Bars { bars, .. } => assert_eq!(
                bars.iter().map(|b| b.bar_end_us).collect::<Vec<_>>(),
                vec![sh(9, 40), sh(9, 45)],
                "the newest datalen"
            ),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            src.fetch(&req("699999", 3)).await,
            FetchOutcome::Unknown { http_status: 0 }
        );
        assert_eq!(
            src.fetch(&req("601318", 3)).await,
            FetchOutcome::Unknown { http_status: 0 },
            "no file"
        );
        assert_eq!(
            src.fetch(&req("000002", 3)).await,
            FetchOutcome::Empty { http_status: 0 }
        );
        assert!(matches!(
            src.fetch(&req("000003", 3)).await,
            FetchOutcome::Anomaly {
                kind: AnomalyKind::Body,
                ..
            }
        ));
        // Before the first bar ended: no bars.
        now.store(sh(9, 30), std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            src.fetch(&req("600519", 3)).await,
            FetchOutcome::Empty { http_status: 0 }
        );
        // A changed file is read again.
        now.store(sh(10, 0), std::sync::atomic::Ordering::Relaxed);
        std::fs::write(dir.path().join("600519.json"), DAY.replace("\"3000\"", "\"30000\"")).unwrap();
        match src.fetch(&req("600519", 1)).await {
            FetchOutcome::Bars { bars, .. } => assert_eq!(bars[0].volume, 30_000),
            other => panic!("{other:?}"),
        }
        // Without follow_clock every bar is returned.
        let all = FileBars::new(dir.path().to_path_buf(), false, tz(), Clock::from_fn(|| 0));
        assert!(matches!(all.fetch(&req("600519", 10)).await, FetchOutcome::Bars { ref bars, .. } if bars.len() == 3));
        assert_eq!(all.dir(), &dir.path().to_path_buf());
    }
}
