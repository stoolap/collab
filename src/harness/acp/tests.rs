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
    let marker = std::env::var_os("COLLAB_TEST_ACP_MARKER").unwrap();
    let verified = || std::fs::write(&marker, b"verified").unwrap();
    fake_agent(&case, &verified);
    verified();
}

fn fake_agent(case: &str, verified: &impl Fn()) {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let samples = frames();
    let init = read(&mut stdin);
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["protocolVersion"], 1);
    if case == "stuck-init" {
        return stall(verified);
    }
    let mut initialized = samples[0].clone();
    initialized["id"] = init["id"].clone();
    if case == "wrong-version" {
        initialized["result"]["protocolVersion"] = json!(9);
    }
    if case == "no-load" {
        initialized["result"]["agentCapabilities"]["loadSession"] = json!(false);
    }
    if matches!(case, "wrong-version" | "no-load") {
        verified();
        put(&mut stdout, initialized);
        thread::sleep(WAIT * 2);
        panic!("client did not close after the invalid handshake");
    }
    put(&mut stdout, initialized);
    let open = read(&mut stdin);
    let load = matches!(case, "load" | "stuck-load");
    assert_eq!(open["method"], if load { "session/load" } else { "session/new" });
    assert_eq!(open["params"]["additionalDirectories"], json!(["/fake/hooks"]));
    assert_eq!(open["params"]["_meta"]["fixture"], true);
    if matches!(case, "stuck-open" | "stuck-load") {
        return stall(verified);
    }
    let result = if load {
        assert_eq!(open["params"]["sessionId"], "session-fake");
        put(&mut stdout, samples[2].clone()); // replay is not a new turn
        json!({})
    } else {
        samples[1]["result"].clone()
    };
    put(&mut stdout, json!({"jsonrpc": "2.0", "id": open["id"], "result": result}));
    if case.starts_with("compact-") {
        return fake_compact(case, &mut stdin, &mut stdout, verified);
    }
    if case == "blocked-write" {
        // Do not drain stdin. A large prompt blocks the writer, not /stop.
        return stall(verified);
    }
    if case == "stuck-setting" {
        assert_eq!(read(&mut stdin)["method"], "session/set_mode");
        return stall(verified);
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
    if matches!(case, "new" | "load") {
        for sample in &samples[2..7] {
            put(&mut stdout, sample.clone());
        }
    } else if case == "running" {
        put(&mut stdout, samples[6].clone());
    }
    put(&mut stdout, samples[7].clone());
    if matches!(case, "stop" | "stuck") {
        let stop = read(&mut stdin);
        assert_eq!(stop, json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "session-fake"}}));
        assert_eq!(read(&mut stdin), json!({"jsonrpc":"2.0", "id":"1", "result":{"outcome":{"outcome":"cancelled"}}}));
        if case == "stuck" {
            return stall(verified);
        }
    } else {
        let id = if case == "deny" { "deny" } else { "allow" };
        assert_eq!(read(&mut stdin), json!({"jsonrpc":"2.0", "id":"1", "result":{"outcome":{"outcome":"selected", "optionId":id}}}));
        if case == "running" {
            // The command already has permission when the client interrupts.
            put(&mut stdout, samples[5].clone());
            assert_eq!(read(&mut stdin), json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "session-fake"}}));
        } else if matches!(case, "new" | "load") {
            put(&mut stdout, samples[9].clone());
        }
    }
    let mut end = samples[8].clone();
    end["id"] = prompt["id"].clone();
    if matches!(case, "stop" | "running") {
        end["result"]["stopReason"] = json!("cancelled");
    }
    put(&mut stdout, end);
}

