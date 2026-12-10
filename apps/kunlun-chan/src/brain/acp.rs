//! The agent protocol client: the one file that talks to the protocol library. It starts the agent's
//! process, runs the connection on a task of its own and offers the calls the runner needs as
//! plain async methods. The client declares that it reads text files below the working folder,
//! writes none and runs no terminal, and allows a tool of the agent only when it is one of ours.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema as s;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Agent, ByteStreams, Client};
use tokio::sync::{mpsc, oneshot};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use super::errors::BrainError;
use super::proc::{self, ChildGuard, SpawnSpec};

/// How long the agent has to answer a cancelled turn before the turn is given up.
pub const CANCEL_GRACE: Duration = Duration::from_secs(3);
/// The longest a chat or decision turn may run in all, however busy the agent keeps telling it is.
pub const TURN_CAP: Duration = Duration::from_secs(300);
/// How long the agent has to answer `initialize`.
pub const INIT_TIMEOUT: Duration = Duration::from_secs(60);
/// The name of the tool server in the agent's list; the agent's own names for our tools carry it.
pub const SERVER_NAME: &str = "kunlun";
/// The tools of ours, by the name the agent may call them.
pub const OUR_TOOLS: [&str; 17] = [
    "search_instruments",
    "get_market",
    "get_volume_profile",
    "get_signals",
    "get_account",
    "get_recent_activity",
    "get_state",
    "get_journal",
    "memory_remember",
    "memory_search",
    "express",
    "list_chart_objects",
    "get_chart_object",
    "create_chart_object",
    "update_chart_object",
    "delete_chart_object",
    "chart_objects_batch",
];

/// A way of logging in the agent offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthMethodInfo {
    /// The id to authenticate with
    pub id: String,
    /// The name to show
    pub name: String,
    /// What it does
    pub description: Option<String>,
    /// It needs a terminal, which the client has none of
    pub terminal: bool,
}

/// What the agent said it can do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// It can load a stored session
    pub load_session: bool,
    /// It takes a system prompt
    pub system_prompt: bool,
    /// It deletes a session when asked to
    pub delete_session: bool,
    /// It connects to tool servers over HTTP
    pub mcp_http: bool,
    /// How to log in
    pub auth_methods: Vec<AuthMethodInfo>,
    /// The agent's name
    pub agent_name: Option<String>,
    /// The agent's version
    pub agent_version: Option<String>,
}

/// A setting of a session the agent lets the client change, as far as the client cares: its id, what
/// it is for and the values it offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOption {
    /// The id to set it by
    pub id: String,
    /// What it is for (`thought_level`, `model`, `mode`, ...), when the agent says
    pub category: Option<String>,
    /// The values it offers; empty for a setting that is not a choice
    pub values: Vec<String>,
}

/// A tool server for the agent to connect to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerSpec {
    /// Over HTTP
    Http {
        /// The name the agent knows it by
        name: String,
        /// The address
        url: String,
        /// Headers of every request
        headers: Vec<(String, String)>,
    },
    /// A command the agent starts
    Stdio {
        /// The name the agent knows it by
        name: String,
        /// The program
        command: PathBuf,
        /// Arguments
        args: Vec<String>,
        /// Environment
        env: Vec<(String, String)>,
    },
}

impl McpServerSpec {
    fn to_schema(&self) -> s::McpServer {
        match self {
            McpServerSpec::Http { name, url, headers } => s::McpServer::Http(
                s::McpServerHttp::new(name.clone(), url.clone()).headers(
                    headers
                        .iter()
                        .map(|(k, v)| s::HttpHeader::new(k.clone(), v.clone()))
                        .collect(),
                ),
            ),
            McpServerSpec::Stdio {
                name,
                command,
                args,
                env,
            } => s::McpServer::Stdio(
                s::McpServerStdio::new(name.clone(), command.clone())
                    .args(args.clone())
                    .env(
                        env.iter()
                            .map(|(k, v)| s::EnvVariable::new(k.clone(), v.clone()))
                            .collect(),
                    ),
            ),
        }
    }
}

/// What an agent tells while it works on a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// A piece of the answer
    Text(String),
    /// A piece of its thinking
    Thought(String),
    /// A tool call began or moved on
    ToolCall {
        /// The call, within the turn
        id: String,
        /// The tool as the agent names it; empty when an update of the call does not name it again
        name: String,
        /// Where it stands, when the update says
        status: Option<ToolStatus>,
    },
}

