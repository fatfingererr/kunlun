//! The whole link, driven the way the window drives it: [`Brain`] with an agent that is a script
//! (`tests/support/fake_agent.py`) and with an API that is a server on this computer. Nothing here
//! reaches a real service.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::acp::{AcpConnection, Hooks, ToolStatus, TurnEnd, Update};
use super::config::{AgentSpec, AiConfig, AiEnv, DirectSpec};
use super::errors::{BrainError, ErrorClass};
use super::proc::SpawnSpec;
use super::redact::{Redactor, SecretSet};
use super::snapshot::{AccountToolView, ToolSnapshot};
use super::testkit::{serve_http, Seen};
use super::tools::ToolRequest;
use super::{Brain, BrainCommand, BrainStatus, ConnectRequest, Effort, ExplainFail, ExplainResult, Who};
use crate::chan::drawing_tools::{self, Env};
use crate::chan::drawings::{Actor, Applied, DrawingCommand, DrawingPatch, DrawingStore, Origin};
use kunlun_trading_app::model::chart::DaysAxis;
use kunlun_trading_app::model::chart_objects::Geometry;

const ACCOUNT: &str = "A0010000001";
const NAME: &str = "测试户";
const GATEWAY: &str = "gateway.example:8888";
const KEY: &str = "sk-test-123456";

fn python() -> Option<PathBuf> {
    ["python", "python3"].iter().find_map(|name| {
        let path = which::which(name).ok()?;
        let ok = std::process::Command::new(&path)
            .args(["-c", "print(1)"])
            .output()
            .ok()?
            .status
            .success();
        ok.then_some(path)
    })
}

fn fake_agent() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("support")
        .join("fake_agent.py")
}

fn secrets() -> SecretSet {
    SecretSet {
        accounts: vec![ACCOUNT.into()],
        names: vec![NAME.into()],
        gateway: vec![GATEWAY.into(), "gateway.example".into()],
        secrets: vec![KEY.into()],
        paths: Vec::new(),
    }
}

/// A link with a fake agent in a working folder of its own.
struct Rig {
    brain: Brain,
    work: tempfile::TempDir,
    log: PathBuf,
    persona: String,
}

impl Rig {
    /// The rig, or `None` (with a note) on a computer without Python.
    fn new(mode: &str, extra: &[(&str, &str)], chat_timeout_s: u64) -> Option<Rig> {
        let py = python().or_else(|| {
            eprintln!("no Python on this computer; the test is skipped");
            None
        })?;
        let work = tempfile::tempdir().unwrap();
        let log = work.path().join("fake.log");
        let mut env = BTreeMap::new();
        env.insert("FAKE_MODE".to_string(), mode.to_string());
        env.insert("FAKE_LOG".to_string(), log.display().to_string());
        for (k, v) in extra {
            env.insert((*k).to_string(), (*v).to_string());
        }
        let mut cfg = AiConfig::default();
        cfg.agents.insert(
            "fake".into(),
            AgentSpec::Custom {
                command: py.display().to_string(),
                args: vec![fake_agent().display().to_string()],
                env,
                cwd: None,
            },
        );
        cfg.default = "fake".into();
        cfg.configured = true;
        cfg.limits.chat_timeout_s = chat_timeout_s;
        cfg.limits.decision_timeout_s = chat_timeout_s;
        cfg.limits.explain_timeout_s = chat_timeout_s;
        let mut rig = Rig {
            brain: Brain::new(Arc::new(|| {})),
            work,
            log,
            persona: format!(
                "## 我是谁\n昆仑酱。测试用的人格，故意提到账号 {ACCOUNT} 与 {GATEWAY}。\n\n## 红线\n- 不能下单\n"
            ),
        };
        rig.brain.set_redactor(Redactor::build(secrets()));
        rig.brain.bind_sessions(Some(&rig.work.path().join("sessions")));
        std::fs::create_dir_all(rig.work.path().join("persona")).unwrap();
        std::fs::write(
            rig.work.path().join("persona").join("USER.md"),
            format!("## 她累积\n- 玩家的账号 {ACCOUNT} 很长\n"),
        )
        .unwrap();
        rig.connect(cfg);
        Some(rig)
    }

    fn connect(&mut self, cfg: AiConfig) {
        self.brain.send(BrainCommand::Connect(Box::new(ConnectRequest {
            cfg,
            env: Arc::new(AiEnv::with_process("", |_| None)),
            exe_dir: None,
            work_dir: self.work.path().to_path_buf(),
            persona: self.persona.clone(),
        })));
    }

    /// Polls until `cond` holds; panics after `secs` with the state it was left in.
    fn wait(&mut self, secs: u64, what: &str, cond: impl Fn(&Brain) -> bool) {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            self.brain.poll(1);
            if cond(&self.brain) {
                return;
            }
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}; status {:?}, lines {:?}",
                self.brain.status,
                self.brain.lines
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn ready(&mut self) {
        self.wait(30, "the agent to be ready", |b| {
            matches!(b.status, BrainStatus::Ready { .. })
        });
    }

    fn say(&mut self, text: &str) {
        assert!(self.brain.chat(text, 1), "the chat accepts {text:?}");
    }

    fn idle(&mut self) {
        self.wait(30, "the turn to end", |b| b.running.is_none());
    }

