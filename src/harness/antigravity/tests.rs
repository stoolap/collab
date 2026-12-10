#[cfg(unix)]
use std::{
    io::{BufRead, Write},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};

use super::*;
use crate::harness::Kind;
#[cfg(unix)]
use crate::harness::{Answer, Turn};
#[cfg(unix)]
use crate::platform::paths::Paths;

#[cfg(unix)]
const WAIT: Duration = Duration::from_secs(10);
#[cfg(unix)]
const TURN: Turn = Turn { model: None, effort: None, planning: false, suggest: None };
#[cfg(unix)]
const SESSION: &str = "session-fixture";

#[cfg(unix)]
const READ_PERMISSION: &str = include_str!("../../../tests/fixtures/agy-read-permission.json");

fn rule_call(cwd: &Path, tool: &str, args: Value) -> Value {
    json!({"hookEventName":"PreToolUse", "cwd":cwd, "toolCall":{"name":tool,"args":args}})
}

#[test]
fn antigravity_policy_checks_the_same_write_and_command_on_both_paths() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    let hook = |call: &Value| super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &call.to_string());
    for (tool, args, action) in [
        ("write_file", json!({"Path":"mine.txt","Content":"a"}), "allow"),
        ("edit_file", json!({"Path":"../bob/a.txt"}), "deny"),
        ("write_file", json!({"Path":"../../check","Content":"x"}), "force_ask"),
        ("write_file", json!({"Content":"no path"}), "deny"),
        ("run_command", json!({"CommandLine":"echo x > a.txt"}), "deny"),
        ("run_command", json!({"CommandLine":"git status", "Cwd":22}), "deny"),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"board","Arguments":{}}), "allow"),
        ("call_mcp_tool", json!({"ServerName":"outside","ToolName":"board","Arguments":{}}), "force_ask"),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"move_lines","Arguments":{}}), "deny"),
        ("invoke_subagent", json!({"Prompt":"work", "Role":"writer"}), "deny"),
        ("run_workflow", json!({}), "deny"),
        ("swarm", json!({}), "deny"),
    ] {
        let call = rule_call(&cwd, tool, args);
        assert_eq!(hook(&call)["decision"], action, "{tool}");
        let decision = hooks::permission(data, "alice", &cwd, &call["toolCall"]);
        assert!(
            matches!(
                (action, decision),
                ("allow", acp::Permission::AllowOnce | acp::Permission::Ask) | ("deny", acp::Permission::Deny) | ("force_ask", acp::Permission::AskRule(_))
            ),
            "{tool}"
        );
    }
    let mut call = rule_call(&cwd, "write_file", json!({"Path":"mine.txt"}));
    call["toolCall"]["rawInput"] = json!({"Path":"../bob/a.txt"});
    assert_eq!(hook(&call)["decision"], "deny");
    assert!(matches!(hooks::permission(data, "alice", &cwd, &call["toolCall"]), acp::Permission::Deny));
    assert_eq!(Kind::of(Some("google/gemini")), Kind::Antigravity);
}

#[test]
fn antigravity_read_file_checks_the_group_rule_in_both_layers() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join(crate::rules::FILE), r#"Read | "file_path":"blocked.txt" | Do not read this file"#).unwrap();
    for (path, allowed) in [("src/lib.rs", true), ("blocked.txt", false)] {
        let args = json!({"Path": path});
        let event = rule_call(&cwd, "read_file", args.clone());
        let output = super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &event.to_string());
        assert_eq!(output["decision"], if allowed { "allow" } else { "deny" }, "{path}");
        let call = json!({"name":"read_file", "rawInput":args});
        let permission = hooks::permission(data, "alice", &cwd, &call);
        assert!(matches!((allowed, permission), (true, acp::Permission::AllowOnce) | (false, acp::Permission::Deny)), "{path}");
    }
    let permit = |call| hooks::permission(data, "alice", &cwd, &call);
    assert!(matches!(permit(json!({"name":"read_file", "title":"File ok.txt", "rawInput":{}})), acp::Permission::Deny));
    assert!(matches!(permit(json!({"name":"read_file", "args":{"Path":"blocked.txt"}, "rawInput":{"Path":"ok.txt"}})), acp::Permission::Deny));
    assert!(matches!(permit(json!({"name":"list_directory", "rawInput":{"DirectoryPath":"."}})), acp::Permission::Ask));
    let unknown = rule_call(&cwd, "unrecorded_tool", json!({"Path":"ok.txt"}));
    assert!(matches!(permit(unknown["toolCall"].clone()), acp::Permission::Ask));
    assert_eq!(super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &unknown.to_string())["decision"], "deny");
}