/// Where a tool call stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    /// Not running yet: its input streams or it waits for approval
    Pending,
    /// Running
    Running,
    /// Finished
    Done,
    /// Failed
    Failed,
}

impl ToolStatus {
    /// Whether the call is over.
    pub fn ended(self) -> bool {
        matches!(self, ToolStatus::Done | ToolStatus::Failed)
    }
}

/// The status of the protocol as ours; a status this client does not know is taken as running.
fn status_of(status: s::ToolCallStatus) -> ToolStatus {
    match status {
        s::ToolCallStatus::Pending => ToolStatus::Pending,
        s::ToolCallStatus::Completed => ToolStatus::Done,
        s::ToolCallStatus::Failed => ToolStatus::Failed,
        _ => ToolStatus::Running,
    }
}

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    /// The agent finished
    Done,
    /// The agent stopped because it was asked to
    Cancelled,
    /// The agent ran out of room (tokens or steps)
    Truncated,
}

/// What the client lets the agent do.
#[derive(Clone)]
pub struct Hooks {
    /// The folder whose files the agent may read
    pub read_root: PathBuf,
    /// Applied to what the agent reads before it goes back to it
    pub scrub: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// Told of what the client refused or allowed, for the log
    pub note: Arc<dyn Fn(String) + Send + Sync>,
}

impl Hooks {
    /// Hooks that read below `root`, scrub nothing and log nothing.
    pub fn plain(root: &Path) -> Hooks {
        Hooks {
            read_root: root.to_path_buf(),
            scrub: Arc::new(|t| t.to_string()),
            note: Arc::new(|_| {}),
        }
    }
}

enum Cmd {
    Authenticate {
        method: String,
        reply: oneshot::Sender<Result<(), BrainError>>,
    },
    NewSession {
        cwd: PathBuf,
        mcp: Vec<McpServerSpec>,
        system_prompt: Option<String>,
        reply: oneshot::Sender<Result<(String, Vec<SessionOption>), BrainError>>,
    },
    SetOption {
        session: String,
        option: String,
        value: String,
        reply: oneshot::Sender<Result<(), BrainError>>,
    },
    DeleteSession {
        session: String,
    },
    LoadSession {
        id: String,
        cwd: PathBuf,
        mcp: Vec<McpServerSpec>,
        reply: oneshot::Sender<Result<(), BrainError>>,
    },
    Prompt {
        session: String,
        text: String,
        sink: mpsc::UnboundedSender<Update>,
        reply: oneshot::Sender<Result<TurnEnd, BrainError>>,
    },
    Cancel {
        session: String,
    },
}

/// A connection to a started agent.
pub struct AcpConnection {
    tx: mpsc::UnboundedSender<Cmd>,
    caps: Capabilities,
    task: AbortOnDrop,
    bare: BareSessions,
}

/// The sessions that are offered no tool: every request for permission in them is refused, ours
/// included.
type BareSessions = Arc<Mutex<HashSet<String>>>;

/// Cancels one session's turn.
#[derive(Clone)]
pub struct Canceller {
    tx: mpsc::UnboundedSender<Cmd>,
    session: String,
}

impl Canceller {
    /// Asks the agent to stop the turn.
    pub fn cancel(&self) {
        let _ = self.tx.send(Cmd::Cancel {
            session: self.session.clone(),
        });
    }
}

/// A task that ends with its owner.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl std::fmt::Debug for AcpConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpConnection").field("caps", &self.caps).finish()
    }
}

/// The turn that is running: the session and where its updates go.
type Current = Arc<Mutex<Option<(String, mpsc::UnboundedSender<Update>)>>>;

fn exited() -> BrainError {
    BrainError::Exited("the agent's process ended".to_string())
}

/// Waits for the agent's `answer` on a task of its own and hands it to `reply`, so that the loop that
/// takes the commands is free for the next one while an agent that has gone quiet keeps its request.
/// A caller that gave up (its `reply` is dropped) takes the request back: the answer is dropped,
/// which tells the agent to forget it, and the task ends.
fn relay<T: Send + 'static>(
    answer: impl std::future::Future<Output = Result<T, BrainError>> + Send + 'static,
    mut reply: oneshot::Sender<Result<T, BrainError>>,
) {
    tokio::spawn(async move {
        let answered = tokio::select! {
            r = answer => Some(r),
            () = reply.closed() => None,
        };
        if let Some(r) = answered {
            let _ = reply.send(r);
        }
    });
}

