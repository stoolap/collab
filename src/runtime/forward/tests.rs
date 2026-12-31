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

use super::*;
use crate::mcp::fake::{Log, echo, recorded, serve};
use crate::mcp::is_forwarded;
use crate::mcp_config;
use serde_json::json;

const TOKEN: &str = "fake-forward-token-1401";
const FULL: &str = "mcp__collab__fixture__fixture_echo";

fn store() -> Session {
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    Session::new(db).unwrap()
}

fn requests(log: &Log, method: &str) -> usize {
    log.lock().unwrap().iter().filter(|r| r.json()["method"] == method).count()
}

fn wait_until(ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn list(state: &State, store: &Session, dir: Option<&Path>, name: &str, closing: &AtomicBool) -> Vec<Value> {
    super::list(state, store, dir, 0, name, closing, drop)
}

/// The fake server `fixture` with the echo tool approved, its token fake.
fn fixture(dir: &Path) -> Log {
    let (url, log) = serve(recorded("call_json"));
    mcp_config::save(dir, "fixture", &url, Some(TOKEN), &[echo()]).unwrap();
    log
}

/// Member `name`'s call `call_id` of the fixture's echo with `args`, as
/// the member's program sends it; collab not closing.
fn send(state: &State, s: &Session, dir: &Path, name: &str, call_id: &str, args: &Value) -> (String, bool) {
    call(state, s, Some(dir), name, call_id, FULL, args, Arc::default(), &AtomicBool::new(false), drop)
}

/// Member `name`'s card for call `call` with `args`, answered: allowed
/// as shown, or refused.
fn card(state: &State, name: &str, dir: &Path, request: &str, call: &str, args: &Value, allow: bool) {
    asked(state, name, Some(dir), request, call, FULL, args).unwrap();
    answered(state, name, request, allow.then_some(args));
}

/// The Claude adapter's choice before a card: refused while the member
/// is blocked; a card; once under a saved approval; a card with the
/// warning of an unknown result, also under a saved approval. Another
/// provider chose in its own harness.
#[test]
fn a_claude_ask_is_refused_carded_saved_or_warned() {
    use crate::harness::{Kind, McpAsk};
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mcp");
    fixture(&dir);
    let hub = Hub::new(store()).unwrap();
    let state = &hub.personal_mcp;
    let (member, args) = ("claude-choice", json!({"text": "one"}));
    hub.read(|s| list(state, s, Some(&dir), member, &AtomicBool::new(false)));
    let ask = |request: &str, blocked: bool| Kind::Claude.mcp_ask(&hub, member, request, FULL, &args, || blocked);
    asked(state, member, Some(&dir), "r1", "c1", FULL, &args).unwrap();
    assert!(matches!(ask("r1", true), McpAsk::Refuse(why) if why == "A personal MCP tool cannot run here."));
    assert!(matches!(ask("r1", false), McpAsk::Card(None)));
    assert!(matches!(Kind::OpenAi.mcp_ask(&hub, member, "r1", FULL, &args, || true), McpAsk::Card(None)));
    let (_, once) = answer_with_pin(state, member, "r1", Some(&args)).unwrap();
    assert!(once.answer_notice(&dir, true).is_none());

    asked(state, member, Some(&dir), "r2", "c2", FULL, &args).unwrap();
    assert!(matches!(ask("r2", false), McpAsk::Saved));
    let session = mcp_calls(member);
    hub.read(|s| {
        s.call_started(&session, "lost", FULL).unwrap();
        s.mcp_unknown(&session, "lost", FULL, "unknown", false).unwrap();
    });
    asked(state, member, Some(&dir), "r3", "c3", FULL, &args).unwrap();
    assert!(matches!(ask("r3", false), McpAsk::Card(Some(call)) if call == "lost"));
}

#[test]
fn a_claude_saved_approval_still_needs_the_bound_permission_and_can_be_revoked() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mcp");
    let log = fixture(&dir);
    let s = store();
    let member = "claude-saved";
    let args = json!({"text":"one"});
    let changed = json!({"text":"two"});
    let state = &State::default();
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    asked(state, member, Some(&dir), "r1", "c1", FULL, &args).unwrap();
    assert!(!use_saved(state, member, "r1", &args));
    let (_, once) = answer_with_pin(state, member, "r1", Some(&args)).unwrap();
    assert!(once.answer_notice(&dir, true).is_none());
    assert!(!send(state, &s, &dir, member, "c1", &args).1);
    assert!(send(state, &s, &dir, member, "unasked", &changed).1);
    asked(state, member, Some(&dir), "r2", "c2", FULL, &changed).unwrap();
    assert!(!use_saved(state, member, "r2", &args));
    assert!(use_saved(state, member, "r2", &changed));
    let (_, saved) = answer_with_pin(state, member, "r2", Some(&changed)).unwrap();
    assert!(saved.answer_notice(&dir, false).unwrap().contains("Arguments: {\"text\":\"two\"}"));
    assert!(!send(state, &s, &dir, member, "c2", &changed).1);
    assert!(!send(state, &s, &dir, member, "c2", &changed).1);
    asked(state, member, Some(&dir), "r3", "c3", FULL, &args).unwrap();
    assert!(use_saved(state, member, "r3", &args));
    answered(state, member, "r3", Some(&args)).unwrap();
    assert!(mcp_config::revoke_always(&dir, "fixture", "fixture_echo").unwrap());
    assert!(send(state, &s, &dir, member, "c3", &args).0.contains("revoked"));
    asked(state, member, Some(&dir), "r4", "c4", FULL, &args).unwrap();
    assert!(!use_saved(state, member, "r4", &args));
    assert_eq!(requests(&log, "tools/call"), 2);
}

/// Claude Code was told its call may go under the saved approval; an
/// earlier call's result became unknown before the call came. Nothing is
/// sent, and the model reads why and what to do.
#[test]
fn a_claude_call_under_a_saved_approval_is_not_sent_after_an_earlier_call_became_unknown() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mcp");
    let (member, args) = ("claude-saved-race", json!({"text":"one"}));
    let log = saved_fixture(&dir, member, &args, Arc::new(AtomicBool::new(true)));
    let s = store();
    let state = &State::default();
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    asked(state, member, Some(&dir), "r1", "c1", FULL, &args).unwrap();
    assert!(use_saved(state, member, "r1", &args));
    answered(state, member, "r1", Some(&args)).unwrap();
    let session = mcp_calls(member);
    s.call_started(&session, "lost", FULL).unwrap();
    s.mcp_unknown(&session, "lost", FULL, "unknown", true).unwrap();
    let (text, is_error) = send(state, &s, &dir, member, "c1", &args);
    assert_eq!(text, format!("{FULL} not run: {}.", mcp_tools::WARNED));
    assert!(is_error);
    assert_eq!(requests(&log, "tools/call"), 0);
}

/// The server's `tools/list` names a person's tool `<server>__<tool>`:
/// none of collab's own tools has `__`, so the hook tells them apart.
#[test]
fn no_collab_tool_name_has_two_underscores() {
    let list: Value = serde_json::from_str(crate::runtime::mcp::TOOLS).unwrap();
    for t in list["tools"].as_array().unwrap() {
        let name = t["name"].as_str().unwrap();
        assert!(!name.contains("__"), "{name}");
        assert!(!is_forwarded(&format!("{COLLAB}{name}")), "{name}");
    }
    assert!(is_forwarded(FULL));
    assert!(!is_forwarded("mcp__fixture__fixture_echo"));
}

