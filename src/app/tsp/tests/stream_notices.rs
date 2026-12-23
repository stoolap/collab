use super::*;

#[test]
fn an_interrupted_openai_attempt_disappears_from_the_tern_stream() {
    use crate::runtime::member::{AgentEvent, ApiAttempt};
    let mut app = app();
    app.tern = true;
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("Partial response".into()));
    let screen = |app: &App| app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(screen(&app).contains("Partial response"));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    app.agent_event(0, AgentEvent::RequestRetry("Retry after attempt 1 (server_is_overloaded).".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Text("Complete response".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
    let shown = screen(&app);
    assert!(!shown.contains("Partial response") && shown.contains("Complete response") && shown.contains("server_is_overloaded"), "{shown}");
}

/// A whole answer the store then refuses: the turn takes it back, so the
/// Tern stream shows why the turn ended, not the answer.
#[test]
fn an_answer_the_store_refuses_leaves_the_tern_stream() {
    use crate::runtime::member::{AgentEvent, ApiAttempt, TurnRetry};
    let mut app = app();
    app.tern = true;
    app.agents[0].works();
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("Unkept answer".into()));
    app.agent_event(0, AgentEvent::Text("Unkept answer".into()));
    let screen = |app: &App| app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(screen(&app).contains("Unkept answer"));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    let error = "collab cannot keep the conversation: fixture write refused".to_owned();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry: TurnRetry::Never });
    let shown = screen(&app);
    assert!(!shown.contains("Unkept answer") && shown.contains("collab cannot keep the conversation: fixture write refused"), "{shown}");
}

/// A member's notice after its failed Bash call is collab's reply in the
/// Tern stream, not a notice line, which tern folds among the steps.
#[test]
fn a_members_notice_after_a_failed_call_is_a_reply_in_the_tern_stream() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.tern = true;
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Bash".into(), input: serde_json::json!({"command": "ls"}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: true, text: "Could not start".into() });
    app.agent_event(0, AgentEvent::Notice("Its shell commands do not start".into()));
    let ix = app.entries.len() - 1;
    let node = app.node(ix, false, false).to_json().to_string();
    assert!(node.contains("Its shell commands do not start") && node.contains(r#""chatPart":"reply""#) && node.contains("@collab"), "{node}");
}

#[test]
fn retry_and_mcp_notices_between_tools_stay_visible_in_both_streams() {
    use crate::runtime::member::AgentEvent;

    let mut app = TerminalApp::offline(&["alice"]);
    let call = |app: &mut App, id: &str, file: &str| {
        let input = serde_json::json!({"file_path": file, "old_string": "a", "new_string": "b"});
        app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Edit".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "OK".into() });
    };
    app.entry("robin", None, Kind::Mine, "Update the fixtures".into(), String::new());
    call(&mut app, "t1", "first.txt");
    app.agent_event(0, AgentEvent::RequestRetry("Retry after attempt 1 (server_is_overloaded).".into()));
    call(&mut app, "t2", "second.txt");
    app.agent_event(0, AgentEvent::McpNotice("fixture · version: Allowed by an Always Allow approval.".into()));
    call(&mut app, "t3", "third.txt");
    app.agent_event(0, AgentEvent::Text("The fixtures are ready.".into()));

    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32)).unwrap();
    terminal.draw(|f| app.draw(f)).unwrap();
    let screen = super::super::super::buffer_text(terminal.backend().buffer(), false);
    app.tern = true;
    let view = app.view();
    let stream = view.regions()[0].unwrap().child_nodes();
    let mut at = 0;
    for (text, kind) in
        [("first.txt", "tool"), ("@alice: Retry after attempt 1", "col"), ("second.txt", "tool"), ("@alice: fixture · version", "col"), ("third.txt", "tool")]
    {
        let i = stream[at..].iter().position(|node| node.to_json().to_string().contains(text)).unwrap_or_else(|| panic!("missing {text}"));
        let node = &stream[at + i];
        assert_eq!(node.kind(), kind, "{text}");
        if kind == "col" {
            assert_eq!(node.props()["chatPart"], "reply", "{text}");
            assert!(screen.contains(text), "missing {text} in terminal:\n{screen}");
        }
        at += i + 1;
    }
}

#[test]
fn retry_and_warning_follow_the_member_filter_in_both_frontends() {
    use crate::runtime::member::AgentEvent;
    let mut app = TerminalApp::offline(&["alice", "bob"]);
    for (member, marker) in [(0, "FIRST"), (1, "OTHER")] {
        app.agent_event(member, AgentEvent::RequestRetry(format!("{marker}: Retry after attempt 1")));
        app.agent_event(member, AgentEvent::Notice(format!("{marker}: service warning")));
    }
    app.filter = Filter::Agent(0);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::super::buffer_text(term.backend().buffer(), false);
    app.tern = true;
    let tern = app.view().regions()[0].unwrap().to_json().to_string();
    for screen in [terminal, tern] {
        assert!(screen.contains("FIRST: Retry") && screen.contains("FIRST: service warning") && !screen.contains("OTHER:"), "{screen}");
    }
}

