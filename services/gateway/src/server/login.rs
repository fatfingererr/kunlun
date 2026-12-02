//! First frame must be a login (or an update hello) and obey `max_frame_bytes`.
//!
//! Gateway leaves credential verification to dispatch (trading `0x01 Login`) and kunlun-system
//! (manager `0x02 ManagerLogin`), and the update hello (`0x03 UpdateHello`, no credentials) to
//! kunlun-system's client-update listener, and checks only the first frame's format so
//! unauthenticated connections do not consume their resources. It reads the first frame with
//! `read_exact` to avoid consuming later frames or retaining an extra buffer for relay. The first
//! frame's type decides where the connection goes ([`ConnectionKind`]).

use kunlun_common::account_id::FullAccount;
use kunlun_common::error::RejectCode;
use kunlun_common::manager::ops::Empty;
use kunlun_common::manager::{ManagerError, Reply};
use kunlun_common::wire::client::{Downstream, LoginResponse, MsgType};
use kunlun_common::wire::manager::{is_manager_login, ManagerDownstream, ManagerLoginResponse};
use kunlun_common::wire::update::{hello_refusal, is_update_hello, UpdateError};
use tokio::io::{AsyncRead, AsyncReadExt};

/// First-frame error.
#[derive(Debug)]
pub enum FirstFrameError {
    /// Read failure or peer close.
    Io(std::io::Error),
    /// Zero length or above the limit.
    BadLength(usize),
    /// Frame is neither a trading Login, a manager login nor an update hello.
    NotLogin(u8),
}

/// Where a connection goes, by the type of its first frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    /// `0x01 Login`: a trading client, relayed to dispatch.
    Trading,
    /// `0x02 ManagerLogin`: a manager-app, relayed to kunlun-system's manager listener (K24).
    Manager,
    /// `0x03 UpdateHello`: a trading App checking for or downloading an update, relayed to
    /// kunlun-system's client-update listener (K29).
    Update,
}

impl ConnectionKind {
    /// Kind of a complete first frame read by [`read_login_frame`].
    pub fn of(frame: &[u8]) -> Self {
        match frame.get(4) {
            Some(&t) if is_manager_login(t) => ConnectionKind::Manager,
            Some(&t) if is_update_hello(t) => ConnectionKind::Update,
            _ => ConnectionKind::Trading,
        }
    }
}

impl std::fmt::Display for FirstFrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FirstFrameError::Io(e) => write!(f, "read failed: {e}"),
            FirstFrameError::BadLength(n) => write!(f, "invalid frame length: {n}"),
            FirstFrameError::NotLogin(t) => write!(f, "first frame is not a login or an update hello: 0x{t:02X}"),
        }
    }
}

/// Read a complete trading Login, manager login or update hello frame, including `u32 len` and
/// `msg_type`.
pub async fn read_login_frame<R>(r: &mut R, max_frame: usize) -> Result<Vec<u8>, FirstFrameError>
where
    R: AsyncRead + Unpin,
{
    let mut hdr = [0u8; 5];
    r.read_exact(&mut hdr[..4]).await.map_err(FirstFrameError::Io)?;
    let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
    if len == 0 || len > max_frame {
        return Err(FirstFrameError::BadLength(len));
    }
    r.read_exact(&mut hdr[4..5]).await.map_err(FirstFrameError::Io)?;
    if hdr[4] != MsgType::Login.as_u8() && !is_manager_login(hdr[4]) && !is_update_hello(hdr[4]) {
        return Err(FirstFrameError::NotLogin(hdr[4]));
    }
    let mut frame = Vec::with_capacity(4 + len);
    frame.extend_from_slice(&hdr);
    frame.resize(4 + len, 0);
    r.read_exact(&mut frame[5..]).await.map_err(FirstFrameError::Io)?;
    Ok(frame)
}

/// Account in a Login frame (`[len 4][type 1][kind 1][11B full_account]...`).
pub fn login_account(frame: &[u8]) -> Option<FullAccount> {
    frame.get(6..17).and_then(|b| FullAccount::from_wire(b).ok())
}