/// An Antigravity call of a person's tool through collab's server shows
/// the server and the tool as its card names them, and its arguments; a
/// call of collab's own tool, of another server, or one that does not
/// pin keeps its line.
#[test]
fn an_antigravity_line_of_a_persons_tool_names_its_server_and_tool() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    fixture(&dir);
    let member = "acp-personal-tool-title";
    let state = &State::default();
    list(state, &store(), Some(&dir), member, &AtomicBool::new(false));
    let call = |server: &str, tool: &str| json!({"ServerName": server, "ToolName": tool, "Arguments": {"text": "hi"}});
    let line = acp_line(state, member, "call_mcp_tool".into(), call("collab", "fixture__fixture_echo"));
    assert_eq!(line, ("fixture · fixture_echo".into(), json!({"text": "hi"})));
    let same = |member: &str, tool: &str, input: Value| assert_eq!(acp_line(state, member, tool.into(), input.clone()), (tool.into(), input));
    same(member, "call_mcp_tool", call("collab", "read"));
    same(member, "call_mcp_tool", call("fixture", "fixture_echo"));
    same(member, "run_command", call("collab", "fixture__fixture_echo"));
    same("acp-other-tool-title", "call_mcp_tool", call("collab", "fixture__fixture_echo"));

    // read once as the conversation begins: a later change to the
    // servers' records costs the line no read
    let (extra, _) = serve(recorded("call_json"));
    mcp_config::save(&dir, "fixture__x", &extra, None, &[echo()]).unwrap();
    assert_eq!(acp_line(state, member, "call_mcp_tool".into(), call("collab", "fixture__fixture_echo")).0, "fixture · fixture_echo");
    // a conversation with no settings names none
    list(state, &store(), None, "mcp-acp-line-no-offer", &AtomicBool::new(false));
    same("mcp-acp-line-no-offer", "call_mcp_tool", call("collab", "fixture__fixture_echo"));
}

/// Two servers whose names make one full name: the line names the one
/// whose approved tool has the offered definition, as its card does.
#[test]
fn an_antigravity_line_names_the_server_whose_tool_it_is() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let tool = |name: &str, description: &str| Tool { name: name.into(), description: description.into(), input_schema: json!({"type": "object"}) };
    mcp_config::save(&dir, "a", "https://example.invalid/a", None, &[tool("b__c", "one")]).unwrap();
    mcp_config::save(&dir, "a__b", "https://example.invalid/b", None, &[tool("c", "two")]).unwrap();
    let s = store();
    let input = json!({"ServerName": "collab", "ToolName": "a__b__c", "Arguments": {}});
    let state = &State::default();
    for (member, description, title) in [("dee", "one", "a · b__c"), ("eve", "two", "a__b · c")] {
        // a resumed conversation's kept offer
        s.mcp_offer_set(member, &serde_json::to_string(&[tool(&format!("{COLLAB}a__b__c"), description)]).unwrap(), "").unwrap();
        list(state, &s, Some(&dir), member, &AtomicBool::new(false));
        assert_eq!(acp_line(state, member, "call_mcp_tool".into(), input.clone()).0, title);
    }
}

/// A new conversation's line names come with its offer, a server's name
/// with `__` too; the resumed conversation names it the same.
#[test]
fn a_new_offer_names_its_lines_as_a_kept_one_does() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, _log) = serve(recorded("call_json"));
    mcp_config::save(&dir, "x__y", &url, None, &[echo()]).unwrap();
    let s = store();
    let input = json!({"ServerName": "collab", "ToolName": "x__y__fixture_echo", "Arguments": {}});
    let member = "mcp-new-offer";
    let state = &State::default();
    let new = list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    assert_eq!(acp_line(state, member, "call_mcp_tool".into(), input.clone()).0, "x__y · fixture_echo");
    s.save_session(member, "session-1", None).unwrap();
    assert_eq!(list(state, &s, Some(&dir), member, &AtomicBool::new(false)), new);
    assert_eq!(acp_line(state, member, "call_mcp_tool".into(), input).0, "x__y · fixture_echo");
}

/// What naming an Antigravity line of a person's tool costs the screen,
/// per line: one HTTP server listed.
/// `cargo nextest run --run-ignored only acp_line_cost --no-capture`.
#[test]
#[ignore]
fn acp_line_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    fixture(&dir);
    let member = "mcp-acp-line-cost";
    let state = &State::default();
    list(state, &store(), Some(&dir), member, &AtomicBool::new(false));
    let input = json!({"ServerName": "collab", "ToolName": "fixture__fixture_echo", "Arguments": {"text": "hi"}});
    // ROUNDS=0 against the default gives the instructions per line under `perf stat`
    let rounds: u32 = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(2000);
    // the screen owns each line's input: made before the count
    let inputs = vec![input; rounds as usize];
    let (allocs, bytes, at) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
    for input in inputs {
        assert_ne!(acp_line(state, member, "call_mcp_tool".into(), input).0, "call_mcp_tool");
    }
    let rounds = rounds.max(1);
    let took = at.elapsed() / rounds;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(rounds), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(rounds));
    println!("acp_line: {took:?}, {allocs} allocations, {bytes} bytes per line");
}

/// What a call under a saved approval adds just before its body goes:
/// one read of its warning, none kept.
/// `cargo nextest run --run-ignored only saved_call_warning_cost --no-capture`.
#[test]
#[ignore]
fn saved_call_warning_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let s = store();
    let session = mcp_calls("mcp-warning-cost");
    // another tool's warning: the read finds its row's neighbor, not it
    s.call_started(&session, "lost", "mcp__collab__fixture__other").unwrap();
    s.mcp_unknown(&session, "lost", "mcp__collab__fixture__other", "unknown", true).unwrap();
    // ROUNDS=0 against the default gives the instructions per read under `perf stat`
    let rounds: u32 = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(20_000);
    let (allocs, bytes, at) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
    for _ in 0..rounds {
        assert!(s.mcp_warning(&session, FULL).unwrap().is_none());
    }
    let rounds = rounds.max(1);
    let took = at.elapsed() / rounds;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(rounds), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(rounds));
    println!("saved_call_warning: {took:?}, {allocs} allocations, {bytes} bytes per call");
}

/// A new conversation asks the servers once and keeps what it lists; a
/// second list (a reconnect) and a resume get the same bytes, asking
/// nothing. A conversation from before collab kept offers lists none,
/// and a new one (/clear) asks again.
#[test]
fn a_conversation_s_tools_are_asked_once_and_kept() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let log = fixture(&dir);
    let s = store();
    let stop = AtomicBool::new(false);

    let (fresh, existing) = ("mcp-kept-fresh", "mcp-kept-existing");
    let state = &State::default();
    let first = list(state, &s, Some(&dir), fresh, &stop);
    assert_eq!(first, [json!({"name": "fixture__fixture_echo", "description": echo().description, "inputSchema": echo().input_schema})]);
    assert_eq!(requests(&log, "tools/list"), 1);
    assert_eq!(list(state, &s, Some(&dir), fresh, &stop), first);
    s.save_session(fresh, "session-1", None).unwrap();
    let (extra, extra_log) = serve(recorded("call_json"));
    mcp_config::save(&dir, "extra", &extra, None, &[echo()]).unwrap();
    assert_eq!(list(state, &s, Some(&dir), fresh, &stop), first);
    assert_eq!(requests(&log, "tools/list"), 1, "a kept offer asks no server");
    assert_eq!(requests(&extra_log, "tools/list"), 0, "new tools are not discovered on resume");

    // a conversation begun before collab kept offers
    s.save_session(existing, "old-session", None).unwrap();
    assert_eq!(list(state, &s, Some(&dir), existing, &stop), Vec::<Value>::new());
    assert_eq!(requests(&log, "tools/list"), 1);

    s.forget_session(existing).unwrap();
    let new = list(state, &s, Some(&dir), existing, &stop);
    assert!(new.contains(&first[0]) && new.iter().any(|tool| tool["name"] == "extra__fixture_echo"));
    assert_eq!(requests(&log, "tools/list"), 2);
    assert_eq!(requests(&extra_log, "tools/list"), 1);
}

