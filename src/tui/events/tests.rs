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

/// A process that counts the turns collab starts for its jobs' ends.
struct Wakes(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl crate::harness::Harness for Wakes {
    fn send(&mut self, _: &str, _: &crate::harness::Turn) -> std::io::Result<()> {
        Ok(())
    }
    fn wake_jobs(&mut self, _: &crate::harness::Turn) -> std::io::Result<()> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn compact(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn set_model(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Ok(())
    }
    fn set_effort(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Ok(())
    }
    fn set_mode(&mut self, _: &str) -> std::io::Result<()> {
        Ok(())
    }
    fn answer(&mut self, _: &str, _: crate::harness::Answer) -> std::io::Result<()> {
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

/// A native member's job ends: idle, collab starts its turn for the end
/// at once; working, at its turn's end (the end may come after the
/// turn's last request); at the end of a turn the person stopped, not:
/// their next turn's end does.
#[test]
fn a_job_s_end_wakes_an_idle_member_or_waits_for_its_turn_s_end() {
    use std::sync::atomic::Ordering::SeqCst;
    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: agents::TurnRetry::Never };
    let mut app = App::offline(&["ann"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    app.agents[0].run_on(Box::new(Wakes(wakes.clone())));
    app.agents[0].status = Status::Idle;
    app.agent_event(0, AgentEvent::JobEnded);
    assert_eq!((wakes.load(SeqCst), app.agents[0].status == Status::Working, app.agents[0].jobs_due), (1, true, false));
    // one more ends while that turn runs: its end starts the next
    app.agent_event(0, AgentEvent::JobEnded);
    assert_eq!(wakes.load(SeqCst), 1);
    app.agent_event(0, end());
    assert_eq!((wakes.load(SeqCst), app.agents[0].status == Status::Working), (2, true));
    // the person stops the turn: no turn starts at its end
    app.agent_event(0, AgentEvent::JobEnded);
    app.agents[0].interrupt().unwrap();
    app.agent_event(0, end());
    assert_eq!((wakes.load(SeqCst), app.agents[0].status == Status::Idle, app.agents[0].jobs_due), (2, true, true));
    // the person's next turn ends: then
    app.agents[0].works();
    app.agent_event(0, end());
    assert_eq!(wakes.load(SeqCst), 3);
    // a restart waits: nothing starts
    app.agent_event(0, end());
    app.waiting = true;
    app.agent_event(0, AgentEvent::JobEnded);
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (3, true));
}

/// A job's end that came under /pause or a waiting restart wakes its idle
/// member once the wait lifts: /resume, a failed build, a restart given
/// up; with nothing held for it too.
#[test]
fn a_job_s_end_held_by_a_pause_or_a_restart_wakes_its_member_as_the_wait_lifts() {
    use std::sync::atomic::Ordering::SeqCst;
    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: agents::TurnRetry::Never };
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    app.agents[0].run_on(Box::new(Wakes(wakes.clone())));
    app.agents[0].status = Status::Idle;
    app.agents[1].status = Status::Idle;
    app.pause(true);
    app.agent_event(0, AgentEvent::JobEnded);
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (0, true));
    app.pause(false);
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (1, false));
    // a restart waits, and its build fails
    app.agent_event(0, end());
    app.waiting = true;
    app.agent_event(0, AgentEvent::JobEnded);
    app.handle(Ev::Built(Err("error".into())));
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (2, false));
    // a restart waits past its time behind bob's turn, and gives up
    app.agent_event(0, end());
    app.waiting = true;
    app.asked = Some("bob".into());
    app.agents[1].works();
    app.agent_event(0, AgentEvent::JobEnded);
    app.commands.waited = Some(std::time::Instant::now() - RESTART_WAIT - std::time::Duration::from_secs(1));
    app.restart_if_idle();
    assert_eq!((wakes.load(SeqCst), app.waiting, app.agents[0].jobs_due), (3, false, false));
}
