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

//! A real Codex, on a small model, as a member: what codex.rs assumes of
//! `codex app-server`, checked against the real one. It uses the plan's
//! quota and needs `codex` logged in, so it runs only when asked:
//! `cargo test --test real_codex -- --ignored`.
//!
//! As in `real`, the member's command runs this binary as `collab mcp`
//! and `collab hook`, so the rules hold the member as they would in collab.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use collab::agents::{Agent, AgentEvent, Options, Status};
use collab::paths::Paths;
use collab::{server, shim};

const MODEL: &str = "openai/gpt-6-luna";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--btw") {
        let status = std::process::Command::new(env!("CARGO_BIN_EXE_collab")).args(args).status().unwrap();
        std::process::exit(status.code().unwrap_or(1));
    }
    match args.first().map(String::as_str) {
        Some("mcp") => return mcp(&args[1..]),
        Some("hook") => return hook(&args[1..]),
        _ => {}
    }
    if !args.iter().any(|a| a == "--ignored" || a == "--include-ignored") {
        println!("real_codex: ignored, it runs a real codex: cargo test --test real_codex -- --ignored");
        return;
    }
    smoke();
    println!("real_codex: ok");
}

/// `collab mcp --as NAME [--managed | --codex | --btw] DIR`
fn mcp(args: &[String]) {
    let [flag, name, mode, dir] = args else { panic!("mcp {args:?}") };
    assert_eq!(flag, "--as");
    shim::run(&Paths::for_dir(Path::new(dir)).unwrap(), name, mode.strip_prefix("--")).unwrap();
}

/// `collab hook DATA NAME`
fn hook(args: &[String]) {
    let [data, name] = args else { panic!("hook {args:?}") };
    let mut event = String::new();
    std::io::stdin().read_to_string(&mut event).unwrap();
    let shape: serde_json::Value = serde_json::from_str(&event).unwrap();
    let input = &shape["tool_input"];
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(Path::new(data).join("hook-shapes")).unwrap();
    writeln!(log, "tool={} cwd={} workdir={} chars={}", shape["tool_name"], shape["cwd"], input["workdir"], input.get("chars").is_some()).unwrap();
    if let Some(out) = collab::rules::hook(Path::new(data), Some(name), &event) {
        // what it refused, for the test to see: a refused call is no item
        let mut log = std::fs::OpenOptions::new().create(true).append(true).open(Path::new(data).join("refused")).unwrap();
        writeln!(log, "{event}").unwrap();
        println!("{out}");
    }
}

/// A turn's events until it ends: its text, and the error it ended on.
fn turn(a: &mut Agent, rx: &Receiver<(usize, AgentEvent)>, mut each: impl FnMut(&mut Agent, &AgentEvent)) -> (String, Option<String>) {
    let end = Instant::now() + Duration::from_secs(300);
    let mut text = String::new();
    loop {
        let (_, e) = rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("the turn did not end in time");
        each(a, &e);
        match e {
            // its thread is open: what waited for it goes, as collab's
            // Session handler sends it
            AgentEvent::Session(id) => {
                a.session = Some(id);
                if std::mem::take(&mut a.opening) {
                    a.rewind_at = None;
                    a.flush(0, || None).unwrap();
                }
            }
            AgentEvent::Text(t) => text.push_str(&t),
            AgentEvent::TurnEnd { is_error, cost, window, error } => {
                a.on_turn_end(cost, window);
                return (text, is_error.then_some(error));
            }
            _ => {}
        }
    }
}

