//! One made-up day in Paper Kite, played through the live view and SDK recorder.

use super::*;
use crate::app::AgentEvent;
use crate::runtime::hub::SYSTEM;
use crate::runtime::member::{PartialCall, Preview};
use crate::store::questions::{Answer, OptionItem, Question};
use crate::store::{About, PlanStep};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write as _;

pub(super) const HELLO: &[u8] = b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"term\":\"tern\",\"apc\":65536,\"credits\":1000,\"cols\":100}\x1b\\";

const PEOPLE: [&str; 7] = ["cedar", "finch", "moss", "pebble", "juniper", "reed", "wren"];
const TASKS: [(i64, &str, &str); 3] =
    [(41, "Keep the export headers stable", "cedar"), (42, "Verify the offline queue", "pebble"), (43, "Preview the saved report", "cedar")];
const PLAN: &str = "Verify the offline queue without changing it";
const CHECK: &str = "fixture-check demo/fixtures/queue.json";
const QUESTION: &str = "Should the empty preview keep its header?";
const POLL: &str = "Which report should open first?";
const CHUNK_MS: u64 = 90;

fn notice(app: &App, kind: &str, body: &str, actor: &str, task: i64, step: Option<&str>) {
    app.hub.post_about(SYSTEM, kind, body, &About::of(actor, Some(task), step)).unwrap();
}

fn call(app: &mut App, member: usize, id: &str, name: &str, input: Value) {
    app.agent_event(member, AgentEvent::ToolUse { id: id.into(), name: name.into(), input });
}

fn result(app: &mut App, member: usize, id: &str, is_error: bool, text: &str) {
    app.agent_event(member, AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() });
}

fn waiting_plan(app: &App, body: &str) -> i64 {
    let id = app.hub.post("moss", "plan", body).unwrap();
    plan_waits(app, id);
    id
}

fn plan_waits(app: &App, id: i64) {
    let about = About { step: Some(crate::runtime::server::PLAN_WAITS.into()), ..About::default() };
    app.hub.post_about(SYSTEM, "review", &format!("@moss's plan #{id} waits for your approval"), &about).unwrap();
}

fn offline_with_busy_members(names: &[&str]) -> App {
    let mut app = App::offline(names);
    app.tern = true;
    for member in &mut app.agents {
        // A wake queues input on this screen but never starts a provider.
        member.status = crate::agents::Status::Working;
    }
    app
}

