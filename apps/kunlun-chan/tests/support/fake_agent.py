#!/usr/bin/env python3
"""A stand-in for an agent that speaks the agent protocol over standard input and output, for the
tests only. What it does is set by environment variables:

  FAKE_LOG   file the agent appends one JSON line per event it saw (prompts, cancels, ...)
  FAKE_MODE  echo (default), hang, permission, empty, tool, read, flaky, mcp, slow (five pieces 0.6 s
             apart)
  FAKE_TOOL_S in the tool mode, the seconds the tool call runs, and then the seconds until the
             reply, after the update that says it completed (default 0)
  FAKE_TOOL_NAME the tool of the program's tool server that the mcp and tool modes call (the mcp mode
             calls get_account without it; the tool mode only tells a tool call of a made-up
             title without it)
  FAKE_TOOL_ARGS the arguments of that call, as JSON (default {})
  FAKE_AUTH  when set, session/new fails until authenticate was called
  FAKE_HTTP  "0" to say that MCP over HTTP is not supported
  FAKE_REPLY when set, the text every prompt is answered with (instead of the echo)

The script of an explanation is asked in a prompt that holds the scene word 【场景】讲解. These
settings make the agent answer such a prompt on its own terms and leave every other prompt alone:

  FAKE_EXPLAIN_REPLY  the text an explanation prompt is answered with
  FAKE_EXPLAIN_FILE   a file that holds that text (read at each prompt, so a test can change it)
  FAKE_EXPLAIN_PIECES the answer goes out in this many pieces, 0.3 s apart (a slow answer)
  FAKE_EXPLAIN_HANG   an explanation prompt is never answered, only a cancel ends it
  FAKE_EXPLAIN_FAIL   an explanation prompt fails at once
  FAKE_OPTIONS        a session/new answer lists a thought level (low, high, max) and a model as
                      settings; session/set_config_option sets one and logs it
                      ("fail" makes the setting fail)
  FAKE_DELETE         the agent says it deletes sessions; session/delete logs and answers
                      ("fail" makes it fail)
  FAKE_OPTION_DELAY   seconds session/set_config_option takes to answer
  FAKE_SILENT         comma-separated requests that are logged and then never answered: "new" (a
                      session/new for the folder of an explanation), "option" (session/set_config_option)
                      and "delete" (session/delete)
"""
import json
import os
import time
import sys

# The protocol is UTF-8 whatever the code page of the computer is.
sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8", newline="\n")

LOG = os.environ.get("FAKE_LOG")
MODE = os.environ.get("FAKE_MODE", "echo")
AUTH = bool(os.environ.get("FAKE_AUTH"))
HTTP = os.environ.get("FAKE_HTTP", "1") != "0"

authed = not AUTH
tool_servers = []
sessions = []
counter = 0
prompts = 0
pending_prompt = None


def silent(what):
    return what in os.environ.get("FAKE_SILENT", "").split(",")


def log(kind, **data):
    if LOG:
        with open(LOG, "a", encoding="utf-8") as f:
            f.write(json.dumps(dict(kind=kind, **data), ensure_ascii=False) + "\n")


def send(msg):
    sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def reply(rid, result):
    send({"jsonrpc": "2.0", "id": rid, "result": result})


def fail(rid, code, message):
    send({"jsonrpc": "2.0", "id": rid, "error": {"code": code, "message": message}})


def update(session, text):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": session,
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}},
        },
    })


def read_message():
    line = sys.stdin.readline()
    if not line:
        return None
    return json.loads(line)


def ask(method, params):
    """Sends a request to the client and waits for its answer."""
    send({"jsonrpc": "2.0", "id": 9001, "method": method, "params": params})
    while True:
        msg = read_message()
        if msg is None:
            sys.exit(0)
        if msg.get("id") == 9001 and "method" not in msg:
            return msg
        if msg.get("method") == "session/cancel":
            log("cancel", session=msg["params"]["sessionId"])


def call_tool(name):
    """Calls a tool of the program's tool server the way an agent would, and logs what came back."""
    arguments = json.loads(os.environ.get("FAKE_TOOL_ARGS", "{}"))
    import urllib.request
    for server in tool_servers:
        if server.get("type") != "http":
            continue
        headers = {h["name"]: h["value"] for h in server.get("headers", [])}
        headers["Content-Type"] = "application/json"
        body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}
        req = urllib.request.Request(server["url"], data=json.dumps(body).encode(), headers=headers)
        with urllib.request.urlopen(req, timeout=10) as resp:
            log("tool-result", name=name, body=resp.read().decode("utf-8"))


def prompt_text(params):
    return "".join(b.get("text", "") for b in params.get("prompt", []) if b.get("type") == "text")


def explain_script():
    """The text an explanation prompt is answered with, if the test set one."""
    path = os.environ.get("FAKE_EXPLAIN_FILE")
    if path:
        with open(path, encoding="utf-8") as f:
            return f.read()
    return os.environ.get("FAKE_EXPLAIN_REPLY")