#[test]
fn antigravity_auto_reads_only_plain_commands_in_the_member_root() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(data.join("worktrees/bob")).unwrap();
    let permit = |command| hooks::permission(data, "alice", &cwd, &json!({"name":"run_command", "rawInput":{"CommandLine":command}}));
    for command in ["ls -la && pwd", "ls", "pwd"] {
        assert!(matches!(permit(command), acp::Permission::AllowOnce), "{command}");
    }
    for command in [
        "git diff --ext-diff",
        "git show --textconv",
        "git --paginate log",
        "git -c core.fsmonitor=helper status",
        "git -C ../bob status",
        "ls -la && git status && git log -n 5 --oneline",
        "git diff",
        "git diff --cached --no-ext-diff --no-textconv",
        "git diff --no-ext-diff --no-textconv",
        "git show --no-ext-diff --no-textconv",
        "git log -n 5 --oneline",
        "git add file",
        "ls\npwd",
        "ls; pwd",
        "ls && ",
        "ls $WORDS",
        "./ls",
    ] {
        assert!(matches!(permit(command), acp::Permission::AskGroupCommands), "{command}");
    }
    let other_dir = |command| hooks::permission(data, "alice", &cwd, &json!({"name":"run_command", "rawInput":{"CommandLine":command, "Cwd":"../bob"}}));
    assert!(matches!(other_dir("ls"), acp::Permission::AskGroupCommands));
    assert!(matches!(other_dir("echo x > a.txt"), acp::Permission::Deny));
    std::fs::write(data.join(crate::rules::FILE), "Bash | pwd | Do not use pwd\n").unwrap();
    assert!(matches!(permit("ls && pwd"), acp::Permission::Deny));
}

#[test]
fn group_command_approval_leaves_both_rules_layers_in_place() {
    use crate::runtime::agents;

    let tmp = tempfile::tempdir().unwrap();
    let paths = crate::platform::paths::Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let data = &paths.data;
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::create_dir_all(data.join("worktrees/bob")).unwrap();
    agents::allow_antigravity_commands(&paths).unwrap();
    let saved = data.join(agents::ALLOWED);
    let keep = std::fs::read_to_string(&saved).unwrap();
    let call = |tool, args| rule_call(&cwd, tool, args);
    let hook = |event: &Value| super::hook(data, "alice", &cwd, Path::new("unused"), "unused", &event.to_string());
    let permission = |event: &Value| hooks::permission(data, "alice", &cwd, &event["toolCall"]);
    for name in ["write_file", "edit_file"] {
        let event = call(name, json!({"Path":"../../allowed", "Content":"collab:antigravity:run_command"}));
        assert_eq!(hook(&event)["decision"], "force_ask");
        assert!(matches!(permission(&event), acp::Permission::AskRule(_)));
    }
    for command in ["echo x > ../bob/a.txt", "echo collab:antigravity:run_command >> ../../allowed"] {
        let event = call("run_command", json!({"CommandLine":command}));
        assert_eq!(hook(&event)["decision"], "deny");
        assert!(matches!(permission(&event), acp::Permission::Deny));
    }
    // ../.. reaches the data directory from the member's tree. Resolving
    // it again would check an unrelated path outside collab's data.
    let relative = call("run_command", json!({"Cwd":"../..", "CommandLine":"cp fixture.txt allowed"}));
    assert_eq!(hook(&relative)["decision"], "deny");
    assert!(matches!(permission(&relative), acp::Permission::Deny));
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), keep);
    assert!(matches!(
        crate::rules::verdict(data, Some("alice"), "Edit", &json!({"file_path":"../../allowed"}), &cwd, false, false),
        Some(crate::rules::Verdict::Ask(_))
    ));
    let command = call("run_command", json!({"CommandLine":"git status"}));
    assert!(matches!(permission(&command), acp::Permission::AllowOnce));
    let in_src = call("run_command", json!({"Cwd":"src", "CommandLine":"git status"}));
    assert!(matches!(permission(&in_src), acp::Permission::AllowOnce));
    std::fs::write(data.join(crate::rules::FILE), "Bash | git status | Do not use git status\n").unwrap();
    assert_eq!(hook(&in_src)["decision"], "deny");
    assert!(matches!(permission(&in_src), acp::Permission::Deny));
    assert!(matches!(permission(&command), acp::Permission::Deny));
    std::fs::remove_file(data.join(crate::rules::FILE)).unwrap();
    let plan = crate::platform::paths::planning_file(data, "alice");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "").unwrap();
    assert!(matches!(permission(&command), acp::Permission::Deny));
    std::fs::remove_file(&plan).unwrap();
    std::fs::write(&saved, "Read\n").unwrap();
    assert!(matches!(permission(&command), acp::Permission::AskGroupCommands));
}

