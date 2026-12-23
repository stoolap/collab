// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Offline Claude Code and ACP clients. Start them through the real harness.
//! Each uses the MCP command it received, including Collab's CLI and shim.

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
fn main() {
    unix::main();
}

#[cfg(unix)]
mod unix {
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use collab::harness::{Answer, Kind, Launch, Turn};
    use collab::platform::paths::Paths;
    use collab::runtime::{member::AgentEvent, server};
    use serde_json::{Value, json};

    pub(super) fn main() {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some("mcp") => panic!("cannot start Collab's CLI: {}", Command::new(env!("CARGO_BIN_EXE_collab")).args(&args).exec()),
            Some("auth") => println!("{}", json!({"loggedIn":true,"authMethod":"fixture","apiProvider":"firstParty"})),
            Some("acp") => agy(),
            Some("--mcp-config") => claude(&args),
            Some("--member") => member(Path::new(&args[1])),
            _ if args.iter().any(|a| a == "--list") => {
                if !args.iter().any(|a| a == "--ignored") {
                    println!("ask_over_provider_mcp: test");
                }
            }
            _ if args.iter().any(|a| a == "--ignored") => (),
            _ => run(),
        }
    }

    fn run() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let exe = std::env::current_exe().unwrap();
        for name in ["claude", "agy"] {
            let dst = bin.join(name);
            if std::fs::hard_link(&exe, &dst).is_err() {
                std::fs::copy(&exe, dst).unwrap();
            }
        }
        let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
        let mut child = Command::new(exe)
            .arg("--member")
            .arg(dir.path())
            .env_clear()
            .env("PATH", path)
            .env("HOME", dir.path())
            .env("COLLAB_HOME", dir.path().join("state"))
            .env("COLLAB_TOOLS", "default")
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("provider fixture timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn member(root: &Path) {
        let paths = Paths::for_dir(root).unwrap();
        let (hub, server) = server::start(&paths).unwrap();
        hub.set_person("robin");
        let (posted, posts) = mpsc::channel();
        hub.set_listener(posted);
        for (kind, name, session, mode) in
            [(Kind::Claude, "newclaude", None, "plan"), (Kind::Claude, "oldclaude", Some("old"), "auto"), (Kind::Antigravity, "agy", None, "accept-edits")]
        {
            let l = Launch {
                name,
                dir: root,
                paths: &paths,
                model: None,
                effort: None,
                speed: None,
                session,
                origin: None,
                rewind_at: None,
                place: "Offline ask fixture.",
                mode,
                edits: mode != "plan",
                group: None,
                hub: Some(&hub),
            };
            let (tx, rx) = mpsc::channel();
            let mut proc = kind.start(&l, 0, &tx).unwrap().proc;
            let turn = Turn { model: None, effort: None, planning: mode == "plan", suggest: None };
            let outcome = (|| {
                if kind == Kind::Claude {
                    proc.send("Ask the user to choose.", &turn).map_err(|e| e.to_string())?;
                }
                let until = Instant::now() + Duration::from_secs(8);
                loop {
                    match rx.recv_timeout(until.saturating_duration_since(Instant::now())).map_err(|e| e.to_string())?.1 {
                        AgentEvent::SessionAt(_, _) if kind == Kind::Antigravity => proc.send("Ask the user to choose.", &turn).map_err(|e| e.to_string())?,
                        AgentEvent::Refused { request_id, why } if session.is_some() => {
                            assert_eq!(why, "Use post to ask the user.");
                            proc.answer(&request_id, Answer::Deny(&why)).unwrap();
                        }
                        AgentEvent::TurnEnd { is_error: false, .. } => return Ok(()),
                        AgentEvent::LaunchFailed(why) | AgentEvent::TurnEnd { error: why, .. } => return Err(why),
                        AgentEvent::Exited => return Err("provider exited".into()),
                        _ => (),
                    }
                }
            })();
            proc.kill();
            assert!(proc.wait());
            assert_eq!(outcome, Ok(()), "{name} did not finish its fake turn");
        }
        let questions: Vec<_> = posts.try_iter().filter(|p| p.kind == "ask").map(|p| (p.author, p.mentions)).collect();
        assert_eq!(questions, [("newclaude".into(), vec!["robin".into()]), ("agy".into(), vec!["robin".into()])]);
        server.close().unwrap();
    }

    fn read(input: &mut impl BufRead) -> Value {
        let mut line = String::new();
        assert_ne!(input.read_line(&mut line).unwrap(), 0);
        serde_json::from_str(&line).unwrap()
    }

    fn cli_mcp(spec: &Value, available: bool) {
        assert_eq!(spec["args"][0], "mcp");
        let mut shim = Command::new(spec["command"].as_str().unwrap())
            .args(spec["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = shim.stdin.take().unwrap();
        let mut output = BufReader::new(shim.stdout.take().unwrap());
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})).unwrap();
        let list = read(&mut output);
        assert_eq!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "ask"), available);
        let questions: Value = serde_json::from_str(include_str!("../src/app/question-example.json")).unwrap();
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ask","arguments":{"questions":questions}}})).unwrap();
        let result = read(&mut output);
        let text = result["result"]["content"][0]["text"].as_str().unwrap();
        if available {
            assert!(text.starts_with("Question #") && text.ends_with("End your turn."), "{result}");
        } else {
            assert_eq!(text, "Use post to ask the user.");
            assert_eq!(result["result"]["isError"], true);
        }
        drop(input);
        assert!(shim.wait().unwrap().success());
    }

    fn claude(args: &[String]) {
        let old = args.windows(2).any(|a| a == ["--resume", "old"]);
        assert_eq!(args.windows(2).any(|a| a == ["--disallowedTools", "AskUserQuestion"]), !old);
        let mut input = io::stdin().lock();
        let init = read(&mut input);
        assert_eq!(init["request"]["subtype"], "initialize");
        println!("{}", json!({"type":"control_response","response":{"subtype":"success","request_id":init["request_id"],"response":{"commands":[]}}}));
        assert_eq!(read(&mut input)["type"], "user");
        if old {
            println!("{}", json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"used-before","name":"AskUserQuestion","input":{}}]}}));
            println!(
                "{}",
                json!({"type":"control_request","request_id":"legacy","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{}}})
            );
            assert_eq!(read(&mut input)["response"]["response"]["message"], "Use post to ask the user.");
        }
        let mcp: Value = serde_json::from_str(&args[1]).unwrap();
        cli_mcp(&mcp["mcpServers"]["collab"], !old);
        println!("{}", json!({"type":"result","subtype":"success","is_error":false}));
        let _ = io::copy(&mut input, &mut io::sink());
    }

    fn agy() {
        let mut input = io::stdin().lock();
        let reply = |request: &Value, result| println!("{}", json!({"jsonrpc":"2.0","id":request["id"],"result":result}));
        let init = read(&mut input);
        assert_eq!(init["method"], "initialize");
        reply(
            &init,
            json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"additionalDirectories":{}},"_meta":{"antigravity":{"systemPrompt":{"append":true}}}}}),
        );
        let open = read(&mut input);
        assert_eq!(open["method"], "session/new");
        reply(&open, json!({"sessionId":"fixture"}));
        let probe = read(&mut input);
        let prompt = probe["params"]["prompt"][0]["text"].as_str().unwrap();
        let key = prompt.strip_prefix("[collab] Startup hook check ").unwrap().split('.').next().unwrap();
        let p = &open["params"];
        let workspace = Path::new(p["additionalDirectories"][0].as_str().unwrap());
        let receipt = workspace.parent().unwrap();
        let cwd = Path::new(p["cwd"].as_str().unwrap());
        let event = json!({"hookEventName":"PreInvocation","conversationId":"fixture","cwd":cwd,"lastUserInput":prompt});
        assert_eq!(
            collab::harness::antigravity::hook(receipt.parent().unwrap(), "agy", cwd, receipt, key, &event.to_string())["terminationBehavior"],
            "terminate"
        );
        reply(&probe, json!({"stopReason":"end_turn"}));
        let mode = read(&mut input);
        assert_eq!(mode["method"], "session/set_mode");
        assert_eq!(mode["params"]["modeId"], "accept-edits");
        reply(&mode, json!({}));
        let turn = read(&mut input);
        assert_eq!(turn["method"], "session/prompt");
        cli_mcp(&p["mcpServers"][0], true);
        reply(&turn, json!({"stopReason":"end_turn"}));
        let _ = io::copy(&mut input, &mut io::sink());
    }
}
