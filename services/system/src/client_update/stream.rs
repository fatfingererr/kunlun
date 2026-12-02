//! One `file` request: the bytes of one listed file from an offset to its end, as `0xC1` frames.
//!
//! - Only a path of the version's manifest reaches this point; it is opened under the version
//!   directory segment by segment ([`join_manifest_path`]), and a symbolic link in its place is
//!   refused.
//! - The open file must still have the size and modification time the catalog saw when it
//!   hashed it; otherwise the request fails with E9000 `file_changed` and the catalog is marked
//!   stale, so the next hello rescans.
//! - Exactly the manifest's size is sent: a file that ends early fails with E9000
//!   `file_changed`, bytes beyond it are never read.
//! - The stream holds one of the `max_downloads` slots and is paced to `max_bytes_per_sec`; the
//!   slot and the connection's one-file-at-a-time mark are given back before the last frame is
//!   queued, so the client may ask for the next file as soon as it sees that frame.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::client_update::join_manifest_path;
use kunlun_common::wire::update::{
    error_json, split_response, UpdateData, UpdateDownstream, UpdateError, MAX_DATA_CHUNK, REASON_FILE_CHANGED,
    REASON_READ_FAILED,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::{mpsc, OwnedSemaphorePermit};
use tokio::time::Instant;
use tracing::{info, warn};

use super::catalog::{Release, Stamp};
use super::ClientUpdateContext;

/// Smallest piece of a paced stream.
const MIN_PACED_CHUNK: u64 = 1024;

/// A `file` request accepted by the connection.
pub struct FileJob {
    /// The request's correlation number.
    pub request_id: u32,
    /// The version.
    pub release: Arc<Release>,
    /// A path of its manifest.
    pub path: String,
    /// First byte to send (at most the file's size).
    pub offset: u64,
    /// The App's address, for the log.
    pub client: SocketAddr,
    /// Platform label of the counters.
    pub platform: String,
    /// The download slot held while streaming.
    pub slot: OwnedSemaphorePermit,
    /// The connection's one-file-at-a-time mark, cleared when the stream ends.
    pub in_flight: Arc<AtomicBool>,
}

/// How a stream ended.
enum Ended {
    Done(u64),
    Aborted(u64),
    Failed(UpdateError),
}

/// Bytes of one frame for a connection limited to `rate` bytes per second (0 = unlimited): about
/// an eighth of a second's worth, between 1 KiB and [`MAX_DATA_CHUNK`].
fn piece_len(rate: u64) -> usize {
    if rate == 0 {
        MAX_DATA_CHUNK
    } else {
        (rate / 8).clamp(MIN_PACED_CHUNK, MAX_DATA_CHUNK as u64) as usize
    }
}

/// Streams `job` into `tx`; the slot and the mark are released however it ends.
pub async fn run(ctx: Arc<ClientUpdateContext>, tx: mpsc::Sender<UpdateDownstream>, job: FileJob) {
    let started = Instant::now();
    let FileJob {
        request_id,
        release,
        path,
        offset,
        client,
        platform,
        slot,
        in_flight,
    } = job;
    let mut release_slot = Some((slot, in_flight));
    let mut give_back = || {
        if let Some((slot, mark)) = release_slot.take() {
            drop(slot);
            mark.store(false, Ordering::Release);
        }
    };
    let ended = send_file(&ctx, &tx, request_id, &release, &path, offset, &mut give_back).await;
    give_back();
    let version = release.version();
    let ms = started.elapsed().as_millis();
    match ended {
        Ended::Done(bytes) => {
            ctx.metrics.download(&platform, "ok");
            info!("system.update: file.done client=\"{client}\" version={version} path={path} offset={offset} bytes={bytes} ms={ms}");
        }
        Ended::Aborted(bytes) => {
            ctx.metrics.download(&platform, "aborted");
            info!("system.update: file.aborted client=\"{client}\" version={version} path={path} offset={offset} bytes={bytes} ms={ms}");
        }
        Ended::Failed(e) => {
            ctx.metrics.download(&platform, "error");
            warn!("system.update: file.failed client=\"{client}\" version={version} path={path} offset={offset} err=\"{e}\"");
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                for frame in split_response(request_id, e.status(), &error_json(&e)) {
                    if tx.send(UpdateDownstream::Response(frame)).await.is_err() {
                        return;
                    }
                }
            })
            .await;
        }
    }
}

