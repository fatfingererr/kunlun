//! The link to the model the character thinks with: the settings, an agent started through the
//! agent protocol or an API reached directly, the tools the model may call, and the filter every
//! string the program sends passes first. [`Brain`] is what the window holds; the work runs on a
//! thread of its own.

pub mod acp;
pub mod config;
pub mod custom;
pub mod direct;
pub mod errors;
pub mod mcp;
pub mod memory;
pub mod persona;
pub mod proc;
pub mod redact;
pub mod registry;
pub mod runner;
pub mod secrets;
pub mod sessions;
pub mod snapshot;
pub mod tools;

#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod testkit;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use arc_swap::ArcSwap;
use kunlun_client::EventWaker;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use self::acp::AuthMethodInfo;
use self::config::{AiConfig, AiEnv, Selected};
use self::errors::ErrorClass;
use self::redact::Redactor;
use self::registry::Registry;
use self::runner::{Emitter, RunnerEnv, Shared};
use self::sessions::{ChatEntry, Sessions};
use self::snapshot::SnapshotHub;
use self::tools::{KunlunTools, ToolRequest, UiBridge};

/// How many lines of the chat are kept on screen.
pub const CHAT_SHOWN: usize = 50;

/// What the window asks the connection for.
#[derive(Debug, Clone)]
pub struct ConnectRequest {
    /// The settings
    pub cfg: AiConfig,
    /// The keys
    pub env: Arc<AiEnv>,
    /// The folder of the executable
    pub exe_dir: Option<PathBuf>,
    /// The account's working folder
    pub work_dir: PathBuf,
    /// The persona's text
    pub persona: String,
}

/// What the window tells the AI thread.
#[derive(Debug)]
pub enum BrainCommand {
    /// Connect to what the settings choose
    Connect(Box<ConnectRequest>),
    /// Let go of the connection
    Disconnect,
    /// Log in the agent with a method it offered
    Authenticate(String),
    /// A line the player wrote
    Chat {
        /// The number of the turn
        id: u64,
        /// What the player wrote
        text: String,
    },
    /// Stop the chat turn with this number, whether it runs or waits behind another turn
    CancelTurn(u64),
    /// A decision round: the program's text for the day's decision session
    Decide {
        /// The number of the round
        id: u64,
        /// The Shanghai day (`YYYYMMDD`) whose session it belongs to
        day: u32,
        /// What the program asks
        prompt: String,
    },
    /// Write the script of an explanation: a conversation of its own, no tools, no persona, and
    /// no effect on the chat or the decisions
    Explain {
        /// The number of the request, made by [`Brain::explain`]
        id: u64,
        /// The whole prompt, made by the program
        prompt: String,
        /// How hard the model is asked to think
        effort: Effort,
    },
    /// Stop the request `id` of an explanation, whether it runs or waits behind a turn
    CancelExplain(u64),
    /// List the models of the direct API
    RefreshModels,
    /// Read the agent registry
    RefreshRegistry {
        /// The folder of the executable, where the copy is kept
        exe_dir: Option<PathBuf>,
        /// Whether to ask the network
        fetch: bool,
    },
    /// Download an agent of the registry
    InstallAgent {
        /// Its id
        id: String,
        /// The folder of the executable
        exe_dir: Option<PathBuf>,
    },
    /// End the thread
    Shutdown,
}

/// How hard a model is asked to think about a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Effort {
    /// Slower and closer to the reply
    #[default]
    High,
    /// Faster
    Low,
}

/// The effort asked unless the player chose another.
pub const DEFAULT_EFFORT: Effort = Effort::High;

impl Effort {
    /// The value an agent's setting is given, which is also how the settings name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Effort::High => "high",
            Effort::Low => "low",
        }
    }

    /// The effort a setting names; `None` for a word that is none of them.
    pub fn from_setting(word: &str) -> Option<Effort> {
        match word.trim().to_ascii_lowercase().as_str() {
            "high" => Some(Effort::High),
            "low" => Some(Effort::Low),
            _ => None,
        }
    }
}

/// Why a script did not come.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplainFail {
    /// Nothing is connected
    NotConnected,
    /// It took longer than the limit
    Timeout,
    /// It was asked to stop
    Cancelled,
    /// It failed in some other way
    Failed(ErrorClass),
}

/// What an explanation's request came to: the model's text, or why there is none.
pub type ExplainResult = Result<String, ExplainFail>;

