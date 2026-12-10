use super::*;
use std::sync::atomic::Ordering::Relaxed;

// Sanitized examples from the `agy acp` probe: run2 (allow), run3 (cancel),
// run5 (deny), run6 (streaming and usage). a2 and g1 supplied setting shapes.
const EXCHANGE: &str = include_str!("../../../tests/fixtures/acp.jsonl");
const TURN: Turn = Turn { model: None, effort: None, planning: false, suggest: None };
const WAIT: Duration = Duration::from_secs(10);

fn read(input: &mut impl BufRead) -> Value {
    loop {
        let mut line = String::new();
        assert_ne!(input.read_line(&mut line).unwrap(), 0, "client closed stdin");
        if let Ok(value) = serde_json::from_str(&line) {
            return value;
        }
    }
}

fn put(out: &mut impl Write, value: Value) {
    writeln!(out, "{value}").unwrap();
    out.flush().unwrap();
}

fn frames() -> Vec<Value> {
    EXCHANGE.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

// Runs as the child in the process tests. The test runner prints a preamble
// before the stub starts; read_frames skips lines outside the wire format.
#[test]
fn acp_fake_agent() {
    let Ok(case) = std::env::var("COLLAB_TEST_ACP_CASE") else { return };
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let samples = frames();
    let init = read(&mut stdin);
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["protocolVersion"], 1);
    if case == "before-open" {
        let gate = std::env::var_os("COLLAB_TEST_ACP_GATE").unwrap();
        let until = Instant::now() + WAIT;
        while !std::path::Path::new(&gate).exists() {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(10));
        }
    }
    let mut initialized = samples[0].clone();
    initialized["id"] = init["id"].clone();
    if case == "wrong-version" {
        initialized["result"]["protocolVersion"] = json!(9);
    }
    if case == "no-load" {
        initialized["result"]["agentCapabilities"]["loadSession"] = json!(false);
    }
    put(&mut stdout, initialized);
    if matches!(case.as_str(), "wrong-version" | "no-load") {
        let mut line = String::new();
        assert_eq!(stdin.read_line(&mut line).unwrap(), 0, "unexpected request: {line}");
        return;
    }
    let open = read(&mut stdin);
    let load = case == "load";
    assert_eq!(open["method"], if load { "session/load" } else { "session/new" });
    assert_eq!(open["params"]["additionalDirectories"], json!(["/fake/hooks"]));
    assert_eq!(open["params"]["_meta"]["fixture"], true);
    let result = if load {
        assert_eq!(open["params"]["sessionId"], "session-fake");
        put(&mut stdout, samples[2].clone()); // replay is not a new turn
        json!({})
    } else {
        samples[1]["result"].clone()
    };
    put(&mut stdout, json!({"jsonrpc": "2.0", "id": open["id"], "result": result}));
    if case == "blocked-write" {
        // Do not drain stdin. A large prompt blocks the writer, not /stop.
        thread::sleep(WAIT);
        return;
    }
    if case == "new" {
        for (method, field, value) in
            [("session/set_mode", "modeId", "manual"), ("session/set_config_option", "value", "fake-model"), ("session/set_config_option", "value", "low")]
        {
            let cfg = read(&mut stdin);
            assert_eq!(cfg["method"], method);
            assert_eq!(cfg["params"][field], value);
            put(&mut stdout, json!({"jsonrpc": "2.0", "id": cfg["id"], "result": {}}));
        }
    }
    let prompt = read(&mut stdin);
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(prompt["params"]["prompt"], json!([{"type": "text", "text": "a prompt"}]));
    if case == "exit" {
        return;
    }
    put(&mut stdout, json!({"jsonrpc": "2.0", "id": prompt["id"], "method": "client/unknown", "params": {}}));
    let unknown = read(&mut stdin);
    assert_eq!(unknown["id"], prompt["id"]);
    assert_eq!(unknown["error"]["code"], -32601);
    if matches!(case.as_str(), "new" | "load") {
        for sample in &samples[2..7] {
            put(&mut stdout, sample.clone());
        }
    } else if case == "running" {
        put(&mut stdout, samples[6].clone());
    }
    put(&mut stdout, samples[7].clone());
    if matches!(case.as_str(), "stop" | "stuck") {
        let stop = read(&mut stdin);
        assert_eq!(stop, json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "session-fake"}}));
        assert_eq!(read(&mut stdin), json!({"jsonrpc":"2.0", "id":"1", "result":{"outcome":{"outcome":"cancelled"}}}));
        if case == "stuck" {
            thread::sleep(WAIT);
        }
    } else {
        let id = if case == "deny" { "deny" } else { "allow" };
        assert_eq!(read(&mut stdin), json!({"jsonrpc":"2.0", "id":"1", "result":{"outcome":{"outcome":"selected", "optionId":id}}}));
        if case == "running" {
            // The command already has permission when the client interrupts.
            put(&mut stdout, samples[5].clone());
            assert_eq!(read(&mut stdin), json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "session-fake"}}));
        } else if matches!(case.as_str(), "new" | "load") {
            put(&mut stdout, samples[9].clone());
        }
    }
    let mut end = samples[8].clone();
    end["id"] = prompt["id"].clone();
    if matches!(case.as_str(), "stop" | "running") {
        end["result"]["stopReason"] = json!("cancelled");
    }
    put(&mut stdout, end);
}