pub(super) fn record_day(path: &std::path::Path) -> String {
    let peer = Rc::new(RefCell::new(Peer { input: [HELLO.to_vec()].into(), ..Peer::default() }));
    let (tx, _rx) = mpsc::sync_channel(0);
    let mut session = Session::with_terminal(Fake(peer.clone(), tx, None), options().version("fixture").record(Some(path.into()))).unwrap().unwrap();
    let surface = session.open(SurfaceOptions::screen()).unwrap();
    session.stylesheet(surface, "collab", Some(SHEET)).unwrap();
    let mut app = offline_with_busy_members(&PEOPLE);
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    let mut stamps = Vec::new();
    let mut seen_rows = 0;
    let start = Instant::now();
    // Keep receipt text stable without changing the playback timeline.
    app.delivery.receipt_at = Some(start);
    // The story spans ten minutes. Play it in under two, with real pauses for choices.
    let mut draw = |app: &mut App, ms: u64, hm: &str| {
        for post in rx.try_iter() {
            app.posted(post);
        }
        for row in &mut app.entries[seen_rows..] {
            row.at = format!("{hm}:00");
        }
        seen_rows = app.entries.len();
        let before = peer.borrow().writes.len();
        session.render(surface, app.view_at(start + Duration::from_millis(ms))).unwrap();
        if peer.borrow().writes.len() != before {
            stamps.push(ms);
        }
    };

    app.hub.post("robin", "say", "**Paper Kite · 2030-04-06 UTC**\n\nKeep the queue comparison separate from deployment.").unwrap();
    for (id, title, owner) in TASKS {
        app.hub.write(|s| {
            s.add_task(id, title, "robin", None, None).unwrap();
            assert!(s.claim(id, owner, &mut String::new()).unwrap().is_none());
        });
        notice(&app, "task", &format!("@robin added task {id}: {title}"), "robin", id, None);
        notice(&app, "claim", &format!("@{owner} claimed task {id}: {title}"), owner, id, None);
    }
    draw(&mut app, 0, "09:05");
    app.hub.post("cedar", "say", "I’ll compare the saved report against the export headers before I change the preview.").unwrap();
    draw(&mut app, 2_400, "09:05");

    let thought = [
        "**Checking the export**\n",
        "The empty fixture still has a header. The saved report uses the same columns. I will check the preview path before touching the export generator.",
    ];
    for (i, text) in std::iter::once(thought[0]).chain(thought[1].split_inclusive(' ')).enumerate() {
        app.agent_event(0, AgentEvent::Preview(Preview::ThoughtDelta(text.into())));
        draw(&mut app, 2_800 + i as u64 * CHUNK_MS, "09:05");
    }
    app.agent_event(0, AgentEvent::Thinking(thought.concat()));
    call(&mut app, 0, "read", "Read", json!({"file_path":"demo/report.ts"}));
    draw(&mut app, 5_400, "09:05");
    result(&mut app, 0, "read", false, "export const columns = ['Date', 'Amount'];");
    call(&mut app, 3, "compare", "Bash", json!({"command":"fixture-check demo/fixtures/empty.json"}));
    draw(&mut app, 6_400, "09:05");
    result(&mut app, 3, "compare", true, "Exit code 1: the empty preview has no visible header.");
    let old = waiting_plan(&app, "Verify the offline queue after reconnect");
    draw(&mut app, 8_000, "09:06");
    let new = waiting_plan(&app, &format!("{PLAN}\n\n1. Compare the two saved batches.\n2. Simulate reconnect offline.\n3. Leave the queue intact."));
    app.show_closed_plan(old, PlanStep::Replaced(new));
    draw(&mut app, 19_000, "09:06");

    call(
        &mut app,
        0,
        "edit",
        "Edit",
        json!({"file_path":"demo/report.ts", "old_string":"  return rows.map(format);", "new_string":"  if (opts.preview && rows.length === 0) return header(report);\n  return rows.map(format);"}),
    );
    draw(&mut app, 21_000, "09:07");
    result(&mut app, 0, "edit", false, "Updated the empty preview.");
    app.hub.write(|s| {
        assert!(s.done(41, "cedar", Some("The export columns are unchanged."), Some("finch"), &mut String::new()).unwrap().is_none());
    });
    notice(&app, "done", "@cedar finished task 41: The export columns are unchanged.", "cedar", 41, Some("done.review"));
    draw(&mut app, 25_000, "09:08");
    assert!(app.hub.write(|s| s.review(41, true, "Compared the saved headers.")).unwrap());
    notice(&app, "review", "@finch approved task 41: Compared the saved headers.", "finch", 41, Some("review.approve"));
    notice(&app, "merge", "merged collab/cedar into main (demo-40..demo-41): 1 file changed", "cedar", 41, Some("merge.ok"));
    draw(&mut app, 31_000, "09:09");

    let question = Question {
        header: "Preview".into(),
        question: QUESTION.into(),
        multi: false,
        options: vec![
            OptionItem { label: "Keep it".into(), description: "Match the saved report.".into() },
            OptionItem { label: "Hide it".into(), description: "Show only the empty state.".into() },
        ],
    };
    let crate::runtime::hub::Ask::Sent(question_id) = app.hub.open_question("finch", &[question], || false).unwrap() else { panic!("question not sent") };
    draw(&mut app, 34_000, "09:10");
    let answer = Answer { selected: vec![0], other: String::new() };
    assert!(app.hub.answer_question(question_id, "robin", Some(&[answer]), true).unwrap());
    app.refresh_questions();
    draw(&mut app, 45_000, "09:10");

    let poll_id = app.hub.open_poll("robin", POLL, &["Empty report", "Report with rows"], i64::MAX, &mut String::new()).unwrap().unwrap();
    draw(&mut app, 47_000, "09:11");
    app.submit(&format!("/vote {poll_id} 1 Show the case that used to hide the header."));
    draw(&mut app, 58_000, "09:11");

    let mut write = PartialCall::new("Write");
    let mut write_chunks = [r#"{"file_path":"demo/fixtures/preview.txt","content":"Date"#, " · Amount"]
        .into_iter()
        .map(str::to_owned)
        .chain((1..=28).flat_map(|day| [format!(r"\n2029-03-{day:02}"), " · 2.00".into()]))
        .chain([r"\nTotal".into(), " · 56.00".into()]);
    let reply = [
        "The preview now keeps the **hea",
        "der** even when there are no rows. ",
        "I left the saved report and the export generator alone. The two cases now open with the same columns, in the same order.\n\n",
        "| Fixture | Preview |\n| --- | --- |\n| Empty | Header only |\n| Saved | Header and rows |\n\n",
        "`",
        "``text\nDate · Amount\n(no rows)\n```\n\n",
        "The remaining queue comparison can run without network access. I will compare the two saved batches before trying the reconnect case.",
    ];
    let mut reply_chunks = reply.into_iter().flat_map(|part| part.split_inclusive(' '));
    for i in 0.. {
        let write_chunk = write_chunks.next();
        let reply_chunk = if i >= 17 { reply_chunks.next() } else { None };
        if write_chunk.is_none() && reply_chunk.is_none() {
            break;
        }
        if let Some(text) = write_chunk {
            assert!(write.feed(&text));
            app.agent_event(0, write.preview("write", "Write".into(), i == 0));
        }
        if let Some(text) = reply_chunk {
            app.agent_event(1, AgentEvent::Delta(text.into()));
        }
        draw(&mut app, 60_000 + i * CHUNK_MS, if i < 17 { "09:12" } else { "09:13" });
    }
    app.agent_event(1, AgentEvent::Text(reply.concat()));
    app.hub.write(|s| {
        assert!(
            s.done(43, "cedar", Some("Added a preview for both sample reports. The generator is unchanged."), Some("finch"), &mut String::new())
                .unwrap()
                .is_none()
        );
    });
    notice(&app, "done", "@cedar finished task 43: Added a preview for both sample reports. The generator is unchanged.", "cedar", 43, Some("done.review"));
    draw(&mut app, 70_500, "09:13");
    app.hub
        .post("finch", "review", "The saved report is byte-for-byte unchanged. The new title is unrelated to the preview; the operator can judge it.")
        .unwrap();
    draw(&mut app, 71_000, "09:13");

    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "permit".into(),
            tool: "Bash".into(),
            input: json!({"command":CHECK}),
            suggestions: Value::Null,
            why: "The comparison tool needs permission to run.".into(),
        },
    );
    draw(&mut app, 74_000, "09:14");
    app.agent_event(0, AgentEvent::AskWithdrawn { request_id: "permit".into() });
    app.agents[3].stopped = true;
    // The fake process has no queued input to resend on exit.
    app.agents[3].queue.clear();
    app.agent_event(3, AgentEvent::Exited);
    draw(&mut app, 86_000, "09:15");
    // Leave the replacement plan open, and give the reader time to try it.
    session.close_surface(surface, false).unwrap();
    session.close().unwrap();

    playback_log(path, stamps, 98_000)
}

