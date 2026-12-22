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

//! A real Claude Code, on haiku, as a member: what the fake claude of the
//! other tests assumes of its protocol, checked against the real one. It
//! costs a few cents and needs `claude` logged in, so it runs only when
//! asked: `cargo nextest run --test real --run-ignored only`.
//!
//! The member's command runs collab's own binary (`collab mcp`, `collab
//! hook`), which in a test is this one: so this test is its own harness,
//! and serves those two as collab would.

use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use collab::cli::shim;
use collab::platform::paths::Paths;
use collab::runtime::server;
use collab::{
    agents::{Agent, ContextFor, Options},
    runtime::member::AgentEvent,
};
use serde_json::Value;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("mcp") => return mcp(&args[1..]),
        Some("hook") => return hook(&args[1..]),
        _ => {}
    }
    let ignored = args.iter().any(|a| a == "--ignored" || a == "--include-ignored");
    // `cargo nextest` lists a binary's tests with libtest's `--list
    // --format terse`, the ignored ones apart with `--ignored`: this one
    // test is an ignored one
    if args.iter().any(|a| a == "--list") {
        if ignored {
            println!("smoke: test");
        }
        return;
    }
    if !ignored {
        println!("real: ignored, it runs a real claude: cargo nextest run --test real --run-ignored only");
        return;
    }
    smoke();
    println!("real: ok");
}

/// `collab mcp --as NAME [--managed | --btw] [--ask] DIR`
fn mcp(args: &[String]) {
    let [flag, name, mode, rest @ ..] = args else { panic!("mcp {args:?}") };
    assert_eq!(flag, "--as");
    let mode = mode.strip_prefix("--").unwrap();
    let (mode, dir) = match rest {
        [dir] => (mode.to_owned(), dir),
        [ask, dir] if ask == "--ask" => (format!("{mode} ask"), dir),
        _ => panic!("mcp {args:?}"),
    };
    shim::run(&Paths::for_dir(Path::new(dir)).unwrap(), name, Some(&mode)).unwrap();
}

/// `collab hook DATA NAME`
fn hook(args: &[String]) {
    let [data, name] = args else { panic!("hook {args:?}") };
    let mut event = String::new();
    std::io::stdin().read_to_string(&mut event).unwrap();
    if let Some(out) = collab::rules::hook(Path::new(data), Some(name), &event) {
        println!("{out}");
    }
}

/// A turn's events until it ends: its text, and whether it ended on an error.
fn turn(a: &mut Agent, rx: &Receiver<(usize, AgentEvent)>, mut each: impl FnMut(&mut Agent, &AgentEvent)) -> (String, bool) {
    let end = Instant::now() + Duration::from_secs(180);
    let mut text = String::new();
    loop {
        let (_, e) = rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("the turn did not end in time");
        each(a, &e);
        match e {
            AgentEvent::Session(id) => a.session = Some(id),
            AgentEvent::Text(t) | AgentEvent::CommandReply(t) => text.push_str(&t),
            AgentEvent::TurnEnd { is_error, cost, window, .. } => {
                a.on_turn_end(cost, window);
                return (text, is_error);
            }
            _ => {}
        }
    }
}

fn smoke() {
    let tmp = tempfile::tempdir().unwrap();
    // collab's data in the test's own home; the member's server, a child of
    // claude, finds it there too
    unsafe { std::env::set_var("COLLAB_HOME", tmp.path().join("home")) };
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let paths = Paths::for_dir(&root).unwrap();
    let (hub, _server) = server::start(&paths).unwrap();
    let opts =
        Options { model: Some("haiku".into()), permission_mode: Some("default".into()), human: "user".into(), resume: Vec::new(), name: None, hub: None };
    let mut a = Agent::new("alice", root.clone(), None, None);
    let (tx, rx) = channel();

    // a turn: a managed member joins the group through its collab server
    a.tell(0, "Reply with exactly the word PONG and nothing else.".into(), &paths, &opts, 0, &tx).unwrap();
    let (text, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(!failed && text.contains("PONG"), "turn: {text:?}");
    assert!(a.session.is_some(), "no session id");
    let mut online = String::new();
    hub.online(&mut online);
    assert!(online.contains("alice"), "alice is not online: {online:?}");

    // /context: a local command, its reply a table collab reads (the
    // Context picker's); a change of its text in Claude Code shows here
    a.ask_context(ContextFor::Person).unwrap();
    let (text, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(!failed, "context: {text:?}");
    let u = collab::app::usage(&text).unwrap_or_else(|| panic!("an unread /context reply: {text:?}"));
    assert!(u.used > 0 && u.window > u.used && u.rows.iter().any(|(c, ..)| c == "Messages"), "context: {u:?}");

    // /btw: a fork of its session answers from its conversation, joins nothing
    let out = a.btw(&paths, &opts, "Which word did you reply with just now? Answer with that word alone.").unwrap().unwrap().output().unwrap();
    assert!(out.status.success(), "btw: {}", String::from_utf8_lossy(&out.stderr));
    let answer: Value = collab::harness::claude::btw_result(&out.stdout).expect("no result");
    assert!(answer["result"].as_str().is_some_and(|r| r.contains("PONG")), "btw: {answer}");
    let mut after = String::new();
    hub.online(&mut after);
    assert_eq!(after, online, "the side question changed who is online");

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

    // a background shell's Stop (stop_task): its id from the jobs list, and
    // the list without it after
    a.tell(0, "Run the shell command `sleep 300` with the Bash tool, run_in_background set, then reply STARTED.".into(), &paths, &opts, 0, &tx).unwrap();
    // a job is named by its call's description, not its command: the
    // sleep's, should the model start another
    let (mut jobs, mut what) = (Vec::new(), None);
    let (text, failed) = turn(&mut a, &rx, |a, e| match e {
        AgentEvent::Ask { request_id, input, suggestions, .. } => a.answer(request_id, input, suggestions, true, false).unwrap(),
        AgentEvent::ToolUse { name, input, .. } if name == "Bash" && input["command"].as_str().is_some_and(|c| c.contains("sleep 300")) => {
            what = input["description"].as_str().map(str::to_owned);
        }
        AgentEvent::Jobs(now) => jobs.extend(now.iter().cloned()),
        _ => {}
    });
    assert!(!failed, "background turn: {text:?}");
    let what = what.expect("no Bash call of sleep 300 with a description");
    let job = jobs.into_iter().find(|(_, d)| *d == what).map(|(id, _)| id).expect("no background shell of the sleep in the jobs list");
    a.stop_job(&job).unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("the job did not stop in time").1 {
            AgentEvent::Jobs(now) if !now.iter().any(|(id, _)| *id == job) => break,
            AgentEvent::StopRefused(why) => panic!("stop_task refused: {why}"),
            _ => {}
        }
    }
    a.kill();
}
