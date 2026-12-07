// `vicuna mcp serve [--server URL|NAME]` — expose a running Vicuna server
// (local `vicuna serve` by default, or any saved/remote `--server`) as a
// standard newline-delimited JSON-RPC 2.0 MCP server over stdin/stdout.
//
// Auth: none on stdio (OS process boundary). Outbound requests to `vicuna serve`
// reuse `Client::try_new`, which reads ~/vicuna/server/token locally or the
// saved server token for `--server`. Nothing is written to stdout except
// JSON-RPC responses; diagnostics go to stderr.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::client::{plain_transcript, Client};

const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_WAIT_TIMEOUT_SECS: u64 = 50;

const INSTRUCTIONS: &str = "\
Control a Vicuna server (local or remote): list, search, read, create, message, \
monitor, stop, and update Work sessions, answer pending questions, and inspect \
installed engines/models and subscription quota. \
Start a session with `create_session` (pass `wait: true` to block until the turn \
settles, or omit it and poll with `session_status` / `read_session`). \
Note: `create_session` and `send_message` run agent turns in the requested workspace \
on the Vicuna server, with tools auto-approved when the server allows it.";

struct ServerState {
    server: Option<String>,
    client: tokio::sync::Mutex<Option<Client>>,
    in_flight: tokio::sync::Mutex<HashMap<String, tokio::task::AbortHandle>>,
}

impl ServerState {
    fn new(server: Option<String>) -> Self {
        Self {
            server,
            client: tokio::sync::Mutex::new(None),
            in_flight: tokio::sync::Mutex::new(HashMap::new()),
        }
    }

    async fn get_client(&self) -> Result<Client, String> {
        let mut guard = self.client.lock().await;
        if let Some(c) = guard.as_ref() {
            return Ok(c.clone());
        }
        let c = Client::try_new(self.server.clone())?;
        Ok(guard.get_or_insert(c).clone())
    }
}

fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_default()
}

/// Entry point for `vicuna mcp serve [--server URL|NAME]`.
pub async fn serve_stdio(server: Option<String>) -> i32 {
    let (in_tx, mut in_rx) = tokio::sync::mpsc::channel::<Result<String, std::io::Error>>(64);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            if in_tx.blocking_send(line).is_err() {
                break;
            }
        }
    });

    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let writer = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let stdout = std::io::stdout();
        while let Some(resp) = out_rx.blocking_recv() {
            let mut out = match serde_json::to_string(&resp) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("vicuna mcp serve: serialize error: {e}");
                    continue;
                }
            };
            out.push('\n');
            let mut lock = stdout.lock();
            if let Err(e) = lock.write_all(out.as_bytes()).and_then(|()| lock.flush()) {
                return Err(format!("stdout write failed: {e}"));
            }
        }
        Ok(())
    });

    let state = Arc::new(ServerState::new(server));
    let mut tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut exit_code = 0;

    while let Some(line) = in_rx.recv().await {
        match line {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                tasks.retain(|h| !h.is_finished());
                if let Some(handle) = dispatch_line(trimmed, &state, &out_tx).await {
                    tasks.push(handle);
                }
            }
            Err(e) => {
                eprintln!("vicuna mcp serve: stdin read failed: {e}");
                exit_code = 1;
                break;
            }
        }
    }

    for handle in tasks {
        let _ = handle.await;
    }
    drop(out_tx);
    match writer.await {
        Ok(Ok(())) => exit_code,
        Ok(Err(e)) => {
            eprintln!("vicuna mcp serve: {e}");
            1
        }
        Err(e) => {
            eprintln!("vicuna mcp serve: writer task failed: {e}");
            1
        }
    }
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() }
    })
}

fn tool_ok(payload: Value) -> Value {
    let text = match payload {
        Value::String(s) => s,
        other => serde_json::to_string_pretty(&other).unwrap_or_else(|_| other.to_string()),
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true
    })
}

enum ParsedFrame {
    Reply(Value),
    Ignore,
    Cancel(Value),
    ToolCall { id: Value, name: String, args: Value },
}

