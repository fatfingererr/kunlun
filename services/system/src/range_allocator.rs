//! Range allocator for order_id (used by account) and reply_seq (used by reply).
//!
//! # Persistence (distribution log)
//!
//! One append-only file per range kind, `{data_dir}/ranges/{kind}-distribution.log`, with one grant per line:
//!
//! ```text
//! <UTC time>,<start>,<end>,<service>
//! ```
//!
//! - **Log before responding:** advance in-memory state and reply only after write and `fsync`
//!   succeed. Every granted range is therefore recorded.
//! - **Recovery:** read the whole file at startup, take the largest `end` from parseable lines,
//!   and begin the next range at `end + 1`. Files do not rotate by date, preventing reuse across
//!   trading days and restarts.
//! - A crash may leave the final line partial. Skip it; the incomplete grant was never returned.
//!
//! Range endpoints are inclusive: `start..=end`.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing::{info, warn};

use crate::config::{RangeSpec, RangesConfig};
use crate::protocol::RangeKind;

/// Allocation error.
#[derive(Debug, thiserror::Error)]
pub enum AllocatorError {
    /// Global range exhausted.
    #[error("{kind} ranges exhausted (next={next}, end={end})")]
    Exhausted {
        /// Range kind.
        kind: &'static str,
        /// Next available start.
        next: u64,
        /// Global end.
        end: u64,
    },
    /// Distribution log I/O failure.
    #[error("distribution log I/O failed path={path}: {source}")]
    Io {
        /// File path.
        path: PathBuf,
        /// Source error.
        source: std::io::Error,
    },
}

/// One distribution-log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistributionEntry {
    /// Allocation time.
    pub timestamp: String,
    /// Inclusive start.
    pub start: u64,
    /// Inclusive end.
    pub end: u64,
    /// Requesting service.
    pub service: String,
}

impl DistributionEntry {
    /// Parse a line, returning `None` for missing fields or invalid numbers.
    pub fn parse(line: &str) -> Option<Self> {
        let mut it = line.trim().splitn(4, ',');
        let timestamp = it.next()?.trim().to_string();
        let start = it.next()?.trim().parse().ok()?;
        let end = it.next()?.trim().parse().ok()?;
        let service = it.next()?.trim().to_string();
        if timestamp.is_empty() || start > end {
            return None;
        }
        Some(Self {
            timestamp,
            start,
            end,
            service,
        })
    }
}

/// Distribution-log filename.
pub fn log_file_name(kind: RangeKind) -> String {
    format!("{}-distribution.log", kind.as_str())
}

struct State {
    next: u64,
    file: File,
}

/// Thread-safe allocator for one range kind.
pub struct RangeAllocator {
    kind: RangeKind,
    spec: RangeSpec,
    path: PathBuf,
    state: Mutex<State>,
}

