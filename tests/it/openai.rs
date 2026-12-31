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

//! An OpenAI member end to end, as collab drives it: an Agent
//! on `openai/<model>`, the group's real hub, and a local fake Responses
//! server that answers from a script. The login is fake; no request
//! leaves the machine. It is `real_codex`'s smoke for the OpenAI member.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use collab::agents::{Agent, Options, Status};
use collab::harness::{Kind, SideAnswer};
use collab::platform::paths::Paths;
use collab::runtime::member::{AgentEvent, sign_in::Provider};
use collab::runtime::server;
use serde_json::Value;
use serde_json::value::RawValue;

/// What the fake answers one request with.
enum Reply {
    /// An SSE body, sent whole.
    Sse(String),
    /// One text delta, then the stream stays open: only /stop ends it.
    Hold,
    /// A refusal: its status and JSON body.
    Refuse(u16, Value),
}

/// The fake Responses server: each request takes the next reply, else a
/// plain "ok" answer; each request's head and body are kept whole, as
/// sent.
struct Fake {
    url: String,
    replies: Arc<Mutex<VecDeque<Reply>>>,
    heads: Arc<Mutex<Vec<String>>>,
    bodies: Arc<Mutex<Vec<String>>>,
    lists: Arc<std::sync::atomic::AtomicUsize>,
}