    fn log_lines(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn kinds(&self, kind: &str) -> Vec<Value> {
        self.log_lines().into_iter().filter(|l| l["kind"] == kind).collect()
    }
}

fn last_chan(b: &Brain) -> &super::ChatLine {
    b.lines
        .iter()
        .rev()
        .find(|l| l.who == Who::Chan)
        .expect("a line of hers")
}

#[test]
fn acp_connection_runs_a_chat_against_a_fake_agent() {
    let Some(mut rig) = Rig::new("echo", &[], 30) else {
        return;
    };
    rig.ready();
    assert!(matches!(&rig.brain.status, BrainStatus::Ready { agent_name, .. } if agent_name == "fake-agent"));
    rig.say("你好");
    rig.idle();
    let line = last_chan(&rig.brain);
    assert!(!line.failed && !line.streaming, "{line:?}");
    assert!(line.text.starts_with("hello world: "), "{}", line.text);
    // The agent got the tools of the program as an HTTP server with the token, and the working folder.
    let new = rig.kinds("new");
    assert_eq!(new.len(), 1);
    let server = &new[0]["mcp"][0];
    assert_eq!(server["type"], "http");
    assert_eq!(server["name"], "kunlun");
    assert!(server["url"].as_str().unwrap().starts_with("http://127.0.0.1:"));
    assert!(server["headers"][0]["value"].as_str().unwrap().starts_with("Bearer "));
    assert_eq!(Path::new(new[0]["cwd"].as_str().unwrap()), rig.work.path());
    // The first message carries the persona and the scene, then the player's words as they are.
    let prompts = rig.kinds("prompt");
    let first = prompts[0]["text"].as_str().unwrap();
    assert!(first.contains("【场景】"), "{first}");
    assert!(first.ends_with("你好"));
    // The second does not repeat them.
    rig.say("再问一次");
    rig.idle();
    assert_eq!(rig.kinds("prompt")[1]["text"], "再问一次");
    assert_eq!(rig.brain.usage.turns, 2);
    // The rules the agent reads sit in its folder, and the history is kept.
    let agents = std::fs::read_to_string(rig.work.path().join("AGENTS.md")).unwrap();
    assert!(agents.contains("## 红线") && !agents.contains(ACCOUNT));
    let chat = std::fs::read_to_string(rig.work.path().join("sessions").join("chat.jsonl")).unwrap();
    assert_eq!(chat.lines().count(), 4);
}

#[test]
fn acp_connection_streams_the_pieces_in_order() {
    let Some(py) = python() else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let spec = SpawnSpec {
            program: py,
            args: vec![fake_agent().display().to_string()],
            env: BTreeMap::from([("FAKE_MODE".to_string(), "tool".to_string())]),
            cwd: dir.path().to_path_buf(),
        };
        let conn = AcpConnection::connect(&spec, Hooks::plain(dir.path())).await.unwrap();
        assert!(conn.capabilities().mcp_http && conn.capabilities().load_session);
        assert!(!conn.capabilities().system_prompt);
        let sid = conn
            .new_session(dir.path(), Vec::new(), Some("ignored without the capability"))
            .await
            .unwrap();
        let mut got = Vec::new();
        let end = conn
            .prompt(&sid, "hi", Duration::from_secs(20), Duration::from_secs(20), &mut |u| {
                got.push(u)
            })
            .await
            .unwrap();
        assert_eq!(end, TurnEnd::Done);
        let texts: Vec<&str> = got
            .iter()
            .filter_map(|u| {
                if let Update::Text(t) = u {
                    Some(t.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(texts, ["hello ", "world: hi"]);
        // The call, then its end, which names only the call.
        let calls: Vec<&Update> = got.iter().filter(|u| matches!(u, Update::ToolCall { .. })).collect();
        assert_eq!(
            calls,
            [
                &Update::ToolCall {
                    id: "c1".into(),
                    name: "kunlun get_volume_profile".into(),
                    status: Some(ToolStatus::Running)
                },
                &Update::ToolCall {
                    id: "c1".into(),
                    name: String::new(),
                    status: Some(ToolStatus::Done)
                }
            ]
        );
        // A session the agent does not know is reported as missing.
        let err = conn.load_session("nope", dir.path(), Vec::new()).await.unwrap_err();
        assert!(matches!(err, BrainError::SessionMissing(_)), "{err:?}");
        conn.shutdown().await;
    });
}

#[test]
fn the_brain_tells_the_tool_she_runs_until_the_call_ends() {
    // The call runs a second, and the reply comes a second after it ended.
    let Some(mut rig) = Rig::new("tool", &[("FAKE_TOOL_S", "1")], 30) else {
        return;
    };
    rig.ready();
    assert_eq!(rig.brain.tool, None);
    rig.say("看看价值区");
    rig.wait(20, "the tool call", |b| b.tool.is_some());
    assert_eq!(rig.brain.tool.as_deref(), Some("kunlun get_volume_profile"));
    assert!(rig.brain.thinking);
    // The end of the call names only the call: no tool runs, and the reply has not come yet.
    rig.wait(20, "the end of the call", |b| b.tool.is_none());
    assert!(rig.brain.running.is_some());
    assert!(rig.brain.thinking, "she still works on the reply");
    assert!(last_chan(&rig.brain).text.is_empty(), "{:?}", rig.brain.lines);
    rig.idle();
    assert!(last_chan(&rig.brain).text.starts_with("hello world: "));
    assert_eq!(rig.brain.tool, None);
    // A decision round tells its tools the same way.
    rig.decide(1, 20_261_209, "【场景】决策");
    rig.wait(20, "the tool call of the round", |b| b.tool.is_some());
    assert_eq!(rig.brain.tool.as_deref(), Some("kunlun get_volume_profile"));
    rig.answered(1).expect("an answer");
    assert_eq!(rig.brain.tool, None);
}

#[test]
fn a_direct_model_tells_the_tool_it_runs_until_the_call_ends() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = calls.clone();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (port, _seen, _srv) = rt.block_on(serve_http(move |_req: &Seen| {
        let body = if c.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "search_instruments", "arguments": "{\"keyword\": \"茅台\"}"}}]}}]})
        } else {
            json!({"choices": [{"delta": {"content": "找到了"}}]})
        };
        (200, "text/event-stream", format!("data: {body}\n\ndata: [DONE]\n\n"))
    }));
    let work = tempfile::tempdir().unwrap();
    let mut brain = Brain::new(Arc::new(|| {}));
    brain.bind_sessions(Some(&work.path().join("sessions")));
    let mut cfg = AiConfig::default();
    cfg.direct.insert(
        "direct".into(),
        DirectSpec {
            provider: "kimi".into(),
            model: "m-1".into(),
            base_url: Some(format!("http://127.0.0.1:{port}/v1")),
            key_env: "TEST_KEY".into(),
        },
    );
    cfg.default = "direct".into();
    cfg.configured = true;
    brain.send(BrainCommand::Connect(Box::new(ConnectRequest {
        cfg,
        env: Arc::new(AiEnv::with_process("", |n| (n == "TEST_KEY").then(|| KEY.to_string()))),
        exe_dir: None,
        work_dir: work.path().to_path_buf(),
        persona: String::new(),
    })));
    let wait = |brain: &mut Brain, what: &str, cond: &dyn Fn(&Brain) -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !cond(brain) {
            brain.poll(1);
            assert!(
                Instant::now() < end,
                "timed out: {what}; {:?} {:?}",
                brain.status,
                brain.lines
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&mut brain, "ready", &|b| matches!(b.status, BrainStatus::Ready { .. }));
    assert!(brain.chat("茅台在哪", 1));
    // The search asks the window and waits for it: meanwhile the tool is the search.
    wait(&mut brain, "the tool call", &|b| b.tool.is_some());
    assert_eq!(brain.tool.as_deref(), Some("search_instruments"));
    let end = Instant::now() + Duration::from_secs(10);
    let request = loop {
        if let Ok(r) = brain.requests.try_recv() {
            break r;
        }
        assert!(Instant::now() < end, "the search did not ask the window");
        std::thread::sleep(Duration::from_millis(20));
    };
    let super::tools::ToolRequest::Search { reply, .. } = request else {
        panic!("a search");
    };
    reply.send(Vec::new()).unwrap();
    wait(&mut brain, "the answer", &|b| b.running.is_none());
    assert_eq!(last_chan(&brain).text, "找到了");
    assert_eq!(brain.tool, None);
}

#[test]
fn acp_fake_agent_that_hangs_times_out_and_is_cancelled() {
    let Some(mut rig) = Rig::new("hang", &[], 1) else {
        return;
    };
    rig.ready();
    let started = Instant::now();
    rig.say("在吗");
    rig.idle();
    assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
    let line = last_chan(&rig.brain);
    assert!(line.failed, "{line:?}");
    assert!(!rig.kinds("cancel").is_empty(), "the agent was asked to cancel");
    // The connection is still good, and the next turn starts a new session because the timed-out
    // one may hold a tool call without its result.
    assert!(matches!(rig.brain.status, BrainStatus::Ready { .. }));
    rig.say("还在吗");
    rig.idle();
    assert_eq!(rig.kinds("new").len(), 2);
    let ledger = std::fs::read_to_string(rig.work.path().join("sessions").join("errors.jsonl")).unwrap();
    assert!(ledger.contains("\"timeout\""));
    assert!(!ledger.contains("在吗"), "the ledger holds no text");
}

#[test]
fn a_turn_that_keeps_telling_its_progress_outlasts_the_quiet_time() {
    // Five pieces 0.6 s apart: three seconds in all, never a second without a word.
    let Some(mut rig) = Rig::new("slow", &[], 1) else {
        return;
    };
    rig.ready();
    let started = Instant::now();
    rig.say("慢慢说");
    rig.idle();
    assert!(started.elapsed() >= Duration::from_secs(2), "{:?}", started.elapsed());
    let line = last_chan(&rig.brain);
    assert!(!line.failed, "{line:?}");
    assert!(line.text.contains("step 4"), "{line:?}");
    assert!(rig.kinds("cancel").is_empty(), "nothing was cancelled");
}

#[test]
fn cancelling_a_turn_stops_it_and_returns_to_ready() {
    let Some(mut rig) = Rig::new("hang", &[], 60) else {
        return;
    };
    rig.ready();
    rig.say("慢慢想");
    let end = Instant::now() + Duration::from_secs(20);
    while rig.kinds("prompt").is_empty() {
        assert!(Instant::now() < end, "the prompt never reached the agent");
        rig.brain.poll(1);
        std::thread::sleep(Duration::from_millis(20));
    }
    rig.brain.cancel();
    rig.idle();
    let line = last_chan(&rig.brain);
    assert!(line.cancelled && !line.failed, "{line:?}");
    assert!(matches!(rig.brain.status, BrainStatus::Ready { .. }));
    assert!(rig.brain.can_chat());
}

#[test]
fn acp_permission_requests_other_than_our_tools_are_refused() {
    let Some(mut rig) = Rig::new("permission", &[], 30) else {
        return;
    };
    rig.ready();
    rig.say("做点事");
    rig.idle();
    let bash = rig.kinds("permission-bash");
    assert_eq!(bash[0]["outcome"]["outcome"], "cancelled", "{bash:?}");
    let ours = rig.kinds("permission-ours");
    assert_eq!(ours[0]["outcome"]["outcome"], "selected");
    assert_eq!(ours[0]["outcome"]["optionId"], "allow");
}

#[test]
fn the_agent_reads_files_only_inside_the_working_folder_and_what_it_reads_is_filtered() {
    let Some(mut rig) = Rig::new("read", &[], 30) else {
        return;
    };
    std::fs::write(rig.work.path().join("note.txt"), format!("note of {ACCOUNT}")).unwrap();
    std::fs::write(rig.work.path().parent().unwrap().join("secret.txt"), "outside").unwrap();
    rig.ready();
    rig.say("读一下");
    rig.idle();
    let read = rig.kinds("read");
    let inside = read[0]["inside"]["content"].as_str().unwrap();
    assert_eq!(inside, "note of ***");
    assert_eq!(read[0]["outside_error"], true);
    let _ = std::fs::remove_file(rig.work.path().parent().unwrap().join("secret.txt"));
}

