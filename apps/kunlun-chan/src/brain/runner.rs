//! The AI thread's loop: it takes the commands of the window, keeps the connection to the agent or
//! the API, runs the turns and tells the window what happened. Every string the program makes for
//! the model passes the filter before it is sent; the player's own words are added as they are.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use kunlun_client::EventWaker;
use tokio::sync::mpsc::UnboundedReceiver;

use super::acp::{AcpConnection, AuthMethodInfo, Capabilities, Hooks, ToolStatus, TurnEnd, Update, TURN_CAP};
use super::config::{
    AgentSpec, AiConfig, AiEnv, DirectSpec, Selected, CHAT_TIMEOUT_S, DECISION_TIMEOUT_S, EXPLAIN_TIMEOUT_S,
};
use super::custom::{self, RealHost};
use super::direct::{DirectSession, SentLog, Usage};
use super::errors::{classify, plan, BrainError, ErrorClass, SessionHealth};
use super::mcp::McpServer;
use super::persona;
use super::proc::SpawnSpec;
use super::redact::Redactor;
use super::registry::{self, Registry, RegistrySource};
use super::sessions::{Reuse, Sessions};
use super::tools::{KunlunTools, ToolSet};
use super::{BrainCommand, BrainEvent, BrainStatus, ConnectRequest, Effort, ExplainFail};

/// What the chat session is for, at the head of its first message.
pub const SCENE: &str = "【场景】现在是聊天：玩家在聊天框里和你说话，需要数据时请用工具查询。";
/// What the decision session is for, at the head of its first message.
pub const DECISION_SCENE: &str =
    "【场景】现在是决策：程序会按时间和事件把行情与账户整理给你，每次回复先给出决策区块，再说一句话。需要数据时请用工具查询。";

/// What the window's thread and the AI thread share.
pub struct Shared {
    /// The latest snapshot for the tools
    pub hub: super::snapshot::SnapshotHub,
    /// The filter
    pub redactor: Arc<ArcSwap<Redactor>>,
    /// The tools
    pub tools: Arc<KunlunTools>,
    /// The token of the tool server, once it runs
    pub token: Mutex<Option<String>>,
}

/// Sends events to the window and wakes it.
#[derive(Clone)]
pub struct Emitter {
    tx: std::sync::mpsc::Sender<BrainEvent>,
    waker: EventWaker,
}

impl Emitter {
    /// An emitter to `tx` that calls `waker` after each event.
    pub fn new(tx: std::sync::mpsc::Sender<BrainEvent>, waker: EventWaker) -> Self {
        Emitter { tx, waker }
    }

    /// Tells the window `e`.
    pub fn emit(&self, e: BrainEvent) {
        let _ = self.tx.send(e);
        (self.waker)();
    }
}

/// What the loop is given at start.
pub struct RunnerEnv {
    /// What the threads share
    pub shared: Arc<Shared>,
    /// Where events go
    pub emit: Emitter,
    /// The program's own executable, for the bridge an agent without HTTP starts
    pub exe: PathBuf,
    /// The time in microseconds
    pub clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

/// The first message of a session: what the program says (the persona's summary, what the player
/// wrote about themselves, the scene) after the filter, then the player's words as they are.
pub fn first_prompt(redactor: &Redactor, program_text: &str, player_text: &str) -> String {
    let made = redactor.scrub(program_text);
    Redactor::log_hits("prompt", &made.hits);
    format!("{}\n\n{}", made.text, player_text)
}

/// What the program puts at the head of the first message of the chat session.
pub fn first_context(persona: &str, user_md: &str, slim: bool) -> String {
    context_of(SCENE, persona, user_md, slim)
}

/// What the program puts at the head of the first message of a session for `scene`.
fn context_of(scene: &str, persona: &str, user_md: &str, slim: bool) -> String {
    let persona = if slim {
        persona::slim(persona, &persona::SLIM_SECTIONS)
    } else {
        persona.to_string()
    };
    let mut text = format!("{persona}\n\n{scene}");
    if !user_md.trim().is_empty() {
        text.push_str(&format!("\n\n【关于玩家】\n{}", user_md.trim()));
    }
    text
}

/// The tool calls of a turn that have not ended, in the order they began, each with its id and the
/// name the agent gave it. The latest of them is the tool she runs now.
#[derive(Debug, Default)]
pub struct ToolCalls {
    open: Vec<(String, String)>,
}

impl ToolCalls {
    /// The name of the latest call that runs and has a name.
    pub fn latest(&self) -> Option<&str> {
        self.open.iter().rev().map(|(_, n)| n.as_str()).find(|n| !n.is_empty())
    }

    /// Takes an update of the call `id`: a call that ended is dropped, any other is kept (an update
    /// without a name keeps the one the call had). Returns the tool she runs after the update when
    /// it differs from the one before: `Some(None)` when none runs.
    pub fn note(&mut self, id: &str, name: &str, status: Option<ToolStatus>) -> Option<Option<String>> {
        let before = self.latest().map(str::to_string);
        let at = self.open.iter().position(|(i, _)| i == id);
        if status.is_some_and(ToolStatus::ended) {
            if let Some(at) = at {
                self.open.remove(at);
            }
        } else {
            match at {
                Some(at) if !name.is_empty() => self.open[at].1 = name.to_string(),
                Some(_) => {}
                None => self.open.push((id.to_string(), name.to_string())),
            }
        }
        let after = self.latest().map(str::to_string);
        (after != before).then_some(after)
    }

    /// Forgets every call: the model writes its answer, so no tool runs. Returns whether a tool
    /// was running.
    pub fn clear(&mut self) -> bool {
        let had = self.latest().is_some();
        self.open.clear();
        had
    }
}

/// The agent's session of one day's decisions.
struct DecisionSession {
    day: u32,
    id: String,
    /// The first message of the session was sent
    primed: bool,
}

enum Backend {
    Acp {
        conn: AcpConnection,
        session: Option<String>,
        /// The first message of the session was sent
        primed: bool,
        decision: Option<DecisionSession>,
        spawn: SpawnSpec,
    },
    Direct {
        sess: DirectSession,
        decision: Option<(u32, DirectSession)>,
    },
}

/// What a turn is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    /// The player's chat; the turn's number
    Chat(u64),
    /// A decision of the Shanghai day `day`
    Decision { day: u32 },
    /// The script of an explanation, request `id`
    Explain { id: u64, effort: Effort },
}

/// What a command that arrives while a turn runs asks of the turn.
enum Arrival {
    /// Stop the turn
    CancelThis,
    /// The program is closing
    Shutdown,
    /// Dealt with: it was put off for after the turn, or it cancelled a turn that had not begun
    Handled,
}