impl Fake {
    fn start() -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let (heads, bodies) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let lists = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (r, h, b, l1) = (replies.clone(), heads.clone(), bodies.clone(), lists.clone());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let (r, h, b, l2) = (r.clone(), h.clone(), b.clone(), l1.clone());
                // a held stream does not hold the next request
                std::thread::spawn(move || {
                    let mut rd = BufReader::new(s.try_clone().unwrap());
                    let (mut len, mut head) = (0, String::new());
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
                        head.push_str(&line);
                    }
                    // the models list a member reads as it starts, as
                    // codex-rs's ModelsResponse has it: kept apart, counted
                    if head.starts_with("GET /v1/models ") {
                        let models = serde_json::json!({"models": [
                            {"slug": "gpt-test", "display_name": "GPT Test", "visibility": "list", "context_window": 123456, "shell_type": "shell_command"},
                            {"slug": "gpt-hidden", "display_name": "Hidden", "visibility": "hide", "context_window": 1},
                        ]})
                        .to_string();
                        l2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{models}", models.len());
                        return;
                    }
                    if head.starts_with("POST /api/accounts/oauth/token ") {
                        let mut ignored = vec![0; len];
                        rd.read_exact(&mut ignored).unwrap();
                        let body = r#"{"error":{"code":"invalid_grant"}}"#;
                        let _ = write!(s, "HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                        return;
                    }
                    let mut body = vec![0; len];
                    rd.read_exact(&mut body).unwrap();
                    // the head first: a test that waits for the body reads both
                    h.lock().unwrap().push(head);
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
                        Reply::Refuse(status, body) => {
                            let body = body.to_string();
                            let _ =
                                write!(s, "HTTP/1.1 {status} No\r\nx-request-id: req-1\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                        }
                    }
                });
            }
        });
        Fake { url, replies, heads, bodies, lists }
    }

    /// How many models lists were asked for.
    fn lists(&self) -> usize {
        self.lists.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn head(&self, n: usize) -> String {
        self.heads.lock().unwrap()[n].clone()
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

/// A reply that calls tool `name` with `args`, named in the namespace the
/// request gave it, as the official route may send it.
fn call(id: &str, name: &str, args: Value) -> String {
    let call = serde_json::json!({"type": "function_call", "call_id": id, "namespace": "functions", "name": name, "arguments": args.to_string()});
    sse(&[serde_json::json!({"type": "response.output_item.done", "item": call}), completed()])
}

/// A request's fields, each as its bytes were sent.
fn fields(body: &str) -> HashMap<String, &RawValue> {
    serde_json::from_str(body).unwrap()
}

/// A request's input items after its instructions, each as its bytes were
/// sent.
fn input(body: &str) -> Vec<String> {
    let items: Vec<&RawValue> = serde_json::from_str(fields(body)["input"].get()).unwrap();
    items[1..].iter().map(|i| i.get().to_owned()).collect()
}

/// A request's instructions, its input's first item, as its bytes were sent:
/// a developer message, never the top-level field GPT-6.2 bills uncached.
fn instructions(body: &str) -> String {
    let f = fields(body);
    assert!(!f.contains_key("instructions"), "{body}");
    let items: Vec<&RawValue> = serde_json::from_str(f["input"].get()).unwrap();
    let first: Value = serde_json::from_str(items[0].get()).unwrap();
    assert_eq!((&first["type"], &first["role"], &first["content"][0]["type"]), (&"message".into(), &"developer".into(), &"input_text".into()), "{first}");
    items[0].get().to_owned()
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
            AgentEvent::TurnEnd { is_error, cost, window, error, .. } => {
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

/// The worker drops its hub connection before it sends `Exited`.
fn wait_for_exit(a: &mut Agent, rx: &Receiver<(usize, AgentEvent)>) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, event) = rx.recv_timeout(end.saturating_duration_since(Instant::now())).expect("the old member did not exit in time");
        if matches!(event, AgentEvent::Exited) {
            a.on_exit();
            return;
        }
    }
}

#[test]
fn an_openai_member_runs_with_the_hub_a_fake_service_and_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = Fake::start();
    // with no login, a member does not start, and says how to sign in
    let codex = tmp.path().join("codex");
    std::fs::create_dir(&codex).unwrap();
    // the one test in this binary: no other thread reads the environment;
    // the codex home holds no thread to go on with
    unsafe { std::env::set_var("CODEX_HOME", &codex) };
    // collab's home holds no `collab login openai` sign-in
    unsafe { std::env::set_var("COLLAB_HOME", tmp.path().join("home")) };
    // the user's own instructions are the test's, not the developer's
    let user = tmp.path().join("user");
    std::fs::create_dir_all(user.join(".claude")).unwrap();
    std::fs::write(user.join(".claude/CLAUDE.md"), "Fake user rule.").unwrap();
    unsafe { std::env::set_var("HOME", &user) };
    let renamed = ["COLLAB_NATIVE_URL", "COLLAB_NATIVE_TOKEN"];
    unsafe {
        std::env::remove_var("COLLAB_OPENAI_URL");
        std::env::remove_var("COLLAB_OPENAI_TOKEN");
        std::env::set_var(renamed[0], "http://ignored.invalid/v1");
        std::env::set_var(renamed[1], "ignored-fake-token");
    }
    let not = collab::harness::openai::auth::login().err();
    assert_eq!(not.as_ref().map(|error| error.as_str()), Some(collab::harness::openai::auth::NOT_SIGNED_IN));
    let chatgpt = Provider::Codex;
    assert!(chatgpt.signed_out() && chatgpt.ready() == Ok(false));
    // a local url with no token (the pilot's proxy) takes the login too
    unsafe { std::env::set_var("COLLAB_OPENAI_URL", &fake.url) };
    let not = collab::harness::openai::auth::login().err();
    assert_eq!(not.as_ref().map(|error| error.as_str()), Some(collab::harness::openai::auth::NOT_SIGNED_IN));
    assert!(chatgpt.signed_out() && chatgpt.ready() == Ok(false));
    // a fake token whose requests go to the fake service: the screen
    // neither holds a message for a sign-in nor opens its window
    unsafe { std::env::set_var("COLLAB_OPENAI_TOKEN", "fake-token") };
    assert!(!chatgpt.signed_out() && chatgpt.ready() == Ok(true));
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let paths = Paths::new(root.clone(), tmp.path().join("sock"));
    let (hub, _server) = server::start(&paths).unwrap();
    let opts = Options { model: None, permission_mode: None, human: "user".into(), resume: Vec::new(), name: None, hub: Some(hub.clone()) };
    let mut a = Agent::new("alice", root.clone(), None, None);
    a.model = Some("openai/gpt-test".into());
    a.harness = Kind::of(a.model.as_deref());
    assert_eq!(a.harness, Kind::OpenAi);
    let (tx, rx) = channel();

    // a decision the user keeps: in the new conversation's first message,
    // not in the instructions, which stay the same for the session
    // kept in the store, past the hub's ids: a post would leave alice a
    // message behind, and her own post would wait for its read
    let keep = |id: i64, body: &str| {
        hub.write(|s| s.post(id, "user", "say", body, &collab::store::About::default()).and_then(|()| s.toggle_kept(id))).unwrap();
    };
    keep(90_001, "no sed in the worktree");
    // decisions collab cannot keep end the turn before any request, and
    // the next turn puts them first again
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    db.execute("DROP TABLE openai_items", ()).unwrap();
    let (_, failed) = tell(&mut a, "Reply with PONG.", &paths, &opts, &tx, &rx);
    assert!(failed.as_deref().is_some_and(|f| f.contains("collab cannot keep the conversation")), "{failed:?}");
    assert_eq!(fake.requests(), 0);
    collab::store::init_schema(&db).unwrap();
    // a turn and its answer; the member is in the group
    fake.then(Reply::Sse(answer("PONG")));
    let (text, failed) = tell(&mut a, "Reply with PONG.", &paths, &opts, &tx, &rx);
    assert!(failed.is_none() && text.contains("PONG"), "turn: {text:?} {failed:?}");
    // the models list, read once as it started and kept: the model's
    // window is the list's, a hidden model is not listed
    assert_eq!(fake.lists(), 1);
    let listed = collab::harness::openai::models::listed();
    assert_eq!(listed, [("gpt-test".to_owned(), "GPT Test".to_owned())]);
    assert_eq!(a.window, 123_456);
    let session = a.session.clone().expect("no session");
    let mut online = String::new();
    hub.online(&mut online);
    assert!(online.contains("alice"), "alice is not online: {online:?}");
    // the request: the fake key, the model, the session's cache key
    let first = fake.body(0);
    let f = fields(&first);
    let said = input(&first);
    assert!(said.len() == 2 && said[0].contains("Standing decisions") && said[0].contains("no sed in the worktree"), "{said:?}");
    assert!(said[1].contains(r#"Reply with PONG.""#) && !said[1].contains("Standing decisions"), "{said:?}");
    let told = instructions(&first);
    assert!(!told.contains("no sed in the worktree"));
    assert!(told.contains("a code block that holds only one line starting with `$ `"));
    assert!(told.ends_with(r#"CLAUDE.md):\n\nFake user rule."}]}"#), "{told}");
    assert_eq!(f["model"].get(), r#""gpt-test""#);
    assert_eq!(f["prompt_cache_key"].get(), format!("\"{session}\""));
    assert_eq!((f["store"].get(), f["stream"].get()), ("false", "true"));
    // the function tools in one namespace, as preview-limitations asks; the
    // first session of the sign-in tries the service's web search
    let tools: Value = serde_json::from_str(f["tools"].get()).unwrap();
    assert_eq!((tools.as_array().unwrap().len(), &tools[0]["type"], &tools[0]["name"]), (2, &Value::from("namespace"), &Value::from("functions")));
    assert_eq!(tools[1]["type"], "web_search");
    assert!(told.contains("Use the web_search tool"));
    let inner = tools[0]["tools"].as_array().unwrap();
    assert!(inner.iter().all(|t| t["type"] == "function"), "{tools}");
    let named: Vec<&str> = inner.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(named.starts_with(&["shell", "apply_patch"]) && named.contains(&"post"), "{named:?}");
    for tool in ["read", "apply_patch", "plan_mode", "move_lines"] {
        assert!(named.contains(&tool) && told.contains(tool), "{tool}");
    }
    assert!(told.contains("<proposed_plan>") && told.contains("</proposed_plan>"));
    for gone in ["COLLAB_TOOLS", "EnterPlanMode", "ExitPlanMode", "Edit and Write", "Claude Code agents", "call `wait`"] {
        assert!(!told.contains(gone), "{gone}");
    }
    assert!(told.contains("collab wakes you when it ends. Work for later") && !named.contains(&"wait"));
    assert!(named.contains(&"stop_job"));
    // the head: the Responses route, the token, collab by name, the session
    // as codex names it (session-id, thread-id), no other id of its own
    let head = fake.head(0);
    assert!(head.starts_with("POST /v1/responses HTTP/1.1\r\n"), "{head}");
    assert!(head.contains("\r\nAuthorization: Bearer fake-token\r\n"), "{head}");
    assert!(head.contains(&format!("\r\nUser-Agent: collab/{}\r\n", env!("CARGO_PKG_VERSION"))), "{head}");
    let named = format!("\r\nsession-id: {session}\r\nthread-id: {session}\r\n");
    assert!(head.contains(&named), "{head}");
    let names: Vec<String> = head.lines().skip(1).filter_map(|l| Some(l.split_once(':')?.0.to_ascii_lowercase())).collect();
    assert_eq!(names, ["host", "content-type", "content-length", "connection", "authorization", "user-agent", "session-id", "thread-id"], "{head}");

    // a collab tool: the post is in the group once
    let body = "from \u{e200}cite\u{e202}turn4search5\u{e202}turn4view6\u{e201} the fake";
    let args = serde_json::json!({"kind": "finding", "body": body});
    let post_request = fake.requests();
    fake.then(Reply::Sse(call("p1", "post", args.clone())));
    fake.then(Reply::Sse(answer("posted")));
    let (text, failed) = tell(&mut a, "Post a finding.", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "post: {text:?} {failed:?}");
    let mut recent = Vec::new();
    hub.read(|s| s.recent(50, &mut recent)).unwrap();
    let posts = recent.iter().filter(|m| m.author == "alice" && m.body == "from the fake").count();
    assert_eq!(posts, 1, "{:?}", recent.iter().map(|m| (&m.author, &m.body)).collect::<Vec<_>>());
    let post_items: Vec<_> = input(&fake.body(post_request + 1)).into_iter().filter(|i| i.contains(r#""call_id":"p1""#)).collect();
    assert_eq!(post_items.len(), 2);
    let sent: Value = serde_json::from_str(&post_items[0]).unwrap();
    assert_eq!(sent["arguments"], args.to_string());
    assert!(post_items[1].contains("function_call_output"));

    // a name not in the list, and wait, are refused and run nothing
    for (id, name) in [("w1", "wait"), ("u1", "nope")] {
        fake.then(Reply::Sse(call(id, name, serde_json::json!({}))));
        fake.then(Reply::Sse(answer("refused")));
        let n = fake.requests();
        let (text, failed) = tell(&mut a, "Call it.", &paths, &opts, &tx, &rx);
        assert!(failed.is_none(), "{name}: {text:?} {failed:?}");
        let out = input(&fake.body(n + 1)).into_iter().find(|i| i.contains(&format!(r#""call_id":"{id}""#)) && i.contains("function_call_output")).unwrap();
        assert!(out.contains("Not waiting") || out.contains("unknown tool nope"), "{name}: {out}");
    }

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
    for field in ["model", "tools", "prompt_cache_key", "reasoning", "store", "include"] {
        assert_eq!(fields(&last).get(field).map(|v| v.get()), fields(&first).get(field).map(|v| v.get()), "{field} changed between turns");
    }
    assert_eq!(instructions(&last), instructions(&first), "the instructions changed between turns");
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
    match side.run(&Default::default(), &Default::default()).unwrap() {
        SideAnswer::Text { text, .. } => assert!(text.contains("PONG"), "{text}"),
        other => panic!("side answer: {other:?}"),
    }
    let aside = input(&fake.body(n));
    assert_eq!(aside[..kept.len()], kept[..], "the side question does not see the conversation");
    assert_eq!(instructions(&fake.body(n)), instructions(&fake.body(n - 1)), "the side question's first item is not the turn's");
    let mut after = Vec::new();
    hub.read(|s| s.items_of(&session, &mut after)).unwrap();
    assert_eq!(after.iter().map(|i| i.get().to_owned()).collect::<Vec<_>>(), kept, "the side question kept something");

    // a restart: the conversation goes on, its request's start the same
    // bytes as before
    // the last request of a turn, before the side question's
    let before = fake.body(n - 1);
    // one kept since changes neither the instructions nor the kept items
    keep(90_002, "commit with -F");
    let rule = "Write a test for each fix.";
    std::fs::write(root.join("AGENTS.md"), rule).unwrap();
    a.kill();
    wait_for_exit(&mut a, &rx);
    let n = fake.requests();
    let (text, failed) = tell(&mut a, "Which file was it?", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "resumed: {text:?} {failed:?}");
    assert_eq!(a.session.as_deref(), Some(session.as_str()), "the restart began another session");
    let resumed = fake.body(n);
    let (old, new) = (input(&before), input(&resumed));
    assert!(new.len() > old.len() && new[..old.len()] == old[..], "the resumed request does not start as the last one:\n{old:?}\n{new:?}");
    assert_eq!(new.iter().filter(|i| i.contains(r#""call_id":"p1""#)).collect::<Vec<_>>(), post_items.iter().collect::<Vec<_>>());
    for field in ["tools", "prompt_cache_key"] {
        assert_eq!(fields(&before)[field].get(), fields(&resumed)[field].get(), "{field} changed over the restart");
    }
    assert_eq!(instructions(&before), instructions(&resumed), "the instructions changed over the restart");
    assert!(fake.head(n).contains(&named), "the session's headers changed over the restart: {}", fake.head(n));

    // /clear starts a fresh conversation, without any of the old items.
    // A message just after /clear waits for the old process's exit event.
    for _ in rx.try_iter() {}
    assert!(a.clear());
    a.tell(0, "Start fresh.".into(), &paths, &opts, 0, &tx).unwrap();
    assert_eq!(a.queue.len(), 1);
    let n = fake.requests();
    wait_for_exit(&mut a, &rx);
    assert_eq!(fake.requests(), n, "the old process received a message after /clear");
    for (about, text) in std::mem::take(&mut a.queue) {
        a.tell(about, text, &paths, &opts, 0, &tx).unwrap();
    }
    let (text, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(failed.is_none(), "cleared: {text:?} {failed:?}");
    let fresh = a.session.clone().expect("no new session");
    assert_ne!(fresh, session);
    let cleared = fake.body(n);
    let items = input(&cleared);
    assert!(items.iter().all(|i| !i.contains("Which file was it?") && !i.contains("Reply with PONG.")), "old items after /clear: {items:?}");
    assert!(instructions(&cleared).contains(rule));
    assert_eq!(fields(&cleared)["prompt_cache_key"].get(), format!("\"{fresh}\""));

    // the plan's refusals, as the errors page says to meet them
    let error = |code: &str, param: &str| serde_json::json!({"error": {"code": code, "message": "m", "param": param}});
    // usage not available now: sent again after a wait, and the turn goes on
    fake.then(Reply::Refuse(503, error("subscription_sharing_usage_unavailable", "")));
    fake.then(Reply::Sse(answer("BACK")));
    let n = fake.requests();
    let (text, failed) = tell(&mut a, "Say BACK.", &paths, &opts, &tx, &rx);
    assert!(failed.is_none() && text.contains("BACK"), "503: {text:?} {failed:?}");
    assert_eq!(fake.requests(), n + 2);
    assert_eq!(fake.body(n), fake.body(n + 1), "the request sent again is not the same");
    // the others end the turn with the reason, and are not sent again
    for (status, code, param, said) in [
        (
            429,
            "subscription_sharing_usage_limit_exceeded",
            "",
            "You reached a ChatGPT usage limit in Collab. Check your ChatGPT usage to see your options: https://chatgpt.com/settings/usage",
        ),
        (400, "subscription_sharing_unsupported_capability", "tools", "uses a feature that ChatGPT plan requests in Collab do not support"),
        (401, "subscription_sharing_invalid_user", "", "could not verify this ChatGPT sign-in"),
        (403, "subscription_sharing_user_not_eligible", "", "ChatGPT plan use is unavailable for this account"),
    ] {
        fake.then(Reply::Refuse(status, error(code, param)));
        let n = fake.requests();
        let (_, failed) = tell(&mut a, "Say OK.", &paths, &opts, &tx, &rx);
        assert!(failed.as_deref().is_some_and(|f| f.contains(said) && !f.contains("req-1")), "{code}: {failed:?}");
        assert_eq!(fake.requests(), n + 1, "{code} was sent again");
    }
    // /stop in the wait before a request is sent again: the turn ends at
    // once, and sends nothing more
    for _ in 0..4 {
        fake.then(Reply::Refuse(503, error("subscription_sharing_user_unavailable", "")));
    }
    let n = fake.requests();
    a.tell(0, "Say OK.".into(), &paths, &opts, 0, &tx).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while fake.requests() == n {
        assert!(Instant::now() < end, "no request");
        std::thread::sleep(Duration::from_millis(10));
    }
    a.interrupt().unwrap();
    let stopped = Instant::now();
    let (_, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(stopped.elapsed() < Duration::from_millis(900), "the wait ended {:?} after /stop", stopped.elapsed());
    assert!(failed.is_none(), "a stopped turn is no error: {failed:?}");
    assert_eq!(fake.requests(), n + 1, "a request went after /stop");
    fake.replies.lock().unwrap().clear();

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

    // /rename @alice ann, as the screen does it: the same
    // session goes on under the new name, with the same instructions and
    // items all sent again; the message after them says the rename
    let before = fake.body(fake.requests() - 1);
    // kept as the screen keeps a member's session (tui.rs, AgentEvent::Session)
    hub.write(|s| s.save_session("alice", &fresh, None)).unwrap();
    a.kill();
    wait_for_exit(&mut a, &rx);
    a.status = Status::NotStarted;
    hub.rename_member("alice", "ann").unwrap();
    a.name = "ann".into();
    a.renamed_from = Some("alice".into());
    let saved = hub.read(|s| s.saved_session("ann")).unwrap().map(|(s, _)| s);
    assert_eq!(saved.as_deref(), Some(fresh.as_str()), "the session did not go with the name");
    let n = fake.requests();
    let (text, failed) = tell(&mut a, "Who are you now?", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "renamed: {text:?} {failed:?}");
    assert_eq!(a.session.as_deref(), Some(fresh.as_str()), "the rename began another session");
    let renamed = fake.body(n);
    let (old, new) = (input(&before), input(&renamed));
    assert!(new.len() > old.len() && new[..old.len()] == old[..], "the renamed request does not start as the last one:\n{old:?}\n{new:?}");
    assert!(new[old.len()..].iter().any(|i| i.contains("you were @alice, from now on you are @ann")), "{:?}", &new[old.len()..]);
    for field in ["tools", "prompt_cache_key"] {
        assert_eq!(fields(&before)[field].get(), fields(&renamed)[field].get(), "{field} changed over the rename");
    }
    assert_eq!(instructions(&before), instructions(&renamed), "the instructions changed over the rename");
    let header = format!("\r\nsession-id: {fresh}\r\nthread-id: {fresh}\r\n");
    assert!(fake.head(n).contains(&header), "the session's headers changed over the rename: {}", fake.head(n));
    let mut online = String::new();
    hub.online(&mut online);
    assert!(online.contains("ann") && !online.contains("alice"), "{online:?}");

    // /compact: the first task of the session (/clear's above) stays word
    // for word, and the decisions the user keeps now come once, beside
    // the summary; the compaction's request goes with the session's
    // instructions, the next with the new name's and the AGENTS.md as it
    // is now, changed while the member runs
    std::fs::write(root.join("AGENTS.md"), "Run the check first.").unwrap();
    fake.then(Reply::Sse(answer("the work so far")));
    let n = fake.requests();
    a.compact().unwrap();
    let (_, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(failed.is_none(), "compact: {failed:?}");
    assert_eq!(instructions(&fake.body(n)), instructions(&renamed));
    let n = fake.requests();
    let (_, failed) = tell(&mut a, "Go on.", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "after compact: {failed:?}");
    let after = input(&fake.body(n));
    let count = |s: &str| after.iter().filter(|i| i.contains(s)).count();
    assert_eq!(count(r#"that your wake or `read` does not give.\n\nStart fresh.""#), 1, "{after:?}");
    assert_eq!(count("Standing decisions"), 1, "{after:?}");
    let standing = after.iter().position(|i| i.contains("Standing decisions")).unwrap();
    assert!(after[standing].contains("no sed in the worktree") && after[standing].contains("commit with -F"), "{}", after[standing]);
    assert!(after[standing + 1].contains("the work so far"), "{after:?}");
    let renewed = instructions(&fake.body(n));
    assert!(renewed.contains("You are @ann") && renewed.contains("Run the check first."), "{renewed}");
    assert!(!renewed.contains(rule), "{renewed}");
    assert!(!instructions(&renamed).contains("You are @ann"));
    // and a restart after it keeps the new ones
    a.kill();
    wait_for_exit(&mut a, &rx);
    let n = fake.requests();
    let (_, failed) = tell(&mut a, "Still there?", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "after restart: {failed:?}");
    assert_eq!(instructions(&fake.body(n)), renewed);

    // a plan sent back: ann is in plan mode still, and calls plan_mode
    // again. collab says so, and she writes the plan in the same turn: no
    // next turn is to come, so none is waited for
    let mut bob = server::Local::join(hub.clone(), &paths, "bob").unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let output = |n: usize, id: &str| {
        input(&fake.body(n)).into_iter().find(|i| i.contains(&format!(r#""call_id":"{id}""#)) && i.contains("function_call_output")).unwrap()
    };
    // a turn of ann's: the plan she asks with, if any
    let planned = |a: &mut Agent, text: &str| {
        let mut plans = Vec::new();
        a.tell(0, text.into(), &paths, &opts, 0, &tx).unwrap();
        let (_, failed) = turn(a, &rx, |_, e| {
            if let AgentEvent::Ask { tool, input, .. } = e {
                assert_eq!(tool, "ExitPlanMode");
                plans.push(input["plan"].as_str().unwrap().to_owned());
            }
        });
        assert!(failed.is_none(), "{text}: {failed:?}");
        assert!(plans.len() < 2, "{plans:?}");
        plans.pop()
    };
    // her plan_mode keeps the marker, and her next turn is in plan mode,
    // as the TUI starts it
    let marker = collab::platform::paths::planning_file(&paths.data, "ann");
    fake.then(Reply::Sse(call("pm0", "plan_mode", serde_json::json!({}))));
    fake.then(Reply::Sse(answer("Ending the turn.")));
    let n = fake.requests();
    assert_eq!(planned(&mut a, "Plan the parser's split."), None);
    assert!(output(n + 1, "pm0").contains("collab starts your next turn in plan mode"));
    assert!(marker.exists(), "no plan mode marker");
    a.planning = true;
    fake.then(Reply::Sse(answer("<proposed_plan>\n# Split the parser\n</proposed_plan>\n")));
    let plan = planned(&mut a, collab::runtime::wake::PLAN_TURN).expect("no plan");
    // collab posts it as the TUI does, and bob sends it back
    let posted = server::plan(&hub, "ann", &plan).unwrap();
    assert!(posted.contains("@bob reviews it"), "{posted}");
    let id = posted["collab posted your plan as #".len()..].split(':').next().unwrap();
    bob.call("read", None, "b1", &stop);
    let args = serde_json::json!({"id": id.parse::<i64>().unwrap(), "plan": true, "approve": false, "note": "too wide", "findings": ["no tests named"]});
    let args = RawValue::from_string(args.to_string()).unwrap();
    let (t, err) = bob.call("review", Some(&args), "b2", &stop);
    assert!(!err && t == format!("sent back plan #{id}"), "{t}");
    // woken, she reads the send-back, calls plan_mode, and writes the plan
    fake.then(Reply::Sse(call("r1", "read", serde_json::json!({}))));
    fake.then(Reply::Sse(call("pm1", "plan_mode", serde_json::json!({}))));
    fake.then(Reply::Sse(answer("<proposed_plan>\n# Split the parser, with tests\n</proposed_plan>\n")));
    let n = fake.requests();
    let woken = "[collab] @bob wrote to you.\n\nCall `read` first: it has everything new in the group and the task board.";
    assert_eq!(planned(&mut a, woken).as_deref(), Some("# Split the parser, with tests"));
    assert_eq!(fake.requests(), n + 3);
    let read = output(n + 1, "r1");
    assert!(read.contains("too wide") && read.contains("who is still in plan mode"), "{read}");
    assert!(output(n + 2, "pm1").contains("You are in plan mode already. Write the plan now."));
    assert!(marker.exists(), "the plan mode marker went");
    a.kill();

    // a codex thread goes on from its rollout: its encrypted items, made
    // for another client, are not sent; its messages are, in order
    let day = codex.join("sessions/2026/12/07");
    std::fs::create_dir_all(&day).unwrap();
    let lines = [
        r#"{"ordinal":0,"type":"session_meta","payload":{"id":"t9"}}"#,
        r#"{"ordinal":1,"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"old"}]}}"#,
        r#"{"ordinal":2,"type":"compacted","payload":{"message":"","replacement_history":[{"type":"message","role":"user","content":[{"type":"input_text","text":"kept"}]},{"type":"compaction","id":"cmp_1","encrypted_content":"ENC"}]}}"#,
        r#"{"ordinal":3,"type":"response_item","payload":{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"ENC"}}"#,
        r#"{"ordinal":4,"type":"response_item","payload":{"type":"function_call","call_id":"x1","name":"exec","arguments":"{}"}}"#,
        r#"{"ordinal":5,"type":"response_item","payload":{"type":"function_call_output","call_id":"x1","output":"done"}}"#,
        r#"{"ordinal":6,"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"after"}]}}"#,
        // an older codex's compaction: its summary's text alone; the user's
        // messages stay before it, the assistant's go
        r#"{"ordinal":7,"type":"compacted","payload":{"message":"the work so far"}}"#,
        r#"{"ordinal":8,"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"later"}]}}"#,
    ];
    std::fs::write(day.join("rollout-2026-12-07T10-00-00-t9.jsonl"), lines.join("\n")).unwrap();
    let mut c = Agent::new("carol", root.clone(), None, Some("t9".into()));
    c.model = Some("openai/gpt-test".into());
    c.harness = Kind::of(c.model.as_deref());
    fake.then(Reply::Sse(answer("ON")));
    let n = fake.requests();
    let (_, failed) = tell(&mut c, "Go on.", &paths, &opts, &tx, &rx);
    assert!(failed.is_none(), "imported: {failed:?}");
    assert_eq!(c.session.as_deref(), Some("t9"));
    let said = input(&fake.body(n));
    let gone = ["encrypted_content", "x1", r#""old""#, r#""after""#];
    assert!(said.iter().all(|i| gone.iter().all(|g| !i.contains(g))), "{said:?}");
    let at = |s: &str| said.iter().position(|i| i.contains(s)).unwrap_or_else(|| panic!("no {s} in {said:?}"));
    assert_eq!(said.iter().filter(|i| i.contains("the work so far")).count(), 1, "{said:?}");
    let summary = at("the work so far");
    assert!(said[summary].contains("This is a summary of the earlier conversation"), "{}", said[summary]);
    assert!(at(r#""kept""#) < summary && summary < at(r#""later""#) && at(r#""later""#) < at("Go on."), "{said:?}");
    c.kill();

    // All earlier workers have stopped. The login and Responses routes
    // below are fake and use the same temporary home as the rest of the test.
    unsafe {
        std::env::remove_var("COLLAB_OPENAI_TOKEN");
        std::env::set_var("COLLAB_AUTH_URL", fake.url.strip_suffix("/v1").unwrap());
    }
    relogin(&paths, &opts, &fake, &tmp.path().join("home"));
}

fn relogin(paths: &Paths, opts: &Options, fake: &Fake, home: &std::path::Path) {
    let mut a = Agent::new("recover", paths.root.clone(), None, None);
    a.model = Some("openai/gpt-test".into());
    let (tx, rx) = channel::<(usize, AgentEvent)>();
    let store = collab::store::Session::new(stoolap::Database::open(&paths.dsn).unwrap()).unwrap();
    let record = home.join("codex-login.json");
    let save = |token: &str| {
        std::fs::write(
            &record,
            serde_json::json!({
                "issuer": fake.url.strip_suffix("/v1").unwrap(), "client_id": "fake-client",
                "access_token": token, "refresh_token": "fake-refresh", "scopes": ["chatgpt.tokens.use.direct"],
                "expires_at": chrono::Utc::now().timestamp() + 3600
            })
            .to_string(),
        )
        .unwrap();
    };
    let wait_login = |a: &mut Agent, rx: &Receiver<(usize, AgentEvent)>| loop {
        match rx.recv_timeout(Duration::from_secs(3)).unwrap().1 {
            AgentEvent::Session(s) => a.session = Some(s),
            AgentEvent::LoginNeeded(Provider::Codex, _, reply) => break reply,
            AgentEvent::TurnEnd { error, .. } => panic!("ended before asking for sign-in: {error}"),
            _ => {}
        }
    };
    let saved_once = |session: &str, text: &str| {
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            let mut items = Vec::new();
            store.items_of(session, &mut items).unwrap();
            let count = items.iter().filter(|i| i.get().contains(text)).count();
            if count != 0 || Instant::now() >= end {
                assert_eq!(count, 1, "{items:?}");
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    // Startup signals a missing login, but the turn has not sent any POST.
    let (n, lists) = (fake.requests(), fake.lists());
    a.tell(0, "Keep this before login.".into(), paths, opts, 0, &tx).unwrap();
    let reply = wait_login(&mut a, &rx);
    let session = a.session.clone().unwrap();
    saved_once(&session, "Keep this before login.");
    assert_eq!(fake.requests(), n);
    // Stop without completing the window. The queued follow-up does not open a second one.
    a.interrupt().unwrap();
    let (_, failed) = turn(&mut a, &rx, |_, _| {});
    assert!(failed.unwrap().contains("sign-in stopped"));
    assert!(reply.send(()).is_err());
    let (_, failed) = tell(&mut a, "Do not reopen the cancelled window.", paths, opts, &tx, &rx);
    assert!(failed.unwrap().contains("not signed in"));
    assert_eq!(fake.requests(), n);
    assert_eq!(store.requests_in(&session, 0).unwrap().1[0], 0);
    a.kill();
    wait_for_exit(&mut a, &rx);

    let (tx, rx) = channel();
    let mut a = Agent::new("recover", paths.root.clone(), None, Some(session.clone()));
    a.model = Some("openai/gpt-test".into());
    a.tell(0, "Keep this through shutdown.".into(), paths, opts, 0, &tx).unwrap();
    let reply = wait_login(&mut a, &rx);
    saved_once(&session, "Keep this through shutdown.");
    a.kill();
    wait_for_exit(&mut a, &rx);
    assert!(reply.send(()).is_err());

    // Restart uses the kept session, not a second copy or an automatic replay.
    let (tx, rx2) = channel::<(usize, AgentEvent)>();
    let mut a = Agent::new("recover", paths.root.clone(), None, Some(session.clone()));
    a.model = Some("openai/gpt-test".into());
    a.tell(0, "Continue after restart.".into(), paths, opts, 0, &tx).unwrap();
    let reply = wait_login(&mut a, &rx2);
    saved_once(&session, "Keep this before login.");
    saved_once(&session, "Keep this through shutdown.");
    saved_once(&session, "Continue after restart.");
    assert_eq!(fake.requests(), n);
    save("signed-in");
    reply.send(()).unwrap();
    assert!(turn(&mut a, &rx2, |_, _| {}).1.is_none());
    assert_eq!((fake.requests(), fake.lists()), (n + 1, lists));
    assert_eq!(store.requests_in(&session, 0).unwrap().1[0], 1);
    let said = input(&fake.body(n));
    assert_eq!(said.iter().filter(|i| i.contains("Keep this before login.")).count(), 1);

    // A stream that ran a tool is accepted once. The next round's HTTP 401
    // rejects it before streaming; only that same round is retried after sign-in.
    fake.then(Reply::Sse(call("auth-post", "post", serde_json::json!({"kind":"finding","body":"sign-in effect once"}))));
    fake.then(Reply::Refuse(401, serde_json::json!({"error": {"code": "invalid_token"}})));
    a.tell(0, "Keep the tool result.".into(), paths, opts, 0, &tx).unwrap();
    let reply = wait_login(&mut a, &rx2);
    saved_once(&session, "Keep the tool result.");
    assert_eq!(fake.requests(), n + 3);
    save("signed-in-again");
    reply.send(()).unwrap();
    assert!(turn(&mut a, &rx2, |_, _| {}).1.is_none());
    assert_eq!(fake.requests(), n + 4);
    assert_eq!(fake.body(n + 2), fake.body(n + 3));
    assert!(fake.head(n + 3).contains("Bearer signed-in-again"));
    let mut recent = Vec::new();
    opts.hub.as_ref().unwrap().read(|s| s.recent(100, &mut recent)).unwrap();
    assert_eq!(recent.iter().filter(|m| m.body == "sign-in effect once").count(), 1);

    // Cancellation after a rejected POST still counts the request that went out.
    let counted = store.requests_in(&session, 0).unwrap().1[0];
    fake.then(Reply::Refuse(401, serde_json::json!({"error": {"code": "invalid_token"}})));
    a.tell(0, "Cancel after the POST.".into(), paths, opts, 0, &tx).unwrap();
    drop(wait_login(&mut a, &rx2));
    assert!(turn(&mut a, &rx2, |_, _| {}).1.unwrap().contains("sign-in stopped"));
    assert_eq!(fake.requests(), n + 5);
    assert_eq!(store.requests_in(&session, 0).unwrap().1[0], counted + 1);
    a.kill();
}

#[test]
fn the_codex_login_and_logout_say_the_usage_and_fail() {
    let home = tempfile::tempdir().unwrap();
    for (cmd, usage) in [("login", "usage: collab login openai"), ("logout", "usage: collab logout openai")] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_collab"))
            .env("COLLAB_HOME", home.path())
            .current_dir(home.path())
            .args([cmd, "codex"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{cmd}: {err}");
        assert!(err.starts_with(usage) && !err.contains(&format!("{cmd} codex")), "{cmd}: {err}");
    }
}