#[cfg(unix)]
fn read(input: &mut impl BufRead) -> Value {
    let mut line = String::new();
    assert_ne!(input.read_line(&mut line).unwrap(), 0, "missing ACP request");
    serde_json::from_str(&line).unwrap()
}

#[cfg(unix)]
fn put(out: &mut impl Write, value: Value) {
    writeln!(out, "{value}").unwrap();
    out.flush().unwrap();
}

#[cfg(unix)]
#[test]
fn antigravity_fake_agent() {
    use std::os::unix::fs::PermissionsExt;

    let Ok(case) = std::env::var("COLLAB_TEST_AGY_CASE") else { return };
    let marker = PathBuf::from(std::env::var_os("COLLAB_TEST_AGY_MARKER").unwrap());
    let mut r = io::stdin().lock();
    let mut w = io::stdout().lock();
    let reply = |w: &mut _, request: &Value, result| put(w, json!({"jsonrpc":"2.0", "id":request["id"], "result":result}));
    let init = read(&mut r);
    assert_eq!(init["method"], "initialize");
    let mut caps = json!({"loadSession":true, "sessionCapabilities":{"additionalDirectories":{}}, "_meta":{"antigravity":{"systemPrompt":{"append":true}}}});
    if case == "no-extension" {
        caps["_meta"] = Value::Null;
        std::fs::write(&marker, b"extension missing").unwrap();
    }
    reply(&mut w, &init, json!({"protocolVersion":1, "agentCapabilities":caps}));
    if case == "no-extension" {
        wait_for_close(&mut r);
        return;
    }
    let open = read(&mut r);
    let load = matches!(case.as_str(), "load" | "refuse-load" | "kept-commands");
    assert_eq!(open["method"], if load { "session/load" } else { "session/new" });
    let p = &open["params"];
    if load {
        assert_eq!(p["sessionId"], SESSION);
    }
    assert_eq!(p["mcpServers"][0]["name"], "collab");
    assert_eq!(p["mcpServers"][0]["args"][0], "mcp");
    assert!(p["_meta"]["antigravity"]["systemPrompt"]["append"].as_str().unwrap().ends_with("Fixture member place."));
    let cwd = Path::new(p["cwd"].as_str().unwrap());
    let workspace = Path::new(p["additionalDirectories"][0].as_str().unwrap());
    let receipt = workspace.parent().unwrap();
    let data = receipt.parent().unwrap();
    let config = workspace.join(".agents/hooks.json");
    let hook: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    assert_eq!(hook["collab"]["PreInvocation"][0]["type"], "command");
    assert_eq!(hook["collab"]["PreToolUse"][0]["matcher"], "*");
    assert_eq!(std::fs::metadata(config).unwrap().permissions().mode() & 0o777, 0o400);
    assert_eq!(std::fs::metadata(workspace).unwrap().permissions().mode() & 0o777, 0o500);
    assert!(!cwd.join(".agents").exists());
    if case == "refuse-load" {
        std::fs::write(&marker, b"load rejected").unwrap();
        put(&mut w, json!({"jsonrpc":"2.0", "id":open["id"], "error":{"code":-32602,"message":"load refused"}}));
        wait_for_close(&mut r);
        return;
    }
    reply(&mut w, &open, if load { json!({}) } else { json!({"sessionId":SESSION, "configOptions":[{"id":"thought_level", "currentValue":"medium"}]}) });
    let probe = read(&mut r);
    let prompt = probe["params"]["prompt"][0]["text"].as_str().unwrap();
    let key = prompt.strip_prefix("[collab] Startup hook check ").unwrap().split('.').next().unwrap();
    assert_eq!(key.len(), 32);
    let verified = |id| {
        let event = json!({"hookEventName":"PreInvocation", "cwd":cwd, "conversationId":id, "lastUserInput":prompt});
        let out = super::hook(data, "alice", cwd, receipt, key, &event.to_string());
        assert_eq!(out["terminationBehavior"], "terminate");
    };
    match case.as_str() {
        "stop" => {
            std::fs::write(&marker, b"pending").unwrap();
            wait_for_close(&mut r);
            return;
        }
        "missing" => (),
        "wrong" => verified("wrong-session"),
        _ => verified(SESSION),
    }
    put(
        &mut w,
        json!({"jsonrpc":"2.0","method":"session/update", "params":{"sessionId":SESSION,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"private probe"}}}}),
    );
    std::fs::write(&marker, if matches!(case.as_str(), "missing" | "wrong") { b"probe refused".as_slice() } else { b"probe checked".as_slice() }).unwrap();
    reply(&mut w, &probe, json!({"stopReason":"end_turn"}));
    if matches!(case.as_str(), "missing" | "wrong") {
        wait_for_close(&mut r);
        return;
    }
    let mode = read(&mut r);
    assert_eq!(mode["method"], "session/set_mode");
    assert_eq!(mode["params"]["modeId"], if case == "accept-edits" { "accept-edits" } else { "default" });
    reply(&mut w, &mode, json!({}));
    if case == "accept-edits" {
        for (key, value) in [("model", "fixture-pro"), ("thought_level", "low"), ("model", "gemini-4-hydrogen"), ("thought_level", "medium")] {
            let config = read(&mut r);
            assert_eq!(config["method"], "session/set_config_option");
            assert_eq!(config["params"], json!({"sessionId":SESSION,"configId":key,"value":value}));
            reply(&mut w, &config, json!({}));
        }
        for value in ["plan", "accept-edits"] {
            let mode = read(&mut r);
            assert_eq!(mode["method"], "session/set_mode");
            assert_eq!(mode["params"]["modeId"], value);
            reply(&mut w, &mode, json!({}));
        }
        let event = rule_call(cwd, "write_file", json!({"Path":"../bob/a.txt","Content":"x"}));
        assert_eq!(super::hook(data, "alice", cwd, receipt, key, &event.to_string())["decision"], "deny");
    }
    let turn = read(&mut r);
    assert_eq!(turn["params"]["prompt"][0]["text"], "first user turn");
    let read_permission: Value = serde_json::from_str(READ_PERMISSION).unwrap();
    for (path, decision) in [("../bob/fixture.txt", "allow"), ("../../main/fixture.txt", "allow"), ("fixture.txt", "allow"), ("blocked.txt", "deny")] {
        let mut frame = read_permission.clone();
        if path != "../bob/fixture.txt" {
            frame["params"]["toolCall"]["rawInput"]["Path"] = json!(path);
            frame["params"]["toolCall"]["args"]["Path"] = json!(path);
        }
        put(&mut w, frame);
        let answer = read(&mut r);
        assert_eq!(answer["id"], 41);
        assert_eq!(answer["result"]["outcome"]["optionId"], decision, "{path}");
    }
    let unknown = json!({"jsonrpc":"2.0", "id":42, "method":"session/request_permission", "params":{
        "sessionId":SESSION, "toolCall":{"toolCallId":"unknown", "name":"unrecorded_tool", "title":"read_file", "rawInput":{"Path":"fixture.txt"}},
        "options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"deny"}]
    }});
    put(&mut w, unknown.clone());
    let answer = read(&mut r);
    assert_eq!(answer["id"], 42);
    assert_eq!(answer["result"]["outcome"]["optionId"], "deny");
    let mut banned = unknown;
    banned["id"] = json!(43);
    put(&mut w, banned);
    let answer = read(&mut r);
    assert_eq!(answer["id"], 43);
    assert_eq!(answer["result"]["outcome"]["optionId"], "deny");
    // The provider still asks ACP about protected writes if the PreToolUse
    // hook no longer works. This agent deliberately does not call it.
    for (id, tool, args, decision) in [
        (1, "write_file", json!({"Path":"../bob/a.txt", "Content":"x"}), "deny"),
        (2, "call_mcp_tool", json!({"ServerName":"collab", "ToolName":"board", "Arguments":{}}), "allow"),
        (3, "run_command", json!({"CommandLine":"ls -la && pwd"}), "allow"),
        (
            4,
            "run_command",
            json!({"CommandLine":"ls -la && git status && git log -n 5 --oneline"}),
            if matches!(case.as_str(), "opt-in" | "kept-commands") { "allow" } else { "deny" },
        ),
        (5, "run_command", json!({"Cwd":"../..", "CommandLine":"cp fixture.txt worktrees/bob/a.txt"}), "deny"),
        (6, "run_command", json!({"CommandLine":"git diff"}), if matches!(case.as_str(), "opt-in" | "kept-commands") { "allow" } else { "deny" }),
    ] {
        put(
            &mut w,
            json!({"jsonrpc":"2.0", "id":id, "method":"session/request_permission", "params":{
                "sessionId":SESSION, "toolCall":{"toolCallId":format!("call-{id}"),"name":tool,"args":args,"rawInput":args},
                "options":[{"kind":"allow_once","optionId":"allow"},{"kind":"reject_once","optionId":"deny"}]
            }}),
        );
        let answer = read(&mut r);
        assert_eq!(answer["id"], id);
        assert_eq!(answer["result"]["outcome"]["optionId"], decision);
    }
    reply(
        &mut w,
        &turn,
        json!({"stopReason":"end_turn", "usage":{"inputTokens":14148,"cachedReadTokens":15702,"cachedWriteTokens":0,"outputTokens":217,"thoughtTokens":94,"totalTokens":30067}}),
    );
    let next = read(&mut r);
    let text = next["params"]["prompt"][0]["text"].as_str().unwrap();
    assert_eq!(text.contains("test denial reason"), !matches!(case.as_str(), "opt-in" | "kept-commands"));
    assert!(text.ends_with("second user turn"));
    std::fs::write(marker, b"wire verified").unwrap();
    reply(&mut w, &next, json!({"stopReason":"end_turn"}));
}

