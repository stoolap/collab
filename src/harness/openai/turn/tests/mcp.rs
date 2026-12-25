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

//! An OpenAI member's MCP calls against a fake model service and a fake
//! MCP server on loopback.

use super::*;
use crate::mcp::fake::{Log, echo, recorded, serve};
use crate::{mcp_config, mcp_tools};

const FULL: &str = "mcp__fixture__fixture_echo";

/// A fake MCP server named `fixture` in a new settings directory, the
/// person having approved its one tool.
fn approved() -> (tempfile::TempDir, std::path::PathBuf, String, Log) {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(recorded("call_json"));
    mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
    (disk, dir, url, log)
}

/// The tools of a session offered the fixture's tool.
fn offered() -> Box<RawValue> {
    specs(&[mcp_spec(FULL, &echo())], true, false)
}

fn mcp_calls(log: &Log) -> Vec<Vec<u8>> {
    log.lock().unwrap().iter().filter(|r| r.json()["method"] == "tools/call").map(|r| r.body.clone()).collect()
}

/// One turn of member "ann" in mode `mode`, with MCP settings `mcp` and
/// the session's tools `tools`; `answer` answers each card (None: it
/// waits).
#[allow(clippy::too_many_arguments)]
fn mcp_turn(
    url: &str,
    store: &Session,
    mode: &str,
    mcp: &Path,
    tools: &mut Box<RawValue>,
    stop: &AtomicBool,
    answer: impl FnMut(&AgentEvent) -> Option<Option<String>>,
) -> Vec<AgentEvent> {
    mcp_turn_answer(url, store, mode, mcp, tools, stop, &Live::default(), false, answer)
}

#[allow(clippy::too_many_arguments)]
fn mcp_turn_answer(
    url: &str,
    store: &Session,
    mode: &str,
    mcp: &Path,
    tools: &mut Box<RawValue>,
    stop: &AtomicBool,
    live: &Live,
    always: bool,
    mut answer: impl FnMut(&AgentEvent) -> Option<Option<String>>,
) -> Vec<AgentEvent> {
    let (tx, rx): (Sender<Answered>, _) = channel();
    let (dir, apart) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut login = super::super::super::auth::Token("t".into());
    let mut collab = NoTools(Vec::new());
    let mut m = Member {
        url,
        login: &mut login,
        name: "ann",
        session: "s1".into(),
        history_route: Route::default(),
        dir: dir.path(),
        data: apart.path(),
        store,
        tools: &mut collab,
        instructions: &mut "Work.".to_owned(),
        specs: tools,
        fresh: &|_, mcp| ("Work.".to_owned(), specs(mcp, true, false)),
        web_ok: &mut false,
        no_images: &mut None,
        rejected_images: &mut RejectedImages::default(),
        efforts: &mut Efforts::default(),
        mcp: Some((mcp, 0)),
        answers: &rx,
        stop,
        live,
        context: 0,
        estimate: 0,
        auto: true,
        turn: 1,
        seq: 0,
        unrecorded: (0, String::new()),
        refusal: None,
        retry: TurnRetry::Never,
        status: None,
    };
    let mut events = Vec::new();
    m.turn("hi", &Settings { model: "gpt-test", effort: Some("low"), mode, window: None, speed: None }, &mut Vec::new(), &mut |e| {
        if let AgentEvent::McpAsk { request_id, .. } = &e
            && let Some(refused) = answer(&e)
        {
            tx.send(Answered { id: request_id.clone(), refused, always }).unwrap();
        }
        // a card taken back has no call waiting on it as it goes: an answer
        // sent now (thread::Handle::answer) goes nowhere
        if let AgentEvent::AskWithdrawn { request_id } = &e {
            assert!(!live.waits_on(request_id), "{request_id} still waits as its card is taken back");
        }
        events.push(e);
    });
    events
}

