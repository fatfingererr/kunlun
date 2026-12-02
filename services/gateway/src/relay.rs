//! Bidirectional relay after login.
//!
//! - Client to dispatch: split frames, validate lengths (`1..=max_frame`), and reject another
//!   Login. Forward other frames unchanged without parsing them.
//! - Dispatch to client, plain relay (`[market]`, `[bars]` and `[instruments]` off): copy bytes
//!   unchanged.
//! - Relay with a session ([`run_with_session`]): the requests the connection's [`Session`]
//!   serves (market data with `[market]`, bar pages with `[bars]`, instrument pages with
//!   `[instruments]`) are answered by the gateway and never reach dispatch. Toward the client,
//!   whole dispatch frames (read with the frame codec) are merged with the frames the gateway
//!   itself sends (answers, bar and instrument pages, the latest value of each subscribed symbol,
//!   notices): a dispatch frame that is ready always goes first
//!   and is never dropped or cut, the gateway's frames are written between whole frames, and
//!   values of the same symbol replace each other while they wait. The first `LoginResponse`
//!   from dispatch tells the session whether the login was accepted.
//! - Manager relay ([`run_manager`]): a manager-app connection relayed to kunlun-system (K24).
//!   The client side is checked like a trading connection (frame lengths, no second login, here
//!   `0x02`); kunlun-system's bytes are copied unchanged. Its first frame, the answer to the
//!   login (`0x82`), is read on the way through to learn whether the login was refused and why
//!   ([`ManagerLoginAnswer`]), so the gateway can count refused credentials against the client's
//!   address. `Dispatch*` ends then name kunlun-system.
//! - Update relay ([`run_update`]): a trading App's update connection relayed to kunlun-system's
//!   client-update listener (K29), checked and copied the same way; a second hello (`0x03`) is
//!   the protocol violation. File data flows down unchanged, so TCP alone paces a download.
//!
//! Close both ends when either direction ends.

use futures::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::codec::FramedRead;

use kunlun_common::manager::ops::Empty;
use kunlun_common::manager::Reply;
use kunlun_common::wire::client::{CodecError, FrameCodec, MsgType, RawFrame};
use kunlun_common::wire::manager::ManagerMsgType;
use kunlun_common::wire::update::UpdateMsgType;

use crate::session::{Session, SessionEnd};

/// Reason the relay ended.
#[derive(Debug)]
pub enum RelayEnd {
    /// Client closed.
    ClientClosed,
    /// Dispatch (kunlun-system for a manager connection) closed.
    DispatchClosed,
    /// Invalid client frame length.
    BadFrameLength(usize),
    /// Login sent again after authentication.
    LoginAfterLogin,
    /// Client I/O error.
    ClientIo(std::io::Error),
    /// Dispatch (kunlun-system for a manager connection) I/O error.
    DispatchIo(std::io::Error),
    /// Too many malformed market-data requests.
    MarketProtocolErrors(u32),
    /// The client let the gateway's answers pile up without reading them.
    ClientBacklog,
}

impl RelayEnd {
    /// Whether this is a client protocol violation counted toward blocking.
    pub fn is_protocol_violation(&self) -> bool {
        matches!(
            self,
            RelayEnd::BadFrameLength(_) | RelayEnd::LoginAfterLogin | RelayEnd::MarketProtocolErrors(_)
        )
    }
}

enum C2dError {
    ClientEof,
    BadLen(usize),
    Login,
    Client(std::io::Error),
    Dispatch(std::io::Error),
    Session(SessionEnd),
}

impl From<C2dError> for RelayEnd {
    fn from(e: C2dError) -> Self {
        match e {
            C2dError::ClientEof => RelayEnd::ClientClosed,
            C2dError::BadLen(n) => RelayEnd::BadFrameLength(n),
            C2dError::Login => RelayEnd::LoginAfterLogin,
            C2dError::Client(e) => RelayEnd::ClientIo(e),
            C2dError::Dispatch(e) => RelayEnd::DispatchIo(e),
            C2dError::Session(SessionEnd::ProtocolErrors(n)) => RelayEnd::MarketProtocolErrors(n),
            C2dError::Session(SessionEnd::Backlog) => RelayEnd::ClientBacklog,
        }
    }
}