fn parse_frame(raw: &str) -> ParsedFrame {
    let req: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => return ParsedFrame::Reply(rpc_err(Value::Null, -32700, format!("parse error: {e}"))),
    };
    if !req.is_object() {
        return ParsedFrame::Reply(rpc_err(
            Value::Null,
            -32600,
            "invalid request: expected a JSON-RPC object (batch requests are not supported)",
        ));
    }
    let method = match req.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            // Ignore JSON-RPC response frames (have `result` or `error` without `method`).
            if req.get("result").is_some() || req.get("error").is_some() {
                return ParsedFrame::Ignore;
            }
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            return ParsedFrame::Reply(rpc_err(id, -32600, "invalid request: missing method"));
        }
    };
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    // Notifications have no `id` and must not receive a response.
    let Some(id) = req.get("id").cloned() else {
        if method == "notifications/cancelled" {
            if let Some(req_id) = params.get("requestId").cloned() {
                return ParsedFrame::Cancel(req_id);
            }
        }
        return ParsedFrame::Ignore;
    };

    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .copied()
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            ParsedFrame::Reply(rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": {
                        "name": "vicuna",
                        "title": "Vicuna",
                        "version": vicuna_lib::version::vicuna_version()
                    },
                    "instructions": INSTRUCTIONS
                }),
            ))
        }
        "ping" => ParsedFrame::Reply(rpc_ok(id, json!({}))),
        "tools/list" => ParsedFrame::Reply(rpc_ok(id, json!({ "tools": tool_schemas() }))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return ParsedFrame::Reply(rpc_err(id, -32602, "tools/call requires params.name"));
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            ParsedFrame::ToolCall { id, name: name.to_string(), args }
        }
        _ => ParsedFrame::Reply(rpc_err(id, -32601, format!("method not found: {method}"))),
    }
}

async fn dispatch_line(
    raw: &str,
    state: &Arc<ServerState>,
    out_tx: &tokio::sync::mpsc::UnboundedSender<Value>,
) -> Option<tokio::task::JoinHandle<()>> {
    match parse_frame(raw) {
        ParsedFrame::Reply(v) => {
            let _ = out_tx.send(v);
            None
        }
        ParsedFrame::Ignore => None,
        ParsedFrame::Cancel(req_id) => {
            let key = id_key(&req_id);
            if let Some(handle) = state.in_flight.lock().await.remove(&key) {
                handle.abort();
            }
            None
        }
        ParsedFrame::ToolCall { id, name, args } => {
            let key = id_key(&id);
            let state_cl = Arc::clone(state);
            let out_cl = out_tx.clone();
            let key_cl = key.clone();
            let mut in_flight = state.in_flight.lock().await;
            let handle = tokio::spawn(async move {
                let res = match state_cl.get_client().await {
                    Ok(client) => match dispatch_tool(&client, &name, &args).await {
                        Ok(v) => tool_ok(v),
                        Err(e) => tool_err(e),
                    },
                    Err(e) => tool_err(e),
                };
                // Only send if not already cancelled/removed.
                if state_cl.in_flight.lock().await.remove(&key_cl).is_some() {
                    let _ = out_cl.send(rpc_ok(id, res));
                }
            });
            in_flight.insert(key, handle.abort_handle());
            Some(handle)
        }
    }
}

#[cfg(test)]
pub(crate) async fn handle_line(
    raw: &str,
    server: &Option<String>,
    cached_client: &mut Option<Client>,
) -> Option<Value> {
    match parse_frame(raw) {
        ParsedFrame::Reply(v) => Some(v),
        ParsedFrame::Ignore | ParsedFrame::Cancel(_) => None,
        ParsedFrame::ToolCall { id, name, args } => {
            let client = match cached_client.as_ref() {
                Some(c) => c,
                None => match Client::try_new(server.clone()) {
                    Ok(c) => cached_client.get_or_insert(c),
                    Err(e) => return Some(rpc_ok(id, tool_err(e))),
                },
            };
            let res = match dispatch_tool(client, &name, &args).await {
                Ok(v) => tool_ok(v),
                Err(e) => tool_err(e),
            };
            Some(rpc_ok(id, res))
        }
    }
}

// ---------- tool schemas ----------

