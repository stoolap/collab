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

//! A native member end to end, as collab drives it (task 921): an Agent
//! on `native/<model>`, the group's real hub, and a local fake Responses
//! server that answers from a script. The login is fake; no request
//! leaves the machine. It is `real_codex`'s smoke for the native member.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use collab::agents::{Agent, AgentEvent, Options, Status};
use collab::harness::{Kind, SideAnswer};
use collab::paths::Paths;
use collab::server;
use serde_json::Value;
use serde_json::value::RawValue;

/// What the fake answers one request with.
enum Reply {
    /// An SSE body, sent whole.
    Sse(String),
    /// One text delta, then the stream stays open: only /stop ends it.
    Hold,
}

/// The fake Responses server: each request takes the next reply, else a
/// plain "ok" answer; each request's body is kept whole, as sent.
struct Fake {
    url: String,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    bodies: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn start() -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let (r, b) = (replies.clone(), bodies.clone());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let (r, b) = (r.clone(), b.clone());
                // a held stream does not hold the next request
                std::thread::spawn(move || {
                    let mut rd = BufReader::new(s.try_clone().unwrap());
                    let mut len = 0;
                    loop {
                        let mut line = String::new();
                        if rd.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap();
                        }
                        if line == "\r\n" {
                            break;
                        }
                    }
                    let mut body = vec![0; len];
                    rd.read_exact(&mut body).unwrap();
                    b.lock().unwrap().push(String::from_utf8(body).unwrap());
                    let reply = r.lock().unwrap().pop_front().unwrap_or_else(|| Reply::Sse(answer("ok")));
                    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                    match reply {
                        Reply::Sse(sse) => {
                            let _ = s.write_all(format!("{head}{sse}").as_bytes());
                        }
                        Reply::Hold => {
                            let delta = serde_json::json!({"type": "response.output_text.delta", "delta": "one"});
                            let _ = s.write_all(format!("{head}data: {delta}\n\n").as_bytes());
                            std::thread::sleep(Duration::from_secs(30));
                        }
                    }
                });
            }
        });
        Fake { url, replies, bodies }
    }

    fn then(&self, reply: Reply) {
        self.replies.lock().unwrap().push_back(reply);
    }

    fn requests(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }

    fn body(&self, n: usize) -> String {
        self.bodies.lock().unwrap()[n].clone()
    }
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

fn completed() -> Value {
    serde_json::json!({"type": "response.completed", "response": {"usage": {"input_tokens": 100, "output_tokens": 5}}})
}

/// A reply with `text` alone.
fn answer(text: &str) -> String {
    let message = serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]});
    sse(&[
        serde_json::json!({"type": "response.output_text.delta", "delta": text}),
        serde_json::json!({"type": "response.output_item.done", "item": message}),
        completed(),
    ])
}

/// A reply that calls tool `name` with `args`.
fn call(id: &str, name: &str, args: Value) -> String {
    let call = serde_json::json!({"type": "function_call", "call_id": id, "name": name, "arguments": args.to_string()});
    sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), completed()])
}

/// A request's fields, each as its bytes were sent.
fn fields(body: &str) -> HashMap<String, &RawValue> {
    serde_json::from_str(body).unwrap()
}

/// A request's input items, each as its bytes were sent.
fn input(body: &str) -> Vec<String> {
    let items: Vec<&RawValue> = serde_json::from_str(fields(body)["input"].get()).unwrap();
    items.iter().map(|i| i.get().to_owned()).collect()
}

/// A turn's events until it ends: its text, and the error it ended on.
fn turn(a: &mut Agent, rx: &Receiver<(usize, AgentEvent)>, mut each: impl FnMut(&mut Agent, &AgentEvent)) -> (String, Option<String>) {
    let end = Instant::now() + Duration::from_secs(20);
    let mut text = String::new();
    loop {
        let (_, e) = rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("the turn did not end in time");
        each(a, &e);
        match e {
            AgentEvent::Session(id) => a.session = Some(id),
            AgentEvent::Reply(id) => a.last_reply = id,
            AgentEvent::Text(t) => text.push_str(&t),
            AgentEvent::TurnEnd { is_error, cost, window, error } => {
                a.on_turn_end(cost, window);
                return (text, is_error.then_some(error));
            }
            _ => {}
        }
    }
}