#[test]
#[ignore]
fn member_notice_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    let n: u32 = std::env::var("N").unwrap().parse().unwrap();
    let (t, a, b) = (Instant::now(), crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    for _ in 0..n {
        app.agent_event(0, AgentEvent::RequestRetry("Retry after attempt 1".into()));
        app.agent_event(1, AgentEvent::Notice("service warning".into()));
    }
    let (elapsed, a, b) = (t.elapsed().as_nanos(), crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
    println!("{n} pairs: {elapsed} ns, {a} allocations, {b} B");
}

/// What tern's view costs a frame with collab's quiet notices (tasks added
/// and claimed, joins) among two members' thoughts and tool steps:
/// bash tests/bench-compare.sh --cpu 2 --loops 2000 app::tsp::tests::stream_notices::quiet_notices_view_cost
#[test]
#[ignore]
fn quiet_notices_view_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    for t in 0..20 {
        for a in 0..2 {
            app.agents[a].since = Some(Instant::now());
            app.agent_event(a, AgentEvent::Thinking("Checking the parser tests".into()));
            let id = format!("{t}.{a}");
            app.agent_event(a, AgentEvent::ToolUse { id: id.clone(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo nextest list" }) });
            app.agent_event(a, AgentEvent::ToolResult { id, is_error: false, text: "collab".into() });
        }
        for (topic, text) in [
            ("join", "@cem joined".to_owned()),
            ("task", format!("@cem added task {t} (part of 9): 1509: Re-run the Spend measurement")),
            ("claim", format!("@cem claimed task {t}: 1509: Re-run the Spend measurement")),
        ] {
            let n = app.entry("collab", None, Kind::Notice, text, String::new());
            app.entries[n].topic = topic.into();
        }
    }
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.view());
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}

#[test]
fn actionable_notices_after_a_tool_stay_outside_the_tern_fold() {
    for (kind, topic, text, detail, label) in [
        (Kind::Info, "failed", "Turn failed", "Service unavailable", "Retry"),
        (Kind::Info, "limit", "Usage limit · resets soon", "90 rejected", "Usage limit"),
        (Kind::Error, "", "Could not load status", "", "Could not load status"),
        (Kind::Notice, "done", "@alice finished task 1 (a fix); reviewer reads it", "", "Approve"),
        (Kind::Info, "warned", "@alice: request needs attention", "", "needs attention"),
        (Kind::Info, "receipt", "@alice finished", "4s · 1 tool call", "1 tool call"),
    ] {
        let mut app = app();
        app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash ls".into(), String::new());
        let notice = app.entry("alice", None, kind, text.into(), detail.into());
        app.entries[notice].topic = topic.into();
        app.reviews = vec![TaskReview { id: 1, commit: "c1".into(), ..TaskReview::default() }];
        let main = app.view().regions()[0].unwrap().to_json();
        let nodes = main["c"].as_array().unwrap();
        assert_eq!(nodes[0]["k"], "tool", "{topic}");
        let props = &nodes[1]["p"];
        assert!(props.get("chatPart").is_none_or(|p| p == "reply"), "{topic}: {props}");
        assert!(props["role"].as_str().is_none_or(|role| !role.starts_with("omp.notice.")), "{topic}: {props}");
        assert!(nodes[1].to_string().contains(label), "{topic}: {}", nodes[1]);
    }
}

/// A compaction late in a long turn times the
/// card from its own start, as the Online line does; its end gives the
/// turn's age back.
#[test]
fn a_compacting_card_is_timed_from_the_compaction() {
    let mut app = app();
    app.tern = true;
    let time = |app: &App| tray_card(&app.agents[0], None, "").to_json()["c"][0]["c"][2]["p"]["age"].as_u64();
    let age = |app: &App| time(app).unwrap();
    // idle, before its turn's first request: timed only while it compacts
    app.agents[0].status = Status::Idle;
    assert_eq!(time(&app), None);
    app.agent_event(0, crate::runtime::member::AgentEvent::Compacting(true));
    assert!(age(&app) < 60_000, "{}", age(&app));
    app.agent_event(0, crate::runtime::member::AgentEvent::Compacting(false));
    assert_eq!(time(&app), None);
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(std::time::Instant::now() - std::time::Duration::from_secs(360));
    assert!(age(&app) >= 360_000);
    app.agent_event(0, crate::runtime::member::AgentEvent::Compacting(true));
    assert!(age(&app) < 60_000, "{}", age(&app));
    app.agent_event(0, crate::runtime::member::AgentEvent::Compacting(false));
    assert!(age(&app) >= 360_000);
}
