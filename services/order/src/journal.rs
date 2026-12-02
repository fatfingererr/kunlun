//! Daily append-only journal of accepted inbound commands, sent reports, and reply acknowledgment progress.
//!
//! # Files
//!
//! `{data_dir}/{fx|cna}/{YYYYMMDD}.journal`: one directory per market, rotated by that market's
//! trading day ([`MarketParams::trading_date`], including its rollover time).
//!
//! ```text
//! Header  [8B "KLORDJ01"][u8 market][u32 LE yyyymmdd]
//! Record  [u32 LE len][u8 kind][u64 LE ts_us][body][u32 LE crc32(kind..body)]
//!   0x01 Accepted  body = [u8 market][u8 exchange 0/1/2][K5 OrderRequest bytes]
//!   0x02 Report    body = [u64 LE report_id][FIX 4.4 bytes including 34, 43, 52]
//!   0x03 Acked     body = [u32 LE yyyymmdd][u64 LE up_to_report_id]
//! ```
//!
//! A length or CRC mismatch indicates a partial tail write. Replay stops at the last complete
//! record and truncates the file there so subsequent writes start at a clean boundary.
//!
//! # Write order and durability
//!
//! - Journal and persist each report with group commit before sending it over K6a. Sequence 34
//!   and ExecID continue after restart without reuse.
//! - Writes use `BufWriter`; [`Journal::flush`] passes bytes to the OS, while [`Journal::commit`]
//!   fsyncs on a blocking thread. The lock is held only for the memory copy.
//!
//! # Daily state ([`DayState`])
//!
//! Counters for 34, ExecID, and report_id follow the file: they reset on rollover and are
//! restored from the current day's file at startup.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::{Datelike, NaiveDate};
use kunlun_common::engine::EngineOutput;
use kunlun_common::fix_protocol::dialect::{self, DecodedReport, ValidatedReport};
use kunlun_common::market::{Exchange, Market, MarketParams, Venue};
use kunlun_common::wire::order::OrderRequest;
use kunlun_sim_core::Clock;
use parking_lot::Mutex;
use tracing::{error, info, warn};

use crate::report::encode_fix::MsgSeqAllocator;
use crate::report::exec_id::ExecIdAllocator;

/// File header magic.
pub const FILE_MAGIC: &[u8; 8] = b"KLORDJ01";
const HEADER_LEN: usize = 8 + 1 + 4;
const KIND_ACCEPTED: u8 = 0x01;
const KIND_REPORT: u8 = 0x02;
const KIND_ACKED: u8 = 0x03;
/// Maximum record size used to detect a corrupt length field.
const MAX_RECORD_LEN: u32 = 16 * 1024 * 1024;

/// Journal record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalRecord {
    /// Accepted K5 command.
    Accepted {
        /// Execution venue, or the original order's venue for cancel/replace.
        venue: Venue,
        /// Original request.
        request: OrderRequest,
    },
    /// Sent report.
    Report {
        /// Report ID within this market and day, starting at one.
        report_id: u64,
        /// FIX payload.
        fix: Vec<u8>,
    },
    /// Reply acknowledgment progress: reply processed reports through `report_id <= up_to` for this day.
    Acked {
        /// Trading day.
        date: NaiveDate,
        /// Highest acknowledged report ID.
        up_to: u64,
    },
}

fn date_to_u32(d: NaiveDate) -> u32 {
    (d.year() as u32) * 10_000 + d.month() * 100 + d.day()
}

fn date_from_u32(v: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt((v / 10_000) as i32, (v / 100) % 100, v % 100)
}

fn exchange_code(e: Option<Exchange>) -> u8 {
    match e {
        None => 0,
        Some(Exchange::Sse) => 1,
        Some(Exchange::Szse) => 2,
    }
}

fn exchange_from_code(v: u8) -> Option<Option<Exchange>> {
    match v {
        0 => Some(None),
        1 => Some(Some(Exchange::Sse)),
        2 => Some(Some(Exchange::Szse)),
        _ => None,
    }
}