pub(crate) fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "name": "list_sessions",
            "description": "List Vicuna sessions on the server, newest first. Archived sessions are hidden unless include_archived is true.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Case-insensitive substring of title or workspace, or an id prefix." },
                    "status": { "type": "string", "enum": ["any", "running", "idle"], "description": "Filter by running or idle (default: any)." },
                    "mode": { "type": "string", "enum": ["any", "work", "chat"], "description": "Filter by Work or Chat sessions (default: any)." },
                    "include_archived": { "type": "boolean", "description": "Include archived sessions (default: false)." },
                    "limit": { "type": "integer", "description": "Maximum rows to return (default: 20, max: 100)." },
                    "offset": { "type": "integer", "description": "0-based offset for pagination (default: 0)." }
                }
            }
        }),
        json!({
            "name": "search_sessions",
            "description": "Full-text search across session titles and message text on the Vicuna server.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "description": "Text to search for (case-insensitive)." },
                    "limit": { "type": "integer", "description": "Maximum results (default: 10, max: 50)." }
                }
            }
        }),
        json!({
            "name": "read_session",
            "description": "Read a Vicuna session's metadata and messages (paginated; images omitted as metadata). Defaults to the latest messages.",
            "inputSchema": {
                "type": "object",
                "required": ["session_id"],
                "properties": {
                    "session_id": { "type": "string", "description": "Full session id or unique prefix." },
                    "offset": { "type": "integer", "description": "0-based message index to start from. Omit with tail=true for the latest messages." },
                    "limit": { "type": "integer", "description": "Maximum messages to return (default: 20, max: 100)." },
                    "tail": { "type": "boolean", "description": "When true and offset is omitted, return the last `limit` messages (default: true)." },
                    "max_chars_per_message": { "type": "integer", "description": "Truncate each message to this many characters (default: 8000; 0 = unlimited)." },
                    "plain": { "type": "boolean", "description": "Collapse tool-result HTML blocks to compact plain-text lines (default: true)." }
                }
            }
        }),
        json!({
            "name": "create_session",
            "description": "Create a new Vicuna Work session in a workspace folder, optionally sending the first prompt immediately.",
            "inputSchema": {
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "string", "description": "Absolute workspace directory path on the Vicuna server." },
                    "prompt": { "type": "string", "description": "Optional initial prompt to start a Work turn immediately." },
                    "engine": { "type": "string", "description": "Work harness: claude, codex, opencode, pi, fx, agy (default: server's current harness)." },
                    "model": { "type": "string", "description": "Optional model id for the harness." },
                    "title": { "type": "string", "description": "Optional sidebar title." },
                    "mcp": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional list of MCP server names to attach (empty array = none; omit = server defaults)."
                    },
                    "wait": { "type": "boolean", "description": "When true and prompt is given, wait until the turn finishes, asks a question, or times out (default: false)." },
                    "timeout_seconds": { "type": "integer", "description": "Max seconds to wait when wait=true (default: 50, max: 600)." }
                }
            }
        }),
        json!({
            "name": "send_message",
            "description": "Send a message to an existing Vicuna Work session (starts a turn if idle, or queues into the running turn).",
            "inputSchema": {
                "type": "object",
                "required": ["session_id", "message"],
                "properties": {
                    "session_id": { "type": "string", "description": "Full session id or unique prefix." },
                    "message": { "type": "string", "description": "Prompt text to send." },
                    "wait": { "type": "boolean", "description": "Wait until the turn settles, asks a question, or times out (default: false)." },
                    "timeout_seconds": { "type": "integer", "description": "Max seconds to wait when wait=true (default: 50, max: 600)." }
                }
            }
        }),
        json!({
            "name": "session_status",
            "description": "Check whether a session is running, idle, or waiting on a question, plus the tail of its latest assistant reply.",
            "inputSchema": {
                "type": "object",
                "required": ["session_id"],
                "properties": {
                    "session_id": { "type": "string", "description": "Full session id or unique prefix." },
                    "reply_chars": { "type": "integer", "description": "Max characters of the latest reply tail to include (default: 2000)." }
                }
            }
        }),
        json!({
            "name": "stop_session",
            "description": "Stop a currently running turn in a Vicuna session.",
            "inputSchema": {
                "type": "object",
                "required": ["session_id"],
                "properties": {
                    "session_id": { "type": "string", "description": "Full session id or unique prefix." }
                }
            }
        }),
        json!({
            "name": "update_session",
            "description": "Update a session's title, workspace (when idle), engine, model, MCP server list, or archived state.",
            "inputSchema": {
                "type": "object",
                "required": ["session_id"],
                "properties": {
                    "session_id": { "type": "string", "description": "Full session id or unique prefix." },
                    "title": { "type": "string", "description": "New session title." },
                    "workspace": { "type": "string", "description": "New absolute workspace path (session must be idle)." },
                    "engine": { "type": "string", "description": "New Work harness (claude, codex, opencode, pi, fx, agy)." },
                    "model": { "type": "string", "description": "New model id (or \"default\" to clear)." },
                    "mcp": {
                        "type": ["array", "null"],
                        "items": { "type": "string" },
                        "description": "MCP server names (empty array = none; null = reset to server defaults)."
                    },
                    "archived": { "type": "boolean", "description": "Set true to archive or false to unarchive." }
                }
            }
        }),
        json!({
            "name": "answer_question",
            "description": "Answer a pending question or permission prompt on a waiting Vicuna session (see session_status for pending_ask).",
            "inputSchema": {
                "type": "object",
                "required": ["session_id", "answer"],
                "properties": {
                    "session_id": { "type": "string", "description": "Full session id or unique prefix." },
                    "answer": { "type": "string", "description": "The answer text (or chosen option label)." },
                    "ask_id": { "type": "string", "description": "Optional pending askId from session_status; if provided, refuses to answer if the pending question changed." }
                }
            }
        }),
        json!({
            "name": "list_engines",
            "description": "List installed Work harnesses on the Vicuna server, and optionally the models available for a specific engine.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "engine": { "type": "string", "description": "Optional harness name (claude, codex, opencode, pi, fx, agy) to also list its models." }
                }
            }
        }),
        json!({
            "name": "usage_status",
            "description": "Check remaining subscription quota and reset times for installed Work harnesses.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "engine": { "type": "string", "description": "Optional harness name to query (default: server's current harness)." }
                }
            }
        }),
    ]
}