/// Login response when dispatch is unreachable; return `None` and disconnect if the account cannot be decoded.
pub fn unavailable_response(frame: &[u8], now_ms: u64) -> Option<Vec<u8>> {
    let full_account = login_account(frame)?;
    Downstream::LoginResponse(LoginResponse {
        accepted: false,
        reject_code: RejectCode::DownstreamUnavailable.as_u16(),
        full_account,
        session_id: 0,
        server_time_ms: now_ms,
        text: "dispatch temporarily unavailable".into(),
    })
    .to_frame()
    .ok()
}

/// Catalog code of a refused manager login: `downstream_unavailable` (retriable).
pub const MANAGER_UNAVAILABLE: u32 = 6003;

/// `reason` of a manager login refused because this gateway does not relay manager connections.
pub const REASON_NOT_SERVED: &str = "not_served";
/// `reason` of a manager login refused because kunlun-system could not be reached.
pub const REASON_SYSTEM_UNAVAILABLE: &str = "system_unavailable";

/// `0x82 ManagerLoginResponse` refusing a manager login with E6003 and `reason`.
pub fn manager_unavailable_response(reason: &str, message: &str) -> Option<Vec<u8>> {
    let reply: Reply<Empty> = Reply::err(ManagerError::from_code(MANAGER_UNAVAILABLE, message).with_reason(reason));
    let json = reply.encode().ok()?;
    ManagerDownstream::LoginResponse(ManagerLoginResponse {
        status: reply.status(),
        json: json.into(),
    })
    .to_frame()
    .ok()
}

/// Catalog code of an update hello refused because this gateway does not relay update
/// connections: `unsupported_message` (not retriable).
pub const UPDATE_NOT_SERVED: u32 = 4004;
/// Catalog code of an update hello refused because kunlun-system could not be reached:
/// `downstream_unavailable` (retriable).
pub const UPDATE_UNAVAILABLE: u32 = 6003;

