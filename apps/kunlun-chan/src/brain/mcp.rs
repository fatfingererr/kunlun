//! The tools as a Model Context Protocol server for the agent to connect to: JSON-RPC over HTTP
//! on this computer only, on a port the system picks, every request carrying a token made at
//! start. An agent that cannot use HTTP servers starts [`run_bridge`] through this program, which
//! carries its standard input and output to the same server.

use std::io::{self, BufRead, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use arc_swap::ArcSwap;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::acp::{McpServerSpec, SERVER_NAME};
use super::redact::Redactor;
use super::tools::{ToolError, ToolSet};

/// The flag that makes the program a bridge instead of a window.
pub const BRIDGE_FLAG: &str = "--mcp-stdio-bridge";
/// The environment variable the bridge reads the token from.
pub const TOKEN_ENV: &str = "KUNLUN_MCP_TOKEN";
/// The path of the server.
pub const PATH: &str = "/mcp";
/// The protocol versions the server speaks, newest last.
pub const VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
const MAX_HEADER: usize = 32 * 1024;
const MAX_BODY: usize = 1024 * 1024;

/// A token for one run of the program.
pub fn random_token() -> String {
    format!("{:032x}{:032x}", rand::random::<u128>(), rand::random::<u128>())
}

/// A running server.
pub struct McpServer {
    port: u16,
    token: String,
    task: tokio::task::JoinHandle<()>,
}

impl McpServer {
    /// Starts serving `tools` on this computer. Must be called inside a tokio runtime.
    pub async fn start(
        tools: Arc<dyn ToolSet>,
        redactor: Arc<ArcSwap<Redactor>>,
        token: String,
    ) -> io::Result<McpServer> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared {
            tools,
            redactor,
            token: token.clone(),
            port,
        });
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                let shared = shared.clone();
                tokio::spawn(async move {
                    if let Err(e) = serve(sock, shared).await {
                        tracing::debug!("chan.brain: mcp.connection.ended err=\"{e}\"");
                    }
                });
            }
        });
        Ok(McpServer { port, token, task })
    }

    /// The address of the server.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}{PATH}", self.port)
    }

    /// The token requests carry.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// How an agent is told to reach the server: over HTTP when it can, else through this program
    /// at `exe` as a bridge.
    pub fn spec(&self, http: bool, exe: &Path) -> McpServerSpec {
        if http {
            McpServerSpec::Http {
                name: SERVER_NAME.to_string(),
                url: self.url(),
                headers: vec![("Authorization".to_string(), format!("Bearer {}", self.token))],
            }
        } else {
            McpServerSpec::Stdio {
                name: SERVER_NAME.to_string(),
                command: exe.to_path_buf(),
                args: vec![BRIDGE_FLAG.to_string(), "--url".to_string(), self.url()],
                env: vec![(TOKEN_ENV.to_string(), self.token.clone())],
            }
        }
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Shared {
    tools: Arc<dyn ToolSet>,
    redactor: Arc<ArcSwap<Redactor>>,
    token: String,
    port: u16,
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Reads one request; `None` at the end of the connection.
async fn read_request(sock: &mut TcpStream, buf: &mut Vec<u8>) -> io::Result<Option<Request>> {
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            let mut lines = head.lines();
            let first = lines.next().unwrap_or_default();
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or_default().to_string();
            let path = parts.next().unwrap_or_default().to_string();
            let headers: Vec<(String, String)> = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect();
            let length = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.parse::<usize>().ok())
                .unwrap_or(0);
            if length > MAX_BODY {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "body too big"));
            }
            let total = end + 4 + length;
            while buf.len() < total {
                let mut chunk = [0u8; 8192];
                let n = sock.read(&mut chunk).await?;
                if n == 0 {
                    return Ok(None);
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let body = buf[end + 4..total].to_vec();
            buf.drain(..total);
            return Ok(Some(Request {
                method,
                path,
                headers,
                body,
            }));
        }
        if buf.len() > MAX_HEADER {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "header too big"));
        }
        let mut chunk = [0u8; 8192];
        let n = sock.read(&mut chunk).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn respond(sock: &mut TcpStream, status: &str, extra: &str, body: &[u8]) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    sock.write_all(head.as_bytes()).await?;
    sock.write_all(body).await?;
    sock.flush().await
}