// ---------- tool dispatch ----------

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string parameter `{key}`"))
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn truncate_str(s: &str, max_chars: usize, keep_tail: bool) -> String {
    if max_chars == 0 {
        return s.to_string();
    }
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    if keep_tail {
        let tail: String = s.chars().skip(count - max_chars).collect();
        format!("…[truncated {} chars]…\n{tail}", count - max_chars)
    } else {
        let head: String = s.chars().take(max_chars).collect();
        format!("{head}\n…[truncated {} chars]…", count - max_chars)
    }
}

async fn dispatch_tool(c: &Client, name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "list_sessions" => tool_list_sessions(c, args).await,
        "search_sessions" => tool_search_sessions(c, args).await,
        "read_session" => tool_read_session(c, args).await,
        "create_session" => tool_create_session(c, args).await,
        "send_message" => tool_send_message(c, args).await,
        "session_status" => tool_session_status(c, args).await,
        "stop_session" => tool_stop_session(c, args).await,
        "update_session" => tool_update_session(c, args).await,
        "answer_question" => tool_answer_question(c, args).await,
        "list_engines" => tool_list_engines(c, args).await,
        "usage_status" => tool_usage_status(c, args).await,
        other => Err(format!("unknown tool `{other}`")),
    }
}

async fn tool_list_sessions(c: &Client, args: &Value) -> Result<Value, String> {
    let rows = c.session("list", json!({})).await?;
    let mut items = rows.as_array().cloned().unwrap_or_default();

    let include_archived = args.get("include_archived").and_then(Value::as_bool).unwrap_or(false);
    let status = opt_str(args, "status").unwrap_or("any");
    let mode = opt_str(args, "mode").unwrap_or("any");
    let query = opt_str(args, "query").map(str::to_lowercase);
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize;
    let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;

    let mut hidden_archived = 0usize;
    items.retain(|r| {
        let archived = r["archived"].as_bool().unwrap_or(false);
        if archived && !include_archived {
            hidden_archived += 1;
            return false;
        }
        let running = r["running"].as_bool().unwrap_or(false);
        match status {
            "running" if !running => return false,
            "idle" if running => return false,
            _ => {}
        }
        let m = r["mode"].as_str().unwrap_or("chat");
        match mode {
            "work" if m != "work" => return false,
            "chat" if m != "chat" => return false,
            _ => {}
        }
        if let Some(q) = &query {
            let id = r["id"].as_str().unwrap_or("").to_lowercase();
            let title = r["title"].as_str().unwrap_or("").to_lowercase();
            let ws = r["workspace"].as_str().unwrap_or("").to_lowercase();
            if !id.starts_with(q) && !title.contains(q) && !ws.contains(q) {
                return false;
            }
        }
        true
    });

    items.sort_by(|a, b| {
        let ta = a["updatedAt"].as_i64().unwrap_or(0);
        let tb = b["updatedAt"].as_i64().unwrap_or(0);
        tb.cmp(&ta)
    });

    let total = items.len();
    let page: Vec<Value> = items.into_iter().skip(offset).take(limit).collect();

    Ok(json!({
        "total": total,
        "offset": offset,
        "hidden_archived": hidden_archived,
        "sessions": page
    }))
}

async fn tool_search_sessions(c: &Client, args: &Value) -> Result<Value, String> {
    let query = req_str(args, "query")?;
    let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(10).clamp(1, 50);
    c.invoke("server_search_chats", json!({ "query": query, "limit": limit })).await
}