/// Where the connection stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrainStatus {
    /// Nothing is connected
    Disconnected,
    /// Starting
    Connecting,
    /// The agent wants a login
    AuthRequired(Vec<AuthMethodInfo>),
    /// Ready to talk
    Ready {
        /// What it is called
        agent_name: String,
        /// Its version
        version: Option<String>,
    },
    /// It cannot be used
    Failed {
        /// What kind of failure
        class: ErrorClass,
        /// What to do about it
        hint: String,
    },
}

/// What the AI thread tells the window.
#[derive(Debug, Clone)]
pub enum BrainEvent {
    /// The connection changed
    Status(BrainStatus),
    /// A piece of the answer
    ChatChunk {
        /// The turn
        id: u64,
        /// The text
        text: String,
    },
    /// The turn ended
    ChatDone {
        /// The turn
        id: u64,
        /// The player stopped it
        cancelled: bool,
    },
    /// The turn failed for good
    ChatFailed {
        /// The turn
        id: u64,
        /// What kind of failure
        class: ErrorClass,
        /// What to show
        message: String,
    },
    /// A decision round ended
    DecisionDone {
        /// The round
        id: u64,
        /// What she answered, or why she did not
        result: Result<String, (ErrorClass, String)>,
    },
    /// A request for a script ended
    ExplainDone {
        /// The request
        id: u64,
        /// The model's text, or why there is none
        result: ExplainResult,
    },
    /// She works on something (a tool call, thinking)
    Thinking(bool),
    /// The tool she runs changed: its name as the agent gives it, `None` when none runs
    Tool(Option<String>),
    /// The models of the direct API
    Models(Result<Vec<String>, String>),
    /// What was used
    Usage {
        /// Turns since the program started
        turns_today: u32,
        /// Tokens sent
        tokens_in: u64,
        /// Tokens received
        tokens_out: u64,
    },
    /// The agent registry
    Registry(Box<Registry>),
    /// An install moves on
    InstallProgress {
        /// The agent
        id: String,
        /// Percent
        percent: u8,
    },
    /// An install ended
    InstallDone {
        /// The agent
        id: String,
        /// How it went
        result: Result<(), String>,
    },
}

/// Who says a line of the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// The player
    Player,
    /// The character
    Chan,
}

/// One line of the chat on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    /// The turn it belongs to; 0 for lines read from the file
    pub id: u64,
    /// Who says it
    pub who: Who,
    /// The text so far
    pub text: String,
    /// The turn failed; the text is the reason
    pub failed: bool,
    /// The player stopped the turn
    pub cancelled: bool,
    /// More of it is coming
    pub streaming: bool,
    /// When the line was written to the chat file, in microseconds: the key of the line. A line read
    /// from the file has the time the file holds; a line of hers still streaming, or that was never
    /// written (a failed turn), has 0. The player's line has the time it was sent.
    pub ts: u64,
}

impl ChatLine {
    /// Whether the line is something she said that can be explained: hers, finished, neither failed
    /// nor cancelled, not empty, and written to the file (so that it has a key).
    pub fn explainable(&self) -> bool {
        self.who == Who::Chan
            && !self.streaming
            && !self.failed
            && !self.cancelled
            && self.ts != 0
            && !self.text.trim().is_empty()
    }
}

/// A reply of hers and what the player said to bring it about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyContext {
    /// The reply's text
    pub reply: String,
    /// The player's line it answers; `None` when she spoke first
    pub player: Option<String>,
}

/// The reply written at `reply_us` among `lines` with the player's line before it: the line of the
/// same turn when the lines have turn numbers, else the line just above when that is the player's.
/// `None` when no line of hers can be explained at that time.
pub fn reply_context(lines: &[ChatLine], reply_us: u64) -> Option<ReplyContext> {
    let at = lines.iter().position(|l| l.ts == reply_us && l.explainable())?;
    let reply = &lines[at];
    let player = lines[..at]
        .iter()
        .rev()
        .find(|l| l.who == Who::Player && reply.id != 0 && l.id == reply.id)
        .or_else(|| at.checked_sub(1).map(|i| &lines[i]).filter(|l| l.who == Who::Player))
        .map(|l| l.text.clone());
    Some(ReplyContext {
        reply: reply.text.clone(),
        player,
    })
}