/// Deals with `cmd`, which came while the turn of `scene` runs. A request to cancel names its turn:
/// it stops the running turn only when that one is meant; a turn waiting behind it is taken out of
/// the line and told as cancelled, and the running turn goes on. Any other command is put off.
fn arrive(cmd: Option<BrainCommand>, scene: Scene, deferred: &mut VecDeque<BrainCommand>, emit: &Emitter) -> Arrival {
    match cmd {
        Some(BrainCommand::CancelTurn(id)) => {
            if matches!(scene, Scene::Chat(running) if running == id) {
                return Arrival::CancelThis;
            }
            if let Some(at) = deferred
                .iter()
                .position(|c| matches!(c, BrainCommand::Chat { id: waiting, .. } if *waiting == id))
            {
                deferred.remove(at);
                emit.emit(BrainEvent::ChatDone { id, cancelled: true });
            }
            Arrival::Handled
        }
        Some(BrainCommand::CancelExplain(id)) => {
            if matches!(scene, Scene::Explain { id: running, .. } if running == id) {
                return Arrival::CancelThis;
            }
            if let Some(at) = deferred
                .iter()
                .position(|c| matches!(c, BrainCommand::Explain { id: waiting, .. } if *waiting == id))
            {
                deferred.remove(at);
                emit.emit(BrainEvent::ExplainDone {
                    id,
                    result: Err(ExplainFail::Cancelled),
                });
            }
            Arrival::Handled
        }
        Some(BrainCommand::Shutdown) | None => Arrival::Shutdown,
        Some(other) => {
            deferred.push_back(other);
            Arrival::Handled
        }
    }
}

/// The folder an explanation's session is opened in: an empty one of its own in the system's
/// temporary folder. An agent reads the rules it finds in its working folder and above it, so a
/// folder under the working folder or the program's own would hand it the persona and the rules of
/// the chat; the temporary folder holds none.
fn explain_dir() -> PathBuf {
    std::env::temp_dir().join("kunlun-chan-explain")
}

/// A bare session of the agent for one script: in the empty folder, with no tool server and no
/// system prompt, the tools refused in it, and the effort set when the agent offers it as a choice.
/// Failing to set the effort is not a failure. The session's id is put in `opened` as soon as the
/// agent gives it, so that a caller that stops waiting can still ask the agent to forget it.
async fn open_explain_session(
    conn: &AcpConnection,
    effort: Effort,
    opened: &mut Option<String>,
) -> Result<String, BrainError> {
    let dir = explain_dir();
    std::fs::create_dir_all(&dir).map_err(|e| BrainError::Other(format!("no folder for the script: {e}")))?;
    let (sid, options) = conn.new_session_with_options(&dir, Vec::new(), None).await?;
    *opened = Some(sid.clone());
    conn.refuse_tools_in(&sid);
    let wanted = options
        .iter()
        .find(|o| o.category.as_deref() == Some("thought_level"))
        .filter(|o| o.values.iter().any(|v| v.eq_ignore_ascii_case(effort.as_str())));
    if let Some(option) = wanted {
        let value = option
            .values
            .iter()
            .find(|v| v.eq_ignore_ascii_case(effort.as_str()))
            .map_or(effort.as_str(), String::as_str);
        if let Err(e) = conn.set_option(&sid, &option.id, value).await {
            tracing::info!("chan.brain: explain.effort.failed class={}", classify(&e).name());
        }
    }
    Ok(sid)
}

/// How opening the session of a script ended.
enum Opened {
    /// The session is ready
    Session(String),
    /// The player cancelled the script meanwhile
    Cancelled,
    /// The program is closing
    Shutdown,
}

/// Opens the session of a script within `limit`, which the script's turn then has the rest of. The
/// commands that come meanwhile are dealt with as they are during a turn. A session the agent made
/// but that did not get to be used is asked to be forgotten.
async fn open_explain_in_time(
    conn: &AcpConnection,
    effort: Effort,
    limit: Duration,
    scene: Scene,
    rx: &mut UnboundedReceiver<BrainCommand>,
    deferred: &mut VecDeque<BrainCommand>,
    emit: &Emitter,
) -> Result<Opened, BrainError> {
    let mut opened = None;
    let outcome = {
        let open = tokio::time::timeout(limit, open_explain_session(conn, effort, &mut opened));
        tokio::pin!(open);
        loop {
            tokio::select! {
                biased;
                r = &mut open => break match r {
                    Ok(r) => r.map(Opened::Session),
                    Err(_) => Err(BrainError::Timeout),
                },
                c = rx.recv() => match arrive(c, scene, deferred, emit) {
                    Arrival::CancelThis => break Ok(Opened::Cancelled),
                    Arrival::Shutdown => break Ok(Opened::Shutdown),
                    Arrival::Handled => {}
                },
            }
        }
    };
    if !matches!(outcome, Ok(Opened::Session(_))) {
        if let Some(sid) = opened {
            conn.forget_session(&sid);
        }
    }
    outcome
}

/// What a turn of the explanation scene is offered of the program's tools: none.
struct NoTools;

impl ToolSet for NoTools {
    fn definitions(&self) -> Vec<super::tools::ToolDef> {
        Vec::new()
    }

    fn call(&self, name: &str, _args: &serde_json::Value) -> Result<serde_json::Value, super::tools::ToolError> {
        Err(super::tools::ToolError::Unknown(name.to_string()))
    }
}

struct Ctx {
    req: ConnectRequest,
    selected: Selected,
    agent_id: String,
    sessions: Sessions,
    persona_sha: String,
}

struct Runner {
    env: RunnerEnv,
    mcp: Option<McpServer>,
    ctx: Option<Ctx>,
    backend: Option<Backend>,
    auth_methods: Vec<AuthMethodInfo>,
    health: SessionHealth,
    turns: u32,
    tokens: Usage,
    stop: bool,
}

/// How a turn ended.
struct Outcome {
    cancelled: bool,
    usage: Usage,
    text: String,
}

impl Outcome {
    /// A turn that was stopped before it said anything.
    fn cancelled() -> Outcome {
        Outcome {
            cancelled: true,
            usage: Usage::default(),
            text: String::new(),
        }
    }
}

fn day_string(now_us: u64) -> String {
    chrono::DateTime::from_timestamp_micros(now_us as i64)
        .map(|d| d.format("%Y%m%d").to_string())
        .unwrap_or_default()
}

fn snapshot_registry() -> Registry {
    Registry {
        agents: registry::parse(registry::SNAPSHOT).map(|(a, _)| a).unwrap_or_default(),
        source: RegistrySource::Snapshot,
    }
}