/// In default, acceptEdits and auto a call without a grant asks on a card;
/// approved, the server gets the body the card showed,
/// and the model reads its result as data. In plan mode it is refused,
/// with no card and no request.
#[test]
fn an_mcp_call_asks_in_each_mode_but_plan_and_sends_what_the_card_showed() {
    let args = serde_json::json!({"text": "hello"});
    for mode in ["default", "acceptEdits", "auto", "plan"] {
        let (_disk, dir, mcp_url, log) = approved();
        let (url, got) = server(vec![Some(calls("c1", FULL, args.clone())), Some(answer("ok"))]);
        let mut shown = None;
        let events = mcp_turn(&url, &db(), mode, &dir, &mut offered(), &AtomicBool::new(false), |e| {
            shown = Some(());
            // the card names where the call goes, as pinned, and the arguments as sent
            let AgentEvent::McpAsk { tool, input, server, target, name, .. } = e else { unreachable!() };
            assert_eq!((tool.as_str(), input), (FULL, &args), "{mode}");
            let line = crate::mcp_tools::sent_at("fixture", &mcp_url, "fixture_echo");
            assert_eq!((server.as_str(), target.as_str(), name.as_str()), ("fixture", line.as_str(), "fixture_echo"), "{mode}");
            Some(None)
        });
        assert_eq!(end(&events), (false, ""), "{mode}");
        let out = output(&got.lock().unwrap()[1], "c1");
        if mode == "plan" {
            assert!(shown.is_none(), "plan mode showed a card");
            assert_eq!(out, format!("{FULL} refused: you are planning: an MCP tool runs only after your plan is approved"));
            assert!(log.lock().unwrap().is_empty(), "plan mode sent a request");
        } else {
            assert!(shown.is_some(), "{mode}: no card");
            assert_eq!(out, format!("{}hello", mcp_tools::OUTPUT_HEAD), "{mode}");
            assert_eq!(mcp_calls(&log), [crate::mcp::call_body("fixture_echo", &args)], "{mode}");
        }
    }
}

#[test]
fn always_allow_is_one_send_and_an_unknown_result_requires_a_new_card() {
    let (_disk, dir, address, log) = approved();
    let s = db();
    let stop = AtomicBool::new(false);
    let turn = |id, value, mode, always, reply: Option<&str>| {
        let (url, _) = server(vec![Some(calls(id, FULL, serde_json::json!({"text": value}))), Some(answer("ok"))]);
        mcp_turn_answer(&url, &s, mode, &dir, &mut offered(), &stop, &Live::default(), always, |_| Some(reply.map(str::to_owned)))
    };
    let first = turn("c1", "first", "default", true, None);
    assert!(first.iter().any(|e| matches!(e, AgentEvent::McpAsk { warning: false, .. })));
    assert_eq!(mcp_calls(&log).len(), 1);
    let next = turn("c2", "different", "auto", false, None);
    assert!(!next.iter().any(|e| matches!(e, AgentEvent::McpAsk { .. })));
    assert!(next.iter().any(|e| matches!(e, AgentEvent::McpNotice(note) if note.contains("fixture · fixture_echo") && note.contains("different"))));
    assert_eq!(mcp_calls(&log).len(), 2);
    let plan = turn("plan", "none", "plan", false, None);
    assert!(!plan.iter().any(|e| matches!(e, AgentEvent::McpAsk { .. } | AgentEvent::McpNotice(_))));
    assert_eq!(mcp_calls(&log).len(), 2);

    s.call_started("s1", "lost", FULL).unwrap();
    s.mcp_unknown("s1", "lost", FULL, "unknown outcome", true).unwrap();
    let reviewed = turn("c3", "changed args", "auto", false, Some("not now"));
    assert!(reviewed.iter().any(|e| matches!(e, AgentEvent::McpAsk { warning: true, .. })));
    assert_eq!(mcp_calls(&log).len(), 2);
    let after = turn("c4", "after review", "auto", false, None);
    assert!(!after.iter().any(|e| matches!(e, AgentEvent::McpAsk { .. })));
    assert_eq!(mcp_calls(&log).len(), 3);
    assert!(mcp_config::revoke_always(&dir, "fixture", "fixture_echo").unwrap());
    assert!(turn("c5", "after revoke", "auto", false, Some("not now")).iter().any(|e| matches!(e, AgentEvent::McpAsk { .. })));
    assert_eq!(mcp_calls(&log).len(), 3);
    s.call_started("s1", "lost-again", FULL).unwrap();
    s.mcp_unknown("s1", "lost-again", FULL, "unknown outcome", true).unwrap();
    mcp_config::remove(&dir, "fixture").unwrap();
    mcp_config::save(&dir, "fixture", &address, None, &[echo()]).unwrap();
    assert!(turn("c6", "after re-add", "auto", false, Some("not now")).iter().any(|e| matches!(e, AgentEvent::McpAsk { warning: true, .. })));
    assert!(turn("c7", "after review", "auto", false, Some("not now")).iter().any(|e| matches!(e, AgentEvent::McpAsk { warning: false, .. })));
    assert_eq!(mcp_calls(&log).len(), 3);
}

