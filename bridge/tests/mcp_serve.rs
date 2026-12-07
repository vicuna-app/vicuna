// End-to-end stdio tests for `vicuna mcp serve`: spawns the real `vicuna` binary
// pointed at an in-process mock `/invoke` + `/poll` HTTP server and drives
// JSON-RPC 2.0 over stdin/stdout pipes.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

struct MockState {
    seen: Mutex<Vec<(String, Value)>>,
    readers_opened: AtomicUsize,
    // Controls `sess-wait`: "running" -> flips to "idle" after first poll.
    wait_polls: AtomicUsize,
    // Controls `sess-ask`: flips pendingAsk on after first poll.
    ask_polls: AtomicUsize,
    // Controls `sess-gone`: `/poll/` returns `gone: true`, `get` clears `running` on 2nd call.
    gone_polls: AtomicUsize,
    gone_gets: AtomicUsize,
}

fn start_mock_server() -> (u16, Arc<MockState>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(MockState {
        seen: Mutex::new(Vec::new()),
        readers_opened: AtomicUsize::new(0),
        wait_polls: AtomicUsize::new(0),
        ask_polls: AtomicUsize::new(0),
        gone_polls: AtomicUsize::new(0),
        gone_gets: AtomicUsize::new(0),
    });
    let state_bg = state.clone();

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let state = state_bg.clone();
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    return;
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("").to_string();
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
                if content_len > 0 {
                    std::io::Read::read_exact(&mut reader, &mut body).ok();
                }

                let (status, resp_body) = if !auth_ok {
                    ("401 Unauthorized", json!({"ok": false, "error": "unauthorized"}))
                } else if path.starts_with("/poll/") {
                    if path.contains("ch-wait~r1") {
                        state.wait_polls.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(50));
                        ("200 OK", json!({ "events": [{ "type": "done" }] }))
                    } else if path.contains("ch-ask~r1") {
                        state.ask_polls.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(50));
                        ("200 OK", json!({ "events": [{ "type": "askrequest" }] }))
                    } else if path.contains("ch-timeout~r1") {
                        thread::sleep(Duration::from_millis(250));
                        ("200 OK", json!({ "events": [] }))
                    } else if path.contains("ch-gone~r1") {
                        state.gone_polls.fetch_add(1, Ordering::SeqCst);
                        ("200 OK", json!({ "events": [], "gone": true }))
                    } else if path.contains("ch-slow~r1") {
                        // Long poll for concurrency/cancel test
                        thread::sleep(Duration::from_secs(5));
                        ("200 OK", json!({ "events": [] }))
                    } else {
                        ("200 OK", json!({ "events": [] }))
                    }
                } else {
                    let req: Value = serde_json::from_slice(&body).unwrap_or_default();
                    let cmd = req["cmd"].as_str().unwrap_or("").to_string();
                    let args = req["args"].clone();
                    state.seen.lock().unwrap().push((cmd.clone(), args.clone()));
                    if cmd == "work_agent_attach" && args.get("peek").and_then(Value::as_bool) != Some(true) {
                        state.readers_opened.fetch_add(1, Ordering::SeqCst);
                    }
                    let result: Result<Value, String> = match (cmd.as_str(), args["action"].as_str()) {
                        ("cli_session", Some("list")) => Ok(json!([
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
                        ])),
                        ("cli_session", Some("get")) => {
                            let id = args["id"].as_str().unwrap_or("");
                            match id {
                                "ambig" => Err("ambiguous session id prefix `ambig`".into()),
                                "missing" => Err("no session matching `missing`".into()),
                                "sess-idle" => Ok(json!({
                                    "id": "sess-idle",
                                    "title": "Idle session",
                                    "workspace": "/tmp/app",
                                    "mode": "work",
                                    "engine": "claude",
                                    "running": false,
                                    "archived": false,
                                    "messages": []
                                })),
                                "sess-no-ask" => Ok(json!({
                                    "id": "sess-no-ask",
                                    "title": "Running no ask",
                                    "workspace": "/tmp/app",
                                    "mode": "work",
                                    "engine": "claude",
                                    "running": true,
                                    "archived": false,
                                    "messages": []
                                })),
                                "sess-wait" => {
                                    let done = state.wait_polls.load(Ordering::SeqCst) > 0;
                                    Ok(json!({
                                        "id": "sess-wait",
                                        "title": "Wait settle",
                                        "workspace": "/tmp/app",
                                        "mode": "work",
                                        "engine": "claude",
                                        "running": !done,
                                        "archived": false,
                                        "messages": if done {
                                            json!([{ "role": "assistant", "content": "Settled reply." }])
                                        } else {
                                            json!([])
                                        }
                                    }))
                                }
                                "sess-ask" => Ok(json!({
                                    "id": "sess-ask",
                                    "title": "Wait ask",
                                    "workspace": "/tmp/app",
                                    "mode": "work",
                                    "engine": "claude",
                                    "running": true,
                                    "archived": false,
                                    "messages": []
                                })),
                                "sess-gone" => {
                                    let n = state.gone_gets.fetch_add(1, Ordering::SeqCst);
                                    let done = n >= 1;
                                    Ok(json!({
                                        "id": "sess-gone",
                                        "title": "Gone reader",
                                        "workspace": "/tmp/app",
                                        "mode": "work",
                                        "engine": "claude",
                                        "running": !done,
                                        "archived": false,
                                        "messages": if done {
                                            json!([{ "role": "assistant", "content": "Finished after gone." }])
                                        } else {
                                            json!([])
                                        }
                                    }))
                                }
                                "sess-timeout" | "sess-slow" => Ok(json!({
                                    "id": id,
                                    "title": "Slow turn",
                                    "workspace": "/tmp/app",
                                    "mode": "work",
                                    "engine": "claude",
                                    "running": true,
                                    "archived": false,
                                    "messages": [{ "role": "assistant", "content": "Still working..." }]
                                })),
                                "sess-paged" => Ok(json!({
                                    "id": "sess-paged",
                                    "title": "Paged",
                                    "workspace": "/tmp/app",
                                    "mode": "work",
                                    "engine": "claude",
                                    "running": false,
                                    "archived": false,
                                    "messages": [
                                        { "role": "user", "content": "USER_START_0123456789_USER_END" },
                                        { "role": "assistant", "content": "ASST_START_0123456789_ASST_END" },
                                        { "role": "user", "content": "Third message" }
                                    ]
                                })),
                                _ => Ok(json!({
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
                                })),
                            }
                        }
                        ("cli_session", Some("create")) => Ok(json!({
                            "id": "sess-new",
                            "title": args["title"].as_str().unwrap_or("New"),
                            "workspace": args["workspace"],
                            "mode": "work",
                            "engine": args["engine"].as_str().unwrap_or("claude"),
                            "running": true,
                            "archived": false
                        })),
                        ("cli_session", Some("send")) => {
                            let id = args["id"].as_str().unwrap_or("sess-1111");
                            Ok(json!({ "id": id, "queued": false, "turnId": "turn-1" }))
                        }
                        ("cli_session", Some("stop")) => Ok(json!({
                            "id": args["id"],
                            "stopped": true
                        })),
                        ("server_search_chats", _) => Ok(json!([
                            { "id": "sess-1111", "title": "Fix login bug", "snippet": "All tests pass." }
                        ])),
                        ("work_agent_attach", _) => {
                            let sid = args["sessionId"].as_str().unwrap_or("");
                            match sid {
                                "sess-idle" => Ok(Value::Null),
                                "sess-no-ask" => Ok(json!({
                                    "turnId": "turn-no-ask",
                                    "channel": "ch-no-ask",
                                    "snapshot": { "pendingAsk": null, "messages": [] }
                                })),
                                "sess-wait" => {
                                    let done = state.wait_polls.load(Ordering::SeqCst) > 0;
                                    if done {
                                        Ok(Value::Null)
                                    } else {
                                        Ok(json!({
                                            "turnId": "turn-wait",
                                            "channel": "ch-wait~r1",
                                            "snapshot": { "pendingAsk": null, "messages": [] }
                                        }))
                                    }
                                }
                                "sess-ask" => {
                                    let asked = state.ask_polls.load(Ordering::SeqCst) > 0;
                                    Ok(json!({
                                        "turnId": "turn-ask",
                                        "channel": "ch-ask~r1",
                                        "snapshot": {
                                            "pendingAsk": if asked {
                                                json!({ "askId": "ask-99", "question": "Proceed?", "options": ["Yes", "No"] })
                                            } else {
                                                Value::Null
                                            },
                                            "messages": [{ "role": "assistant", "content": "Need input." }]
                                        }
                                    }))
                                }
                                "sess-gone" => Ok(json!({
                                    "turnId": "turn-gone",
                                    "channel": "ch-gone~r1",
                                    "snapshot": { "pendingAsk": null, "messages": [] }
                                })),
                                "sess-timeout" => Ok(json!({
                                    "turnId": "turn-timeout",
                                    "channel": "ch-timeout~r1",
                                    "snapshot": { "pendingAsk": null, "messages": [] }
                                })),
                                "sess-slow" => Ok(json!({
                                    "turnId": "turn-slow",
                                    "channel": "ch-slow~r1",
                                    "snapshot": { "pendingAsk": null, "messages": [] }
                                })),
                                _ => Ok(json!({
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
                                })),
                            }
                        }
                        ("work_agent_answer", _) => Ok(json!(true)),
                        _ => Ok(json!({})),
                    };
                    match result {
                        Ok(data) => ("200 OK", json!({ "ok": true, "data": data })),
                        Err(err) => ("200 OK", json!({ "ok": false, "error": err })),
                    }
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

    (port, state)
}