fn fake_compact(case: &str, stdin: &mut impl BufRead, stdout: &mut impl Write, verified: &impl Fn()) {
    if case == "compact-missing" {
        verified();
        // An ordinary prompt after the refused request must be the first prompt.
        let prompt = read(stdin);
        assert_eq!(prompt["params"]["prompt"][0]["text"], "still connected");
        put(stdout, json!({"jsonrpc":"2.0", "id":prompt["id"], "result":{"stopReason":"end_turn"}}));
        return;
    }
    put(
        stdout,
        json!({"jsonrpc":"2.0", "method":"session/update", "params":{
            "sessionId":"session-fake", "update":{"sessionUpdate":"available_commands_update", "availableCommands":[{"name":"compact"}]}
        }}),
    );
    // A separate turn gives the client a boundary after the advertisement.
    let prompt = read(stdin);
    assert_eq!(prompt["params"]["prompt"][0]["text"], "a prompt");
    put(stdout, json!({"jsonrpc":"2.0", "id":prompt["id"], "result":{"stopReason":"end_turn"}}));
    if case == "compact-wait" {
        assert_eq!(read(stdin)["method"], "session/set_mode");
        return stall(verified);
    }
    let prompt = read(stdin);
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(prompt["params"]["prompt"], json!([{"type":"text", "text":"/compact"}]));
    if case != "compact-queued" {
        verified();
    }
    let reason = if case == "compact-stop" {
        assert_eq!(read(stdin), json!({"jsonrpc":"2.0", "method":"session/cancel", "params":{"sessionId":"session-fake"}}));
        "cancelled"
    } else if case == "compact-refusal" {
        "refusal"
    } else {
        "end_turn"
    };
    let mut result = json!({"stopReason":reason});
    if case != "compact-no-usage" {
        result["usage"] = json!({"inputTokens":42});
    }
    put(stdout, json!({"jsonrpc":"2.0", "id":prompt["id"], "result":result}));
    if case == "compact-queued" {
        let wake = read(stdin);
        assert_eq!(wake["method"], "session/prompt");
        assert_eq!(
            wake["params"]["prompt"],
            json!([{"type":"text", "text":"Queued message.\n\nYour read, done for you (no need to call read now):\nBoard state."}])
        );
        put(stdout, json!({"jsonrpc":"2.0", "id":wake["id"], "result":{"stopReason":"end_turn"}}));
    }
}

fn stall(verified: &impl Fn()) {
    verified();
    thread::sleep(WAIT * 2);
    panic!("client did not close the unresponsive process");
}

struct Probe(tempfile::TempDir);

impl Probe {
    fn path(&self) -> std::path::PathBuf {
        self.0.path().join("verified")
    }

    fn verified(&self) -> bool {
        std::fs::read(self.path()).is_ok_and(|bytes| bytes == b"verified")
    }