fn changed(ctx: &ClientUpdateContext, why: String) -> Ended {
    ctx.catalog.mark_stale();
    Ended::Failed(UpdateError::internal(why).with_reason(REASON_FILE_CHANGED))
}

async fn send_file(
    ctx: &ClientUpdateContext,
    tx: &mpsc::Sender<UpdateDownstream>,
    request_id: u32,
    release: &Release,
    path: &str,
    offset: u64,
    give_back: &mut impl FnMut(),
) -> Ended {
    let Some(size) = release.manifest.file(path).map(|f| f.size) else {
        return Ended::Failed(UpdateError::internal(format!("{path:?} is not in the manifest")));
    };
    let full = join_manifest_path(&release.dir, path);
    match tokio::fs::symlink_metadata(&full).await {
        Ok(m) if m.file_type().is_symlink() => return changed(ctx, format!("{path} was replaced by a symbolic link")),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return changed(ctx, format!("{path} no longer exists")),
        Err(e) => {
            return Ended::Failed(
                UpdateError::internal(format!("cannot read {path}: {e}")).with_reason(REASON_READ_FAILED),
            )
        }
    }
    let mut file = match tokio::fs::File::open(&full).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return changed(ctx, format!("{path} no longer exists")),
        Err(e) => {
            return Ended::Failed(
                UpdateError::internal(format!("cannot open {path}: {e}")).with_reason(REASON_READ_FAILED),
            )
        }
    };
    let now = match file.metadata().await {
        Ok(m) => Stamp::of(&m),
        Err(e) => {
            return Ended::Failed(
                UpdateError::internal(format!("cannot read {path}: {e}")).with_reason(REASON_READ_FAILED),
            )
        }
    };
    if now.size != size || release.stamps.get(path) != Some(&now) {
        return changed(ctx, format!("{path} changed after the catalog checked it"));
    }
    if offset > 0 {
        if let Err(e) = file.seek(std::io::SeekFrom::Start(offset)).await {
            return Ended::Failed(
                UpdateError::internal(format!("cannot seek in {path}: {e}")).with_reason(REASON_READ_FAILED),
            );
        }
    }
    let rate = ctx.cfg.max_bytes_per_sec;
    let piece = piece_len(rate);
    let paced_from = Instant::now();
    let mut pos = offset;
    let mut sent: u64 = 0;
    let mut buf = vec![0u8; piece];
    loop {
        let want = usize::try_from((size - pos).min(piece as u64)).unwrap_or(piece);
        let mut got = 0;
        while got < want {
            match file.read(&mut buf[got..want]).await {
                Ok(0) => return changed(ctx, format!("{path} ended at byte {} of {size}", pos + got as u64)),
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    return Ended::Failed(
                        UpdateError::internal(format!("cannot read {path}: {e}")).with_reason(REASON_READ_FAILED),
                    )
                }
            }
        }
        let is_last = pos + got as u64 == size;
        if is_last {
            give_back();
        }
        let frame = UpdateData {
            request_id,
            offset: pos,
            is_last,
            data: Bytes::copy_from_slice(&buf[..got]),
        };
        if tx.send(UpdateDownstream::Data(frame)).await.is_err() {
            return Ended::Aborted(sent);
        }
        pos += got as u64;
        sent += got as u64;
        ctx.metrics.add_bytes(got as u64);
        if is_last {
            return Ended::Done(sent);
        }
        if rate > 0 {
            let due = paced_from + Duration::from_secs_f64(sent as f64 / rate as f64);
            tokio::time::sleep_until(due).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_follow_the_rate() {
        assert_eq!(piece_len(0), MAX_DATA_CHUNK);
        assert_eq!(piece_len(4 * 1024 * 1024), MAX_DATA_CHUNK);
        assert_eq!(piece_len(256 * 1024), 32 * 1024);
        assert_eq!(piece_len(100), MIN_PACED_CHUNK as usize);
    }
}
