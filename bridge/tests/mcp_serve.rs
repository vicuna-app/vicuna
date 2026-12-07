// End-to-end stdio test for `vicuna mcp serve`: spawns the real `vicuna` binary
// pointed at an in-process mock `/invoke` HTTP server and drives JSON-RPC 2.0
// over stdin/stdout pipes.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};

fn start_mock_server() -> (u16, Arc<Mutex<Vec<(String, Value)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_bg = seen.clone();

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let seen = seen_bg.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    return;
                }
                let mut content_len = 0usize;
                let mut auth_ok = false;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = h.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = trimmed.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                        if k.eq_ignore_ascii_case("authorization") && v.trim() == "Bearer test-tok" {
                            auth_ok = true;
                        }
                    }
                }
                let mut body = vec![0u8; content_len];
                std::io::Read::read_exact(&mut reader, &mut body).ok();

                let (status, resp_body) = if !auth_ok {
                    ("401 Unauthorized", json!({"ok": false, "error": "unauthorized"}))
                } else {
                    let req: Value = serde_json::from_slice(&body).unwrap_or_default();
                    let cmd = req["cmd"].as_str().unwrap_or("").to_string();
                    let args = req["args"].clone();
                    seen.lock().unwrap().push((cmd.clone(), args.clone()));
                    let data = match (cmd.as_str(), args["action"].as_str()) {
                        ("cli_session", Some("list")) => json!([
                            {
                                "id": "sess-1111",
                                "title": "Fix login bug",
                                "workspace": "/tmp/app",
                                "mode": "work",
                                "engine": "claude",
                                "running": false,
                                "archived": false,
                                "updatedAt": 2000
                            },
                            {
                                "id": "sess-2222",
                                "title": "Old archived",
                                "workspace": "/tmp/app",
                                "mode": "work",
                                "engine": "codex",
                                "running": false,
                                "archived": true,
                                "updatedAt": 1000
                            }
                        ]),
                        ("cli_session", Some("get")) => json!({
                            "id": "sess-1111",
                            "title": "Fix login bug",
                            "workspace": "/tmp/app",
                            "mode": "work",
                            "engine": "claude",
                            "model": "sonnet",
                            "running": true,
                            "archived": false,
                            "messages": [
                                { "role": "user", "content": "Check tests" },
                                { "role": "assistant", "content": "<details class=\"tool-result\"><summary>bash — npm test</summary><pre>ok</pre></details>\nAll tests pass." }
                            ]
                        }),
                        ("cli_session", Some("create")) => json!({
                            "id": "sess-new",
                            "title": args["title"].as_str().unwrap_or("New"),
                            "workspace": args["workspace"],
                            "mode": "work",
                            "engine": args["engine"].as_str().unwrap_or("claude"),
                            "running": true,
                            "archived": false
                        }),
                        ("cli_session", Some("send")) => json!({
                            "id": "sess-1111",
                            "queued": false,
                            "turnId": "turn-1"
                        }),
                        ("cli_session", Some("stop")) => json!({
                            "id": "sess-1111",
                            "stopped": true
                        }),
                        ("server_search_chats", _) => json!([
                            { "id": "sess-1111", "title": "Fix login bug", "snippet": "All tests pass." }
                        ]),
                        ("work_agent_attach", _) => json!({
                            "turnId": "turn-1",
                            "channel": "ch-1",
                            "snapshot": {
                                "pendingAsk": {
                                    "askId": "ask-42",
                                    "question": "Deploy now?",
                                    "options": ["Yes", "No"]
                                },
                                "messages": [
                                    { "role": "assistant", "content": "Waiting for confirmation." }
                                ]
                            }
                        }),
                        ("work_agent_answer", _) => json!(true),
                        _ => json!({}),
                    };
                    ("200 OK", json!({ "ok": true, "data": data }))
                };

                let payload = resp_body.to_string();
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let mut stream = stream;
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            });
        }
    });

    (port, seen)
}