/// The loop; ends at [`BrainCommand::Shutdown`] or when the window drops its end.
pub async fn run(env: RunnerEnv, mut rx: UnboundedReceiver<BrainCommand>) {
    let mut r = Runner {
        env,
        mcp: None,
        ctx: None,
        backend: None,
        auth_methods: Vec::new(),
        health: SessionHealth::default(),
        turns: 0,
        tokens: Usage::default(),
        stop: false,
    };
    r.start_mcp().await;
    let mut deferred: VecDeque<BrainCommand> = VecDeque::new();
    loop {
        let cmd = match deferred.pop_front() {
            Some(c) => c,
            None => match rx.recv().await {
                Some(c) => c,
                None => break,
            },
        };
        r.handle(cmd, &mut rx, &mut deferred).await;
        if r.stop {
            break;
        }
    }
    r.disconnect().await;
}

impl Runner {
    async fn start_mcp(&mut self) {
        let token = super::mcp::random_token();
        match McpServer::start(self.env.shared.tools.clone(), self.env.shared.redactor.clone(), token).await {
            Ok(server) => {
                tracing::info!("chan.brain: mcp.start");
                if let Ok(mut t) = self.env.shared.token.lock() {
                    *t = Some(server.token().to_string());
                }
                self.mcp = Some(server);
            }
            Err(e) => tracing::warn!("chan.brain: mcp.start.failed err=\"{e}\""),
        }
    }

    fn emit(&self, e: BrainEvent) {
        self.env.emit.emit(e);
    }

    fn status(&self, s: BrainStatus) {
        self.emit(BrainEvent::Status(s));
    }

    async fn disconnect(&mut self) {
        if let Some(Backend::Acp { conn, .. }) = self.backend.take() {
            conn.shutdown().await;
        }
    }

    async fn handle(
        &mut self,
        cmd: BrainCommand,
        rx: &mut UnboundedReceiver<BrainCommand>,
        deferred: &mut VecDeque<BrainCommand>,
    ) {
        match cmd {
            BrainCommand::Connect(req) => self.connect(*req).await,
            BrainCommand::Disconnect => {
                self.disconnect().await;
                self.ctx = None;
                self.status(BrainStatus::Disconnected);
            }
            BrainCommand::Authenticate(method) => self.authenticate(&method).await,
            BrainCommand::Chat { id, text } => self.chat(id, text, rx, deferred).await,
            BrainCommand::Decide { id, day, prompt } => self.decide(id, day, prompt, rx, deferred).await,
            BrainCommand::Explain { id, prompt, effort } => self.explain(id, prompt, effort, rx, deferred).await,
            BrainCommand::CancelTurn(_) | BrainCommand::CancelExplain(_) => {}
            BrainCommand::RefreshModels => self.refresh_models(),
            BrainCommand::RefreshRegistry { exe_dir, fetch } => self.refresh_registry(exe_dir, fetch),
            BrainCommand::InstallAgent { id, exe_dir } => self.install_agent(id, exe_dir),
            BrainCommand::Shutdown => self.stop = true,
        }
    }

    fn refresh_registry(&self, exe_dir: Option<PathBuf>, fetch: bool) {
        let emit = self.env.emit.clone();
        tokio::spawn(async move {
            let registry = match exe_dir.as_deref().map(|d| d.join("cache").join("acp-registry.json")) {
                Some(path) => registry::load(&path, registry::SNAPSHOT, fetch).await,
                None => snapshot_registry(),
            };
            emit.emit(BrainEvent::Registry(Box::new(registry)));
        });
    }