fn spawn_mcp(port: u16) -> (std::process::Child, ChildStdin, BufReader<ChildStdout>) {
    let server_url = format!("http://127.0.0.1:{port}#test-tok");
    let mut child = Command::new(env!("CARGO_BIN_EXE_vicuna"))
        .args(["mcp", "serve", "--server", &server_url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn vicuna mcp serve");
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    (child, stdin, stdout)
}

fn rpc(stdin: &mut ChildStdin, stdout: &mut BufReader<ChildStdout>, msg: Value) -> Value {
    writeln!(stdin, "{}", msg).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    serde_json::from_str(&line).expect("valid json-rpc response")
}

#[test]
fn stdio_mcp_roundtrip_and_edge_cases() {
    let (port, state) = start_mock_server();
    let (mut child, mut stdin, mut stdout) = spawn_mcp(port);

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
    assert!(search["result"]["content"][0]["text"].as_str().unwrap().contains("sess-1111"));

    // 5. read_session collapses tool HTML in plain mode + pagination & head/tail truncation
    let read = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": { "name": "read_session", "arguments": { "session_id": "sess-1111" } }
    }));
    let read_data: Value = serde_json::from_str(read["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let assistant_msg = read_data["messages"][1]["content"].as_str().unwrap();
    assert!(assistant_msg.contains("▸ bash — npm test"), "got: {assistant_msg}");
    assert!(assistant_msg.contains("All tests pass."));
    assert!(!assistant_msg.contains("<details"));
    assert_eq!(read_data["has_more"], json!(false));

    let paged = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 40,
        "method": "tools/call",
        "params": {
            "name": "read_session",
            "arguments": { "session_id": "sess-paged", "offset": 0, "limit": 2, "tail": true, "max_chars_per_message": 12 }
        }
    }));
    let paged_data: Value = serde_json::from_str(paged["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(paged_data["has_more"], json!(true));
    assert_eq!(paged_data["next_offset"], json!(2));
    // User prompt keeps head even when tail=true; assistant keeps tail.
    assert!(paged_data["messages"][0]["content"].as_str().unwrap().starts_with("USER_START_0"));
    assert!(paged_data["messages"][1]["content"].as_str().unwrap().ends_with("789_ASST_END"));

    // 6. Ambiguous / missing session prefix surfaces as isError
    let ambig = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 41,
        "method": "tools/call",
        "params": { "name": "session_status", "arguments": { "session_id": "ambig" } }
    }));
    assert_eq!(ambig["result"]["isError"], json!(true));
    assert!(ambig["result"]["content"][0]["text"].as_str().unwrap().contains("ambiguous"));

    let missing = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "tools/call",
        "params": { "name": "read_session", "arguments": { "session_id": "missing" } }
    }));
    assert_eq!(missing["result"]["isError"], json!(true));

    // 7. session_status uses peek=true (0 readers opened!)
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

    // 8. answer_question edge cases: no live turn, no pending question, mismatched ask_id, matching ask_id
    let no_turn = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 70,
        "method": "tools/call",
        "params": { "name": "answer_question", "arguments": { "session_id": "sess-idle", "answer": "Yes" } }
    }));
    assert_eq!(no_turn["result"]["isError"], json!(true));
    assert!(no_turn["result"]["content"][0]["text"].as_str().unwrap().contains("no live turn"));

    let no_ask = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 71,
        "method": "tools/call",
        "params": { "name": "answer_question", "arguments": { "session_id": "sess-no-ask", "answer": "Yes" } }
    }));
    assert_eq!(no_ask["result"]["isError"], json!(true));
    assert!(no_ask["result"]["content"][0]["text"].as_str().unwrap().contains("not waiting on a question"));

    let mismatch = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 72,
        "method": "tools/call",
        "params": { "name": "answer_question", "arguments": { "session_id": "sess-1111", "answer": "Yes", "ask_id": "ask-old" } }
    }));
    assert_eq!(mismatch["result"]["isError"], json!(true));
    assert!(mismatch["result"]["content"][0]["text"].as_str().unwrap().contains("ask-42"));

    let ans = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 73,
        "method": "tools/call",
        "params": { "name": "answer_question", "arguments": { "session_id": "sess-1111", "answer": "Yes", "ask_id": "ask-42" } }
    }));
    assert_eq!(ans["result"]["isError"], json!(false));

    // None of session_status / answer_question should have opened a reader queue!
    assert_eq!(state.readers_opened.load(Ordering::SeqCst), 0);

    // 9. unknown tool returns isError: true
    let unk = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": { "name": "does_not_exist", "arguments": {} }
    }));
    assert_eq!(unk["result"]["isError"], json!(true));

    drop(stdin);
    let exit = child.wait().expect("wait child");
    assert!(exit.success(), "vicuna mcp serve should exit 0 on EOF, got {exit}");

    let calls = state.seen.lock().unwrap();
    let answer_call = calls.iter().find(|(c, _)| c == "work_agent_answer").expect("work_agent_answer called");
    assert_eq!(answer_call.1["turnId"], json!("turn-1"));
    assert_eq!(answer_call.1["askId"], json!("ask-42"));
    assert_eq!(answer_call.1["answer"], json!("Yes"));
}