async fn tool_read_session(c: &Client, args: &Value) -> Result<Value, String> {
    let sid = req_str(args, "session_id")?;
    let row = c.session("get", json!({ "id": sid, "omit_images": true })).await?;
    let msgs = row["messages"].as_array().cloned().unwrap_or_default();
    let total = msgs.len();

    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize;
    let has_offset = args.get("offset").and_then(Value::as_u64).is_some();
    let tail = args.get("tail").and_then(Value::as_bool).unwrap_or(!has_offset);
    let offset = if let Some(o) = args.get("offset").and_then(Value::as_u64) {
        (o as usize).min(total)
    } else if tail {
        total.saturating_sub(limit)
    } else {
        0
    };
    let max_chars = args.get("max_chars_per_message").and_then(Value::as_u64).unwrap_or(8000) as usize;
    let plain = args.get("plain").and_then(Value::as_bool).unwrap_or(true);

    let slice: Vec<Value> = msgs
        .into_iter()
        .enumerate()
        .skip(offset)
        .take(limit)
        .map(|(idx, m)| {
            let role = m["role"].as_str().unwrap_or("");
            let raw_content = m["content"].as_str().unwrap_or("");
            let rendered = if plain { plain_transcript(raw_content) } else { raw_content.to_string() };
            let chars = rendered.chars().count();
            // Preserve the start of user prompts; keep the tail of assistant replies in tail mode.
            let keep_tail = tail && role != "user";
            let content = truncate_str(&rendered, max_chars, keep_tail);
            let mut out = json!({
                "idx": idx,
                "role": role,
                "chars": chars,
                "content": content
            });
            if let Some(meta) = m.get("images_meta") {
                out["images"] = meta.clone();
            }
            out
        })
        .collect();

    let next_idx = offset + slice.len();
    let has_more = next_idx < total;
    Ok(json!({
        "id": row["id"],
        "title": row["title"],
        "workspace": row["workspace"],
        "mode": row["mode"],
        "engine": row["engine"],
        "model": row["model"],
        "running": row["running"],
        "archived": row["archived"],
        "total_messages": total,
        "offset": offset,
        "has_more": has_more,
        "next_offset": if has_more { json!(next_idx) } else { Value::Null },
        "messages": slice,
        "uploads": row.get("uploads").cloned().unwrap_or(json!([]))
    }))
}

async fn peek_poll_until_settle(c: &Client, session_id: &str, deadline: Instant) -> Result<Value, String> {
    loop {
        let status = fetch_status(c, session_id, 8000).await?;
        let is_running = status["status"].as_str() == Some("running");
        let waiting = status["waiting_on_question"].as_bool().unwrap_or(false);
        if !is_running || waiting {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let mut timed_out = status;
            timed_out["timed_out"] = json!(true);
            return Ok(timed_out);
        }
        let sleep_for = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(500));
        tokio::time::sleep(sleep_for).await;
    }
}

async fn wait_for_settle(c: &Client, session_id: &str, timeout_secs: u64) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.clamp(1, 600));
    // Attach once (at most one reader queue) so we can long-poll `/poll/<reader>`
    // instead of opening a new reader on every poll tick.
    let at = c
        .invoke("work_agent_attach", json!({ "sessionId": session_id, "lazyImages": true }))
        .await?;
    if at.is_null() {
        return fetch_status(c, session_id, 8000).await;
    }
    if at.pointer("/snapshot/pendingAsk").is_some_and(|v| !v.is_null()) {
        return fetch_status(c, session_id, 8000).await;
    }
    let Some(reader_channel) = at["channel"].as_str() else {
        // Fallback for servers/mocks that omit a reader channel: peek-poll without leaking readers.
        return peek_poll_until_settle(c, session_id, deadline).await;
    };

    while Instant::now() < deadline {
        let remaining_ms = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
        if remaining_ms == 0 {
            break;
        }
        let (events, gone) = c.poll_wait(reader_channel, remaining_ms.min(15_000)).await?;
        let terminal = events.iter().any(|e| {
            matches!(e.get("type").and_then(Value::as_str), Some("done" | "error"))
        });
        let asked = events.iter().any(|e| {
            matches!(e.get("type").and_then(Value::as_str), Some("askrequest"))
        });
        if terminal || asked || gone {
            let status = fetch_status(c, session_id, 8000).await?;
            let is_running = status["status"].as_str() == Some("running");
            let waiting = status["waiting_on_question"].as_bool().unwrap_or(false);
            if !is_running || waiting {
                return Ok(status);
            }
            if gone || terminal {
                // Reader queue is evicted or already drained its terminal event while `running`
                // is still clearing: drop into bounded peek-polling instead of spinning `/poll/`.
                let sleep_for = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(250));
                if !sleep_for.is_zero() {
                    tokio::time::sleep(sleep_for).await;
                }
                return peek_poll_until_settle(c, session_id, deadline).await;
            }
        }
    }

    let mut timed_out = fetch_status(c, session_id, 8000).await?;
    let is_running = timed_out["status"].as_str() == Some("running");
    let waiting = timed_out["waiting_on_question"].as_bool().unwrap_or(false);
    if is_running && !waiting {
        timed_out["timed_out"] = json!(true);
    }
    Ok(timed_out)
}