impl JournalRecord {
    /// Encode a complete record, including length and CRC.
    pub fn encode(&self, ts_us: i64) -> Vec<u8> {
        let (kind, body) = match self {
            JournalRecord::Accepted { venue, request } => {
                let mut b = vec![venue.market.as_u8(), exchange_code(venue.exchange)];
                b.extend_from_slice(&request.encode().unwrap_or_default());
                (KIND_ACCEPTED, b)
            }
            JournalRecord::Report { report_id, fix } => {
                let mut b = report_id.to_le_bytes().to_vec();
                b.extend_from_slice(fix);
                (KIND_REPORT, b)
            }
            JournalRecord::Acked { date, up_to } => {
                let mut b = date_to_u32(*date).to_le_bytes().to_vec();
                b.extend_from_slice(&up_to.to_le_bytes());
                (KIND_ACKED, b)
            }
        };
        let len = (1 + 8 + body.len()) as u32;
        let mut out = Vec::with_capacity(4 + len as usize + 4);
        out.extend_from_slice(&len.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&ts_us.to_le_bytes());
        out.extend_from_slice(&body);
        let crc = crc32fast::hash(&out[4..]);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    fn decode_body(kind: u8, body: &[u8]) -> Option<Self> {
        match kind {
            KIND_ACCEPTED => {
                if body.len() < 3 {
                    return None;
                }
                let market = Market::from_u8(body[0])?;
                let exchange = exchange_from_code(body[1])?;
                let request = OrderRequest::decode(&body[2..]).ok()?;
                Some(JournalRecord::Accepted {
                    venue: Venue { market, exchange },
                    request,
                })
            }
            KIND_REPORT => {
                if body.len() < 8 {
                    return None;
                }
                let report_id = u64::from_le_bytes(body[..8].try_into().ok()?);
                Some(JournalRecord::Report {
                    report_id,
                    fix: body[8..].to_vec(),
                })
            }
            KIND_ACKED => {
                if body.len() != 12 {
                    return None;
                }
                let date = date_from_u32(u32::from_le_bytes(body[..4].try_into().ok()?))?;
                let up_to = u64::from_le_bytes(body[4..12].try_into().ok()?);
                Some(JournalRecord::Acked { date, up_to })
            }
            _ => None,
        }
    }
}

/// Decode complete records from a buffer and return the records and end of the last complete one.
pub fn decode_records(buf: &[u8]) -> (Vec<(i64, JournalRecord)>, usize) {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while buf.len() - pos >= 4 {
        let len = u32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]);
        if !(9..=MAX_RECORD_LEN).contains(&len) {
            break;
        }
        let end = pos + 4 + len as usize + 4;
        if end > buf.len() {
            break;
        }
        let payload = &buf[pos + 4..pos + 4 + len as usize];
        let crc = u32::from_le_bytes([buf[end - 4], buf[end - 3], buf[end - 2], buf[end - 1]]);
        if crc32fast::hash(payload) != crc {
            break;
        }
        let kind = payload[0];
        let ts_us = i64::from_le_bytes(payload[1..9].try_into().unwrap_or([0; 8]));
        match JournalRecord::decode_body(kind, &payload[9..]) {
            Some(rec) => out.push((ts_us, rec)),
            None => {
                break;
            }
        }
        pos = end;
    }
    (out, pos)
}

/// Allocation state for one market and trading day.
#[derive(Debug, Clone)]
pub struct DayState {
    /// Trading day.
    pub date: NaiveDate,
    /// ExecID
    pub exec_ids: ExecIdAllocator,
    /// Tag 34
    pub seq: MsgSeqAllocator,
    /// Last allocated report ID.
    pub last_report_id: u64,
    /// Highest report ID acknowledged by reply.
    pub acked_up_to: u64,
}

impl DayState {
    fn new(market: Market, date: NaiveDate) -> Self {
        Self {
            date,
            exec_ids: ExecIdAllocator::new(market, date),
            seq: MsgSeqAllocator::new(),
            last_report_id: 0,
            acked_up_to: 0,
        }
    }
}

/// Report recovered by replay.
#[derive(Debug, Clone)]
pub struct ReplayedReport {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub date: NaiveDate,
    /// Report ID.
    pub report_id: u64,
    /// Raw FIX.
    pub fix: Vec<u8>,
    /// Time the record was written (UTC unix microseconds).
    pub ts_us: i64,
    /// Dialect summary, including 49, 56, and 34.
    pub validated: ValidatedReport,
    /// Recovered engine output.
    pub output: EngineOutput,
}