fn playback_log(path: &std::path::Path, stamps: Vec<u64>, end: u64) -> String {
    let raw = std::fs::read_to_string(path).unwrap();
    let mut log = String::new();
    let mut stamps = stamps.into_iter();
    let mut started = HashMap::new();
    for line in raw.lines() {
        let mut message: Value = serde_json::from_str(line).unwrap();
        let at = match message["verb"].as_str().unwrap() {
            "f" => stamps.next().expect("one SDK frame per recorded draw"),
            "x" => end,
            _ => 0,
        };
        message["t"] = json!(at);
        if let Some(ops) = message["body"].get_mut("ops").and_then(Value::as_array_mut) {
            for op in ops.iter_mut() {
                match op[0].as_str().unwrap() {
                    "add" => stamp_node(&mut op[4], at, &mut started),
                    "set" => {
                        let id = op[1].as_str().unwrap().to_owned();
                        let props = op[2].as_object_mut().unwrap();
                        // The client advances an elapsed timer from its first appearance.
                        // Discard wall-clock-only refreshes of an already running timer.
                        if props.get("age").is_some_and(Value::is_number) {
                            props.remove("age");
                        }
                        stamp_props(props, at, *started.entry(id).or_insert(at));
                    }
                    _ => {}
                }
            }
            ops.retain(|op| op[0] != "set" || !op[2].as_object().unwrap().is_empty());
        }
        writeln!(log, "{message}").unwrap();
    }
    assert!(stamps.next().is_none());
    log
}