#[test]
fn recovering_a_started_mcp_call_requires_a_new_card_even_with_the_collab_prefix() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (address, log) = serve(recorded("call_json"));
    let tool = echo();
    let name = "collab__docs";
    let full = mcp_tools::full_name(mcp_tools::OPENAI, name, &tool.name);
    mcp_config::save(&dir, name, &address, None, std::slice::from_ref(&tool)).unwrap();
    let pinned = mcp_tools::pin(&dir, "ann", mcp_tools::OPENAI, &full, &tool.description, &tool.input_schema, &serde_json::json!({})).unwrap();
    pinned.save_approval(&dir).unwrap();

    let store = db();
    let mut items = vec![item(&serde_json::json!({"type":"function_call","call_id":"lost","name":full,"arguments":"{}"}))];
    store.items_add("s1", &items).unwrap();
    store.call_started("s1", "lost", &full).unwrap();
    crate::harness::openai::member::answer_open(&store, "s1", &mut items).unwrap();
    assert!(items[1].get().contains("its result is unknown"));
    let (url, _) = server(vec![Some(calls("c2", &full, serde_json::json!({}))), Some(answer("ok"))]);
    let mut offered = specs(&[mcp_spec(&full, &tool)], true, false);
    let events = mcp_turn(&url, &store, "auto", &dir, &mut offered, &AtomicBool::new(false), |_| Some(Some("not now".into())));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::McpAsk { warning: true, .. })));
    assert!(log.lock().unwrap().is_empty());
}

#[test]
fn entering_plan_mode_during_mcp_discovery_stops_a_saved_call() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (listing, seen) = channel();
    let (release, held) = channel();
    let held = std::sync::Mutex::new(held);
    let (address, log) = serve(move |req| {
        if req.json()["method"] == "tools/list" {
            listing.send(()).unwrap();
            held.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap();
        }
        recorded("call_json")(req)
    });
    let tool = echo();
    mcp_config::save(&dir, "fixture", &address, None, std::slice::from_ref(&tool)).unwrap();
    let pinned = mcp_tools::pin(&dir, "ann", mcp_tools::OPENAI, FULL, &tool.description, &tool.input_schema, &serde_json::json!({})).unwrap();
    pinned.save_approval(&dir).unwrap();
    let live = Live::default();
    let (url, got) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
    std::thread::scope(|s| {
        let live = &live;
        s.spawn(move || {
            seen.recv_timeout(Duration::from_secs(3)).unwrap();
            *live.mode.lock().unwrap() = Some("plan".into());
            release.send(()).unwrap();
        });
        let store = db();
        let events = mcp_turn_answer(&url, &store, "auto", &dir, &mut offered(), &AtomicBool::new(false), live, false, |_| panic!("unexpected card"));
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::McpNotice(_))));
        assert!(store.call_of("s1", "c1").unwrap().is_none());
    });
    assert!(output(&got.lock().unwrap()[1], "c1").contains("you are planning"));
    assert_eq!(mcp_calls(&log).len(), 0);
}

