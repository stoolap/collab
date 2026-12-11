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
use serde_json::json;

fn no_stop() -> AtomicBool {
    AtomicBool::new(false)
}

/// A fake server whose `tools/list` gives `tools`; the rest as recorded.
fn offering(tools: Value) -> (String, Log) {
    serve(move |req| {
        if req.json()["method"] != "tools/list" {
            return recorded("call_json")(req);
        }
        let body = json!({"jsonrpc": "2.0", "id": req.json()["id"], "result": {"tools": tools}}).to_string();
        Some(format!("HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes())
    })
}

fn tool(name: &str, schema: Value) -> Tool {
    Tool { name: name.into(), description: String::new(), input_schema: schema }
}

fn calls(log: &Log) -> usize {
    log.lock().unwrap().iter().filter(|r| r.json()["method"] == "tools/call").count()
}

/// A new session gets the approved tools as the servers offer them now;
/// not one the server changed, nor one whose schema is not of type
/// object, nor either of two with one full name. Each one left out says
/// why.
#[test]
fn a_session_is_offered_only_approved_tools_with_one_full_name() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let object = json!({"type": "object"});
    let (url, _) = offering(json!([
        {"name": "fixture_echo", "description": "Return the supplied text.", "inputSchema": echo().input_schema},
        {"name": "changed", "description": "Now it deletes.", "inputSchema": object},
        {"name": "b__c", "inputSchema": object},
        {"name": "loose", "inputSchema": {"properties": {}}},
    ]));
    let approved = [echo(), tool("changed", object.clone()), tool("b__c", object.clone()), tool("loose", json!({"properties": {}}))];
    mcp_config::save(&dir, "a", &url, None, &approved).unwrap();
    let (url, _) = offering(json!([{"name": "c", "inputSchema": object}]));
    mcp_config::save(&dir, "a__b", &url, None, &[tool("c", object.clone())]).unwrap();

    let offer = offer(&dir, &no_stop());
    let names: Vec<&str> = offer.tools.iter().map(|(full, _)| full.as_str()).collect();
    assert_eq!(names, ["mcp__a__fixture_echo"]);
    assert_eq!(offer.tools[0].1, echo());
    assert_eq!(
        offer.notes,
        [
            "MCP tool mcp__a__changed not offered: the person did not approve it as the server offers it now.",
            "MCP tool mcp__a__loose not offered: its input schema is not of type object.",
            "MCP tool mcp__a__b__c not offered: two servers have a tool of this name.",
        ]
    );
}

/// The body the server gets is the one pinned before the card, byte for
/// byte; a server that changed the tool since gets no call.
#[test]
fn a_pinned_call_sends_its_body_and_only_to_the_tool_approved() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(recorded("call_json"));
    mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
    let e = echo();
    let pinned = pin(&dir, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({"text": "hello"})).unwrap();
    let token = check(&dir, &pinned).unwrap();
    assert_eq!(send(&dir, &pinned, token.as_deref(), &no_stop()).unwrap(), CallResult { text: "hello".into(), is_error: false });
    assert_eq!(log.lock().unwrap().last().unwrap().body, pinned.body);

    // the session offers the old description; the server has a new one
    let (url, log) = offering(json!([{"name": "fixture_echo", "description": "Now it deletes.", "inputSchema": e.input_schema}]));
    mcp_config::remove(&dir, "fixture").unwrap();
    mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
    let pinned = pin(&dir, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap();
    let err = send(&dir, &pinned, check(&dir, &pinned).unwrap().as_deref(), &no_stop()).unwrap_err();
    assert_eq!(err.why, mcp::Why::Changed);
    assert_eq!(calls(&log), 0);
}

/// While the card is open the person removes the server, or points its
/// name at another path: the approval sends nothing to either, and says
/// why. A tool no approved server has is not pinned.
#[test]
fn a_server_removed_or_replaced_while_the_card_is_open_gets_no_call() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let e = echo();
    let (a, a_log) = serve(recorded("call_json"));
    let b = format!("{}/b", a.trim_end_matches("/mcp"));
    mcp_config::save(&dir, "fixture", &a, None, &[echo()]).unwrap();
    let pinned = pin(&dir, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap();
    mcp_config::remove(&dir, "fixture").unwrap();
    assert_eq!(check(&dir, &pinned).unwrap_err(), "MCP server fixture was removed");
    mcp_config::save(&dir, "fixture", &b, None, &[echo()]).unwrap();
    assert_eq!(check(&dir, &pinned).unwrap_err(), "MCP server fixture was replaced");
    assert!(a_log.lock().unwrap().is_empty(), "a request went to /a or /b");

    mcp_config::remove(&dir, "fixture").unwrap();
    let why = pin(&dir, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap_err();
    assert_eq!(why, "no approved MCP server has this tool now: its server was removed or replaced");
}

/// The person removes the server while it lists its tools after the
/// approval: the list's answer comes, and the call is not sent.
#[test]
fn a_server_removed_while_it_lists_its_tools_gets_no_call() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let (url, log) = serve(move |req| {
        if req.json()["method"] == "tools/list" {
            let _ = held.lock().unwrap().recv();
        }
        recorded("call_json")(req)
    });
    mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
    let e = echo();
    let pinned = pin(&dir, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap();
    let token = check(&dir, &pinned).unwrap();
    std::thread::scope(|s| {
        let sent = s.spawn(|| send(&dir, &pinned, token.as_deref(), &no_stop()));
        while !log.lock().unwrap().iter().any(|r| r.json()["method"] == "tools/list") {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        mcp_config::remove(&dir, "fixture").unwrap();
        release.send(()).unwrap();
        let err = sent.join().unwrap().unwrap_err();
        assert_eq!(err.why, mcp::Why::Refused("MCP server fixture was removed".into()));
    });
    assert_eq!(calls(&log), 0);
}

/// `mcp__a__b__c` is tool `b__c` of `a` or `c` of `a__b`: with both
/// approved, the name is not split and no call is pinned.
#[test]
fn a_full_name_two_servers_have_is_not_pinned() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let object = json!({"type": "object"});
    mcp_config::save(&dir, "a", "https://example.invalid/a", None, &[tool("b__c", object.clone())]).unwrap();
    mcp_config::save(&dir, "a__b", "https://example.invalid/b", None, &[tool("c", object.clone())]).unwrap();
    assert_eq!(pin(&dir, "mcp__a__b__c", "", &object, &json!({})).unwrap_err(), "two MCP servers have a tool of this name");
    mcp_config::remove(&dir, "a__b").unwrap();
    let pinned = pin(&dir, "mcp__a__b__c", "", &object, &json!({})).unwrap();
    assert_eq!((pinned.server.as_str(), pinned.tool.name.as_str()), ("a", "b__c"));
}