/// Client frames to dispatch (or kunlun-system); a frame of type `login` ends the relay; with a
/// `session`, the requests it serves go to it instead.
async fn client_to_dispatch<R, W>(
    cr: &mut R,
    dw: &mut W,
    max_frame: usize,
    login: u8,
    c2d_frames: &mut u64,
    session: Option<&Session>,
) -> C2dError
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    loop {
        let mut hdr = [0u8; 5];
        if let Err(e) = cr.read_exact(&mut hdr[..4]).await {
            return if e.kind() == std::io::ErrorKind::UnexpectedEof {
                C2dError::ClientEof
            } else {
                C2dError::Client(e)
            };
        }
        let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        if len == 0 || len > max_frame {
            return C2dError::BadLen(len);
        }
        if let Err(e) = cr.read_exact(&mut hdr[4..5]).await {
            return C2dError::Client(e);
        }
        if hdr[4] == login {
            return C2dError::Login;
        }
        buf.clear();
        buf.extend_from_slice(&hdr);
        buf.resize(4 + len, 0);
        if let Err(e) = cr.read_exact(&mut buf[5..]).await {
            return C2dError::Client(e);
        }
        if let Some(s) = session.filter(|s| s.serves(hdr[4])) {
            if let Err(e) = s.on_request(hdr[4], &buf[5..]) {
                return C2dError::Session(e);
            }
            continue;
        }
        if let Err(e) = dw.write_all(&buf).await {
            return C2dError::Dispatch(e);
        }
        if let Err(e) = dw.flush().await {
            return C2dError::Dispatch(e);
        }
        *c2d_frames += 1;
    }
}

/// Relay until either direction ends; return the reason and client-to-dispatch frame count.
pub async fn run<C, D>(client: C, dispatch: D, max_frame: usize) -> (RelayEnd, u64)
where
    C: AsyncRead + AsyncWrite + Unpin,
    D: AsyncRead + AsyncWrite + Unpin,
{
    run_plain(client, dispatch, max_frame, MsgType::Login.as_u8()).await
}

/// The error code of a refused manager login (`E2200`).
const LOGIN_FAILED: u16 = 2200;

/// Longest login refusal read whole to learn its reason; a longer one is copied without it.
const MAX_REFUSAL_JSON: usize = 4_096;

/// kunlun-system's answer to a relayed manager login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerLoginAnswer {
    /// Logged in.
    Accepted,
    /// Refused with `status`, and the error's `reason` when it could be read.
    Refused {
        /// The error code.
        status: u16,
        /// The error's `reason`.
        reason: Option<String>,
    },
}

impl ManagerLoginAnswer {
    /// Whether the refusal counts as a failed login of the client's address: a wrong username or
    /// password (`invalid_credentials`), or an attempt while the username or the address is
    /// locked (`locked`). Refusals for other reasons (a stale resume token, a disabled user, an
    /// unavailable store) do not count.
    pub fn is_credential_failure(&self) -> bool {
        matches!(self, ManagerLoginAnswer::Refused { status: LOGIN_FAILED, reason: Some(r) } if r == "invalid_credentials" || r == "locked")
    }
}

/// Copies kunlun-system's first frame to the client; when it is the login answer (`0x82`),
/// returns what it says. `Ok(None)` when the first frame is something else or kunlun-system
/// closed before a whole answer; the caller copies the rest of the stream either way.
async fn forward_login_answer<R, W>(dr: &mut R, cw: &mut W) -> std::io::Result<Option<ManagerLoginAnswer>>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let eof = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Ok(None)
        } else {
            Err(e)
        }
    };
    let mut head = [0u8; 7];
    if let Err(e) = dr.read_exact(&mut head[..5]).await {
        return eof(e);
    }
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if head[4] != ManagerMsgType::LoginResponse.as_u8() || len < 3 {
        cw.write_all(&head[..5]).await?;
        cw.flush().await?;
        return Ok(None);
    }
    if let Err(e) = dr.read_exact(&mut head[5..]).await {
        return eof(e);
    }
    cw.write_all(&head).await?;
    let status = u16::from_be_bytes([head[5], head[6]]);
    if status == 0 {
        cw.flush().await?;
        return Ok(Some(ManagerLoginAnswer::Accepted));
    }
    let rest = len - 3;
    if rest > MAX_REFUSAL_JSON {
        cw.flush().await?;
        return Ok(Some(ManagerLoginAnswer::Refused { status, reason: None }));
    }
    let mut json = vec![0u8; rest];
    if let Err(e) = dr.read_exact(&mut json).await {
        return eof(e).map(|_| Some(ManagerLoginAnswer::Refused { status, reason: None }));
    }
    cw.write_all(&json).await?;
    cw.flush().await?;
    let reason = Reply::<Empty>::decode(&json)
        .ok()
        .and_then(|r| r.error)
        .and_then(|e| e.reason);
    Ok(Some(ManagerLoginAnswer::Refused { status, reason }))
}