    fn wait_until_verified(&self) {
        let until = Instant::now() + WAIT;
        while !self.verified() {
            assert!(Instant::now() < until, "fake agent did not verify its request");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn launch(case: &str, permission: Permission, usage: Option<Usage>) -> (Client, Receiver<(usize, AgentEvent)>, Probe) {
    let exe = std::env::current_exe().unwrap();
    let probe = Probe(tempfile::tempdir().unwrap());
    let mut cmd = Command::new(exe);
    cmd.args(["--exact", "harness::acp::tests::acp_fake_agent", "--nocapture"]).env("COLLAB_TEST_ACP_CASE", case).env("COLLAB_TEST_ACP_MARKER", probe.path());
    let mut session = json!({"cwd": "/fake/work", "mcpServers": [], "additionalDirectories": ["/fake/hooks"], "_meta": {"fixture": true}});
    if matches!(case, "load" | "no-load" | "stuck-load") {
        session["sessionId"] = json!("session-fake");
    }
    let opts = Options {
        session,
        model_config: Some("model".into()),
        effort_config: Some("thought_level".into()),
        permission: Box::new(move |call| {
            assert_eq!(call["toolCallId"], "call-fake");
            match &permission {
                Permission::Ask => Permission::Ask,
                Permission::AskGroupCommands => Permission::AskGroupCommands,
                Permission::AskRule(rule) => Permission::AskRule(rule.clone()),
                Permission::AllowOnce => Permission::AllowOnce,
                Permission::Deny => Permission::Deny,
            }
        }),
        usage,
    };
    let (tx, rx) = mpsc::channel();
    (start(cmd, opts, 7, tx).unwrap(), rx, probe)
}

fn event(rx: &Receiver<(usize, AgentEvent)>) -> AgentEvent {
    let (ix, event) = rx.recv_timeout(WAIT).unwrap();
    assert_eq!(ix, 7);
    event
}

fn exited(mut client: Client, rx: Receiver<(usize, AgentEvent)>, probe: Probe) {
    assert!(matches!(event(&rx), AgentEvent::Exited));
    assert!(client.wait());
    assert!(probe.verified(), "fake agent did not pass its last wire assertion");
    assert!(rx.try_recv().is_err());
}

#[test]
fn acp_manual_compaction_uses_the_advertised_command_and_accounts_for_usage() {
    for case in ["compact-ok", "compact-no-usage", "compact-refusal", "compact-stop"] {
        let (usage, used) = mpsc::channel();
        let (mut client, rx, probe) = launch(case, Permission::Deny, Some(Box::new(move |v| usage.send(v.clone()).unwrap())));
        assert!(matches!(event(&rx), AgentEvent::Session(_)));
        client.send("a prompt", &TURN).unwrap();
        assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
        client.compact().unwrap();
        probe.wait_until_verified();
        if case == "compact-stop" {
            client.interrupt().unwrap();
        }
        let success = matches!(case, "compact-ok" | "compact-no-usage");
        if success {
            assert!(matches!(event(&rx), AgentEvent::Compacted { auto: false, before: 0, after: 0 }));
        }
        assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error, .. } if is_error != success));
        if case != "compact-no-usage" {
            assert_eq!(used.recv_timeout(WAIT).unwrap()["inputTokens"], 42);
        }
        assert!(used.try_recv().is_err());
        exited(client, rx, probe);
    }
}

#[test]
fn acp_does_not_send_an_unadvertised_or_stopped_compaction() {
    let (mut client, rx, probe) = launch("compact-missing", Permission::Deny, None);
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    client.compact().unwrap();
    assert!(matches!(event(&rx), AgentEvent::CompactUnavailable));
    client.send("still connected", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    exited(client, rx, probe);

    let (mut client, rx, probe) = launch("compact-wait", Permission::Deny, None);
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    client.set_mode("plan").unwrap();
    probe.wait_until_verified();
    client.compact().unwrap();
    client.interrupt().unwrap();
    exited(client, rx, probe);
}

#[test]
fn stop_cancels_collabs_own_running_acp_compaction() {
    use crate::runtime::agents::Agent;
    let (mut client, rx, probe) = launch("compact-stop", Permission::Deny, None);
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    let mut member = Agent::new("gemini", probe.0.path().into(), None, None);
    member.harness = crate::harness::Kind::Antigravity;
    member.run_on(Box::new(client));
    member.status = crate::runtime::agents::Status::Idle;
    member.compact_automatically().unwrap();
    assert!(member.compacting && member.compact_auto);
    probe.wait_until_verified();
    member.interrupt().unwrap();
    // cancelled: no compaction said, the turn ends as stopped
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: true, .. }));
    member.on_turn_end(0., 0);
    member.flush(0, || None).unwrap();
    assert!(!member.compacting);
    assert!(matches!(event(&rx), AgentEvent::Exited));
    member.on_exit();
    assert!(probe.verified());
}

