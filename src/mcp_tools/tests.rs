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
use crate::mcp::{CHANGE_NOTICE, COLLAB};
use serde_json::json;

fn no_stop() -> AtomicBool {
    AtomicBool::new(false)
}

fn offer(dir: &Path, ns: &str, stop: &AtomicBool) -> Offer {
    super::offer(&Default::default(), dir, 0, ns, stop)
}

/// `pinned` checked and sent, as `run` sends it, in a new conversation.
fn sent(dir: &Path, pinned: &Pinned) -> Result<mcp::CallResult, mcp::Error> {
    let pool = Default::default();
    let reach = check(&pool, dir, pinned).unwrap();
    let last = || check(&pool, dir, pinned).map(drop);
    send(&pool, dir, pinned, &reach, &last, &no_stop(), mcp::TOTAL, &|| false).result
}

#[cfg(unix)]
#[test]
fn copied_settings_do_not_share_a_pending_revocation_but_path_aliases_do() {
    let home = tempfile::tempdir().unwrap();
    let src = home.path().join("source");
    let dir = src.join("mcp");
    let alias = home.path().join("alias");
    let copy = home.path().join("copy");
    let tool = echo();
    let pin_in = |at: &Path| pin(at, "ann", OPENAI, "mcp__fixture__fixture_echo", &tool.description, &tool.input_schema, &json!({})).unwrap();
    mcp_config::save(&dir, "fixture", "https://example.invalid/mcp", None, std::slice::from_ref(&tool)).unwrap();
    pin_in(&dir).save_approval(&dir).unwrap();
    mcp_config::private_dir(&copy).unwrap();
    std::fs::copy(dir.join("fixture.json"), copy.join("fixture.json")).unwrap();
    std::os::unix::fs::symlink(&src, &alias).unwrap();
    let aliased = alias.join("mcp");
    let (one, two, copied) = (pin_in(&dir), pin_in(&aliased), pin_in(&copy));
    assert!(one.always_allowed() && two.always_allowed() && copied.always_allowed());

    let lock = std::fs::File::options().read(true).write(true).open(dir.join(".lock")).unwrap();
    lock.try_lock().unwrap();
    assert!(one.revocation().withdraw(&dir, true).is_some());
    assert!(!one.always_allowed() && !two.always_allowed() && copied.always_allowed());
    assert!(two.save_approval(&aliased).is_err());
    copied.save_approval(&copy).unwrap();

    drop(lock);
    assert!(two.revocation().withdraw(&aliased, false).is_some());
    assert!(!pin_in(&dir).always_allowed() && !one.always_allowed() && !two.always_allowed());
    assert!(pin_in(&copy).always_allowed());
    // The settings directory itself still must not be a link.
    std::os::unix::fs::symlink(&dir, home.path().join("direct-link")).unwrap();
    assert!(
        pin(home.path().join("direct-link").as_path(), "ann", OPENAI, "mcp__fixture__fixture_echo", &tool.description, &tool.input_schema, &json!({})).is_err()
    );

    // The original spelling does not prove that the parent still points at the same store.
    let replacement = home.path().join("replacement");
    std::fs::create_dir(&replacement).unwrap();
    std::fs::rename(copy, replacement.join("mcp")).unwrap();
    std::fs::rename(&src, home.path().join("previous")).unwrap();
    std::os::unix::fs::symlink(replacement, src).unwrap();
    assert_eq!(check(&Default::default(), &dir, &one).err().as_deref(), Some("the MCP settings directory changed"));
}

