//! What went wrong with a turn, in the eight classes the healing rules tell apart, and what to do
//! about each. Pure: no I/O, the attempt number is an argument.

/// A failure of the link to the model, as the layers below report it.
#[derive(Debug, Clone, PartialEq)]
pub enum BrainError {
    /// The settings cannot work: a missing key, command or model, a Node that is too old
    Config(String),
    /// The agent wants a login first
    AuthRequired,
    /// The turn took longer than allowed
    Timeout,
    /// The agent's process ended
    Exited(String),
    /// The connection failed before an answer
    Network(String),
    /// The model's service answered with a failure status
    Http {
        /// Status code
        status: u16,
        /// The start of the body
        body: String,
    },
    /// The agent answered a request with a protocol error
    Rpc {
        /// JSON-RPC code
        code: i64,
        /// The agent's message
        message: String,
    },
    /// The stored session is gone on the agent's side
    SessionMissing(String),
    /// The turn ended without any text
    EmptyOutput,
    /// Anything else
    Other(String),
}

impl std::fmt::Display for BrainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BrainError::Config(m) | BrainError::Network(m) | BrainError::Other(m) | BrainError::Exited(m) => {
                f.write_str(m)
            }
            BrainError::SessionMissing(m) => write!(f, "session missing: {m}"),
            BrainError::AuthRequired => f.write_str("login required"),
            BrainError::Timeout => f.write_str("timed out"),
            BrainError::Http { status, body } => write!(f, "http {status}: {body}"),
            BrainError::Rpc { code, message } => write!(f, "rpc {code}: {message}"),
            BrainError::EmptyOutput => f.write_str("empty output"),
        }
    }
}

impl std::error::Error for BrainError {}

/// How a failure is dealt with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// The provider rejected the history (a tool call without its result); the session is dropped
    CorruptSession,
    /// The agent no longer has the session
    SessionMissing,
    /// A network failure, a rate limit, a server error, a process that died
    Transient,
    /// The turn ran out of time
    Timeout,
    /// The turn ended without text
    EmptyOutput,
    /// The provider refused the content
    ContentRejected,
    /// The settings or the login must change; nothing to retry
    Config,
    /// Anything else
    Unknown,
}

impl ErrorClass {
    /// The name written to the error ledger.
    pub fn name(self) -> &'static str {
        match self {
            ErrorClass::CorruptSession => "corrupt-session",
            ErrorClass::SessionMissing => "session-missing",
            ErrorClass::Transient => "transient",
            ErrorClass::Timeout => "timeout",
            ErrorClass::EmptyOutput => "empty-output",
            ErrorClass::ContentRejected => "content-rejected",
            ErrorClass::Config => "config",
            ErrorClass::Unknown => "unknown",
        }
    }
}

const REJECTED_WORDS: [&str; 6] = [
    "content_filter",
    "content policy",
    "content_policy",
    "safety",
    "sensitive",
    "moderation",
];
const CORRUPT_WORDS: [&str; 5] = [
    "tool_use",
    "tool_result",
    "tool_call_id",
    "tool call id",
    "messages with role 'tool'",
];

fn mentions(text: &str, words: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    words.iter().any(|w| lower.contains(w))
}

/// The class of a failure.
pub fn classify(e: &BrainError) -> ErrorClass {
    match e {
        BrainError::Config(_) | BrainError::AuthRequired => ErrorClass::Config,
        BrainError::Timeout => ErrorClass::Timeout,
        BrainError::Exited(_) | BrainError::Network(_) => ErrorClass::Transient,
        BrainError::SessionMissing(_) => ErrorClass::SessionMissing,
        BrainError::EmptyOutput => ErrorClass::EmptyOutput,
        BrainError::Http { status, body } => match *status {
            401 | 403 => ErrorClass::Config,
            404 if body.to_ascii_lowercase().contains("model") => ErrorClass::Config,
            429 | 500..=599 => ErrorClass::Transient,
            400 if mentions(body, &REJECTED_WORDS) => ErrorClass::ContentRejected,
            400 if mentions(body, &CORRUPT_WORDS) || body.to_ascii_lowercase().contains("invalid_request") => {
                ErrorClass::CorruptSession
            }
            _ => ErrorClass::Unknown,
        },
        BrainError::Rpc { code, message } => {
            let lower = message.to_ascii_lowercase();
            if lower.contains("session not found") || lower.contains("unknown session") {
                ErrorClass::SessionMissing
            } else if lower.contains("auth") && (lower.contains("required") || *code == -32000) {
                ErrorClass::Config
            } else if mentions(message, &REJECTED_WORDS) {
                ErrorClass::ContentRejected
            } else if mentions(message, &CORRUPT_WORDS) {
                ErrorClass::CorruptSession
            } else if lower.contains("rate limit") || lower.contains("overloaded") || lower.contains("429") {
                ErrorClass::Transient
            } else {
                ErrorClass::Unknown
            }
        }
        BrainError::Other(_) => ErrorClass::Unknown,
    }
}

/// What to do after a failure of some class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealPlan {
    /// Send the turn again
    pub retry: bool,
    /// Start a new session first
    pub fresh_session: bool,
    /// Send the short prompt: the persona's summary and the bare message
    pub slim_prompt: bool,
    /// Start the agent's process again
    pub restart_agent: bool,
    /// Wait this long before the retry
    pub backoff_ms: u64,
    /// What the player is told when the turn gives up
    pub user_message: Option<&'static str>,
}

const NONE: HealPlan = HealPlan {
    retry: false,
    fresh_session: false,
    slim_prompt: false,
    restart_agent: false,
    backoff_ms: 0,
    user_message: None,
};

