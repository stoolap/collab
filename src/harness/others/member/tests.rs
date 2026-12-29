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

use std::io::Write;
use std::net::TcpListener;
use std::path::Path;

use super::*;
use crate::harness::others::fake::{Reply, Took, json_reply, serve, sse, take};
use crate::harness::{Harness, Turn as Sent};

#[test]
fn reasoning_chunks_preview_a_thought_but_stay_out_of_the_next_request() {
    let answer = || {
        sse(&[
            json!({"choices":[{"index":0,"delta":{"reasoning_content":"Think "}}]}),
            json!({"choices":[{"index":0,"delta":{"reasoning_content":"first."}}]}),
            json!({"choices":[{"index":0,"delta":{"content":"Done."}}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        ])
    };
    let (url, requests, server) = serve(vec![answer(), answer()]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("Start", &NO_MODEL).unwrap();
    let (events, error) = turn_end(&r.events);
    assert_eq!(error, None);
    let displayed: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Preview(Preview::ThoughtDelta(s)) | AgentEvent::Thinking(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(displayed, ["Think ", "first.", "Think first."]);
    r.member.send("Continue", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    let _ = sent(&requests);
    let next = sent(&requests).to_string();
    assert!(next.contains("Done.") && !next.contains("Think first.") && !next.contains("reasoning_content"));
}

#[test]
fn a_resumed_session_only_sends_its_items_to_the_same_endpoint() {
    let root = tempfile::tempdir().unwrap();
    let mut paths = crate::platform::paths::Paths::new(root.path().to_owned(), root.path().join("unused"));
    // The member threads share the live engine. This test does not reopen it from disk.
    paths.dsn = format!("memory://{}", root.path().display());
    paths.make_data().unwrap();
    let home = tempfile::tempdir().unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let b = "other-2";
    assert!(endpoint::valid_name(b).is_ok() && endpoint::valid_name("local@other-2").is_err());
    let answer = || sse(&[json!({"choices":[{"index":0,"delta":{"content":"answered"}}]}), json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})]);
    let (url_a, a_requests, server_a) = serve(vec![answer(), answer()]);
    let (url_b, b_requests, server_b) = serve(vec![json_reply(200, r#"{"data":[{"id":"m"}]}"#), answer(), answer()]);
    endpoint::add(home.path(), b, &url_b, KEY.into(), &AtomicBool::new(false)).unwrap();
    let run = |model: &str, session, input| {
        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            name: "alice",
            dir: &paths.root,
            paths: &paths,
            model: Some(model),
            effort: None,
            speed: None,
            session,
            origin: None,
            rewind_at: None,
            place: "test",
            mode: "auto",
            edits: false,
            group: None,
            hub: None,
        };
        let mut member = start_in(&launch, 0, &tx, home.path().to_owned()).unwrap().proc;
        member.send(input, &NO_MODEL).unwrap();
        let (events, error) = turn_end(&rx);
        assert_eq!(error, None);
        events.into_iter().find_map(|e| if let AgentEvent::Session(s) = e { Some(s) } else { None }).unwrap()
    };
    // Add the second model to A's catalog so a restart can pick it.
    let path = home.path().join("others/local.json");
    std::fs::write(&path, json!({"v":1,"url":url_a,"key":KEY,"models":[{"id":"m","name":"m"},{"id":"v/2:next","name":"v/2:next"}]}).to_string()).unwrap();
    let session = run("others/local/m", None, "Only A should get this");
    assert!(session.ends_with("@local") && session_matches(&session, Some("others/local/v/2:next")));
    assert_eq!(run("others/local/v/2:next", Some(&session), "New model, same address"), session);
    let b_session = run("others/other-2/m", Some(&session), "New address");
    assert!(b_session.ends_with("@other-2") && b_session != session);
    let old_id = "others-legacy-123";
    store.items_add(old_id, &[serde_json::value::RawValue::from_string(r#"{"role":"user","content":"Legacy private text"}"#.into()).unwrap()]).unwrap();
    assert_ne!(run("others/other-2/m", Some(old_id), "Legacy restart"), old_id);
    server_a.join().unwrap();
    server_b.join().unwrap();
    let sent_to_a: Vec<_> = a_requests.try_iter().collect();
    assert_eq!(sent_to_a.len(), 2);
    assert!(sent_to_a[1].body.contains("Only A should get this"));
    let sent_to_b: Vec<_> = b_requests.try_iter().filter(|r| r.line.starts_with("POST")).collect();
    assert_eq!(sent_to_b.len(), 2);
    for request in sent_to_b {
        assert!(!request.body.contains("Only A should get this") && !request.body.contains("Legacy private text"));
        assert!(!request.body.contains(&session) && !request.body.contains(&b_session) && !request.body.contains("prompt_cache_key"));
    }
    let mut kept = Vec::new();
    store.items_of(&session, &mut kept).unwrap();
    assert!(kept.iter().any(|i| i.get().contains("Only A should get this")));
}

const KEY: &str = "fake-member-key-0123456789";
const NO_MODEL: Sent = Sent { model: None, effort: None, planning: false, suggest: None };
const QUICK: [Duration; 3] = [Duration::from_millis(10); 3];

/// A member on endpoint "local", with its events, its dir, collab's home
/// and its store.
struct Run {
    member: Handle,
    events: Receiver<(usize, AgentEvent)>,
    dir: tempfile::TempDir,
    home: tempfile::TempDir,
    store: Session,
}

fn worktree(root: &Path) -> std::path::PathBuf {
    root.join("worktrees/ann")
}

/// Saves endpoint "local" at `url` under `home`, its model m's window
/// `window`, if any.
fn save(home: &Path, url: &str, window: Option<u64>) {
    std::fs::create_dir_all(home.join("others")).unwrap();
    let mut model = json!({"id": "m", "name": "M"});
    if let Some(w) = window {
        model["window"] = w.into();
    }
    std::fs::write(home.join("others/local.json"), json!({"v": 1, "url": url, "key": KEY, "models": [model]}).to_string()).unwrap();
}

fn tools_of(home: &Path) -> Option<bool> {
    Endpoint::read(home, "local").unwrap().unwrap().models[0].tools
}

/// Member "ann" on others/local/m, the endpoint saved at `url` (none: not
/// saved), its context `context` as start() estimates it, waiting
/// `retries` before each new try.
fn member(url: Option<&str>, window: Option<u64>, context: u64, retries: [Duration; 3]) -> Run {
    member_held(url, window, context, retries, "auto", None)
}

/// member() in `mode`, its thread taking no command until `go` ends,
/// if any.
fn member_held(url: Option<&str>, window: Option<u64>, context: u64, retries: [Duration; 3], mode: &str, go: Option<Receiver<()>>) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    if let Some(url) = url {
        save(home.path(), url, window);
    }
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let mut own = own(dir.path(), home.path(), &db, "others/local/m", "others-s1");
    (own.context, own.retries, own.mode) = (context, retries, mode.into());
    let (member, events) = spawn(own, &db, go);
    Run { member, events, dir, home, store: Session::new(db).unwrap() }
}

/// Member "ann" in `dir` on `model`, in `session` of `db`, the endpoints
/// saved under `home`.
fn own(dir: &Path, home: &Path, db: &stoolap::Database, model: &str, session: &str) -> Own {
    let tree = worktree(dir);
    std::fs::create_dir_all(&tree).unwrap();
    Own {
        name: "ann".into(),
        dir: tree,
        // apart from its dir, where a write runs
        data: dir.into(),
        home: home.into(),
        session: session.into(),
        system: system(BASE),
        instructions: BASE.to_owned(),
        specs: tools(false, false, false).unwrap(),
        model: Some(model.into()),
        mode: "auto".into(),
        live: Arc::new(Live::default()),
        store: Session::new(db.clone()).unwrap(),
        context: 0,
        unkept: false,
        collab: Collab(None),
        retries: QUICK,
    }
}

/// `own`'s thread, taking no command until `go` ends, if any, and its
/// events.
fn spawn(own: Own, db: &stoolap::Database, go: Option<Receiver<()>>) -> (Handle, Receiver<(usize, AgentEvent)>) {
    let (tx, events) = mpsc::channel();
    let jobs = own.data.join("jobs");
    std::fs::create_dir_all(&jobs).unwrap();
    let _ = own.live.jobs.set(Jobs::new(0, tx.clone(), Session::new(db.clone()).unwrap(), &own.session, Some(jobs)));
    let (cmds, rx) = mpsc::channel();
    let (answers, answered) = mpsc::channel();
    let (stop, hint) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let cut = Arc::new(AtomicU64::new(0));
    let (flag, cut_, live) = (stop.clone(), cut.clone(), own.live.clone());
    let thread = std::thread::spawn(move || {
        if let Some(go) = go {
            let _ = go.recv();
        }
        run(own, Vec::new(), &rx, &answered, &flag, &cut_, &mut |e| {
            let _ = tx.send((0, e));
        });
    });
    (Handle::new(cmds, answers, stop, hint, cut, live, thread), events)
}

/// The events up to the turn's end, and its error, if any.
fn turn_end(events: &Receiver<(usize, AgentEvent)>) -> (Vec<AgentEvent>, Option<String>) {
    let mut seen = Vec::new();
    loop {
        match events.recv_timeout(Duration::from_secs(10)).unwrap().1 {
            AgentEvent::TurnEnd { is_error, error, .. } => return (seen, is_error.then_some(error)),
            e => seen.push(e),
        }
    }
}

/// Waits for the first event `which` takes.
fn wait_for(events: &Receiver<(usize, AgentEvent)>, which: impl Fn(&AgentEvent) -> bool) {
    while !which(&events.recv_timeout(Duration::from_secs(10)).unwrap().1) {}
}

fn sent(took: &Receiver<Took>) -> Value {
    serde_json::from_str(&took.recv_timeout(Duration::from_secs(5)).unwrap().body).unwrap()
}

fn call(id: &str, name: &str, args: &str) -> Value {
    json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})
}

/// An answer that calls `list`, with `usage`, if any.
fn calls(list: &[Value], usage: Option<Value>) -> Reply {
    let mut events: Vec<Value> = list
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut c = c.clone();
            c["index"] = i.into();
            json!({"choices": [{"index": 0, "delta": {"tool_calls": [c]}}]})
        })
        .collect();
    events.push(json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}));
    events.extend(usage.map(|u| json!({"choices": [], "usage": u})));
    sse(&events)
}

/// An answer of `text`, with `usage`, if any.
fn said(text: &str, usage: Option<Value>) -> Reply {
    let mut events = vec![json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": "stop"}]})];
    events.extend(usage.map(|u| json!({"choices": [], "usage": u})));
    sse(&events)
}

fn usage(input: u64) -> Option<Value> {
    Some(json!({"prompt_tokens": input, "completion_tokens": 10}))
}

fn kept(store: &Session) -> Vec<Value> {
    let mut items = Vec::new();
    store.items_of("others-s1", &mut items).unwrap();
    items.iter().map(|i| serde_json::from_str(i.get()).unwrap()).collect()
}

/// The first request of a new member, kept in a file: a change to the
/// instructions, the tools or the body's shape shows here. Write the file
/// again with COLLAB_GOLDEN=write for a change meant to change it.
#[test]
fn a_new_member_s_first_request_is_the_kept_one() {
    const KEPT: &str = "src/harness/others/member/first_request.json";
    let (url, took, server) = serve(vec![said("done", None)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    let body = took.recv().unwrap().body;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(KEPT);
    if std::env::var_os("COLLAB_GOLDEN").is_some_and(|v| v == "write") {
        std::fs::write(&path, &body).unwrap();
    }
    assert_eq!(body, std::fs::read_to_string(&path).unwrap(), "the first request changed");
}

/// Another endpoint is a new conversation (`harness::new_conversation`):
/// B's first request holds nothing of A's, and A's stays kept.
#[test]
fn another_endpoint_s_first_request_holds_nothing_of_the_old_one() {
    let (dir, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let mut took = Vec::new();
    let a_s = vec![calls(&[call("c1", "shell", r#"{"command":"echo a-out"}"#)], None), said("a's answer", None)];
    for (name, replies) in [("a", a_s), ("b", vec![said("b's answer", None)])] {
        let (url, sent, _server) = serve(replies);
        std::fs::create_dir_all(home.path().join("others")).unwrap();
        let file = json!({"v": 1, "url": url, "key": KEY, "models": [{"id": "m", "name": "M"}]});
        std::fs::write(home.path().join(format!("others/{name}.json")), file.to_string()).unwrap();
        took.push(sent);
    }
    let (mut a, events) = spawn(own(dir.path(), home.path(), &db, "others/a/m", "others-a"), &db, None);
    a.send("the secret of a", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&events).1, None);
    drop(a);
    assert!(crate::harness::new_conversation(Some("others/a/m"), Some("others/b/m")));
    let (mut b, events) = spawn(own(dir.path(), home.path(), &db, "others/b/m", "others-b"), &db, None);
    b.send("hi b", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&events).1, None);
    let body = took[1].recv_timeout(Duration::from_secs(5)).unwrap().body;
    for a_s in ["the secret of a", "a-out", "c1", "a's answer"] {
        assert!(!body.contains(a_s), "{a_s} went to b: {body}");
    }
    let sent: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(sent["messages"].as_array().unwrap().len(), 2, "{body}");
    let mut kept = Vec::new();
    Session::new(db).unwrap().items_of("others-a", &mut kept).unwrap();
    assert_eq!(kept.len(), 4, "A's question, call, output and answer stay");
}

#[test]
fn a_round_runs_each_call_in_order_and_sends_each_output_back() {
    let (url, took, server) = serve(vec![
        calls(&[call("c1", "shell", r#"{"command":"echo hi"}"#), call("c2", "shell", "{bad"), call("c3", "nosuch", "{}")], None),
        said("done", usage(50)),
    ]);
    let mut r = member(Some(&url), None, 0, QUICK);
    assert_eq!(tools_of(r.home.path()), None);
    r.member.send("hi", &NO_MODEL).unwrap();
    let (seen, error) = turn_end(&r.events);
    assert_eq!(error, None);
    server.join().unwrap();
    let _ = sent(&took);
    let second = sent(&took);
    let messages = second["messages"].as_array().unwrap();
    let n = messages.len();
    assert_eq!(messages[n - 4]["tool_calls"].as_array().unwrap().len(), 3);
    let outputs: Vec<(&str, &str)> = messages[n - 3..].iter().map(|m| (m["tool_call_id"].as_str().unwrap(), m["content"].as_str().unwrap())).collect();
    assert_eq!(outputs[0].0, "c1");
    assert!(outputs[0].1.starts_with("exit code: 0\nhi"), "{}", outputs[0].1);
    // a call with arguments that are not JSON, and a tool no one has: an
    // error for the model, and the turn goes on
    assert_eq!(outputs[1].0, "c2");
    assert!(outputs[1].1.starts_with("shell refused: the arguments are not JSON"), "{}", outputs[1].1);
    assert_eq!(outputs[2], ("c3", "nosuch refused: collab's tools are not here."));
    // the model called a tool: the endpoint is saved as one that takes them
    assert_eq!(tools_of(r.home.path()), Some(true));
    // kept as sent, the system message apart, and the answer after
    let kept = kept(&r.store);
    assert_eq!(kept.len(), n);
    assert_eq!(kept[..n - 1], messages[1..]);
    assert_eq!(kept[n - 1], json!({"role": "assistant", "content": "done"}));
    assert!(seen.iter().any(|e| matches!(e, AgentEvent::Context(60, None))));
    assert!(seen.iter().any(|e| matches!(e, AgentEvent::Text(t) if t == "done")));
}

/// Another endpoint's member runs a background command as an OpenAI one:
/// the call returns at once; an end in the turn goes with its next
/// request, after the call outputs; one after it, with the turn collab
/// starts for it, once.
#[test]
fn a_background_job_s_end_reaches_another_endpoint_s_member_once() {
    let shell =
        |id, command: &str, background| call(id, "shell", &json!({"command": command, "run_in_background": background, "timeout_ms": 10000}).to_string());
    let quick = "while [ ! -f finish-quick ]; do sleep 0.02; done; echo quick";
    let hold = "while [ ! -f finish-hold ]; do sleep 0.02; done";
    let late = "while [ ! -f finish-late ]; do sleep 0.02; done; echo late";
    let (url, took, server) = serve(vec![
        calls(&[shell("c1", quick, true)], None),
        calls(&[shell("c2", hold, false)], None),
        calls(&[shell("c3", late, true)], None),
        said("waiting", None),
        said("seen", None),
    ]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("build it", &NO_MODEL).unwrap();
    let _ = sent(&took);
    let second = sent(&took);
    let started = second["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
    assert!(started.starts_with("Command running in background with ID: b"), "{started}");
    let release = |name| std::fs::write(worktree(r.dir.path()).join(name), "").unwrap();
    release("finish-quick");
    // JobEnded follows both the store write and the in-memory delivery queue.
    wait_for(&r.events, |e| matches!(e, AgentEvent::JobEnded));
    release("finish-hold");
    let third = sent(&took);
    let messages = third["messages"].as_array().unwrap();
    let n = messages.len();
    assert_eq!((&messages[n - 2]["tool_call_id"], &messages[n - 1]["role"]), (&json!("c2"), &json!("user")));
    let read = messages[n - 1]["content"].as_str().unwrap();
    assert!(read.contains(&format!("(`{quick}`) ended with exit code 0")) && read.ends_with(":\nquick"), "{read}");
    let fourth = sent(&took);
    assert_eq!(fourth["messages"].as_array().unwrap().last().unwrap()["tool_call_id"], "c3");
    assert_eq!(turn_end(&r.events).1, None);
    assert!(r.store.jobs_untold("others-s1").unwrap().is_empty());
    release("finish-late");
    wait_for(&r.events, |e| matches!(e, AgentEvent::JobEnded));
    r.member.wake_jobs(&NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    let last = sent(&took);
    let read = last["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_owned();
    assert!(read.contains(&format!("(`{late}`) ended with exit code 0")) && read.ends_with(":\nlate"), "{read}");
    // nothing left: the next wake sends nothing
    r.member.wake_jobs(&NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    assert!(took.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(r.store.jobs_untold("others-s1").unwrap().is_empty());
}

/// A native member's shell calls, also in the background, find the folder
/// that tells collab of long runs first, and their group's own socket.
#[cfg(unix)]
#[test]
fn a_shell_call_finds_the_folder_of_the_watched_tools_first() {
    use crate::runtime::runs::{DIR, SOCKET};
    let out = tempfile::tempdir().unwrap();
    let file = |name: &str| out.path().join(name);
    let shell = |id, name: &str, background| {
        let line = format!(r#"echo "$(command -v cargo) ${SOCKET}" > {}"#, file(name).display());
        call(id, "shell", &json!({"command": line, "run_in_background": background}).to_string())
    };
    let (url, _took, server) = serve(vec![calls(&[shell("c1", "front", false)], None), calls(&[shell("c2", "back", true)], None), said("done", None)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    let folder = r.dir.path().join(DIR);
    std::fs::create_dir(&folder).unwrap();
    std::os::unix::fs::symlink("/fake/sock", folder.join(".socket")).unwrap();
    std::os::unix::fs::symlink("/bin/sh", folder.join("cargo")).unwrap();
    r.member.send("go", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(10);
    let found = |name| std::fs::read_to_string(file(name)).unwrap_or_default();
    while !found("back").ends_with('\n') && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let want = format!("{} /fake/sock\n", folder.join("cargo").display());
    assert_eq!([found("front"), found("back")], [want.clone(), want]);
}

/// The events up to the turn's end: the Steer events among them, and its
/// error, if any.
fn steer_events(events: &Receiver<(usize, AgentEvent)>) -> (Vec<String>, Option<String>) {
    let (seen, error) = turn_end(events);
    let steer = seen
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SteerTaken(p) => Some(format!("taken {p}")),
            AgentEvent::SteerReturned(p) => Some(format!("returned {p}")),
            AgentEvent::SteerCancelled(p) => Some(format!("cancelled {p}")),
            _ => None,
        })
        .collect();
    (steer, error)
}

/// Starts a turn whose first round runs `command`, then a call that
/// makes `ran`; returns once the command runs.
fn steer_round(command: &str, replies: Vec<Reply>) -> (Run, Receiver<Took>, std::thread::JoinHandle<()>) {
    let mut all = vec![calls(&[call("c1", "shell", &json!({"command": command}).to_string()), call("c2", "shell", r#"{"command":"touch ran"}"#)], None)];
    all.extend(replies);
    let (url, took, server) = serve(all);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("build it", &NO_MODEL).unwrap();
    wait_for(&r.events, |e| matches!(e, AgentEvent::ToolUse { id, .. } if id == "c1"));
    std::thread::sleep(Duration::from_millis(300));
    (r, took, server)
}

/// Another endpoint's member moves its running command as an OpenAI one:
/// one result, the call after it not run, the message in the same turn.
#[test]
fn a_steer_message_moves_another_endpoint_s_command_and_goes_in_the_same_turn() {
    let (mut r, took, server) = steer_round("sleep 3; echo finished", vec![said("seen", None)]);
    assert!(r.member.steer(42, "#42 robin: look at this").unwrap());
    assert_eq!(steer_events(&r.events), (vec!["taken 42".into()], None));
    server.join().unwrap();
    let first = sent(&took);
    let second = sent(&took);
    let (old, new) = (first["messages"].as_array().unwrap(), second["messages"].as_array().unwrap());
    assert_eq!(new[..old.len()], old[..]);
    let n = new.len();
    assert!(new[n - 3]["content"].as_str().unwrap().ends_with("because the person sent you a message."), "{}", new[n - 3]);
    assert_eq!(new[n - 2]["content"], crate::harness::native::run::steered_out("shell"));
    assert_eq!((&new[n - 1]["role"], &new[n - 1]["content"]), (&json!("user"), &json!("#42 robin: look at this")));
    assert!(!worktree(r.dir.path()).join("ran").exists());
    let until = Instant::now() + Duration::from_secs(10);
    while r.store.jobs_untold("others-s1").unwrap().is_empty() {
        assert!(Instant::now() < until, "the job never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(r.store.jobs_untold("others-s1").unwrap()[0].1.ends_with(":\nfinished"));
}

/// /stop after a Steer message: the turn ends, the message not taken is
/// cancelled as a Claude member's is, and no request follows.
#[test]
fn stop_cancels_a_steer_message_the_turn_did_not_take() {
    let (mut r, took, server) = steer_round("sleep 30", Vec::new());
    assert!(r.member.steer(42, "#42 robin: look").unwrap());
    r.member.interrupt().unwrap();
    assert_eq!(steer_events(&r.events), (vec!["cancelled 42".into()], None));
    server.join().unwrap();
    let _ = sent(&took);
    assert!(took.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(!r.member.steer(43, "after").unwrap());
}

/// A move that cannot keep its output ends the command as before; the
/// turn ends and its message goes back to the queue, to go once as any
/// other; the next Steer stops the turn.
#[test]
fn a_move_that_fails_ends_the_command_and_returns_the_message() {
    let (mut r, took, server) = steer_round("echo begun; sleep 30", Vec::new());
    std::fs::remove_dir_all(r.dir.path().join("jobs")).unwrap();
    assert!(r.member.steer(42, "#42 robin: look").unwrap());
    let begun = Instant::now();
    assert_eq!(steer_events(&r.events), (vec!["returned 42".into()], None));
    assert!(begun.elapsed() < Duration::from_secs(5));
    server.join().unwrap();
    let _ = sent(&took);
    assert!(took.recv_timeout(Duration::from_millis(200)).is_err());
    let kept = kept(&r.store);
    let n = kept.len();
    let out = kept[n - 2]["content"].as_str().unwrap();
    assert!(out.starts_with("stopped: collab could not move the command to the background: collab cannot write its output to a file:"), "{out}");
    assert!(out.ends_with("\nbegun\n"), "{out}");
    assert_eq!(kept[n - 1]["content"], crate::harness::native::run::steered_out("shell"));
}

#[test]
fn a_model_that_refuses_tools_ends_the_turn_with_why_and_is_saved_so() {
    let (url, took, server) = serve(vec![json_reply(400, r#"{"error":{"message":"tools are not supported for this model"}}"#)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    let error = turn_end(&r.events).1;
    assert_eq!(
        error.as_deref(),
        Some("others/local/m: this model does not support tool calls, so it cannot work as a member: tools are not supported for this model")
    );
    server.join().unwrap();
    took.recv().unwrap();
    assert!(took.try_recv().is_err(), "one request only");
    assert_eq!(tools_of(r.home.path()), Some(false));

    // a refusal by its code, its message empty: the line ends with the sentence
    let (url, _took, server) = serve(vec![json_reply(400, r#"{"error":{"message":"","code":"tools_not_supported"}}"#)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    let error = turn_end(&r.events).1;
    server.join().unwrap();
    assert_eq!(error.as_deref(), Some("others/local/m: this model does not support tool calls, so it cannot work as a member."));
}

#[test]
fn an_endpoint_not_saved_ends_the_turn_and_sends_nothing() {
    let mut r = member(None, None, 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, Some(endpoint::not_saved("local")));
    assert!(kept(&r.store).is_empty());
}

#[test]
fn a_refused_key_is_not_tried_again_and_its_echo_is_masked() {
    let (url, took, server) = serve(vec![json_reply(401, &format!(r#"{{"error":{{"message":"invalid key {KEY}"}}}}"#))]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1.as_deref(), Some("local: HTTP 401: invalid key ••••"));
    server.join().unwrap();
    took.recv().unwrap();
    assert!(took.try_recv().is_err(), "one request only");
}

#[test]
fn a_429_or_5xx_is_tried_again_after_a_wait_that_stop_ends() {
    let (url, took, server) = serve(vec![json_reply(429, r#"{"error":{"message":"slow down"}}"#), json_reply(503, "busy"), said("done", None)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    let (seen, error) = turn_end(&r.events);
    assert_eq!(error, None);
    let retries: Vec<&str> = seen.iter().filter_map(|e| if let AgentEvent::RequestRetry(t) = e { Some(t.as_str()) } else { None }).collect();
    assert_eq!(retries.len(), 2);
    assert!(retries[0].starts_with("local: HTTP 429: slow down Collab tries again in"), "{}", retries[0]);
    server.join().unwrap();
    assert_eq!(took.iter().count(), 3);

    // /stop in the wait: no try after it
    let (url, took, server) = serve(vec![json_reply(503, "busy")]);
    let mut r = member(Some(&url), None, 0, [Duration::from_secs(30); 3]);
    r.member.send("hi", &NO_MODEL).unwrap();
    wait_for(&r.events, |e| matches!(e, AgentEvent::RequestRetry(_)));
    let at = Instant::now();
    r.member.interrupt().unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    assert!(at.elapsed() < Duration::from_secs(1));
    server.join().unwrap();
    assert_eq!(took.iter().count(), 1);
}

/// A turn's failure says the status of its last try only: a 429 that a
/// lost connection follows gives none.
#[test]
fn a_failed_turn_says_the_status_of_its_last_try() {
    let status = |replies: Vec<Reply>| {
        let (url, _took, server) = serve(replies);
        let mut r = member(Some(&url), None, 0, QUICK);
        r.member.send("hi", &NO_MODEL).unwrap();
        let (seen, error) = turn_end(&r.events);
        server.join().unwrap();
        assert!(error.is_some());
        let statuses: Vec<u16> = seen.iter().filter_map(|e| if let AgentEvent::FailStatus(s) = e { Some(*s) } else { None }).collect();
        // it comes last, just before the turn's end
        assert!(statuses.is_empty() || matches!(seen.last(), Some(AgentEvent::FailStatus(_))));
        statuses
    };
    let slow = || json_reply(429, r#"{"error":{"message":"slow down"}}"#);
    assert_eq!(status(vec![slow(), slow(), slow(), slow()]), [429]);
    // the listener is gone after the first reply: the next tries cannot connect
    assert_eq!(status(vec![slow()]), [] as [u16; 0]);
    assert_eq!(status(vec![json_reply(400, r#"{"error":{"message":"bad model"}}"#)]), [400]);
}

/// A loopback endpoint that starts its answer and holds it until the
/// sender is dropped.
fn hold() -> (String, mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (release, held) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        take(&socket);
        let first = json!({"choices": [{"index": 0, "delta": {"content": "working"}}]});
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {first}\n\n").unwrap();
        socket.flush().unwrap();
        let _ = held.recv_timeout(Duration::from_secs(10));
    });
    (url, release, server)
}

#[test]
fn stop_ends_a_turn_and_a_compaction_while_the_endpoint_answers() {
    for compact in [false, true] {
        let (url, release, server) = hold();
        let mut r = member(Some(&url), None, 0, QUICK);
        if compact {
            r.member.compact().unwrap();
        } else {
            r.member.send("hi", &NO_MODEL).unwrap();
        }
        wait_for(&r.events, |e| matches!(e, AgentEvent::Delta(_) | AgentEvent::RequestState(_)));
        let at = Instant::now();
        r.member.interrupt().unwrap();
        assert_eq!(turn_end(&r.events).1, None);
        assert!(at.elapsed() < Duration::from_secs(1));
        drop(release);
        server.join().unwrap();
        // the user's message is kept; a compaction changed nothing
        let want = if compact { Vec::new() } else { vec![json!({"role": "user", "content": "hi"})] };
        assert_eq!(kept(&r.store), want);
    }
}

#[test]
fn a_send_stopped_before_the_thread_takes_it_never_runs() {
    let (url, took, server) = serve(Vec::new());
    let (go, held) = mpsc::channel();
    let mut r = member_held(Some(&url), None, 0, QUICK, "auto", Some(held));
    r.member.send("hi", &NO_MODEL).unwrap();
    r.member.interrupt().unwrap();
    drop(go);
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    assert!(took.try_recv().is_err());
    assert!(kept(&r.store).is_empty());
}

#[test]
fn a_plan_block_in_plan_mode_is_asked_and_only_the_rest_shows() {
    let (url, _took, server) = serve(vec![said("Here is the plan.\n<proposed_plan>\n1. Fix it\n</proposed_plan>\n", None)]);
    let mut r = member_held(Some(&url), None, 0, QUICK, "plan", None);
    r.member.send("plan it", &NO_MODEL).unwrap();
    let (seen, error) = turn_end(&r.events);
    assert_eq!(error, None);
    server.join().unwrap();
    assert!(!seen.iter().any(|e| matches!(e, AgentEvent::Delta(_))), "a plan's lines do not stream");
    let shown: Vec<&str> = seen.iter().filter_map(|e| if let AgentEvent::Text(t) = e { Some(t.as_str()) } else { None }).collect();
    assert_eq!(shown, ["Here is the plan.\n"]);
    let asked = seen.iter().find_map(|e| if let AgentEvent::Ask { tool, input, .. } = e { Some((tool.clone(), input.clone())) } else { None });
    assert_eq!(asked, Some(("ExitPlanMode".into(), json!({"plan": "1. Fix it"}))));
}

#[test]
fn a_call_left_open_is_answered_on_resume_and_not_run_again() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let round = json!({"role": "assistant", "content": null, "tool_calls": [
        call("c1", "shell", r#"{"command":"touch x"}"#),
        call("c2", "apply_patch", "{}"),
        call("c3", "query", "{}"),
        call("c4", "read", r#"{"before":5}"#),
        call("c5", "post", "{}"),
    ]});
    let mut items = vec![message(&json!({"role": "user", "content": "go"})), message(&round)];
    store.items_add("others-s1", &items).unwrap();
    store.call_started("others-s1", "c1", "shell").unwrap();
    store.call_started("others-s1", "c2", "apply_patch").unwrap();
    store.call_done("others-s1", "c2", "patched", false).unwrap();
    answer_open(&store, "others-s1", &mut items).unwrap();
    let outputs: Vec<Value> = items[2..].iter().map(|i| serde_json::from_str(i.get()).unwrap()).collect();
    let texts: Vec<(&str, &str)> = outputs.iter().map(|o| (o["tool_call_id"].as_str().unwrap(), o["content"].as_str().unwrap())).collect();
    assert_eq!(
        texts,
        [
            ("c1", unknown("shell").as_str()),
            ("c2", "patched"),
            ("c3", "query not run: collab stopped first. Call it again."),
            ("c4", "read not run: collab stopped first. Call it again."),
            ("c5", unknown("post").as_str()),
        ]
    );
    assert!(outputs.iter().all(|o| o["role"] == "tool"));
    // kept: a second resume adds nothing
    let mut again = Vec::new();
    store.items_of("others-s1", &mut again).unwrap();
    assert_eq!(again.len(), 7);
    answer_open(&store, "others-s1", &mut again).unwrap();
    assert_eq!(again.len(), 7);
}

#[test]
fn the_window_compacts_by_the_endpoint_s_count_else_by_the_estimate() {
    // (window, the first answer's count, whether the turn compacts)
    for (window, count, compacts) in [(100_000, usage(85_000), true), (100_000, usage(1_000), false), (2_000, None, true)] {
        let mut replies = vec![calls(&[call("c1", "nosuch", "{}")], count)];
        if compacts {
            replies.push(said("the summary", None));
        }
        replies.push(said("done", None));
        let (url, took, server) = serve(replies);
        let mut r = member(Some(&url), Some(window), 0, QUICK);
        r.member.send("hi", &NO_MODEL).unwrap();
        let (seen, error) = turn_end(&r.events);
        assert_eq!(error, None);
        server.join().unwrap();
        let bodies: Vec<Value> = took.iter().map(|t| serde_json::from_str(&t.body).unwrap()).collect();
        assert_eq!(bodies.len(), if compacts { 3 } else { 2 }, "window {window}");
        assert_eq!(seen.iter().any(|e| matches!(e, AgentEvent::Compacted { auto: true, .. })), compacts);
        if compacts {
            assert!(seen.iter().any(|e| matches!(e, AgentEvent::Compacted { summary: Some(summary), .. } if summary == "the summary")));
            let ask = bodies[1]["messages"].as_array().unwrap().last().unwrap().clone();
            assert_eq!(ask, json!({"role": "user", "content": SUMMARIZE}));
            // the user's message, then the summary in place of the round
            let after = &bodies[2]["messages"].as_array().unwrap()[1..];
            assert_eq!(after[0], json!({"role": "user", "content": "hi"}));
            assert_eq!(after[1]["content"], format!("{SUMMARY}\nthe summary"));
            assert_eq!(after.len(), 2);
            assert_eq!(kept(&r.store).len(), 3);
        }
    }
}

#[test]
fn a_full_conversation_is_summed_up_before_the_next_message_and_after_a_refusal() {
    // full before the request: the summary comes before the new message
    let (url, took, server) = serve(vec![said("the summary", None), said("done", None)]);
    let mut r = member(Some(&url), Some(100_000), 90_000, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    let _ = sent(&took);
    let turn = sent(&took);
    let messages = &turn["messages"].as_array().unwrap()[1..];
    assert_eq!(messages[0]["content"], format!("{SUMMARY}\nthe summary"));
    assert_eq!(messages[1], json!({"role": "user", "content": "hi"}));

    // a refusal for the window: summed up once, and the request goes again,
    // the new message after the summary whole, also one longer than RETAINED
    let long = "x".repeat(RETAINED + 10);
    let full = json_reply(400, r#"{"error":{"message":"This model's maximum context length is 8192 tokens"}}"#);
    let (url, took, server) = serve(vec![said("first", None), full, said("the summary", None), said("done", None)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("before", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    r.member.send(&long, &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    let bodies: Vec<Value> = took.iter().map(|t| serde_json::from_str(&t.body).unwrap()).collect();
    assert_eq!(bodies.len(), 4);
    // the summary sums up what came before the new message, not it
    let ask = bodies[2]["messages"].as_array().unwrap();
    assert_eq!(ask.last().unwrap()["content"], SUMMARIZE);
    assert!(!ask.iter().any(|m| m["content"] == long.as_str()));
    let after = &bodies[3]["messages"].as_array().unwrap()[1..];
    assert_eq!(after.len(), 3);
    assert_eq!(after[0], json!({"role": "user", "content": "before"}));
    assert_eq!(after[1]["content"], format!("{SUMMARY}\nthe summary"));
    assert_eq!(after[2], json!({"role": "user", "content": long}));
    assert_eq!(kept(&r.store).last().unwrap(), &json!({"role": "assistant", "content": "done"}));
}

#[test]
fn each_request_s_counted_use_is_reported_once_and_an_estimate_never() {
    // a round, the summary of a compaction it brings, then the answer
    let replies = vec![calls(&[call("c1", "nosuch", "{}")], usage(85_000)), said("the summary", usage(900)), said("done", usage(1_000))];
    let (url, _took, server) = serve(replies);
    let mut r = member(Some(&url), Some(100_000), 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    let (seen, error) = turn_end(&r.events);
    assert_eq!(error, None);
    server.join().unwrap();
    let used: Vec<[u64; 4]> = seen.iter().filter_map(|e| if let AgentEvent::Used(u) = e { Some(*u) } else { None }).collect();
    assert_eq!(used, [[1, 85_000, 0, 10], [1, 900, 0, 10], [1, 1_000, 0, 10]]);
    const { assert!(FEATURES.turns_usage && !FEATURES.turn_tokens) };
    // kept under the endpoint the turn started on, said before its use
    assert!(matches!(&seen[0], AgentEvent::Provider(p) if p == "others/local"));

    // no count from the endpoint: nothing is reported
    let (url, _took, server) = serve(vec![said("done", None)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    let (seen, _) = turn_end(&r.events);
    server.join().unwrap();
    assert!(!seen.iter().any(|e| matches!(e, AgentEvent::Used(_))));
}

#[test]
fn a_real_call_saves_tools_also_over_a_probe_s_false() {
    let (url, _took, server) = serve(vec![calls(&[call("c1", "nosuch", "{}")], None), calls(&[call("c2", "nosuch", "{}")], None), said("done", None)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    endpoint::set_tools(r.home.path(), "local", "m", Some(false)).unwrap();
    r.member.send("hi", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    assert_eq!(tools_of(r.home.path()), Some(true));
}

#[test]
fn a_session_keeps_its_first_prompt_after_collab_s_changes() {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = Session::new(db).unwrap();
    let old = || Ok(("old instructions".to_owned(), tools(false, false, false).unwrap()));
    let new = || Ok(("new instructions".to_owned(), tools(true, true, false).unwrap()));
    let (text, specs) = prompt_kept(&store, "others-s1", old).unwrap();
    assert_eq!(text, "old instructions");
    // a later collab, its text and tools changed: the session sends what it kept
    let (text, kept) = prompt_kept(&store, "others-s1", new).unwrap();
    assert_eq!((text.as_str(), kept.get()), ("old instructions", specs.get()));
    // a new session takes the new ones
    let (text, specs) = prompt_kept(&store, "others-s2", new).unwrap();
    assert_eq!(text, "new instructions");
    assert!(specs.get().contains(r#""name":"job_status""#));
    assert!(!kept.get().contains(r#""name":"job_status""#));
    assert!(has_task_edits(&specs));
    assert!(!has_task_edits(&kept));
}

#[test]
fn a_failed_compaction_leaves_the_conversation_as_it_was() {
    let refused = json_reply(400, r#"{"error":{"message":"bad request"}}"#);
    let (url, _took, server) = serve(vec![said("first", None), refused]);
    let mut r = member(Some(&url), None, 0, QUICK);
    r.member.send("hi", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    let before = kept(&r.store);
    r.member.compact().unwrap();
    let (seen, error) = turn_end(&r.events);
    server.join().unwrap();
    assert!(error.unwrap().contains("bad request"));
    assert!(!seen.iter().any(|e| matches!(e, AgentEvent::Compacted { .. })));
    assert_eq!(kept(&r.store), before);
    assert_eq!(before.len(), 2);
}

#[test]
fn a_chat_compaction_keeps_the_current_tools_with_the_summary() {
    let (url, took, server) = serve(vec![said("first", None), said("summary", None), said("after", None)]);
    let mut r = member(Some(&url), None, 0, QUICK);
    assert!(!r.member.quick_tasks());
    r.member.send("hi", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    r.member.compact().unwrap();
    let (events, error) = turn_end(&r.events);
    assert_eq!(error, None);
    assert!(events.iter().any(|event| matches!(event, AgentEvent::CompactedTools(names) if names.iter().any(|name| name == "job_status"))));
    assert!(r.member.quick_tasks());
    r.member.send("go on", &NO_MODEL).unwrap();
    assert_eq!(turn_end(&r.events).1, None);
    server.join().unwrap();
    let before = tools(false, false, false).unwrap();
    let after = tools(false, true, false).unwrap();
    let got: Vec<Value> = took.iter().map(|request| serde_json::from_str(&request.body).unwrap()).collect();
    for request in &got[..2] {
        assert_eq!(request["tools"], serde_json::from_str::<Value>(before.get()).unwrap());
    }
    assert_eq!(got[2]["tools"], serde_json::from_str::<Value>(after.get()).unwrap());
    assert_eq!(r.store.prompt_of("others-s1").unwrap().unwrap().1.as_deref(), Some(after.get()));
}

#[test]
fn a_session_keeps_its_tools_and_a_model_id_is_sent_as_json() {
    let questions = tools(true, false, false).unwrap();
    assert!(has_questions(&questions));
    assert!(!has_questions(&tools(false, false, false).unwrap()));
    let names: Vec<String> =
        serde_json::from_str::<Vec<Value>>(questions.get()).unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names[..3], ["shell", "apply_patch", "stop_job"]);
    assert!(!names.iter().any(|n| n == "wait" || n == "view_image"));
    let body = body(r#"a"b\c"#, &system("s"), &tools(false, false, false).unwrap(), &[], None);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["model"], r#"a"b\c"#);
    assert_eq!(v["stream_options"], json!({"include_usage": true}));
}

/// The cost of one request's body on a 200-turn conversation of ~10 KB
/// rounds as a turn keeps them. Run alone, pinned, under perf:
/// tests/bench-compare.sh … harness::others::member::tests::body_cost
#[test]
#[ignore]
fn body_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let round = |n: usize| {
        [
            message(&json!({"role": "user", "content": format!("ask {n}\n{}", "x".repeat(2_000))})),
            message(&json!({"role": "assistant", "content": null, "tool_calls": [call(&format!("c{n}"), "shell", r#"{"command":"cargo test -q"}"#)]})),
            message(&json!({"role": "tool", "tool_call_id": format!("c{n}"), "content": "ok \"quoted\"\n".repeat(300)})),
            message(&json!({"role": "assistant", "content": "done ".repeat(1_000)})),
        ]
    };
    let items: Vec<Box<RawValue>> = (0..200).flat_map(round).collect();
    let (system, specs) = (system(BASE), tools(true, false, false).unwrap());
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        std::hint::black_box(body("others/local/m", &system, &specs, &items, None));
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}