/// The failure the protocol library reported, as ours.
fn from_sdk(e: agent_client_protocol::Error) -> BrainError {
    if agent_client_protocol::is_connection_terminated(&e) || agent_client_protocol::is_incoming_transport_closed(&e) {
        return exited();
    }
    let code = i64::from(i32::from(e.code));
    let mut message = e.message.clone();
    if let Some(data) = &e.data {
        let mut extra = data.to_string();
        extra.truncate(600);
        message = format!("{message} {extra}");
    }
    if code == -32000 {
        return BrainError::AuthRequired;
    }
    BrainError::Rpc { code, message }
}

fn capabilities_of(init: &s::InitializeResponse) -> Capabilities {
    let auth_methods = init
        .auth_methods
        .iter()
        .map(|m| match m {
            s::AuthMethod::Agent(a) => AuthMethodInfo {
                id: a.id.to_string(),
                name: a.name.clone(),
                description: a.description.clone(),
                terminal: false,
            },
            other => {
                let (id, name, description) = match other {
                    s::AuthMethod::Terminal(t) => (t.id.to_string(), t.name.clone(), t.description.clone()),
                    _ => (String::new(), String::new(), None),
                };
                AuthMethodInfo {
                    id,
                    name,
                    description,
                    terminal: true,
                }
            }
        })
        .filter(|m| !m.id.is_empty())
        .collect();
    Capabilities {
        load_session: init.agent_capabilities.load_session,
        system_prompt: init.agent_capabilities.session_capabilities.system_prompt.is_some(),
        delete_session: init.agent_capabilities.session_capabilities.delete.is_some(),
        mcp_http: init.agent_capabilities.mcp_capabilities.http,
        auth_methods,
        agent_name: init
            .agent_info
            .as_ref()
            .map(|i| i.title.clone().unwrap_or_else(|| i.name.clone())),
        agent_version: init.agent_info.as_ref().map(|i| i.version.clone()),
    }
}

fn to_update(u: &s::SessionUpdate) -> Option<Update> {
    let text_of = |c: &s::ContentChunk| match &c.content {
        s::ContentBlock::Text(t) => Some(t.text.clone()),
        _ => None,
    };
    match u {
        s::SessionUpdate::AgentMessageChunk(c) => text_of(c).map(Update::Text),
        s::SessionUpdate::AgentThoughtChunk(c) => text_of(c).map(Update::Thought),
        s::SessionUpdate::ToolCall(t) => Some(Update::ToolCall {
            id: t.tool_call_id.0.to_string(),
            name: t.name.clone().unwrap_or_else(|| t.title.clone()),
            status: Some(status_of(t.status)),
        }),
        s::SessionUpdate::ToolCallUpdate(t) => Some(Update::ToolCall {
            id: t.tool_call_id.0.to_string(),
            name: t
                .fields
                .name
                .clone()
                .or_else(|| t.fields.title.clone())
                .unwrap_or_default(),
            status: t.fields.status.map(status_of),
        }),
        _ => None,
    }
}