fn stamp_props(props: &mut serde_json::Map<String, Value>, now: u64, start: u64) {
    for (key, ms) in [("at", start), ("age", now - start), ("took", now - start)] {
        if let Some(value) = props.get_mut(key).filter(|value| value.is_number()) {
            *value = json!(ms);
        }
    }
}

fn stamp_node(node: &mut Value, at: u64, started: &mut HashMap<String, u64>) {
    if let Some(id) = node["id"].as_str() {
        started.insert(id.to_owned(), at);
    }
    if let Some(props) = node.get_mut("p").and_then(Value::as_object_mut) {
        stamp_props(props, at, at);
    }
    if let Some(children) = node.get_mut("c").and_then(Value::as_array_mut) {
        for child in children {
            stamp_node(child, at, started);
        }
    }
}

fn nodes<'a>(node: &'a Value, out: &mut Vec<&'a Value>) {
    out.push(node);
    if let Some(children) = node.get("c").and_then(Value::as_array) {
        for child in children {
            nodes(child, out);
        }
    }
}

fn validate_day(log: &str) {
    let messages: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(messages[0]["body"], json!({"q":"hello","v":[1],"app":"collab","ver":"fixture","features":["send","edit","undo"]}));
    let hello = messages.iter().find(|m| m["verb"] == "r").unwrap();
    assert_eq!(hello["body"], json!({"r":"hello","v":1,"term":"tern","apc":65536,"credits":1000,"cols":100}));
    for marker in ["/home/", "/Users/", "/tmp/", "https://", "accountId", "api_key", "unit test starts no", "database error:"] {
        assert!(!log.contains(marker), "Unexpected fixture content: {marker}");
    }
    for name in PEOPLE {
        assert!(log.contains(&format!("\"dock.tray.{name}\"")), "missing member {name}");
    }
    for (id, title, _) in TASKS {
        assert!(log.contains(&format!("task {id}: {title}")), "missing task {id}");
    }
    for marker in ["Paper Kite", "2030-04-06", PLAN, CHECK] {
        assert!(log.contains(marker), "missing fixture detail {marker}");
    }

    let frames: Vec<_> = messages.iter().filter(|m| m["verb"] == "f").collect();
    assert!(frames.iter().enumerate().all(|(i, m)| m["body"]["s"] == i as u64 + 1));
    let closed = messages.last().unwrap();
    assert_eq!(closed["verb"], "x");
    let end = closed["t"].as_u64().unwrap();
    assert!((60_000..=120_000).contains(&end));
    assert!(messages.windows(2).all(|p| p[0]["t"].as_u64() <= p[1]["t"].as_u64()));
    let ops: Vec<_> = frames.iter().flat_map(|m| m["body"]["ops"].as_array().unwrap().iter().map(|op| (m["t"].as_u64().unwrap(), op))).collect();
    let mut added = Vec::new();
    for (at, op) in &ops {
        if op[0] == "add" {
            let mut subtree = Vec::new();
            nodes(&op[4], &mut subtree);
            added.extend(subtree.into_iter().map(|node| (*at, node)));
        }
    }
    let find = |predicate: &dyn Fn(&Value) -> bool| added.iter().copied().find(|(_, n)| predicate(n)).expect("fixture node missing");
    assert_eq!(find(&|n| n["p"]["author"] == "@robin").1["p"]["chatPart"], "prompt");
    assert_eq!(find(&|n| n["p"]["author"] == "@finch" && n["k"] == "message").1["p"]["chatPart"], "reply");
    for name in ["read", "bash", "edit", "write"] {
        let (_, tool) = find(&|n| n["k"] == "tool" && n["p"]["name"] == name);
        assert_eq!(tool["p"]["status"], "running", "{name}");
        let finished = ops.iter().find(|(_, op)| op[0] == "set" && op[1] == tool["id"] && op[2].get("status").is_some());
        match name {
            "write" => assert!(finished.is_none()),
            "bash" => assert_eq!(finished.unwrap().1[2]["status"], "error"),
            _ => assert_eq!(finished.unwrap().1[2]["status"], "done"),
        }
    }
    assert_eq!(find(&|n| n["k"] == "diff").1["p"]["path"], "demo/report.ts");
    for phrase in ["finished task 41", "approved task 41", "merged collab/cedar into main", "finished task 43", "saved report is byte-for-byte unchanged"] {
        assert!(log.contains(phrase), "missing {phrase}");
    }
    let (_, receipt) = find(&|n| n["p"]["title"].as_str().is_some_and(|title| title.contains("finished task 43")));
    assert!(receipt["c"][0]["p"]["text"].as_str().unwrap().ends_with("\n· 0s"));
    assert!(ops.iter().any(|(_, op)| op[0] == "set" && op[1] == "dock.tray.pebble" && op[2]["status"] == "stopped"));
    for (id, min_appends) in [("main.8.thought.body", 20), ("main.24.live-code", 50), ("main.25.t", 67)] {
        let (opened, node) = find(&|n| n["id"] == id);
        let mut text = node["p"]["text"].as_str().unwrap().to_owned();
        let mut previous = opened;
        let mut count = 0;
        let mut split_fence = false;
        let mut split_table = false;
        let mut split_bold = false;
        for (at, op) in ops.iter().filter(|(_, op)| op[0] == "text" && op[1] == id && op[2] == "append") {
            let chunk = op[3].as_str().unwrap();
            assert!((50..=100).contains(&(at - previous)), "{id}: slow or missing chunk after {previous} ms");
            assert!(chunk.split_whitespace().count() <= 5, "{id}: large chunk {chunk:?}");
            split_fence |= text.ends_with("\n\n`") && chunk.starts_with("``text\n");
            split_table |= text.ends_with("| Fixture ") && chunk == "| ";
            split_bold |= text.ends_with("**hea") && chunk == "der** ";
            text.push_str(chunk);
            previous = *at;
            count += 1;
        }
        assert!(count >= min_appends, "{id}: only {count} appends");
        let duration = previous - opened;
        match id {
            "main.8.thought.body" => {
                assert!((2_000..=3_000).contains(&duration));
                assert!(text.ends_with("before touching the export generator."));
            }
            "main.24.live-code" => {
                // a new file's lines, drawn as added lines
                assert_eq!(node["p"]["tone"], "success");
                assert!((5_000..=6_000).contains(&duration));
                assert!(text.lines().count() >= 25);
                assert!(text.ends_with("Total · 56.00"));
            }
            _ => {
                assert!(duration >= 6_000);
                assert!(split_table && split_fence && split_bold);
                assert!(text.contains("**header**"));
            }
        }
    }

    let removed = |id: &str| ops.iter().find(|(_, op)| op[0] == "del" && op[1] == id).map(|(at, _)| *at);
    for id in ["dock.question", "dock.ballot"] {
        let (opened, _) = find(&|n| n["id"] == id);
        assert!(removed(id).unwrap() - opened >= 10_000, "{id}");
    }
    for phrase in [QUESTION, "Keep it", POLL, "poll 1 closed", "Show the case that used to hide the header."] {
        assert!(log.contains(phrase), "missing decision content: {phrase}");
    }
    let (opened, ask) = find(&|n| n["p"]["status"] == "ask" && n["p"]["command"] == CHECK);
    assert_eq!(ask["p"]["ask"]["always"], "Always allow, every member");
    assert!(removed(ask["id"].as_str().unwrap()).unwrap() - opened >= 10_000);
    let plans: Vec<_> = added.iter().filter(|(_, n)| n["p"]["name"] == "plan" && n["p"]["confirm"] == "card").collect();
    assert_eq!(plans.len(), 2);
    let (first, old) = *plans[0];
    let (replaced, new) = *plans[1];
    let card = |n: &Value| n["id"].as_str().unwrap().rsplit_once('.').unwrap().0.to_owned();
    assert_eq!(removed(&card(old)), Some(replaced));
    assert!(replaced - first >= 10_000 && end - replaced >= 10_000);
    assert_eq!(removed(&card(new)), None);
}