#[test]
fn stopping_the_second_server_s_discovery_still_delivers_the_first_server_s_approval_notice() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (first, first_log) = serve(recorded("call_json"));
    let old = Tool { description: "The approved definition.".into(), ..echo() };
    mcp_config::save(&dir, "fixture", &first, None, std::slice::from_ref(&old)).unwrap();
    let member = "mcp-stop-second-discovery";
    let pinned = mcp_tools::pin(&dir, member, COLLAB, FULL, &old.description, &old.input_schema, &json!({})).unwrap();
    pinned.save_approval(&dir).unwrap();
    let first_list = AtomicBool::new(true);
    let state = Arc::new(State::default());
    let remote = state.clone();
    let (second, second_log) = serve(move |req| {
        if req.json()["method"] == "tools/list" && first_list.swap(false, Ordering::SeqCst) {
            revoke(&remote, member);
        }
        recorded("call_json")(req)
    });
    mcp_config::save(&dir, "later", &second, None, &[echo()]).unwrap();
    let lock = std::fs::File::options().read(true).write(true).open(dir.join(".lock")).unwrap();
    lock.try_lock().unwrap();
    let s = store();
    let stop = AtomicBool::new(false);
    let mut notices = Vec::new();
    let interrupted = super::list(&state, &s, Some(&dir), 0, member, &stop, |note| notices.push(note));
    assert!(interrupted.is_empty());
    assert!(matches!(s.mcp_offered(member).unwrap(), Offered::Due));
    assert_eq!(requests(&first_log, "tools/list"), 1);
    assert_eq!(requests(&second_log, "tools/list"), 1);
    assert!(matches!(&notices[..], [DiscoveryNotice::Withdrawal(note), DiscoveryNotice::Change(_)]
        if note.contains("collab mcp-server revoke fixture fixture_echo")));
    let next = super::list(&state, &s, Some(&dir), 0, member, &stop, |note| notices.push(note));
    assert_eq!(next.len(), 1);
    assert_eq!(next[0]["name"], "later__fixture_echo");
    assert_eq!(notices.len(), 3, "the warning already reached the stream; only the change reaches the hub again");
    assert!(matches!(&notices[2], DiscoveryNotice::Change(_)));
    assert_eq!(requests(&second_log, "tools/list"), 2);
}

/// What `list` adds to a Claude Code member's start, per call: with no
/// settings, no server, one server asked (a new conversation) and one
/// kept (a resume).
/// `cargo nextest run --run-ignored only list_cost --no-capture`.
#[test]
#[ignore]
fn list_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let disk = tempfile::tempdir().unwrap();
    let (empty, dir) = (disk.path().join("empty"), disk.path().join("mcp"));
    fixture(&dir);
    let s = store();
    let stop = AtomicBool::new(false);
    let measure = |label: &str, rounds: u32, f: &dyn Fn(u32)| {
        let (allocs, bytes, at) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), std::time::Instant::now());
        for n in 0..rounds {
            f(n);
        }
        let took = at.elapsed() / rounds;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(rounds), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(rounds));
        println!("{label}: {took:?}, {allocs} allocations, {bytes} bytes per call");
    };
    let state = &State::default();
    measure("no settings", 200, &|n| drop(list(state, &s, None, &format!("a{n}"), &stop)));
    measure("no server", 200, &|n| drop(list(state, &s, Some(&empty), &format!("b{n}"), &stop)));
    measure("one server, asked", 50, &|n| drop(list(state, &s, Some(&dir), &format!("c{n}"), &stop)));
    measure("one server, kept", 200, &|_| drop(list(state, &s, Some(&dir), "c0", &stop)));
    #[cfg(unix)]
    {
        let local = crate::mcp::fake::local("", crate::mcp::fake::ANSWER);
        measure("one local server, asked", 200, &|n| drop(list(state, &s, Some(&local.dir), &format!("d{n}"), &stop)));
        assert!(local.pids().is_empty());
    }
}

/// With no MCP server the list is empty and nothing is asked.
#[test]
fn no_server_lists_nothing() {
    let disk = tempfile::tempdir().unwrap();
    let s = store();
    let stop = AtomicBool::new(false);
    let state = &State::default();
    assert!(list(state, &s, Some(&disk.path().join("mcp")), "mcp-empty-settings", &stop).is_empty());
    assert!(list(state, &s, None, "mcp-no-settings", &stop).is_empty());
}

#[test]
fn project_switch_keeps_forwarded_offers_until_a_new_conversation() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let log = fixture(&dir);
    let (here, other) = (store(), store());
    let stop = AtomicBool::new(false);
    let (a, b) = (State::default(), State::default());
    let offer = |store: &Session, project, name| super::list(if project == 1 { &a } else { &b }, store, Some(&dir), project, name, &stop, drop);
    let previous = offer(&here, 1, "project-switch-kept");
    assert_eq!(previous.len(), 1);
    mcp_config::set_project_disabled(&dir, "fixture", 1, true).unwrap();
    assert_eq!(offer(&here, 1, "project-switch-kept"), previous);
    assert!(offer(&here, 1, "project-switch-empty").is_empty());
    assert_eq!(requests(&log, "tools/list"), 1);
    assert_eq!(offer(&other, 2, "project-switch-other"), previous);
    assert_eq!(requests(&log, "tools/list"), 2);

    mcp_config::set_project_disabled(&dir, "fixture", 1, false).unwrap();
    // The provider can ask again before it returns its session ID.
    assert!(offer(&here, 1, "project-switch-empty").is_empty());
    assert_eq!(requests(&log, "tools/list"), 2);
    here.forget_session("project-switch-empty").unwrap();
    assert_eq!(offer(&here, 1, "project-switch-empty"), previous);
    assert_eq!(requests(&log, "tools/list"), 3);
}