/// Whether `a` and `b` are the same text, compared in time that does not depend on where they differ.
fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn serve(mut sock: TcpStream, shared: Arc<Shared>) -> io::Result<()> {
    let mut buf = Vec::new();
    while let Some(req) = read_request(&mut sock, &mut buf).await? {
        // An address that is not this computer's own is a page in a browser reaching in.
        let host_ok = req
            .header("host")
            .is_some_and(|h| h == format!("127.0.0.1:{}", shared.port) || h == format!("localhost:{}", shared.port));
        if !host_ok {
            respond(&mut sock, "403 Forbidden", "", b"").await?;
            continue;
        }
        let bearer = req
            .header("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or_default();
        if !same_token(bearer, &shared.token) {
            respond(&mut sock, "401 Unauthorized", "WWW-Authenticate: Bearer\r\n", b"").await?;
            continue;
        }
        if req.path != PATH {
            respond(&mut sock, "404 Not Found", "", b"").await?;
            continue;
        }
        if req.method != "POST" {
            respond(&mut sock, "405 Method Not Allowed", "Allow: POST\r\n", b"").await?;
            continue;
        }
        match handle_body(&shared, &req.body).await {
            Some(reply) => respond(&mut sock, "200 OK", "", reply.as_bytes()).await?,
            None => respond(&mut sock, "202 Accepted", "", b"").await?,
        }
    }
    Ok(())
}

/// The reply to a body of JSON-RPC; `None` when it holds only notifications.
async fn handle_body(shared: &Arc<Shared>, body: &[u8]) -> Option<String> {
    let value: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return Some(error_reply(Value::Null, -32700, "parse error").to_string()),
    };
    match value {
        Value::Array(items) => {
            let mut replies = Vec::new();
            for item in items {
                if let Some(r) = handle_message(shared, item).await {
                    replies.push(r);
                }
            }
            (!replies.is_empty()).then(|| Value::Array(replies).to_string())
        }
        other => handle_message(shared, other).await.map(|v| v.to_string()),
    }
}

