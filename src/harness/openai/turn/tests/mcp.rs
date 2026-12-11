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
        mcp: Some(mcp),
        answers: &rx,
        stop,
        live: &Live::default(),
        context: 0,
        estimate: 0,
        auto: true,
        turn: 1,
        seq: 0,
        unrecorded: (0, String::new()),
    };
    let mut events = Vec::new();
    m.turn("hi", &Settings { model: "gpt-test", effort: Some("low"), mode, window: None }, &mut Vec::new(), &mut |e| {
        if let AgentEvent::McpAsk { request_id, .. } = &e
            && let Some(refused) = answer(&e)
        {
            tx.send(Answered { id: request_id.clone(), refused }).unwrap();
        }
        events.push(e);
    });
    events
}

/// In default, acceptEdits and auto each call asks on a card, with no
/// lasting choice; approved, the server gets the body the card showed,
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
            let AgentEvent::McpAsk { tool, input, server, address, name, .. } = e else { unreachable!() };
            assert_eq!((tool.as_str(), input), (FULL, &args), "{mode}");
            assert_eq!((server.as_str(), address.as_str(), name.as_str()), ("fixture", mcp_url.as_str(), "fixture_echo"), "{mode}");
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
    for why in [format!("Invalid schema for function '{FULL}'."), "Invalid 'tools[0].tools[3].parameters'.".to_owned()] {
        let body = serde_json::json!({"error": {"message": why}}).to_string();
        let refused =
            format!("HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let (url, _) = server(vec![Some(refused)]);
        let mut tools = specs(&[serde_json::json!({"type": "function", "name": "post"}), mcp_spec(FULL, &echo())], false, false);
        let events = mcp_turn(&url, &store, "auto", &dir, &mut tools, &AtomicBool::new(false), |_| None);
        let (failed, said) = end(&events);
        assert!(failed && said.starts_with(&format!("The model's service refused MCP tool {FULL}: HTTP 400")), "{said}");
        assert!(said.ends_with("This session goes on without MCP tools."), "{said}");
        assert!(mcp_specs(&tools).is_empty());
        let (_, kept) = store.prompt_of("s1").unwrap().unwrap();
        assert_eq!(kept.as_deref(), Some(tools.get()));
    }
}