#[test]
fn stdio_mcp_roundtrip_against_mock_server() {
    let (port, seen) = start_mock_server();
    let server_url = format!("http://127.0.0.1:{port}#test-tok");

    let mut child = Command::new(env!("CARGO_BIN_EXE_vicuna"))
        .args(["mcp", "serve", "--server", &server_url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn vicuna mcp serve");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    fn rpc(stdin: &mut std::process::ChildStdin, stdout: &mut BufReader<std::process::ChildStdout>, msg: Value) -> Value {
        writeln!(stdin, "{}", msg).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("valid json-rpc response")
    }

    // 1. initialize
    let init = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-03-26" }
    }));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-03-26"));
    assert_eq!(init["result"]["serverInfo"]["name"], json!("vicuna"));

    // 2. notification (no reply expected)
    writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).unwrap();
    stdin.flush().unwrap();

    // 3. list_sessions hides archived by default
    let list = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "list_sessions", "arguments": {} }
    }));
    assert_eq!(list["result"]["isError"], json!(false));
    let list_data: Value = serde_json::from_str(list["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(list_data["total"], json!(1));
    assert_eq!(list_data["hidden_archived"], json!(1));
    assert_eq!(list_data["sessions"][0]["id"], json!("sess-1111"));

    // 4. search_sessions
    let search = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "search_sessions", "arguments": { "query": "login" } }
    }));
    assert_eq!(search["result"]["isError"], json!(false));
    let search_text = search["result"]["content"][0]["text"].as_str().unwrap();
    assert!(search_text.contains("sess-1111"));

    // 5. read_session collapses tool HTML in plain mode
    let read = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": { "name": "read_session", "arguments": { "session_id": "sess-1111" } }
    }));
    assert_eq!(read["result"]["isError"], json!(false));
    let read_data: Value = serde_json::from_str(read["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let assistant_msg = read_data["messages"][1]["content"].as_str().unwrap();
    assert!(assistant_msg.contains("▸ bash — npm test"), "got: {assistant_msg}");
    assert!(assistant_msg.contains("All tests pass."));
    assert!(!assistant_msg.contains("<details"));

    // 6. create_session
    let created = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "create_session",
            "arguments": { "workspace": "/tmp/app", "prompt": "Say hi", "title": "Greeting" }
        }
    }));
    assert_eq!(created["result"]["isError"], json!(false));
    let created_data: Value = serde_json::from_str(created["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(created_data["id"], json!("sess-new"));

    // 7. session_status sees pendingAsk from work_agent_attach
    let status = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": { "name": "session_status", "arguments": { "session_id": "sess-1111" } }
    }));
    let status_data: Value = serde_json::from_str(status["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(status_data["status"], json!("running"));
    assert_eq!(status_data["waiting_on_question"], json!(true));
    assert_eq!(status_data["pending_ask"]["askId"], json!("ask-42"));

    // 8. answer_question submits work_agent_answer
    let ans = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": { "name": "answer_question", "arguments": { "session_id": "sess-1111", "answer": "Yes" } }
    }));
    assert_eq!(ans["result"]["isError"], json!(false));

    // 9. unknown tool returns isError: true
    let unk = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": { "name": "does_not_exist", "arguments": {} }
    }));
    assert_eq!(unk["result"]["isError"], json!(true));

    // Clean EOF -> exit 0
    drop(stdin);
    let exit = child.wait().expect("wait child");
    assert!(exit.success(), "vicuna mcp serve should exit 0 on EOF, got {exit}");

    // Verify work_agent_answer received the right payload
    let calls = seen.lock().unwrap();
    let answer_call = calls.iter().find(|(c, _)| c == "work_agent_answer").expect("work_agent_answer called");
    assert_eq!(answer_call.1["turnId"], json!("turn-1"));
    assert_eq!(answer_call.1["askId"], json!("ask-42"));
    assert_eq!(answer_call.1["answer"], json!("Yes"));
}