/// The state of an install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallState {
    /// Downloading, percent
    Running(u8),
    /// Done
    Done,
    /// Failed with a reason
    Failed(String),
}

/// What was used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageInfo {
    /// Turns
    pub turns: u32,
    /// Tokens sent
    pub tokens_in: u64,
    /// Tokens received
    pub tokens_out: u64,
}

/// How a decision round ended.
pub type DecisionResult = Result<String, (ErrorClass, String)>;

/// What the window holds of the link.
pub struct Brain {
    tx: UnboundedSender<BrainCommand>,
    events: Receiver<BrainEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// What the AI thread shares
    pub shared: Arc<Shared>,
    /// What the tools ask of the window's thread
    pub requests: Receiver<ToolRequest>,
    /// The faces the character was asked to make
    pub faces: Receiver<String>,
    /// Where the connection stands
    pub status: BrainStatus,
    /// The chat on screen
    pub lines: Vec<ChatLine>,
    /// The turn that runs
    pub running: Option<u64>,
    /// She works on something
    pub thinking: bool,
    /// The tool she runs now, as the agent names it (`kunlun get_market`,
    /// `mcp__kunlun__get_market`, `get_market`, ...)
    pub tool: Option<String>,
    /// What was used
    pub usage: UsageInfo,
    /// The models of the direct API, or why they are not listed
    pub models: Option<Result<Vec<String>, String>>,
    /// The agent registry
    pub registry: Option<Registry>,
    /// The installs by agent id
    pub installs: BTreeMap<String, InstallState>,
    /// The decision round that runs
    pub deciding: Option<u64>,
    /// Something of hers is on stage: she speaks unprompted when it is over, not before
    pub hold_proactive: bool,
    decisions: std::collections::VecDeque<(u64, DecisionResult)>,
    explained: std::collections::VecDeque<(u64, ExplainResult)>,
    explaining: std::collections::BTreeSet<u64>,
    proactive: std::collections::BTreeSet<u64>,
    next_id: u64,
    sessions: Option<Sessions>,
}

