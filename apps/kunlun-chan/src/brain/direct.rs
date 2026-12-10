//! The direct way: a model reached over an OpenAI-compatible API with the player's own key. The
//! program keeps the conversation, offers the tools as functions, runs the calls the model makes
//! and sends their results back, up to [`MAX_ROUNDS`] times a turn.

use std::path::PathBuf;
use std::sync::Arc;

use arc_swap::ArcSwap;
use serde_json::{json, Value};

use super::acp::{ToolStatus, Update};
use super::config::{default_base_url, DirectSpec};
use super::errors::BrainError;
use super::redact::Redactor;
use super::tools::ToolSet;

/// Rounds of tool calls a turn may take.
pub const MAX_ROUNDS: usize = 6;
/// Messages of the conversation kept and stored.
pub const HISTORY_KEEP: usize = 40;

/// Tokens a turn used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Tokens sent
    pub tokens_in: u64,
    /// Tokens received
    pub tokens_out: u64,
}

/// Told what is sent: the kind of message and its final text.
pub type SentLog = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// The conversation with one model.
pub struct DirectSession {
    http: reqwest::Client,
    base_url: String,
    model: String,
    key: String,
    history: Vec<Value>,
    /// Where the history is kept; none for a conversation that is not
    store: Option<PathBuf>,
    redactor: Arc<ArcSwap<Redactor>>,
    log: SentLog,
}

impl std::fmt::Debug for DirectSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectSession")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// The failure of a request, as ours, with what the filter hides taken out of its text.
fn net_error(redactor: &Redactor, e: &reqwest::Error) -> BrainError {
    let text = redactor.scrub(&e.to_string()).text;
    if e.is_timeout() {
        BrainError::Timeout
    } else if e.is_builder() {
        BrainError::Config(text)
    } else {
        BrainError::Network(text)
    }
}

/// One chunk of a stream of server-sent events: the lines that start with `data:`, in order.
fn data_lines(buf: &mut String) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(end) = buf.find('\n') {
        let line: String = buf.drain(..=end).collect();
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(data) = line.strip_prefix("data:") {
            out.push(data.trim_start().to_string());
        }
    }
    out
}

/// The text of the bytes of a stream as they come in chunks: a character cut between two chunks is
/// held back in `pending` until its rest arrives, so that it comes out whole; bytes that are not
/// UTF-8 at all come out as the replacement character.
fn decode_chunk(pending: &mut Vec<u8>, chunk: &[u8]) -> String {
    pending.extend_from_slice(chunk);
    let mut out = String::new();
    let mut at = 0;
    loop {
        match std::str::from_utf8(&pending[at..]) {
            Ok(rest) => {
                out.push_str(rest);
                pending.clear();
                return out;
            }
            Err(e) => {
                let good = at + e.valid_up_to();
                out.push_str(&String::from_utf8_lossy(&pending[at..good]));
                match e.error_len() {
                    Some(bad) => {
                        out.push(char::REPLACEMENT_CHARACTER);
                        at = good + bad;
                    }
                    None => {
                        pending.drain(..good);
                        return out;
                    }
                }
            }
        }
    }
}

/// What a streamed answer built up.
#[derive(Default)]
struct Streamed {
    text: String,
    calls: Vec<(String, String, String)>,
    usage: Usage,
}

impl Streamed {
    fn take(&mut self, chunk: &Value, on: &mut dyn FnMut(Update)) {
        if let Some(u) = chunk.get("usage").filter(|u| !u.is_null()) {
            self.usage.tokens_in = u["prompt_tokens"].as_u64().unwrap_or(self.usage.tokens_in);
            self.usage.tokens_out = u["completion_tokens"].as_u64().unwrap_or(self.usage.tokens_out);
        }
        let Some(delta) = chunk.pointer("/choices/0/delta") else {
            return;
        };
        if let Some(t) = delta.get("content").and_then(Value::as_str).filter(|t| !t.is_empty()) {
            self.text.push_str(t);
            on(Update::Text(t.to_string()));
        }
        if let Some(t) = delta
            .get("reasoning_content")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        {
            on(Update::Thought(t.to_string()));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for c in calls {
                let index = c.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                while self.calls.len() <= index {
                    self.calls.push((String::new(), String::new(), String::new()));
                }
                let entry = &mut self.calls[index];
                if let Some(id) = c.get("id").and_then(Value::as_str) {
                    entry.0 = id.to_string();
                }
                if let Some(name) = c.pointer("/function/name").and_then(Value::as_str) {
                    entry.1.push_str(name);
                }
                if let Some(args) = c.pointer("/function/arguments").and_then(Value::as_str) {
                    entry.2.push_str(args);
                }
            }
        }
    }
}

