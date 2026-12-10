//! The bridge an agent without HTTP tool servers starts: the program itself with `--mcp-stdio-bridge`,
//! carrying JSON-RPC lines between its standard input and output and the tool server.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;

use arc_swap::ArcSwap;
use kunlun_chan::brain::mcp::{McpServer, BRIDGE_FLAG, TOKEN_ENV};
use kunlun_chan::brain::redact::Redactor;
use kunlun_chan::brain::tools::{ToolDef, ToolError, ToolSet};
use serde_json::{json, Value};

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
            "echo" => Ok(json!({"said": args["text"]})),
            other => Err(ToolError::Unknown(other.to_string())),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_stdio_bridge_forwards_a_tool_call_over_http() {
    let server = McpServer::start(
        Arc::new(Echo),
        Arc::new(ArcSwap::from_pointee(Redactor::default())),
        "tok-bridge".into(),
    )
    .await
    .unwrap();
    let url = server.url();
    let result = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kunlun-chan"))
            .args([BRIDGE_FLAG, "--url", &url])
            .env(TOKEN_ENV, "tok-bridge")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the bridge starts");
        let mut stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut ask = |msg: Value| -> Option<Value> {
            writeln!(stdin, "{msg}").unwrap();
            stdin.flush().unwrap();
            msg.get("id")?;
            let mut line = String::new();
            out.read_line(&mut line).unwrap();
            Some(serde_json::from_str(&line).expect("one JSON line"))
        };
        let init = ask(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}})).unwrap();
        assert!(ask(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
        let list = ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
        let call = ask(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "echo", "arguments": {"text": "via bridge"}}})).unwrap();
        drop(stdin);
        let status = child.wait().unwrap();
        (init, list, call, status.success())
    })
    .await
    .unwrap();
    let (init, list, call, ok) = result;
    assert_eq!(init["result"]["serverInfo"]["name"], "kunlun");
    assert_eq!(list["result"]["tools"][0]["name"], "echo");
    assert!(call["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("via bridge"));
    assert_eq!(call["id"], 3);
    assert!(ok, "the bridge ends with its input");
}

#[test]
fn the_bridge_without_a_token_ends_with_an_error_and_without_a_window() {
    let status = Command::new(env!("CARGO_BIN_EXE_kunlun-chan"))
        .args([BRIDGE_FLAG, "--url", "http://127.0.0.1:9/mcp"])
        .env_remove(TOKEN_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
}