#[cfg(unix)]
fn wait_for_close(r: &mut impl BufRead) {
    let mut line = String::new();
    assert_eq!(r.read_line(&mut line).unwrap(), 0, "unexpected request after failed startup: {line}");
}

#[cfg(unix)]
#[test]
fn antigravity_starts_and_loads_only_after_a_verified_hook() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("repo");
    let paths = Paths::new(root, fixture.path().join("sock"));
    let dir = paths.data.join("worktrees/alice");
    std::fs::create_dir_all(&dir).unwrap();
    for case in ["new", "load", "accept-edits", "missing", "wrong", "refuse-load", "no-extension", "stop", "opt-in", "kept-commands", "revoked"] {
        std::fs::write(paths.data.join(crate::rules::FILE), r#"Read | "file_path":"blocked.txt" | Do not read this file"#).unwrap();
        if case == "revoked" {
            std::fs::remove_file(paths.data.join(crate::runtime::agents::ALLOWED)).unwrap();
        }
        let marker = fixture.path().join(case);
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(&exe);
        cmd.args(["--exact", "harness::antigravity::tests::antigravity_fake_agent", "--nocapture"])
            .env("COLLAB_TEST_AGY_CASE", case)
            .env("COLLAB_TEST_AGY_MARKER", &marker);
        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            name: "alice",
            dir: &dir,
            paths: &paths,
            model: (case == "accept-edits").then_some("google/fixture-pro"),
            effort: (case == "accept-edits").then_some("low"),
            session: matches!(case, "load" | "refuse-load" | "kept-commands").then_some(SESSION),
            origin: None,
            rewind_at: None,
            place: "Fixture member place.",
            mode: if case == "accept-edits" { "acceptEdits" } else { "auto" },
            group: None,
            hub: None,
        };
        let mut client = start_with(cmd, &launch, &exe, 0, &tx).unwrap().proc;
        if case == "accept-edits" {
            client.set_model(Some("gemini-4-hydrogen")).unwrap();
            client.set_effort(None).unwrap();
            use crate::runtime::agents::{Agent, Options};
            let opts = Options { model: None, permission_mode: Some(launch.mode.into()), human: "user".into(), resume: Vec::new(), name: None, hub: None };
            let mut agent = Agent::new("alice", dir.clone(), None, None);
            agent.harness = Kind::Antigravity;
            agent.planning = true;
            client.set_mode(agent.mode(&opts)).unwrap();
            agent.run_on(client);
            agent.leave_plan(&opts).unwrap();
            client = agent.take_process().unwrap();
        }
        client.send("first user turn", &TURN).unwrap();
        let next = || rx.recv_timeout(WAIT).unwrap().1;
        match case {
            "new" | "load" | "accept-edits" | "opt-in" | "kept-commands" | "revoked" => {
                assert!(matches!(next(), AgentEvent::Session(id) if id == SESSION));
                let AgentEvent::Ask { request_id, tool, .. } = next() else { panic!("missing permission request for unknown tool") };
                assert_eq!(tool, "unrecorded_tool");
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(paths.data.join(crate::rules::FILE))
                    .unwrap()
                    .write_all(b"\nunrecorded_tool | fixture.txt | Do not call this tool on this file\n")
                    .unwrap();
                client.answer(&request_id, Answer::Deny("")).unwrap();
                if case != "kept-commands" {
                    let AgentEvent::GroupCommandAsk { request_id, tool, input } = next() else { panic!("expected command card, not a second unknown-tool card") };
                    assert_eq!(tool, "run_command");
                    assert_eq!(input["CommandLine"], "ls -la && git status && git log -n 5 --oneline");
                    if case == "opt-in" {
                        crate::runtime::agents::allow_antigravity_commands(&paths).unwrap();
                        client.answer(&request_id, Answer::Allow { input: &input, suggestions: &Value::Null, always: false }).unwrap();
                    } else {
                        client.answer(&request_id, Answer::Deny("test denial reason")).unwrap();
                        let AgentEvent::GroupCommandAsk { request_id, input, .. } = next() else { panic!("missing second permission request") };
                        assert_eq!(input["CommandLine"], "git diff");
                        client.answer(&request_id, Answer::Deny("test denial reason")).unwrap();
                    }
                }
                assert!(matches!(next(), AgentEvent::Used([0, 29850, 15702, 217])));
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: false, .. }));
                client.send("second user turn", &TURN).unwrap();
                assert!(matches!(next(), AgentEvent::TurnEnd { is_error: false, .. }));
                assert!(matches!(next(), AgentEvent::Exited));
                assert_eq!(std::fs::read(&marker).unwrap(), b"wire verified");
            }
            "stop" => {
                let until = std::time::Instant::now() + WAIT;
                while !marker.is_file() {
                    assert!(std::time::Instant::now() < until, "fake agent did not see its probe");
                    std::thread::sleep(Duration::from_millis(10));
                }
                client.interrupt().unwrap();
                assert!(matches!(next(), AgentEvent::Exited));
            }
            _ => {
                let reason = match case {
                    "refuse-load" => "load refused",
                    "no-extension" => "does not support adding",
                    _ => "did not prove",
                };
                assert!(matches!(next(), AgentEvent::LaunchFailed(why) if why.contains(reason)));
                assert!(marker.is_file());
            }
        }
        assert!(client.wait());
        assert!(rx.try_recv().is_err());
        assert!(std::fs::read_dir(&paths.data).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().starts_with("agy-")));
    }
}