#[test]
fn sdk_web_day_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let log = record_day(&temp.path().join("raw.jsonl"));
    validate_day(&log);
    // A different real clock and private group root must produce the same file.
    std::thread::sleep(Duration::from_millis(30));
    let next = tempfile::tempdir().unwrap();
    let again = record_day(&next.path().join("raw.jsonl"));
    for (first, second) in log.lines().zip(&mut again.lines()) {
        assert_eq!(first, second);
    }
    assert_eq!(log.lines().count(), again.lines().count());
    if let Some(dir) = std::env::var_os("COLLAB_WEB_DAY_DIR") {
        let dir = std::path::PathBuf::from(dir).canonicalize().unwrap();
        assert!(dir.starts_with(std::env::temp_dir().canonicalize().unwrap()));
        std::fs::write(dir.join("paper-kite.jsonl"), log).unwrap();
    }
}

#[test]
fn checked_in_web_day_has_every_scene() {
    validate_day(include_str!("../../../../web/fixtures/paper-kite.jsonl"));
}

/// Draw a frame at a time. The arguments after it: the member at work, and whether the plan waits.
type Draw<'a> = dyn FnMut(&mut App, u64, Option<usize>, bool) + 'a;

/// The recorded times that the homepage's player uses too.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SiteTimes {
    step_times: [u64; 6],
    type_time: u64,
    send_time: u64,
    back_time: u64,
    revised_time: u64,
}