/// Event recovered by replay, in write order.
#[derive(Debug, Clone)]
pub enum ReplayItem {
    /// Accepted command.
    Accepted {
        /// Execution venue.
        venue: Venue,
        /// Request.
        request: OrderRequest,
        /// Acceptance time: when the record was written (UTC unix microseconds).
        ts_us: i64,
    },
    /// Sent report.
    Report(Box<ReplayedReport>),
}

impl ReplayItem {
    /// Time the record was written (UTC unix microseconds).
    pub fn ts_us(&self) -> i64 {
        match self {
            ReplayItem::Accepted { ts_us, .. } => *ts_us,
            ReplayItem::Report(r) => r.ts_us,
        }
    }
}

/// Replay result for one market.
#[derive(Debug, Clone)]
pub struct MarketReplay {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub date: NaiveDate,
    /// Events in write order.
    pub items: Vec<ReplayItem>,
    /// Highest report ID acknowledged by reply.
    pub acked_up_to: u64,
    /// Length of the truncated corrupt tail.
    pub truncated_bytes: u64,
}

impl MarketReplay {
    /// Reports not acknowledged by reply, sorted by ID.
    pub fn unacked(&self) -> Vec<&ReplayedReport> {
        let mut v: Vec<&ReplayedReport> = self
            .items
            .iter()
            .filter_map(|i| match i {
                ReplayItem::Report(r) if r.report_id > self.acked_up_to => Some(r.as_ref()),
                _ => None,
            })
            .collect();
        v.sort_by_key(|r| r.report_id);
        v
    }

    /// Report count.
    pub fn report_count(&self) -> usize {
        self.items.iter().filter(|i| matches!(i, ReplayItem::Report(_))).count()
    }
}

/// Result of writing a report.
#[derive(Debug, Clone)]
pub struct AppendedReport {
    /// Trading day.
    pub date: NaiveDate,
    /// Report ID.
    pub report_id: u64,
    /// FIX payload.
    pub fix: Vec<u8>,
    /// Whether journaled; on write failure, the allocated report is still returned for caller handling.
    pub persisted: bool,
}

struct MarketJournal {
    market: Market,
    params: MarketParams,
    dir: PathBuf,
    writer: BufWriter<File>,
    sync_handle: Arc<File>,
    day: DayState,
}

/// Open or create one market's trading-day file and replay it.
fn open_day(dir: &Path, market: Market, date: NaiveDate) -> io::Result<(File, DayState, MarketReplay)> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.journal", date.format("%Y%m%d")));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let mut day = DayState::new(market, date);
    let mut replay = MarketReplay {
        market,
        date,
        items: Vec::new(),
        acked_up_to: 0,
        truncated_bytes: 0,
    };

    if buf.is_empty() {
        let mut header = Vec::with_capacity(HEADER_LEN);
        header.extend_from_slice(FILE_MAGIC);
        header.push(market.as_u8());
        header.extend_from_slice(&date_to_u32(date).to_le_bytes());
        file.write_all(&header)?;
        file.sync_all()?;
        return Ok((file, day, replay));
    }
    if buf.len() < HEADER_LEN || &buf[..8] != FILE_MAGIC || buf[8] != market.as_u8() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("journal {} header mismatch", path.display()),
        ));
    }
    let (records, good) = decode_records(&buf[HEADER_LEN..]);
    let good_len = HEADER_LEN + good;
    if good_len < buf.len() {
        replay.truncated_bytes = (buf.len() - good_len) as u64;
        warn!(
            "order.journal: tail.truncated market={market} path=\"{}\" bytes={}",
            path.display(),
            replay.truncated_bytes
        );
        file.set_len(good_len as u64)?;
    }
    file.seek(SeekFrom::End(0))?;

    for (ts_us, rec) in records {
        match rec {
            JournalRecord::Accepted { venue, request } => {
                replay.items.push(ReplayItem::Accepted { venue, request, ts_us })
            }
            JournalRecord::Report { report_id, fix } => {
                day.last_report_id = day.last_report_id.max(report_id);
                match dialect::decode_report(&fix) {
                    Ok((validated, decoded)) => {
                        day.seq.observe(
                            &validated.sender_comp_id,
                            &validated.target_comp_id,
                            validated.msg_seq_num,
                        );
                        if let Some(exec_id) = &validated.exec_id {
                            day.exec_ids.observe(exec_id);
                        }
                        let output = match decoded {
                            DecodedReport::Exec(er) => EngineOutput::Exec(er),
                            DecodedReport::CancelReject(cr) => EngineOutput::CancelReject(cr),
                        };
                        replay.items.push(ReplayItem::Report(Box::new(ReplayedReport {
                            market,
                            date,
                            report_id,
                            fix,
                            ts_us,
                            validated,
                            output,
                        })));
                    }
                    Err(e) => {
                        // Still recover 34 to prevent sequence reuse.
                        if let Ok(v) = dialect::validate_report(&fix) {
                            day.seq.observe(&v.sender_comp_id, &v.target_comp_id, v.msg_seq_num);
                        }
                        warn!("order.journal: report.undecodable market={market} report.id={report_id} err=\"{e}\"");
                    }
                }
            }
            JournalRecord::Acked { date: d, up_to } => {
                if d == date && up_to > day.acked_up_to {
                    day.acked_up_to = up_to;
                }
            }
        }
    }
    replay.acked_up_to = day.acked_up_to;
    Ok((file, day, replay))
}