#[cfg(unix)]
#[test]
fn withdrawal_still_blocks_the_pinned_store_after_an_alias_moves() {
    use std::{fs, os::unix::fs::symlink};
    let home = tempfile::tempdir().unwrap();
    let (one, two, alias) = (home.path().join("one"), home.path().join("two"), home.path().join("alias"));
    let (dir, copy) = (one.join("mcp"), two.join("mcp"));
    let tool = echo();
    let pin_in = |at: &Path| pin(at, "ann", OPENAI, "mcp__fixture__fixture_echo", &tool.description, &tool.input_schema, &json!({})).unwrap();
    mcp_config::save(&dir, "fixture", "https://example.invalid/mcp", None, std::slice::from_ref(&tool)).unwrap();
    pin_in(&dir).save_approval(&dir).unwrap();
    mcp_config::private_dir(&copy).unwrap();
    fs::copy(dir.join("fixture.json"), copy.join("fixture.json")).unwrap();
    symlink(one, &alias).unwrap();
    let aliased = alias.join("mcp");
    let pinned = pin_in(&aliased);
    fs::remove_file(&alias).unwrap();
    symlink(two, &alias).unwrap();

    assert!(pinned.revocation().withdraw(&aliased, true).unwrap().starts_with("Could not remove"));
    assert!(!pin_in(&dir).always_allowed());
    assert!(pin_in(&copy).always_allowed());
    assert!(pinned.revocation().withdraw(&dir, false).unwrap().starts_with("Removed"));
    assert!(mcp_config::read(&dir, "fixture").unwrap().unwrap().always_allowed_fingerprint(&tool.name).is_none());
    assert!(pin_in(&copy).always_allowed());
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

/// What pinning a call costs, per call: one HTTP server, then one local.
/// `cargo nextest run --run-ignored only pin_cost --no-capture`.
#[test]
#[ignore]
fn pin_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let home = tempfile::tempdir().unwrap();
    let (http, local) = (home.path().join("http"), home.path().join("local"));
    mcp_config::save(&http, "docs", "https://[::1]:8443/v1", None, &[echo()]).unwrap();
    let program = std::env::current_exe().unwrap().into_os_string().into_string().unwrap();
    mcp_config::save_stdio(&local, "local", &program, &["a b".into()], &[], &[echo()]).unwrap();
    let e = echo();
    for (label, dir, full) in [("http", &http, "mcp__docs__fixture_echo"), ("local", &local, "mcp__local__fixture_echo")] {
        let rounds = 2000;
        let (allocs, bytes, at) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
        for _ in 0..rounds {
            pin(dir, "ann", OPENAI, full, &e.description, &e.input_schema, &json!({"text": "hi"})).unwrap();
        }
        let took = at.elapsed() / rounds;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(rounds), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(rounds));
        println!("pin {label}: {took:?}, {allocs} allocations, {bytes} bytes per call");
    }
}

/// The HTTP call path, including the journal. Run on one pinned core.
#[test]
#[ignore]
fn mcp_http_call_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n = std::env::var("N").ok().and_then(|n| n.parse::<std::num::NonZeroU32>().ok()).unwrap_or(1000.try_into().unwrap());
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mcp");
    let (url, _) = serve(recorded("call_json"));
    let tool = echo();
    mcp_config::save(&dir, "fixture", &url, None, std::slice::from_ref(&tool)).unwrap();
    let db = stoolap::Database::open("memory://").unwrap();
    crate::store::init_schema(&db).unwrap();
    let s = crate::store::Session::new(db).unwrap();
    let full = "mcp__fixture__fixture_echo";
    let args = json!({"text": "hello"});
    let saved = std::env::var_os("ALWAYS").is_some();
    let pin = || pin(&dir, "ann", OPENAI, full, &tool.description, &tool.input_schema, &args).unwrap();
    if saved {
        pin().save_approval(&dir).unwrap();
    }
    let pool = Default::default();
    let call = |i: u32| {
        let id = i.to_string();
        let pinned = pin();
        let record = Record { pool: &pool, store: &s, session: "s", id: &id, full, scope: full };
        let (permitted, _) = record.approval(&pinned).unwrap();
        assert_eq!(permitted, saved);
        let ran = record.run(&dir, &pinned, &no_stop(), Instant::now() + mcp::TOTAL, permitted, || Ok(()), || {});
        assert!(ran.kept && !ran.is_error, "{}", ran.text);
        record.finish(&ran, true).unwrap();
    };
    call(0);
    let (a, b, start) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
    for i in 1..=n.get() {
        call(i);
    }
    println!(
        "HTTP MCP: {} allocations, {} B, {:?} per call",
        (crate::ALLOCS.load(Relaxed) - a) / u64::from(n.get()),
        (crate::ALLOC_BYTES.load(Relaxed) - b) / u64::from(n.get()),
        start.elapsed() / n.get()
    );
}