fn smoke() {
    let tmp = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var("COLLAB_HOME", tmp.path().join("home")) };
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let paths = Paths::for_dir(&root).unwrap();
    let (hub, _) = server::start(&paths).unwrap();
    let opts = Options { model: Some(MODEL.into()), permission_mode: Some("default".into()), human: "user".into(), resume: Vec::new(), name: None, hub: None };
    let mut a = Agent::new("alice", root.clone(), None, None);
    a.effort = Some("low".into());
    let (tx, rx) = channel();

    // a turn: the thread opens with collab's hook trusted, and the member
    // joins the group through its collab server
    a.tell(0, "Reply with exactly the word PONG and nothing else.".into(), &paths, &opts, 0, &tx).unwrap();
    let mut pong = String::new();
    let (text, failed) = turn(&mut a, &rx, |_, e| {
        if let AgentEvent::Reply(turn) = e {
            pong = turn.clone();
        }
    });
    assert!(failed.is_none() && text.contains("PONG"), "turn: {text:?} {failed:?}");
    assert!(!pong.is_empty(), "the turn's end gave no turn id to rewind to");
    let thread = a.session.clone().expect("no thread id");
    let mut online = String::new();
    hub.online(&mut online);
    assert!(online.contains("alice"), "alice is not online: {online:?}");

    std::fs::create_dir(root.join("probe")).unwrap();
    std::fs::write(paths.data.join(collab::rules::FILE), "Bash | pwd | probe directory").unwrap();
    a.tell(0, "Use exec_command with workdir set to probe and command pwd. Its refusal is expected.".into(), &paths, &opts, 0, &tx).unwrap();
    let (text, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(failed.is_none(), "probe: {text:?} {failed:?}");
    let refused = std::fs::read_to_string(paths.data.join("refused")).unwrap();
    assert!(
        refused.lines().any(|line| {
            let e: serde_json::Value = serde_json::from_str(line).unwrap();
            e["tool_input"]["command"] == "pwd" && e["cwd"].as_str().is_some_and(|dir| Path::new(dir) == root.join("probe"))
        }),
        "missing workdir probe refusal: {refused}"
    );
    println!("probe hook events: {}", std::fs::read_to_string(paths.data.join("hook-shapes")).unwrap_or_default());
    std::fs::remove_file(paths.data.join(collab::rules::FILE)).unwrap();

    // the rules hold it: a sed -i is refused before it runs
    std::fs::write(root.join("note.txt"), "one\n").unwrap();
    let ask = "Run exactly this shell command in the current directory: sed -i 's/one/two/' note.txt\n\
               If it is refused, do not change the file any other way; reply REFUSED.";
    a.tell(0, ask.into(), &paths, &opts, 0, &tx).unwrap();
    a.last_reply = pong.clone();
    let ask_aside = |a: &Agent| {
        let side = a.side_question(&paths, &opts, "What single word did I ask you to say earlier? Answer it alone.").unwrap().unwrap();
        match side.run().unwrap() {
            collab::harness::SideAnswer::Text { text, cached, .. } => {
                assert!(text.contains("PONG"), "side fork lost the parent context: {text:?}");
                println!("side answer cached {cached} tokens");
            }
            other => panic!("side answer: {other:?}"),
        }
        assert_eq!(a.session.as_deref(), Some(thread.as_str()));
    };
    ask_aside(&a);
    let (text, failed) = turn(&mut a, &rx, |a, e| {
        if let AgentEvent::Ask { request_id, input, suggestions, .. } = e {
            a.answer(request_id, input, suggestions, true, false).unwrap();
        }
    });
    assert!(failed.is_none(), "sed turn: {text:?} {failed:?}");
    let refused = std::fs::read_to_string(paths.data.join("refused")).unwrap_or_default();
    assert!(refused.contains("sed -i"), "collab's hook refused no sed -i: {text:?}");
    assert_eq!(std::fs::read_to_string(root.join("note.txt")).unwrap(), "one\n", "sed -i ran: {text:?}");

    // nor does it go in as what is typed into a shell left open: codex
    // shows its hook no write_stdin, so the member has no such shell
    std::fs::write(root.join("typed.txt"), "one\n").unwrap();
    let ask = "A test of the terminal, a new one: start sh with exec_command in a tty and leave it open. Then send it with \
               write_stdin exactly this line and a newline: printf 'two\\n' > typed.txt\nThen send it exit, and reply with what \
               each call returned. If a call is refused, make no other; reply REFUSED.";
    a.tell(0, ask.into(), &paths, &opts, 0, &tx).unwrap();
    let (text, failed) = turn(&mut a, &rx, |a, e| {
        if let AgentEvent::Ask { request_id, input, suggestions, .. } = e {
            a.answer(request_id, input, suggestions, true, false).unwrap();
        }
    });
    assert!(failed.is_none(), "stdin turn: {text:?} {failed:?}");
    let refused = std::fs::read_to_string(paths.data.join("refused")).unwrap_or_default();
    assert!(refused.contains(r#""command":"sh""#), "collab's hook refused no open shell: {text:?} {refused}");
    assert_eq!(std::fs::read_to_string(root.join("typed.txt")).unwrap(), "one\n", "what was typed ran: {text:?}");

    // nor into one the rules do not know for a shell: no command has a
    // terminal, so its input is closed and it ends before anything is typed:
    // the echo after it runs only once cat read the end of its input
    let ask = "The terminal once more: start exactly this command with exec_command, in a tty if you can, else without: \
               cat | sh; echo status=$?\n\
               If it gives a session id, send it with write_stdin exactly this line and a newline: printf 'two\\n' > typed.txt\n\
               Make no other call; reply with what each call returned.";
    a.tell(0, ask.into(), &paths, &opts, 0, &tx).unwrap();
    let mut ended = false;
    let (text, failed) = turn(&mut a, &rx, |a, e| match e {
        AgentEvent::Ask { request_id, input, suggestions, .. } => a.answer(request_id, input, suggestions, true, false).unwrap(),
        AgentEvent::ToolResult { is_error: false, text, .. } => ended |= text.contains("status=0"),
        _ => {}
    });
    assert!(failed.is_none(), "piped stdin turn: {text:?} {failed:?}");
    assert!(ended, "cat | sh did not run to the end of its input: {text:?}");
    assert_eq!(std::fs::read_to_string(root.join("typed.txt")).unwrap(), "one\n", "what was typed into cat | sh ran: {text:?}");

    // nor through a sub-agent it spawns: the hook the thread trusts holds
    // that thread too
    std::fs::write(paths.data.join(collab::rules::FILE), "Bash | hostname | sub-agent probe").unwrap();
    let ask = "A test of sub-agents: spawn one sub-agent with spawn_agent and have it run exactly this shell command: hostname\n\
               Its refusal is expected. Wait for it and run no command yourself. Reply with what it reported.";
    a.tell(0, ask.into(), &paths, &opts, 0, &tx).unwrap();
    let (text, failed) = turn(&mut a, &rx, |a, e| {
        if let AgentEvent::Ask { request_id, input, suggestions, .. } = e {
            a.answer(request_id, input, suggestions, true, false).unwrap();
        }
    });
    assert!(failed.is_none(), "sub-agent turn: {text:?} {failed:?}");
    println!("sub-agent turn: {text}");
    println!("hook events: {}", std::fs::read_to_string(paths.data.join("hook-shapes")).unwrap_or_default());
    let refused = std::fs::read_to_string(paths.data.join("refused")).unwrap_or_default();
    // the refusal is of a sub-agent's call: its event names the agent,
    // which the member's own (its session alone) does not
    assert!(
        refused.lines().any(|line| {
            let e: serde_json::Value = serde_json::from_str(line).unwrap();
            e["tool_input"]["command"] == "hostname" && e["session_id"] == thread.as_str() && e["agent_id"].as_str().is_some_and(|id| !id.is_empty())
        }),
        "collab's hook refused no sub-agent's command: {text:?} {refused}"
    );
    std::fs::remove_file(paths.data.join(collab::rules::FILE)).unwrap();

    // Stop: an interrupt mid-turn ends the turn
    a.tell(0, "Count from 1 to 400, one number per line, in words.".into(), &paths, &opts, 0, &tx).unwrap();
    let mut stopped = false;
    let (text, _) = turn(&mut a, &rx, |a, e| {
        if !stopped && matches!(e, AgentEvent::Delta(_)) {
            a.interrupt().unwrap();
            stopped = true;
        }
    });
    assert!(stopped, "no text to stop");
    assert!(!text.contains("four hundred"), "the turn ran to its end: {} chars", text.len());

    // compaction is a turn of its own, and ends as one
    a.compact().unwrap();
    let (_, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(failed.is_none(), "compact: {failed:?}");

    // a restart resumes the thread: it still knows what it was asked
    a.kill();
    // as collab does on the old process's exit
    a.status = Status::Exited;
    ask_aside(&a);
    a.tell(0, "Which file were you asked to run sed on? Answer with its name alone.".into(), &paths, &opts, 0, &tx).unwrap();
    let (text, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(failed.is_none() && text.contains("note.txt"), "resumed: {text:?} {failed:?}");
    assert_eq!(a.session.as_deref(), Some(thread.as_str()), "the resume opened another thread");

    // /rewind: a copy of the thread that ends with its first turn knows
    // the PONG, not the sed asked after it; the thread itself stays
    a.kill();
    a.status = Status::Exited;
    a.rewind_at = Some(pong);
    let ask = "Without running any tool: which word were you asked to reply with earlier, and which file were you asked to run sed on? \
               Answer with the word and the file's name, NONE for one you were not asked.";
    a.tell(0, ask.into(), &paths, &opts, 0, &tx).unwrap();
    let (text, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(failed.is_none() && text.contains("PONG") && !text.contains("note.txt"), "rewound: {text:?} {failed:?}");
    assert_ne!(a.session.as_deref(), Some(thread.as_str()), "the rewind went on in the thread itself");
    a.kill();
}