#[test]
fn a_failed_login_to_the_agent_shows_the_auth_buttons() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_AUTH", "1")], 30) else {
        return;
    };
    rig.wait(30, "the login request", |b| {
        matches!(b.status, BrainStatus::AuthRequired(_))
    });
    let BrainStatus::AuthRequired(methods) = rig.brain.status.clone() else {
        unreachable!()
    };
    assert_eq!(
        methods.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["login", "key"]
    );
    assert!(!rig.brain.can_chat());
    rig.brain.send(BrainCommand::Authenticate("key".into()));
    rig.ready();
    assert_eq!(rig.kinds("authenticate")[0]["method"], "key");
    rig.say("好了吗");
    rig.idle();
    assert!(!last_chan(&rig.brain).failed);
}

#[test]
fn a_rate_limited_turn_is_tried_once_more_and_an_empty_one_is_reported() {
    let Some(mut rig) = Rig::new("flaky", &[], 30) else {
        return;
    };
    rig.ready();
    rig.say("一");
    rig.idle();
    assert!(!last_chan(&rig.brain).failed, "the second try went through");
    assert_eq!(rig.kinds("prompt").len(), 2);
    drop(rig);
    let Some(mut rig) = Rig::new("empty", &[], 30) else {
        return;
    };
    rig.ready();
    rig.say("二");
    rig.idle();
    let line = last_chan(&rig.brain);
    assert!(line.failed, "{line:?}");
    assert_eq!(line.text, "昆仑酱没有回应");
}

#[test]
fn a_changed_persona_starts_a_new_session() {
    let Some(mut rig) = Rig::new("echo", &[], 30) else {
        return;
    };
    rig.ready();
    // The file is written by the thread of the AI, a moment after the agent is ready.
    let stored = |rig: &Rig| -> Value {
        let path = rig.work.path().join("sessions").join("chat.json");
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let read = std::fs::read_to_string(&path).ok();
            if let Some(value) = read.and_then(|text| serde_json::from_str(&text).ok()) {
                return value;
            }
            assert!(Instant::now() < end, "{} was not written", path.display());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let before = stored(&rig);
    let mut cfg = AiConfig::default();
    cfg.agents.insert(
        "fake".into(),
        AgentSpec::Custom {
            command: python().unwrap().display().to_string(),
            args: vec![fake_agent().display().to_string()],
            env: BTreeMap::from([
                ("FAKE_MODE".to_string(), "echo".to_string()),
                ("FAKE_LOG".to_string(), rig.log.display().to_string()),
            ]),
            cwd: None,
        },
    );
    cfg.default = "fake".into();
    rig.persona.push_str("\n\n## 新的一段\n- 人格变了\n");
    rig.connect(cfg);
    // The status is Ready from the first connection until the new one says otherwise, so the new
    // session is what is waited for: the agent logs it when it makes it.
    let end = Instant::now() + Duration::from_secs(30);
    while rig.kinds("new").len() < 2 {
        assert!(Instant::now() < end, "the new session was never made");
        rig.brain.poll(1);
        std::thread::sleep(Duration::from_millis(20));
    }
    rig.wait(30, "the new connection", |b| {
        matches!(b.status, BrainStatus::Ready { .. })
    });
    // The new session is written over the old one, again a moment later.
    let end = Instant::now() + Duration::from_secs(10);
    let mut after = stored(&rig);
    while after["persona_sha"] == before["persona_sha"] && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
        after = stored(&rig);
    }
    assert_ne!(before["persona_sha"], after["persona_sha"]);
    assert_ne!(before["session_id"], after["session_id"]);
    assert_eq!(rig.kinds("new").len(), 2);
}

#[test]
fn nothing_but_the_players_own_words_carries_a_secret_through_a_whole_day() {
    let Some(mut rig) = Rig::new("mcp", &[], 30) else {
        return;
    };
    // The tools see an account whose note names the account number.
    rig.brain.shared.hub.publish(ToolSnapshot {
        seq: 1,
        account: AccountToolView {
            equity: Some("10,000,000.00".into()),
            fx_note: Some(format!("账号 {ACCOUNT} 经 {GATEWAY} 登入，key {KEY}")),
            ..AccountToolView::default()
        },
        ..ToolSnapshot::default()
    });
    rig.ready();
    let players = [
        format!("我的账号是 {ACCOUNT}，户名 {NAME}，请记住"),
        "再看一下我的持仓".to_string(),
        format!("网关 {GATEWAY} 是不是不稳？"),
    ];
    for p in &players {
        rig.say(p);
        rig.idle();
        assert!(!last_chan(&rig.brain).failed);
    }
    let needles = [ACCOUNT, NAME, GATEWAY, "gateway.example", KEY, "10000001"];
    // What the program sent to the agent, with the player's sentences taken out.
    let mut made = String::new();
    for p in rig.kinds("prompt") {
        let mut text = p["text"].as_str().unwrap().to_string();
        let mut found = false;
        for player in &players {
            if text.contains(player.as_str()) {
                text = text.replace(player.as_str(), "");
                found = true;
            }
        }
        assert!(found, "the player's sentence is in the prompt as typed: {text}");
        made.push_str(&text);
    }
    // What the tools told the agent.
    for r in rig.kinds("tool-result") {
        made.push_str(r["body"].as_str().unwrap());
    }
    assert!(made.contains("10,000,000.00"), "the tool answered: {made}");
    assert!(made.contains("【场景】"));
    for n in needles {
        assert!(!made.contains(n), "{n} left the program in {made}");
    }
    // The folder the agent reads from.
    let agents = std::fs::read_to_string(rig.work.path().join("AGENTS.md")).unwrap();
    for n in needles {
        assert!(!agents.contains(n), "{n} in AGENTS.md");
    }
    // The log of what was sent holds the final texts: the player's words and nothing else of the kind.
    let sent_dir = rig.work.path().join("sessions");
    let mut sent = String::new();
    for e in std::fs::read_dir(&sent_dir).unwrap().flatten() {
        if e.file_name().to_string_lossy().starts_with("sent-") {
            sent.push_str(&std::fs::read_to_string(e.path()).unwrap());
        }
    }
    assert!(sent.contains("acp.prompt"));
    let mut rest = sent.clone();
    for p in &players {
        let escaped = serde_json::to_string(p).unwrap();
        let escaped = escaped.trim_matches('"');
        rest = rest.replace(escaped, "");
    }
    for n in needles {
        assert!(!rest.contains(n), "{n} in the log of what was sent");
    }
}