/// The steps every provider's MCP call shares: a call `ready` refuses is
/// neither kept nor sent; one sent is kept started, then done; one whose
/// effect is unknown warns the next call in its scope, which then asks
/// the person even with a saved approval, until a card is answered.
#[test]
fn a_record_keeps_a_call_and_warns_of_an_unknown_one() {
    use crate::store::Call;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mcp");
    let (url, log) = serve(recorded("call_json"));
    let tool = echo();
    mcp_config::save(&dir, "fixture", &url, None, std::slice::from_ref(&tool)).unwrap();
    let db = stoolap::Database::open("memory://").unwrap();
    crate::store::init_schema(&db).unwrap();
    let s = crate::store::Session::new(db).unwrap();
    let full = "mcp__fixture__fixture_echo";
    let args = json!({"text": "hello"});
    let pinned = pin(&dir, "ann", OPENAI, full, &tool.description, &tool.input_schema, &args).unwrap();
    pinned.save_approval(&dir).unwrap();
    let pinned = pin(&dir, "ann", OPENAI, full, &tool.description, &tool.input_schema, &args).unwrap();
    let pool = Default::default();
    let record = |id| Record { pool: &pool, store: &s, session: "s", id, full, scope: full };
    assert_eq!(record("1").approval(&pinned), Ok((true, None)));

    let ran = record("1").run(&dir, &pinned, &no_stop(), Instant::now() + mcp::TOTAL, true, || Err("plan mode".into()), || panic!("not kept"));
    assert!(!ran.kept && ran.is_error, "{}", ran.text);
    record("1").finish(&ran, true).unwrap();
    assert!(s.call_of("s", "1").unwrap().is_none(), "refused: not kept");
    let sent = || log.lock().unwrap().iter().filter(|m| m.json()["method"] == "tools/call").count();
    assert_eq!(sent(), 0, "refused: not sent");

    let mut started = false;
    let ran = record("2").run(&dir, &pinned, &no_stop(), Instant::now() + mcp::TOTAL, true, || Ok(()), || started = true);
    assert!(started && ran.kept && !ran.is_error && !ran.uncertain, "{}", ran.text);
    assert!(matches!(s.call_of("s", "2").unwrap(), Some(Call::Started(_))), "kept before its result");
    record("2").finish(&ran, true).unwrap();
    assert!(matches!(s.call_of("s", "2").unwrap(), Some(Call::Done { is_error: false, .. })));
    assert_eq!(sent(), 1);

    s.call_started("s", "3", full).unwrap();
    let unknown = record::Ran { text: "unknown".into(), is_error: true, uncertain: true, notice: None, kept: true, warned: false };
    record("3").finish(&unknown, false).unwrap();
    let (saved, warning) = record("4").approval(&pinned).unwrap();
    assert_eq!((saved, warning.as_deref()), (false, Some("3")), "a warning asks the person");
    record("4").reviewed(warning).unwrap();
    assert_eq!(record("5").approval(&pinned), Ok((true, None)));
}

#[test]
fn a_changed_definition_revokes_only_its_pinned_approval() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("mcp");
    let (url, log) = offering(json!([]));
    let old = echo();
    let other = tool("other", json!({"type": "object"}));
    let tools = [old.clone(), other.clone()];
    let pin_for = |tool: &Tool| pin(&dir, "ann", OPENAI, &full_name(OPENAI, "fixture", &tool.name), &tool.description, &tool.input_schema, &json!({})).unwrap();
    mcp_config::save(&dir, "fixture", &url, Some("test-token"), &tools).unwrap();
    let pinned = pin_for(&old);
    assert!(!pinned.always_allowed());
    pinned.save_approval(&dir).unwrap();
    pin_for(&other).save_approval(&dir).unwrap();
    let pinned = pin_for(&old);
    assert!(pinned.always_allowed());
    let (result, failed, unknown, _) = run_until(
        &Default::default(),
        &dir,
        "mcp__fixture__fixture_echo",
        &pinned,
        &no_stop(),
        Instant::now() + mcp::TOTAL,
        true,
        || panic!("the changed call must not be sent"),
        &|| false,
    );
    assert!(failed && !unknown && result.contains("changed the tool"));
    assert!(!pin_for(&old).always_allowed());
    assert!(pin_for(&other).always_allowed());
    assert_eq!(calls(&log), 0);
    mcp_config::remove(&dir, "fixture").unwrap();
    mcp_config::save(&dir, "fixture", &url, Some("new-token"), &tools).unwrap();
    assert!(!pin_for(&other).always_allowed());
    assert!(pinned.save_approval(&dir).is_err());
}