fn options_of(options: Option<&[s::SessionConfigOption]>) -> Vec<SessionOption> {
    let category = |c: &s::SessionConfigOptionCategory| match c {
        s::SessionConfigOptionCategory::Mode => "mode".to_string(),
        s::SessionConfigOptionCategory::Model => "model".to_string(),
        s::SessionConfigOptionCategory::ModelConfig => "model_config".to_string(),
        s::SessionConfigOptionCategory::ThoughtLevel => "thought_level".to_string(),
        s::SessionConfigOptionCategory::Other(name) => name.clone(),
        _ => String::new(),
    };
    options
        .unwrap_or_default()
        .iter()
        .map(|o| {
            let values = match &o.kind {
                s::SessionConfigKind::Select(select) => match &select.options {
                    s::SessionConfigSelectOptions::Ungrouped(list) => {
                        list.iter().map(|v| v.value.0.to_string()).collect()
                    }
                    s::SessionConfigSelectOptions::Grouped(groups) => groups
                        .iter()
                        .flat_map(|g| g.options.iter().map(|v| v.value.0.to_string()))
                        .collect(),
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            };
            SessionOption {
                id: o.id.0.to_string(),
                category: o.category.as_ref().map(category).filter(|c| !c.is_empty()),
                values,
            }
        })
        .collect()
}

/// Whether a tool the agent wants to run is one of ours.
pub fn is_our_tool(name: Option<&str>, title: Option<&str>) -> bool {
    let ours = |t: &str| {
        let lower = t.to_ascii_lowercase();
        lower.contains(SERVER_NAME) || OUR_TOOLS.iter().any(|n| lower == *n)
    };
    name.is_some_and(ours) || title.is_some_and(ours)
}

/// The text of `path` inside `root`, from line `line` (1-based) for at most `limit` lines.
fn read_inside(root: &Path, path: &Path, line: Option<u32>, limit: Option<u32>) -> Result<String, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let target = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let target = target.canonicalize().map_err(|e| e.to_string())?;
    if !target.starts_with(&root) {
        return Err("the file is outside the working folder".to_string());
    }
    let text = std::fs::read_to_string(&target).map_err(|e| e.to_string())?;
    if line.is_none() && limit.is_none() {
        return Ok(text);
    }
    let from = line.map_or(0, |l| l.saturating_sub(1) as usize);
    let take = limit.map_or(usize::MAX, |l| l as usize);
    Ok(text.lines().skip(from).take(take).collect::<Vec<_>>().join("\n"))
}