/// An earlier call's result becomes unknown while a call under the saved
/// approval lists the server's tools: it is not sent, and its card shows
/// the warning.
#[test]
fn a_saved_call_is_not_sent_after_an_earlier_call_became_unknown() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (listing, seen) = channel();
    let (release, held) = channel();
    let held = std::sync::Mutex::new(held);
    let (address, log) = serve(move |req| {
        if req.json()["method"] == "tools/list" && listing.send(()).is_ok() {
            held.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap();
        }
        recorded("call_json")(req)
    });
    let tool = echo();
    mcp_config::save(&dir, "fixture", &address, None, std::slice::from_ref(&tool)).unwrap();
    let pinned = mcp_tools::pin(&dir, "ann", mcp_tools::OPENAI, FULL, &tool.description, &tool.input_schema, &serde_json::json!({})).unwrap();
    pinned.save_approval(&dir).unwrap();
    let store = db();
    let (url, got) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
    std::thread::scope(|s| {
        let store = &store;
        s.spawn(move || {
            seen.recv_timeout(Duration::from_secs(3)).unwrap();
            drop(seen);
            store.call_started("s1", "lost", FULL).unwrap();
            store.mcp_unknown("s1", "lost", FULL, "unknown outcome", true).unwrap();
            release.send(()).unwrap();
        });
        let events = mcp_turn(&url, store, "auto", &dir, &mut offered(), &AtomicBool::new(false), |_| Some(Some("not now".into())));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::McpAsk { warning: true, .. })));
    });
    assert!(output(&got.lock().unwrap()[1], "c1").contains("not now"));
    assert_eq!(mcp_calls(&log).len(), 0);
}

#[test]
fn a_failed_approval_save_allows_one_call_and_reports_it() {
    let (_disk, dir, _, log) = approved();
    let s = db();
    let lock = std::fs::File::options().read(true).write(true).open(dir.join(".lock")).unwrap();
    lock.try_lock().unwrap();
    let (url, _) = server(vec![Some(calls("c1", FULL, serde_json::json!({"text":"once"}))), Some(answer("ok"))]);
    let events = mcp_turn_answer(&url, &s, "auto", &dir, &mut offered(), &AtomicBool::new(false), &Live::default(), true, |_| Some(None));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::McpNotice(note) if note == mcp_tools::APPROVAL_SAVE_FAILED)));
    assert_eq!(mcp_calls(&log).len(), 1);
    drop(lock);
    let (url, _) = server(vec![Some(calls("c2", FULL, serde_json::json!({"text":"ask again"}))), Some(answer("ok"))]);
    let events = mcp_turn(&url, &s, "auto", &dir, &mut offered(), &AtomicBool::new(false), |_| Some(Some("not now".into())));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::McpAsk { .. })));
    assert_eq!(mcp_calls(&log).len(), 1);
}

/// The person refuses the card, or /stop takes it back: no request.
#[test]
fn a_refused_or_stopped_card_sends_nothing() {
    let (_disk, dir, _, log) = approved();
    let (url, got) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
    mcp_turn(&url, &db(), "auto", &dir, &mut offered(), &AtomicBool::new(false), |_| Some(Some("not now".into())));
    assert_eq!(output(&got.lock().unwrap()[1], "c1"), format!("{FULL} refused: not now"));

    let (url, _) = server(vec![Some(calls("c1", FULL, serde_json::json!({})))]);
    let stop = AtomicBool::new(false);
    let events = mcp_turn(&url, &db(), "auto", &dir, &mut offered(), &stop, |_| {
        stop.store(true, Ordering::SeqCst);
        None
    });
    assert!(events.iter().any(|e| matches!(e, AgentEvent::AskWithdrawn { request_id } if request_id == "c1")));
    assert!(log.lock().unwrap().is_empty(), "a request went after the card was refused or stopped");
}