#[test]
fn acp_uncertainty_key_ignores_json_object_order_but_not_the_tool() {
    let input = |s| serde_json::from_str::<Value>(s).unwrap();
    let a = AcpKey::new(FULL, &input(r#"{"a":{"z":2,"l":1},"b":3}"#)).unwrap();
    let b = AcpKey::new(FULL, &input(r#"{"b":3,"a":{"l":1,"z":2}}"#)).unwrap();
    assert_eq!(a.prefix(), b.prefix());
    assert_ne!(a.id, b.id);
    assert_ne!(a.prefix(), AcpKey::new("another__tool", &input(r#"{"b":3,"a":{"l":1,"z":2}}"#)).unwrap().prefix());
}

#[test]
fn acp_cards_stop_expire_and_send_once_per_answer() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().join("mcp");
    let log = fixture(&dir);
    let s = store();
    let hub = Hub::new(store()).unwrap();
    let (tx, rx) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let member = "acp-cards";
    let state = &hub.personal_mcp;
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    let target = json!({"text":"hello"});
    let offer = || AcpCall::begin(state, member, FULL, &target, Arc::default()).unwrap();
    let run = |call: &AcpCall, timeout| {
        let now = Instant::now();
        call.run(&hub, &s, Some(&dir), FULL, target.clone(), now + timeout, now + Duration::from_secs(5), || false)
    };
    let card = || loop {
        match rx.recv_timeout(Duration::from_secs(5)).unwrap().1 {
            Card::Ask { event, answer, warning, .. } => {
                let AgentEvent::McpAsk { request_id, input, target: line, .. } = *event else { panic!("expected an MCP card") };
                assert!(!warning && input == target && line.starts_with("Send to MCP server fixture at http") && !line.contains(TOKEN));
                break (request_id, answer);
            }
            Card::Closed { .. } => {}
            _ => panic!("expected an MCP card"),
        }
    };
    let before = offer();
    revoke(state, member);
    assert!(run(&before, Duration::from_secs(5)).0.contains("stopped"));
    assert!(rx.try_recv().is_err());
    drop(before);
    let planned = offer();
    assert!(planned.run(&hub, &s, Some(&dir), FULL, target.clone(), Instant::now(), Instant::now(), || true).0.contains("plan mode"));
    assert!(rx.try_recv().is_err());
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| run(&offer(), Duration::from_secs(5)));
        }
        let (id1, yes) = card();
        let (id2, no) = card();
        assert_ne!(id1, id2);
        yes.send(Approval::Once).unwrap();
        no.send(Approval::Deny).unwrap();
    });
    assert_eq!(requests(&log, "tools/call"), 1);
    std::thread::scope(|scope| {
        let running = scope.spawn(|| run(&offer(), Duration::from_secs(5)));
        let (_, yes) = card();
        revoke(state, member);
        let _ = yes.send(Approval::Once);
        assert!(running.join().unwrap().0.contains("stopped"));
    });
    std::thread::scope(|scope| {
        // long enough that the card is asked before it expires
        let running = scope.spawn(|| run(&offer(), Duration::from_secs(2)));
        let (id, yes) = card();
        assert_eq!(running.join().unwrap(), (EXPIRED.into(), true, false));
        assert!(yes.send(Approval::Once).is_err());
        assert!(matches!(rx.recv_timeout(Duration::from_secs(1)).unwrap().1, Card::Closed { request_id, expired: true } if request_id == id));
    });
    assert_eq!(requests(&log, "tools/call"), 1);
}

#[test]
fn acp_stop_after_send_ends_it_and_leaves_an_undelivered_notice() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(|req| if req.json()["method"] == "tools/call" { None } else { recorded("call_json")(req) });
    mcp_config::save(&dir, "fixture", &url, Some(TOKEN), &[echo()]).unwrap();
    let s = store();
    let hub = Hub::new(store()).unwrap();
    let (tx, rx) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let member = "acp-stop-flight";
    let state = &hub.personal_mcp;
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    let input = json!({"text":"hello"});
    let call = AcpCall::begin(state, member, FULL, &input, Arc::default()).unwrap();
    let now = Instant::now();
    std::thread::scope(|scope| {
        let running =
            scope.spawn(|| call.run(&hub, &s, Some(&dir), FULL, input.clone(), now + Duration::from_secs(3), now + Duration::from_secs(15), || false));
        let (_, Card::Ask { answer, .. }) = rx.recv_timeout(Duration::from_secs(3)).unwrap() else { panic!("expected a card") };
        answer.send(Approval::Once).unwrap();
        while requests(&log, "tools/call") == 0 {
            assert!(Instant::now() < now + Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        revoke(state, member);
        assert_eq!(running.join().unwrap(), (UNCERTAIN.into(), true, true));
    });
    drop(call);
    let mut notices = AcpNotices::new(state.clone(), Session::new(s.database()).unwrap(), member);
    let pending = notices.pending().unwrap();
    assert_eq!(pending[0].1, format!("[collab] {FULL}: {UNCERTAIN}"));
    notices.delivered(&pending[0].0).unwrap();
    assert!(notices.pending().unwrap().is_empty());
    assert_eq!(requests(&log, "tools/call"), 1);
}

#[test]
fn acp_deadline_returns_uncertainty_but_does_not_send_twice() {
    let disk = tempfile::tempdir().unwrap();
    let dir = &disk.path().join("mcp");
    let first = AtomicBool::new(true);
    let (url, log) =
        serve(move |req| if req.json()["method"] == "tools/call" && first.swap(false, Ordering::SeqCst) { None } else { recorded("call_json")(req) });
    mcp_config::save(dir, "fixture", &url, Some(TOKEN), &[echo()]).unwrap();
    let s = store();
    let hub = Hub::new(store()).unwrap();
    let (tx, rx) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let member = "acp-deadline";
    let state = &hub.personal_mcp;
    list(state, &s, Some(dir), member, &AtomicBool::new(false));
    let args = json!({"text":"hello"});
    let call = AcpCall::begin(state, member, FULL, &args, Arc::default()).unwrap();
    let started = Instant::now();
    std::thread::scope(|scope| {
        let running =
            scope.spawn(|| call.run(&hub, &s, Some(dir), FULL, args.clone(), started + Duration::from_secs(2), started + Duration::from_secs(3), || false));
        let (_, Card::Ask { answer, warning: false, .. }) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else { panic!("expected first card") };
        answer.send(Approval::Always).unwrap();
        assert_eq!(running.join().unwrap(), (UNCERTAIN.into(), true, true));
    });
    assert_eq!(requests(&log, "tools/call"), 1);
    assert!(s.calls_started_in(&mcp_calls(member)).unwrap().is_empty());
    call.delivered(&s);
    drop(call);
    let mut notices = AcpNotices::new(state.clone(), Session::new(s.database()).unwrap(), member);
    assert!(notices.pending().unwrap().is_empty(), "the delivered result must not be sent twice");
    let again = AcpCall::begin(state, member, FULL, &args, Arc::default()).unwrap();
    let now = Instant::now();
    std::thread::scope(|scope| {
        let running = scope.spawn(|| again.run(&hub, &s, Some(dir), FULL, args.clone(), now + Duration::from_secs(2), now + Duration::from_secs(3), || false));
        let (_, Card::Ask { answer, warning: true, .. }) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else { panic!("uncertain call needs a warning") };
        answer.send(Approval::Deny).unwrap();
        assert!(running.join().unwrap().0.contains("denied"));
    });
    assert_eq!(requests(&log, "tools/call"), 1);
    let now = Instant::now();
    let saved = AcpCall::begin(state, member, FULL, &args, Arc::default()).unwrap();
    let result = std::thread::scope(|scope| {
        let running = scope.spawn(|| saved.run(&hub, &s, Some(dir), FULL, args, now, now + Duration::from_secs(2), || false));
        answer_saved(rx.recv_timeout(Duration::from_secs(2)).unwrap().1);
        running.join().unwrap()
    });
    assert!(!result.1, "{result:?}");
    assert!(matches!(rx.try_recv().unwrap().1, Card::Notice(note) if note.contains("fixture · fixture_echo") && note.contains("Always Allow")));
    assert!(rx.try_recv().is_err());
    assert_eq!(requests(&log, "tools/call"), 2);
}

#[test]
fn acp_effect_cut_between_send_and_reply_is_not_retried() {
    const CHILD: &str = "COLLAB_TEST_ACP_FORWARD_CUT";
    const MEMBER: &str = "acp-crash";
    let input = json!({"text":"hello"});
    if let Some(at) = std::env::var_os(CHILD) {
        let at = std::path::PathBuf::from(at);
        let s = store_in(&at);
        let dir = at.join("mcp");
        let hub = Hub::new(store()).unwrap();
        list(&hub.personal_mcp, &s, Some(&dir), MEMBER, &AtomicBool::new(false));
        // the screen lets the saved call go
        let (tx, rx) = mpsc::channel();
        hub.set_forwarded(tx, false);
        std::thread::spawn(move || {
            for (_, card) in rx {
                if matches!(card, Card::Saved { .. }) {
                    answer_saved(card);
                }
            }
        });
        let acp = AcpCall::begin(&hub.personal_mcp, MEMBER, FULL, &input, Arc::default()).unwrap();
        let t = Instant::now();
        panic!("the call is held: {:?}", acp.run(&hub, &s, Some(&dir), FULL, input, t + Duration::from_secs(15), t + Duration::from_secs(30), || false));
    }
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(|req| if req.json()["method"] == "tools/call" { None } else { recorded("call_json")(req) });
    let tool = echo();
    mcp_config::save(&dir, "fixture", &url, Some(TOKEN), std::slice::from_ref(&tool)).unwrap();
    mcp_tools::pin(&dir, MEMBER, COLLAB, FULL, &tool.description, &tool.input_schema, &input).unwrap().save_approval(&dir).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "runtime::forward::tests::acp_effect_cut_between_send_and_reply_is_not_retried"])
        .env(CHILD, disk.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while requests(&log, "tools/call") == 0 {
        assert!(child.try_wait().unwrap().is_none() && Instant::now() < deadline, "the child sent no call");
        std::thread::sleep(Duration::from_millis(5));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let s = store_in(disk.path());
    let hub = Hub::new(store()).unwrap();
    let state = &hub.personal_mcp;
    assert!(cut(state, &s, MEMBER).unwrap().is_empty(), "Claude recovery does not claim an ACP call");
    let mut notices = AcpNotices::new(state.clone(), Session::new(s.database()).unwrap(), MEMBER);
    let pending = notices.pending().unwrap();
    assert_eq!(pending[0].1, format!("[collab] {FULL}: {UNCERTAIN}"));
    assert_eq!(notices.pending().unwrap(), pending, "a read cannot mark the notice sent");
    notices.delivered(&pending[0].0).unwrap();
    assert!(notices.pending().unwrap().is_empty());
    let key = AcpKey::new(FULL, &input).unwrap();
    assert!(s.mcp_warning(&mcp_calls(MEMBER), key.prefix()).unwrap().is_some());
    assert!(s.mcp_warning(&mcp_calls("other"), key.prefix()).unwrap().is_none());
    assert!(s.mcp_warning(&mcp_calls(MEMBER), AcpKey::new(FULL, &json!({"text":"different"})).unwrap().prefix()).unwrap().is_none());
    list(state, &s, Some(&dir), MEMBER, &AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let again = AcpCall::begin(state, MEMBER, FULL, &input, Arc::default()).unwrap();
    let now = Instant::now();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| again.run(&hub, &s, Some(&dir), FULL, input, now + Duration::from_secs(3), now + Duration::from_secs(4), || false));
        let (_, Card::Ask { answer, warning: true, .. }) = rx.recv_timeout(Duration::from_secs(2)).unwrap() else { panic!("crash must require a warning") };
        answer.send(Approval::Deny).unwrap();
        assert!(waiting.join().unwrap().0.contains("denied"));
    });
    assert_eq!(requests(&log, "tools/call"), 1);
}

/// The screen lets a call under a saved approval go.
fn answer_saved(card: Card) {
    let Card::Saved { answer, .. } = card else { panic!("expected the question of a saved call") };
    answer.send(Approval::Once).unwrap();
}

/// The fake server, its `tools/list` held until `open`, with the echo
/// tool approved and always allowed for `member`'s calls with `args`.
fn saved_fixture(dir: &Path, member: &str, args: &Value, open: Arc<AtomicBool>) -> Log {
    let (url, log) = serve(move |req| {
        if req.json()["method"] == "tools/list" {
            wait_until(|| open.load(Ordering::SeqCst));
            if !open.load(Ordering::SeqCst) {
                return None;
            }
        }
        recorded("call_json")(req)
    });
    let tool = echo();
    mcp_config::save(dir, "fixture", &url, Some(TOKEN), std::slice::from_ref(&tool)).unwrap();
    mcp_tools::pin(dir, member, COLLAB, FULL, &tool.description, &tool.input_schema, args).unwrap().save_approval(dir).unwrap();
    log
}

/// A call under a saved approval waits at the server's list while an
/// earlier call of the same tool and arguments ends unknown: it is not
/// sent, and the person's card shows the warning.
#[test]
fn a_saved_acp_call_is_not_sent_after_an_earlier_call_became_unknown() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (member, args) = ("acp-saved-race", json!({"text":"hello"}));
    let open = Arc::new(AtomicBool::new(true));
    let log = saved_fixture(&dir, member, &args, open.clone());
    let s = store();
    let hub = Hub::new(store()).unwrap();
    let (tx, rx) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let state = &hub.personal_mcp;
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    // the call's own list waits
    open.store(false, Ordering::SeqCst);
    let lists = requests(&log, "tools/list");
    let call = AcpCall::begin(state, member, FULL, &args, Arc::default()).unwrap();
    let now = Instant::now();
    std::thread::scope(|scope| {
        let running = scope.spawn(|| call.run(&hub, &s, Some(&dir), FULL, args.clone(), now + Duration::from_secs(3), now + Duration::from_secs(5), || false));
        let card = || loop {
            match rx.recv_timeout(Duration::from_secs(2)).expect("the call's card").1 {
                Card::Ask { answer, warning, .. } => break (answer, warning),
                Card::Notice(_) | Card::Closed { .. } => {}
                Card::Saved { .. } | Card::Outside { .. } => panic!("a call that warns asks the person"),
            }
        };
        answer_saved(rx.recv_timeout(Duration::from_secs(2)).unwrap().1);
        while requests(&log, "tools/list") == lists {
            assert!(Instant::now() < now + Duration::from_secs(2), "the call never listed the tools");
            std::thread::sleep(Duration::from_millis(5));
        }
        // the earlier call's result became unknown meanwhile
        let scope_key = AcpKey::new(FULL, &args).unwrap();
        s.call_started(&mcp_calls(member), "agy:earlier", FULL).unwrap();
        s.mcp_unknown(&mcp_calls(member), "agy:earlier", scope_key.prefix(), "unknown", true).unwrap();
        open.store(true, Ordering::SeqCst);
        let (answer, warning) = card();
        assert!(warning, "the card shows the unknown result");
        answer.send(Approval::Deny).unwrap();
        assert!(running.join().unwrap().0.contains("denied"));
    });
    assert_eq!(requests(&log, "tools/call"), 0);
}