async fn tool_create_session(c: &Client, args: &Value) -> Result<Value, String> {
    let workspace = req_str(args, "workspace")?;
    let mut payload = json!({ "workspace": workspace });
    for k in ["prompt", "engine", "model", "title"] {
        if let Some(v) = opt_str(args, k) {
            payload[k] = json!(v);
        }
    }
    if let Some(mcp) = args.get("mcp") {
        if mcp.is_array() {
            payload["mcp"] = mcp.clone();
        }
    }
    let row = c.session("create", payload).await?;
    let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
    let has_prompt = opt_str(args, "prompt").is_some();
    if wait && has_prompt {
        let sid = row["id"].as_str().unwrap_or("");
        let timeout = args.get("timeout_seconds").and_then(Value::as_u64).unwrap_or(DEFAULT_WAIT_TIMEOUT_SECS);
        let settled = wait_for_settle(c, sid, timeout).await?;
        return Ok(json!({
            "session": row,
            "status": settled["status"],
            "waiting_on_question": settled["waiting_on_question"],
            "pending_ask": settled["pending_ask"],
            "timed_out": settled.get("timed_out").cloned().unwrap_or(json!(false)),
            "reply": settled["reply_tail"]
        }));
    }
    Ok(row)
}

async fn tool_send_message(c: &Client, args: &Value) -> Result<Value, String> {
    let sid = req_str(args, "session_id")?;
    let message = req_str(args, "message")?;
    let sent = c.session("send", json!({ "id": sid, "text": message })).await?;
    let full_id = sent["id"].as_str().unwrap_or(sid).to_string();
    let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
    if wait {
        let timeout = args.get("timeout_seconds").and_then(Value::as_u64).unwrap_or(DEFAULT_WAIT_TIMEOUT_SECS);
        let settled = wait_for_settle(c, &full_id, timeout).await?;
        return Ok(json!({
            "id": full_id,
            "queued": sent["queued"],
            "status": settled["status"],
            "waiting_on_question": settled["waiting_on_question"],
            "pending_ask": settled["pending_ask"],
            "timed_out": settled.get("timed_out").cloned().unwrap_or(json!(false)),
            "reply": settled["reply_tail"]
        }));
    }
    Ok(sent)
}

async fn fetch_status(c: &Client, sid: &str, reply_chars: usize) -> Result<Value, String> {
    let row = c.session("get", json!({ "id": sid, "omit_images": true })).await?;
    let full_id = row["id"].as_str().unwrap_or(sid).to_string();
    let running = row["running"].as_bool().unwrap_or(false);

    let mut pending_ask = Value::Null;
    let mut live_reply: Option<String> = None;
    if running {
        let at = c
            .invoke(
                "work_agent_attach",
                json!({ "sessionId": full_id, "lazyImages": true, "peek": true }),
            )
            .await?;
        if !at.is_null() {
            if let Some(ask) = at.pointer("/snapshot/pendingAsk").filter(|v| !v.is_null()) {
                pending_ask = ask.clone();
            }
            if let Some(msgs) = at.pointer("/snapshot/messages").and_then(Value::as_array) {
                if let Some(last) = msgs.iter().rev().find(|m| m["role"].as_str() == Some("assistant")) {
                    let txt = plain_transcript(last["content"].as_str().unwrap_or(""));
                    if !txt.trim().is_empty() {
                        live_reply = Some(txt);
                    }
                }
            }
        }
    }

    let reply_raw = live_reply.unwrap_or_else(|| {
        row["messages"]
            .as_array()
            .and_then(|arr| arr.iter().rev().find(|m| m["role"].as_str() == Some("assistant")))
            .and_then(|m| m["content"].as_str())
            .map(plain_transcript)
            .unwrap_or_default()
    });
    let reply_tail = truncate_str(reply_raw.trim(), reply_chars, true);

    Ok(json!({
        "id": full_id,
        "title": row["title"],
        "workspace": row["workspace"],
        "engine": row["engine"],
        "model": row["model"],
        "status": if running { "running" } else { "idle" },
        "waiting_on_question": !pending_ask.is_null(),
        "pending_ask": pending_ask,
        "reply_tail": reply_tail
    }))
}