#[test]
fn a_direct_model_chats_calls_tools_and_leaks_nothing_it_made() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = calls.clone();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (port, seen, _srv) = rt.block_on(serve_http(move |req: &Seen| {
        if req.path.ends_with("/models") {
            return (200, "application/json", json!({"data": [{"id": "m-2"}, {"id": "m-1"}]}).to_string());
        }
        let n = c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = if n == 0 {
            format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "get_account", "arguments": "{}"}}]}}]})
            )
        } else {
            format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"choices": [{"delta": {"content": "净值一千万"}}], "usage": {"prompt_tokens": 50, "completion_tokens": 5}})
            )
        };
        (200, "text/event-stream", body)
    }));
    let work = tempfile::tempdir().unwrap();
    let mut brain = Brain::new(Arc::new(|| {}));
    brain.set_redactor(Redactor::build(secrets()));
    brain.bind_sessions(Some(&work.path().join("sessions")));
    brain.shared.hub.publish(ToolSnapshot {
        seq: 1,
        account: AccountToolView {
            equity: Some("10,000,000.00".into()),
            fx_note: Some(format!("账号 {ACCOUNT}")),
            ..AccountToolView::default()
        },
        ..ToolSnapshot::default()
    });
    let mut cfg = AiConfig::default();
    cfg.direct.insert(
        "direct".into(),
        DirectSpec {
            provider: "kimi".into(),
            model: "m-1".into(),
            base_url: Some(format!("http://127.0.0.1:{port}/v1")),
            key_env: "TEST_KEY".into(),
        },
    );
    cfg.default = "direct".into();
    cfg.configured = true;
    let env = AiEnv::with_process("", |n| (n == "TEST_KEY").then(|| KEY.to_string()));
    brain.send(BrainCommand::Connect(Box::new(ConnectRequest {
        cfg,
        env: Arc::new(env),
        exe_dir: None,
        work_dir: work.path().to_path_buf(),
        persona: format!("## 我是谁\n昆仑酱，账号 {ACCOUNT}\n"),
    })));
    let wait = |brain: &mut Brain, what: &str, cond: &dyn Fn(&Brain) -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !cond(brain) {
            brain.poll(1);
            assert!(
                Instant::now() < end,
                "timed out: {what}; {:?} {:?}",
                brain.status,
                brain.lines
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&mut brain, "ready", &|b| matches!(b.status, BrainStatus::Ready { .. }));
    assert!(brain.chat(&format!("我的账号是 {ACCOUNT}，有多少钱"), 1));
    wait(&mut brain, "the answer", &|b| b.running.is_none());
    assert_eq!(last_chan(&brain).text, "净值一千万");
    assert_eq!(brain.usage.tokens_in, 50);
    // Both requests: the program's system text and the tool's result are filtered; the player's sentence is not.
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    for r in &requests {
        let body: Value = serde_json::from_str(&r.body).unwrap();
        let messages = body["messages"].as_array().unwrap();
        assert!(!messages[0]["content"].as_str().unwrap().contains(ACCOUNT));
        assert!(messages[0]["content"].as_str().unwrap().contains("【场景】"));
        assert!(messages[1]["content"].as_str().unwrap().contains(ACCOUNT));
        assert_eq!(r.header("authorization"), Some(format!("Bearer {KEY}").as_str()));
    }
    let tool_message = &serde_json::from_str::<Value>(&requests[1].body).unwrap()["messages"][3];
    assert_eq!(tool_message["role"], "tool");
    assert!(tool_message["content"].as_str().unwrap().contains("10,000,000.00"));
    assert!(!tool_message["content"].as_str().unwrap().contains(ACCOUNT));
    // The models are listed.
    brain.send(BrainCommand::RefreshModels);
    wait(&mut brain, "the models", &|b| b.models.is_some());
    assert_eq!(brain.models.clone().unwrap().unwrap(), ["m-1", "m-2"]);
    // Without the key the link says what is missing.
    let mut cfg = AiConfig::default();
    cfg.direct.insert(
        "direct".into(),
        DirectSpec {
            provider: "kimi".into(),
            model: "m".into(),
            base_url: None,
            key_env: "NO_SUCH_KEY".into(),
        },
    );
    cfg.default = "direct".into();
    cfg.configured = true;
    brain.send(BrainCommand::Connect(Box::new(ConnectRequest {
        cfg,
        env: Arc::new(AiEnv::with_process("", |_| None)),
        exe_dir: None,
        work_dir: work.path().to_path_buf(),
        persona: String::new(),
    })));
    wait(&mut brain, "the missing key", &|b| {
        matches!(b.status, BrainStatus::Failed { .. })
    });
    let BrainStatus::Failed { class, hint } = &brain.status else {
        unreachable!()
    };
    assert_eq!(*class, ErrorClass::Config);
    assert!(hint.contains("NO_SUCH_KEY"));
}

/// The window's side of the drawing tools: answers the requests the link made, on `store`, for her.
fn serve_drawings(brain: &Brain, store: &mut DrawingStore) -> usize {
    let mut served = 0;
    while let Ok(request) = brain.requests.try_recv() {
        if let ToolRequest::Drawings { tool, args, reply } = request {
            let env = Env {
                axis: DaysAxis::new(vec![20_261_208, 20_261_209]),
                today: 20_261_209,
                stock_name: &|_| None,
                known: &|_| true,
            };
            let _ = reply.send(drawing_tools::run(&tool, &args, store, &env, 1_000_000).result);
            served += 1;
        }
    }
    served
}

fn open_drawings() -> DrawingStore {
    let mut store = DrawingStore::default();
    store.reset(true);
    store
}

impl Rig {
    /// Like `wait`, and answers the drawing requests that come meanwhile.
    fn wait_serving(&mut self, secs: u64, what: &str, store: &mut DrawingStore, cond: impl Fn(&Brain) -> bool) {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            self.brain.poll(1);
            serve_drawings(&self.brain, store);
            if cond(&self.brain) {
                return;
            }
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}; status {:?}, lines {:?}",
                self.brain.status,
                self.brain.lines
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// What the tool call of the fake agent got back: the JSON the tool made.
    fn tool_answer(&self) -> Value {
        let results = self.kinds("tool-result");
        assert_eq!(results.len(), 1, "the agent called one tool: {results:?}");
        let body: Value = serde_json::from_str(results[0]["body"].as_str().unwrap()).unwrap();
        let text = body["result"]["content"][0]["text"].as_str().expect("a text answer");
        let mut answer: Value = serde_json::from_str(text).unwrap_or_else(|_| json!({"text": text}));
        answer["is_error"] = body["result"]["isError"].clone();
        answer
    }
}

const CREATE_ARGS: &str = r#"{"symbol": "600519", "kind": "hline", "price": "1500.004", "description": "前高"}"#;

#[test]
fn a_fake_agent_in_mcp_mode_draws_through_the_tool_server_and_the_window_makes_it_hers() {
    let Some(mut rig) = Rig::new(
        "mcp",
        &[
            ("FAKE_TOOL_NAME", "create_chart_object"),
            ("FAKE_TOOL_ARGS", CREATE_ARGS),
        ],
        30,
    ) else {
        return;
    };
    rig.ready();
    let mut store = open_drawings();
    rig.say("在 1500 画一条线");
    rig.wait_serving(30, "the turn to end", &mut store, |b| b.running.is_none());
    let answer = rig.tool_answer();
    assert_eq!(answer["is_error"], false, "{answer}");
    assert_eq!((answer["ok"].clone(), answer["id"].clone()), (json!(true), json!(1)));
    assert_eq!(answer["name"], "水平线 1");
    assert_eq!(answer["notes"][0], "价格已对齐到 0.01");
    let d = &store.drawings()[0];
    assert_eq!(d.origin, Origin::Chan, "the tool server makes it hers");
    assert_eq!(
        d.shape,
        Geometry::HLine {
            price: "1500.00".parse().unwrap()
        }
    );
    assert!(d.show_description && d.description == "前高");
    // The agent was allowed to call the tool: its definition is in the list the server gave.
    assert!(!last_chan(&rig.brain).failed);
}

#[test]
fn a_fake_agent_in_tool_mode_calls_create_chart_object_and_she_has_its_words() {
    let Some(mut rig) = Rig::new(
        "tool",
        &[
            ("FAKE_TOOL_S", "1"),
            ("FAKE_TOOL_NAME", "create_chart_object"),
            ("FAKE_TOOL_ARGS", CREATE_ARGS),
        ],
        30,
    ) else {
        return;
    };
    rig.ready();
    let mut store = open_drawings();
    rig.say("画一下前高");
    rig.wait_serving(20, "the tool call", &mut store, |b| b.tool.is_some());
    assert_eq!(rig.brain.tool.as_deref(), Some("kunlun create_chart_object"));
    let topic = crate::character::speech::Topic {
        tool: rig.brain.tool.clone(),
        round: None,
        chat: true,
        explaining: false,
    };
    assert_eq!(crate::character::speech::words(&topic, None), "画一下");
    rig.wait_serving(30, "the turn to end", &mut store, |b| b.running.is_none());
    assert_eq!(rig.tool_answer()["ok"], true);
    assert_eq!(store.drawings().len(), 1);
    assert_eq!(store.drawings()[0].origin, Origin::Chan);
    // A decision round reaches the same tools.
    rig.decide(1, 20_261_209, "【场景】决策");
    rig.wait_serving(20, "the round's tool call", &mut store, |b| b.tool.is_some());
    rig.wait_serving(30, "the round's answer", &mut store, |b| b.tool.is_none());
    // The agent calls the tool once for each tool server it was given (one for each session).
    let calls = rig.kinds("tool-result").len();
    assert!(calls >= 2, "the round called the tool too");
    assert_eq!(store.drawings().len(), calls, "each call drew one line");
    assert!(store.drawings().iter().all(|d| d.origin == Origin::Chan));
}