/// The person stopped the member: its ACP agent's call under a saved
/// approval goes only if the screen, which knows of the stop, lets it.
#[test]
fn a_saved_acp_call_of_a_stopped_member_sends_nothing() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (member, args) = ("acp-saved-stop", json!({"text":"hello"}));
    let log = saved_fixture(&dir, member, &args, Arc::new(AtomicBool::new(true)));
    let s = store();
    let hub = Hub::new(store()).unwrap();
    let (tx, rx) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let state = &hub.personal_mcp;
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    let call = AcpCall::begin(state, member, FULL, &args, Arc::default()).unwrap();
    let now = Instant::now();
    std::thread::scope(|scope| {
        let running = scope.spawn(|| call.run(&hub, &s, Some(&dir), FULL, args.clone(), now + Duration::from_secs(3), now + Duration::from_secs(5), || false));
        // the screen drops what comes: the member was stopped
        drop(rx.recv_timeout(Duration::from_secs(2)).expect("the screen hears of the call"));
        assert!(running.join().unwrap().0.contains("stopped"));
    });
    assert_eq!(requests(&log, "tools/call"), 0);
    // its next turn's call goes once the screen lets it
    drop(call);
    let call = AcpCall::begin(state, member, FULL, &args, Arc::default()).unwrap();
    std::thread::scope(|scope| {
        let running = scope.spawn(|| call.run(&hub, &s, Some(&dir), FULL, args.clone(), now + Duration::from_secs(3), now + Duration::from_secs(5), || false));
        answer_saved(rx.recv_timeout(Duration::from_secs(2)).unwrap().1);
        assert!(!running.join().unwrap().1);
    });
    assert!(matches!(rx.try_recv().unwrap().1, Card::Notice(note) if note.contains("Always Allow")));
    assert_eq!(requests(&log, "tools/call"), 1);
}