#[test]
fn a_queued_acp_compaction_and_the_group_wake_use_separate_prompts() {
    use crate::runtime::agents::Agent;
    let (mut client, rx, probe) = launch("compact-queued", Permission::Deny, None);
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    client.send("a prompt", &TURN).unwrap();
    let mut member = Agent::new("gemini", probe.0.path().into(), None, None);
    member.harness = crate::harness::Kind::Antigravity;
    member.run_on(Box::new(client));
    member.works();
    member.queue.push((5, "Queued message:\nDetails.".into()));
    member.compact().unwrap();
    member.flush(0, || panic!("still in its turn")).unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    member.on_turn_end(0., 0);
    member.flush(0, || panic!("compaction goes before the group read")).unwrap();
    assert!(matches!(event(&rx), AgentEvent::Compacted { .. }));
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    member.on_turn_end(0., 0);
    member.flush(0, || Some("Board state.".into())).unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    assert!(matches!(event(&rx), AgentEvent::Exited));
    member.on_exit();
    assert!(probe.verified());
}

#[test]
fn acp_opens_and_loads_without_replaying_history() {
    for case in ["new", "load"] {
        let (usage, used) = mpsc::channel();
        let (mut client, rx, probe) = launch(case, Permission::Ask, Some(Box::new(move |v| usage.send(v.clone()).unwrap())));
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
        exited(client, rx, probe);
    }
}

#[test]
fn acp_ends_even_if_permission_denial_yields_no_text() {
    let (mut client, rx, probe) = launch("deny", Permission::Deny, None);
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: false, .. }));
    exited(client, rx, probe);
}

#[test]
fn acp_stops_unresponsive_setup_even_without_a_prompt() {
    for case in ["stuck-init", "stuck-open", "stuck-load", "stuck-setting"] {
        let (mut client, rx, probe) = launch(case, Permission::Ask, None);
        if case == "stuck-setting" {
            client.set_mode("manual").unwrap();
            assert!(matches!(event(&rx), AgentEvent::Session(_)));
        }
        probe.wait_until_verified();
        if case != "stuck-init" {
            client.send("never sent", &TURN).unwrap();
        }
        client.interrupt().unwrap();
        exited(client, rx, probe);
    }
}

#[test]
fn acp_stops_setup_without_writing_a_prompt_after_a_late_reply() {
    let samples = frames();
    for setup in ["initialize", "session/new", "session/load", "session/set_mode"] {
        let mut session = json!({"cwd": "/fake/work", "mcpServers": []});
        if setup == "session/load" {
            session["sessionId"] = json!("session-fake");
        }
        let opts = Options { session, model_config: None, effort_config: None, permission: Box::new(|_| Permission::Deny), usage: None };
        let (incoming, input) = mpsc::channel();
        let (output, wire) = mpsc::channel();
        let mut expected = vec!["initialize"];
        let mut late = samples[0].clone();
        if setup != "initialize" {
            incoming.send(Input::Frame(samples[0].clone())).unwrap();
            expected.push(if setup == "session/load" { "session/load" } else { "session/new" });
            late = samples[1].clone();
        }
        if setup == "session/set_mode" {
            incoming.send(Input::Frame(samples[1].clone())).unwrap();
            incoming.send(Input::Setting(Setting::Mode("manual".into()))).unwrap();
            expected.push("session/set_mode");
            late = json!({"jsonrpc": "2.0", "id": 3, "result": {}});
        }
        incoming.send(Input::Prompt(Prompt::Text("never sent".into()))).unwrap();
        incoming.send(Input::Stop).unwrap();
        incoming.send(Input::Frame(late)).unwrap();
        drop(incoming);
        Protocol::new(opts, output, &mut |_| true).run(input, None).unwrap();
        let messages: Vec<_> = wire.into_iter().collect();
        assert_eq!(messages.iter().map(|msg| msg["method"].as_str().unwrap()).collect::<Vec<_>>(), expected);
    }
}