    fn install_agent(&self, id: String, exe_dir: Option<PathBuf>) {
        let emit = self.env.emit.clone();
        tokio::spawn(async move {
            let result = async {
                let dir = exe_dir.ok_or_else(|| "no folder to install to".to_string())?;
                let cache = dir.join("cache").join("acp-registry.json");
                let registry = registry::load(&cache, registry::SNAPSHOT, false).await;
                let agent = registry
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| "登录表里没有这个代理".to_string())?;
                let (e, pid) = (emit.clone(), id.clone());
                registry::install(&agent, &registry::current_platform(), &dir.join("agents"), move |p| {
                    e.emit(BrainEvent::InstallProgress {
                        id: pid.clone(),
                        percent: p,
                    });
                })
                .await
                .map(|_| ())
            }
            .await;
            emit.emit(BrainEvent::InstallDone { id, result });
        });
    }

    fn refresh_models(&self) {
        let reply = |r: Result<Vec<String>, String>| self.emit(BrainEvent::Models(r));
        let Some(ctx) = &self.ctx else {
            return reply(Err("尚未选用直接 API".to_string()));
        };
        let Selected::Direct(id) = &ctx.selected else {
            return reply(Err("尚未选用直接 API".to_string()));
        };
        let Some(spec) = ctx.req.cfg.direct.get(id).cloned() else {
            return reply(Err("设置里没有这个模型".to_string()));
        };
        let Some(key) = ctx.req.env.get(&spec.key_env) else {
            return reply(Err(format!("未设置环境变量 {}", spec.key_env)));
        };
        let redactor = self.env.shared.redactor.clone();
        let emit = self.env.emit.clone();
        let store = ctx.req.work_dir.join("sessions").join("direct-chat.jsonl");
        tokio::spawn(async move {
            let result = match DirectSession::new(&spec, key, store, redactor.clone(), Arc::new(|_, _| {})) {
                Ok(s) => s
                    .list_models()
                    .await
                    .map_err(|e| redactor.load().scrub(&e.to_string()).text),
                Err(e) => Err(e.to_string()),
            };
            emit.emit(BrainEvent::Models(result));
        });
    }

    fn fail(&self, e: &BrainError) {
        let class = classify(e);
        let hint = match e {
            BrainError::Config(m) => m.clone(),
            other => plan(class, 9)
                .user_message
                .map_or_else(|| other.to_string(), str::to_string),
        };
        let hint = self.env.shared.redactor.load().scrub(&hint).text;
        self.status(BrainStatus::Failed { class, hint });
    }

    fn hooks(&self, work_dir: PathBuf) -> Hooks {
        let scrub = self.env.shared.redactor.clone();
        Hooks {
            read_root: work_dir,
            scrub: Arc::new(move |t| scrub.load().scrub(t).text),
            note: Arc::new(|m| tracing::info!("chan.brain: {m}")),
        }
    }

    async fn connect(&mut self, req: ConnectRequest) {
        self.disconnect().await;
        self.health = SessionHealth::default();
        let selected = req.cfg.selected();
        if selected == Selected::None {
            self.ctx = None;
            self.status(BrainStatus::Disconnected);
            return;
        }
        self.status(BrainStatus::Connecting);
        let sessions = Sessions::new(&req.work_dir.join("sessions"));
        let now = (self.env.clock)();
        if let Some(today) = chrono::DateTime::from_timestamp_micros(now as i64).map(|d| d.date_naive()) {
            sessions.prune_sent(today, req.cfg.keep_sent_log_days);
        }
        let persona_sha = persona::hash(&req.persona);
        // The working rules the agents read from the folder.
        let scrubbed = self.env.shared.redactor.load().scrub(&req.persona);
        Redactor::log_hits("persona", &scrubbed.hits);
        if let Err(e) = persona::write_agents_md(&req.work_dir, &scrubbed.text) {
            tracing::warn!("chan.brain: agents_md.failed err=\"{e}\"");
        }
        if let Err(e) = persona::write_skills(&req.work_dir) {
            tracing::warn!("chan.brain: skills.failed err=\"{e}\"");
        }
        let agent_id = match &selected {
            Selected::Agent(id) | Selected::Direct(id) => id.clone(),
            Selected::None => String::new(),
        };
        self.ctx = Some(Ctx {
            req,
            selected: selected.clone(),
            agent_id,
            sessions,
            persona_sha,
        });
        let result = match selected {
            Selected::Direct(id) => self.connect_direct(&id),
            Selected::Agent(id) => self.connect_acp(&id).await,
            Selected::None => Ok(()),
        };
        if let Err(e) = result {
            tracing::warn!("chan.brain: connect.failed class={}", classify(&e).name());
            self.fail(&e);
        }
    }

    fn connect_direct(&mut self, id: &str) -> Result<(), BrainError> {
        let Some(ctx) = &self.ctx else {
            return Ok(());
        };
        let Some(spec) = ctx.req.cfg.direct.get(id).cloned() else {
            return Err(BrainError::Config("设置里没有这个模型".to_string()));
        };
        let key = ctx
            .req
            .env
            .get(&spec.key_env)
            .ok_or_else(|| BrainError::Config(format!("未设置环境变量 {}", spec.key_env)))?;
        let sess = self.direct_session(&spec, key, "direct-chat.jsonl")?;
        self.backend = Some(Backend::Direct { sess, decision: None });
        self.status(BrainStatus::Ready {
            agent_name: spec.model.clone(),
            version: None,
        });
        Ok(())
    }

    /// A direct conversation whose history is kept in `store` of the sessions folder.
    fn direct_session(&self, spec: &DirectSpec, key: String, store: &str) -> Result<DirectSession, BrainError> {
        let ctx = self
            .ctx
            .as_ref()
            .ok_or_else(|| BrainError::Config("尚未连接 AI".to_string()))?;
        let sessions = ctx.sessions.clone();
        let clock = self.env.clock.clone();
        let log: SentLog = Arc::new(move |kind, text| {
            let now = clock();
            sessions.log_sent(&day_string(now), now, kind, text);
        });
        DirectSession::new(
            spec,
            key,
            ctx.sessions.dir().join(store),
            self.env.shared.redactor.clone(),
            log,
        )
    }

    async fn connect_acp(&mut self, id: &str) -> Result<(), BrainError> {
        let Some(ctx) = &self.ctx else {
            return Ok(());
        };
        let spec = ctx.req.cfg.agents.get(id).cloned().unwrap_or(AgentSpec::Registry);
        let exe_dir = ctx.req.exe_dir.clone();
        let registry = match exe_dir.as_deref().map(|d| d.join("cache").join("acp-registry.json")) {
            Some(path) => registry::load(&path, registry::SNAPSHOT, false).await,
            None => snapshot_registry(),
        };
        let installed = exe_dir
            .as_deref()
            .map(|d| registry::read_installed(&d.join("agents")))
            .unwrap_or_default();
        let platform = registry::current_platform();
        let host = RealHost;
        let spawn = custom::resolve(
            id,
            &spec,
            &custom::Context {
                host: &host,
                env: &ctx.req.env,
                installed: &installed,
                registry: &registry,
                platform: &platform,
                npm_registry: ctx.req.cfg.npm_registry.as_deref(),
                work_dir: &ctx.req.work_dir,
            },
        )?;
        let hooks = self.hooks(ctx.req.work_dir.clone());
        let conn = AcpConnection::connect(&spawn, hooks).await?;
        let caps = conn.capabilities().clone();
        self.auth_methods = caps.auth_methods.clone();
        self.backend = Some(Backend::Acp {
            conn,
            session: None,
            primed: false,
            decision: None,
            spawn,
        });
        match self.open_session(false).await {
            Ok(()) => {
                self.ready(&caps);
                Ok(())
            }
            Err(BrainError::AuthRequired) => {
                self.status(BrainStatus::AuthRequired(self.auth_methods.clone()));
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn ready(&self, caps: &Capabilities) {
        let name = caps
            .agent_name
            .clone()
            .unwrap_or_else(|| self.ctx.as_ref().map(|c| c.agent_id.clone()).unwrap_or_default());
        self.status(BrainStatus::Ready {
            agent_name: name,
            version: caps.agent_version.clone(),
        });
    }

    /// Takes up the stored chat session, or makes a new one (always when `fresh`).
    async fn open_session(&mut self, fresh: bool) -> Result<(), BrainError> {
        let (
            Some(ctx),
            Some(Backend::Acp {
                conn, session, primed, ..
            }),
        ) = (&self.ctx, &mut self.backend)
        else {
            return Ok(());
        };
        let caps = conn.capabilities().clone();
        let mcp: Vec<_> = self.mcp.iter().map(|m| m.spec(caps.mcp_http, &self.env.exe)).collect();
        let cwd = ctx.req.work_dir.clone();
        if fresh {
            if let Some(old) = session.take() {
                ctx.sessions
                    .quarantine(&old, ErrorClass::CorruptSession, (self.env.clock)());
            }
            *primed = false;
            ctx.sessions.clear_chat_session();
        } else if session.is_none() {
            let (reuse, stored) = ctx.sessions.chat_session(&ctx.agent_id, &ctx.persona_sha);
            if reuse == Reuse::Dropped {
                tracing::info!("chan.brain: session.dropped note=\"the persona or the agent changed\"");
            }
            if let Some(id) = stored {
                match conn.load_session(&id, &cwd, mcp.clone()).await {
                    Ok(()) => {
                        *session = Some(id);
                        *primed = true;
                        return Ok(());
                    }
                    Err(BrainError::AuthRequired) => return Err(BrainError::AuthRequired),
                    Err(e) => {
                        tracing::info!("chan.brain: session.load.failed class={}", classify(&e).name());
                        ctx.sessions.clear_chat_session();
                    }
                }
            }
        }
        if session.is_some() {
            return Ok(());
        }
        let system = caps.system_prompt.then(|| {
            let persona = self.env.shared.redactor.load().scrub(&ctx.req.persona).text;
            format!("{persona}\n\n{SCENE}")
        });
        let id = conn.new_session(&cwd, mcp, system.as_deref()).await?;
        ctx.sessions.save_chat_session(&id, &ctx.agent_id, &ctx.persona_sha);
        *session = Some(id);
        *primed = false;
        Ok(())
    }

    async fn authenticate(&mut self, method: &str) {
        self.status(BrainStatus::Connecting);
        let result = match &self.backend {
            Some(Backend::Acp { conn, .. }) => conn.authenticate(method).await,
            _ => Err(BrainError::Config("尚未连接代理".to_string())),
        };
        let result = match result {
            Ok(()) => self.open_session(false).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => {
                let caps = match &self.backend {
                    Some(Backend::Acp { conn, .. }) => conn.capabilities().clone(),
                    _ => Capabilities::default(),
                };
                self.ready(&caps);
            }
            Err(BrainError::AuthRequired) => self.status(BrainStatus::AuthRequired(self.auth_methods.clone())),
            Err(e) => self.fail(&e),
        }
    }

    /// One chat turn with the healing rules around it.
    async fn chat(
        &mut self,
        id: u64,
        text: String,
        rx: &mut UnboundedReceiver<BrainCommand>,
        deferred: &mut VecDeque<BrainCommand>,
    ) {
        if self.backend.is_none() {
            self.emit(BrainEvent::ChatFailed {
                id,
                class: ErrorClass::Config,
                message: "尚未连接 AI，请打开 设置 → AI".to_string(),
            });
            return;
        }
        let mut attempt = 0u32;
        let mut slim = false;
        let mut fresh = self.health.fresh_session();
        let timeout = Duration::from_secs(
            self.ctx
                .as_ref()
                .map_or(CHAT_TIMEOUT_S, |c| c.req.cfg.limits.chat_timeout_s.max(1)),
        );
        loop {
            match self
                .one_turn(Scene::Chat(id), id, &text, slim, fresh, timeout, rx, deferred)
                .await
            {
                Ok(o) => {
                    self.health.succeeded();
                    self.turns += 1;
                    self.tokens.tokens_in += o.usage.tokens_in;
                    self.tokens.tokens_out += o.usage.tokens_out;
                    self.emit(BrainEvent::Usage {
                        turns_today: self.turns,
                        tokens_in: self.tokens.tokens_in,
                        tokens_out: self.tokens.tokens_out,
                    });
                    self.emit(BrainEvent::ChatDone {
                        id,
                        cancelled: o.cancelled,
                    });
                    return;
                }
                Err(e) => {
                    let class = classify(&e);
                    if let Some(ctx) = &self.ctx {
                        ctx.sessions.log_error((self.env.clock)(), class, "chat", attempt);
                    }
                    self.health.failed(class);
                    let healing = plan(class, attempt);
                    tracing::warn!("chan.brain: turn.failed class={} attempt={attempt}", class.name());
                    if matches!(e, BrainError::Exited(_)) {
                        self.restart_agent().await;
                    }
                    if healing.retry && !self.stop {
                        tokio::time::sleep(Duration::from_millis(healing.backoff_ms)).await;
                        fresh |= healing.fresh_session;
                        slim |= healing.slim_prompt;
                        attempt += 1;
                        continue;
                    }
                    let detail = match &e {
                        BrainError::Config(m) => m.clone(),
                        _ => healing.user_message.unwrap_or("出了点问题").to_string(),
                    };
                    let message = self.env.shared.redactor.load().scrub(&detail).text;
                    self.emit(BrainEvent::ChatFailed { id, class, message });
                    match e {
                        BrainError::AuthRequired => self.status(BrainStatus::AuthRequired(self.auth_methods.clone())),
                        BrainError::Config(_) => self.fail(&e),
                        _ => {}
                    }
                    return;
                }
            }
        }
    }

    /// The script of an explanation: one turn with no retry, no healing and no part in the health of
    /// the chat's session, whatever comes of it. The window is always told how it ended.
    async fn explain(
        &mut self,
        id: u64,
        prompt: String,
        effort: Effort,
        rx: &mut UnboundedReceiver<BrainCommand>,
        deferred: &mut VecDeque<BrainCommand>,
    ) {
        let end = |r: &Runner, result| r.emit(BrainEvent::ExplainDone { id, result });
        if self.backend.is_none() {
            return end(self, Err(ExplainFail::NotConnected));
        }
        let limit = Duration::from_secs(
            self.ctx
                .as_ref()
                .map_or(EXPLAIN_TIMEOUT_S, |c| c.req.cfg.limits.explain_timeout_s.max(1)),
        );
        let scene = Scene::Explain { id, effort };
        match self
            .one_turn(scene, id, &prompt, false, false, limit, rx, deferred)
            .await
        {
            Ok(o) if o.cancelled => end(self, Err(ExplainFail::Cancelled)),
            Ok(o) => {
                self.turns += 1;
                self.tokens.tokens_in += o.usage.tokens_in;
                self.tokens.tokens_out += o.usage.tokens_out;
                self.emit(BrainEvent::Usage {
                    turns_today: self.turns,
                    tokens_in: self.tokens.tokens_in,
                    tokens_out: self.tokens.tokens_out,
                });
                end(self, Ok(o.text));
            }
            Err(e) => {
                let class = classify(&e);
                if let Some(ctx) = &self.ctx {
                    ctx.sessions.log_error((self.env.clock)(), class, "explain", 0);
                }
                tracing::warn!("chan.brain: explain.failed class={}", class.name());
                let why = match e {
                    BrainError::Timeout => ExplainFail::Timeout,
                    _ => ExplainFail::Failed(class),
                };
                end(self, Err(why));
            }
        }
    }

    /// Starts the agent's process again and takes up a session.
    async fn restart_agent(&mut self) {
        let Some(Backend::Acp { spawn, .. }) = &self.backend else {
            return;
        };
        let spawn = spawn.clone();
        let Some(ctx) = &self.ctx else {
            return;
        };
        let hooks = self.hooks(ctx.req.work_dir.clone());
        self.status(BrainStatus::Connecting);
        if let Some(Backend::Acp { conn, .. }) = self.backend.take() {
            conn.shutdown().await;
        }
        match AcpConnection::connect(&spawn, hooks).await {
            Ok(conn) => {
                self.auth_methods = conn.capabilities().auth_methods.clone();
                let caps = conn.capabilities().clone();
                self.backend = Some(Backend::Acp {
                    conn,
                    session: None,
                    primed: false,
                    decision: None,
                    spawn,
                });
                match self.open_session(false).await {
                    Ok(()) => self.ready(&caps),
                    Err(BrainError::AuthRequired) => self.status(BrainStatus::AuthRequired(self.auth_methods.clone())),
                    Err(e) => self.fail(&e),
                }
            }
            Err(e) => self.fail(&e),
        }
    }

    /// Takes up the session of `day`'s decisions, or makes one (always when `fresh`).
    async fn open_decision_session(&mut self, day: u32, fresh: bool) -> Result<(), BrainError> {
        let (Some(ctx), Some(Backend::Acp { conn, decision, .. })) = (&self.ctx, &mut self.backend) else {
            return Ok(());
        };
        let caps = conn.capabilities().clone();
        let mcp: Vec<_> = self.mcp.iter().map(|m| m.spec(caps.mcp_http, &self.env.exe)).collect();
        let cwd = ctx.req.work_dir.clone();
        if fresh {
            if let Some(old) = decision.take() {
                ctx.sessions
                    .quarantine(&old.id, ErrorClass::CorruptSession, (self.env.clock)());
            }
            ctx.sessions.clear_decision_session();
        }
        if decision.as_ref().is_some_and(|d| d.day != day) {
            *decision = None;
        }
        if decision.is_some() {
            return Ok(());
        }
        if !fresh {
            if let Some(id) = ctx.sessions.decision_session(day, &ctx.agent_id, &ctx.persona_sha) {
                match conn.load_session(&id, &cwd, mcp.clone()).await {
                    Ok(()) => {
                        *decision = Some(DecisionSession { day, id, primed: true });
                        return Ok(());
                    }
                    Err(BrainError::AuthRequired) => return Err(BrainError::AuthRequired),
                    Err(e) => {
                        tracing::info!("chan.brain: decision.load.failed class={}", classify(&e).name());
                        ctx.sessions.clear_decision_session();
                    }
                }
            }
        }
        let system = caps.system_prompt.then(|| {
            let persona = self.env.shared.redactor.load().scrub(&ctx.req.persona).text;
            format!("{persona}\n\n{DECISION_SCENE}")
        });
        let id = conn.new_session(&cwd, mcp, system.as_deref()).await?;
        ctx.sessions
            .save_decision_session(day, &id, &ctx.agent_id, &ctx.persona_sha);
        *decision = Some(DecisionSession { day, id, primed: false });
        Ok(())
    }

    /// Has the session of the decisions of `day` ready: the agent's, or the direct model's own
    /// history, which starts again each day.
    async fn ensure_decision(&mut self, day: u32, fresh: bool) -> Result<(), BrainError> {
        let held = match &self.backend {
            Some(Backend::Acp { decision, .. }) => Some((true, decision.as_ref().map(|d| d.day))),
            Some(Backend::Direct { decision, .. }) => Some((false, decision.as_ref().map(|(d, _)| *d))),
            None => None,
        };
        match held {
            Some((true, have)) => {
                if fresh || have != Some(day) {
                    self.open_decision_session(day, fresh).await?;
                }
                Ok(())
            }
            Some((false, have)) => {
                if !fresh && have == Some(day) {
                    return Ok(());
                }
                let ctx = self
                    .ctx
                    .as_ref()
                    .ok_or_else(|| BrainError::Config("尚未连接 AI".to_string()))?;
                let Selected::Direct(id) = &ctx.selected else {
                    return Ok(());
                };
                let spec = ctx
                    .req
                    .cfg
                    .direct
                    .get(id)
                    .cloned()
                    .ok_or_else(|| BrainError::Config("设置里没有这个模型".to_string()))?;
                let key = ctx
                    .req
                    .env
                    .get(&spec.key_env)
                    .ok_or_else(|| BrainError::Config(format!("未设置环境变量 {}", spec.key_env)))?;
                let store = ctx.sessions.dir().join("direct-decision.jsonl");
                let _ = std::fs::remove_file(&store);
                let sess = self.direct_session(&spec, key, "direct-decision.jsonl")?;
                if let Some(Backend::Direct { decision, .. }) = &mut self.backend {
                    *decision = Some((day, sess));
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// One decision round with the healing rules around it. Whatever happens, the window is told
    /// how it ended.
    async fn decide(
        &mut self,
        id: u64,
        day: u32,
        prompt: String,
        rx: &mut UnboundedReceiver<BrainCommand>,
        deferred: &mut VecDeque<BrainCommand>,
    ) {
        if self.backend.is_none() {
            self.emit(BrainEvent::DecisionDone {
                id,
                result: Err((ErrorClass::Config, "尚未连接 AI，请打开 设置 → AI".to_string())),
            });
            return;
        }
        let mut attempt = 0u32;
        let mut slim = false;
        let mut fresh = self.health.fresh_session();
        let timeout = Duration::from_secs(
            self.ctx
                .as_ref()
                .map_or(DECISION_TIMEOUT_S, |c| c.req.cfg.limits.decision_timeout_s.max(1)),
        );
        loop {
            let scene = Scene::Decision { day };
            match self
                .one_turn(scene, id, &prompt, slim, fresh, timeout, rx, deferred)
                .await
            {
                Ok(o) => {
                    self.health.succeeded();
                    self.turns += 1;
                    self.tokens.tokens_in += o.usage.tokens_in;
                    self.tokens.tokens_out += o.usage.tokens_out;
                    self.emit(BrainEvent::Usage {
                        turns_today: self.turns,
                        tokens_in: self.tokens.tokens_in,
                        tokens_out: self.tokens.tokens_out,
                    });
                    self.emit(BrainEvent::DecisionDone { id, result: Ok(o.text) });
                    return;
                }
                Err(e) => {
                    let class = classify(&e);
                    if let Some(ctx) = &self.ctx {
                        ctx.sessions.log_error((self.env.clock)(), class, "decision", attempt);
                    }
                    self.health.failed(class);
                    let healing = plan(class, attempt);
                    tracing::warn!("chan.brain: decision.failed class={} attempt={attempt}", class.name());
                    if matches!(e, BrainError::Exited(_)) {
                        self.restart_agent().await;
                    }
                    if healing.retry && !self.stop {
                        tokio::time::sleep(Duration::from_millis(healing.backoff_ms)).await;
                        fresh |= healing.fresh_session;
                        slim |= healing.slim_prompt;
                        attempt += 1;
                        continue;
                    }
                    let detail = match &e {
                        BrainError::Config(m) => m.clone(),
                        _ => healing.user_message.unwrap_or("出了点问题").to_string(),
                    };
                    let message = self.env.shared.redactor.load().scrub(&detail).text;
                    self.emit(BrainEvent::DecisionDone {
                        id,
                        result: Err((class, message)),
                    });
                    match e {
                        BrainError::AuthRequired => self.status(BrainStatus::AuthRequired(self.auth_methods.clone())),
                        BrainError::Config(_) => self.fail(&e),
                        _ => {}
                    }
                    return;
                }
            }
        }
    }

    /// One turn of `scene`: the player's chat, whose words go as they are, a decision round, whose
    /// text the program made and the filter cleans, or the script of an explanation, which is made
    /// by the program, filtered whole, sent in a session of its own and never retried. `id` numbers
    /// the turn.
    #[allow(clippy::too_many_arguments)]
    async fn one_turn(
        &mut self,
        scene: Scene,
        id: u64,
        text: &str,
        slim: bool,
        fresh: bool,
        timeout: Duration,
        rx: &mut UnboundedReceiver<BrainCommand>,
        deferred: &mut VecDeque<BrainCommand>,
    ) -> Result<Outcome, BrainError> {
        match scene {
            Scene::Chat(_) => {
                if matches!(self.backend, Some(Backend::Acp { .. })) {
                    let needs = fresh || matches!(&self.backend, Some(Backend::Acp { session: None, .. }));
                    if needs {
                        self.open_session(fresh).await?;
                    }
                }
            }
            Scene::Decision { day } => self.ensure_decision(day, fresh).await?,
            Scene::Explain { .. } => {}
        }
        let ctx = self
            .ctx
            .as_ref()
            .ok_or_else(|| BrainError::Config("尚未连接 AI".to_string()))?;
        let redactor = self.env.shared.redactor.load_full();
        let emit = self.env.emit.clone();
        let answer = Arc::new(Mutex::new(String::new()));
        let working = Arc::new(AtomicBool::new(false));
        let is_chat = matches!(scene, Scene::Chat(_));
        let is_explain = matches!(scene, Scene::Explain { .. });
        let mut on = {
            let (emit, answer, working) = (emit.clone(), answer.clone(), working.clone());
            let mut calls = ToolCalls::default();
            move |u: Update| match u {
                Update::Text(t) => {
                    if calls.clear() {
                        emit.emit(BrainEvent::Tool(None));
                    }
                    if is_chat {
                        if working.swap(false, Ordering::SeqCst) {
                            emit.emit(BrainEvent::Thinking(false));
                        }
                        emit.emit(BrainEvent::ChatChunk { id, text: t.clone() });
                    }
                    if let Ok(mut a) = answer.lock() {
                        a.push_str(&t);
                    }
                }
                // The script of an explanation is written out of sight: the window shows its own
                // wait, and the chat's "thinking" and "tool" lines are not hers to move.
                Update::Thought(_) | Update::ToolCall { .. } if is_explain => {}
                Update::Thought(_) => {
                    if !working.swap(true, Ordering::SeqCst) {
                        emit.emit(BrainEvent::Thinking(true));
                    }
                }
                Update::ToolCall { id: call, name, status } => {
                    if !working.swap(true, Ordering::SeqCst) {
                        emit.emit(BrainEvent::Thinking(true));
                    }
                    if let Some(tool) = calls.note(&call, &name, status) {
                        emit.emit(BrainEvent::Tool(tool));
                    }
                }
            }
        };
        let user_md = std::fs::read_to_string(ctx.req.work_dir.join("persona").join("USER.md")).unwrap_or_default();
        let sessions = ctx.sessions.clone();
        let clock = self.env.clock.clone();
        let (context_scene, kind) = match scene {
            Scene::Chat(_) => (SCENE, "acp.prompt"),
            Scene::Decision { .. } => (DECISION_SCENE, "acp.decision"),
            Scene::Explain { .. } => ("", "acp.explain"),
        };
        let mut shutdown = false;
        let mut by_player = false;
        let mut spent = Duration::ZERO;
        let result: Result<(TurnEnd, Usage), BrainError> = match &mut self.backend {
            Some(Backend::Acp {
                conn,
                session,
                primed,
                decision,
                ..
            }) => {
                let (sid, first_turn) = match scene {
                    Scene::Chat(_) => (
                        session
                            .clone()
                            .ok_or_else(|| BrainError::SessionMissing("no session".into()))?,
                        !*primed,
                    ),
                    Scene::Decision { .. } => {
                        let d = decision
                            .as_ref()
                            .ok_or_else(|| BrainError::SessionMissing("no session".into()))?;
                        (d.id.clone(), !d.primed)
                    }
                    Scene::Explain { effort, .. } => {
                        let opening = Instant::now();
                        let opened = open_explain_in_time(conn, effort, timeout, scene, rx, deferred, &emit).await?;
                        spent = opening.elapsed();
                        match opened {
                            Opened::Session(sid) => (sid, false),
                            Opened::Cancelled => return Ok(Outcome::cancelled()),
                            Opened::Shutdown => {
                                self.stop = true;
                                return Ok(Outcome::cancelled());
                            }
                        }
                    }
                };
                let prompt = if is_explain {
                    let made = redactor.scrub(text);
                    Redactor::log_hits("prompt", &made.hits);
                    made.text
                } else if (first_turn && !conn.capabilities().system_prompt) || slim {
                    let head = context_of(context_scene, &ctx.req.persona, &user_md, slim);
                    match scene {
                        Scene::Decision { .. } => first_prompt(&redactor, &format!("{head}\n\n{text}"), ""),
                        _ => first_prompt(&redactor, &head, text),
                    }
                } else {
                    match scene {
                        Scene::Decision { .. } => {
                            let made = redactor.scrub(text);
                            Redactor::log_hits("prompt", &made.hits);
                            made.text
                        }
                        _ => text.to_string(),
                    }
                };
                let now = clock();
                sessions.log_sent(&day_string(now), now, kind, &prompt);
                let canceller = conn.canceller(&sid);
                match scene {
                    Scene::Chat(_) => *primed = true,
                    Scene::Decision { .. } => {
                        if let Some(d) = decision.as_mut() {
                            d.primed = true;
                        }
                    }
                    Scene::Explain { .. } => {}
                }
                // A chat or a decision may run as long as it keeps talking, up to the usual cap; the
                // script of an explanation has one limit for all of it, opening its session included.
                let timeout = if is_explain {
                    timeout.saturating_sub(spent).max(Duration::from_secs(1))
                } else {
                    timeout
                };
                let cap = if is_explain { timeout } else { TURN_CAP };
                let turn = conn.prompt(&sid, &prompt, timeout, cap, &mut on);
                tokio::pin!(turn);
                let ended = loop {
                    tokio::select! {
                        biased;
                        r = &mut turn => break r.map(|e| (e, Usage::default())),
                        c = rx.recv() => match arrive(c, scene, deferred, &emit) {
                            Arrival::CancelThis => {
                                by_player = is_chat;
                                canceller.cancel();
                            }
                            Arrival::Shutdown => {
                                shutdown = true;
                                canceller.cancel();
                            }
                            Arrival::Handled => {}
                        },
                    }
                };
                if is_explain {
                    // The session was made for this one script; the agent forgets it, when it can,
                    // and what it says to being asked is not waited for.
                    conn.forget_session(&sid);
                }
                ended
            }
            Some(Backend::Direct { sess, decision }) => {
                let system = if is_explain {
                    String::new()
                } else {
                    context_of(context_scene, &ctx.req.persona, &user_md, false)
                };
                let tools: Arc<dyn ToolSet> = if is_explain {
                    Arc::new(NoTools)
                } else {
                    self.env.shared.tools.clone()
                };
                let mut alone = None;
                let (sess, user_text): (&mut DirectSession, String) = match scene {
                    Scene::Chat(_) => (sess, text.to_string()),
                    Scene::Decision { .. } => {
                        let made = redactor.scrub(text);
                        Redactor::log_hits("prompt", &made.hits);
                        match decision.as_mut() {
                            Some((_, s)) => (s, made.text),
                            None => return Err(BrainError::SessionMissing("no session".into())),
                        }
                    }
                    Scene::Explain { .. } => {
                        let made = redactor.scrub(text);
                        Redactor::log_hits("prompt", &made.hits);
                        let Selected::Direct(model) = &ctx.selected else {
                            return Err(BrainError::Config("尚未连接 AI".to_string()));
                        };
                        let spec = ctx
                            .req
                            .cfg
                            .direct
                            .get(model)
                            .cloned()
                            .ok_or_else(|| BrainError::Config("设置里没有这个模型".to_string()))?;
                        let key = ctx
                            .req
                            .env
                            .get(&spec.key_env)
                            .ok_or_else(|| BrainError::Config(format!("未设置环境变量 {}", spec.key_env)))?;
                        let log_sessions = sessions.clone();
                        let log_clock = clock.clone();
                        let log: SentLog = Arc::new(move |kind, text| {
                            let now = log_clock();
                            log_sessions.log_sent(&day_string(now), now, kind, text);
                        });
                        (
                            alone.insert(DirectSession::ephemeral(
                                &spec,
                                key,
                                self.env.shared.redactor.clone(),
                                log,
                            )?),
                            made.text,
                        )
                    }
                };
                let turn = sess.chat(&system, &user_text, tools, &mut on);
                tokio::pin!(turn);
                // The direct way has no limit of its own; the script of an explanation is given one.
                let limit = tokio::time::sleep(if is_explain {
                    timeout
                } else {
                    Duration::from_secs(365 * 86_400)
                });
                tokio::pin!(limit);
                loop {
                    tokio::select! {
                        biased;
                        r = &mut turn => break r.map(|u| (TurnEnd::Done, u)),
                        () = &mut limit, if is_explain => break Err(BrainError::Timeout),
                        c = rx.recv() => match arrive(c, scene, deferred, &emit) {
                            Arrival::CancelThis => {
                                by_player = is_chat;
                                break Ok((TurnEnd::Cancelled, Usage::default()));
                            }
                            Arrival::Shutdown => {
                                shutdown = true;
                                break Ok((TurnEnd::Cancelled, Usage::default()));
                            }
                            Arrival::Handled => {}
                        },
                    }
                }
            }
            None => Err(BrainError::Config("尚未连接 AI".to_string())),
        };
        if shutdown {
            self.stop = true;
        }
        if working.load(Ordering::SeqCst) {
            emit.emit(BrainEvent::Thinking(false));
        }
        let (end, usage) = result?;
        let said = answer.lock().map(|a| a.clone()).unwrap_or_default();
        if end != TurnEnd::Cancelled && said.trim().is_empty() {
            return Err(BrainError::EmptyOutput);
        }
        Ok(Outcome {
            cancelled: end == TurnEnd::Cancelled || by_player,
            usage,
            text: said,
        })
    }
}

/// Whether `cfg` and `env` name a model that can be talked to without asking anything of the
/// player: a direct model whose key is set, or an agent, the one chosen by default included (one
/// that cannot be started tells why in the chat).
pub fn can_autoconnect(cfg: &AiConfig, env: &AiEnv) -> bool {
    match cfg.selected() {
        Selected::Direct(id) => cfg.direct.get(&id).is_some_and(|d| env.is_set(&d.key_env)),
        Selected::Agent(_) => true,
        Selected::None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_call_that_runs_is_the_tool_and_an_update_without_a_name_keeps_it() {
        let mut calls = ToolCalls::default();
        assert_eq!(calls.latest(), None);
        // The agent protocol: a call with a title, then updates that give only the status.
        assert_eq!(
            calls.note("c1", "kunlun get_market", Some(ToolStatus::Pending)),
            Some(Some("kunlun get_market".to_string()))
        );
        assert_eq!(calls.note("c1", "", Some(ToolStatus::Running)), None, "no change");
        assert_eq!(calls.note("c1", "", None), None);
        // A second call while the first runs: the latest wins, and the first comes back after it.
        assert_eq!(
            calls.note("c2", "mcp__kunlun__get_volume_profile", Some(ToolStatus::Running)),
            Some(Some("mcp__kunlun__get_volume_profile".to_string()))
        );
        assert_eq!(
            calls.note("c2", "", Some(ToolStatus::Done)),
            Some(Some("kunlun get_market".to_string()))
        );
        assert_eq!(calls.note("c1", "", Some(ToolStatus::Failed)), Some(None));
        assert_eq!(calls.latest(), None);
        // The end of a call never seen changes nothing.
        assert_eq!(calls.note("c9", "", Some(ToolStatus::Done)), None);
        // A call named only by a later update.
        assert_eq!(calls.note("c3", "", Some(ToolStatus::Pending)), None, "no name yet");
        assert_eq!(
            calls.note("c3", "kunlun get_state", None),
            Some(Some("kunlun get_state".to_string()))
        );
        // The direct API names the call in both of its updates.
        assert_eq!(
            calls.note("call-1", "get_account", Some(ToolStatus::Running)),
            Some(Some("get_account".to_string()))
        );
        assert_eq!(
            calls.note("call-1", "get_account", Some(ToolStatus::Done)),
            Some(Some("kunlun get_state".to_string()))
        );
        // The answer is written: no tool runs.
        assert!(calls.clear());
        assert_eq!(calls.latest(), None);
        assert!(!calls.clear(), "nothing ran");
    }

    #[test]
    fn the_default_agent_connects_by_itself_and_a_setting_of_none_does_not() {
        let env = AiEnv::with_process("", |_| None);
        // No file: the default agent.
        let (cfg, _) = AiConfig::load(None, None);
        assert!(!cfg.configured);
        assert!(can_autoconnect(&cfg, &env));
        // A file that chooses nothing, and a direct model without its key, wait for the player.
        let (none, _) = AiConfig::load(Some(r#"default = "none""#), None);
        assert!(!can_autoconnect(&none, &env));
        let direct = r#"
default = "direct"
[direct.direct]
provider = "kimi"
model = "kimi-k2"
key_env = "MOONSHOT_API_KEY"
"#;
        let (keyless, _) = AiConfig::load(Some(direct), None);
        assert!(!can_autoconnect(&keyless, &env));
        assert!(can_autoconnect(
            &keyless,
            &AiEnv::with_process("MOONSHOT_API_KEY=k", |_| None)
        ));
    }
}