#[test]
fn offering_a_changed_definition_revokes_the_approval_even_if_the_old_definition_returns() {
    changed_offer(false, false);
}

#[test]
fn a_locked_settings_file_does_not_revive_approval_after_the_old_definition_returns() {
    changed_offer(true, false);
}

#[test]
fn a_changed_call_reports_the_locked_revoke_and_an_approved_call_retries_it() {
    changed_offer(true, true);
}

fn changed_offer(locked: bool, by_call: bool) {
    use std::sync::Arc;
    use std::sync::atomic::Ordering::SeqCst;

    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let changed = Arc::new(AtomicBool::new(false));
    let is_changed = Arc::clone(&changed);
    let old = echo();
    let changed_list = json!([{"name": old.name, "description": "Changed", "inputSchema": old.input_schema}]);
    let (url, log) = serve(move |req| {
        let request = req.json();
        if request["method"] != "tools/list" || !is_changed.load(SeqCst) {
            return recorded("call_json")(req);
        }
        let body = json!({"jsonrpc": "2.0", "id": request["id"], "result": {"tools": changed_list}}).to_string();
        Some(format!("HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes())
    });
    let full = full_name(OPENAI, "fixture", &old.name);
    let other = tool("other", json!({"type": "object"}));
    let pin_other = || pin(&dir, "ann", OPENAI, "mcp__fixture__other", &other.description, &other.input_schema, &json!({})).unwrap();
    let pin_old_as = |member| pin(&dir, member, OPENAI, &full, &old.description, &old.input_schema, &json!({})).unwrap();
    let pin_old = || pin_old_as("ann");
    let tools = [old.clone(), other.clone()];
    mcp_config::save(&dir, "fixture", &url, None, &tools).unwrap();
    pin_old().save_approval(&dir).unwrap();
    pin_other().save_approval(&dir).unwrap();
    let pinned = pin_old();
    assert!(pinned.always_allowed());

    let lock = locked.then(|| {
        let file = std::fs::File::options().read(true).write(true).open(dir.join(".lock")).unwrap();
        file.try_lock().unwrap();
        file
    });
    changed.store(true, SeqCst);
    let warnings = if by_call {
        let (text, err, uncertain, notice) =
            run_until(&Default::default(), &dir, &full, &pinned, &no_stop(), Instant::now() + mcp::TOTAL, true, || panic!("changed call sent"), &|| false);
        assert!(err && !uncertain && text.contains("changed the tool"));
        notice.into_iter().collect()
    } else {
        let seen = offer(&dir, OPENAI, &no_stop());
        assert!(seen.tools.is_empty());
        seen.notices
    };
    assert_eq!(warnings.iter().filter(|line| line.contains("collab mcp-server revoke fixture fixture_echo")).count(), usize::from(locked));
    assert!(offer(&dir, OPENAI, &no_stop()).notices.is_empty());
    changed.store(false, SeqCst);
    assert_eq!(offer(&dir, OPENAI, &no_stop()).tools[0].0, full);
    assert!(!pinned.always_allowed());
    assert!(!pin_old().always_allowed());
    assert!(!pin_old_as("bob").always_allowed());
    assert!(pin_other().always_allowed());
    if locked {
        assert!(mcp_config::read(&dir, "fixture").unwrap().unwrap().always_allows(&old.name, &mcp_config::fingerprint(&old)));
        let (text, err, uncertain, notice) =
            run_until(&Default::default(), &dir, &full, &pinned, &no_stop(), Instant::now() + mcp::TOTAL, true, || panic!("blocked call sent"), &|| false);
        assert!(err && !uncertain && notice.is_none() && text.contains("approval was revoked"));
        assert!(mcp_config::revoke_always(&dir, "fixture", &old.name).unwrap_err().to_string().contains("Another change"));
    }
    assert_eq!(calls(&log), 0);
    drop(lock);
    if by_call {
        let once = pin_old();
        let (text, err, uncertain, notice) =
            run_until(&Default::default(), &dir, &full, &once, &no_stop(), Instant::now() + mcp::TOTAL, false, || Ok(()), &|| false);
        assert!(!err && !uncertain, "{text}");
        assert_eq!(notice.as_deref(), Some("Removed the Always Allow approval for fixture · fixture_echo."));
        assert_eq!(calls(&log), 1);
        assert!(!pin_old().always_allowed());
        pin_old().save_approval(&dir).unwrap();
        assert!(pin_old().always_allowed());
    } else if locked {
        assert!(mcp_config::revoke_always(&dir, "fixture", &old.name).unwrap());
        mcp_config::remove(&dir, "fixture").unwrap();
        mcp_config::save(&dir, "fixture", &url, None, &tools).unwrap();
        pin_old().save_approval(&dir).unwrap();
        assert!(pin_old().always_allowed());
    }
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

    let offer = offer(&dir, OPENAI, &no_stop());
    let names: Vec<&str> = offer.tools.iter().map(|(full, _)| full.as_str()).collect();
    assert_eq!(names, ["mcp__a__fixture_echo"]);
    assert_eq!(offer.tools[0].1, echo());
    assert_eq!(
        offer.notes,
        [
            "MCP tool mcp__a__loose not offered: its input schema is not of type object.",
            "MCP tool mcp__a__b__c not offered: two servers have a tool of this name."
        ]
    );
    assert_eq!(offer.changes.len(), 1);
    assert!(offer.changes[0].body.ends_with("Tools: changed"));
}

#[test]
fn mcp_change_lists_all_names_after_the_commands_without_definition_text() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let names = (0..99).map(|n| format!("tool_{n:02}")).collect::<Vec<_>>();
    let tools = names.iter().rev().map(|name| json!({"name": name, "description": "DO NOT PRINT", "inputSchema": {"type": "object"}})).collect();
    let (url, _) = offering(Value::Array(tools));
    let token = "fake-discovery-token-2032";
    mcp_config::save(&dir, "fixture", &url, Some(token), &[echo()]).unwrap();
    let found = offer(&dir, OPENAI, &no_stop());
    assert!(found.tools.is_empty() && found.notes.is_empty());
    let [change] = &found.changes[..] else { panic!("expected one change per server") };
    let lines = change.body.lines().collect::<Vec<_>>();
    assert!(lines[0].contains("changed or added 99 tools"));
    assert_eq!(lines[2], "collab mcp-server remove fixture");
    assert_eq!(lines[4], "collab mcp-server add fixture URL");
    assert_eq!(lines.last().unwrap(), &format!("Tools: {}", names.join(", ")));
    for secret in [&url, token, "DO NOT PRINT"] {
        assert!(!change.body.contains(secret));
    }
    let escaped = ToolChange::new("fixture".into(), "id".into(), vec![("fake\n\u{202e}".into(), "fingerprint".into())]);
    assert!(escaped.body.ends_with(r"Tools: fake\n\u{202e}"));
}

#[test]
fn mcp_change_does_not_discover_local_servers() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let missing = disk.path().join("not-a-program");
    mcp_config::save_stdio(&dir, "local", missing.to_str().unwrap(), &[], &[], &[echo()]).unwrap();
    let found = offer(&dir, COLLAB, &no_stop());
    assert_eq!(found.tools.len(), 1);
    assert!(found.changes.is_empty() && found.notes.is_empty());
}