fn error_reply(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

async fn handle_message(shared: &Arc<Shared>, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let id = id?;
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method.as_str() {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let version = if VERSIONS.contains(&asked) {
                asked
            } else {
                VERSIONS[VERSIONS.len() - 1]
            };
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")}
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            let tools: Vec<Value> = shared
                .tools
                .definitions()
                .into_iter()
                .map(|d| json!({"name": d.name, "description": d.description, "inputSchema": d.schema}))
                .collect();
            json!({"tools": tools})
        }
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let tools = shared.tools.clone();
            let outcome = tokio::task::spawn_blocking(move || tools.call(&name, &args))
                .await
                .unwrap_or_else(|_| Err(ToolError::Failed("工具出错".to_string())));
            let (text, is_error) = match outcome {
                Ok(v) => (v.to_string(), false),
                Err(e) => (e.to_string(), true),
            };
            let redactor = shared.redactor.load();
            let scrubbed = redactor.scrub(&text);
            Redactor::log_hits("mcp", &scrubbed.hits);
            json!({"content": [{"type": "text", "text": scrubbed.text}], "isError": is_error})
        }
        _ => return Some(error_reply(id, -32601, "method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// The bridge: reads one JSON-RPC message per line from standard input, posts it to the server at
/// `url` with the token of [`TOKEN_ENV`], and writes each reply as one line to standard output.
/// Returns the exit code. It loads no window and no settings.
pub fn run_bridge(url: &str) -> i32 {
    let Ok(token) = std::env::var(TOKEN_ENV) else {
        eprintln!("{TOKEN_ENV} is not set");
        return 2;
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start: {e}");
            return 2;
        }
    };
    let client = reqwest::Client::new();
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let id = serde_json::from_str::<Value>(&line)
            .ok()
            .and_then(|v| v.get("id").cloned());
        let reply = rt.block_on(async {
            let resp = client
                .post(url)
                .bearer_auth(&token)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .body(line.clone())
                .send()
                .await;
            match resp {
                Ok(r) if r.status().is_success() => r.text().await.ok().filter(|t| !t.trim().is_empty()),
                Ok(r) => id
                    .clone()
                    .map(|id| error_reply(id, -32000, &format!("http {}", r.status())).to_string()),
                Err(_) => id
                    .clone()
                    .map(|id| error_reply(id, -32000, "the program is not reachable").to_string()),
            }
        });
        if let Some(reply) = reply {
            if writeln!(out, "{}", reply.replace('\n', " "))
                .and_then(|()| out.flush())
                .is_err()
            {
                break;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::tools::ToolDef;

    struct Echo;

    impl ToolSet for Echo {
        fn definitions(&self) -> Vec<ToolDef> {
            vec![ToolDef {
                name: "echo",
                description: "echo",
                schema: json!({"type": "object"}),
            }]
        }

        fn call(&self, name: &str, args: &Value) -> Result<Value, ToolError> {
            match name {
                "echo" => Ok(json!({"said": args["text"], "secret": "key sk-test-123456"})),
                other => Err(ToolError::Unknown(other.to_string())),
            }
        }
    }

    async fn server() -> McpServer {
        let redactor = Redactor::build(super::super::redact::SecretSet {
            secrets: vec!["sk-test-123456".into()],
            ..Default::default()
        });
        McpServer::start(
            Arc::new(Echo),
            Arc::new(ArcSwap::from_pointee(redactor)),
            "tok-abc".to_string(),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn mcp_http_requires_the_bearer_token() {
        let server = server().await;
        let client = reqwest::Client::new();
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let no_token = client.post(server.url()).json(&list).send().await.unwrap();
        assert_eq!(no_token.status(), 401);
        let wrong = client
            .post(server.url())
            .bearer_auth("tok-abd")
            .json(&list)
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), 401);
        let ok = client
            .post(server.url())
            .bearer_auth("tok-abc")
            .json(&list)
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        let body: Value = ok.json().await.unwrap();
        assert_eq!(body["result"]["tools"][0]["name"], "echo");
        assert_eq!(body["id"], 1);
        // Other paths and methods.
        let url = server.url().replace("/mcp", "/other");
        assert_eq!(
            client
                .post(url)
                .bearer_auth("tok-abc")
                .json(&list)
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(
            client
                .get(server.url())
                .bearer_auth("tok-abc")
                .send()
                .await
                .unwrap()
                .status(),
            405
        );
        // A request for another host name (a page in a browser) is refused.
        let forged = client
            .post(server.url())
            .bearer_auth("tok-abc")
            .header("Host", "evil.example")
            .json(&list)
            .send()
            .await
            .unwrap();
        assert_eq!(forged.status(), 403);
    }

    #[tokio::test]
    async fn the_server_speaks_initialize_ping_and_tool_calls_and_scrubs_the_result() {
        let server = server().await;
        let client = reqwest::Client::new();
        let post = |body: Value| {
            let c = client.clone();
            let url = server.url();
            async move { c.post(url).bearer_auth("tok-abc").json(&body).send().await.unwrap() }
        };
        let init = post(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "kunlun");
        let note = post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        assert_eq!(note.status(), 202);
        assert_eq!(
            post(json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}))
                .await
                .json::<Value>()
                .await
                .unwrap()["result"],
            json!({})
        );
        let call = post(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "echo", "arguments": {"text": "hi"}}}))
            .await
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(call["result"]["isError"], false);
        let text = call["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("hi"));
        assert!(!text.contains("sk-test-123456"), "{text}");
        let bad = post(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "nope"}}))
            .await
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(bad["result"]["isError"], true);
        let unknown = post(json!({"jsonrpc": "2.0", "id": 5, "method": "nope"}))
            .await
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn the_agent_is_told_the_server_by_http_or_through_the_bridge() {
        let server = server().await;
        let exe = Path::new("kunlun-chan.exe");
        match server.spec(true, exe) {
            McpServerSpec::Http { name, url, headers } => {
                assert_eq!(name, "kunlun");
                assert!(url.starts_with("http://127.0.0.1:") && url.ends_with("/mcp"));
                assert_eq!(headers, [("Authorization".to_string(), "Bearer tok-abc".to_string())]);
            }
            other => panic!("{other:?}"),
        }
        match server.spec(false, exe) {
            McpServerSpec::Stdio { command, args, env, .. } => {
                assert_eq!(command, exe);
                assert_eq!(args[0], BRIDGE_FLAG);
                // The token is in the environment, not on the command line.
                assert!(!args.iter().any(|a| a.contains("tok-abc")));
                assert_eq!(env, [(TOKEN_ENV.to_string(), "tok-abc".to_string())]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(random_token().len(), 64);
        assert_ne!(random_token(), random_token());
    }

    #[test]
    fn tokens_are_compared_whole() {
        assert!(same_token("abc", "abc"));
        assert!(!same_token("abc", "abd"));
        assert!(!same_token("abc", "abcd"));
        assert!(!same_token("", "a"));
    }
}