#[test]
fn wait_settle_ask_and_timeout_open_at_most_one_reader_each() {
    let (port, state) = start_mock_server();
    let (mut child, mut stdin, mut stdout) = spawn_mcp(port);

    // 1. Settle path
    let settled = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "send_message", "arguments": { "session_id": "sess-wait", "message": "go", "wait": true, "timeout_seconds": 5 } }
    }));
    assert_eq!(settled["result"]["isError"], json!(false));
    let settled_data: Value = serde_json::from_str(settled["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(settled_data["status"], json!("idle"));
    assert_eq!(settled_data["timed_out"], json!(false));
    assert_eq!(settled_data["reply"], json!("Settled reply."));
    assert_eq!(state.readers_opened.load(Ordering::SeqCst), 1, "settle wait must open at most 1 reader");

    // 2. Ask path
    let asked = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "send_message", "arguments": { "session_id": "sess-ask", "message": "go", "wait": true, "timeout_seconds": 5 } }
    }));
    assert_eq!(asked["result"]["isError"], json!(false));
    let asked_data: Value = serde_json::from_str(asked["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(asked_data["waiting_on_question"], json!(true));
    assert_eq!(asked_data["pending_ask"]["askId"], json!("ask-99"));
    assert_eq!(asked_data["timed_out"], json!(false));
    assert_eq!(state.readers_opened.load(Ordering::SeqCst), 2, "ask wait must open at most 1 reader");

    // 3. Timeout path
    let timed = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "send_message", "arguments": { "session_id": "sess-timeout", "message": "go", "wait": true, "timeout_seconds": 1 } }
    }));
    assert_eq!(timed["result"]["isError"], json!(false));
    let timed_data: Value = serde_json::from_str(timed["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(timed_data["status"], json!("running"));
    assert_eq!(timed_data["timed_out"], json!(true));
    assert_eq!(state.readers_opened.load(Ordering::SeqCst), 3, "timeout wait must open at most 1 reader");

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn wait_handles_gone_reader_without_spinning_poll() {
    let (port, state) = start_mock_server();
    let (mut child, mut stdin, mut stdout) = spawn_mcp(port);

    let res = rpc(&mut stdin, &mut stdout, json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "send_message", "arguments": { "session_id": "sess-gone", "message": "go", "wait": true, "timeout_seconds": 5 } }
    }));
    assert_eq!(res["result"]["isError"], json!(false));
    let data: Value = serde_json::from_str(res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(data["status"], json!("idle"));
    assert_eq!(data["timed_out"], json!(false));
    assert_eq!(data["reply"], json!("Finished after gone."));
    assert_eq!(state.gone_polls.load(Ordering::SeqCst), 1, "must not spin /poll/ after gone: true");
    assert_eq!(state.readers_opened.load(Ordering::SeqCst), 1, "must open at most 1 reader");

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn concurrent_ping_and_cancellation_do_not_block_on_slow_wait() {
    let (port, _state) = start_mock_server();
    let (mut child, mut stdin, mut stdout) = spawn_mcp(port);

    // Start a slow wait (5s poll) without waiting for its reply yet.
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 100,
            "method": "tools/call",
            "params": { "name": "send_message", "arguments": { "session_id": "sess-slow", "message": "slow", "wait": true, "timeout_seconds": 10 } }
        })
    )
    .unwrap();
    // Immediately send ping — it must reply right away instead of blocking behind id=100!
    writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "id": 101, "method": "ping" })).unwrap();
    stdin.flush().unwrap();

    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let ping_resp: Value = serde_json::from_str(&line).expect("ping reply");
    assert_eq!(ping_resp["id"], json!(101), "ping should reply before slow wait finishes");
    assert_eq!(ping_resp["result"], json!({}));

    // Cancel id=100 and close stdin — process should exit promptly without replying to id=100.
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 100 } })
    )
    .unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let start = std::time::Instant::now();
    let mut extra = String::new();
    let bytes = stdout.read_line(&mut extra).unwrap();
    assert_eq!(bytes, 0, "cancelled request must not send a reply, got: {extra}");
    let exit = child.wait().unwrap();
    assert!(exit.success());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "cancellation should abort slow wait promptly (took {:?})",
        start.elapsed()
    );
}