/// Relay a manager-app connection to kunlun-system until either direction ends; return the
/// reason, the client-to-system frame count and kunlun-system's answer to the login (`None` when
/// none came). A second manager login ends it as a protocol violation.
pub async fn run_manager<C, S>(client: C, system: S, max_frame: usize) -> (RelayEnd, u64, Option<ManagerLoginAnswer>)
where
    C: AsyncRead + AsyncWrite + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut cr, mut cw) = tokio::io::split(client);
    let (mut dr, mut dw) = tokio::io::split(system);
    let mut frames = 0u64;
    let mut answer = None;
    let end = {
        let c2d = client_to_dispatch(
            &mut cr,
            &mut dw,
            max_frame,
            ManagerMsgType::Login.as_u8(),
            &mut frames,
            None,
        );
        let d2c = async {
            answer = forward_login_answer(&mut dr, &mut cw).await?;
            tokio::io::copy(&mut dr, &mut cw).await
        };
        tokio::select! {
            e = c2d => RelayEnd::from(e),
            r = d2c => match r {
                Ok(_) => RelayEnd::DispatchClosed,
                Err(e) => RelayEnd::DispatchIo(e),
            },
        }
    };
    let _ = cw.shutdown().await;
    let _ = dw.shutdown().await;
    (end, frames, answer)
}

/// Relay an update connection to kunlun-system's client-update listener until either direction
/// ends; return the reason and the client-to-system frame count. A second update hello ends it as
/// a protocol violation.
pub async fn run_update<C, S>(client: C, system: S, max_frame: usize) -> (RelayEnd, u64)
where
    C: AsyncRead + AsyncWrite + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    run_plain(client, system, max_frame, UpdateMsgType::Hello.as_u8()).await
}

/// Client frames checked and forwarded, upstream bytes copied unchanged.
async fn run_plain<C, D>(client: C, dispatch: D, max_frame: usize, login: u8) -> (RelayEnd, u64)
where
    C: AsyncRead + AsyncWrite + Unpin,
    D: AsyncRead + AsyncWrite + Unpin,
{
    let (mut cr, mut cw) = tokio::io::split(client);
    let (mut dr, mut dw) = tokio::io::split(dispatch);
    let mut frames = 0u64;
    let end = {
        let c2d = client_to_dispatch(&mut cr, &mut dw, max_frame, login, &mut frames, None);
        let d2c = tokio::io::copy(&mut dr, &mut cw);
        tokio::select! {
            e = c2d => RelayEnd::from(e),
            r = d2c => match r {
                Ok(_) => RelayEnd::DispatchClosed,
                Err(e) => RelayEnd::DispatchIo(e),
            },
        }
    };
    let _ = cw.shutdown().await;
    let _ = dw.shutdown().await;
    (end, frames)
}

/// Relay with the connection's `session` until either direction ends; return the reason and
/// the client-to-dispatch frame count (requests the session answered are not counted). The
/// session is dropped at the end, which ends every subscription of the connection.
pub async fn run_with_session<C, D>(client: C, dispatch: D, max_frame: usize, session: Session) -> (RelayEnd, u64)
where
    C: AsyncRead + AsyncWrite + Unpin,
    D: AsyncRead + AsyncWrite + Unpin,
{
    let (mut cr, mut cw) = tokio::io::split(client);
    let (dr, mut dw) = tokio::io::split(dispatch);
    let mut frames = 0u64;
    let end = {
        let c2d = client_to_dispatch(
            &mut cr,
            &mut dw,
            max_frame,
            MsgType::Login.as_u8(),
            &mut frames,
            Some(&session),
        );
        let d2c = dispatch_to_client(dr, &mut cw, &session);
        tokio::select! {
            e = c2d => RelayEnd::from(e),
            e = d2c => e,
        }
    };
    if !matches!(end, RelayEnd::ClientClosed | RelayEnd::ClientIo(_)) {
        // The answers already queued (for example the last Reject) still go out if the client reads.
        let _ = tokio::time::timeout(FINAL_FLUSH, async {
            for f in session.outbox().take() {
                cw.write_all(&f).await?;
            }
            cw.flush().await
        })
        .await;
    }
    let _ = cw.shutdown().await;
    let _ = dw.shutdown().await;
    drop(session);
    (end, frames)
}

/// Time allowed to write the frames still queued for a client when its relay ends.
const FINAL_FLUSH: std::time::Duration = std::time::Duration::from_millis(500);

