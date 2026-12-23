use super::*;

#[test]
fn a_turn_ends_with_a_receipt() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    // a turn without a tool call leaves none
    app.agents[0].since = Some(Instant::now());
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(!app.entries.iter().any(|e| e.topic.starts_with("receipt")));
    app.agents[0].since = Some(Instant::now());
    let input = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a", "new_string": "b" });
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Edit".into(), input: input.clone() });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Edit".into(), input });
    app.agent_event(0, AgentEvent::ToolUse { id: "3".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo test" }) });
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    let e = app.entries.last().unwrap();
    assert_eq!(e.topic, "receipt");
    assert!(e.text.starts_with("@alice · turn ended · ") && e.text.ends_with(" · 3 tool calls · changed tui.rs"), "{}", e.text);
    // in tern, omp's receipt: name, verb, the numbers, the file, Show
    let n = app.entries.len() - 1;
    let row = app.node(n, false, false).to_json();
    let r = &row["c"][0];
    assert_eq!(
        (&r["p"]["role"], &r["p"]["ref"], &r["p"]["status"]),
        (&serde_json::json!("omp.fleet.receipt"), &serde_json::json!("alice"), &serde_json::json!("done"))
    );
    let s = r.to_string();
    for want in [r#""text":"@alice""#, r#""text":"· turn ended""#, "3 tool calls", r#""text":"changed tui.rs""#, r#""text":"Show""#] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // a turn ended on an error: failed, in red; one the person stopped: stopped
    let ended = |app: &mut App, stopped: bool, error: &str| {
        app.agents[0].since = Some(Instant::now());
        app.agents[0].stopped = stopped;
        app.agent_event(0, AgentEvent::Text("Partial reply.".into()));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: Never });
        let n = app.entries.iter().rposition(|e| e.topic.starts_with("receipt")).unwrap();
        let r = app.node(n, false, false).to_json();
        (app.entries[n].text.split(" · ").next().unwrap().to_owned(), r["c"][0]["p"]["status"].as_str().unwrap().to_owned())
    };
    assert_eq!(ended(&mut app, false, "API Error: 529 Overloaded"), ("@alice failed".into(), "failed".into()));
    assert_eq!(ended(&mut app, true, "Interrupted"), ("@alice stopped".into(), "stopped".into()));
}

#[test]
fn a_reply_without_tools_keeps_its_usage_without_a_receipt() {
    let mut app = App::offline(&["alice", "bob"]);
    app.read_days();
    for (text, cost) in [("", 0.0), ("Nothing else to add.", 0.42)] {
        app.agents[0].since = Some(Instant::now());
        app.agent_event(0, AgentEvent::Text(text.into()));
        app.agent_event(0, AgentEvent::Thinking("Consider the result.".into()));
        app.entry("alice", None, Kind::Post { to_me: false }, "A group update.".into(), String::new());
        app.agent_event(1, AgentEvent::ToolUse { id: "other".into(), name: "Bash".into(), input: serde_json::json!({ "command": "pwd" }) });
        app.agent_event(0, AgentEvent::Used([1, 30_000, 28_000, 500]));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    }
    assert!(!app.entries.iter().any(|e| e.topic == "receipt"));
    assert_eq!(app.hub.read(|s| s.turns("alice", 1)).unwrap()[0].0, 0.42);
    let used = app.hub.read(|s| s.turns_between("alice", chrono::DateTime::UNIX_EPOCH, chrono::Utc::now())).unwrap();
    assert_eq!(used, [2, 60_000, 56_000, 1_000]);
    assert_eq!(app.days.last().unwrap().1, 0.42);
}

fn receipt_tool(app: &mut App) {
    app.agent_event(0, AgentEvent::ToolUse { id: "receipt-tool".into(), name: "Bash".into(), input: serde_json::json!({ "command": "pwd" }) });
}