#[test]
fn mcp_change_notices_keep_two_servers_with_empty_registration_ids_separate() {
    use crate::store::{Session, init_schema};
    use stoolap::Database;

    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, _) = offering(json!([{"name": "added", "inputSchema": {"type": "object"}}]));
    for name in ["first", "second"] {
        mcp_config::save(&dir, name, &url, None, &[echo()]).unwrap();
        let path = dir.join(format!("{name}.json"));
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["id"] = json!("");
        std::fs::write(&path, record.to_string()).unwrap();
    }

    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let session = Session::new(db).unwrap();
    let found = offer(&dir, OPENAI, &no_stop());
    let [first, second] = &found.changes[..] else { panic!("expected one change per server") };
    assert_eq!(first.digest, second.digest);
    assert!(first.body.starts_with("MCP server first ") && second.body.starts_with("MCP server second "));
    assert!(!first.body.contains("legacy:") && !second.body.contains("legacy:"));
    assert!(session.post_mcp_change(1, first).unwrap());
    assert!(session.post_mcp_change(2, second).unwrap());
    assert!(!session.post_mcp_change(3, first).unwrap());
    assert!(!session.post_mcp_change(3, second).unwrap());
}

#[test]
fn mcp_change_is_once_per_group_and_definition_set_across_members_clear_and_reopen() {
    use crate::runtime::{forward, hub::Hub};
    use crate::store::{SYSTEM, Session, init_schema};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use stoolap::Database;

    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let dsn = format!("file://{}", disk.path().join("group").display());
    let version = Arc::new(AtomicUsize::new(1));
    let reply = Arc::clone(&version);
    let old = echo();
    let (url, _) = serve(move |req| {
        if req.json()["method"] != "tools/list" {
            return recorded("call_json")(req);
        }
        let v = reply.load(Ordering::SeqCst);
        let old = echo();
        let mut tools = vec![
            json!({"name": old.name, "description": if v == 0 { old.description } else { format!("New definition {}", v.min(2)) }, "inputSchema": old.input_schema}),
        ];
        if v != 0 {
            tools.push(json!({"name": "added", "inputSchema": {"type": "object"}}));
        }
        if v == 3 {
            tools.reverse();
        }
        let body = json!({"jsonrpc": "2.0", "id": req.json()["id"], "result": {"tools": tools}}).to_string();
        Some(format!("HTTP/1.1 200 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes())
    });
    mcp_config::save(&dir, "fixture", &url, None, std::slice::from_ref(&old)).unwrap();
    let open_group = || {
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        (hub, db)
    };
    let (hub, db) = open_group();
    let (tx, rx) = std::sync::mpsc::channel();
    hub.set_listener(tx);
    let forwarded = |hub: &Hub, db: &Database, name: &str| {
        let store = Session::new(db.clone()).unwrap();
        forward::list(&hub.personal_mcp, &store, Some(&dir), 0, name, &no_stop(), |notice| {
            let forward::DiscoveryNotice::Change(change) = notice else { panic!("unexpected withdrawal") };
            hub.mcp_change(change);
        })
    };
    std::thread::scope(|scope| {
        for name in ["ann", "bob", "cal", "dee"] {
            let (hub, db, forwarded) = (&hub, &db, &forwarded);
            scope.spawn(move || assert!(forwarded(hub, db, name).is_empty()));
        }
        scope.spawn(|| {
            let mut own = offer(&dir, OPENAI, &no_stop());
            assert!(own.tools.is_empty() && own.notes.is_empty());
            hub.mcp_change(own.changes.pop().unwrap());
        });
    });
    let [posted] = rx.try_iter().collect::<Vec<_>>().try_into().unwrap_or_else(|v: Vec<_>| panic!("expected one notice, got {}", v.len()));
    assert_eq!(posted.kind, CHANGE_NOTICE);
    assert_eq!(posted.author, SYSTEM);
    assert!(posted.mentions.is_empty() && posted.body.ends_with("Tools: added, fixture_echo"));
    hub.write(|store| store.forget_session("ann")).unwrap();
    assert!(forwarded(&hub, &db, "ann").is_empty());
    assert!(rx.try_recv().is_err());
    version.store(0, Ordering::SeqCst);
    assert_eq!(forwarded(&hub, &db, "old-definition").len(), 1);
    drop(hub);
    drop(db);

    let (hub, db) = open_group();
    let (tx, rx) = std::sync::mpsc::channel();
    hub.set_listener(tx);
    for (v, name) in [(1, "new-member"), (2, "different-definition"), (3, "reordered"), (1, "first-definition-again")] {
        version.store(v, Ordering::SeqCst);
        assert!(forwarded(&hub, &db, name).is_empty());
        assert_eq!(rx.try_iter().count(), usize::from(v == 2));
    }
    let mut messages = Vec::new();
    hub.read(|store| store.recent(10, &mut messages)).unwrap();
    assert_eq!(messages.len(), 2);
    mcp_config::remove(&dir, "fixture").unwrap();
    mcp_config::save(&dir, "fixture", &url, None, &[old]).unwrap();
    assert!(forwarded(&hub, &db, "new-registration").is_empty());
    assert_eq!(rx.try_iter().count(), 1);
}

/// Through collab's own server a name is 8 characters longer, so a tool
/// whose `mcp__collab__<server>__<tool>` passes 64 is not offered there,
/// and says why; an OpenAI member still gets it.
#[test]
fn a_name_too_long_through_collab_is_not_offered_there() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let object = json!({"type": "object"});
    // mcp__ + s + __ + 56 = 64; mcp__collab__ + s + __ + 48 = 64
    let (long, fits) = ("l".repeat(56), "f".repeat(48));
    let (url, _) = offering(json!([{"name": long, "inputSchema": object}, {"name": fits, "inputSchema": object}]));
    mcp_config::save(&dir, "s", &url, None, &[tool(&long, object.clone()), tool(&fits, object.clone())]).unwrap();

    let openai = offer(&dir, OPENAI, &no_stop());
    assert_eq!(openai.tools.len(), 2, "{:?}", openai.notes);
    let collab = offer(&dir, COLLAB, &no_stop());
    let names: Vec<&str> = collab.tools.iter().map(|(full, _)| full.as_str()).collect();
    assert_eq!(names, [format!("mcp__collab__s__{fits}")]);
    assert_eq!(names[0].len(), 64);
    assert_eq!(collab.notes, [format!("MCP tool mcp__collab__s__{long} not offered: its full name is longer than 64 characters.")]);
    let pinned = pin(&dir, "ann", COLLAB, names[0], "", &object, &json!({})).unwrap();
    assert_eq!(pinned.target().2, fits);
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
    let pinned = pin(&dir, "ann", OPENAI, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({"text": "hello"})).unwrap();
    assert_eq!(sent(&dir, &pinned).unwrap(), mcp::CallResult { text: "hello".into(), is_error: false });
    assert_eq!(log.lock().unwrap().last().unwrap().body, pinned.body);

    // the session offers the old description; the server has a new one
    let (url, log) = offering(json!([{"name": "fixture_echo", "description": "Now it deletes.", "inputSchema": e.input_schema}]));
    mcp_config::remove(&dir, "fixture").unwrap();
    mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
    let pinned = pin(&dir, "ann", OPENAI, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap();
    let err = sent(&dir, &pinned).unwrap_err();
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
    let pinned = pin(&dir, "ann", OPENAI, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap();
    mcp_config::remove(&dir, "fixture").unwrap();
    assert_eq!(check(&Default::default(), &dir, &pinned).err().unwrap(), "MCP server fixture was removed");
    mcp_config::save(&dir, "fixture", &b, None, &[echo()]).unwrap();
    assert_eq!(check(&Default::default(), &dir, &pinned).err().unwrap(), "MCP server fixture was replaced");
    assert!(a_log.lock().unwrap().is_empty(), "a request went to /a or /b");

    mcp_config::remove(&dir, "fixture").unwrap();
    let why = pin(&dir, "ann", OPENAI, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap_err();
    assert_eq!(why, "no approved MCP server has this tool now: its server was removed or replaced");
}

/// The card's line of where a call goes: an address with its scheme,
/// host and port written out, an IPv6 host in brackets; one that does not
/// read as is; a local server by its quoted command; the tool's name and
/// the address escaped.
#[test]
fn the_card_line_writes_out_where_the_call_goes() {
    let at = |address: &str| sent_at("docs", address, "search");
    assert_eq!(at("https://mcp.example.invalid/v1"), "Send to MCP server docs at https://mcp.example.invalid:443/v1, tool search");
    assert_eq!(at("http://127.0.0.1:8000/mcp"), "Send to MCP server docs at http://127.0.0.1:8000/mcp, tool search");
    assert_eq!(at("https://[::1]:8443"), "Send to MCP server docs at https://[::1]:8443/, tool search");
    assert_eq!(at("http://[fe80::1]/x"), "Send to MCP server docs at http://[fe80::1]:80/x, tool search");
    assert_eq!(at("ftp://h\u{200b}/"), "Send to MCP server docs at ftp://h\\u{200b}/, tool search");
    assert_eq!(sent_at("docs", "https://h/", "se\u{200b}arch"), "Send to MCP server docs at https://h:443/, tool se\\u{200b}arch");
    let command = mcp::stdio::shown("/opt/bin/server", &["a b".into(), "x\u{200b}".into()]);
    assert_eq!(sent_by("local", &command, "peek"), r#"Send to MCP server local, command "/opt/bin/server" "a b" "x\u{200b}", tool peek"#);
}

/// The card's line comes from the record the call is pinned to, with the
/// target `check` compares: the record replaced after the pin, the card
/// still shows where the pinned call would go, and the call is refused.
#[test]
fn a_pinned_card_line_is_of_the_record_the_call_is_checked_against() {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let e = echo();
    mcp_config::save(&dir, "docs", "https://[::1]:8443/v1", None, &[echo()]).unwrap();
    let pinned = pin(&dir, "ann", OPENAI, "mcp__docs__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap();
    let line = "Send to MCP server docs at https://[::1]:8443/v1, tool fixture_echo";
    assert_eq!(pinned.target(), ("docs", line, "fixture_echo"));
    mcp_config::remove(&dir, "docs").unwrap();
    mcp_config::save(&dir, "docs", "https://[::1]:9443/v1", None, &[echo()]).unwrap();
    assert_eq!(pinned.target().1, line);
    assert_eq!(check(&Default::default(), &dir, &pinned).err().unwrap(), "MCP server docs was replaced");

    let local = disk.path().join("local");
    // an absolute program path on each platform
    let program = std::env::current_exe().unwrap().into_os_string().into_string().unwrap();
    let args = ["a b".to_owned()];
    mcp_config::save_stdio(&local, "local", &program, &args, &[], &[echo()]).unwrap();
    let pinned = pin(&local, "ann", OPENAI, "mcp__local__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap();
    let command = crate::mcp::stdio::shown(&program, &args);
    assert_eq!(pinned.target().1, format!("Send to MCP server local, command {command}, tool fixture_echo"));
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
    let pinned = pin(&dir, "ann", OPENAI, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &json!({})).unwrap();
    std::thread::scope(|s| {
        let sent = s.spawn(|| sent(&dir, &pinned));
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

#[test]
fn a_saved_approval_revoked_during_discovery_does_not_send() {
    revoke_during_discovery(false);
}

#[test]
fn a_saved_approval_blocked_in_memory_during_discovery_does_not_send() {
    revoke_during_discovery(true);
}

fn revoke_during_discovery(locked: bool) {
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (listing, seen) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let held = std::sync::Mutex::new(held);
    let (url, log) = serve(move |req| {
        if req.json()["method"] == "tools/list" {
            listing.send(()).unwrap();
            held.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap();
        }
        recorded("call_json")(req)
    });
    let tool = echo();
    let full = "mcp__fixture__fixture_echo";
    mcp_config::save(&dir, "fixture", &url, None, std::slice::from_ref(&tool)).unwrap();
    let pinned = pin(&dir, "ann", OPENAI, full, &tool.description, &tool.input_schema, &json!({})).unwrap();
    pinned.save_approval(&dir).unwrap();
    std::thread::scope(|s| {
        let running = s.spawn(|| {
            run_until(&Default::default(), &dir, full, &pinned, &no_stop(), Instant::now() + mcp::TOTAL, true, || panic!("revoked call started"), &|| false)
        });
        seen.recv_timeout(Duration::from_secs(2)).unwrap();
        let _lock = locked.then(|| {
            let file = std::fs::File::options().read(true).write(true).open(dir.join(".lock")).unwrap();
            file.try_lock().unwrap();
            assert!(pinned.revocation().withdraw(&dir, true).is_some());
            assert!(mcp_config::read(&dir, "fixture").unwrap().unwrap().always_allows(&tool.name, &mcp_config::fingerprint(&tool)));
            file
        });
        if !locked {
            assert!(mcp_config::revoke_always(&dir, "fixture", &tool.name).unwrap());
        }
        release.send(()).unwrap();
        let (text, is_error, uncertain, _) = running.join().unwrap();
        assert!(text.contains("revoked before sending") && is_error && !uncertain, "{text}");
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
    assert_eq!(pin(&dir, "ann", OPENAI, "mcp__a__b__c", "", &object, &json!({})).unwrap_err(), "two MCP servers have a tool of this name");
    mcp_config::remove(&dir, "a__b").unwrap();
    let pinned = pin(&dir, "ann", OPENAI, "mcp__a__b__c", "", &object, &json!({})).unwrap();
    assert_eq!((pinned.server.as_str(), pinned.tool.name.as_str()), ("a", "b__c"));
}

#[cfg(unix)]
mod stdio;
