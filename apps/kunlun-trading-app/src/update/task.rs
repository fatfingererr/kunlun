//! Update work on threads of its own, so the window never waits for the network or the disk:
//! [`PendingUpdateCheck`] (one connection: hello and its answer) and [`PendingDownload`]
//! ([`super::stage::run`]). Each sends its result over a channel and calls the waker, which
//! repaints the window; the window polls the handle each frame. Dropping a [`PendingDownload`]
//! sets its cancel flag, so a download whose handle is gone stops within about 100 ms and keeps
//! what it staged.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use kunlun_client::update::{check, Endpoint, UpdateClientError, UpdateTimeouts};
use kunlun_client::EventWaker;
use kunlun_common::wire::update::{Hello, HelloResult};

use super::stage::{self, Counters, DownloadFailure, DownloadJob, Progress, StageEvent, StagedRelease};

/// A check running on its own thread.
pub struct PendingUpdateCheck {
    rx: Receiver<Result<HelloResult, UpdateClientError>>,
}

impl PendingUpdateCheck {
    /// Opens one connection to `endpoint` with `hello`; `waker` is called when the answer is in.
    pub fn start(
        endpoint: Endpoint,
        hello: Hello,
        timeouts: UpdateTimeouts,
        waker: EventWaker,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("kunlun-update-check".into())
            .spawn(move || {
                let result = check(&endpoint, &hello, timeouts);
                if tx.send(result).is_ok() {
                    waker();
                }
            })?;
        Ok(Self { rx })
    }

    /// The answer, once it is in.
    pub fn poll(&self) -> Option<Result<HelloResult, UpdateClientError>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(UpdateClientError::Closed)),
        }
    }
}

/// What a download reports.
#[derive(Debug)]
pub enum DownloadMessage {
    /// A change of phase
    Event(StageEvent),
    /// The end: the staged release, or why there is none
    Done(Box<Result<StagedRelease, DownloadFailure>>),
}

/// A download running on its own thread.
pub struct PendingDownload {
    rx: Receiver<DownloadMessage>,
    cancel: Arc<AtomicBool>,
    counters: Arc<Counters>,
}

impl PendingDownload {
    /// Starts `job`; `waker` is called after each message.
    pub fn start(job: DownloadJob, waker: EventWaker) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(Counters::default());
        let (flag, progress) = (Arc::clone(&cancel), Arc::clone(&counters));
        std::thread::Builder::new()
            .name("kunlun-update-download".into())
            .spawn(move || {
                let mut report = |event: StageEvent| {
                    if tx.send(DownloadMessage::Event(event)).is_ok() {
                        waker();
                    }
                };
                let result = stage::run(&job, &progress, &flag, &mut report);
                if tx.send(DownloadMessage::Done(Box::new(result))).is_ok() {
                    waker();
                }
            })?;
        Ok(Self { rx, cancel, counters })
    }

    /// The next message, if one is waiting.
    pub fn poll(&self) -> Option<DownloadMessage> {
        match self.rx.try_recv() {
            Ok(m) => Some(m),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(DownloadMessage::Done(Box::new(Err(DownloadFailure::Client(
                UpdateClientError::Closed,
            ))))),
        }
    }

    /// Asks the download to stop; it ends with [`DownloadFailure::Cancelled`].
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// Progress now.
    pub fn progress(&self) -> Progress {
        self.counters.snapshot()
    }
}

impl Drop for PendingDownload {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
