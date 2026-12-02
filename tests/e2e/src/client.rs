//! Test client: log in, send orders, collect every downstream message, and wait on conditions.
//!
//! - [`TestClient::internet`] goes through the gateway with the `kunlun-client` SDK (reconnect
//!   off, duplicates flagged rather than dropped). SDK events are recorded as they arrive, and
//!   the ones that carry a downstream message are also recorded as that message, so the
//!   `wait_*` helpers work the same for both login paths.
//! - [`TestClient::dma`] logs in directly at the dispatch DMA listener with its own framing.
//!
//! Sends return the request's `client_ref` (the SDK's for Internet clients, a per-client
//! counter for DMA). The server assigns the ClOrdIDs: [`TestClient::clordid_of`] waits for the
//! `OrderStatus` answering a new order and returns the ClOrdID it carries.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use futures::{SinkExt, StreamExt};
use kunlun_client::{Client, ClientBuilder, DedupMode, Event, NewOrderRequest, TrustAnchor};
use kunlun_common::account_id::FullAccount;
use kunlun_common::customer::dma_signature;
use kunlun_common::engine::{ExecReport, OrdType, Side, TimeInForce};
use kunlun_common::fix_protocol::dialect::{decode_report, DecodedReport, ValidatedReport};
use kunlun_common::market::{Market, Price};
use kunlun_common::wire::client::{
    self as wire, Cancel, ClientCodec, Credential, Downstream, Login, NewOrder, Notification, OrderStatus, Reject,
    Replace, Upstream,
};
use kunlun_common::wire::ReplaceChange;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Notify};
use tokio_util::codec::{FramedRead, FramedWrite};

/// One decoded ExecReport downstream message.
#[derive(Debug, Clone)]
pub struct ExecView {
    /// reply_seq from the frame header
    pub reply_seq: u64,
    /// Account from the frame header
    pub full_account: FullAccount,
    /// Dialect validation summary (49, 56, 34, 43, 57, 1, ...)
    pub v: ValidatedReport,
    /// Decoded body
    pub report: DecodedReport,
    /// FIX text with SOH replaced by `|`
    pub fix: String,
}

impl ExecView {
    /// The 35=8 body; `None` for 35=9.
    pub fn exec(&self) -> Option<&ExecReport> {
        match &self.report {
            DecodedReport::Exec(er) => Some(er),
            DecodedReport::CancelReject(_) => None,
        }
    }

    /// Tag 11.
    pub fn cl_ord_id(&self) -> &str {
        &self.v.cl_ord_id
    }
}

#[derive(Default)]
struct Inbox {
    messages: Mutex<Vec<Downstream>>,
    /// SDK events in arrival order (Internet clients only)
    events: Mutex<Vec<Event>>,
    notify: Notify,
    closed: AtomicBool,
}

impl Inbox {
    fn push_message(&self, msg: Downstream) {
        self.messages.lock().unwrap().push(msg);
        self.notify.notify_waiters();
    }