/// Two calls with the same arguments each want a card: one allowed sends
/// one request, the other none. The allowed call again gets its kept
/// result, sending nothing. The token is in no output.
#[test]
fn one_allowance_sends_at_most_one_request() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let log = fixture(&dir);
    let s = store();
    let member = "one-mcp-allowance";
    let state = &State::default();
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    let args = json!({"text": "hello"});
    card(state, member, &dir, "r1", "toolu_1", &args, true);
    asked(state, member, Some(&dir), "r2", "toolu_2", FULL, &args).unwrap();

    let (text, is_error) = send(state, &s, &dir, member, "toolu_1", &args);
    assert_eq!((text.as_str(), is_error), (format!("{}hello", mcp_tools::OUTPUT_HEAD).as_str(), false));
    let (text, is_error) = send(state, &s, &dir, member, "toolu_2", &args);
    assert_eq!((text.as_str(), is_error), (format!("{FULL} not run: the person did not allow this call.").as_str(), true));
    assert_eq!(requests(&log, "tools/call"), 1);
    assert_eq!(send(state, &s, &dir, member, "toolu_1", &args).0, format!("{}hello", mcp_tools::OUTPUT_HEAD));
    assert_eq!(requests(&log, "tools/call"), 1);
    let sent = log.lock().unwrap().iter().find(|r| r.json()["method"] == "tools/call").unwrap().clone();
    assert_eq!(sent.header("authorization"), Some(format!("Bearer {TOKEN}").as_str()));
    assert!(!text.contains(TOKEN));
}

/// A refused card, other arguments than the card showed, a server
/// removed after the card, a /stop before the answer or before the call:
/// no request goes, and the member reads why.
#[test]
fn a_call_the_person_did_not_allow_as_it_comes_sends_nothing() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let log = fixture(&dir);
    let s = store();
    let member = "mcp-call-denied";
    let state = &State::default();
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    let args = json!({"text": "hello"});
    let not = |call_id: &str, args: &Value| send(state, &s, &dir, member, call_id, args);

    card(state, member, &dir, "r1", "toolu_1", &args, false);
    assert_eq!(not("toolu_1", &args).0, format!("{FULL} not run: the person did not allow this call."));

    card(state, member, &dir, "r2", "toolu_2", &args, true);
    assert_eq!(not("toolu_2", &json!({"text": "other"})).0, format!("{FULL} not run: the person allowed another call."));

    // the answer of an ask from before a /stop allows nothing
    asked(state, member, Some(&dir), "r3", "toolu_3", FULL, &args).unwrap();
    revoke(state, member);
    assert_eq!(answered(state, member, "r3", Some(&args)), None);
    assert_eq!(not("toolu_3", &args).0, format!("{FULL} not run: the person did not allow this call."));

    // a /stop after the answer, before the call
    card(state, member, &dir, "r4", "toolu_4", &args, true);
    revoke(state, member);
    assert_eq!(not("toolu_4", &args).0, format!("{FULL} not run: the person did not allow this call."));

    card(state, member, &dir, "r5", "toolu_5", &args, true);
    mcp_config::remove(&dir, "fixture").unwrap();
    assert_eq!(not("toolu_5", &args).0, format!("{FULL} not run: MCP server fixture was removed."));
    assert_eq!(requests(&log, "tools/call"), 0);
}

/// A call the conversation does not offer, or whose server is gone, is
/// not pinned: its ask is refused with why, and no card shows.
#[test]
fn a_call_that_cannot_be_pinned_is_refused_with_why() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    fixture(&dir);
    let s = store();
    let member = "unpinned-mcp-call";
    let args = json!({});
    let state = &State::default();
    assert_eq!(asked(state, member, Some(&dir), "r1", "toolu_1", FULL, &args).unwrap_err(), "this conversation does not offer it");
    assert_eq!(refusal(state, member, "r1").as_deref(), Some("this conversation does not offer it."));
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    mcp_config::remove(&dir, "fixture").unwrap();
    let why = asked(state, member, Some(&dir), "r2", "toolu_2", FULL, &args).unwrap_err();
    assert_eq!(why, "no approved MCP server has this tool now: its server was removed or replaced");
    assert_eq!(answered(state, member, "r2", Some(&args)), None);
    assert_eq!(asked(state, member, None, "r3", "toolu_3", FULL, &args).unwrap_err(), "this member has no MCP server settings");
}

/// A /stop while the server works on the call ends the wait; its result
/// is then not known, which the same call again says.
#[test]
fn a_stop_while_the_call_runs_ends_it() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(|req| if req.json()["method"] == "tools/call" { None } else { recorded("call_json")(req) });
    mcp_config::save(&dir, "fixture", &url, Some(TOKEN), &[echo()]).unwrap();
    let s = store();
    let member = "stop-during-mcp-call";
    let state = &State::default();
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    let args = json!({"text": "hello"});
    card(state, member, &dir, "r1", "toolu_1", &args, true);
    std::thread::scope(|scope| {
        let running = scope.spawn(|| send(state, &s, &dir, member, "toolu_1", &args));
        wait_until(|| running.is_finished() || requests(&log, "tools/call") > 0);
        let sent = requests(&log, "tools/call");
        revoke(state, member);
        let (text, is_error) = running.join().unwrap();
        assert_eq!(sent, 1, "expected the call before /stop: {text}");
        assert!(is_error && text.starts_with(&format!("{FULL} result unknown: the call went to the server")), "{text}");
    });
    assert_eq!(requests(&log, "tools/call"), 1);
}

/// The store kept in `at`, opened: as collab opens it as it starts.
fn store_in(at: &Path) -> Session {
    let db = stoolap::Database::open(&format!("file://{}", at.join("db").display())).unwrap();
    crate::store::init_schema(&db).unwrap();
    Session::new(db).unwrap()
}

