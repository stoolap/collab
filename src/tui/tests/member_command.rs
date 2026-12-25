use super::*;

fn press(app: &mut App, key: KeyCode) {
    app.handle(Ev::Key(KeyEvent::from(key)));
}

fn enter(app: &mut App, draft: &str) {
    app.input.set(draft.to_owned());
    press(app, KeyCode::Enter);
}

fn screen(app: &App) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|frame| app.draw(frame)).unwrap();
    buffer_text(term.backend().buffer(), false)
}

fn busy() -> App {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    for a in &mut app.agents[..2] {
        a.run_on(Box::new(Suggests(Default::default())));
        a.status = Status::Working;
    }
    app
}

#[test]
fn stop_picker_runs_only_the_chosen_target() {
    for (down, expected) in [(0, [true, false]), (1, [false, true]), (2, [true, true])] {
        let mut app = busy();
        enter(&mut app, "/stop");
        assert_eq!(app.panel.map(|(_, at)| at), Some(0));
        assert!(!app.agents.iter().any(|a| a.stopped));
        let text = screen(&app);
        for row in ["Stop a member", "❯ @alice", "@bob", "@all", "└ ↑↓  Pick    Enter  Stop    Esc  Close ─"] {
            assert!(text.contains(row), "{text}");
        }
        assert!(!text.lines().any(|line| line.contains("@carol") && line.contains('│')), "{text}");
        for _ in 0..down {
            press(&mut app, KeyCode::Down);
        }
        press(&mut app, KeyCode::Enter);
        assert!(app.panel.is_none());
        assert_eq!([app.agents[0].stopped, app.agents[1].stopped], expected);
    }
}

#[test]
fn stop_picker_does_not_retarget_when_the_chosen_member_finishes() {
    let mut app = busy();
    enter(&mut app, "/stop");
    app.agents[0].status = Status::Idle;
    assert!(screen(&app).contains("❯ @alice"));
    press(&mut app, KeyCode::Enter);
    assert!(!app.agents.iter().any(|a| a.stopped));
    assert!(screen(&app).contains("@alice is not working. No member stopped."));
    enter(&mut app, "/stop");
    press(&mut app, KeyCode::Esc);
    assert!(!app.agents[1].stopped);
    assert!(app.panel.is_none());
}

#[test]
fn stop_picker_keeps_enter_away_from_a_pending_poll() {
    let mut app = busy();
    enter(&mut app, "/stop");
    app.submit("/poll Which? | This | That");
    let _ = screen(&app);
    press(&mut app, KeyCode::Enter);
    assert!(app.agents[0].stopped);
    assert!(screen(&app).contains("Which?"));
    assert!(app.voting().is_none());
}

#[test]
fn stop_picker_keeps_enter_away_from_a_pending_permission() {
    let mut app = busy();
    app.opts.permission_mode = Some("default".into());
    enter(&mut app, "/stop");
    app.agent_event(
        1,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "echo test"}),
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    assert_eq!(app.asks.len(), 1);
    let _ = screen(&app);
    press(&mut app, KeyCode::Enter);
    assert!(app.agents[0].stopped);
    assert_eq!(app.asks.len(), 1);
    assert!(screen(&app).contains("echo test"));
}

#[test]
fn stop_picker_keeps_enter_away_from_a_pending_question() {
    let mut app = TerminalApp::new(preview::staged("question").unwrap());
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    app.agents[0].status = Status::Working;
    app.submit("/stop");
    let id = app.questions[0].id;
    let _ = screen(&app);
    press(&mut app, KeyCode::Enter);
    assert!(app.agents[0].stopped);
    app.refresh_questions();
    assert_eq!(app.terminal_question().map(|q| q.id), Some(id));
}

#[test]
fn bare_commands_open_a_picker_only_when_it_has_a_target() {
    let mut app = App::offline(&["alice"]);
    for (command, text) in [
        ("/stop", "No members are working."),
        ("/compact", "No members can compact a conversation."),
        ("/rewind", "No members have messages they can rewind to."),
    ] {
        enter(&mut app, command);
        assert!(app.input.is_empty());
        assert!(app.panel.is_none());
        assert!(screen(&app).contains(text));
    }
    enter(&mut app, "/model");
    assert!(matches!(app.panel, Some((Panel::Members, _))));
}

#[test]
fn a_command_missing_a_member_or_role_keeps_its_draft() {
    for tern in [false, true] {
        let mut app = App::offline(&["alice"]);
        app.tern = tern;
        for draft in ["/stop all", "/stop alice", "/compact   alice", "/kill", "/effort", "/fast", "/ultrafast", "/role @alice", "/btw @alice"] {
            app.input.set(draft.into());
            app.submit_input(false);
            assert_eq!(app.input.text(), draft);
            assert!(app.panel.is_none());
            assert!(!app.agents[0].removed);
        }
    }
}

#[test]
fn compact_and_rewind_use_the_chosen_member_and_keep_rewind_confirmation() {
    let mut app = busy();
    enter(&mut app, "/compact");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.sent.last().map(String::as_str), Some("/compact @bob"));
    assert!(app.panel.is_none());

    app.agents[1].turns.push(agents::Turn { at: "12:00".into(), text: "second request".into(), seen: 0, uuid: "u1".into() });
    enter(&mut app, "/rewind");
    assert!(screen(&app).contains("❯ @bob"));
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.panel, Some((Panel::Rewind(1), 0))));
    assert_eq!(app.agents[1].turns.len(), 1);
    assert!(app.rewind_ask.is_none());
}