async fn tool_session_status(c: &Client, args: &Value) -> Result<Value, String> {
    let sid = req_str(args, "session_id")?;
    let reply_chars = args.get("reply_chars").and_then(Value::as_u64).unwrap_or(2000) as usize;
    fetch_status(c, sid, reply_chars).await
}

async fn tool_stop_session(c: &Client, args: &Value) -> Result<Value, String> {
    let sid = req_str(args, "session_id")?;
    c.session("stop", json!({ "id": sid })).await
}

async fn tool_update_session(c: &Client, args: &Value) -> Result<Value, String> {
    let sid = req_str(args, "session_id")?;
    let mut upd = json!({ "id": sid });
    let mut has_update = false;
    for k in ["title", "workspace", "engine", "model"] {
        if let Some(v) = opt_str(args, k) {
            upd[k] = json!(v);
            has_update = true;
        }
    }
    if let Some(mcp) = args.get("mcp") {
        upd["mcp"] = mcp.clone();
        has_update = true;
    }
    let archived = args.get("archived").and_then(Value::as_bool);
    if !has_update && archived.is_none() {
        return Err("provide at least one field to update (title, workspace, engine, model, mcp, archived)".into());
    }
    let mut last = Value::Null;
    if has_update {
        last = c.session("update", upd).await?;
    }
    if let Some(arch) = archived {
        let action = if arch { "archive" } else { "unarchive" };
        last = c.session(action, json!({ "id": sid })).await.map_err(|e| {
            if has_update {
                format!("session fields were updated, but {action} failed: {e}")
            } else {
                e
            }
        })?;
    }
    Ok(last)
}

async fn tool_answer_question(c: &Client, args: &Value) -> Result<Value, String> {
    let sid = req_str(args, "session_id")?;
    let answer = req_str(args, "answer")?;
    let expected_ask_id = opt_str(args, "ask_id");
    let row = c.session("get", json!({ "id": sid, "omit_images": true })).await?;
    let full_id = row["id"].as_str().unwrap_or(sid);

    let at = c
        .invoke(
            "work_agent_attach",
            json!({ "sessionId": full_id, "lazyImages": true, "peek": true }),
        )
        .await?;
    let turn_id = at["turnId"]
        .as_str()
        .ok_or_else(|| format!("session {full_id} has no live turn"))?;
    let ask = at
        .pointer("/snapshot/pendingAsk")
        .filter(|v| !v.is_null())
        .ok_or_else(|| format!("session {full_id} is not waiting on a question"))?;
    let ask_id = ask["askId"]
        .as_str()
        .ok_or_else(|| "pending ask is missing askId".to_string())?;
    if let Some(expected) = expected_ask_id {
        if ask_id != expected {
            return Err(format!(
                "pending askId is `{ask_id}`, not `{expected}` (the agent may have moved on)"
            ));
        }
    }
    let is_perm = ask["kind"].as_str() == Some("permission");

    let mut payload = json!({
        "turnId": turn_id,
        "askId": ask_id,
        "answer": answer
    });
    if !is_perm {
        payload["record"] = json!({
            "display": format!("**Answer:** {answer}"),
            "dismissed": false
        });
    }
    c.invoke("work_agent_answer", payload).await?;
    Ok(json!({ "id": full_id, "askId": ask_id, "answered": true }))
}

fn strip_engine_icons(info: &mut Value) {
    if let Some(obj) = info.as_object_mut() {
        obj.remove("icon");
        for key in ["engines", "others"] {
            if let Some(arr) = obj.get_mut(key).and_then(Value::as_array_mut) {
                for entry in arr {
                    if let Some(e) = entry.as_object_mut() {
                        e.remove("icon");
                    }
                }
            }
        }
    }
}

async fn tool_list_engines(c: &Client, args: &Value) -> Result<Value, String> {
    let mut info = c.invoke("work_engine_info", json!({})).await?;
    strip_engine_icons(&mut info);
    if let Some(engine) = opt_str(args, "engine") {
        let models = c.invoke("work_models", json!({ "engine": engine })).await?;
        return Ok(json!({ "engines": info, "engine": engine, "models": models }));
    }
    Ok(info)
}