def handle(msg):
    global counter, authed, prompts, pending_prompt
    method = msg.get("method")
    rid = msg.get("id")
    params = msg.get("params", {})
    if method == "initialize":
        methods = [{"id": "login", "name": "Log in", "description": "Open the browser"}] if AUTH else []
        if AUTH:
            methods.append({"id": "key", "name": "API key"})
        reply(rid, {
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": True,
                "mcpCapabilities": {"http": HTTP, "sse": False},
                "promptCapabilities": {},
                "sessionCapabilities": {"delete": {}} if os.environ.get("FAKE_DELETE") else {},
            },
            "authMethods": methods,
            "agentInfo": {"name": "fake-agent", "version": "1.0"},
        })
    elif method == "authenticate":
        log("authenticate", method=params.get("methodId"))
        authed = True
        reply(rid, {})
    elif method == "session/new":
        if not authed:
            fail(rid, -32000, "Authentication required")
            return
        counter += 1
        sid = "fake-%d-%d" % (os.getpid(), counter)
        sessions.append(sid)
        tool_servers.extend(params.get("mcpServers") or [])
        log("new", session=sid, cwd=params.get("cwd"), mcp=params.get("mcpServers"), system=params.get("systemPrompt"))
        if silent("new") and os.path.basename(str(params.get("cwd"))) == "kunlun-chan-explain":
            return
        result = {"sessionId": sid}
        if os.environ.get("FAKE_OPTIONS"):
            result["configOptions"] = [
                {"id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "m1",
                 "options": [{"value": "m1", "name": "M1"}]},
                {"id": "reasoning", "name": "Thinking", "category": "thought_level", "type": "select",
                 "currentValue": "max",
                 "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"},
                             {"value": "max", "name": "Max"}]},
            ]
        reply(rid, result)
    elif method == "session/set_config_option":
        log("option", session=params.get("sessionId"), config=params.get("configId"), value=params.get("value"))
        if silent("option"):
            return
        time.sleep(float(os.environ.get("FAKE_OPTION_DELAY", "0")))
        if os.environ.get("FAKE_OPTIONS") == "fail":
            fail(rid, -32602, "cannot set that")
        else:
            reply(rid, {"configOptions": []})
    elif method == "session/delete":
        log("delete", session=params.get("sessionId"))
        if silent("delete"):
            return
        if os.environ.get("FAKE_DELETE") == "fail":
            fail(rid, -32603, "cannot delete")
        else:
            reply(rid, {})
    elif method == "session/load":
        if os.environ.get("FAKE_KNOWN") and params.get("sessionId") == os.environ["FAKE_KNOWN"]:
            log("load", session=params["sessionId"])
            reply(rid, {})
        else:
            fail(rid, -32602, "Session not found")
    elif method == "session/prompt":
        sid = params["sessionId"]
        text = prompt_text(params)
        prompts += 1
        log("prompt", session=sid, text=text)
        explaining = "【场景】讲解" in text
        if explaining and os.environ.get("FAKE_EXPLAIN_HANG"):
            pending_prompt = (rid, sid)
            return
        if explaining and os.environ.get("FAKE_EXPLAIN_FAIL"):
            fail(rid, -32603, "model overloaded")
            return
        if MODE == "hang":
            pending_prompt = (rid, sid)
            return
        if MODE == "empty":
            reply(rid, {"stopReason": "end_turn"})
            return
        if MODE == "slow":
            for k in range(5):
                time.sleep(0.6)
                update(sid, "step %d " % k)
            reply(rid, {"stopReason": "end_turn"})
            return
        if MODE == "flaky" and prompts == 1:
            fail(rid, -32603, "rate limit exceeded")
            return
        if MODE == "permission":
            answer = ask("session/request_permission", {
                "sessionId": sid,
                "toolCall": {"toolCallId": "t1", "title": "bash", "kind": "execute", "status": "pending"},
                "options": [
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
                ],
            })
            log("permission-bash", outcome=answer.get("result", {}).get("outcome"))
            answer = ask("session/request_permission", {
                "sessionId": sid,
                "toolCall": {"toolCallId": "t2", "title": "kunlun get_account", "kind": "read", "status": "pending"},
                "options": [
                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
                ],
            })
            log("permission-ours", outcome=answer.get("result", {}).get("outcome"))
        if MODE == "read":
            inside = ask("fs/read_text_file", {"sessionId": sid, "path": os.path.join(os.getcwd(), "note.txt")})
            outside = ask("fs/read_text_file", {"sessionId": sid, "path": os.path.abspath(os.path.join(os.getcwd(), "..", "secret.txt"))})
            log("read", inside=inside.get("result"), outside_error="error" in outside)
        if MODE == "mcp":
            call_tool(os.environ.get("FAKE_TOOL_NAME", "get_account"))
        if MODE == "tool":
            pause = float(os.environ.get("FAKE_TOOL_S", "0"))
            tool = os.environ.get("FAKE_TOOL_NAME")
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": sid, "update": {
                    "sessionUpdate": "tool_call", "toolCallId": "c1",
                    "title": "kunlun " + (tool or "get_volume_profile"),
                    "kind": "read", "status": "in_progress"}},
            })
            if tool:
                call_tool(tool)
            time.sleep(pause)
            # The end of the call names only the call, not the tool.
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": sid, "update": {
                    "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed"}},
            })
            time.sleep(pause)
        script = explain_script() if explaining else None
        if script is not None:
            pieces = max(1, int(os.environ.get("FAKE_EXPLAIN_PIECES", "1")))
            size = -(-len(script) // pieces)
            for k in range(pieces):
                if k:
                    time.sleep(0.3)
                update(sid, script[k * size:(k + 1) * size])
        elif os.environ.get("FAKE_REPLY") is not None:
            update(sid, os.environ["FAKE_REPLY"])
        else:
            update(sid, "hello ")
            update(sid, "world: " + text[-40:])
        reply(rid, {"stopReason": "end_turn"})
    else:
        if rid is not None:
            fail(rid, -32601, "method not found")


def main():
    global pending_prompt
    while True:
        msg = read_message()
        if msg is None:
            return
        if msg.get("method") == "session/cancel":
            log("cancel", session=msg["params"]["sessionId"])
            if pending_prompt:
                rid, _ = pending_prompt
                pending_prompt = None
                reply(rid, {"stopReason": "cancelled"})
            continue
        handle(msg)


if __name__ == "__main__":
    main()