impl DirectSession {
    /// A conversation with the model of `spec`, using `key`; the history is kept in `store`.
    pub fn new(
        spec: &DirectSpec,
        key: String,
        store: PathBuf,
        redactor: Arc<ArcSwap<Redactor>>,
        log: SentLog,
    ) -> Result<Self, BrainError> {
        let base_url = spec
            .base_url
            .clone()
            .unwrap_or_else(|| default_base_url(&spec.provider).to_string())
            .trim_end_matches('/')
            .to_string();
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|e| BrainError::Config(e.to_string()))?;
        let history = std::fs::read_to_string(&store)
            .map(|t| {
                t.lines()
                    .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                    .collect()
            })
            .unwrap_or_default();
        Ok(DirectSession {
            http,
            base_url,
            model: spec.model.clone(),
            key,
            history,
            store: Some(store),
            redactor,
            log,
        })
    }

    /// A conversation of its own: nothing is read from or kept in a file, and the history of what
    /// was said does not outlive the turn.
    pub fn ephemeral(
        spec: &DirectSpec,
        key: String,
        redactor: Arc<ArcSwap<Redactor>>,
        log: SentLog,
    ) -> Result<Self, BrainError> {
        let mut session = DirectSession::new(spec, key, PathBuf::new(), redactor, log)?;
        session.store = None;
        session.history.clear();
        Ok(session)
    }

    /// The messages kept.
    pub fn history(&self) -> &[Value] {
        &self.history
    }

    /// Forgets the conversation.
    pub fn reset(&mut self) {
        self.history.clear();
        if let Some(store) = &self.store {
            let _ = std::fs::remove_file(store);
        }
    }

    fn save(&self) {
        let Some(store) = &self.store else {
            return;
        };
        let mut text = String::new();
        for m in &self.history {
            text.push_str(&m.to_string());
            text.push('\n');
        }
        if let Err(e) = kunlun_trading_app::model::cache_file::write_replacing(store, &text) {
            tracing::warn!("chan.brain: direct.history.failed err=\"{e}\"");
        }
    }

    /// The models the service lists.
    pub async fn list_models(&self) -> Result<Vec<String>, BrainError> {
        let redactor = self.redactor.load_full();
        let resp = self
            .http
            .get(format!("{}/models", self.base_url))
            .bearer_auth(&self.key)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| net_error(&redactor, &e))?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| net_error(&redactor, &e))?;
        if !status.is_success() {
            return Err(BrainError::Http {
                status: status.as_u16(),
                body: redactor.scrub(&text.chars().take(400).collect::<String>()).text,
            });
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| BrainError::Other(e.to_string()))?;
        let mut ids: Vec<String> = v["data"]
            .as_array()
            .map(|a| a.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        ids.sort();
        Ok(ids)
    }

    /// One turn: `system` (made by the program; none when blank) and `user` (the player's words,
    /// sent as they are, or a text the program made and the filter cleaned), the tools of `tools`
    /// (none: the request carries no `tools`). What the model says goes to `on`; the usage is returned. A turn that
    /// fails leaves the history as it was.
    pub async fn chat(
        &mut self,
        system: &str,
        user: &str,
        tools: Arc<dyn ToolSet>,
        on: &mut (dyn FnMut(Update) + Send),
    ) -> Result<Usage, BrainError> {
        let redactor = self.redactor.load_full();
        let system = redactor.scrub(system);
        Redactor::log_hits("direct.system", &system.hits);
        let defs: Vec<Value> = tools
            .definitions()
            .into_iter()
            .map(|d| json!({"type": "function", "function": {"name": d.name, "description": d.description, "parameters": d.schema}}))
            .collect();
        let mut turn: Vec<Value> = vec![json!({"role": "user", "content": user})];
        let mut total = Usage::default();
        for _ in 0..MAX_ROUNDS {
            let mut messages = Vec::new();
            if !system.text.is_empty() {
                messages.push(json!({"role": "system", "content": system.text}));
            }
            messages.extend(self.history.iter().cloned());
            messages.extend(turn.iter().cloned());
            let mut body = json!({
                "model": self.model,
                "messages": messages,
                "stream": true,
                "stream_options": {"include_usage": true},
            });
            if !defs.is_empty() {
                body["tools"] = Value::Array(defs.clone());
            }
            let sent = serde_json::to_string(&json!({"model": self.model, "messages": messages})).unwrap_or_default();
            (self.log)("direct.request", &sent);
            let mut resp = self
                .http
                .post(format!("{}/chat/completions", self.base_url))
                .bearer_auth(&self.key)
                .header("Content-Type", "application/json")
                .body(body.to_string())
                .send()
                .await
                .map_err(|e| net_error(&redactor, &e))?;
            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(BrainError::Http {
                    status: status.as_u16(),
                    body: redactor.scrub(&text.chars().take(600).collect::<String>()).text,
                });
            }
            let mut streamed = Streamed::default();
            let mut buf = String::new();
            let mut pending = Vec::new();
            'stream: while let Some(chunk) = resp.chunk().await.map_err(|e| net_error(&redactor, &e))? {
                buf.push_str(&decode_chunk(&mut pending, &chunk));
                for data in data_lines(&mut buf) {
                    if data == "[DONE]" {
                        break 'stream;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(&data) {
                        streamed.take(&v, on);
                    }
                }
            }
            total.tokens_in += streamed.usage.tokens_in;
            total.tokens_out += streamed.usage.tokens_out;
            if streamed.calls.is_empty() {
                if streamed.text.trim().is_empty() {
                    return Err(BrainError::EmptyOutput);
                }
                if self.store.is_some() {
                    turn.push(json!({"role": "assistant", "content": streamed.text}));
                    self.history.extend(turn);
                    let drop = self.history.len().saturating_sub(HISTORY_KEEP);
                    self.history.drain(..drop);
                    self.save();
                }
                return Ok(total);
            }
            let calls: Vec<Value> = streamed
                .calls
                .iter()
                .map(|(id, name, args)| {
                    json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})
                })
                .collect();
            turn.push(json!({"role": "assistant", "content": streamed.text, "tool_calls": calls}));
            for (id, name, args) in streamed.calls {
                on(Update::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    status: Some(ToolStatus::Running),
                });
                let args: Value = serde_json::from_str(&args).unwrap_or_else(|_| json!({}));
                let t = tools.clone();
                let n = name.clone();
                let result = tokio::task::spawn_blocking(move || t.call(&n, &args))
                    .await
                    .unwrap_or_else(|_| Err(super::tools::ToolError::Failed("工具出错".into())));
                let status = if result.is_ok() {
                    ToolStatus::Done
                } else {
                    ToolStatus::Failed
                };
                let text = match result {
                    Ok(v) => v.to_string(),
                    Err(e) => json!({"error": e.to_string()}).to_string(),
                };
                let text = redactor.scrub(&text);
                Redactor::log_hits("direct.tool", &text.hits);
                on(Update::ToolCall {
                    id: id.clone(),
                    name,
                    status: Some(status),
                });
                turn.push(json!({"role": "tool", "tool_call_id": id, "content": text.text}));
            }
        }
        Err(BrainError::Other("too many rounds of tool calls".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::redact::SecretSet;
    use crate::brain::testkit::{serve_http, serve_http_chunks, Seen};
    use crate::brain::tools::{ToolDef, ToolError};

    struct Account;

    impl ToolSet for Account {
        fn definitions(&self) -> Vec<ToolDef> {
            vec![ToolDef {
                name: "get_account",
                description: "the account",
                schema: json!({"type": "object", "properties": {}}),
            }]
        }

        fn call(&self, name: &str, _args: &Value) -> Result<Value, ToolError> {
            match name {
                "get_account" => Ok(json!({"equity": "10,000.00", "note": "account A0010000001"})),
                other => Err(ToolError::Unknown(other.into())),
            }
        }
    }

    fn sse(parts: &[Value]) -> String {
        let mut out: String = parts.iter().map(|p| format!("data: {p}\n\n")).collect();
        out.push_str("data: [DONE]\n\n");
        out
    }

    fn spec(port: u16) -> DirectSpec {
        DirectSpec {
            provider: "kimi".into(),
            model: "test-model".into(),
            base_url: Some(format!("http://127.0.0.1:{port}/v1")),
            key_env: "K".into(),
        }
    }

    fn redactor() -> Arc<ArcSwap<Redactor>> {
        Arc::new(ArcSwap::from_pointee(Redactor::build(SecretSet {
            accounts: vec!["A0010000001".into()],
            secrets: vec!["sk-test-123456".into()],
            ..SecretSet::default()
        })))
    }

    #[tokio::test]
    async fn the_tool_loop_runs_calls_and_sends_their_results_back() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = calls.clone();
        let (port, seen, _srv) = serve_http(move |req: &Seen| {
            if req.path.ends_with("/models") {
                return (200, "application/json", json!({"data": [{"id": "b-model"}, {"id": "a-model"}]}).to_string());
            }
            let n = c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = if n == 0 {
                sse(&[
                    json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call-1", "function": {"name": "get_ac", "arguments": ""}}]}}]}),
                    json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"name": "count", "arguments": "{}"}}]}}]}),
                ])
            } else {
                sse(&[
                    json!({"choices": [{"delta": {"content": "你有 "}}]}),
                    json!({"choices": [{"delta": {"content": "10,000 元"}}]}),
                    json!({"choices": [], "usage": {"prompt_tokens": 120, "completion_tokens": 7}}),
                ])
            };
            (200, "text/event-stream", body)
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let sent: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let log = sent.clone();
        let mut session = DirectSession::new(
            &spec(port),
            "sk-test-123456".into(),
            dir.path().join("direct-chat.jsonl"),
            redactor(),
            Arc::new(move |_, text| log.lock().unwrap().push(text.to_string())),
        )
        .unwrap();
        let mut updates = Vec::new();
        let usage = session
            .chat(
                "system for A0010000001",
                "我的账号是 A0010000001，我有多少钱？",
                Arc::new(Account),
                &mut |u| updates.push(u),
            )
            .await
            .unwrap();
        assert_eq!(
            usage,
            Usage {
                tokens_in: 120,
                tokens_out: 7
            }
        );
        let text: String = updates
            .iter()
            .filter_map(|u| {
                if let Update::Text(t) = u {
                    Some(t.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(text, "你有 10,000 元");
        // The call is told when it starts and when it ends, under the id the model gave it.
        let calls: Vec<&Update> = updates
            .iter()
            .filter(|u| matches!(u, Update::ToolCall { .. }))
            .collect();
        assert_eq!(
            calls,
            [
                &Update::ToolCall {
                    id: "call-1".into(),
                    name: "get_account".into(),
                    status: Some(ToolStatus::Running)
                },
                &Update::ToolCall {
                    id: "call-1".into(),
                    name: "get_account".into(),
                    status: Some(ToolStatus::Done)
                }
            ]
        );
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "POST");
        assert!(requests[0].path.ends_with("/chat/completions"));
        // The key rides in the header only.
        assert_eq!(requests[0].header("authorization"), Some("Bearer sk-test-123456"));
        assert!(!requests[0].body.contains("sk-test-123456"));
        let second: Value = serde_json::from_str(&requests[1].body).unwrap();
        let messages = second["messages"].as_array().unwrap();
        // The program's system text is scrubbed; the player's own sentence is as typed.
        assert_eq!(messages[0]["content"], "system for ***");
        assert_eq!(messages[1]["content"], "我的账号是 A0010000001，我有多少钱？");
        assert_eq!(messages[2]["tool_calls"][0]["function"]["name"], "get_account");
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], "call-1");
        assert!(messages[3]["content"].as_str().unwrap().contains("10,000.00"));
        assert!(!messages[3]["content"].as_str().unwrap().contains("A0010000001"));
        assert_eq!(second["tools"][0]["function"]["name"], "get_account");
        // The sent log has what was sent, filtered where the program made it.
        let sent = sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        assert!(sent[1].contains("\"tool\""));
        // The history keeps the player's words and her answer, and survives a restart.
        assert_eq!(session.history().len(), 4);
        let again = DirectSession::new(
            &spec(port),
            "k".into(),
            dir.path().join("direct-chat.jsonl"),
            redactor(),
            Arc::new(|_, _| {}),
        )
        .unwrap();
        assert_eq!(again.history().len(), 4);
        // The models are listed in order.
        assert_eq!(session.list_models().await.unwrap(), ["a-model", "b-model"]);
    }

    #[tokio::test]
    async fn failures_are_told_by_status_and_leave_the_history_alone() {
        let (port, _seen, _srv) = serve_http(|req: &Seen| match req.body.contains("empty") {
            true => (200, "text/event-stream", sse(&[json!({"choices": [{"delta": {}}]})])),
            false => (
                429,
                "application/json",
                "{\"error\":\"slow down A0010000001\"}".to_string(),
            ),
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let mut session = DirectSession::new(
            &spec(port),
            "k".into(),
            dir.path().join("h.jsonl"),
            redactor(),
            Arc::new(|_, _| {}),
        )
        .unwrap();
        let err = session
            .chat("s", "hello", Arc::new(Account), &mut |_| {})
            .await
            .unwrap_err();
        match &err {
            BrainError::Http { status, body } => {
                assert_eq!(*status, 429);
                assert!(!body.contains("A0010000001"), "{body}");
            }
            other => panic!("{other:?}"),
        }
        assert!(session.history().is_empty());
        let err = session
            .chat("s", "empty", Arc::new(Account), &mut |_| {})
            .await
            .unwrap_err();
        assert_eq!(err, BrainError::EmptyOutput);
        assert!(session.history().is_empty());
        // Nobody listens: a network failure.
        let mut dead = DirectSession::new(
            &spec(9),
            "k".into(),
            dir.path().join("d.jsonl"),
            redactor(),
            Arc::new(|_, _| {}),
        )
        .unwrap();
        assert!(matches!(
            dead.chat("s", "hi", Arc::new(Account), &mut |_| {}).await,
            Err(BrainError::Network(_))
        ));
    }

    #[test]
    fn a_character_cut_between_two_chunks_comes_out_whole() {
        let text = "讲解一下「成交量」";
        let bytes = text.as_bytes();
        // Every way of cutting the bytes in two gives the text back.
        for cut in 0..=bytes.len() {
            let mut pending = Vec::new();
            let mut got = decode_chunk(&mut pending, &bytes[..cut]);
            got.push_str(&decode_chunk(&mut pending, &bytes[cut..]));
            assert_eq!(got, text, "cut at {cut}");
            assert!(pending.is_empty());
        }
        // A byte at a time, too.
        let mut pending = Vec::new();
        let got: String = bytes.iter().map(|b| decode_chunk(&mut pending, &[*b])).collect();
        assert_eq!(got, text);
        // What is not UTF-8 at all becomes the replacement character and the rest goes on.
        let mut pending = Vec::new();
        assert_eq!(decode_chunk(&mut pending, b"a\xFFb"), "a\u{FFFD}b");
        // A character that never completes is held back, not lost, until the stream ends.
        assert_eq!(decode_chunk(&mut pending, &bytes[..2]), "");
        assert_eq!(pending.len(), 2);
    }

    #[tokio::test]
    async fn a_stream_that_splits_a_character_between_network_chunks_reads_whole() {
        let body = sse(&[json!({"choices": [{"delta": {"content": "你好，成交量"}}]})]);
        let bytes = body.into_bytes();
        // Cut inside the first character of the answer.
        let at = bytes.windows(3).position(|w| w == "你".as_bytes()).unwrap() + 1;
        let (port, _seen, _srv) = serve_http_chunks(vec![bytes[..at].to_vec(), bytes[at..].to_vec()]).await;
        let dir = tempfile::tempdir().unwrap();
        let mut session = DirectSession::new(
            &spec(port),
            "k".into(),
            dir.path().join("h.jsonl"),
            redactor(),
            Arc::new(|_, _| {}),
        )
        .unwrap();
        let mut said = String::new();
        session
            .chat("s", "hi", Arc::new(Account), &mut |u| {
                if let Update::Text(t) = u {
                    said.push_str(&t);
                }
            })
            .await
            .unwrap();
        assert_eq!(said, "你好，成交量");
        assert_eq!(session.history().last().unwrap()["content"], "你好，成交量");
    }

    #[tokio::test]
    async fn an_ephemeral_conversation_keeps_nothing_and_sends_no_tools_and_no_blank_system_message() {
        let (port, seen, _srv) = serve_http(|_req: &Seen| {
            (
                200,
                "text/event-stream",
                sse(&[json!({"choices": [{"delta": {"content": "台本"}}]})]),
            )
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let mut session = DirectSession::ephemeral(&spec(port), "k".into(), redactor(), Arc::new(|_, _| {})).unwrap();
        struct NoTools;
        impl ToolSet for NoTools {
            fn definitions(&self) -> Vec<ToolDef> {
                Vec::new()
            }
            fn call(&self, name: &str, _args: &Value) -> Result<Value, ToolError> {
                Err(ToolError::Unknown(name.into()))
            }
        }
        for _ in 0..2 {
            session
                .chat("", "写台本", Arc::new(NoTools), &mut |_| {})
                .await
                .unwrap();
        }
        assert!(session.history().is_empty(), "nothing is kept between turns");
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        for r in &requests {
            let body: Value = serde_json::from_str(&r.body).unwrap();
            assert!(body.get("tools").is_none(), "{}", r.body);
            let messages = body["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 1, "the one message of the player: {}", r.body);
            assert_eq!(messages[0]["role"], "user");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "no file was made");
    }

    #[test]
    fn data_lines_are_cut_at_line_ends_and_the_rest_waits() {
        let mut buf = "data: {\"a\":1}\n\nignored\ndata: [DO".to_string();
        assert_eq!(data_lines(&mut buf), ["{\"a\":1}"]);
        buf.push_str("NE]\n");
        assert_eq!(data_lines(&mut buf), ["[DONE]"]);
        assert!(buf.is_empty());
    }
}