#[test]
fn a_receipt_counts_the_turns_tokens_and_spend_where_known() {
    let mut app = app();
    // the receipt of member 0's turn: a reply, `used` in it, and its
    // session's spend at its end
    let turn = |app: &mut App, used: Option<[u64; 4]>, cost: f64| {
        app.agents[0].since = Some(Instant::now());
        app.agents[0].turn_from.0 = app.agents[0].cost();
        receipt_tool(app);
        if let Some(used) = used {
            app.agent_event(0, AgentEvent::Used(used));
        }
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
        let e = app.entries.iter().rfind(|e| e.topic == "receipt").unwrap();
        e.detail.lines().next().unwrap().split_once(" · ").map_or(String::new(), |(_, rest)| rest.to_owned())
    };
    let messages = app.hub.write(|s| s.message_count()).unwrap();
    // Claude Code: what it read uncached and wrote, and its dollars.
    assert_eq!(turn(&mut app, Some([3, 30_000, 28_000, 500]), 0.02), "2k tok · $0.02 · 1 tool call");
    assert_eq!(turn(&mut app, Some([1, 1_200_000, 1_100_000, 4_000]), 0.52), "104k tok · $0.50 · 1 tool call");
    // a screen line only: no message, nothing to the member
    assert_eq!(app.hub.write(|s| s.message_count()).unwrap(), messages);
    assert!(app.agents[0].queue.is_empty());
    // Antigravity: its quota, no dollars
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    assert_eq!(turn(&mut app, Some([0, 5_000, 1_000, 200]), 0.0), "4k tok · 1 tool call");
    // OpenAI, on its plan: its turn's own requests, as kept
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].session = Some("s1".into());
    let add = |app: &App, turn: i64, kind: &str, input: u64, cached: u64, output: u64| {
        let r = Request { name: "alice", session: "s1", turn, seq: 0, kind, model: "m", effort: None };
        let usage = Usage { input, cached, output, reasoning: 0, tier: None };
        app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 })).unwrap();
    };
    // the requests are kept as the turn runs: `rows` before its end
    let receipt = |app: &mut App, rows: &[(i64, &str, u64, u64, u64)]| {
        app.agents[0].since = Some(Instant::now());
        app.agents[0].turn_from = (app.agents[0].cost(), app.agents[0].tokens_to.as_ref().map_or(0, |t| t.1));
        for &(turn, kind, input, cached, output) in rows {
            add(app, turn, kind, input, cached, output);
        }
        receipt_tool(app);
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
        let detail = app.entries.iter().rfind(|e| e.topic == "receipt").unwrap().detail.lines().next().unwrap();
        detail.strip_suffix(" · 1 tool call").unwrap().to_owned()
    };
    // a compaction in it counts; its suggestion, kept before its end, not
    let r = receipt(&mut app, &[(10, "turn", 30_000, 25_000, 900), (10, "compact", 1_000, 600, 0), (11, "suggest", 40_000, 0, 50)]);
    assert!(r.ends_with("s · 6k tok"), "{r}");
    // the suggestion kept after its end is not in the next turn's
    add(&app, 12, "suggest", 40_000, 0, 50);
    let r = receipt(&mut app, &[(20, "turn", 9_000, 8_000, 1_000)]);
    assert!(r.ends_with("s · 2k tok"), "{r}");
    // the next turn began before this one's end was read: not in it
    let r = receipt(&mut app, &[(30, "turn", 4_000, 1_000, 0), (31, "turn", 90_000, 0, 0)]);
    assert!(r.ends_with("s · 3k tok"), "{r}");
    // the side question of /btw is not the turn's either; none: not known
    let r = receipt(&mut app, &[(40, "btw", 9_000, 0, 100)]);
    assert!(!r.contains('·'), "{r}");
    // and the Spend count of the session has every request
    assert_eq!(app.agents[0].tokens[0], 8);
    // a turn with neither a call nor a reply leaves none
    let n = app.entries.len();
    app.agents[0].since = Some(Instant::now());
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!(app.entries.len(), n);
}

#[test]
fn a_turn_the_member_began_itself_counts_its_spend_from_its_start() {
    // as Claude Code's own turn on a background shell's end: nothing
    // collab sent starts it, and two come one after the other
    let mut app = app();
    app.agents[0].status = Status::Idle;
    let turn = |app: &mut App, cost: f64| {
        receipt_tool(app);
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
        let e = app.entries.iter().rfind(|e| e.topic == "receipt").unwrap();
        e.detail.lines().next().unwrap().rsplit(" · ").nth(1).unwrap().to_owned()
    };
    assert_eq!(turn(&mut app, 0.42), "$0.42");
    assert!(app.agents[0].status == Status::Idle);
    assert_eq!(turn(&mut app, 0.45), "$0.03");
}