async fn tool_usage_status(c: &Client, args: &Value) -> Result<Value, String> {
    let mut payload = json!({});
    if let Some(engine) = opt_str(args, "engine") {
        payload["engine"] = json!(engine);
    }
    c.invoke("work_usage", payload).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn initialize_ping_and_tools_list_without_running_server() {
        let mut client = None;
        let server = Some("http://127.0.0.1:1#tok".to_string());

        let init = handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            &server,
            &mut client,
        )
        .await
        .expect("initialize replies");
        assert_eq!(init["id"], json!(1));
        assert_eq!(init["result"]["protocolVersion"], json!("2025-03-26"));
        assert_eq!(init["result"]["serverInfo"]["name"], json!("vicuna"));
        assert!(client.is_none(), "initialize must not require server connection");

        // Notification produces no reply.
        let notif = handle_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &server,
            &mut client,
        )
        .await;
        assert!(notif.is_none());

        let ping = handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#, &server, &mut client)
            .await
            .expect("ping replies");
        assert_eq!(ping["result"], json!({}));

        let list = handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#, &server, &mut client)
            .await
            .expect("tools/list replies");
        let tools = list["result"]["tools"].as_array().expect("tools array");
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        for expected in [
            "list_sessions",
            "search_sessions",
            "read_session",
            "create_session",
            "send_message",
            "session_status",
            "stop_session",
            "update_session",
            "answer_question",
            "list_engines",
            "usage_status",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
    }

    #[tokio::test]
    async fn unknown_method_and_parse_error_return_jsonrpc_errors() {
        let mut client = None;
        let bad = handle_line("{not json", &None, &mut client).await.expect("parse error");
        assert_eq!(bad["error"]["code"], json!(-32700));

        let unk = handle_line(r#"{"jsonrpc":"2.0","id":"x","method":"nope/foo"}"#, &None, &mut client)
            .await
            .expect("method not found");
        assert_eq!(unk["id"], json!("x"));
        assert_eq!(unk["error"]["code"], json!(-32601));

        // Batch / non-object frames get -32600 with id: null.
        let batch = handle_line(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#, &None, &mut client)
            .await
            .expect("batch rejected");
        assert_eq!(batch["id"], Value::Null);
        assert_eq!(batch["error"]["code"], json!(-32600));

        // Client response frames (result/error without method) must be ignored.
        assert!(
            handle_line(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#, &None, &mut client)
                .await
                .is_none()
        );
        assert!(
            handle_line(r#"{"jsonrpc":"2.0","id":2,"error":{"code":-1,"message":"x"}}"#, &None, &mut client)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn initialize_unknown_version_negotiates_newest_and_uses_vicuna_version() {
        let mut client = None;
        let init = handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#,
            &None,
            &mut client,
        )
        .await
        .expect("initialize replies");
        assert_eq!(init["result"]["protocolVersion"], json!(PROTOCOL_VERSIONS[0]));
        assert_eq!(
            init["result"]["serverInfo"]["version"],
            json!(vicuna_lib::version::vicuna_version())
        );
    }

    #[test]
    fn strip_engine_icons_removes_icons_everywhere() {
        let mut v = json!({
            "icon": "data:image/svg+xml;base64,top",
            "engines": [
                { "id": "agy", "installed": true },
                { "id": "plugin:muse/muse", "icon": "data:image/svg+xml;base64,abc", "installed": true }
            ],
            "others": [
                { "id": "other", "icon": "data:image/svg+xml;base64,xyz" }
            ]
        });
        strip_engine_icons(&mut v);
        assert!(v.get("icon").is_none());
        assert!(v["engines"][1].get("icon").is_none());
        assert!(v["others"][0].get("icon").is_none());
    }

    #[tokio::test]
    async fn lazy_client_retries_after_initial_failure() {
        // First call with an invalid server URL fails to construct Client, leaving cache empty.
        let mut client = None;
        let bad_server = Some("not-a-valid-url-without-token".to_string());
        let first = handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_sessions","arguments":{}}}"#,
            &bad_server,
            &mut client,
        )
        .await
        .expect("reply");
        assert_eq!(first["result"]["isError"], json!(true));
        assert!(client.is_none(), "failed try_new must not poison cache");

        // Second call with a valid server URL succeeds in populating the client.
        let good_server = Some("http://127.0.0.1:1#tok".to_string());
        let _ = handle_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_sessions","arguments":{}}}"#,
            &good_server,
            &mut client,
        )
        .await;
        assert!(client.is_some(), "subsequent valid try_new should populate cache");
    }

    #[test]
    fn truncate_str_handles_head_tail_and_utf8() {
        assert_eq!(truncate_str("hello", 10, true), "hello");
        assert_eq!(truncate_str("hello", 0, true), "hello");
        let tail = truncate_str("abcdef", 3, true);
        assert!(tail.ends_with("def") && tail.contains("3 chars"));
        let head = truncate_str("abcdef", 3, false);
        assert!(head.starts_with("abc") && head.contains("3 chars"));
        // Multi-byte UTF-8 safe
        let utf8 = truncate_str("😀😁😂😃😄", 2, true);
        assert!(utf8.ends_with("😃😄"));
    }
}
