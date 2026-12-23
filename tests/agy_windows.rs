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

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    windows::main();
}

#[cfg(windows)]
mod windows {
    use std::fs;
    use std::io::{self, BufRead, Read, Write};
    use std::os::windows::process::CommandExt as _;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use collab::harness::{Kind, Launch};
    use collab::platform::paths::{Paths, canonical};
    use collab::runtime::member::AgentEvent;
    use serde_json::{Value, json};

    const TEST: &str = "starts_windows_antigravity_only_with_its_hook";
    const CASE: &str = "COLLAB_TEST_AGY_WINDOWS_CASE";

    pub(super) fn main() {
        let args: Vec<_> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some("acp") => fake_agy(),
            Some("hook") => hook(&args[1..]),
            Some("--member") => start_member(Path::new(&args[1]), &args[2]),
            _ if args.iter().any(|a| a == "--list") => {
                if !args.iter().any(|a| a == "--ignored") {
                    println!("{TEST}: test");
                }
            }
            _ if args.iter().any(|a| a == "--ignored") => (),
            _ => run(args.iter().any(|a| a == "--live")),
        }
    }

    fn run(live: bool) {
        let scratch = tempfile::tempdir().unwrap();
        let bin = scratch.path().join("İğdır & ^ (hook dir)");
        fs::create_dir(&bin).unwrap();
        let runner = bin.join("fixture member.exe");
        fs::copy(std::env::current_exe().unwrap(), &runner).unwrap();
        let mut paths = Vec::new();
        if !live {
            fs::hard_link(&runner, bin.join("agy.exe")).unwrap();
            paths.push(bin);
        }
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let path = std::env::join_paths(paths).unwrap();
        let cases: &[&str] = if live { &["live"] } else { &["ok", "missing", "wrong"] };
        for case in cases {
            let dir = scratch.path().join(format!("İğdır & ^ ({case})"));
            assert!(Command::new(&runner).arg("--member").arg(&dir).arg(case).env("PATH", &path).status().unwrap().success());
        }
    }

    fn start_member(dir: &Path, case: &str) {
        let paths = Paths::new(dir.to_owned(), dir.join("sock"));
        let cwd = paths.data.join("worktrees/alice");
        fs::create_dir_all(&cwd).unwrap();
        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            name: "alice",
            dir: &cwd,
            paths: &paths,
            model: None,
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "Windows hook fixture.",
            mode: "default",
            edits: false,
            group: None,
            hub: None,
        };
        // The fake is selected by the parent process's PATH. Pass the case
        // through the same per-member environment that collab uses normally.
        if case != "live" {
            fs::create_dir(paths.data.join("env")).unwrap();
            fs::write(paths.data.join("env/alice"), format!("{CASE}={case}\n")).unwrap();
        }
        let mut started = Kind::Antigravity.start(&launch, 0, &tx).unwrap().proc;
        let until = Instant::now() + Duration::from_secs(25);
        loop {
            match rx.recv_timeout(until.saturating_duration_since(Instant::now())).expect("Antigravity startup did not finish").1 {
                AgentEvent::SessionAt(_, verified_dir) => {
                    assert!(matches!(case, "ok" | "live"));
                    assert_eq!(verified_dir, canonical(&cwd).unwrap());
                    let root = fs::read_dir(&paths.data)
                        .unwrap()
                        .flatten()
                        .find(|e| e.file_type().is_ok_and(|ty| ty.is_dir()) && e.file_name().to_string_lossy().starts_with("agy-"))
                        .unwrap()
                        .path();
                    assert_denied(&root.join("hooks"), &cwd);
                    println!("{case}: hook proof passed; protected write denied");
                    break;
                }
                AgentEvent::Session(_) => panic!("Antigravity started without a verified working directory"),
                AgentEvent::LaunchFailed(why) => {
                    assert!(matches!(case, "missing" | "wrong"), "Antigravity startup failed: {why}");
                    assert!(why.contains("prove") || why.contains("another session"), "{why}");
                    break;
                }
                _ => (),
            }
        }
        started.kill();
        assert!(started.wait());
    }

    fn fake_agy() {
        let case = std::env::var(CASE).unwrap();
        let mut input = io::stdin().lock();
        let read = |input: &mut _| -> Value { serde_json::from_str(&input_line(input)).unwrap() };
        let initialize = read(&mut input);
        assert_eq!(initialize["method"], "initialize");
        reply(
            &initialize,
            json!({"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"additionalDirectories":{}},"_meta":{"antigravity":{"systemPrompt":{"append":true}}}}}),
        );
        let open = read(&mut input);
        assert_eq!(open["method"], "session/new");
        reply(&open, json!({"sessionId":"fixture"}));
        let probe = read(&mut input);
        assert_eq!(probe["method"], "session/prompt");
        if case != "missing" {
            let workspace = Path::new(open["params"]["additionalDirectories"][0].as_str().unwrap());
            let cwd = open["params"]["cwd"].as_str().unwrap().trim_start_matches(r"\\?\");
            let id = if case == "wrong" { "other" } else { "fixture" };
            let event = json!({"hookEventName":"PreInvocation","conversationId":id,"cwd":cwd,"lastUserInput":probe["params"]["prompt"][0]["text"]});
            assert_eq!(run_hook(workspace, "PreInvocation", event)["terminationBehavior"], "terminate");
        }
        reply(&probe, json!({"stopReason":"end_turn"}));
        loop {
            let line = input_line(&mut input);
            if line.is_empty() {
                break;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            if request.get("id").is_some() {
                reply(&request, json!({}));
            }
        }
    }

    fn input_line(input: &mut impl BufRead) -> String {
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        line
    }

    fn reply(request: &Value, result: Value) {
        println!("{}", json!({"jsonrpc":"2.0","id":request["id"],"result":result}));
        io::stdout().flush().unwrap();
    }

    fn assert_denied(workspace: &Path, cwd: &Path) {
        let denied = workspace.join(".agents/hooks.json");
        assert_eq!(fs::OpenOptions::new().write(true).open(&denied).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        let event = json!({"hookEventName":"PreToolUse","cwd":cwd,"toolCall":{"name":"write_file","args":{"Path":denied,"Content":"fixture"}}});
        assert_eq!(run_hook(workspace, "PreToolUse", event)["decision"], "deny");
    }

    fn run_hook(workspace: &Path, event_name: &str, event: Value) -> Value {
        let config: Value = serde_json::from_slice(&fs::read(workspace.join(".agents/hooks.json")).unwrap()).unwrap();
        let entry = &config["collab"][event_name][0];
        let command = if event_name == "PreToolUse" { &entry["hooks"][0]["command"] } else { &entry["command"] };
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/s", "/c"])
            .raw_arg(format!("\"{}\"", command.as_str().unwrap()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(event.to_string().as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "hook did not run: {}", output.status);
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn hook(args: &[String]) {
        let [data, member, agy, cwd, probe, key] = args else { panic!("invalid fixture hook arguments") };
        assert_eq!(agy, "--agy");
        let mut event = String::new();
        io::stdin().read_to_string(&mut event).unwrap();
        println!("{}", collab::harness::antigravity::hook(Path::new(data), member, Path::new(cwd), Path::new(probe), key, &event));
    }
}