impl RangeAllocator {
    /// Open or create the distribution log and recover from it.
    pub fn open(kind: RangeKind, spec: RangeSpec, dir: &Path) -> Result<Self, AllocatorError> {
        std::fs::create_dir_all(dir).map_err(|source| AllocatorError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = dir.join(log_file_name(kind));
        let mut next = spec.start;
        let mut lines = 0usize;
        if path.exists() {
            let f = File::open(&path).map_err(|source| AllocatorError::Io {
                path: path.clone(),
                source,
            })?;
            let mut max_end: Option<u64> = None;
            for line in BufReader::new(f).lines() {
                let line = line.map_err(|source| AllocatorError::Io {
                    path: path.clone(),
                    source,
                })?;
                if line.trim().is_empty() {
                    continue;
                }
                match DistributionEntry::parse(&line) {
                    Some(e) => {
                        lines += 1;
                        max_end = Some(max_end.map_or(e.end, |m| m.max(e.end)));
                    }
                    None => warn!("system.range: log.line.skipped kind={} line=\"{line}\"", kind.as_str()),
                }
            }
            if let Some(end) = max_end {
                next = next.max(end.saturating_add(1));
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| AllocatorError::Io {
                path: path.clone(),
                source,
            })?;
        info!(
            "system.range: ready kind={} path=\"{}\" recovered.lines={lines} next={next} end={} block={}",
            kind.as_str(),
            path.display(),
            spec.end,
            spec.block_size
        );
        Ok(Self {
            kind,
            spec,
            path,
            state: Mutex::new(State { next, file }),
        })
    }

    /// Grant an inclusive `(start, end)` range, logging and fsyncing before advancing state.
    pub fn allocate(&self, service: &str) -> Result<(u64, u64), AllocatorError> {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let start = st.next;
        if start > self.spec.end || start == 0 {
            return Err(AllocatorError::Exhausted {
                kind: self.kind.as_str(),
                next: start,
                end: self.spec.end,
            });
        }
        let end = start.saturating_add(self.spec.block_size - 1).min(self.spec.end);
        let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ");
        let service = sanitize(service);
        let line = format!("{ts},{start},{end},{service}\n");
        st.file
            .write_all(line.as_bytes())
            .and_then(|_| st.file.sync_data())
            .map_err(|source| AllocatorError::Io {
                path: self.path.clone(),
                source,
            })?;
        st.next = end.saturating_add(1);
        if end == u64::MAX {
            // Avoid granting the same endpoint again after saturating arithmetic.
            st.next = 0;
        }
        info!(
            "system.range: allocated kind={} svc={service} start={start} end={end} remaining={}",
            self.kind.as_str(),
            self.spec.end.saturating_sub(end)
        );
        Ok((start, end))
    }

    /// Start of the next range, or zero when exhausted.
    pub fn next_start(&self) -> u64 {
        self.state.lock().map(|s| s.next).unwrap_or(0)
    }

    /// Distribution-log path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Range kind.
    pub fn kind(&self) -> RangeKind {
        self.kind
    }
}

fn sanitize(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c == ',' || c.is_control() { '_' } else { c })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

/// All range allocators.
pub struct Allocators {
    order_id: RangeAllocator,
    reply_seq: RangeAllocator,
}

impl Allocators {
    /// Open distribution logs under `{data_dir}/ranges/` from configuration.
    pub fn open(cfg: &RangesConfig, data_dir: &Path) -> Result<Self, AllocatorError> {
        let dir = data_dir.join("ranges");
        Ok(Self {
            order_id: RangeAllocator::open(RangeKind::OrderId, cfg.spec(RangeKind::OrderId), &dir)?,
            reply_seq: RangeAllocator::open(RangeKind::ReplySeq, cfg.spec(RangeKind::ReplySeq), &dir)?,
        })
    }

    /// Get the allocator for a range kind.
    pub fn get(&self, kind: RangeKind) -> &RangeAllocator {
        match kind {
            RangeKind::OrderId => &self.order_id,
            RangeKind::ReplySeq => &self.reply_seq,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RangeConfig;

    fn spec(start: u64, end: u64, block: u64) -> RangeSpec {
        RangeSpec {
            start,
            end,
            block_size: block,
        }
    }

    #[test]
    fn consecutive_blocks_without_overlap() {
        let dir = tempfile::tempdir().unwrap();
        let a = RangeAllocator::open(RangeKind::OrderId, spec(1, 1_000, 100), dir.path()).unwrap();
        assert_eq!(a.allocate("kunlun-account").unwrap(), (1, 100));
        assert_eq!(a.allocate("kunlun-account").unwrap(), (101, 200));
        assert_eq!(a.next_start(), 201);
    }

    #[test]
    fn restart_never_reissues() {
        let dir = tempfile::tempdir().unwrap();
        {
            let a = RangeAllocator::open(RangeKind::ReplySeq, spec(1, 10_000, 1_000), dir.path()).unwrap();
            a.allocate("kunlun-reply").unwrap();
            a.allocate("kunlun-reply").unwrap();
        }
        let a = RangeAllocator::open(RangeKind::ReplySeq, spec(1, 10_000, 1_000), dir.path()).unwrap();
        assert_eq!(a.allocate("kunlun-reply").unwrap(), (2_001, 3_000));
        let text = std::fs::read_to_string(a.path()).unwrap();
        let entries: Vec<_> = text.lines().filter_map(DistributionEntry::parse).collect();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[2].service, "kunlun-reply");
    }

    #[test]
    fn last_block_is_capped_then_exhausted() {
        let dir = tempfile::tempdir().unwrap();
        let a = RangeAllocator::open(RangeKind::OrderId, spec(1, 150, 100), dir.path()).unwrap();
        assert_eq!(a.allocate("x").unwrap(), (1, 100));
        assert_eq!(a.allocate("x").unwrap(), (101, 150));
        assert!(matches!(a.allocate("x"), Err(AllocatorError::Exhausted { .. })));
    }

    #[test]
    fn torn_last_line_and_garbage_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(log_file_name(RangeKind::OrderId));
        std::fs::write(&path, "t,1,100,a\nt,101,200,a\ngarbage\nt,201,30").unwrap();
        let a = RangeAllocator::open(RangeKind::OrderId, spec(1, 10_000, 100), dir.path()).unwrap();
        // The third line is unparseable and the final line is incomplete, so resume at 201.
        assert_eq!(a.allocate("b").unwrap(), (201, 300));
    }

    #[test]
    fn raising_configured_start_is_respected() {
        let dir = tempfile::tempdir().unwrap();
        {
            let a = RangeAllocator::open(RangeKind::OrderId, spec(1, 10_000, 100), dir.path()).unwrap();
            a.allocate("x").unwrap();
        }
        let a = RangeAllocator::open(RangeKind::OrderId, spec(5_000, 10_000, 100), dir.path()).unwrap();
        assert_eq!(a.allocate("x").unwrap(), (5_000, 5_099));
    }

    #[test]
    fn service_name_is_sanitized() {
        assert_eq!(sanitize("a,b\nc"), "a_b_c");
        assert_eq!(sanitize(""), "unknown");
        assert_eq!(DistributionEntry::parse("t,5,3,x"), None);
    }

    #[test]
    fn allocators_use_separate_files() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = RangesConfig {
            order_id: RangeConfig {
                block_size: Some(10),
                ..RangeConfig::default()
            },
            reply_seq: RangeConfig {
                block_size: Some(20),
                ..RangeConfig::default()
            },
        };
        let all = Allocators::open(&cfg, dir.path()).unwrap();
        assert_eq!(all.get(RangeKind::OrderId).allocate("a").unwrap(), (1, 10));
        assert_eq!(all.get(RangeKind::ReplySeq).allocate("r").unwrap(), (1, 20));
        assert!(dir.path().join("ranges").join("order_id-distribution.log").exists());
        assert!(dir.path().join("ranges").join("reply_seq-distribution.log").exists());
    }

    #[test]
    fn concurrent_allocation_has_no_overlap() {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let a = Arc::new(RangeAllocator::open(RangeKind::OrderId, spec(1, 1_000_000, 1_000), dir.path()).unwrap());
        let mut hs = Vec::new();
        for t in 0..8 {
            let a = a.clone();
            hs.push(std::thread::spawn(move || {
                (0..10)
                    .map(|_| a.allocate(&format!("t{t}")).unwrap())
                    .collect::<Vec<_>>()
            }));
        }
        let mut all: Vec<(u64, u64)> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
        all.sort();
        for w in all.windows(2) {
            assert!(w[1].0 > w[0].1);
        }
        assert_eq!(all.len(), 80);
    }
}