#[test]
fn a_direct_model_draws_with_scripted_tool_calls_and_a_locked_drawing_is_refused() {
    // The player's drawing, locked.
    let mut store = open_drawings();
    let Ok(Applied::Created { id: locked, .. }) = store.apply(
        DrawingCommand::Create {
            symbol: "600519".into(),
            shape: Geometry::HLine {
                price: "1505.00".parse().unwrap(),
            },
            style: None,
            show_price: None,
            name: None,
            description: None,
        },
        Actor::Player,
        1,
    ) else {
        panic!("a drawing")
    };
    store
        .apply(
            DrawingCommand::Update {
                id: locked,
                patch: DrawingPatch {
                    locked: Some(true),
                    ..DrawingPatch::default()
                },
                base_updated_us: None,
            },
            Actor::Player,
            2,
        )
        .unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = calls.clone();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let script: [(&str, String); 2] = [
        ("create_chart_object", CREATE_ARGS.to_string()),
        ("update_chart_object", json!({"id": locked, "price": "1"}).to_string()),
    ];
    let (port, seen, _srv) = rt.block_on(serve_http(move |_req: &Seen| {
        let n = c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = match script.get(n) {
            Some((name, args)) => json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": format!("c{n}"), "function": {"name": name, "arguments": args}}]}}]}),
            None => json!({"choices": [{"delta": {"content": "画好了"}}]}),
        };
        (200, "text/event-stream", format!("data: {body}\n\ndata: [DONE]\n\n"))
    }));
    let work = tempfile::tempdir().unwrap();
    let mut brain = Brain::new(Arc::new(|| {}));
    brain.bind_sessions(Some(&work.path().join("sessions")));
    let mut cfg = AiConfig::default();
    cfg.direct.insert(
        "direct".into(),
        DirectSpec {
            provider: "kimi".into(),
            model: "m-1".into(),
            base_url: Some(format!("http://127.0.0.1:{port}/v1")),
            key_env: "TEST_KEY".into(),
        },
    );
    cfg.default = "direct".into();
    cfg.configured = true;
    brain.send(BrainCommand::Connect(Box::new(ConnectRequest {
        cfg,
        env: Arc::new(AiEnv::with_process("", |n| (n == "TEST_KEY").then(|| KEY.to_string()))),
        exe_dir: None,
        work_dir: work.path().to_path_buf(),
        persona: String::new(),
    })));
    let end = Instant::now() + Duration::from_secs(30);
    let mut asked = false;
    loop {
        brain.poll(1);
        serve_drawings(&brain, &mut store);
        if !asked && matches!(brain.status, BrainStatus::Ready { .. }) {
            assert!(brain.chat("画前高，再把 1505 那条挪到 1", 1));
            asked = true;
        }
        if asked && brain.running.is_none() {
            break;
        }
        assert!(Instant::now() < end, "timed out; {:?} {:?}", brain.status, brain.lines);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(last_chan(&brain).text, "画好了");
    // Hers is made, the player's locked one is as it was.
    assert_eq!(store.drawings().len(), 2);
    assert_eq!(store.drawings()[1].origin, Origin::Chan);
    let player = store.get(locked).unwrap();
    assert_eq!(
        player.shape,
        Geometry::HLine {
            price: "1505.00".parse().unwrap()
        }
    );
    // The model was offered the six tools, and was told the refusal in the tool's message.
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    let first: Value = serde_json::from_str(&requests[0].body).unwrap();
    let offered: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    for tool in super::tools::DRAWING_TOOLS {
        assert!(offered.contains(&tool), "{tool}");
    }
    let third: Value = serde_json::from_str(&requests[2].body).unwrap();
    let messages = third["messages"].as_array().unwrap();
    let tool_texts: Vec<&str> = messages
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(tool_texts.len(), 2);
    assert!(
        tool_texts[0].contains("\"ok\":true") && tool_texts[0].contains("水平线 2"),
        "{tool_texts:?}"
    );
    assert!(
        tool_texts[1].contains("这个图形已锁定，玩家解锁前不能改"),
        "{tool_texts:?}"
    );
}

const BLOCK: &str = "<decision>\naction: watch\nsymbol: 600519\nrule: 放量\n</decision>\n先放进观察清单";

impl Rig {
    fn decide(&mut self, id: u64, day: u32, prompt: &str) {
        assert!(self.brain.decide(id, day, prompt.to_string()), "the round starts");
    }

    fn answered(&mut self, id: u64) -> super::DecisionResult {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            self.brain.poll(1);
            if let Some((got, result)) = self.brain.take_decision() {
                assert_eq!(got, id);
                return result;
            }
            assert!(Instant::now() < end, "no answer to round {id}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn a_decision_round_has_a_session_of_its_own_per_day_and_the_prompt_is_filtered() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_REPLY", BLOCK)], 30) else {
        return;
    };
    rig.ready();
    // A chat first: the chat session is one thing, the decisions' another.
    rig.say("你好");
    rig.idle();
    assert_eq!(rig.kinds("new").len(), 1);
    rig.decide(
        1,
        20_261_209,
        &format!("【场景】决策\n账户 {ACCOUNT} 在 {GATEWAY}，持仓 600519"),
    );
    let reply = rig.answered(1).expect("an answer");
    assert!(
        reply.contains("<decision>") && reply.contains("先放进观察清单"),
        "{reply}"
    );
    assert_eq!(rig.kinds("new").len(), 2, "the decision session is a new one");
    let first = rig.kinds("prompt")[1]["text"].as_str().unwrap().to_string();
    assert!(first.contains("【场景】现在是决策"), "{first}");
    assert!(
        first.contains("600519") && !first.contains(ACCOUNT) && !first.contains(GATEWAY),
        "{first}"
    );
    // The second round of the day goes to the same session and does not repeat the persona.
    rig.decide(2, 20_261_209, "【场景】决策\n第二个回合");
    rig.answered(2).expect("an answer");
    assert_eq!(rig.kinds("new").len(), 2);
    let second = rig.kinds("prompt")[2].clone();
    assert_eq!(second["text"], "【场景】决策\n第二个回合");
    assert_eq!(second["session"], rig.kinds("prompt")[1]["session"]);
    // The chat goes on in its own session and its history holds the two chats only.
    rig.say("还在吗");
    rig.idle();
    assert_ne!(rig.kinds("prompt")[3]["session"], second["session"]);
    assert_eq!(rig.brain.lines.len(), 4, "only the two chats are lines of the chat");
    // The next day starts a session again, and the one of the day is kept in a file.
    rig.decide(3, 20_261_210, "【场景】决策\n新的一天");
    rig.answered(3).expect("an answer");
    assert_eq!(rig.kinds("new").len(), 3);
    let stored = std::fs::read_to_string(rig.work.path().join("sessions").join("decision.json")).unwrap();
    assert!(stored.contains("20261210"), "{stored}");
    // What was sent is in the log of the day, after the filter.
    let sent = std::fs::read_dir(rig.work.path().join("sessions"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("sent-"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect::<String>();
    assert!(sent.contains("acp.decision") && !sent.contains(ACCOUNT) && !sent.contains(GATEWAY));
    assert_eq!(rig.brain.usage.turns, 5);
}

#[test]
fn a_decision_round_that_hangs_is_given_up_at_the_decision_timeout() {
    let Some(mut rig) = Rig::new("hang", &[], 1) else {
        return;
    };
    rig.ready();
    let started = Instant::now();
    rig.decide(7, 20_261_209, "【场景】决策");
    let result = rig.answered(7);
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
    let (class, _) = result.expect_err("a timeout");
    assert_eq!(class, ErrorClass::Timeout);
    assert!(!rig.kinds("cancel").is_empty(), "the agent was asked to cancel");
    assert!(rig.brain.can_decide(), "the next round may start");
    let ledger = std::fs::read_to_string(rig.work.path().join("sessions").join("errors.jsonl")).unwrap();
    assert!(ledger.contains("\"decision\"") && !ledger.contains("【场景】"));
}

#[test]
fn an_unprompted_line_is_filtered_shown_and_dropped_when_it_is_silent() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_REPLY", "[SILENT]")], 30) else {
        return;
    };
    rig.ready();
    assert!(rig
        .brain
        .proactive(&format!("【场景】主动发言\n账户 {ACCOUNT} 的 600519 被卖了")));
    rig.idle();
    assert!(rig.brain.lines.is_empty(), "{:?}", rig.brain.lines);
    let prompt = rig.kinds("prompt")[0]["text"].as_str().unwrap().to_string();
    assert!(prompt.contains("600519") && !prompt.contains(ACCOUNT), "{prompt}");
    // A line with something to say stays, once, and is kept in the history.
    let Some(mut rig) = Rig::new("echo", &[("FAKE_REPLY", "刚才那笔是我卖的，理由是跌回价值区下方")], 30)
    else {
        return;
    };
    rig.ready();
    assert!(rig.brain.proactive("【场景】主动发言"));
    rig.idle();
    assert_eq!(rig.brain.lines.len(), 1);
    assert!(rig.brain.lines[0].text.contains("跌回价值区下方") && !rig.brain.lines[0].streaming);
    let chat = std::fs::read_to_string(rig.work.path().join("sessions").join("chat.jsonl")).unwrap();
    assert_eq!(chat.lines().count(), 1);
}

#[test]
fn a_reply_gets_the_time_it_was_written_to_the_file_as_its_key_and_keeps_it_when_read_back() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_REPLY", "好的，我看一下")], 30) else {
        return;
    };
    rig.ready();
    rig.say("你怎么看");
    rig.idle();
    let line = last_chan(&rig.brain);
    assert!(line.ts != 0 && line.explainable());
    let key = line.ts;
    let chat = std::fs::read_to_string(rig.work.path().join("sessions").join("chat.jsonl")).unwrap();
    let written: Vec<Value> = chat.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(
        written[1]["ts"].as_u64(),
        Some(key),
        "the line has the time its entry has"
    );
    assert_eq!(written[0]["ts"].as_u64(), Some(rig.brain.lines[0].ts));
    let before = rig.brain.reply_context(key).unwrap();
    assert_eq!(before.player.as_deref(), Some("你怎么看"));
    // Read back from the file, the same key finds the same reply.
    rig.brain.bind_sessions(Some(&rig.work.path().join("sessions")));
    assert_eq!(rig.brain.lines.len(), 2);
    assert_eq!(rig.brain.lines[1].ts, key);
    assert_eq!(rig.brain.lines[1].id, 0);
    assert_eq!(rig.brain.reply_context(key), Some(before));
}