/// collab stops after the server got the call and before its result was
/// kept: a child collab sends the call and is killed while the server
/// holds it. After the restart, with the store opened again, the call is
/// not sent again. Its member, and no other, is told once that its result
/// is not known, and the same call again says so.
#[test]
fn a_call_cut_by_a_restart_is_not_sent_again() {
    const CHILD: &str = "COLLAB_TEST_FORWARD_CUT";
    let member = "mcp-restart-cut";
    let args = json!({"text": "hello"});
    let state = &State::default();
    if let Some(at) = std::env::var_os(CHILD) {
        // the collab that stops: it waits on the answer until it is killed
        let at = std::path::PathBuf::from(at);
        let (s, dir) = (store_in(&at), at.join("mcp"));
        list(state, &s, Some(&dir), member, &AtomicBool::new(false));
        card(state, member, &dir, "r1", "toolu_1", &args, true);
        let out = send(state, &s, &dir, member, "toolu_1", &args);
        panic!("the server holds the call, yet it ended: {out:?}");
    }
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(|req| if req.json()["method"] == "tools/call" { None } else { recorded("call_json")(req) });
    mcp_config::save(&dir, "fixture", &url, Some(TOKEN), &[echo()]).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "runtime::forward::tests::a_call_cut_by_a_restart_is_not_sent_again"])
        .env(CHILD, disk.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while requests(&log, "tools/call") == 0 {
        assert!(child.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline, "the child collab sent no call");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    child.kill().unwrap();
    child.wait().unwrap();

    let s = store_in(disk.path());
    assert!(cut(state, &s, "mcp-restart-other").unwrap().is_empty(), "another member is told nothing");
    let open = cut(state, &s, member).unwrap();
    assert_eq!(open, [("toolu_1".to_owned(), FULL.to_owned())]);
    // not sent yet: a second restart tells it again
    assert_eq!(cut(state, &s, member).unwrap(), open);
    told(&s, member, &open).unwrap();
    assert!(cut(state, &s, member).unwrap().is_empty(), "told once");
    // the conversation goes on with its kept offer
    list(state, &s, Some(&dir), member, &AtomicBool::new(false));
    card(state, member, &dir, "r1", "toolu_1", &args, true);
    assert_eq!(send(state, &s, &dir, member, "toolu_1", &args), (unknown(FULL), true));
    assert_eq!(requests(&log, "tools/call"), 1);
}

/// Two members' programs give the same request and call ids for the same
/// arguments: each answer allows only its own member's call, in either
/// order.
#[test]
fn a_member_s_answer_allows_only_its_own_call() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let log = fixture(&dir);
    let s = store();
    let args = json!({"text": "hello"});
    let (first, second) = ("mcp-answer-first", "mcp-answer-second");
    let state = &State::default();
    for (yes, no) in [(first, second), (second, first)] {
        let (request, call_id) = (format!("r-{yes}"), format!("toolu-{yes}"));
        for name in [yes, no] {
            list(state, &s, Some(&dir), name, &AtomicBool::new(false));
            asked(state, name, Some(&dir), &request, &call_id, FULL, &args).unwrap();
        }
        // answered in the order they did not ask
        assert_eq!(answered(state, no, &request, None), None);
        assert_eq!(answered(state, yes, &request, Some(&args)).as_deref(), Some(call_id.as_str()));
        assert_eq!(send(state, &s, &dir, no, &call_id, &args).0, format!("{FULL} not run: the person did not allow this call."));
        assert_eq!(send(state, &s, &dir, yes, &call_id, &args).0, format!("{}hello", mcp_tools::OUTPUT_HEAD));
    }
    assert_eq!(requests(&log, "tools/call"), 2);
    // a request withdrawn before its answer allows nothing
    asked(state, first, Some(&dir), "r-w", "toolu-w", FULL, &args).unwrap();
    unask(state, first, "r-w");
    assert_eq!(answered(state, first, "r-w", Some(&args)), None);
}

/// A member renamed keeps its calls: the same call again gets its kept
/// result under the new name and, the rename undone, under the old one.
#[test]
fn a_renamed_member_s_call_is_not_sent_again() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let log = fixture(&dir);
    let s = store();
    let args = json!({"text": "hello"});
    let done = format!("{}hello", mcp_tools::OUTPUT_HEAD);
    let (old, new) = ("mcp-before-rename", "mcp-after-rename");
    let state = &State::default();
    list(state, &s, Some(&dir), old, &AtomicBool::new(false));
    s.save_session(old, "session-1", None).unwrap();
    card(state, old, &dir, "r1", "toolu_1", &args, true);
    assert_eq!(send(state, &s, &dir, old, "toolu_1", &args).0, done);
    s.rename_member(old, new, false).unwrap();
    list(state, &s, Some(&dir), new, &AtomicBool::new(false));
    card(state, new, &dir, "r2", "toolu_1", &args, true);
    assert_eq!(send(state, &s, &dir, new, "toolu_1", &args).0, done);
    s.rename_member(new, old, true).unwrap();
    card(state, old, &dir, "r3", "toolu_1", &args, true);
    assert_eq!(send(state, &s, &dir, old, "toolu_1", &args).0, done);
    assert_eq!(requests(&log, "tools/call"), 1);
}

/// A /stop while the servers are asked for a new conversation's tools
/// ends the asking: none are listed, and none kept.
#[test]
fn a_stop_while_the_tools_are_asked_ends_it() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(|req| if req.json()["method"] == "tools/list" { None } else { recorded("call_json")(req) });
    mcp_config::save(&dir, "fixture", &url, Some(TOKEN), &[echo()]).unwrap();
    let s = store();
    let member = "stop-during-mcp-list";
    let state = &State::default();
    let listed = std::thread::scope(|scope| {
        let listing = scope.spawn(|| list(state, &s, Some(&dir), member, &AtomicBool::new(false)));
        wait_until(|| listing.is_finished() || requests(&log, "tools/list") > 0);
        let sent = requests(&log, "tools/list");
        revoke(state, member);
        let listed = listing.join().unwrap();
        assert_eq!(sent, 1, "expected a tool list request before /stop");
        listed
    });
    assert!(listed.is_empty());
    assert!(matches!(s.mcp_offered(member).unwrap(), Offered::Due), "nothing kept");
    // A list that starts after collab has begun to close does not send a request.
    let closing = AtomicBool::new(true);
    assert!(list(state, &s, Some(&dir), member, &closing).is_empty());
    assert_eq!(requests(&log, "tools/list"), 1);
}

#[cfg(unix)]
const LOCAL: &str = "mcp__collab__local__peek";

#[cfg(unix)]
#[test]
fn projects_with_the_same_mcp_registration_keep_approvals_and_processes_separate() {
    use crate::mcp::fake::{ANSWER, gone, local};
    let f = local(
        "",
        &format!(
            r#"case "$l" in *'"hold":true'*)
        i=0; while [ ! -e "$1/release" ] && [ "$i" -lt 100 ]; do sleep 0.05; i=$((i+1)); done;; esac; {ANSWER}"#
        ),
    );
    let (a, b) = (Hub::new(store()).unwrap(), Hub::new(store()).unwrap());
    let (sa, sb) = (a.read(|s| Session::new(s.database())).unwrap(), b.read(|s| Session::new(s.database())).unwrap());
    let (left, right) = (&a.personal_mcp, &b.personal_mcp);
    let member = "ann";
    let hold = json!({"hold":true});
    let fast = json!({});
    a.join(member).unwrap();
    b.join(member).unwrap();
    for (hub, s) in [(&a, &sa), (&b, &sb)] {
        let state = &hub.personal_mcp;
        assert_eq!(list(state, s, Some(&f.dir), member, hub.stop_flag()).len(), 1);
        assert!(asked(state, member, Some(&f.dir), "r1", "c1", LOCAL, &hold).is_ok());
        assert_eq!(answered(state, member, "r1", Some(&hold)).as_deref(), Some("c1"));
        assert!(asked(state, member, Some(&f.dir), "r2", "c2", LOCAL, &fast).is_ok());
    }
    let invoke =
        |hub: &Hub, s: &Session, name, id, args: &Value| call(&hub.personal_mcp, s, Some(&f.dir), name, id, LOCAL, args, Arc::default(), hub.stop_flag(), drop);
    std::thread::scope(|scope| {
        let b_call = scope.spawn(|| invoke(&b, &sb, member, "c1", &hold));
        f.wait_for("tools/call", 1);
        let b_pid = f.pids()[0].clone();
        let a_call = scope.spawn(|| invoke(&a, &sa, member, "c1", &hold));
        f.wait_for("tools/call", 2);
        let a_pid = f.pids()[1].clone();

        // The same cleanup that /clear performs for the old conversation.
        end_member(left, member);
        assert!(a_call.join().unwrap().1);
        sa.forget_session(member).unwrap();
        assert!(gone(&a_pid));
        assert_eq!(answered(left, member, "r2", Some(&fast)), None);
        assert!(!b_call.is_finished());

        assert_eq!(list(left, &sa, Some(&f.dir), member, a.stop_flag()).len(), 1);
        asked(left, member, Some(&f.dir), "r3", "c3", LOCAL, &fast).unwrap();
        answered(left, member, "r3", Some(&fast)).unwrap();
        assert!(!invoke(&a, &sa, member, "c3", &fast).1);
        a.rename_member(member, "bea").unwrap();
        assert!(gone(&f.pids()[2]));

        assert_eq!(list(left, &sa, Some(&f.dir), "bea", a.stop_flag()).len(), 1);
        asked(left, "bea", Some(&f.dir), "r4", "c4", LOCAL, &fast).unwrap();
        answered(left, "bea", "r4", Some(&fast)).unwrap();
        assert!(!invoke(&a, &sa, "bea", "c4", &fast).1);
        a.stop_work();
        assert!(gone(&f.pids()[3]));
        assert!(!b_call.is_finished());

        std::fs::write(f.seen.path().join("release"), []).unwrap();
        assert_eq!(b_call.join().unwrap(), (format!("{}call 1 of {b_pid}", mcp_tools::OUTPUT_HEAD), false));
        assert_eq!(answered(right, member, "r2", Some(&fast)).as_deref(), Some("c2"));
        assert_eq!(invoke(&b, &sb, member, "c2", &fast), (format!("{}call 2 of {b_pid}", mcp_tools::OUTPUT_HEAD), false));
        b.stop_work();
        assert!(gone(&b_pid));
    });
}

