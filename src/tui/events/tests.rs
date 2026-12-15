use super::*;

#[test]
fn guarded_member_events_do_not_take_the_general_path() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    app.agents[0].context_asked = true;
    app.agent_event(0, AgentEvent::Delta("not a transcript fragment".into()));
    assert!(app.entries.is_empty());
    app.agents[0].context_asked = false;

    app.agents[0].resuming = true;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 200_000, error: String::new(), retry: agents::TurnRetry::Never });
    assert!(app.agents[0].resuming);
    assert_ne!(app.agents[0].window, 200_000);

    app.agents[0].session = Some("expired".into());
    std::fs::write(app.paths.data.join("alice.stderr"), "No conversation found").unwrap();
    app.agent_event(0, AgentEvent::Exited);
    assert!(!app.agents[0].resuming);
    assert!(app.agents[0].session.is_none());
    assert!(app.entries.iter().any(|entry| entry.text.contains("session could not be continued")));

    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "plan".into(),
            tool: "ExitPlanMode".into(),
            input: serde_json::json!({"plan": "Split the parser."}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    assert!(app.agents[0].planning);
    assert!(app.asks.is_empty());
}

#[test]
fn provider_answers_drop_the_unused_forwarded_sender() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    std::fs::write(app.paths.data.join(agents::ALLOWED), "Read\n").unwrap();
    let saved = AgentEvent::Ask {
        request_id: "read".into(),
        tool: "Read".into(),
        input: Value::Null,
        suggestions: agents::with_rule(Value::Null, "Read", &Value::Null),
        why: String::new(),
    };
    let denied = AgentEvent::McpAsk {
        request_id: "mcp".into(),
        tool: "mcp__collab__fixture__echo".into(),
        input: Value::Null,
        server: "fixture".into(),
        target: "fixture".into(),
        name: "echo".into(),
        warning: false,
    };
    for event in [saved, denied] {
        // A stopped Claude member's adapter refuses the MCP call itself.
        app.agents[0].stopped = true;
        let (answer, received) = mpsc::channel();
        let first = app.entries.len();
        app.agent_event_with_reply(0, event, Some(answer));
        assert!(app.asks.is_empty());
        assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        // Neither answer could go to the provider: this fixture has no subprocess.
        assert!(app.entries[first..].iter().any(|entry| entry.text.contains("could not answer @alice")));
    }
}