impl AcpConnection {
    /// Starts the agent of `spec` and runs `initialize`. Must be called inside a tokio runtime.
    pub async fn connect(spec: &SpawnSpec, hooks: Hooks) -> Result<AcpConnection, BrainError> {
        let mut guard: ChildGuard = proc::spawn(spec).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                BrainError::Config(format!("找不到代理程序：{}", spec.program.display()))
            } else {
                BrainError::Exited(format!("cannot start the agent: {e}"))
            }
        })?;
        let (Some(stdin), Some(stdout)) = (guard.take_stdin(), guard.take_stdout()) else {
            return Err(BrainError::Exited("the agent has no pipes".to_string()));
        };
        let transport = ByteStreams::new(stdin.compat_write(), stdout.compat());
        let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
        let (caps_tx, caps_rx) = oneshot::channel::<Result<Capabilities, BrainError>>();
        let current: Current = Arc::new(Mutex::new(None));
        let notify_current = current.clone();
        let hooks_for_read = hooks.clone();
        let hooks_for_permission = hooks.clone();
        let bare: BareSessions = Arc::default();
        let bare_for_permission = bare.clone();

        let task = tokio::spawn(async move {
            let _guard = guard;
            let result = Client
                .v1()
                .on_receive_notification(
                    async move |n: s::SessionNotification, _cx| {
                        let session = n.session_id.to_string();
                        let update = to_update(&n.update);
                        if let (Some(update), Ok(cur)) = (update, notify_current.lock()) {
                            if let Some((id, sink)) = cur.as_ref() {
                                if *id == session {
                                    let _ = sink.send(update);
                                }
                            }
                        }
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |req: s::RequestPermissionRequest, responder, _cx| {
                        let ours = is_our_tool(req.tool_call.fields.name.as_deref(), req.tool_call.fields.title.as_deref());
                        let pick = |kinds: &[s::PermissionOptionKind]| {
                            kinds
                                .iter()
                                .find_map(|k| req.options.iter().find(|o| o.kind == *k).map(|o| o.option_id.clone()))
                        };
                        let name = req
                            .tool_call
                            .fields
                            .name
                            .clone()
                            .or_else(|| req.tool_call.fields.title.clone())
                            .unwrap_or_default();
                        let is_bare = bare_for_permission
                            .lock()
                            .is_ok_and(|b| b.contains(&req.session_id.to_string()));
                        let outcome = if ours && !is_bare {
                            pick(&[s::PermissionOptionKind::AllowOnce, s::PermissionOptionKind::AllowAlways])
                        } else {
                            None
                        };
                        (hooks_for_permission.note)(format!(
                            "acp.permission tool={name:?} allowed={} bare={is_bare}",
                            outcome.is_some()
                        ));
                        match outcome {
                            Some(id) => responder.respond(s::RequestPermissionResponse::new(
                                s::RequestPermissionOutcome::Selected(s::SelectedPermissionOutcome::new(id)),
                            )),
                            None => responder.respond(s::RequestPermissionResponse::new(
                                s::RequestPermissionOutcome::Cancelled,
                            )),
                        }
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |req: s::ReadTextFileRequest, responder, _cx| {
                        match read_inside(&hooks_for_read.read_root, &req.path, req.line, req.limit) {
                            Ok(text) => {
                                let text = (hooks_for_read.scrub)(&text);
                                responder.respond(s::ReadTextFileResponse::new(text))
                            }
                            Err(e) => {
                                (hooks_for_read.note)(format!("acp.read.refused err=\"{e}\""));
                                responder.respond_with_error(agent_client_protocol::Error::invalid_params().data(e))
                            }
                        }
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, async move |cx: ConnectionTo<Agent>| {
                    let init = cx
                        .send_request(
                            s::InitializeRequest::new(ProtocolVersion::V1)
                                .client_capabilities(
                                    s::ClientCapabilities::new()
                                        .fs(s::FileSystemCapabilities::new().read_text_file(true).write_text_file(false))
                                        .terminal(false),
                                )
                                .client_info(s::Implementation::new("kunlun-chan", env!("CARGO_PKG_VERSION"))),
                        )
                        .block_task()
                        .await;
                    let init = match init {
                        Ok(i) => i,
                        Err(e) => {
                            let _ = caps_tx.send(Err(from_sdk(e.clone())));
                            return Err(e);
                        }
                    };
                    let _ = caps_tx.send(Ok(capabilities_of(&init)));
                    while let Some(cmd) = rx.recv().await {
                        match cmd {
                            Cmd::Authenticate { method, reply } => {
                                let answer = cx.send_request(s::AuthenticateRequest::new(method)).block_task();
                                relay(async move { answer.await.map(|_| ()).map_err(from_sdk) }, reply);
                            }
                            Cmd::NewSession { cwd, mcp, system_prompt, reply } => {
                                let mut req = s::NewSessionRequest::new(cwd)
                                    .mcp_servers(mcp.iter().map(McpServerSpec::to_schema).collect());
                                if let Some(p) = system_prompt {
                                    req = req.system_prompt(s::SystemPrompt::new(vec![s::ContentBlock::Text(
                                        s::TextContent::new(p),
                                    )]));
                                }
                                let answer = cx.send_request(req).block_task();
                                relay(
                                    async move {
                                        answer
                                            .await
                                            .map(|r| (r.session_id.to_string(), options_of(r.config_options.as_deref())))
                                            .map_err(from_sdk)
                                    },
                                    reply,
                                );
                            }
                            Cmd::SetOption { session, option, value, reply } => {
                                let answer = cx
                                    .send_request(s::SetSessionConfigOptionRequest::new(session, option, value.as_str()))
                                    .block_task();
                                relay(async move { answer.await.map(|_| ()).map_err(from_sdk) }, reply);
                            }
                            Cmd::DeleteSession { session } => {
                                cx.send_request(s::DeleteSessionRequest::new(session)).detach();
                            }
                            Cmd::LoadSession { id, cwd, mcp, reply } => {
                                let answer = cx
                                    .send_request(
                                        s::LoadSessionRequest::new(id, cwd)
                                            .mcp_servers(mcp.iter().map(McpServerSpec::to_schema).collect()),
                                    )
                                    .block_task();
                                relay(
                                    async move {
                                        answer.await.map(|_| ()).map_err(|e| match from_sdk(e) {
                                            BrainError::Rpc { message, .. } => BrainError::SessionMissing(message),
                                            other => other,
                                        })
                                    },
                                    reply,
                                );
                            }
                            Cmd::Prompt { session, text, sink, reply } => {
                                if let Ok(mut cur) = current.lock() {
                                    *cur = Some((session.clone(), sink));
                                }
                                let req = s::PromptRequest::new(
                                    session.clone(),
                                    vec![s::ContentBlock::Text(s::TextContent::new(text))],
                                );
                                let mut fut = Box::pin(cx.send_request(req).block_task());
                                let mut cancelled_at: Option<tokio::time::Instant> = None;
                                let outcome = loop {
                                    let grace = async {
                                        match cancelled_at {
                                            Some(at) => tokio::time::sleep_until(at + CANCEL_GRACE).await,
                                            None => std::future::pending().await,
                                        }
                                    };
                                    tokio::select! {
                                        r = &mut fut => break r.map_err(from_sdk),
                                        c = rx.recv() => match c {
                                            Some(Cmd::Cancel { session: sid }) if sid == session => {
                                                let _ = cx.send_notification(s::CancelNotification::new(sid));
                                                cancelled_at.get_or_insert_with(tokio::time::Instant::now);
                                            }
                                            Some(Cmd::Prompt { reply, .. }) => {
                                                let _ = reply.send(Err(BrainError::Other("a turn is already running".into())));
                                            }
                                            Some(_) => {}
                                            None => break Err(exited()),
                                        },
                                        () = grace => break Err(BrainError::Timeout),
                                    }
                                };
                                if let Ok(mut cur) = current.lock() {
                                    *cur = None;
                                }
                                let _ = reply.send(outcome.and_then(|r| match r.stop_reason {
                                    s::StopReason::EndTurn => Ok(TurnEnd::Done),
                                    s::StopReason::Cancelled => Ok(TurnEnd::Cancelled),
                                    s::StopReason::MaxTokens | s::StopReason::MaxTurnRequests => Ok(TurnEnd::Truncated),
                                    s::StopReason::Refusal => Err(BrainError::Rpc {
                                        code: -1,
                                        message: "the model refused: content policy".to_string(),
                                    }),
                                    _ => Ok(TurnEnd::Done),
                                }));
                            }
                            Cmd::Cancel { .. } => {}
                        }
                    }
                    Ok(())
                })
                .await;
            if let Err(e) = result {
                tracing::debug!("chan.brain: acp.connection.ended err=\"{e}\"");
            }
        });

        match tokio::time::timeout(INIT_TIMEOUT, caps_rx).await {
            Ok(Ok(Ok(caps))) => Ok(AcpConnection {
                tx,
                caps,
                task: AbortOnDrop(task),
                bare,
            }),
            Ok(Ok(Err(e))) => {
                task.abort();
                Err(e)
            }
            Ok(Err(_)) => {
                task.abort();
                Err(exited())
            }
            Err(_) => {
                task.abort();
                Err(BrainError::Timeout)
            }
        }
    }

    /// What the agent can do.
    pub fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// Whether the connection to the agent is still up.
    pub fn is_alive(&self) -> bool {
        !self.task.0.is_finished() && !self.tx.is_closed()
    }

    async fn ask<T>(&self, make: impl FnOnce(oneshot::Sender<Result<T, BrainError>>) -> Cmd) -> Result<T, BrainError> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(make(reply)).map_err(|_| exited())?;
        rx.await.map_err(|_| exited())?
    }

    /// Logs in with the method `method_id`.
    pub async fn authenticate(&self, method_id: &str) -> Result<(), BrainError> {
        self.ask(|reply| Cmd::Authenticate {
            method: method_id.to_string(),
            reply,
        })
        .await
    }

    /// A new session in `cwd` with the tool servers `mcp`; `system_prompt` only when the agent
    /// takes one.
    pub async fn new_session(
        &self,
        cwd: &Path,
        mcp: Vec<McpServerSpec>,
        system_prompt: Option<&str>,
    ) -> Result<String, BrainError> {
        Ok(self.new_session_with_options(cwd, mcp, system_prompt).await?.0)
    }

    /// Like [`AcpConnection::new_session`], with the settings the agent offers for the session.
    pub async fn new_session_with_options(
        &self,
        cwd: &Path,
        mcp: Vec<McpServerSpec>,
        system_prompt: Option<&str>,
    ) -> Result<(String, Vec<SessionOption>), BrainError> {
        let system_prompt = system_prompt.filter(|_| self.caps.system_prompt).map(str::to_string);
        self.ask(|reply| Cmd::NewSession {
            cwd: cwd.to_path_buf(),
            mcp,
            system_prompt,
            reply,
        })
        .await
    }

    /// Sets the setting `option` of session `id` to `value`.
    pub async fn set_option(&self, id: &str, option: &str, value: &str) -> Result<(), BrainError> {
        self.ask(|reply| Cmd::SetOption {
            session: id.to_string(),
            option: option.to_string(),
            value: value.to_string(),
            reply,
        })
        .await
    }

    /// Asks the agent to forget session `id`, when it says it can. Nothing is waited for: the
    /// request is sent and its answer, if one comes, is dropped, so an agent that does not answer
    /// holds up nothing.
    pub fn forget_session(&self, id: &str) {
        if self.caps.delete_session {
            let _ = self.tx.send(Cmd::DeleteSession {
                session: id.to_string(),
            });
        }
    }

    /// Makes session `id` one that is offered no tool: whatever tool the agent asks leave for, in
    /// it, is refused.
    pub fn refuse_tools_in(&self, id: &str) {
        if let Ok(mut bare) = self.bare.lock() {
            bare.insert(id.to_string());
        }
    }

    /// Takes up a stored session again.
    pub async fn load_session(&self, id: &str, cwd: &Path, mcp: Vec<McpServerSpec>) -> Result<(), BrainError> {
        if !self.caps.load_session {
            return Err(BrainError::SessionMissing("the agent cannot load sessions".to_string()));
        }
        self.ask(|reply| Cmd::LoadSession {
            id: id.to_string(),
            cwd: cwd.to_path_buf(),
            mcp,
            reply,
        })
        .await
    }

    /// Sends `text` in session `id` and hands what the agent tells on the way to `on`. When the
    /// agent says nothing for `timeout` (its text, its thoughts and its tool calls all count as
    /// saying something), or the turn has run for `cap` (at least `timeout`; [`TURN_CAP`] is the usual
    /// one), the turn is cancelled and the call ends with [`BrainError::Timeout`].
    pub async fn prompt(
        &self,
        id: &str,
        text: &str,
        timeout: Duration,
        cap: Duration,
        on: &mut (dyn FnMut(Update) + Send),
    ) -> Result<TurnEnd, BrainError> {
        let (sink, mut updates) = mpsc::unbounded_channel();
        let (reply, mut done) = oneshot::channel();
        self.tx
            .send(Cmd::Prompt {
                session: id.to_string(),
                text: text.to_string(),
                sink,
                reply,
            })
            .map_err(|_| exited())?;
        let cap = tokio::time::Instant::now() + cap.max(timeout);
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut timed_out = false;
        loop {
            tokio::select! {
                biased;
                r = &mut done => {
                    while let Ok(u) = updates.try_recv() {
                        on(u);
                    }
                    return match r {
                        Ok(Ok(_)) if timed_out => Err(BrainError::Timeout),
                        Ok(r) => r,
                        Err(_) => Err(exited()),
                    };
                }
                Some(u) = updates.recv() => {
                    if !timed_out {
                        deadline.as_mut().reset((tokio::time::Instant::now() + timeout).min(cap));
                    }
                    on(u);
                }
                () = &mut deadline => {
                    if timed_out {
                        return Err(BrainError::Timeout);
                    }
                    timed_out = true;
                    self.cancel(id);
                    deadline.as_mut().reset(tokio::time::Instant::now() + CANCEL_GRACE + Duration::from_secs(1));
                }
            }
        }
    }

    /// Asks the agent to stop the turn of session `id`.
    pub fn cancel(&self, id: &str) {
        let _ = self.tx.send(Cmd::Cancel {
            session: id.to_string(),
        });
    }

    /// A handle that cancels the turn of session `id` while the connection is borrowed by it.
    pub fn canceller(&self, id: &str) -> Canceller {
        Canceller {
            tx: self.tx.clone(),
            session: id.to_string(),
        }
    }

    /// Ends the connection and the agent's process.
    pub async fn shutdown(self) {
        let AcpConnection { tx, mut task, .. } = self;
        drop(tx);
        if tokio::time::timeout(Duration::from_secs(2), &mut task.0).await.is_err() {
            tracing::debug!("chan.brain: acp.shutdown.slow");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_of_ours_may_run_without_asking_and_no_other_does() {
        for tool in OUR_TOOLS {
            assert!(is_our_tool(Some(tool), None), "{tool}");
            assert!(is_our_tool(None, Some(&format!("{SERVER_NAME} {tool}"))), "{tool}");
        }
        for tool in crate::brain::tools::DRAWING_TOOLS {
            assert!(OUR_TOOLS.contains(&tool), "{tool} is not allowed to the agent");
        }
        assert!(!is_our_tool(Some("bash"), Some("run bash")));
        assert!(!is_our_tool(Some("create_object"), None));
    }
}