/// `0x83 UpdateHelloResponse` refusing an update hello with catalog `code` and `reason`.
pub fn update_refusal_response(code: u32, reason: &str, message: &str) -> Option<Vec<u8>> {
    hello_refusal(&UpdateError::from_code(code, message).with_reason(reason))
        .to_frame()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::client_update::AppVersion;
    use kunlun_common::manager::{LoginCredential, LoginRequest, Secret, MANAGER_PROTOCOL_VERSION};
    use kunlun_common::wire::client::{decode_frame, Credential, Login, Upstream};
    use kunlun_common::wire::manager::{ManagerLogin, ManagerUpstream};
    use kunlun_common::wire::update::{Hello, HelloResult, UpdateDownstream, UpdateHello, UpdateReply, UpdateUpstream};

    fn login_bytes() -> Vec<u8> {
        Upstream::Login(Login {
            full_account: "A0010000001".parse().unwrap(),
            credential: Credential::Password("pw".into()),
        })
        .to_frame()
        .unwrap()
    }

    #[tokio::test]
    async fn reads_exactly_one_login_frame() {
        let mut data = login_bytes();
        let n = data.len();
        data.extend_from_slice(b"trailing");
        let mut r = &data[..];
        let f = read_login_frame(&mut r, 65536).await.unwrap();
        assert_eq!(f.len(), n);
        assert_eq!(r, b"trailing");
        assert_eq!(login_account(&f), Some("A0010000001".parse().unwrap()));
    }

    fn manager_login_bytes() -> Vec<u8> {
        let login = LoginRequest {
            credential: LoginCredential::Password {
                username: "admin".into(),
                password: Secret::new("admin-password"),
            },
            protocol_version: MANAGER_PROTOCOL_VERSION,
            client_version: None,
        };
        ManagerUpstream::Login(ManagerLogin {
            json: login.encode().unwrap().into(),
        })
        .to_frame()
        .unwrap()
    }

    #[tokio::test]
    async fn reads_a_manager_login_and_tells_the_kinds_apart() {
        let mut data = manager_login_bytes();
        let n = data.len();
        data.extend_from_slice(b"next");
        let mut r = &data[..];
        let f = read_login_frame(&mut r, 65536).await.unwrap();
        assert_eq!(f.len(), n);
        assert_eq!(r, b"next");
        assert_eq!(ConnectionKind::of(&f), ConnectionKind::Manager);
        assert_eq!(ConnectionKind::of(&login_bytes()), ConnectionKind::Trading);
        // Other request types of the manager protocol are not a first frame.
        let request = [0u8, 0, 0, 7, 0x30, 0, 0, 0, 1, b'{', b'}'];
        assert!(matches!(
            read_login_frame(&mut &request[..], 65536).await,
            Err(FirstFrameError::NotLogin(0x30))
        ));
    }

    #[tokio::test]
    async fn reads_an_update_hello() {
        let hello = Hello::new(
            "kunlun-trading-app",
            "windows",
            "x86_64-pc-windows-msvc",
            AppVersion::new(0, 0, 1),
        );
        let mut data = UpdateUpstream::Hello(UpdateHello {
            json: hello.encode().unwrap().into(),
        })
        .to_frame()
        .unwrap();
        let n = data.len();
        data.extend_from_slice(b"next");
        let mut r = &data[..];
        let f = read_login_frame(&mut r, 65536).await.unwrap();
        assert_eq!(f.len(), n);
        assert_eq!(r, b"next");
        assert_eq!(ConnectionKind::of(&f), ConnectionKind::Update);
        // A request of the update protocol is not a first frame.
        let request = [0u8, 0, 0, 7, 0x40, 0, 0, 0, 1, b'{', b'}'];
        assert!(matches!(
            read_login_frame(&mut &request[..], 65536).await,
            Err(FirstFrameError::NotLogin(0x40))
        ));
    }

    #[test]
    fn update_refusals_are_0x83_with_the_code_as_status() {
        for (code, reason, retriable) in [
            (UPDATE_NOT_SERVED, REASON_NOT_SERVED, false),
            (UPDATE_UNAVAILABLE, REASON_SYSTEM_UNAVAILABLE, true),
        ] {
            let f = update_refusal_response(code, reason, "refused").unwrap();
            let (raw, _) = decode_frame(&f).unwrap().unwrap();
            let UpdateDownstream::HelloResponse(r) = UpdateDownstream::from_raw(&raw).unwrap() else {
                panic!("not a hello response");
            };
            assert_eq!(u32::from(r.status), code);
            let e = UpdateReply::<HelloResult>::decode(&r.json).unwrap().error.unwrap();
            assert_eq!(
                (e.code, e.retriable, e.reason.as_deref()),
                (code, retriable, Some(reason))
            );
        }
    }

    #[test]
    fn manager_unavailable_response_is_a_retriable_0x82() {
        let f = manager_unavailable_response(REASON_SYSTEM_UNAVAILABLE, "kunlun-system is unreachable").unwrap();
        let (raw, _) = decode_frame(&f).unwrap().unwrap();
        let ManagerDownstream::LoginResponse(r) = ManagerDownstream::from_raw(&raw).unwrap() else {
            panic!("not a login response");
        };
        assert_eq!(r.status, 6003);
        let e = Reply::<Empty>::decode(&r.json).unwrap().error.unwrap();
        assert_eq!(
            (e.code, e.slug.as_str(), e.retriable, e.reason.as_deref()),
            (6003, "downstream_unavailable", true, Some("system_unavailable"))
        );
    }

    #[tokio::test]
    async fn rejects_non_login_and_bad_length() {
        let data = [0u8, 0, 0, 2, 0x10, 0];
        assert!(matches!(
            read_login_frame(&mut &data[..], 65536).await,
            Err(FirstFrameError::NotLogin(0x10))
        ));
        let data = [0u8, 1, 0, 1, 0x01];
        assert!(matches!(
            read_login_frame(&mut &data[..], 65536).await,
            Err(FirstFrameError::BadLength(65537))
        ));
        let data = [0u8, 0, 0, 0];
        assert!(matches!(
            read_login_frame(&mut &data[..], 65536).await,
            Err(FirstFrameError::BadLength(0))
        ));
        let data = [0u8, 0];
        assert!(matches!(
            read_login_frame(&mut &data[..], 65536).await,
            Err(FirstFrameError::Io(_))
        ));
    }

    #[test]
    fn unavailable_response_is_login_response() {
        let f = unavailable_response(&login_bytes(), 5).unwrap();
        let (raw, _) = decode_frame(&f).unwrap().unwrap();
        match Downstream::from_raw(&raw).unwrap() {
            Downstream::LoginResponse(r) => {
                assert!(!r.accepted);
                assert_eq!(r.reject_code, RejectCode::DownstreamUnavailable.as_u16());
            }
            other => panic!("{other:?}"),
        }
        assert!(unavailable_response(&[0, 0, 0, 1, 1], 0).is_none());
    }
}