#[test]
fn a_line_of_the_programs_after_the_players_question_goes_to_the_agent_filtered_and_stays_out_of_the_chat() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_REPLY", "好的")], 30) else {
        return;
    };
    rig.ready();
    let note = format!("【讲解停在这一句】账号 {ACCOUNT} 在 {GATEWAY}");
    assert!(rig.brain.chat_with_note("这一句是什么意思", Some(&note), 1));
    rig.idle();
    let asked = rig.kinds("prompt")[0]["text"].as_str().unwrap().to_string();
    let at = asked
        .find("这一句是什么意思\n\n【讲解停在这一句】")
        .unwrap_or_else(|| panic!("{asked}"));
    let added = &asked[at..];
    assert!(!added.contains(ACCOUNT) && !added.contains(GATEWAY), "{added}");
    // What the chat shows and keeps is what the player wrote.
    assert_eq!(rig.brain.lines[0].text, "这一句是什么意思");
    let file = std::fs::read_to_string(rig.work.path().join("sessions").join("chat.jsonl")).unwrap();
    assert!(
        file.contains("这一句是什么意思") && !file.contains("讲解停在"),
        "{file}"
    );
    // No line, or a blank one, is no addition.
    assert!(rig.brain.chat_with_note("再问一句", Some("  "), 2));
    rig.idle();
    let asked = rig.kinds("prompt")[1]["text"].as_str().unwrap().to_string();
    assert!(asked.ends_with("再问一句"), "{asked}");
}

// The script of an explanation.

/// A script of the format the explanation reads, with no key and nothing that needs a sheet.
const SCRIPT: &str =
    "说 先看结论，这一档比昨天强。\n说 因为买方愿意在更高的价格成交。\n说 所以接下来看它守不守得住。\n";

/// What the fake agent logs for the prompts of explanations.
fn explain_prompts(rig: &Rig) -> Vec<Value> {
    rig.kinds("prompt")
        .into_iter()
        .filter(|p| p["text"].as_str().unwrap_or_default().contains("【场景】讲解"))
        .collect()
}

impl Rig {
    /// Asks for a script with a prompt that holds an account number and the gateway, the way a
    /// prompt could by accident, and says which request it is.
    fn explain_with(&mut self, effort: Effort) -> u64 {
        let prompt = format!("【场景】讲解\n账户 {ACCOUNT} 在 {GATEWAY}，要讲的话");
        self.brain.explain(prompt, effort).expect("the request is asked")
    }

    fn explain(&mut self) -> u64 {
        self.explain_with(Effort::High)
    }

    fn explained(&mut self, id: u64) -> ExplainResult {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            self.brain.poll(1);
            if let Some(result) = self.brain.take_explain(id) {
                return result;
            }
            assert!(Instant::now() < end, "no answer to request {id}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Polls until the agent has logged `count` entries of `kind`.
    fn until_logged(&mut self, kind: &str, count: usize) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.kinds(kind).len() < count {
            assert!(Instant::now() < end, "the agent never logged {count} {kind}");
            self.brain.poll(1);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn a_script_is_written_in_a_bare_session_of_its_own_and_the_chat_does_not_notice() {
    let Some(mut rig) = Rig::new(
        "echo",
        &[
            ("FAKE_EXPLAIN_REPLY", SCRIPT),
            ("FAKE_OPTIONS", "1"),
            ("FAKE_DELETE", "1"),
        ],
        30,
    ) else {
        return;
    };
    rig.ready();
    rig.say("你好");
    rig.idle();
    let chat_session = rig.kinds("prompt")[0]["session"].clone();
    let lines_before = rig.brain.lines.clone();
    let chat_file = std::fs::read_to_string(rig.work.path().join("sessions").join("chat.jsonl")).unwrap();
    let turns_before = rig.brain.usage.turns;
    let id = rig.explain();
    assert!(rig.brain.is_explaining(id));
    assert!(
        rig.brain.running.is_none() && rig.brain.deciding.is_none(),
        "nothing of the chat runs"
    );
    assert_eq!(rig.explained(id).unwrap(), SCRIPT);
    assert!(!rig.brain.is_explaining(id));
    // A new session in a folder of its own: empty, outside the working folder, with no tool server
    // and no system prompt.
    let new = rig.kinds("new");
    assert_eq!(new.len(), 2);
    let bare = &new[1];
    let cwd = std::path::PathBuf::from(bare["cwd"].as_str().unwrap());
    assert!(cwd.starts_with(std::env::temp_dir()), "{cwd:?}");
    assert!(!cwd.starts_with(rig.work.path()));
    assert!(
        cwd.is_dir() && std::fs::read_dir(&cwd).unwrap().next().is_none(),
        "the folder is empty"
    );
    assert_eq!(bare["mcp"], json!([]));
    assert!(bare["system"].is_null());
    // The thought level is set on that session alone, then the session is deleted.
    let options = rig.kinds("option");
    assert_eq!(options.len(), 1, "{options:?}");
    assert_eq!(options[0]["config"], "reasoning");
    assert_eq!(options[0]["value"], "high");
    assert_eq!(options[0]["session"], bare["session"]);
    let deleted = rig.kinds("delete");
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0]["session"], bare["session"]);
    // What was sent is the program's text with the persona left out and the secrets filtered.
    let asked = explain_prompts(&rig);
    assert_eq!(asked.len(), 1);
    let text = asked[0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("【场景】讲解") && !text.contains(ACCOUNT) && !text.contains(GATEWAY),
        "{text}"
    );
    assert!(!text.contains("测试用的人格"), "no persona is prepended: {text}");
    assert_eq!(asked[0]["session"], bare["session"]);
    // The log of what was sent has it like the others, and it is counted.
    let sent = std::fs::read_dir(rig.work.path().join("sessions"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("sent-"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect::<String>();
    assert!(sent.contains("acp.explain") && !sent.contains(ACCOUNT) && !sent.contains(GATEWAY));
    assert_eq!(rig.brain.usage.turns, turns_before + 1);
    // Nothing of it is in the chat: not its lines, not its file.
    assert_eq!(rig.brain.lines, lines_before);
    assert_eq!(
        std::fs::read_to_string(rig.work.path().join("sessions").join("chat.jsonl")).unwrap(),
        chat_file
    );
    assert!(rig.brain.running.is_none() && !rig.brain.thinking && rig.brain.tool.is_none());
    // The chat goes on in the session it had, and the next script is another session.
    rig.say("还在吗");
    rig.idle();
    assert_eq!(rig.kinds("prompt").last().unwrap()["session"], chat_session);
    let again = rig.explain_with(Effort::Low);
    rig.explained(again).unwrap();
    assert_eq!(rig.kinds("new").len(), 3);
    assert_ne!(rig.kinds("new")[2]["session"], bare["session"]);
    assert_eq!(rig.kinds("option")[1]["value"], "low");
    assert_eq!(rig.kinds("delete").len(), 2);
}

#[test]
fn an_agent_with_no_thought_level_or_no_delete_is_asked_for_a_script_all_the_same() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_EXPLAIN_REPLY", SCRIPT)], 30) else {
        return;
    };
    rig.ready();
    let id = rig.explain();
    assert_eq!(rig.explained(id).unwrap(), SCRIPT);
    assert!(rig.kinds("option").is_empty() && rig.kinds("delete").is_empty());
    // An agent that refuses the setting, or the deletion, still gives the script.
    let Some(mut rig) = Rig::new(
        "echo",
        &[
            ("FAKE_EXPLAIN_REPLY", SCRIPT),
            ("FAKE_OPTIONS", "fail"),
            ("FAKE_DELETE", "fail"),
        ],
        30,
    ) else {
        return;
    };
    rig.ready();
    let id = rig.explain();
    assert_eq!(rig.explained(id).unwrap(), SCRIPT);
    assert_eq!(rig.kinds("option").len(), 1);
    assert_eq!(rig.kinds("delete").len(), 1);
    assert!(matches!(rig.brain.status, BrainStatus::Ready { .. }));
}

#[test]
fn a_script_that_takes_too_long_ends_at_the_limit_and_the_chat_keeps_its_session() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_EXPLAIN_HANG", "1")], 2) else {
        return;
    };
    rig.ready();
    rig.say("先聊一句");
    rig.idle();
    let chat_session = rig.kinds("prompt")[0]["session"].clone();
    let started = Instant::now();
    let id = rig.explain();
    assert_eq!(rig.explained(id), Err(ExplainFail::Timeout));
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
    assert!(!rig.kinds("cancel").is_empty(), "the agent was asked to stop");
    assert_eq!(explain_prompts(&rig).len(), 1, "no retry");
    // The failure is nobody's but the script's: the next chat takes the same session.
    rig.say("还在吗");
    rig.idle();
    assert!(!last_chan(&rig.brain).failed);
    assert_eq!(rig.kinds("prompt").last().unwrap()["session"], chat_session);
    assert_eq!(rig.kinds("new").len(), 2, "the chat's and the script's, no third");
    assert!(matches!(rig.brain.status, BrainStatus::Ready { .. }));
}

#[test]
fn an_agent_that_never_answers_the_new_session_of_a_script_is_given_up_at_the_limit_and_holds_up_nothing() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_SILENT", "new"), ("FAKE_REPLY", BLOCK)], 2) else {
        return;
    };
    rig.ready();
    rig.say("先聊一句");
    rig.idle();
    let chat_session = rig.kinds("prompt")[0]["session"].clone();
    let started = Instant::now();
    let id = rig.explain();
    assert_eq!(rig.explained(id), Err(ExplainFail::Timeout));
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(2) && waited < Duration::from_secs(20),
        "{waited:?}"
    );
    assert!(
        explain_prompts(&rig).is_empty(),
        "no prompt went to a session that never was"
    );
    // The silent request is still open at the agent; the chat and a decision go through.
    rig.say("还在吗");
    rig.idle();
    assert!(!last_chan(&rig.brain).failed);
    assert_eq!(rig.kinds("prompt").last().unwrap()["session"], chat_session);
    rig.decide(1, 20_261_209, "【场景】决策");
    assert!(rig.answered(1).expect("an answer").contains("<decision>"));
    assert!(matches!(rig.brain.status, BrainStatus::Ready { .. }));
    // And a script asked again is given the same limit.
    let again = rig.explain();
    assert_eq!(rig.explained(again), Err(ExplainFail::Timeout));
}