#[test]
fn acp_probe_timeout_does_not_send_a_waiting_turn() {
    let (_incoming, input) = mpsc::channel();
    let (output, wire) = mpsc::channel();
    let opts = Options { session: Value::Null, model_config: None, effort_config: None, permission: Box::new(|_| Permission::Deny), usage: None };
    let mut no_events = |_| panic!("a startup timeout must not emit a session or turn");
    let mut protocol = Protocol::new(opts, output, &mut no_events);
    protocol.session = Some("session-fake".into());
    protocol.prompt = Some(Prompt::Text("not sent".into()));
    protocol.prompt(Request::Probe, "probe only".into()).unwrap();
    protocol.deadline = Some(Instant::now());
    assert_eq!(protocol.read(input).unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(wire.try_recv().unwrap()["params"]["prompt"][0]["text"], "probe only");
    assert!(wire.try_recv().is_err());
}

#[test]
fn acp_plan_setting_timeout_does_not_send_the_waiting_prompt() {
    let (_incoming, input) = mpsc::channel();
    let (output, wire) = mpsc::channel();
    let opts = Options { session: Value::Null, model_config: None, effort_config: None, permission: Box::new(|_| Permission::Deny), usage: None };
    let mut no_events = |_| panic!("the provider did not accept the mode");
    let mut protocol = Protocol::new(opts, output, &mut no_events);
    protocol.session = Some("session-fake".into());
    protocol.prompt = Some(Prompt::Text("not sent".into()));
    protocol.setting(Setting::Mode("plan".into())).unwrap();
    protocol.deadline = Some(Instant::now());
    assert_eq!(protocol.read(input).unwrap_err().kind(), io::ErrorKind::TimedOut);
    let mode = wire.try_recv().unwrap();
    assert_eq!(mode["method"], "session/set_mode");
    assert_eq!(mode["params"]["modeId"], "plan");
    assert!(wire.try_recv().is_err());
}

#[test]
fn acp_stops_while_a_tool_waits_or_runs() {
    for case in ["stop", "stuck"] {
        let (mut client, rx, probe) = launch(case, Permission::Ask, None);
        client.send("a prompt", &TURN).unwrap();
        assert!(matches!(event(&rx), AgentEvent::Session(_)));
        let AgentEvent::Ask { request_id, .. } = event(&rx) else { panic!("no permission card") };
        client.interrupt().unwrap();
        assert!(matches!(event(&rx), AgentEvent::AskWithdrawn { request_id: id } if id == request_id));
        let _ = client.answer(&request_id, Answer::Deny("stale click"));
        if case == "stop" {
            assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: true, error, .. } if error.is_empty()));
        }
        exited(client, rx, probe);
    }

    let (mut client, rx, probe) = launch("running", Permission::AllowOnce, None);
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    assert!(matches!(event(&rx), AgentEvent::ToolUse { .. }));
    assert!(matches!(event(&rx), AgentEvent::Context(27, None)));
    assert!(matches!(event(&rx), AgentEvent::Window(1000)));
    client.interrupt().unwrap();
    assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: true, error, .. } if error.is_empty()));
    exited(client, rx, probe);
}

#[test]
fn acp_rejects_bad_handshakes_and_reports_process_exit() {
    for (case, why) in [("wrong-version", "protocol version"), ("no-load", "cannot load")] {
        let (client, rx, probe) = launch(case, Permission::Ask, None);
        assert!(matches!(event(&rx), AgentEvent::TurnEnd { is_error: true, error, .. } if error.contains(why)));
        exited(client, rx, probe);
    }
    let (mut client, rx, probe) = launch("exit", Permission::Ask, None);
    client.send("a prompt", &TURN).unwrap();
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    exited(client, rx, probe);
}

#[test]
fn acp_stop_can_end_a_process_that_does_not_read_stdin() {
    let (mut client, rx, probe) = launch("blocked-write", Permission::Ask, None);
    assert!(matches!(event(&rx), AgentEvent::Session(_)));
    client.send(&"a".repeat(1024 * 1024), &TURN).unwrap();
    client.interrupt().unwrap();
    exited(client, rx, probe);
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