fn site_times() -> SiteTimes {
    serde_json::from_str(include_str!("../../../../web/src/pages/site-steps.json")).unwrap()
}

const SITE_REQUEST: &str = "Keep the report header visible when the preview is empty.";
const LETTER_MS: u64 = 48;
const SPACE_MS: u64 = 85;
const WORD_MS: u64 = 105;

/// One real session, at the speed it plays. With `send_back`, the plan goes back once before it is approved.
fn record_site(path: &std::path::Path, send_back: bool) -> String {
    use crate::agents::Status;
    use crate::runtime::hub::Role;

    const CEDAR: usize = 0;
    const MOSS: usize = 1;
    const REED: usize = 2;
    let times = site_times();
    let [_, planning, waiting, working, reviewing, merged] = times.step_times;
    let peer = Rc::new(RefCell::new(Peer { input: [HELLO.to_vec()].into(), ..Peer::default() }));
    let (tx, _rx) = mpsc::sync_channel(0);
    let mut session = Session::with_terminal(Fake(peer.clone(), tx, None), options().version("fixture").record(Some(path.into()))).unwrap().unwrap();
    let surface = session.open(SurfaceOptions::inline().title("Paper Kite").role(screen_role!(true, "session"))).unwrap();
    session.stylesheet(surface, "collab", Some(SHEET)).unwrap();
    let mut app = offline_with_busy_members(&["cedar", "moss", "reed"]);
    // The request goes to the advisor alone, so the others have no turn until the plan is approved.
    app.hub.set_roles([("cedar", Role::Writer), ("moss", Role::Advisor), ("reed", Role::Reviewer)].map(|(name, role)| (name.into(), role)).into());
    app.surface.browser = true;
    app.surface.logo = logo_blob(&mut session);
    assert!(app.surface.logo.is_some());
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    let start = Instant::now();
    app.delivery.receipt_at = Some(start);
    let mut stamps = Vec::new();
    let mut seen = 0;
    let mut draw = |app: &mut App, ms, active: Option<usize>, plan_waiting| {
        // Queue incoming wakes instead of starting providers in the fixture.
        for member in &mut app.agents {
            member.status = Status::Working;
        }
        for post in rx.try_iter() {
            app.posted(post);
        }
        for (i, member) in app.agents.iter_mut().enumerate() {
            member.queue.clear();
            member.status = if active == Some(i) { Status::Working } else { Status::Idle };
        }
        for row in &mut app.entries[seen..] {
            row.at = format!("09:05:{:02}", ms / 1000);
        }
        seen = app.entries.len();
        let before = peer.borrow().writes.len();
        let view = app.view_for_web(None, start + Duration::from_millis(ms), &[]);
        let bar = view.regions()[2].unwrap().child_nodes().iter().find(|node| node.props().get("role") == Some(&json!("collab.member-bar"))).unwrap();
        let cards: Vec<_> = bar.child_nodes().iter().filter(|node| node.props().get("item") == Some(&json!("agent"))).collect();
        assert_eq!(cards.len(), 3);
        for (i, (card, name)) in cards.into_iter().zip(["cedar", "moss", "reed"]).enumerate() {
            assert_eq!(card.props()["ref"], name);
            assert_eq!(card.props()["status"], if active == Some(i) { "running" } else { "done" }, "{name} at {ms}");
            assert_eq!(card.props().get("waiting") == Some(&json!(true)), plan_waiting && i == MOSS, "{name} at {ms}");
        }
        session.render(surface, view).unwrap();
        assert_ne!(peer.borrow().writes.len(), before, "missing site frame at {ms}");
        stamps.push(ms);
        if ms == 0 {
            session.focus(surface, Some("dock.line.ed")).unwrap();
            stamps.push(ms);
        }
    };
    // One finished tool call: it starts at `ms` and takes `took`.
    let mut calls = 0;
    let mut work = |app: &mut App, draw: &mut Draw, member, ms, took, tool: (&str, Value, &str)| {
        let (name, input, output) = tool;
        calls += 1;
        let id = format!("site-{calls}");
        call(app, member, &id, name, input);
        draw(app, ms, Some(member), false);
        result(app, member, &id, false, output);
        draw(app, ms + took, Some(member), false);
    };
    // A reply streams word by word. The next frame has its full text.
    let say = |app: &mut App, draw: &mut Draw, member, ms, text: &str| {
        for (i, word) in text.split_inclusive(' ').enumerate() {
            app.agent_event(member, AgentEvent::Delta(word.into()));
            draw(app, ms + i as u64 * WORD_MS, Some(member), false);
        }
        app.agent_event(member, AgentEvent::Text(text.into()));
    };

    draw(&mut app, 0, None, false);
    let mut at = times.type_time;
    for letter in SITE_REQUEST.chars() {
        app.input.insert(letter);
        draw(&mut app, at, None, false);
        at += if letter == ' ' { SPACE_MS } else { LETTER_MS };
    }
    assert!(at < times.send_time);
    app.input.clear();
    app.hub.post("robin", "say", SITE_REQUEST).unwrap();
    draw(&mut app, times.send_time, Some(MOSS), false);

    work(&mut app, &mut draw, MOSS, planning, 900, ("Read", json!({"file_path":"demo/preview.ts"}), "if (rows.length === 0) return '';"));
    work(&mut app, &mut draw, MOSS, planning + 1_300, 800, ("Read", json!({"file_path":"demo/export.ts"}), "export const columns = ['Date', 'Amount'];"));
    let finding = "The header goes missing only when the preview has no rows. The export generator is correct, so the plan leaves it alone.";
    say(&mut app, &mut draw, MOSS, planning + 2_600, finding);
    let mut plan = waiting_plan(
        &app,
        "Keep the preview header\n\n1. Add the header to the empty preview.\n2. Compare the empty and saved reports.\n3. Leave the export generator unchanged.",
    );
    draw(&mut app, waiting, None, true);

    if send_back {
        app.review.plan_verdicts.insert(plan, false);
        app.read_plan_verdict(plan);
        app.hub.post("robin", "review", "Check the saved report before changing the preview.").unwrap();
        draw(&mut app, times.back_time, Some(MOSS), false);
        work(
            &mut app,
            &mut draw,
            MOSS,
            times.back_time + 800,
            900,
            ("Read", json!({"file_path":"demo/fixtures/saved.txt"}), "Date · Amount\n2029-03-01 · 2.00"),
        );
        let finding = "The saved report shows its header above the rows. The revised plan compares both reports before the change and after it.";
        say(&mut app, &mut draw, MOSS, times.back_time + 2_200, finding);
        let revised = waiting_plan(&app, "Compare both reports first. Change only the empty preview, then repeat the comparison.");
        app.show_closed_plan(plan, PlanStep::Replaced(revised));
        draw(&mut app, times.revised_time, None, true);
        plan = revised;
    }

    app.show_closed_plan(plan, PlanStep::Approved);
    app.hub.post("robin", "review", &format!("Approved plan #{plan}.")).unwrap();
    app.hub.write(|store| {
        store.add_task(1, "Keep the preview header", "moss", None, None).unwrap();
        assert!(store.claim(1, "cedar", &mut String::new()).unwrap().is_none());
    });
    notice(&app, "task", "@moss added task 1: Keep the preview header", "moss", 1, None);
    notice(&app, "claim", "@cedar claimed task 1: Keep the preview header", "cedar", 1, None);
    draw(&mut app, working, Some(CEDAR), false);
    work(&mut app, &mut draw, CEDAR, working + 900, 800, ("Read", json!({"file_path":"demo/preview.ts"}), "if (rows.length === 0) return '';"));
    let edit = json!({"file_path":"demo/preview.ts", "old_string":"  if (rows.length === 0) return '';", "new_string":"  if (rows.length === 0) return header(report);"});
    work(&mut app, &mut draw, CEDAR, working + 2_200, 1_200, ("Edit", edit, "Updated the empty preview."));
    work(
        &mut app,
        &mut draw,
        CEDAR,
        working + 3_900,
        1_400,
        ("Bash", json!({"command":"fixture-check demo/fixtures/empty.txt"}), "The empty preview shows its header."),
    );
    say(&mut app, &mut draw, CEDAR, working + 5_700, "The empty preview now shows the same header as the saved report.");
    app.hub.write(|store| {
        assert!(store.done(1, "cedar", Some("The empty preview now keeps its header."), Some("reed"), &mut String::new()).unwrap().is_none());
    });
    notice(&app, "done", "@cedar finished task 1: The empty preview now keeps its header.", "cedar", 1, Some("done.review"));
    draw(&mut app, reviewing, Some(REED), false);
    work(&mut app, &mut draw, REED, reviewing + 900, 800, ("Read", json!({"file_path":"demo/preview.ts"}), "if (rows.length === 0) return header(report);"));
    work(
        &mut app,
        &mut draw,
        REED,
        reviewing + 2_000,
        1_400,
        ("Bash", json!({"command":"fixture-check demo/fixtures/saved.txt"}), "The saved report is unchanged."),
    );
    let review = "I compared the empty preview with the saved report. Both show the same columns in the same order. The export generator did not change.";
    say(&mut app, &mut draw, REED, reviewing + 3_800, review);
    assert!(app.hub.write(|store| store.review(1, true, "The saved report is unchanged.")).unwrap());
    notice(&app, "review", "@reed approved task 1: The saved report is unchanged.", "reed", 1, Some("review.approve"));
    draw(&mut app, merged - 1_300, None, false);
    notice(&app, "merge", "merged collab/cedar into main (demo-0..demo-1): 1 file changed", "cedar", 1, Some("merge.ok"));
    draw(&mut app, merged, None, false);
    session.close_surface(surface, false).unwrap();
    session.close().unwrap();
    assert!(stamps.is_sorted());
    playback_log(path, stamps, merged)
}