/// A Claude Code member and a local server: the list starts no process;
/// the card shows the program and its arguments; two allowed calls go to
/// one process.
#[cfg(unix)]
#[test]
fn a_claude_members_calls_to_a_local_server_keep_one_process() {
    use crate::mcp::fake::{ANSWER, local};
    let f = local("", ANSWER);
    let s = store();
    let member = "mcp-local-kept-process";
    let state = &State::default();
    let listed = list(state, &s, Some(&f.dir), member, &AtomicBool::new(false));
    assert_eq!(listed[0]["name"], "local__peek");
    assert!(f.pids().is_empty());
    for (n, call_id) in [(1, "toolu_1"), (2, "toolu_2")] {
        let (_, target, _) = asked(state, member, Some(&f.dir), call_id, call_id, LOCAL, &json!({})).unwrap();
        assert!(target.starts_with(r#"Send to MCP server local, command "/bin/sh" "-c" "echo $$"#), "{target}");
        answered(state, member, call_id, Some(&json!({})));
        let (text, _) = call(state, &s, Some(&f.dir), member, call_id, LOCAL, &json!({}), Arc::default(), &AtomicBool::new(false), drop);
        assert_eq!(text, format!("{}call {n} of {}", mcp_tools::OUTPUT_HEAD, f.pids()[0]));
    }
    assert_eq!(f.pids().len(), 1);
}

/// A Claude Code member's and an Antigravity member's calls to the real
/// `stoolap-mcp` on `memory://` (`fake::stoolap`): each member's calls go
/// to its own process, and read the row its earlier call wrote.
#[cfg(unix)]
#[test]
fn claude_and_antigravity_members_read_what_their_earlier_call_wrote_to_a_real_local_server() {
    use crate::mcp::fake::{STOOLAP_CALLS, stoolap};
    let Some((_disk, dir, _)) = stoolap() else { return };
    let full = |tool: &str| format!("{COLLAB}stoolap__{tool}");
    let s = store();
    let hub = Hub::new(store()).unwrap();
    let (tx, rx) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let (claude, acp) = ("mcp-stoolap-claude", "mcp-stoolap-acp");
    let state = &hub.personal_mcp;
    list(state, &s, Some(&dir), claude, &AtomicBool::new(false));
    list(state, &s, Some(&dir), acp, &AtomicBool::new(false));
    let (mut by_claude, mut by_acp) = (String::new(), String::new());
    for (n, (tool, sql)) in STOOLAP_CALLS.into_iter().enumerate() {
        let (full, args, id) = (full(tool), json!({"sql": sql}), format!("toolu_{n}"));
        asked(state, claude, Some(&dir), &id, &id, &full, &args).unwrap();
        answered(state, claude, &id, Some(&args));
        let is_error;
        (by_claude, is_error) = call(state, &s, Some(&dir), claude, &id, &full, &args, Arc::default(), &AtomicBool::new(false), drop);
        assert!(!is_error, "{by_claude}");

        let acp_call = AcpCall::begin(state, acp, &full, &args, Arc::default()).unwrap();
        let now = Instant::now();
        let uncertain;
        (by_acp, _, uncertain) = std::thread::scope(|scope| {
            let running =
                scope.spawn(|| acp_call.run(&hub, &s, Some(&dir), &full, args.clone(), now + Duration::from_secs(10), now + Duration::from_secs(20), || false));
            let (_, Card::Ask { answer, .. }) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else { panic!("expected a card") };
            answer.send(Approval::Once).unwrap();
            running.join().unwrap()
        });
        assert!(by_acp.starts_with(mcp_tools::OUTPUT_HEAD) && !uncertain, "{by_acp}");
    }
    assert!(by_claude.contains("kept") && by_acp.contains("kept"), "{by_claude}\n{by_acp}");
    assert_eq!((state.pool.running(claude), state.pool.running(acp)), (1, 1));
}

/// An Antigravity member and a local server: a call past the deadline
/// returns at once as uncertain, and the process that ignores the
/// cancellation ends; the next call starts a new one and says so.
#[cfg(unix)]
#[test]
fn an_antigravity_call_to_a_local_server_past_its_deadline_is_uncertain_and_the_next_starts_again() {
    use crate::mcp::fake::{ANSWER, local};
    let f = local("", &format!(r#"if [ ! -e "$1/slept" ]; then : > "$1/slept"; sleep 30; fi; {ANSWER}"#));
    let s = store();
    let hub = Hub::new(store()).unwrap();
    let (tx, rx) = mpsc::channel();
    hub.set_forwarded(tx, false);
    let member = "acp-local";
    let state = &hub.personal_mcp;
    list(state, &s, Some(&f.dir), member, &AtomicBool::new(false));
    let args = json!({});
    let run = |answer_by: Duration, end_by: Duration| {
        let call = AcpCall::begin(state, member, LOCAL, &args, Arc::default()).unwrap();
        let now = Instant::now();
        std::thread::scope(|scope| {
            let running = scope.spawn(|| call.run(&hub, &s, Some(&f.dir), LOCAL, args.clone(), now + answer_by, now + end_by, || false));
            let (_, Card::Ask { answer, .. }) = rx.recv_timeout(Duration::from_secs(3)).unwrap() else { panic!("expected a card") };
            answer.send(Approval::Once).unwrap();
            running.join().unwrap()
        })
    };
    let started = Instant::now();
    assert_eq!(run(Duration::from_secs(1), Duration::from_secs(2)), (UNCERTAIN.into(), true, true));
    // The server would answer after 30 s.
    assert!(started.elapsed() < Duration::from_secs(10));
    let (text, is_error, uncertain) = run(Duration::from_secs(3), Duration::from_secs(10));
    assert_eq!((text, is_error, uncertain), (format!("{}{}call 1 of {}", mcp_tools::RESTARTED, mcp_tools::OUTPUT_HEAD, f.pids()[1]), false, false));
    assert!(crate::mcp::fake::gone(&f.pids()[0]));
}