/// The plan for a failure of `class` at its `attempt`-th retry (0: the first failure).
pub fn plan(class: ErrorClass, attempt: u32) -> HealPlan {
    let first = attempt == 0;
    match class {
        ErrorClass::Transient => HealPlan {
            retry: first,
            backoff_ms: 2_000 * u64::from(attempt + 1),
            user_message: Some("连接不稳，稍后再试"),
            ..NONE
        },
        ErrorClass::CorruptSession | ErrorClass::SessionMissing => HealPlan {
            retry: first,
            fresh_session: true,
            user_message: Some("对话记录出了问题，已开新对话"),
            ..NONE
        },
        ErrorClass::Timeout => HealPlan {
            fresh_session: true,
            user_message: Some("回应超时"),
            ..NONE
        },
        ErrorClass::EmptyOutput => HealPlan {
            retry: first,
            user_message: Some("昆仑酱没有回应"),
            ..NONE
        },
        ErrorClass::ContentRejected => HealPlan {
            retry: first,
            fresh_session: true,
            slim_prompt: true,
            user_message: Some("这句话没有被接受"),
            ..NONE
        },
        ErrorClass::Config => HealPlan {
            user_message: Some("AI 设置需要处理，请打开 设置 → AI"),
            ..NONE
        },
        ErrorClass::Unknown => HealPlan {
            user_message: Some("出了点问题"),
            ..NONE
        },
    }
}

/// Whether the next turn must start a new session: a turn that timed out may have left a tool
/// call without its result behind.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SessionHealth {
    needs_repair: bool,
}

impl SessionHealth {
    /// Takes the end of a failed turn.
    pub fn failed(&mut self, class: ErrorClass) {
        if plan(class, 0).fresh_session {
            self.needs_repair = true;
        }
    }

    /// Takes the end of a good turn.
    pub fn succeeded(&mut self) {
        self.needs_repair = false;
    }

    /// Whether the next turn starts a new session.
    pub fn fresh_session(&self) -> bool {
        self.needs_repair
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http(status: u16, body: &str) -> BrainError {
        BrainError::Http {
            status,
            body: body.into(),
        }
    }

    fn rpc(message: &str) -> BrainError {
        BrainError::Rpc {
            code: -32603,
            message: message.into(),
        }
    }

    #[test]
    fn classify_maps_each_failure_to_one_of_the_eight_classes() {
        let table = [
            (BrainError::Config("no key".into()), ErrorClass::Config),
            (BrainError::AuthRequired, ErrorClass::Config),
            (BrainError::Timeout, ErrorClass::Timeout),
            (BrainError::Exited("gone".into()), ErrorClass::Transient),
            (BrainError::Network("reset".into()), ErrorClass::Transient),
            (BrainError::SessionMissing("s1".into()), ErrorClass::SessionMissing),
            (BrainError::EmptyOutput, ErrorClass::EmptyOutput),
            (BrainError::Other("x".into()), ErrorClass::Unknown),
            (http(429, "slow down"), ErrorClass::Transient),
            (http(503, ""), ErrorClass::Transient),
            (http(401, "bad key"), ErrorClass::Config),
            (http(404, "The model `x` does not exist"), ErrorClass::Config),
            (
                http(400, "messages with role 'tool' must follow tool_calls"),
                ErrorClass::CorruptSession,
            ),
            (
                http(400, "{\"type\":\"invalid_request_error\"}"),
                ErrorClass::CorruptSession,
            ),
            (
                http(400, "content_filter: sensitive words"),
                ErrorClass::ContentRejected,
            ),
            (http(418, "teapot"), ErrorClass::Unknown),
            (rpc("Session not found: abc"), ErrorClass::SessionMissing),
            (rpc("Authentication required"), ErrorClass::Config),
            (rpc("blocked by content policy"), ErrorClass::ContentRejected),
            (
                rpc("tool_use ids were found without tool_result"),
                ErrorClass::CorruptSession,
            ),
            (rpc("rate limit exceeded"), ErrorClass::Transient),
            (rpc("boom"), ErrorClass::Unknown),
        ];
        for (error, class) in table {
            assert_eq!(classify(&error), class, "{error}");
        }
    }

    #[test]
    fn heal_plan_retries_transient_once_and_slims_the_prompt_for_rejected_content() {
        let t0 = plan(ErrorClass::Transient, 0);
        assert!(t0.retry && !t0.fresh_session);
        assert_eq!(t0.backoff_ms, 2_000);
        assert!(!plan(ErrorClass::Transient, 1).retry);
        let r = plan(ErrorClass::ContentRejected, 0);
        assert!(r.retry && r.slim_prompt && r.fresh_session);
        assert!(!plan(ErrorClass::ContentRejected, 1).retry);
        let c = plan(ErrorClass::CorruptSession, 0);
        assert!(c.retry && c.fresh_session && !c.slim_prompt);
        assert!(plan(ErrorClass::EmptyOutput, 0).retry);
        assert!(!plan(ErrorClass::EmptyOutput, 1).retry);
        for class in [ErrorClass::Config, ErrorClass::Unknown, ErrorClass::Timeout] {
            assert!(!plan(class, 0).retry, "{class:?}");
            assert!(plan(class, 0).user_message.is_some());
        }
    }

    #[test]
    fn a_timed_out_turn_marks_the_session_for_repair() {
        let mut health = SessionHealth::default();
        assert!(!health.fresh_session());
        health.failed(ErrorClass::Transient);
        assert!(!health.fresh_session());
        health.failed(ErrorClass::Timeout);
        assert!(health.fresh_session());
        health.succeeded();
        assert!(!health.fresh_session());
    }
}