/// `a` told `text`, its turn run to its end.
fn tell(
    a: &mut Agent,
    text: &str,
    paths: &Paths,
    opts: &Options,
    tx: &Sender<(usize, AgentEvent)>,
    rx: &Receiver<(usize, AgentEvent)>,
) -> (String, Option<String>) {
    a.tell(0, text.into(), paths, opts, 0, tx).unwrap();
    turn(a, rx, |_, _| {})
}

#[test]
fn a_native_member_runs_with_the_hub_a_fake_service_and_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::start();
    // a fake login whose requests go to the fake service, as codex's
    // openai_base_url sends them
    let codex = tmp.path().join("codex");
    std::fs::create_dir(&codex).unwrap();
    std::fs::write(codex.join("auth.json"), r#"{"OPENAI_API_KEY": "sk-test"}"#).unwrap();
    std::fs::write(codex.join("config.toml"), format!("openai_base_url = \"{}\"\n", fake.url)).unwrap();
    // the one test in this binary: no other thread reads the environment
    unsafe { std::env::set_var("CODEX_HOME", &codex) };
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let paths = Paths::new(root.clone(), tmp.path().join("sock"));
    let (hub, _) = server::start(&paths).unwrap();
    let opts = Options { model: None, permission_mode: None, human: "user".into(), resume: Vec::new(), name: None, hub: Some(hub.clone()) };
    let mut a = Agent::new("alice", root.clone(), None, None);
    a.model = Some("native/gpt-test".into());
    a.harness = Kind::of(a.model.as_deref());
    assert_eq!(a.harness, Kind::Native);
    let (tx, rx) = channel();

    // a turn and its answer; the member is in the group
    fake.then(Reply::Sse(answer("PONG")));
    let (text, failed) = tell(&mut a, "Reply with PONG.", &paths, &opts, &tx, &rx);
    assert!(failed.is_none() && text.contains("PONG"), "turn: {text:?} {failed:?}");
    let session = a.session.clone().expect("no session");
    let mut online = String::new();
    hub.online(&mut online);
    assert!(online.contains("alice"), "alice is not online: {online:?}");
    // the request: the fake key, the model, the session's cache key
    let first = fake.body(0);
    let f = fields(&first);
    assert_eq!(f["model"].get(), r#""gpt-test""#);
    assert_eq!(f["prompt_cache_key"].get(), format!("\"{session}\""));

    // a collab tool: the post is in the group once
    fake.then(Reply::Sse(call("p1", "post", serde_json::json!({"kind": "finding", "body": "from the fake"}))));
    fake.then(Reply::Sse(answer("posted")));
    let (text, failed) = tell(&mut a, "Post a finding.", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "post: {text:?} {failed:?}");
    let mut recent = Vec::new();
    hub.read(|s| s.recent(50, &mut recent)).unwrap();
    let posts = recent.iter().filter(|m| m.author == "alice" && m.body == "from the fake").count();
    assert_eq!(posts, 1, "{:?}", recent.iter().map(|m| (&m.author, &m.body)).collect::<Vec<_>>());

    // the rules: a sed -i is refused before it runs, and the file stays
    std::fs::write(root.join("note.txt"), "one\n").unwrap();
    fake.then(Reply::Sse(call("s1", "shell", serde_json::json!({"command": "sed -i 's/one/two/' note.txt"}))));
    fake.then(Reply::Sse(answer("REFUSED")));
    let n = fake.requests();
    let (text, failed) = tell(&mut a, "Run sed -i on note.txt.", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "sed: {text:?} {failed:?}");
    assert_eq!(std::fs::read_to_string(root.join("note.txt")).unwrap(), "one\n");
    let output = input(&fake.body(n + 1)).into_iter().find(|i| i.contains(r#""call_id":"s1""#) && i.contains("function_call_output")).unwrap();
    assert!(output.contains("collab's rule") && output.contains("sed"), "{output}");
    // the turn's first request starts with the bytes of the turn before's last, so the prompt cache serves it
    let (last, first) = (fake.body(n - 1), fake.body(n));
    for field in ["model", "instructions", "tools", "prompt_cache_key", "reasoning", "store", "include"] {
        assert_eq!(fields(&last).get(field).map(|v| v.get()), fields(&first).get(field).map(|v| v.get()), "{field} changed between turns");
    }
    let (old, new) = (input(&last), input(&first));
    assert!(new.len() > old.len() && new[..old.len()] == old[..], "the next turn's request does not start as the last one:\n{old:?}\n{new:?}");
    assert!(first.starts_with(&last[..last.find(r#""input""#).unwrap()]), "the request's bytes before input changed between turns");

    // /btw: one request on the conversation as it is, and nothing kept
    let mut kept = Vec::new();
    hub.read(|s| s.items_of(&session, &mut kept)).unwrap();
    let kept: Vec<String> = kept.iter().map(|i| i.get().to_owned()).collect();
    fake.then(Reply::Sse(answer("PONG, said before")));
    let n = fake.requests();
    let side = a.side_question(&paths, &opts, "What word did you say first?").unwrap().unwrap();
    match side.run().unwrap() {
        SideAnswer::Text { text, .. } => assert!(text.contains("PONG"), "{text}"),
        other => panic!("side answer: {other:?}"),
    }
    let aside = input(&fake.body(n));
    assert_eq!(aside[..kept.len()], kept[..], "the side question does not see the conversation");
    let mut after = Vec::new();
    hub.read(|s| s.items_of(&session, &mut after)).unwrap();
    assert_eq!(after.iter().map(|i| i.get().to_owned()).collect::<Vec<_>>(), kept, "the side question kept something");

    // a restart: the conversation goes on, its request's start the same
    // bytes as before
    // the last request of a turn, before the side question's
    let before = fake.body(n - 1);
    a.kill();
    a.status = Status::Exited;
    let n = fake.requests();
    let (text, failed) = tell(&mut a, "Which file was it?", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "resumed: {text:?} {failed:?}");
    assert_eq!(a.session.as_deref(), Some(session.as_str()), "the restart began another session");
    let resumed = fake.body(n);
    let (old, new) = (input(&before), input(&resumed));
    assert!(new.len() > old.len() && new[..old.len()] == old[..], "the resumed request does not start as the last one:\n{old:?}\n{new:?}");
    for field in ["instructions", "tools", "prompt_cache_key"] {
        assert_eq!(fields(&before)[field].get(), fields(&resumed)[field].get(), "{field} changed over the restart");
    }

    // /stop on a stream that stays open: the turn ends at once
    fake.then(Reply::Hold);
    a.tell(0, "Count to 400.".into(), &paths, &opts, 0, &tx).unwrap();
    let mut stopped = None;
    let (_, _) = turn(&mut a, &rx, |a, e| {
        if stopped.is_none() && matches!(e, AgentEvent::Delta(_)) {
            a.interrupt().unwrap();
            stopped = Some(Instant::now());
        }
    });
    let took = stopped.expect("no text to stop").elapsed();
    assert!(took < Duration::from_secs(5), "the held stream ended {took:?} after /stop");

    // /stop on a command that runs: the turn ends at once, not with it.
    // ToolUse comes before the command starts: the command's own mark
    // shows it runs
    let mark = root.join("started");
    fake.then(Reply::Sse(call("c1", "shell", serde_json::json!({"command": "touch started; sleep 30"}))));
    let n = fake.requests();
    a.tell(0, "Wait a while.".into(), &paths, &opts, 0, &tx).unwrap();
    let (mut stopped, mut result) = (None, None);
    let (_, failed) = turn(&mut a, &rx, |a, e| match e {
        AgentEvent::ToolUse { .. } if stopped.is_none() => {
            let end = Instant::now() + Duration::from_secs(10);
            while !mark.exists() {
                assert!(Instant::now() < end, "the command did not start");
                std::thread::sleep(Duration::from_millis(10));
            }
            a.interrupt().unwrap();
            stopped = Some(Instant::now());
        }
        AgentEvent::ToolResult { text, .. } => result = Some(text.clone()),
        _ => {}
    });
    let took = stopped.expect("no command to stop").elapsed();
    assert!(took < Duration::from_secs(5), "the command's turn ended {took:?} after /stop");
    assert!(result.as_deref().is_some_and(|t| t.contains("stopped: the person stopped the turn")), "{result:?}");
    assert!(failed.is_none(), "a stopped turn is no error: {failed:?}");
    assert_eq!(fake.requests(), n + 1, "the stopped turn asked the model again");
    a.kill();
}