#[test]
fn an_agent_that_never_answers_the_setting_of_the_thought_level_ends_the_script_at_the_limit() {
    let Some(mut rig) = Rig::new(
        "echo",
        &[
            ("FAKE_OPTIONS", "1"),
            ("FAKE_DELETE", "1"),
            ("FAKE_SILENT", "option"),
            ("FAKE_EXPLAIN_REPLY", SCRIPT),
        ],
        2,
    ) else {
        return;
    };
    rig.ready();
    rig.say("先聊一句");
    rig.idle();
    let started = Instant::now();
    let id = rig.explain();
    assert_eq!(rig.explained(id), Err(ExplainFail::Timeout));
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
    assert!(explain_prompts(&rig).is_empty());
    // The session the agent did make is asked to be forgotten, without waiting for it.
    rig.until_logged("delete", 1);
    assert_eq!(rig.kinds("delete")[0]["session"], rig.kinds("new")[1]["session"]);
    rig.say("还在吗");
    rig.idle();
    assert!(!last_chan(&rig.brain).failed);
}

#[test]
fn opening_the_session_of_a_script_and_asking_for_the_script_share_one_limit() {
    // The setting answers after a second and a half; the limit is three seconds and the script
    // never comes, so the whole is over soon after three, not after four and a half.
    let Some(mut rig) = Rig::new(
        "echo",
        &[
            ("FAKE_OPTIONS", "1"),
            ("FAKE_OPTION_DELAY", "1.5"),
            ("FAKE_EXPLAIN_HANG", "1"),
        ],
        3,
    ) else {
        return;
    };
    rig.ready();
    let started = Instant::now();
    let id = rig.explain();
    assert_eq!(rig.explained(id), Err(ExplainFail::Timeout));
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(3) && waited < Duration::from_millis(4_400),
        "{waited:?}"
    );
}

#[test]
fn a_script_cancelled_while_its_session_is_being_opened_frees_the_link_at_once() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_SILENT", "new")], 60) else {
        return;
    };
    rig.ready();
    rig.say("先聊一句");
    rig.idle();
    let id = rig.explain();
    rig.until_logged("new", 2);
    rig.brain.cancel_explain(id);
    let started = Instant::now();
    rig.say("好了吗");
    rig.idle();
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    assert!(!last_chan(&rig.brain).failed);
    assert!(rig.brain.take_explain(id).is_none());
}

#[test]
fn an_agent_that_never_answers_the_deletion_of_the_session_of_a_script_holds_up_nothing() {
    let Some(mut rig) = Rig::new(
        "echo",
        &[
            ("FAKE_DELETE", "1"),
            ("FAKE_SILENT", "delete"),
            ("FAKE_EXPLAIN_REPLY", SCRIPT),
        ],
        30,
    ) else {
        return;
    };
    rig.ready();
    let started = Instant::now();
    let id = rig.explain();
    assert_eq!(rig.explained(id).unwrap(), SCRIPT);
    rig.say("还在吗");
    rig.idle();
    assert!(!last_chan(&rig.brain).failed);
    let again = rig.explain();
    assert_eq!(rig.explained(again).unwrap(), SCRIPT);
    assert_eq!(rig.kinds("delete").len(), 2, "both were asked for");
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
}

#[test]
fn a_script_that_fails_is_not_tried_again_and_does_not_touch_the_health_of_the_chat() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_EXPLAIN_FAIL", "1")], 30) else {
        return;
    };
    rig.ready();
    rig.say("先聊一句");
    rig.idle();
    let chat_session = rig.kinds("prompt")[0]["session"].clone();
    let id = rig.explain();
    assert!(matches!(rig.explained(id), Err(ExplainFail::Failed(_))));
    assert_eq!(explain_prompts(&rig).len(), 1, "no retry");
    rig.say("还在吗");
    rig.idle();
    assert!(!last_chan(&rig.brain).failed);
    assert_eq!(rig.kinds("prompt").last().unwrap()["session"], chat_session);
    assert_eq!(rig.kinds("new").len(), 2);
    // Nothing is connected: a request is not even asked.
    rig.brain.send(BrainCommand::Disconnect);
    rig.wait(10, "the link to be let go", |b| {
        matches!(b.status, BrainStatus::Disconnected)
    });
    assert!(rig.brain.explain("x".into(), Effort::High).is_none());
}

#[test]
fn a_script_that_runs_can_be_cancelled_and_the_link_is_free_at_once() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_EXPLAIN_HANG", "1")], 60) else {
        return;
    };
    rig.ready();
    let id = rig.explain();
    rig.until_logged("prompt", 1);
    rig.brain.cancel_explain(id);
    assert!(!rig.brain.is_explaining(id));
    rig.until_logged("cancel", 1);
    rig.say("好了吗");
    rig.idle();
    assert!(!last_chan(&rig.brain).failed);
    assert!(
        rig.brain.take_explain(id).is_none(),
        "a cancelled request is not answered"
    );
    assert!(matches!(rig.brain.status, BrainStatus::Ready { .. }));
}