impl Brain {
    /// Starts the AI thread; `waker` repaints the window when something happens.
    pub fn new(waker: EventWaker) -> Brain {
        let hub = SnapshotHub::default();
        let redactor = Arc::new(ArcSwap::from_pointee(Redactor::default()));
        let (ui, requests) = UiBridge::channel(waker.clone());
        let (face_tx, faces) = std::sync::mpsc::channel();
        let clock: Arc<dyn Fn() -> u64 + Send + Sync> = Arc::new(kunlun_trading_app::model::timefmt::now_us);
        let tools = Arc::new(KunlunTools::new(
            hub.clone(),
            ui,
            redactor.clone(),
            face_tx,
            clock.clone(),
        ));
        let shared = Arc::new(Shared {
            hub,
            redactor,
            tools,
            token: std::sync::Mutex::new(None),
        });
        let (tx, rx) = unbounded_channel();
        let (ev_tx, events) = std::sync::mpsc::channel();
        let env = RunnerEnv {
            shared: shared.clone(),
            emit: Emitter::new(ev_tx, waker),
            exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("kunlun-chan")),
            clock,
        };
        let thread = std::thread::Builder::new()
            .name("kunlun-chan-ai".to_string())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build();
                match rt {
                    Ok(rt) => rt.block_on(runner::run(env, rx)),
                    Err(e) => tracing::error!("chan.brain: runtime.failed err=\"{e}\""),
                }
            })
            .map_err(|e| tracing::error!("chan.brain: thread.failed err=\"{e}\""))
            .ok();
        Brain {
            tx,
            events,
            thread,
            shared,
            requests,
            faces,
            status: BrainStatus::Disconnected,
            lines: Vec::new(),
            running: None,
            thinking: false,
            tool: None,
            usage: UsageInfo::default(),
            models: None,
            registry: None,
            installs: BTreeMap::new(),
            deciding: None,
            hold_proactive: false,
            decisions: std::collections::VecDeque::new(),
            explained: std::collections::VecDeque::new(),
            explaining: std::collections::BTreeSet::new(),
            proactive: std::collections::BTreeSet::new(),
            next_id: 1,
            sessions: None,
        }
    }

    /// Sends a command to the AI thread.
    pub fn send(&self, cmd: BrainCommand) {
        let _ = self.tx.send(cmd);
    }

    /// Points the chat history at the account's working folder (or at none), and loads what was
    /// said before.
    pub fn bind_sessions(&mut self, dir: Option<&std::path::Path>) {
        self.sessions = dir.map(Sessions::new);
        self.lines.clear();
        self.running = None;
        self.thinking = false;
        self.tool = None;
        if let Some(s) = &self.sessions {
            self.lines = s
                .load_chat(CHAT_SHOWN)
                .into_iter()
                .map(|e| ChatLine {
                    id: 0,
                    who: if e.player { Who::Player } else { Who::Chan },
                    text: e.text,
                    failed: false,
                    cancelled: false,
                    streaming: false,
                    ts: e.ts,
                })
                .collect();
        }
    }

    /// The token of the tool server, once it runs.
    pub fn mcp_token(&self) -> Option<String> {
        self.shared.token.lock().ok().and_then(|t| t.clone())
    }

    /// Replaces the filter.
    pub fn set_redactor(&self, redactor: Redactor) {
        self.shared.redactor.store(Arc::new(redactor));
    }

    /// Whether a line may be sent now: connected and no turn running.
    pub fn can_chat(&self) -> bool {
        matches!(self.status, BrainStatus::Ready { .. }) && self.running.is_none()
    }

    /// Sends a line the player wrote; `false` when it cannot be sent now.
    pub fn chat(&mut self, text: &str, now_us: u64) -> bool {
        self.chat_with_note(text, None, now_us)
    }

    /// Sends a line the player wrote with a line of the program's own after it, set apart by a blank
    /// line: what the model is told is both, while the chat shows and keeps only what the player
    /// wrote. The program's line passes the filter; the player's words go as they are.
    pub fn chat_with_note(&mut self, text: &str, note: Option<&str>, now_us: u64) -> bool {
        let text = text.trim();
        if text.is_empty() || !self.can_chat() {
            return false;
        }
        let told = match note.map(str::trim).filter(|n| !n.is_empty()) {
            Some(note) => {
                let made = self.shared.redactor.load().scrub(note);
                Redactor::log_hits("chat.note", &made.hits);
                format!("{text}\n\n{}", made.text)
            }
            None => text.to_string(),
        };
        let id = self.next_id;
        self.next_id += 1;
        self.lines.push(ChatLine {
            id,
            who: Who::Player,
            text: text.to_string(),
            failed: false,
            cancelled: false,
            streaming: false,
            ts: now_us,
        });
        self.lines.push(ChatLine {
            id,
            who: Who::Chan,
            text: String::new(),
            failed: false,
            cancelled: false,
            streaming: true,
            ts: 0,
        });
        if let Some(s) = &self.sessions {
            s.append_chat(&ChatEntry {
                ts: now_us,
                player: true,
                text: text.to_string(),
            });
        }
        self.running = Some(id);
        self.send(BrainCommand::Chat { id, text: told });
        true
    }

    /// The reply of hers written at `reply_us` and the player's line before it, as [`reply_context`].
    pub fn reply_context(&self, reply_us: u64) -> Option<ReplyContext> {
        reply_context(&self.lines, reply_us)
    }

    /// Whether a decision round may start: connected and none runs.
    pub fn can_decide(&self) -> bool {
        matches!(self.status, BrainStatus::Ready { .. }) && self.deciding.is_none()
    }

    /// Starts decision round `id` of the Shanghai day `day` with the program's `prompt`; `false`
    /// when it cannot start.
    pub fn decide(&mut self, id: u64, day: u32, prompt: String) -> bool {
        if !self.can_decide() {
            return false;
        }
        self.deciding = Some(id);
        self.send(BrainCommand::Decide { id, day, prompt });
        true
    }

    /// The decision round that ended, oldest first.
    pub fn take_decision(&mut self) -> Option<(u64, DecisionResult)> {
        self.decisions.pop_front()
    }

    /// Whether a script may be asked for: connected.
    pub fn can_explain(&self) -> bool {
        matches!(self.status, BrainStatus::Ready { .. })
    }

    /// Asks for a script with the program's `prompt`; the number of the request, or `None` when it
    /// cannot be asked now. The chat and the decisions are not touched: the request waits its turn
    /// on the AI thread, and what comes of it is taken with [`Brain::take_explain`].
    pub fn explain(&mut self, prompt: String, effort: Effort) -> Option<u64> {
        if !self.can_explain() {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.explaining.insert(id);
        self.send(BrainCommand::Explain { id, prompt, effort });
        Some(id)
    }

    /// Gives up request `id`: whether it runs or waits, the AI thread stops it, and nothing of it
    /// comes back.
    pub fn cancel_explain(&mut self, id: u64) {
        if self.explaining.remove(&id) {
            self.send(BrainCommand::CancelExplain(id));
        }
        self.explained.retain(|(i, _)| *i != id);
    }

    /// What came of request `id`, once it has.
    pub fn take_explain(&mut self, id: u64) -> Option<ExplainResult> {
        let at = self.explained.iter().position(|(i, _)| *i == id)?;
        self.explained.remove(at).map(|(_, r)| r)
    }

    /// Whether request `id` was asked and has not come back.
    pub fn is_explaining(&self, id: u64) -> bool {
        self.explaining.contains(&id)
    }

    /// Says something to the player on the program's own account: `text` is made by the program, so
    /// it passes the filter; the answer is shown unless it is `[SILENT]`. `false` when the chat is
    /// busy or not connected, or something of hers is on stage.
    pub fn proactive(&mut self, text: &str) -> bool {
        if !self.can_chat() || self.hold_proactive || text.trim().is_empty() {
            return false;
        }
        let id = self.next_id;
        self.next_id += 1;
        let made = self.shared.redactor.load().scrub(text);
        Redactor::log_hits("proactive", &made.hits);
        self.lines.push(ChatLine {
            id,
            who: Who::Chan,
            text: String::new(),
            failed: false,
            cancelled: false,
            streaming: true,
            ts: 0,
        });
        self.proactive.insert(id);
        self.running = Some(id);
        self.send(BrainCommand::Chat { id, text: made.text });
        true
    }

    fn drop_line(&mut self, id: u64) {
        self.lines.retain(|l| !(l.id == id && l.who == Who::Chan));
    }

    /// Stops the chat turn that was asked for and has not ended, whether it runs or waits behind
    /// another turn.
    pub fn cancel(&self) {
        if let Some(id) = self.running {
            self.send(BrainCommand::CancelTurn(id));
        }
    }

    fn line_of(&mut self, id: u64) -> Option<&mut ChatLine> {
        self.lines.iter_mut().rev().find(|l| l.id == id && l.who == Who::Chan)
    }

    /// Takes the events that came; `true` when anything changed.
    pub fn poll(&mut self, now_us: u64) -> bool {
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            changed = true;
            match event {
                BrainEvent::Status(s) => self.status = s,
                BrainEvent::ChatChunk { id, text } => {
                    if let Some(l) = self.line_of(id) {
                        l.text.push_str(&text);
                    }
                }
                BrainEvent::ChatDone { id, .. } if self.proactive.remove(&id) => {
                    let said = self
                        .lines
                        .iter()
                        .rev()
                        .find(|l| l.id == id && l.who == Who::Chan)
                        .map(|l| l.text.clone())
                        .unwrap_or_default();
                    if said.trim().is_empty() || said.contains(crate::chan::decision::SILENT) {
                        self.drop_line(id);
                    } else {
                        if let Some(l) = self.line_of(id) {
                            l.streaming = false;
                            l.ts = now_us;
                        }
                        if let Some(s) = &self.sessions {
                            s.append_chat(&ChatEntry {
                                ts: now_us,
                                player: false,
                                text: said,
                            });
                        }
                    }
                    self.running = None;
                    self.thinking = false;
                    self.tool = None;
                }
                BrainEvent::ChatFailed { id, .. } if self.proactive.remove(&id) => {
                    self.drop_line(id);
                    self.running = None;
                    self.thinking = false;
                    self.tool = None;
                }
                BrainEvent::DecisionDone { id, result } => {
                    self.deciding = None;
                    self.thinking = false;
                    self.tool = None;
                    self.decisions.push_back((id, result));
                }
                BrainEvent::ChatDone { id, cancelled } => {
                    let mut said = String::new();
                    if let Some(l) = self.line_of(id) {
                        l.streaming = false;
                        l.cancelled = cancelled;
                        said = l.text.clone();
                        if !said.is_empty() {
                            l.ts = now_us;
                        }
                    }
                    if let (Some(s), false) = (&self.sessions, said.is_empty()) {
                        s.append_chat(&ChatEntry {
                            ts: now_us,
                            player: false,
                            text: said,
                        });
                    }
                    self.running = None;
                    self.thinking = false;
                    self.tool = None;
                }
                BrainEvent::ChatFailed { id, message, .. } => {
                    if let Some(l) = self.line_of(id) {
                        l.streaming = false;
                        l.failed = true;
                        l.text = message;
                    }
                    self.running = None;
                    self.thinking = false;
                    self.tool = None;
                }
                BrainEvent::ExplainDone { id, result } => {
                    if self.explaining.remove(&id) {
                        self.explained.push_back((id, result));
                    }
                }
                BrainEvent::Thinking(on) => {
                    self.thinking = on;
                    if !on {
                        self.tool = None;
                    }
                }
                BrainEvent::Tool(tool) => self.tool = tool,
                BrainEvent::Models(m) => self.models = Some(m),
                BrainEvent::Usage {
                    turns_today,
                    tokens_in,
                    tokens_out,
                } => {
                    self.usage = UsageInfo {
                        turns: turns_today,
                        tokens_in,
                        tokens_out,
                    }
                }
                BrainEvent::Registry(r) => self.registry = Some(*r),
                BrainEvent::InstallProgress { id, percent } => {
                    self.installs.insert(id, InstallState::Running(percent));
                }
                BrainEvent::InstallDone { id, result } => {
                    self.installs.insert(
                        id,
                        match result {
                            Ok(()) => InstallState::Done,
                            Err(e) => InstallState::Failed(e),
                        },
                    );
                }
            }
        }
        changed
    }

    /// The agent or model the settings choose, for the status line.
    pub fn selected_label(cfg: &AiConfig) -> Option<String> {
        match cfg.selected() {
            Selected::Agent(id) | Selected::Direct(id) => Some(id),
            Selected::None => None,
        }
    }
}