fn launch(case: &str, permission: Permission, usage: Option<Usage>, gate: Option<&std::path::Path>) -> (Client, Receiver<(usize, AgentEvent)>) {
    let exe = std::env::current_exe().unwrap();
    let mut cmd = Command::new(exe);
    cmd.args(["--exact", "harness::acp::tests::acp_fake_agent", "--nocapture"]).env("COLLAB_TEST_ACP_CASE", case);
    if let Some(gate) = gate {
        cmd.env("COLLAB_TEST_ACP_GATE", gate);
    }
    let mut session = json!({"cwd": "/fake/work", "mcpServers": [], "additionalDirectories": ["/fake/hooks"], "_meta": {"fixture": true}});
    if matches!(case, "load" | "no-load") {
        session["sessionId"] = json!("session-fake");
    }
    let opts = Options {
        session,
        model_config: Some("model".into()),
        effort_config: Some("thought_level".into()),
        permission: Box::new(move |call| {
            assert_eq!(call["toolCallId"], "call-fake");
            match permission {
                Permission::Ask => Permission::Ask,
                Permission::AllowOnce => Permission::AllowOnce,
                Permission::Deny => Permission::Deny,
            }
        }),
        usage,
    };
    let (tx, rx) = mpsc::channel();
    (start(cmd, opts, 7, tx).unwrap(), rx)
}

fn event(rx: &Receiver<(usize, AgentEvent)>) -> AgentEvent {
    let (ix, event) = rx.recv_timeout(WAIT).unwrap();
    assert_eq!(ix, 7);
    event
}