/// /stop takes back a card whose call id starts as a plan's Ask does: the
/// call no longer waits on it, so a late answer goes nowhere.
#[test]
fn native_start_safety_a_stopped_card_like_a_plan_s_is_withdrawn() {
    let (_disk, dir, _, log) = approved();
    let id = format!("{}c1", crate::harness::native::plan::PLAN_ASK);
    let (url, _) = server(vec![Some(calls(&id, FULL, serde_json::json!({})))]);
    let (stop, live) = (AtomicBool::new(false), Live::default());
    let events = mcp_turn_answer(&url, &db(), "auto", &dir, &mut offered(), &stop, &live, false, |_| {
        assert!(live.waits_on(&id));
        stop.store(true, Ordering::SeqCst);
        None
    });
    assert!(events.iter().any(|e| matches!(e, AgentEvent::AskWithdrawn { request_id } if *request_id == id)));
    assert!(!live.waits_on(&id));
    assert!(log.lock().unwrap().is_empty());
}

/// While the card for `/a` is open the person removes the server, or
/// adds it again at `/b` of the same host; then approves. Neither path
/// gets a request, and the model reads why. The session's next call of
/// the tool, and one after a restart, are refused too.
#[test]
fn a_server_removed_or_moved_while_its_card_is_open_gets_no_call() {
    for moved in [false, true] {
        let (_disk, dir, a, log) = approved();
        let b = format!("{}/b", a.trim_end_matches("/mcp"));
        let store = db();
        let (url, got) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
        mcp_turn(&url, &store, "auto", &dir, &mut offered(), &AtomicBool::new(false), |_| {
            mcp_config::remove(&dir, "fixture").unwrap();
            if moved {
                mcp_config::save(&dir, "fixture", &b, None, &[echo()]).unwrap();
            }
            Some(None)
        });
        let why = if moved { "replaced" } else { "removed" };
        assert_eq!(output(&got.lock().unwrap()[1], "c1"), format!("{FULL} not run: MCP server fixture was {why}."));
        assert!(log.lock().unwrap().is_empty(), "a request went to /a or /b");
        if !moved {
            // the session goes on, or starts again from its kept tools
            let (url, got) = server(vec![Some(calls("c2", FULL, serde_json::json!({}))), Some(answer("ok"))]);
            mcp_turn(&url, &store, "auto", &dir, &mut offered(), &AtomicBool::new(false), |_| panic!("a card for a removed server"));
            let out = output(&got.lock().unwrap()[1], "c2");
            assert_eq!(out, format!("{FULL} refused: no approved MCP server has this tool now: its server was removed or replaced."));
        }
    }
}

/// collab stopped while a call ran: after the restart the call is not
/// sent again, and the model reads that its result is unknown.
#[test]
fn an_mcp_call_left_started_is_not_sent_again() {
    let (_disk, dir, _, log) = approved();
    let store = db();
    store.call_started("s1", "c1", FULL).unwrap();
    let (url, got) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
    mcp_turn(&url, &store, "auto", &dir, &mut offered(), &AtomicBool::new(false), |_| panic!("a card for a started call"));
    let out = output(&got.lock().unwrap()[1], "c1");
    assert!(out.starts_with(&format!("{FULL} not run again")) && out.contains("its result is unknown"), "{out}");
    assert!(log.lock().unwrap().is_empty());
}

/// The names of the call's line, `c1`'s, and whether it came before a card.
fn line(events: &[AgentEvent]) -> (&str, bool) {
    let at = |f: &dyn Fn(&AgentEvent) -> bool| events.iter().position(f);
    let used = at(&|e| matches!(e, AgentEvent::ToolUse { id, .. } if id == "c1")).expect("a line for the call");
    let AgentEvent::ToolUse { name, .. } = &events[used] else { unreachable!() };
    (name, at(&|e| matches!(e, AgentEvent::McpAsk { .. })).is_none_or(|card| used < card))
}