    fn mark_closed(&self) {
        self.closed.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    /// Records an SDK event, and the downstream message it carries if any.
    fn push_event(&self, ev: Event) {
        let msg = match &ev {
            Event::Exec(e) => Some(Downstream::ExecReport(wire::ExecReport {
                reply_seq: e.reply_seq,
                full_account: e.full_account,
                fix: e.raw.clone(),
            })),
            Event::OrderStatus(s) => Some(Downstream::OrderStatus(s.clone())),
            Event::Reject(r) => Some(Downstream::Reject(r.clone())),
            Event::Notification(n) => Some(Downstream::Notification(n.clone())),
            _ => None,
        };
        let closed = matches!(ev, Event::Closed { .. });
        if let Some(m) = msg {
            self.messages.lock().unwrap().push(m);
        }
        self.events.lock().unwrap().push(ev);
        if closed {
            self.closed.store(true, Ordering::Release);
        }
        self.notify.notify_waiters();
    }
}

/// How a test client sends.
enum Link {
    /// Hand-written framing over the DMA listener
    Dma(mpsc::UnboundedSender<Upstream>),
    /// The SDK through the gateway
    Sdk(Client),
}

/// A logged-in test client.
pub struct TestClient {
    /// Account
    pub account: FullAccount,
    /// Session ID of the first login
    pub session_id: u64,
    link: Link,
    inbox: Arc<Inbox>,
    /// Last `client_ref` of a DMA client
    refs: u32,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl TestClient {
    /// DMA login at the dispatch DMA listener (API key signature).
    pub async fn dma(addr: &str, account: &str, user_id: &str, secret_hex: &str) -> Result<Self> {
        let fa: FullAccount = account.parse()?;
        let secret = hex::decode(secret_hex)?;
        let ts_ms = now_ms();
        let login = Login {
            full_account: fa,
            credential: Credential::ApiKey {
                user_id: user_id.to_string(),
                ts_ms,
                signature: dma_signature(&secret, &fa, user_id, ts_ms),
            },
        };
        let stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        Self::dma_login(stream, login).await
    }

    /// Password login through the gateway with the SDK; `ca` is the gateway's CA certificate.
    /// Reconnect is off and duplicate reports are delivered flagged.
    pub async fn internet(addr: &str, ca: &Path, account: &str, password: &str) -> Result<Self> {
        Self::internet_with(addr, ca, account, password, |b| b).await
    }

    /// Like [`TestClient::internet`], with `configure` applied to the SDK builder last (for
    /// example to turn reconnect on or to drop duplicates).
    pub async fn internet_with(
        addr: &str,
        ca: &Path,
        account: &str,
        password: &str,
        configure: impl FnOnce(ClientBuilder) -> ClientBuilder,
    ) -> Result<Self> {
        let fa: FullAccount = account.parse()?;
        let builder = Client::builder(addr)
            .trust(TrustAnchor::CaPemFile(ca.to_path_buf()))
            .account(fa)
            .password(password)
            .no_reconnect()
            .dedup(DedupMode::Flag);
        let (client, mut events) = configure(builder).connect().await?;
        let session_id = client.session_id().unwrap_or(0);
        let inbox = Arc::new(Inbox::default());
        let ib = inbox.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                ib.push_event(ev);
            }
            ib.mark_closed();
        });
        Ok(Self {
            account: fa,
            session_id,
            link: Link::Sdk(client),
            inbox,
            refs: 0,
        })
    }

    async fn dma_login<S>(stream: S, login: Login) -> Result<Self>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let account = login.full_account;
        let (rd, wr) = tokio::io::split(stream);
        let mut reader = FramedRead::new(rd, ClientCodec);
        let mut writer = FramedWrite::new(wr, ClientCodec);
        writer.send(&Upstream::Login(login)).await?;
        let first = tokio::time::timeout(Duration::from_secs(10), reader.next())
            .await
            .map_err(|_| anyhow!("timed out waiting for the login response"))?
            .ok_or_else(|| anyhow!("connection closed before the login response"))??;
        let session_id = match first {
            Downstream::LoginResponse(r) if r.accepted => r.session_id,
            Downstream::LoginResponse(r) => bail!("login rejected code={} text={}", r.reject_code, r.text),
            other => bail!(
                "first downstream message is not a login response: {:?}",
                other.msg_type()
            ),
        };
        let inbox = Arc::new(Inbox::default());
        let ib = inbox.clone();
        tokio::spawn(async move {
            while let Some(Ok(msg)) = reader.next().await {
                ib.push_message(msg);
            }
            ib.mark_closed();
        });
        let (tx, mut rx) = mpsc::unbounded_channel::<Upstream>();
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if writer.send(&m).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            account,
            session_id,
            link: Link::Dma(tx),
            inbox,
            refs: 0,
        })
    }

    /// Next `client_ref` of a DMA client.
    fn next_ref(&mut self) -> u32 {
        self.refs += 1;
        self.refs
    }

    /// The SDK client behind an Internet login; `None` for DMA.
    pub fn sdk(&self) -> Option<&Client> {
        match &self.link {
            Link::Sdk(c) => Some(c),
            Link::Dma(_) => None,
        }
    }

    fn send_dma(&self, msg: Upstream) {
        if let Link::Dma(tx) = &self.link {
            let _ = tx.send(msg);
        }
    }

    fn sent(what: &str, r: Result<u32, kunlun_client::ClientError>) -> u32 {
        r.unwrap_or_else(|e| {
            eprintln!("e2e: {what} not sent: {e}");
            0
        })
    }

    /// Sends any upstream message over a DMA link (nothing for an Internet client, whose SDK
    /// builds its own messages).
    pub fn send_dma_message(&self, msg: Upstream) {
        self.send_dma(msg);
    }

    /// Sends a limit order; returns its `client_ref`.
    pub fn new_limit(&mut self, symbol: &str, market: Option<Market>, side: Side, qty: u64, price: Price) -> u32 {
        match &self.link {
            Link::Sdk(c) => Self::sent(
                "new order",
                c.new_order(NewOrderRequest::limit(market, symbol, side, price, qty)),
            ),
            Link::Dma(_) => {
                let client_ref = self.next_ref();
                self.send_dma(Upstream::NewOrder(NewOrder {
                    full_account: self.account,
                    client_ref,
                    market,
                    symbol: symbol.to_string(),
                    side,
                    ord_type: OrdType::Limit,
                    tif: TimeInForce::Day,
                    price,
                    qty,
                }));
                client_ref
            }
        }
    }

    /// Cancels an order; returns the `client_ref` of the cancel request.
    pub fn cancel(&mut self, order_id: u64) -> u32 {
        match &self.link {
            Link::Sdk(c) => Self::sent("cancel", c.cancel(order_id)),
            Link::Dma(_) => {
                let client_ref = self.next_ref();
                self.send_dma(Upstream::Cancel(Cancel {
                    full_account: self.account,
                    client_ref,
                    order_id,
                }));
                client_ref
            }
        }
    }

    /// Changes an order's quantity; returns the `client_ref` of the replace request.
    pub fn replace_qty(&mut self, order_id: u64, qty: u64) -> u32 {
        match &self.link {
            Link::Sdk(c) => Self::sent("replace", c.replace(order_id, ReplaceChange::Qty(qty))),
            Link::Dma(_) => {
                let client_ref = self.next_ref();
                self.send_dma(Upstream::Replace(Replace {
                    full_account: self.account,
                    client_ref,
                    order_id,
                    change: ReplaceChange::Qty(qty),
                }));
                client_ref
            }
        }
    }

    /// Every downstream message received so far.
    pub fn messages(&self) -> Vec<Downstream> {
        self.inbox.messages.lock().unwrap().clone()
    }

    /// Every SDK event received so far (empty for DMA clients).
    pub fn events(&self) -> Vec<Event> {
        self.inbox.events.lock().unwrap().clone()
    }

    /// Every ExecReport received so far, decoded.
    pub fn execs(&self) -> Vec<ExecView> {
        self.messages()
            .into_iter()
            .filter_map(|m| match m {
                Downstream::ExecReport(er) => {
                    let (v, report) = decode_report(&er.fix).ok()?;
                    Some(ExecView {
                        reply_seq: er.reply_seq,
                        full_account: er.full_account,
                        v,
                        report,
                        fix: String::from_utf8_lossy(&er.fix).replace('\x01', "|"),
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// Waits until `f` returns a value (checked again on every received message).
    pub async fn wait_for<T>(
        &self,
        what: &str,
        timeout: Duration,
        mut f: impl FnMut(&TestClient) -> Option<T>,
    ) -> Result<T> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.inbox.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            // Read before checking: everything recorded before the close is then visible to `f`.
            let closed = self.inbox.closed.load(Ordering::Acquire);
            if let Some(v) = f(self) {
                return Ok(v);
            }
            if closed {
                bail!("connection closed before: {what}");
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                if let Some(v) = f(self) {
                    return Ok(v);
                }
                bail!("timed out ({timeout:?}): {what}");
            }
        }
    }

    /// Waits for an ExecReport that satisfies `pred`.
    pub async fn wait_exec(&self, what: &str, timeout: Duration, pred: impl Fn(&ExecView) -> bool) -> Result<ExecView> {
        self.wait_for(what, timeout, |c| c.execs().into_iter().find(|e| pred(e)))
            .await
    }

    /// Waits for an OrderStatus answering the request `client_ref` that satisfies `pred`.
    pub async fn wait_status(
        &self,
        client_ref: u32,
        timeout: Duration,
        pred: impl Fn(&OrderStatus) -> bool,
    ) -> Result<OrderStatus> {
        self.wait_for(&format!("OrderStatus ref={client_ref}"), timeout, |c| {
            c.messages().into_iter().find_map(|m| match m {
                Downstream::OrderStatus(s) if s.client_ref == client_ref && pred(&s) => Some(s),
                _ => None,
            })
        })
        .await
    }

    /// Waits for the OrderStatus answering the new order `client_ref` and returns the
    /// server-assigned ClOrdID it carries (checked to be a 12-character `N` ClOrdID).
    pub async fn clordid_of(&self, client_ref: u32, timeout: Duration) -> Result<String> {
        let s = self
            .wait_status(client_ref, timeout, |s| !s.client_order_id.is_empty())
            .await?;
        if kunlun_common::clordid::kind_of(&s.client_order_id) != Some(kunlun_common::clordid::ClOrdIdKind::New) {
            bail!(
                "OrderStatus ref={client_ref} carries {:?}, not a new-order ClOrdID",
                s.client_order_id
            );
        }
        Ok(s.client_order_id)
    }

    /// Waits for a Reject of the request `client_ref`.
    pub async fn wait_reject(&self, client_ref: u32, timeout: Duration) -> Result<Reject> {
        self.wait_for(&format!("Reject ref={client_ref}"), timeout, |c| {
            c.messages().into_iter().find_map(|m| match m {
                Downstream::Reject(r) if r.client_ref == client_ref => Some(r),
                _ => None,
            })
        })
        .await
    }

    /// Waits for the first Notification that satisfies `pred`.
    pub async fn wait_notification(
        &self,
        timeout: Duration,
        pred: impl Fn(&Notification) -> bool,
    ) -> Result<Notification> {
        self.wait_for("Notification", timeout, |c| {
            c.messages().into_iter().find_map(|m| match m {
                Downstream::Notification(n) if pred(&n) => Some(n),
                _ => None,
            })
        })
        .await
    }

    /// Waits for the first SDK event after position `from` of [`TestClient::events`] that
    /// satisfies `pred`; returns its position and the event. The final [`Event::Closed`] is
    /// still matched after the connection has stopped.
    pub async fn wait_event(
        &self,
        what: &str,
        timeout: Duration,
        from: usize,
        pred: impl Fn(&Event) -> bool,
    ) -> Result<(usize, Event)> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.inbox.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let closed = self.inbox.closed.load(Ordering::Acquire);
            let found = self
                .inbox
                .events
                .lock()
                .unwrap()
                .iter()
                .enumerate()
                .skip(from)
                .find(|(_, e)| pred(e))
                .map(|(i, e)| (i, e.clone()));
            if let Some(hit) = found {
                return Ok(hit);
            }
            if closed {
                bail!("event stream ended before: {what}");
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                bail!("timed out ({timeout:?}): {what}");
            }
        }
    }
}