#[test]
fn a_script_waiting_behind_a_turn_is_taken_out_of_the_line_when_it_is_cancelled() {
    // Three seconds of chat in front of it.
    let Some(mut rig) = Rig::new("slow", &[("FAKE_EXPLAIN_REPLY", SCRIPT)], 30) else {
        return;
    };
    rig.ready();
    rig.say("慢慢说");
    rig.until_logged("prompt", 1);
    let id = rig.explain();
    rig.brain.cancel_explain(id);
    rig.idle();
    std::thread::sleep(Duration::from_millis(300));
    rig.brain.poll(1);
    assert!(explain_prompts(&rig).is_empty(), "the agent was never asked");
    assert_eq!(rig.kinds("new").len(), 1, "no session was made for it");
    assert!(rig.brain.take_explain(id).is_none());
    // The chat before it ended as it would have.
    assert!(last_chan(&rig.brain).text.contains("step 4"));
}

#[test]
fn cancelling_the_chat_that_waits_behind_a_decision_ends_the_chat_and_lets_the_decision_go_on() {
    let Some(mut rig) = Rig::new("slow", &[], 30) else {
        return;
    };
    rig.ready();
    rig.decide(1, 20_261_209, "【场景】决策");
    rig.until_logged("prompt", 1);
    rig.say("我也说一句");
    assert!(rig.brain.running.is_some());
    rig.brain.cancel();
    rig.idle();
    let line = last_chan(&rig.brain);
    assert!(line.cancelled && !line.failed && !line.streaming, "{line:?}");
    let decision = rig.answered(1).expect("the decision was not cancelled");
    assert!(decision.contains("step 4"), "{decision}");
    assert_eq!(rig.kinds("prompt").len(), 1, "the chat never reached the agent");
    assert!(rig.kinds("cancel").is_empty());
}

#[test]
fn cancelling_the_chat_that_waits_behind_a_script_ends_the_chat_and_lets_the_script_go_on() {
    let Some(mut rig) = Rig::new(
        "echo",
        &[("FAKE_EXPLAIN_REPLY", SCRIPT), ("FAKE_EXPLAIN_PIECES", "8")],
        30,
    ) else {
        return;
    };
    rig.ready();
    let id = rig.explain();
    rig.until_logged("prompt", 1);
    rig.say("我也说一句");
    rig.brain.cancel();
    rig.idle();
    assert!(last_chan(&rig.brain).cancelled);
    assert_eq!(rig.explained(id).unwrap(), SCRIPT, "the script was not cancelled");
    assert_eq!(rig.kinds("prompt").len(), 1, "the chat never reached the agent");
    assert!(rig.kinds("cancel").is_empty());
}

#[test]
fn a_decision_behind_a_script_that_hangs_waits_no_longer_than_the_limit() {
    let Some(mut rig) = Rig::new("echo", &[("FAKE_EXPLAIN_HANG", "1"), ("FAKE_REPLY", BLOCK)], 2) else {
        return;
    };
    rig.ready();
    let started = Instant::now();
    let script = rig.explain();
    rig.decide(1, 20_261_209, "【场景】决策");
    let decision = rig.answered(1).expect("an answer");
    assert!(decision.contains("<decision>"));
    let waited = started.elapsed();
    assert!(waited >= Duration::from_secs(2), "it waited for the script: {waited:?}");
    assert!(waited < Duration::from_secs(20), "{waited:?}");
    assert_eq!(rig.explained(script), Err(ExplainFail::Timeout));
}

#[test]
fn no_tool_is_allowed_in_the_session_of_a_script_not_even_one_of_ours() {
    let Some(mut rig) = Rig::new("permission", &[("FAKE_EXPLAIN_REPLY", SCRIPT)], 30) else {
        return;
    };
    rig.ready();
    let id = rig.explain();
    assert_eq!(rig.explained(id).unwrap(), SCRIPT);
    assert_eq!(rig.kinds("permission-bash")[0]["outcome"]["outcome"], "cancelled");
    assert_eq!(
        rig.kinds("permission-ours")[0]["outcome"]["outcome"],
        "cancelled",
        "a tool of ours is refused here, though it is allowed in the chat"
    );
}

#[test]
fn a_direct_model_writes_a_script_alone_with_no_tools_and_no_history_and_is_given_a_limit() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let slow = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hold = slow.clone();
    let (port, seen, _srv) = rt.block_on(serve_http(move |req: &Seen| {
        if req.body.contains("【场景】讲解") && hold.load(std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(Duration::from_secs(4));
        }
        let content = if req.body.contains("【场景】讲解") { "说 一句。" } else { "好的" };
        (
            200,
            "text/event-stream",
            format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"choices": [{"delta": {"content": content}}], "usage": {"prompt_tokens": 40, "completion_tokens": 3}})
            ),
        )
    }));
    let work = tempfile::tempdir().unwrap();
    let mut brain = Brain::new(Arc::new(|| {}));
    brain.set_redactor(Redactor::build(secrets()));
    brain.bind_sessions(Some(&work.path().join("sessions")));
    let mut cfg = AiConfig::default();
    cfg.direct.insert(
        "direct".into(),
        DirectSpec {
            provider: "kimi".into(),
            model: "m-1".into(),
            base_url: Some(format!("http://127.0.0.1:{port}/v1")),
            key_env: "TEST_KEY".into(),
        },
    );
    cfg.default = "direct".into();
    cfg.configured = true;
    cfg.limits.explain_timeout_s = 1;
    brain.send(BrainCommand::Connect(Box::new(ConnectRequest {
        cfg,
        env: Arc::new(AiEnv::with_process("", |n| (n == "TEST_KEY").then(|| KEY.to_string()))),
        exe_dir: None,
        work_dir: work.path().to_path_buf(),
        persona: format!("## 我是谁\n昆仑酱，账号 {ACCOUNT}\n"),
    })));
    let end = Instant::now() + Duration::from_secs(30);
    let wait = |brain: &mut Brain, cond: &dyn Fn(&Brain) -> bool| {
        while !cond(brain) {
            brain.poll(1);
            assert!(Instant::now() < end, "timed out; {:?}", brain.status);
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&mut brain, &|b| matches!(b.status, BrainStatus::Ready { .. }));
    assert!(brain.chat("你好", 1));
    wait(&mut brain, &|b| b.running.is_none());
    let history = std::fs::read_to_string(work.path().join("sessions").join("direct-chat.jsonl")).unwrap();
    let before = brain.usage;
    // A script.
    let id = brain
        .explain(format!("【场景】讲解\n账户 {ACCOUNT} 在 {GATEWAY}"), Effort::High)
        .unwrap();
    wait(&mut brain, &|b| !b.is_explaining(id));
    assert_eq!(brain.take_explain(id), Some(Ok("说 一句。".to_string())));
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    let body: Value = serde_json::from_str(&requests[1].body).unwrap();
    assert!(body.get("tools").is_none(), "no tools: {}", requests[1].body);
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "no persona, no history: {messages:?}");
    assert_eq!(messages[0]["role"], "user");
    let text = messages[0]["content"].as_str().unwrap();
    assert!(
        text.starts_with("【场景】讲解") && !text.contains(ACCOUNT) && !text.contains(GATEWAY),
        "{text}"
    );
    // The chat's own request still has the tools and the persona.
    let chat_body: Value = serde_json::from_str(&requests[0].body).unwrap();
    assert!(chat_body.get("tools").is_some() && chat_body["messages"].as_array().unwrap().len() == 2);
    // The history of the chat is as it was, and the usage is counted.
    assert_eq!(
        std::fs::read_to_string(work.path().join("sessions").join("direct-chat.jsonl")).unwrap(),
        history
    );
    assert_eq!(brain.usage.turns, before.turns + 1);
    assert_eq!(brain.usage.tokens_in, before.tokens_in + 40);
    assert_eq!(brain.lines.len(), 2, "nothing of the script is in the chat");
    let sent: String = std::fs::read_dir(work.path().join("sessions"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("sent-"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect();
    assert!(sent.matches("direct.request").count() == 2 && !sent.contains(ACCOUNT));
    // A model that is slow is given up at the limit; a request may be cancelled while it runs.
    slow.store(true, std::sync::atomic::Ordering::SeqCst);
    let started = Instant::now();
    let late = brain.explain("【场景】讲解".into(), Effort::High).unwrap();
    wait(&mut brain, &|b| !b.is_explaining(late));
    assert_eq!(brain.take_explain(late), Some(Err(ExplainFail::Timeout)));
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    let gone = brain.explain("【场景】讲解".into(), Effort::High).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    brain.cancel_explain(gone);
    assert!(brain.chat("还在吗", 2));
    wait(&mut brain, &|b| b.running.is_none());
    assert!(!last_chan(&brain).failed);
    assert!(brain.take_explain(gone).is_none());
}