/// The call's line names the server and the tool as the card does, from
/// its first draw: before the card, with no card (a started call's
/// result), and when /stop takes the card back. The model and the kept
/// call keep the full name. A call collab cannot pin keeps it too.
#[test]
fn an_mcp_calls_line_names_the_server_and_the_tool() {
    let (_disk, dir, _, _) = approved();
    let (url, got) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
    let events = mcp_turn(&url, &db(), "auto", &dir, &mut offered(), &AtomicBool::new(false), |_| Some(None));
    assert_eq!(line(&events), ("fixture · fixture_echo", true));
    assert!(output(&got.lock().unwrap()[1], "c1").starts_with(mcp_tools::OUTPUT_HEAD));

    let store = db();
    store.call_started("s1", "c1", FULL).unwrap();
    let (url, got) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
    let events = mcp_turn(&url, &store, "auto", &dir, &mut offered(), &AtomicBool::new(false), |_| panic!("a card for a started call"));
    assert_eq!(line(&events), ("fixture · fixture_echo", true));
    assert!(output(&got.lock().unwrap()[1], "c1").starts_with(&format!("{FULL} not run again")));

    let (url, _) = server(vec![Some(calls("c1", FULL, serde_json::json!({})))]);
    let stop = AtomicBool::new(false);
    let events = mcp_turn(&url, &db(), "auto", &dir, &mut offered(), &stop, |_| {
        stop.store(true, Ordering::SeqCst);
        None
    });
    assert_eq!(line(&events), ("fixture · fixture_echo", true));

    let (url, _) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
    let events = mcp_turn(&url, &db(), "auto", &dir, &mut specs(&[], true, false), &AtomicBool::new(false), |_| panic!("a card"));
    assert_eq!(line(&events), (FULL, true));
}

/// A tool the session was not offered is refused, whatever the settings.
#[test]
fn a_tool_the_session_was_not_offered_is_refused() {
    let (_disk, dir, _, log) = approved();
    let (url, got) = server(vec![Some(calls("c1", FULL, serde_json::json!({}))), Some(answer("ok"))]);
    mcp_turn(&url, &db(), "auto", &dir, &mut specs(&[], true, false), &AtomicBool::new(false), |_| panic!("a card"));
    assert_eq!(output(&got.lock().unwrap()[1], "c1"), format!("{FULL} refused: this session does not offer it."));
    assert!(log.lock().unwrap().is_empty());
}

/// The model's service refuses an MCP tool's spec: the turn ends naming
/// the tool, and the session's tools go on without MCP tools, kept so.
#[test]
fn a_400_for_an_mcp_tool_ends_the_turn_and_the_session_goes_on_without_them() {
    let (_disk, dir, _, _) = approved();
    let store = db();
    for why in [format!("Invalid schema for function '{FULL}'."), "Invalid 'tools[0].tools[4].parameters'.".to_owned()] {
        let body = serde_json::json!({"error": {"message": format!("{why} fixture private provider text")}}).to_string();
        let refused =
            format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let (url, _) = server(vec![Some(refused)]);
        let mut tools = specs(&[serde_json::json!({"type": "function", "name": "post"}), mcp_spec(FULL, &echo())], false, false);
        let events = mcp_turn(&url, &store, "auto", &dir, &mut tools, &AtomicBool::new(false), |_| None);
        let (failed, said) = end(&events);
        assert!(failed && said.starts_with(&format!("The model's service refused MCP tool {FULL}: HTTP 400")), "{said}");
        assert!(said.ends_with("This session goes on without MCP tools."), "{said}");
        assert!(!said.contains("fixture private provider text"), "{said}");
        assert!(mcp_specs(&tools).is_empty());
        let (_, kept) = store.prompt_of("s1").unwrap().unwrap();
        assert_eq!(kept.as_deref(), Some(tools.get()));
    }
}