/// The opening that both branches share, and what follows the plan in each.
fn split_site(log: &str, waiting: u64) -> (&str, &str) {
    let mut end = 0;
    for line in log.split_inclusive('\n') {
        let message: Value = serde_json::from_str(line).unwrap();
        if message["t"].as_u64().unwrap() > waiting {
            break;
        }
        end += line.len();
    }
    log.split_at(end)
}

#[test]
fn sdk_site_replay_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let primary = record_site(&temp.path().join("approve.raw"), false);
    let alternate = record_site(&temp.path().join("send-back.raw"), true);
    for log in [&primary, &alternate] {
        assert!(log.contains("approved task 1") && log.contains("merged collab/cedar into main"));
        assert!(!log.contains("could not reach @") && !log.contains("a unit test starts no"));
    }
    assert!(alternate.contains("Compare both reports first") && !primary.contains("Compare both reports first"));
    assert_eq!(primary, record_site(&temp.path().join("repeat.raw"), false));
    assert_eq!(alternate, record_site(&temp.path().join("repeat-back.raw"), true));
    let plan_waits = site_times().step_times[2];
    let (opening, approve) = split_site(&primary, plan_waits);
    let (same, send_back) = split_site(&alternate, plan_waits);
    assert_eq!(opening, same);
    if let Some(dir) = std::env::var_os("COLLAB_SITE_RECORDINGS") {
        let dir = std::path::PathBuf::from(dir).canonicalize().unwrap();
        assert!(dir.starts_with(std::env::temp_dir().canonicalize().unwrap()));
        for (name, log) in [("opening", opening), ("approve", approve), ("send-back", send_back)] {
            std::fs::write(dir.join(name).with_extension("jsonl"), log).unwrap();
        }
    }
}