#[test]
fn acp_opens_and_loads_without_replaying_history() {
    for case in ["new", "load"] {
        let (usage, used) = mpsc::channel();
        let (mut client, rx) = launch(case, Permission::Ask, Some(Box::new(move |v| usage.send(v.clone()).unwrap())), None);
        if case == "new" {
            client.set_mode("manual").unwrap();
            client.set_model(Some("fake-model")).unwrap();
            client.set_effort(Some("low")).unwrap();
        }
        client.send("a prompt", &TURN).unwrap();
        assert!(matches!(event(&rx), AgentEvent::Session(s) if s == "session-fake"));
        assert!(matches!(event(&rx), AgentEvent::Thinking(s) if s == "Checking."));
        assert!(matches!(event(&rx), AgentEvent::Delta(s) if s == "Hello"));
        assert!(matches!(event(&rx), AgentEvent::Delta(s) if s == " world."));
        assert!(matches!(event(&rx), AgentEvent::Context(27, None)));
        assert!(matches!(event(&rx), AgentEvent::Window(1000)));
        assert!(matches!(event(&rx), AgentEvent::Text(s) if s == "Hello world."));
        assert!(matches!(event(&rx), AgentEvent::ToolUse { id, name, .. } if id == "call-fake" && name == "write_file"));
        let AgentEvent::Ask { request_id, input, suggestions, .. } = event(&rx) else { panic!("no permission card") };
        assert!(suggestions.is_null());
        client.answer(&request_id, Answer::Allow { input: &input, suggestions: &suggestions, always: true }).unwrap();
        assert!(matches!(event(&rx), AgentEvent::ToolResult { id, is_error: false, text } if id == "call-fake" && text == "Wrote example.txt"));
        assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
        assert_eq!(used.recv_timeout(WAIT).unwrap()["thoughtTokens"], 2);
        assert!(matches!(event(&rx), AgentEvent::Exited));
        assert!(client.wait());
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn acp_ends_even_if_permission_denial_yields_no_text() {
    let (mut client, rx) = launch("deny", Permission::Deny, None, None);
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    assert!(matches!(event(&rx), AgentEvent::Exited));
    assert!(client.wait());
}

#[test]
fn acp_stops_before_open_and_while_a_tool_waits() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = tmp.path().join("open");
    let (mut client, rx) = launch("before-open", Permission::AllowOnce, None, Some(&gate));
    client.send("never sent", &TURN).unwrap();
    client.interrupt().unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: true, error, .. } if error.is_empty()));
    std::fs::write(gate, "").unwrap();
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    // The child asserts this is the first prompt. The cancelled first prompt
    // must not have leaked after the session opened.
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    assert!(matches!(event(&rx), AgentEvent::Exited));
    assert!(client.wait());

    for case in ["stop", "stuck"] {
        let (mut client, rx) = launch(case, Permission::Ask, None, None);
        client.send("a prompt", &TURN).unwrap();
        assert!(matches!(event(&rx), AgentEvent::Session(_)));
        let AgentEvent::Ask { request_id, .. } = event(&rx) else { panic!("no permission card") };
        client.interrupt().unwrap();
        assert!(matches!(event(&rx), AgentEvent::AskWithdrawn { request_id: id } if id == request_id));
        let _ = client.answer(&request_id, Answer::Deny("stale click"));
        if case == "stop" {
            assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: true, error, .. } if error.is_empty()));
        }
        assert!(matches!(event(&rx), AgentEvent::Exited));
        assert!(client.wait());
    }

    let (mut client, rx) = launch("running", Permission::AllowOnce, None, None);
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    assert!(matches!(event(&rx), AgentEvent::ToolUse { .. }));
    assert!(matches!(event(&rx), AgentEvent::Context(27, None)));
    assert!(matches!(event(&rx), AgentEvent::Window(1000)));
    client.interrupt().unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: true, error, .. } if error.is_empty()));
    assert!(matches!(event(&rx), AgentEvent::Exited));
    assert!(client.wait());
}

#[test]
fn acp_rejects_bad_handshakes_and_reports_process_exit() {
    for (case, why) in [("wrong-version", "protocol version"), ("no-load", "cannot load")] {
        let (mut client, rx) = launch(case, Permission::Ask, None, None);
        assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: true, error, .. } if error.contains(why)));
        assert!(matches!(event(&rx), AgentEvent::Exited));
        assert!(client.wait());
    }
    let (mut client, rx) = launch("exit", Permission::Ask, None, None);
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    assert!(matches!(event(&rx), AgentEvent::Exited));
    assert!(client.wait());
}

#[test]
fn acp_stop_can_end_a_process_that_does_not_read_stdin() {
    let (mut client, rx) = launch("blocked-write", Permission::Ask, None, None);
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    client.send(&"a".repeat(1024 * 1024), &TURN).unwrap();
    client.interrupt().unwrap();
    assert!(matches!(event(&rx), AgentEvent::Exited));
    assert!(client.wait());
}

#[test]
#[ignore = "Run in isolation to measure allocations"]
fn acp_update_cost() {
    let rounds: u32 = std::env::var("ACP_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
    let stream: Vec<&str> = EXCHANGE.lines().skip(2).take(5).collect();
    let mut emit = |event| {
        std::hint::black_box(event);
        true
    };
    let (writer, _rx) = mpsc::channel();
    let mut protocol = Protocol::new(
        Options { session: Value::Null, model_config: None, effort_config: None, permission: Box::new(|_| Permission::Deny), usage: None },
        writer,
        &mut emit,
    );
    protocol.session = Some("session-fake".into());
    protocol.turn = true;
    let start = Instant::now();
    let allocs = crate::ALLOCS.load(Relaxed);
    let bytes = crate::ALLOC_BYTES.load(Relaxed);
    for _ in 0..rounds {
        for line in &stream {
            let value = serde_json::from_str(std::hint::black_box(line)).unwrap();
            protocol.frame(value).unwrap();
        }
    }
    let count = f64::from(rounds) * stream.len() as f64;
    if count == 0. {
        return;
    }
    println!(
        "ACP update: {:.1} ns, {:.2} allocs, {:.2} bytes/event",
        start.elapsed().as_secs_f64() * 1e9 / count,
        (crate::ALLOCS.load(Relaxed) - allocs) as f64 / count,
        (crate::ALLOC_BYTES.load(Relaxed) - bytes) as f64 / count
    );
}