#[test]
fn dropping_mcp_does_not_replace_the_builtin_tools_or_prevent_dropping_web() {
    let post = serde_json::json!({"type": "function", "name": "post"});
    let specs = specs(&[post.clone(), mcp_spec(FULL, &echo())], false, true);
    let without_mcp = super::super::tools::unmcp(&specs).unwrap();
    assert!(mcp_specs(&without_mcp).is_empty());
    assert!(has_web(&without_mcp));
    let (_, without_both) = super::super::tools::unweb(WEB, &without_mcp);
    let contents: Value = serde_json::from_str(without_both.get()).unwrap();
    assert_eq!(contents, serde_json::from_str::<Value>(super::super::specs(&[post], false, false).get()).unwrap());
}

/// A local server: a refused card and plan mode start no process; the
/// card shows the program and its arguments; an approved call starts the
/// process, and the next call goes to the same one.
#[cfg(unix)]
#[test]
fn an_openai_members_calls_to_a_local_server_keep_one_process() {
    use crate::mcp::fake::{ANSWER, local, peek};
    const LOCAL: &str = "mcp__local__peek";
    let f = local("", ANSWER);
    let store = db();
    let offered = || specs(&[mcp_spec(LOCAL, &peek())], true, false);
    let (url, got) = server(vec![Some(calls("c1", LOCAL, serde_json::json!({}))), Some(answer("ok"))]);
    mcp_turn(&url, &store, "auto", &f.dir, &mut offered(), &AtomicBool::new(false), |_| Some(Some("not now".into())));
    assert_eq!(output(&got.lock().unwrap()[1], "c1"), format!("{LOCAL} refused: not now"));
    let (url, _) = server(vec![Some(calls("c2", LOCAL, serde_json::json!({}))), Some(answer("ok"))]);
    mcp_turn(&url, &store, "plan", &f.dir, &mut offered(), &AtomicBool::new(false), |_| panic!("a card in plan mode"));
    assert!(f.pids().is_empty(), "a process started for a refused call");

    let live = Live::default();
    for (n, call) in [(1, "c3"), (2, "c4")] {
        let (url, got) = server(vec![Some(calls(call, LOCAL, serde_json::json!({}))), Some(answer("ok"))]);
        let mut target = String::new();
        mcp_turn_answer(&url, &store, "auto", &f.dir, &mut offered(), &AtomicBool::new(false), &live, false, |e| {
            let AgentEvent::McpAsk { target: line, .. } = e else { unreachable!() };
            target.clone_from(line);
            Some(None)
        });
        assert!(target.contains(r#", command "/bin/sh" "-c" "echo $$"#), "{target}");
        assert_eq!(output(&got.lock().unwrap()[1], call), format!("{}call {n} of {}", mcp_tools::OUTPUT_HEAD, f.pids()[0]));
    }
    assert_eq!(f.pids().len(), 1);
}

/// An OpenAI member's calls to the real `stoolap-mcp` on `memory://`
/// (`fake::stoolap`) go to one process: the row one turn writes, a later
/// turn reads.
#[cfg(unix)]
#[test]
fn an_openai_member_reads_what_its_earlier_call_wrote_to_a_real_local_server() {
    use crate::mcp::fake::{STOOLAP_CALLS, stoolap};
    let Some((_disk, dir, tools)) = stoolap() else { return };
    let full = |tool: &str| mcp_tools::full_name(mcp_tools::OPENAI, "stoolap", tool);
    let offered = || specs(&tools.iter().map(|t| mcp_spec(&full(&t.name), t)).collect::<Vec<_>>(), true, false);
    let store = db();
    let mut out = String::new();
    let live = Live::default();
    for (n, (tool, sql)) in STOOLAP_CALLS.into_iter().enumerate() {
        let id = format!("c{n}");
        let (url, got) = server(vec![Some(calls(&id, &full(tool), serde_json::json!({"sql": sql}))), Some(answer("ok"))]);
        mcp_turn_answer(&url, &store, "auto", &dir, &mut offered(), &AtomicBool::new(false), &live, false, |_| Some(None));
        out = output(&got.lock().unwrap()[1], &id);
        assert!(out.starts_with(mcp_tools::OUTPUT_HEAD), "{out}");
    }
    assert!(out.contains("kept"), "{out}");
    assert_eq!(live.forward.pool.running("ann"), 1);
}