/// Count unacknowledged reports in the previous trading-day file for logging only; do not resend.
fn previous_day_unacked(dir: &Path, market: Market, today: NaiveDate) -> Option<(NaiveDate, usize)> {
    let mut latest: Option<NaiveDate> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_suffix(".journal") else {
            continue;
        };
        let Ok(d) = NaiveDate::parse_from_str(stem, "%Y%m%d") else {
            continue;
        };
        if d < today && latest.is_none_or(|l| d > l) {
            latest = Some(d);
        }
    }
    let date = latest?;
    let buf = std::fs::read(dir.join(format!("{}.journal", date.format("%Y%m%d")))).ok()?;
    if buf.len() < HEADER_LEN || &buf[..8] != FILE_MAGIC || buf[8] != market.as_u8() {
        return None;
    }
    let (records, _) = decode_records(&buf[HEADER_LEN..]);
    let mut acked = 0;
    let mut ids = Vec::new();
    for (_, r) in records {
        match r {
            JournalRecord::Report { report_id, .. } => ids.push(report_id),
            JournalRecord::Acked { date: d, up_to } if d == date => {
                acked = acked.max(up_to);
            }
            _ => {}
        }
    }
    Some((date, ids.into_iter().filter(|id| *id > acked).count()))
}

/// Journals by market.
pub struct Journal {
    markets: BTreeMap<Market, Mutex<MarketJournal>>,
    clock: Clock,
    fsync: bool,
    dirty: AtomicBool,
}

impl Journal {
    /// Open and replay each market's current-day journal.
    pub fn open(
        data_dir: &Path,
        markets: &[(Market, MarketParams)],
        clock: Clock,
        fsync: bool,
    ) -> io::Result<(Self, Vec<MarketReplay>)> {
        let mut map = BTreeMap::new();
        let mut replays = Vec::new();
        let now = clock();
        for (market, params) in markets {
            let date = params
                .trading_date(now)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
            let dir = data_dir.join(market.as_str());
            let (file, day, replay) = open_day(&dir, *market, date)?;
            if let Some((prev, n)) = previous_day_unacked(&dir, *market, date) {
                if n > 0 {
                    warn!("order.journal: previous.day.unacked market={market} date={prev} n={n} rsn=\"not resent across trading days\"");
                }
            }
            info!(
                "order.journal: open market={market} date={date} reports={} acked.up.to={} last.report.id={}",
                replay.report_count(),
                day.acked_up_to,
                day.last_report_id
            );
            let sync_handle = Arc::new(file.try_clone()?);
            map.insert(
                *market,
                Mutex::new(MarketJournal {
                    market: *market,
                    params: params.clone(),
                    dir,
                    writer: BufWriter::with_capacity(64 * 1024, file),
                    sync_handle,
                    day,
                }),
            );
            replays.push(replay);
        }
        Ok((
            Self {
                markets: map,
                clock,
                fsync,
                dirty: AtomicBool::new(false),
            },
            replays,
        ))
    }