#[test]
fn a_receipt_comes_back_the_same_after_a_restart() {
    let mut app = app();
    // A receipt from before the rule changed, and one with a kept tool.
    let old = app.entry("alice", Some(0), Kind::Info, "@alice finished · 4.0s".into(), "4.0s\n".into());
    app.entries[old].topic = "receipt".into();
    app.agents[0].since = Some(Instant::now());
    receipt_tool(&mut app);
    app.agent_event(0, AgentEvent::Used([1, 30_000, 28_000, 500]));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(0.02), window: 0, error: String::new(), retry: Never });
    let kept = |app: &App| app.entries.iter().filter(|e| e.topic == "receipt").map(|e| (e.text.clone(), e.detail.clone())).collect::<Vec<_>>();
    let before = kept(&app);
    assert_eq!(before.len(), 2);
    assert!(before[1].0.contains(" · 2k tok · $0.02"), "{:?}", before[1]);
    app.keep().unwrap();
    let mut resumed = App::offline(&["alice"]);
    std::mem::swap(&mut resumed.paths, &mut app.paths);
    resumed.hub = app.hub.clone();
    assert!(resumed.replay());
    assert_eq!(kept(&resumed), before);
    for (ix, _) in resumed.entries.iter().enumerate().filter(|(_, e)| e.topic == "receipt") {
        assert!(resumed.node(ix, false, false).to_json().to_string().contains(crate::app::TURN_ENDED));
    }
    let lines = TerminalApp::new(resumed).stream_lines(12, 100);
    assert_eq!(lines.iter().filter(|row| row.spans.iter().any(|s| s.content == crate::app::TURN_ENDED)).count(), 2);
}

/// What a turn's end with its receipt costs (`DRAW=0`), or drawing that
/// receipt in both front ends (`DRAW=1`), `N` times: `DRAW=0 N=2000 cargo
/// nextest run --run-ignored only turn_receipt_cost --no-capture`. The
/// CPU instructions of one are the difference of two N over theirs.
#[test]
#[ignore = "measure on a quiet core"]
fn turn_receipt_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    let (n, draw, reply) = (env("N").unwrap_or(2000), env("DRAW") == Some(1), env("REPLY") == Some(1));
    let input = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a", "new_string": "b" });
    let counts = || (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let report = |what: &str, t: Instant, (allocs, bytes): (u64, u64)| {
        let (a, b) = counts();
        println!("{what}: {:?}, {:.2} allocations, {:.2} bytes", t.elapsed() / n, (a - allocs) as f64 / f64::from(n), (b - bytes) as f64 / f64::from(n));
    };
    let turn = |app: &mut App, k: u32| {
        // as send_user begins it
        app.agents[0].since = Some(Instant::now());
        app.agents[0].turn_from.0 = app.agents[0].cost();
        if reply {
            app.agent_event(0, AgentEvent::Text("Nothing else to add.".into()));
        } else {
            app.agent_event(0, AgentEvent::ToolUse { id: k.to_string(), name: "Edit".into(), input: input.clone() });
        }
        app.agent_event(0, AgentEvent::Used([1, 30_000, 28_000, 500]));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(0.02 * f64::from(k + 1)), window: 0, error: String::new(), retry: Never });
    };
    if !draw {
        let (t, before) = (Instant::now(), counts());
        for k in 0..n {
            turn(&mut app, k);
        }
        report(if reply { "reply and turn end" } else { "tool call and turn end" }, t, before);
        if !reply && n > 0 {
            let e = app.entries.iter().rfind(|e| e.topic.starts_with("receipt")).unwrap();
            assert!(e.text.contains(" · 2k tok · $0.02 · "), "{}", e.text);
        }
        return;
    }
    turn(&mut app, 0);
    let app = TerminalApp::new(app);
    let ix = app.entries.iter().rposition(|e| e.topic.starts_with("receipt")).unwrap();
    let (t, before) = (Instant::now(), counts());
    for _ in 0..n {
        std::hint::black_box(app.node(ix, false, false).to_json());
        std::hint::black_box(app.render_entry(&app.entries[ix], false, false, 12, 100));
    }
    report("receipt in tern and terminal", t, before);
}