impl Drop for Brain {
    fn drop(&mut self) {
        let _ = self.tx.send(BrainCommand::Shutdown);
        if let Some(t) = self.thread.take() {
            // The thread ends within moments of the command; do not hold the window longer.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !t.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(test)]
mod reply_tests {
    use super::*;

    fn line(id: u64, who: Who, text: &str, ts: u64) -> ChatLine {
        ChatLine {
            id,
            who,
            text: text.into(),
            failed: false,
            cancelled: false,
            streaming: false,
            ts,
        }
    }

    #[test]
    fn a_line_can_be_explained_when_it_is_hers_finished_whole_and_has_a_key() {
        let ok = line(1, Who::Chan, "回覆", 5);
        assert!(ok.explainable());
        for bad in [
            ChatLine {
                who: Who::Player,
                ..ok.clone()
            },
            ChatLine {
                streaming: true,
                ..ok.clone()
            },
            ChatLine {
                failed: true,
                ..ok.clone()
            },
            ChatLine {
                cancelled: true,
                ..ok.clone()
            },
            ChatLine { ts: 0, ..ok.clone() },
            ChatLine {
                text: " \n".into(),
                ..ok.clone()
            },
        ] {
            assert!(!bad.explainable(), "{bad:?}");
        }
    }

    #[test]
    fn the_context_of_a_reply_is_its_text_and_the_players_line_of_the_same_turn_or_just_above() {
        let lines = [
            line(0, Who::Player, "历史上的问题", 10),
            line(0, Who::Chan, "历史上的回覆", 11),
            line(0, Who::Chan, "她主动说的", 12),
            line(7, Who::Player, "刚才的问题", 20),
            line(7, Who::Chan, "刚才的回覆", 21),
            line(8, Who::Chan, "还在打字", 0),
        ];
        let got = reply_context(&lines, 11).unwrap();
        assert_eq!(
            (got.reply.as_str(), got.player.as_deref()),
            ("历史上的回覆", Some("历史上的问题"))
        );
        let spoke_first = reply_context(&lines, 12).unwrap();
        assert_eq!(spoke_first.player, None, "the line above is hers");
        let this_turn = reply_context(&lines, 21).unwrap();
        assert_eq!(this_turn.player.as_deref(), Some("刚才的问题"));
        assert!(reply_context(&lines, 0).is_none(), "no key, no reply");
        assert!(
            reply_context(&lines, 10).is_none(),
            "the player's own line is not explained"
        );
        assert!(reply_context(&lines, 99).is_none());
    }
}