async fn write_raw<W: AsyncWrite + Unpin>(w: &mut W, raw: &RawFrame) -> std::io::Result<()> {
    let len = u32::try_from(raw.payload.len() + 1)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too long"))?;
    let mut hdr = [0u8; 5];
    hdr[..4].copy_from_slice(&len.to_be_bytes());
    hdr[4] = raw.msg_type;
    w.write_all(&hdr).await?;
    w.write_all(&raw.payload).await
}

/// Dispatch frames and the session's own frames to the client, whole frames only, dispatch first.
async fn dispatch_to_client<R, W>(dr: R, cw: &mut W, session: &Session) -> RelayEnd
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut from_dispatch = FramedRead::new(dr, FrameCodec);
    let mut login_seen = false;
    loop {
        let written = tokio::select! {
            biased;
            item = from_dispatch.next() => match item {
                None => {
                    return RelayEnd::DispatchClosed;
                }
                Some(Err(CodecError::Io(e))) => {
                    return RelayEnd::DispatchIo(e);
                }
                Some(Err(CodecError::Wire(e))) => {
                    return RelayEnd::DispatchIo(std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()));
                }
                Some(Ok(raw)) => {
                    if !login_seen {
                        login_seen = session.on_dispatch_frame(&raw);
                    }
                    write_raw(cw, &raw).await
                }
            },
            () = session.outbox().ready() => {
                let mut r = Ok(());
                for f in session.outbox().take() {
                    r = cw.write_all(&f).await;
                    if r.is_err() {
                        break;
                    }
                }
                r
            }
        };
        let flushed = match written {
            Ok(()) => cw.flush().await,
            Err(e) => Err(e),
        };
        if let Err(e) = flushed {
            return RelayEnd::ClientIo(e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn frame(msg_type: u8, payload: &[u8]) -> Vec<u8> {
        let mut v = ((payload.len() + 1) as u32).to_be_bytes().to_vec();
        v.push(msg_type);
        v.extend_from_slice(payload);
        v
    }

    #[tokio::test]
    async fn forwards_frames_both_ways() {
        let (client_side, mut client) = duplex(1 << 16);
        let (dispatch_side, mut dispatch) = duplex(1 << 16);
        let task = tokio::spawn(run(client_side, dispatch_side, 1024));

        let f = frame(0x10, b"order");
        client.write_all(&f).await.unwrap();
        let mut got = vec![0u8; f.len()];
        dispatch.read_exact(&mut got).await.unwrap();
        assert_eq!(got, f);

        dispatch.write_all(b"raw-bytes").await.unwrap();
        let mut got = [0u8; 9];
        client.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"raw-bytes");

        drop(client);
        let (end, frames) = task.await.unwrap();
        assert!(matches!(end, RelayEnd::ClientClosed));
        assert_eq!(frames, 1);
    }

    #[tokio::test]
    async fn rejects_oversized_and_login() {
        let (client_side, mut client) = duplex(1 << 16);
        let (dispatch_side, _dispatch) = duplex(1 << 16);
        let task = tokio::spawn(run(client_side, dispatch_side, 16));
        client.write_all(&frame(0x10, &[0u8; 32])).await.unwrap();
        let (end, _) = task.await.unwrap();
        assert!(matches!(end, RelayEnd::BadFrameLength(33)));
        assert!(end.is_protocol_violation());

        let (client_side, mut client) = duplex(1 << 16);
        let (dispatch_side, _dispatch) = duplex(1 << 16);
        let task = tokio::spawn(run(client_side, dispatch_side, 1024));
        client.write_all(&frame(0x01, b"again")).await.unwrap();
        let (end, _) = task.await.unwrap();
        assert!(matches!(end, RelayEnd::LoginAfterLogin));
    }

    #[tokio::test]
    async fn manager_relay_forwards_frames_and_rejects_a_second_manager_login() {
        let (client_side, mut client) = duplex(1 << 16);
        let (system_side, mut system) = duplex(1 << 16);
        let task = tokio::spawn(run_manager(client_side, system_side, 1024));
        // Requests and heartbeats go up unchanged; a trading login is not the manager login.
        for f in [frame(0x30, b"\0\0\0\x01{}"), frame(0x7f, &[0; 8]), frame(0x01, b"x")] {
            client.write_all(&f).await.unwrap();
            let mut got = vec![0u8; f.len()];
            system.read_exact(&mut got).await.unwrap();
            assert_eq!(got, f);
        }
        system.write_all(b"answer-bytes").await.unwrap();
        let mut got = [0u8; 12];
        client.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"answer-bytes");
        client.write_all(&frame(0x02, b"{}")).await.unwrap();
        let (end, frames, answer) = task.await.unwrap();
        assert!(
            matches!(end, RelayEnd::LoginAfterLogin) && end.is_protocol_violation(),
            "{end:?}"
        );
        assert_eq!(frames, 3);
        assert_eq!(answer, None, "the first bytes were no login answer");
    }

    fn login_answer(status: u16, json: &[u8]) -> Vec<u8> {
        let mut payload = status.to_be_bytes().to_vec();
        payload.extend_from_slice(json);
        frame(0x82, &payload)
    }

    /// The answer the client gets and what the relay learnt from it, for `bytes` written by
    /// kunlun-system in pieces of `cut` bytes before it closes.
    async fn relay_answer(bytes: &[u8], cut: usize) -> (Vec<u8>, RelayEnd, Option<ManagerLoginAnswer>) {
        let (client_side, mut client) = duplex(1 << 16);
        let (system_side, mut system) = duplex(1 << 16);
        let task = tokio::spawn(run_manager(client_side, system_side, 1024));
        for piece in bytes.chunks(cut.max(1)) {
            system.write_all(piece).await.unwrap();
            system.flush().await.unwrap();
            tokio::task::yield_now().await;
        }
        drop(system);
        let mut got = Vec::new();
        client.read_to_end(&mut got).await.unwrap();
        let (end, _, answer) = task.await.unwrap();
        (got, end, answer)
    }

    #[tokio::test]
    async fn manager_login_answers_pass_unchanged_and_tell_why_a_login_was_refused() {
        let refused = |code: u32, reason: &str| {
            let e = kunlun_common::manager::ManagerError::from_code(code, "refused").with_reason(reason);
            let r: Reply<Empty> = Reply::err(e);
            login_answer(r.status(), &r.encode().unwrap())
        };
        let cases = [
            (
                refused(2200, "invalid_credentials"),
                Some(ManagerLoginAnswer::Refused {
                    status: 2200,
                    reason: Some("invalid_credentials".into()),
                }),
                true,
            ),
            (
                refused(2200, "locked"),
                Some(ManagerLoginAnswer::Refused {
                    status: 2200,
                    reason: Some("locked".into()),
                }),
                true,
            ),
            (
                refused(2200, "invalid_token"),
                Some(ManagerLoginAnswer::Refused {
                    status: 2200,
                    reason: Some("invalid_token".into()),
                }),
                false,
            ),
            (
                login_answer(2201, br#"{"error":{"code":2201}}"#),
                Some(ManagerLoginAnswer::Refused {
                    status: 2201,
                    reason: None,
                }),
                false,
            ),
            (
                login_answer(2200, b"not json"),
                Some(ManagerLoginAnswer::Refused {
                    status: 2200,
                    reason: None,
                }),
                false,
            ),
        ];
        for (bytes, expected, counts) in cases {
            for cut in [1, 3, bytes.len()] {
                let (got, end, answer) = relay_answer(&bytes, cut).await;
                assert_eq!(got, bytes, "the answer reaches the client unchanged (cut {cut})");
                assert!(matches!(end, RelayEnd::DispatchClosed), "{end:?}");
                assert_eq!(answer, expected, "cut {cut}");
                assert_eq!(
                    answer.as_ref().is_some_and(ManagerLoginAnswer::is_credential_failure),
                    counts
                );
            }
        }
        // Logged in: the answer and every later frame pass unchanged.
        let mut ok = login_answer(0, br#"{"result":{}}"#);
        ok.extend_from_slice(&frame(0xb1, b"{}"));
        let (got, _, answer) = relay_answer(&ok, 2).await;
        assert_eq!((got, answer), (ok, Some(ManagerLoginAnswer::Accepted)));
        // Closed before a whole answer: nothing learnt.
        let (_, end, answer) = relay_answer(&[0, 0, 0, 9, 0x82, 0x08], 6).await;
        assert!(matches!(end, RelayEnd::DispatchClosed), "{end:?}");
        assert_eq!(answer, None);
        let (_, _, answer) = relay_answer(&[], 1).await;
        assert_eq!(answer, None);
    }

    #[tokio::test]
    async fn update_relay_forwards_frames_and_rejects_a_second_hello() {
        let (client_side, mut client) = duplex(1 << 16);
        let (system_side, mut system) = duplex(1 << 16);
        let task = tokio::spawn(run_update(client_side, system_side, 1024));
        // Requests and heartbeats go up unchanged; logins are not the update hello.
        for f in [
            frame(0x40, b"\0\0\0\x01{}"),
            frame(0x7f, &[0; 8]),
            frame(0x01, b"x"),
            frame(0x02, b"{}"),
        ] {
            client.write_all(&f).await.unwrap();
            let mut got = vec![0u8; f.len()];
            system.read_exact(&mut got).await.unwrap();
            assert_eq!(got, f);
        }
        // Large data frames come down unchanged.
        let data = frame(0xc1, &vec![7u8; 60_000]);
        system.write_all(&data).await.unwrap();
        let mut got = vec![0u8; data.len()];
        client.read_exact(&mut got).await.unwrap();
        assert_eq!(got, data);
        client.write_all(&frame(0x03, b"{}")).await.unwrap();
        let (end, frames) = task.await.unwrap();
        assert!(
            matches!(end, RelayEnd::LoginAfterLogin) && end.is_protocol_violation(),
            "{end:?}"
        );
        assert_eq!(frames, 4);
    }

    // ------------------------------------------------------------------------------------
    // Market-enabled relay
    // ------------------------------------------------------------------------------------

    use std::sync::{Arc, Mutex};

    use bytes::Bytes;
    use futures::StreamExt;
    use kunlun_common::account_id::FullAccount;
    use kunlun_common::market::{Market, Price};
    use kunlun_common::order_types::{OrdType, Side, TimeInForce};
    use kunlun_common::quote::client::{DesiredSet, SubscriptionEvent};
    use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate};
    use kunlun_common::quote::sub::MarketEvent;
    use kunlun_common::wire::client::{
        ClientCodec, Downstream, ExecReport, LoginResponse, MarketItem, MarketSubscribe, NewOrder, Upstream,
    };
    use tokio::io::DuplexStream;
    use tokio_util::codec::FramedRead;

    use crate::market::MarketHub;
    use crate::session::{Session, SessionLimits, MAX_PROTOCOL_ERRORS};

    const END: i64 = 1_793_584_800_000_000;

    fn fa() -> FullAccount {
        "A0010000001".parse().unwrap()
    }

    fn hub() -> (Arc<MarketHub>, Arc<Mutex<Vec<DesiredSet>>>) {
        let published = Arc::new(Mutex::new(Vec::new()));
        let p = published.clone();
        (
            Arc::new(MarketHub::new(20, move |d| p.lock().unwrap().push(d))),
            published,
        )
    }

    fn session(hub: &Arc<MarketHub>, rate: u32) -> Session {
        Session::new(
            hub.clone(),
            "127.0.0.1:5000".parse().unwrap(),
            SessionLimits::market(rate),
        )
    }

    fn login_response(account: FullAccount) -> Vec<u8> {
        Downstream::LoginResponse(LoginResponse {
            accepted: true,
            reject_code: 0,
            full_account: account,
            session_id: 9,
            server_time_ms: 1,
            text: "ok".into(),
        })
        .to_frame()
        .unwrap()
    }

    fn subscribe(request_id: u32, account: FullAccount, symbols: &[&str]) -> Vec<u8> {
        let items = symbols.iter().map(|s| MarketItem::new(Market::CnA, *s)).collect();
        Upstream::MarketSubscribe(MarketSubscribe {
            full_account: account,
            request_id,
            replace: false,
            items,
        })
        .to_frame()
        .unwrap()
    }

    fn order() -> Vec<u8> {
        Upstream::NewOrder(NewOrder {
            full_account: fa(),
            client_ref: 3,
            market: Some(Market::CnA),
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: OrdType::Limit,
            tif: TimeInForce::Day,
            price: Price::new(170_000, 2).unwrap(),
            qty: 100,
        })
        .to_frame()
        .unwrap()
    }

    fn report(seq: u64, size: usize) -> Vec<u8> {
        Downstream::ExecReport(ExecReport {
            reply_seq: seq,
            full_account: fa(),
            fix: Bytes::from(vec![b'x'; size]),
        })
        .to_frame()
        .unwrap()
    }

    fn bars(symbol: &str, close: &str) -> SubscriptionEvent {
        let bar = CnaBar {
            bar_end_us: END,
            open: close.into(),
            high: close.into(),
            low: close.into(),
            close: close.into(),
            volume: 100,
            is_final: true,
            rev: 1,
        };
        SubscriptionEvent::Events(vec![MarketEvent::Cna(CnaBarUpdate {
            symbol: symbol.into(),
            period_s: 300,
            trading_day: 20261102,
            bars: vec![bar],
            fetched_us: 1,
            source: "file".into(),
            fresh_until_us: END + 300_000_000,
        })])
    }

    async fn next(r: &mut FramedRead<tokio::io::ReadHalf<DuplexStream>, ClientCodec>) -> Downstream {
        tokio::time::timeout(std::time::Duration::from_secs(5), r.next())
            .await
            .expect("a frame in time")
            .expect("open")
            .expect("a whole frame")
    }

    async fn read_frame(r: &mut DuplexStream) -> Vec<u8> {
        let mut hdr = [0u8; 4];
        r.read_exact(&mut hdr).await.unwrap();
        let mut out = hdr.to_vec();
        out.resize(4 + u32::from_be_bytes(hdr) as usize, 0);
        r.read_exact(&mut out[4..]).await.unwrap();
        out
    }

    #[tokio::test]
    async fn market_requests_are_answered_here_and_end_with_the_connection() {
        let (hub, published) = hub();
        let (client_side, client) = duplex(1 << 16);
        let (dispatch_side, mut dispatch) = duplex(1 << 16);
        let task = tokio::spawn(run_with_session(client_side, dispatch_side, 65536, session(&hub, 100)));
        let (cr, mut cw) = tokio::io::split(client);
        let mut from_gw = FramedRead::new(cr, ClientCodec);

        // Before the login answer: not logged in.
        cw.write_all(&subscribe(1, fa(), &["600519"])).await.unwrap();
        match next(&mut from_gw).await {
            Downstream::Reject(r) => assert_eq!((r.code, r.ref_msg_type, r.client_ref), (2205, 0x20, 1)),
            other => panic!("{other:?}"),
        }
        dispatch.write_all(&login_response(fa())).await.unwrap();
        assert!(matches!(next(&mut from_gw).await, Downstream::LoginResponse(r) if r.accepted));

        // Another account: mismatch. The own account: answered here, never relayed.
        cw.write_all(&subscribe(2, "B0010000002".parse().unwrap(), &["600519"]))
            .await
            .unwrap();
        assert!(matches!(next(&mut from_gw).await, Downstream::Reject(r) if r.code == 2206 && r.client_ref == 2));
        cw.write_all(&subscribe(3, fa(), &["600519"])).await.unwrap();
        match next(&mut from_gw).await {
            Downstream::SubscribeResponse(r) => assert_eq!((r.request_id, r.active.len()), (3, 1)),
            other => panic!("{other:?}"),
        }
        assert_eq!(hub.refs(), vec![(MarketItem::new(Market::CnA, "600519"), 1)]);
        // A bars request (not served by this gateway) is rejected here too.
        let bars_request = Upstream::BarsRequest(kunlun_common::wire::client::BarsRequest {
            full_account: fa(),
            request_id: 4,
            market: Market::CnA,
            symbol: "600519".into(),
            period_s: 300,
            from_us: END - 3_600_000_000,
            to_us: END,
            cursor_us: 0,
            limit: 0,
            include_forming: false,
        });
        cw.write_all(&bars_request.to_frame().unwrap()).await.unwrap();
        assert!(
            matches!(next(&mut from_gw).await, Downstream::Reject(r) if r.code == 4004 && r.ref_msg_type == 0x22 && r.client_ref == 4)
        );
        cw.write_all(&order()).await.unwrap();
        assert_eq!(
            read_frame(&mut dispatch).await,
            order(),
            "the first frame dispatch sees after the login is the order"
        );

        // Pushed values reach the subscriber.
        hub.on_event(bars("600519", "1700.00"));
        assert!(
            matches!(next(&mut from_gw).await, Downstream::MarketData(d) if d.close == Price::new(170_000, 2).unwrap())
        );

        drop(cw);
        drop(from_gw);
        let (end, frames) = task.await.unwrap();
        assert!(matches!(end, RelayEnd::ClientClosed | RelayEnd::ClientIo(_)), "{end:?}");
        assert_eq!(frames, 1, "only the order was relayed");
        assert!(hub.refs().is_empty(), "the connection's subscriptions ended with it");
        assert!(published.lock().unwrap().last().unwrap().is_empty());
    }

    #[tokio::test]
    async fn dispatch_frames_go_first_whole_and_values_wait_conflated() {
        let (hub, _) = hub();
        let s = session(&hub, 100);
        let login = login_response(fa());
        let (raw, _) = kunlun_common::wire::client::decode_frame(&login).unwrap().unwrap();
        assert!(s.on_dispatch_frame(&raw));
        let item = MarketItem::new(Market::CnA, "600519");
        // Queued before the relay runs: an answer and three values of one symbol.
        assert!(hub.subscribe(
            s.id(),
            s.outbox(),
            &MarketSubscribe {
                full_account: fa(),
                request_id: 1,
                replace: false,
                items: vec![item.clone()]
            }
        ));
        for close in ["1700.00", "1701.00", "1702.00"] {
            hub.on_event(bars("600519", close));
        }
        // Dispatch has a burst of large reports ready at the same time.
        let (client_side, client) = duplex(1 << 22);
        let (dispatch_side, mut dispatch) = duplex(1 << 22);
        let burst: Vec<Vec<u8>> = (1..=200).map(|i| report(i, 4_000)).collect();
        for f in &burst {
            dispatch.write_all(f).await.unwrap();
        }
        let task = tokio::spawn(run_with_session(client_side, dispatch_side, 65536, s));
        let (cr, _cw) = tokio::io::split(client);
        let mut from_gw = FramedRead::new(cr, ClientCodec);
        for i in 1..=200u64 {
            match next(&mut from_gw).await {
                Downstream::ExecReport(er) => assert_eq!(
                    (er.reply_seq, er.fix.len()),
                    (i, 4_000),
                    "dispatch frames whole and in order"
                ),
                other => panic!("dispatch frame {i} expected first, got {other:?}"),
            }
        }
        assert!(matches!(next(&mut from_gw).await, Downstream::SubscribeResponse(_)));
        match next(&mut from_gw).await {
            Downstream::MarketData(d) => {
                assert_eq!(d.close, Price::new(170_200, 2).unwrap(), "only the latest value waited")
            }
            other => panic!("{other:?}"),
        }
        drop(dispatch);
        let (end, _) = task.await.unwrap();
        assert!(matches!(end, RelayEnd::DispatchClosed), "{end:?}");
        assert!(hub.refs().is_empty());
    }

    #[tokio::test]
    async fn malformed_and_too_frequent_requests_are_rejected() {
        let (hub, _) = hub();
        let (client_side, client) = duplex(1 << 20);
        let (dispatch_side, mut dispatch) = duplex(1 << 16);
        dispatch.write_all(&login_response(fa())).await.unwrap();
        let task = tokio::spawn(run_with_session(client_side, dispatch_side, 65536, session(&hub, 2)));
        let (cr, mut cw) = tokio::io::split(client);
        let mut from_gw = FramedRead::new(cr, ClientCodec);
        assert!(matches!(next(&mut from_gw).await, Downstream::LoginResponse(_)));
        // Two per second: the third request at once is over the limit.
        for id in 1..=3 {
            cw.write_all(&subscribe(id, fa(), &["600519"])).await.unwrap();
        }
        assert!(matches!(next(&mut from_gw).await, Downstream::SubscribeResponse(r) if r.request_id == 1));
        assert!(matches!(next(&mut from_gw).await, Downstream::SubscribeResponse(r) if r.request_id == 2));
        assert!(matches!(next(&mut from_gw).await, Downstream::Reject(r) if r.code == 6001 && r.client_ref == 3));
        drop(task);

        // Malformed requests: 4005 each, and the connection ends as a protocol violation.
        let (client_side, client) = duplex(1 << 20);
        let (dispatch_side, mut dispatch) = duplex(1 << 16);
        dispatch.write_all(&login_response(fa())).await.unwrap();
        let task = tokio::spawn(run_with_session(
            client_side,
            dispatch_side,
            65536,
            session(&hub, 1_000),
        ));
        let (cr, mut cw) = tokio::io::split(client);
        let mut from_gw = FramedRead::new(cr, ClientCodec);
        assert!(matches!(next(&mut from_gw).await, Downstream::LoginResponse(_)));
        let mut bad = subscribe(9, fa(), &["600519"]);
        bad[4 + 1 + 11 + 4] = 0x80;
        for _ in 0..MAX_PROTOCOL_ERRORS {
            cw.write_all(&bad).await.unwrap();
        }
        assert!(matches!(next(&mut from_gw).await, Downstream::Reject(r) if r.code == 4005 && r.client_ref == 9));
        let (end, _) = task.await.unwrap();
        assert!(
            matches!(end, RelayEnd::MarketProtocolErrors(n) if n == MAX_PROTOCOL_ERRORS),
            "{end:?}"
        );
        assert!(end.is_protocol_violation());
    }
}