    /// File path for a market and trading day.
    pub fn path_for(data_dir: &Path, market: Market, date: NaiveDate) -> PathBuf {
        data_dir
            .join(market.as_str())
            .join(format!("{}.journal", date.format("%Y%m%d")))
    }

    fn market(&self, market: Market) -> io::Result<&Mutex<MarketJournal>> {
        self.markets.get(&market).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("journal is not open for market {market}"),
            )
        })
    }

    /// Rotate files when the trading day advances, never moving backward.
    fn ensure_day(&self, mj: &mut MarketJournal) -> io::Result<()> {
        let Ok(date) = mj.params.trading_date((self.clock)()) else {
            return Ok(());
        };
        if date <= mj.day.date {
            return Ok(());
        }
        mj.writer.flush()?;
        if self.fsync {
            mj.sync_handle.sync_data()?;
        }
        let (file, day, replay) = open_day(&mj.dir, mj.market, date)?;
        if !replay.items.is_empty() {
            warn!(
                "order.journal: rotate.target.not.empty market={} date={date} items={}",
                mj.market,
                replay.items.len()
            );
        }
        info!(
            "order.journal: rotate market={} from={} to={date}",
            mj.market, mj.day.date
        );
        mj.sync_handle = Arc::new(file.try_clone()?);
        mj.writer = BufWriter::with_capacity(64 * 1024, file);
        mj.day = day;
        Ok(())
    }

    /// Write a record stamped with the current time; returns the stamp.
    fn write(&self, mj: &mut MarketJournal, rec: &JournalRecord) -> io::Result<i64> {
        let ts = (self.clock)().timestamp_micros();
        mj.writer.write_all(&rec.encode(ts))?;
        self.dirty.store(true, Ordering::Release);
        Ok(ts)
    }

    /// Record an accepted command; returns its acceptance time (UTC unix microseconds), which a
    /// replay of the journal gives back.
    pub fn append_accepted(&self, venue: Venue, request: &OrderRequest) -> io::Result<i64> {
        let mut mj = self.market(venue.market)?.lock();
        self.ensure_day(&mut mj)?;
        self.write(
            &mut mj,
            &JournalRecord::Accepted {
                venue,
                request: request.clone(),
            },
        )
    }

    /// Allocate report_id, build FIX with `build` (which may allocate 34 and ExecID), write, and return it.
    ///
    /// Return `Err` only if the market is unopened. Log rollover or write failures and still
    /// return the report with `persisted = false`; allocated 34 and ExecID are not reused in this process.
    pub fn append_report<F>(&self, market: Market, build: F) -> io::Result<AppendedReport>
    where
        F: FnOnce(&mut DayState) -> Vec<u8>,
    {
        let mut mj = self.market(market)?.lock();
        if let Err(e) = self.ensure_day(&mut mj) {
            error!("order.journal: rotate.failed market={market} err=\"{e}\"");
        }
        mj.day.last_report_id += 1;
        let report_id = mj.day.last_report_id;
        let fix = build(&mut mj.day);
        let date = mj.day.date;
        let persisted = match self.write(
            &mut mj,
            &JournalRecord::Report {
                report_id,
                fix: fix.clone(),
            },
        ) {
            Ok(_) => true,
            Err(e) => {
                error!("order.journal: report.write.failed market={market} report.id={report_id} err=\"{e}\"");
                false
            }
        };
        Ok(AppendedReport {
            date,
            report_id,
            fix,
            persisted,
        })
    }

    /// Record reply acknowledgment progress, skipping days other than the current file's day.
    pub fn append_acked(&self, market: Market, date: NaiveDate, up_to: u64) -> io::Result<()> {
        let mut mj = self.market(market)?.lock();
        if date != mj.day.date || up_to <= mj.day.acked_up_to {
            return Ok(());
        }
        mj.day.acked_up_to = up_to;
        self.write(&mut mj, &JournalRecord::Acked { date, up_to }).map(|_| ())
    }

    /// Current (trading day, last report ID, acknowledged report ID).
    pub fn day_status(&self, market: Market) -> Option<(NaiveDate, u64, u64)> {
        let mj = self.markets.get(&market)?.lock();
        Some((mj.day.date, mj.day.last_report_id, mj.day.acked_up_to))
    }

    /// Last allocated 34 for a given (49,56).
    pub fn last_msg_seq(&self, market: Market, sender: &str, target: &str) -> u64 {
        self.markets
            .get(&market)
            .map_or(0, |m| m.lock().day.seq.last(sender, target))
    }

    /// Whether unflushed writes exist.
    pub fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    /// Flush buffers to the OS and return files requiring fsync.
    pub fn flush(&self) -> io::Result<Vec<Arc<File>>> {
        self.dirty.store(false, Ordering::Release);
        let mut handles = Vec::with_capacity(self.markets.len());
        for m in self.markets.values() {
            let mut mj = m.lock();
            mj.writer.flush()?;
            handles.push(mj.sync_handle.clone());
        }
        Ok(handles)
    }

    /// Group commit: flush, then fsync on a blocking thread unless `fsync = false`.
    pub async fn commit(&self) -> io::Result<()> {
        let handles = self.flush()?;
        if !self.fsync {
            return Ok(());
        }
        tokio::task::spawn_blocking(move || {
            for f in handles {
                f.sync_data()?;
            }
            Ok::<(), io::Error>(())
        })
        .await
        .map_err(io::Error::other)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::encode_fix::{encode, CompIds};
    use chrono::{DateTime, TimeZone, Utc};
    use kunlun_common::engine::{ExecReport, ExecType, OrdStatus, OrdType, Side, TimeInForce};
    use kunlun_common::market::Price;
    use kunlun_common::wire::order::{OrderCancel, OrderNew};
    use std::sync::atomic::AtomicI64;

    fn clock_at(at: DateTime<Utc>) -> (Clock, Arc<AtomicI64>) {
        let cell = Arc::new(AtomicI64::new(at.timestamp_micros()));
        let c = cell.clone();
        (
            Arc::new(move || DateTime::<Utc>::from_timestamp_micros(c.load(Ordering::SeqCst)).unwrap()),
            cell,
        )
    }

    fn markets() -> Vec<(Market, MarketParams)> {
        vec![
            (Market::Fx, MarketParams::fx_default()),
            (Market::CnA, MarketParams::cna_default()),
        ]
    }

    fn new_order(id: u64, symbol: &str) -> OrderNew {
        OrderNew {
            order_id: id,
            full_account: "A0010000001".parse().unwrap(),
            client_order_id: format!("CL-{id}"),
            market: None,
            symbol: symbol.into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(108345, 5).unwrap(),
            qty: 1000,
        }
    }

    fn ack_for(n: &OrderNew) -> EngineOutput {
        EngineOutput::Exec(ExecReport {
            exec_id: String::new(),
            order_id: n.order_id,
            full_account: n.full_account,
            client_order_id: n.client_order_id.clone(),
            orig_client_order_id: None,
            market: Market::Fx,
            exchange: None,
            symbol: n.symbol.clone(),
            side: n.side,
            ord_type: n.ord_type,
            tif: n.tif,
            exec_type: ExecType::New,
            ord_status: OrdStatus::New,
            order_qty: n.qty,
            price: Some(n.price),
            last_qty: 0,
            last_px: None,
            cum_qty: 0,
            leaves_qty: n.qty,
            avg_px: None,
            text: None,
            ord_rej_reason: None,
            transact_time_us: 0,
        })
    }

    fn write_report(j: &Journal, out: &EngineOutput) -> AppendedReport {
        let comp = CompIds::default();
        j.append_report(out.market(), |day| {
            let mut out = out.clone();
            if let EngineOutput::Exec(er) = &mut out {
                er.exec_id = day.exec_ids.next_id();
            }
            let seq = day.seq.next_seq(comp.sender(out.market()), comp.target());
            encode(&out, &comp, seq, false, 0)
        })
        .unwrap()
    }

    #[test]
    fn record_round_trip_and_torn_tail() {
        let n = new_order(1, "EURUSD");
        let recs = vec![
            JournalRecord::Accepted {
                venue: Venue::FX,
                request: OrderRequest::New(n),
            },
            JournalRecord::Report {
                report_id: 1,
                fix: b"8=FIX.4.4\x01".to_vec(),
            },
            JournalRecord::Acked {
                date: NaiveDate::from_ymd_opt(2026, 1, 7).unwrap(),
                up_to: 1,
            },
            JournalRecord::Accepted {
                venue: Venue::cna(Exchange::Szse),
                request: OrderRequest::Cancel(OrderCancel {
                    order_id: 2,
                    orig_order_id: 1,
                    full_account: "A0010000001".parse().unwrap(),
                    client_order_id: "CX".into(),
                    orig_client_order_id: "CL-1".into(),
                }),
            },
        ];
        let mut buf = Vec::new();
        for r in &recs {
            buf.extend_from_slice(&r.encode(7));
        }
        let full = buf.len();
        let (decoded, good) = decode_records(&buf);
        assert_eq!(good, full);
        assert_eq!(decoded.into_iter().map(|(_, r)| r).collect::<Vec<_>>(), recs);

        // Partial tail write.
        let mut torn = buf.clone();
        torn.extend_from_slice(&recs[1].encode(8)[..10]);
        let (d, good) = decode_records(&torn);
        assert_eq!((d.len(), good), (4, full));
        // CRC corruption.
        let mut bad = buf.clone();
        let last = bad.len() - 6;
        bad[last] ^= 0xff;
        let (d, _) = decode_records(&bad);
        assert_eq!(d.len(), 3);
    }

    #[tokio::test]
    async fn write_then_replay_restores_state() {
        let dir = tempfile::tempdir().unwrap();
        let (clock, _) = clock_at(Utc.with_ymd_and_hms(2026, 1, 7, 15, 0, 0).unwrap());
        let (j, replays) = Journal::open(dir.path(), &markets(), clock.clone(), true).unwrap();
        assert!(replays.iter().all(|r| r.items.is_empty()));

        let n1 = new_order(101, "EURUSD");
        let n2 = new_order(102, "EURUSD");
        let accepted_us = j.append_accepted(Venue::FX, &OrderRequest::New(n1.clone())).unwrap();
        assert_eq!(
            accepted_us,
            Utc.with_ymd_and_hms(2026, 1, 7, 15, 0, 0).unwrap().timestamp_micros()
        );
        let r1 = write_report(&j, &ack_for(&n1));
        j.append_accepted(Venue::FX, &OrderRequest::New(n2.clone())).unwrap();
        let r2 = write_report(&j, &ack_for(&n2));
        let r3 = write_report(&j, &ack_for(&n2));
        assert_eq!((r1.report_id, r2.report_id, r3.report_id), (1, 2, 3));
        j.append_acked(Market::Fx, r1.date, 2).unwrap();
        j.append_acked(Market::Fx, r1.date, 1).unwrap(); // Do not write a regressing acknowledgment.
        assert!(j.is_dirty());
        j.commit().await.unwrap();
        assert!(!j.is_dirty());
        assert_eq!(j.last_msg_seq(Market::Fx, "KUNLUN-FX", "KUNLUN-ORD"), 3);
        drop(j);

        let (j2, replays) = Journal::open(dir.path(), &markets(), clock, true).unwrap();
        let fx = replays.iter().find(|r| r.market == Market::Fx).unwrap();
        assert_eq!(fx.items.len(), 5);
        assert_eq!(fx.report_count(), 3);
        assert_eq!(fx.acked_up_to, 2);
        let unacked = fx.unacked();
        assert_eq!(unacked.len(), 1);
        assert_eq!(unacked[0].report_id, 3);
        assert_eq!(unacked[0].validated.msg_seq_num, 3);
        assert_eq!(unacked[0].validated.exec_id.as_deref(), Some("F202601070000000003"));
        assert!(
            matches!(&fx.items[0], ReplayItem::Accepted { request: OrderRequest::New(n), .. } if n.order_id == 101)
        );
        assert_eq!(fx.items[0].ts_us(), accepted_us, "the acceptance time is replayed");

        // Counters continue without ID reuse.
        assert_eq!(j2.day_status(Market::Fx).unwrap().1, 3);
        let r4 = write_report(&j2, &ack_for(&n2));
        assert_eq!(r4.report_id, 4);
        let v = dialect::validate_report(&r4.fix).unwrap();
        assert_eq!(v.msg_seq_num, 4);
        assert_eq!(v.exec_id.as_deref(), Some("F202601070000000004"));
        // A-share market uses separate counters.
        assert_eq!(j2.last_msg_seq(Market::CnA, "KUNLUN-CNA", "KUNLUN-ORD"), 0);
    }

    #[tokio::test]
    async fn torn_tail_is_truncated_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let (clock, _) = clock_at(Utc.with_ymd_and_hms(2026, 1, 7, 15, 0, 0).unwrap());
        let (j, _) = Journal::open(dir.path(), &markets(), clock.clone(), false).unwrap();
        let n = new_order(1, "EURUSD");
        write_report(&j, &ack_for(&n));
        j.commit().await.unwrap();
        drop(j);
        let path = Journal::path_for(dir.path(), Market::Fx, NaiveDate::from_ymd_opt(2026, 1, 7).unwrap());
        let len_before = std::fs::metadata(&path).unwrap().len();
        {
            let mut f = OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(&[0x40, 0, 0, 0, 2, 1, 2]).unwrap();
        }
        let (j2, replays) = Journal::open(dir.path(), &markets(), clock, false).unwrap();
        let fx = replays.iter().find(|r| r.market == Market::Fx).unwrap();
        assert_eq!(fx.truncated_bytes, 7);
        assert_eq!(fx.report_count(), 1);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), len_before);
        assert_eq!(write_report(&j2, &ack_for(&n)).report_id, 2);
    }

    #[tokio::test]
    async fn rotates_on_trading_day_change() {
        let dir = tempfile::tempdir().unwrap();
        let (clock, cell) = clock_at(Utc.with_ymd_and_hms(2026, 1, 7, 15, 0, 0).unwrap());
        let (j, _) = Journal::open(dir.path(), &markets(), clock.clone(), false).unwrap();
        let n = new_order(1, "EURUSD");
        assert_eq!(write_report(&j, &ack_for(&n)).report_id, 1);
        // After 17:00 New York time, FX enters 2026-01-08.
        cell.store(
            Utc.with_ymd_and_hms(2026, 1, 7, 22, 30, 0).unwrap().timestamp_micros(),
            Ordering::SeqCst,
        );
        let r = write_report(&j, &ack_for(&n));
        assert_eq!((r.date, r.report_id), (NaiveDate::from_ymd_opt(2026, 1, 8).unwrap(), 1));
        let v = dialect::validate_report(&r.fix).unwrap();
        assert_eq!(v.msg_seq_num, 1, "34 starts at one each trading day");
        assert_eq!(v.exec_id.as_deref(), Some("F202601080000000001"));
        // Do not write an old trading day's acknowledgment into the new file.
        j.append_acked(Market::Fx, NaiveDate::from_ymd_opt(2026, 1, 7).unwrap(), 1)
            .unwrap();
        assert_eq!(
            j.day_status(Market::Fx).unwrap(),
            (NaiveDate::from_ymd_opt(2026, 1, 8).unwrap(), 1, 0)
        );
        j.commit().await.unwrap();
        assert!(Journal::path_for(dir.path(), Market::Fx, NaiveDate::from_ymd_opt(2026, 1, 7).unwrap()).exists());
        assert!(Journal::path_for(dir.path(), Market::Fx, NaiveDate::from_ymd_opt(2026, 1, 8).unwrap()).exists());
        // Log one unacknowledged report from the prior trading day without resending it.
        assert_eq!(
            previous_day_unacked(
                &dir.path().join("fx"),
                Market::Fx,
                NaiveDate::from_ymd_opt(2026, 1, 8).unwrap()
            ),
            Some((NaiveDate::from_ymd_opt(2026, 1, 7).unwrap(), 1))
        );
    }

    #[test]
    fn header_mismatch_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let fx_dir = dir.path().join("fx");
        std::fs::create_dir_all(&fx_dir).unwrap();
        std::fs::write(fx_dir.join("20260107.journal"), b"NOTAJOURNALFILE").unwrap();
        let (clock, _) = clock_at(Utc.with_ymd_and_hms(2026, 1, 7, 15, 0, 0).unwrap());
        assert!(Journal::open(dir.path(), &markets(), clock, false).is_err());
    }
}
