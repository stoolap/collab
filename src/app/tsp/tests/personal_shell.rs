use super::*;

#[test]
fn shell_prefix_is_only_advertised_to_the_web_composer() {
    let mut app = app();
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    assert!(!dock(&app).contains("shellPrefix"));
    app.surface.browser = true;
    assert!(dock(&app).contains(r#""shellPrefix":"$ ""#));
    app.searching = Some(String::new());
    assert!(!dock(&app).contains("shellPrefix"));
}

#[test]
fn terminal_personal_shell_keeps_the_draft_and_scrolls_only_its_bounded_output() {
    use crate::app::key::{KeyCode, KeyEvent, KeyModifiers};
    use crate::app::{Ev, Pointer, PointerPhase};
    use ratatui::{Terminal, backend::TestBackend};

    let mut app = TerminalApp::offline(&["ann"]);
    app.shell("seq 500");
    let ix = app.latest_shell.unwrap();
    let text = (1..=500).map(|n| format!("\u{1b}[31moutput row {n}\u{1b}[0m")).collect::<Vec<_>>().join("\n");
    for _ in 0..10 {
        app.entry("ann", Some(0), Kind::Text, "A later stream row".into(), String::new());
    }
    app.input.set("a draft".into());
    let mut term = Terminal::new(TestBackend::new(82, 24)).unwrap();
    let draw = |term: &mut Terminal<TestBackend>, app: &TerminalApp| {
        term.draw(|f| app.draw(f)).unwrap();
        crate::tui::buffer_text(term.backend().buffer(), false)
    };
    let close_at =
        |app: &TerminalApp| app.layout.hits.borrow().iter().find(|(_, m)| matches!(m, Msg::ClosePersonalShell(_))).map(|(rect, _)| (rect.x + 2, rect.y));
    assert!(draw(&mut term, &app).contains("Running"));
    let cursor = term.get_cursor_position().unwrap();
    app.tool_ended(ix, false, &text);
    let tail = draw(&mut term, &app);
    assert!(tail.contains("Exit 0") && tail.contains("output row 500") && !tail.contains("[31m"), "{tail}");
    assert_eq!(term.get_cursor_position().unwrap(), cursor);
    assert_eq!(tail.lines().filter(|line| line.contains("output row")).count(), 7, "{tail}");
    let (column, row) = close_at(&app).unwrap();
    app.handle_drawn(Ev::Mouse(Pointer { phase: PointerPhase::Scroll(-1), column, row: row + 1, modifiers: 0 }));
    let up = draw(&mut term, &app);
    assert!(up.contains("output row 497") && !up.contains("output row 500"));
    assert_eq!(app.lift.get(), 0);
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT)));
    assert!(draw(&mut term, &app).contains("output row 500"));

    app.detail = Some((ix, 0));
    assert!(draw(&mut term, &app).contains("result") && close_at(&app).is_none());
    app.handle(Ev::Key(KeyCode::Esc.into()));
    assert!(draw(&mut term, &app).contains("output row 500"));
    app.handle(Ev::Key(KeyCode::Esc.into()));
    draw(&mut term, &app);
    assert!(close_at(&app).is_none());
    assert_eq!(app.input.text(), "a draft");

    app.shell("exit 7");
    let ix = app.latest_shell.unwrap();
    app.tool_ended(ix, true, "Exit code 7\nfailed output");
    let failed = draw(&mut term, &app);
    assert!(failed.contains("Exit 7") && failed.contains("failed output"));

    app.input.clear();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "permit".into(),
            tool: "Read".into(),
            input: serde_json::json!({"file_path": "notes.txt"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    term.draw(|f| app.draw_at(f, Instant::now() - Duration::from_secs(1))).unwrap();
    assert_eq!(app.asks.len(), 1);
    assert!(close_at(&app).is_none());
    app.handle(Ev::Key(KeyCode::Esc.into()));
    assert!(app.asks.is_empty());
    app.input.set("a draft".into());
    assert!(draw(&mut term, &app).contains("Exit 7"));

    let (column, row) = close_at(&app).unwrap();
    app.click(ratatui::layout::Position::new(column, row));
    draw(&mut term, &app);
    assert!(close_at(&app).is_none());
    assert_eq!(app.input.text(), "a draft");
}

#[test]
fn personal_shell_history_breaks_the_work_fold_and_restores_without_a_latest_command() {
    let mut app = App::offline(&["ann", "bob"]);
    app.entry("ann", Some(0), Kind::Tool(ToolState::Ok), "Bash member command".into(), String::new());
    app.shell("printf output");
    let ix = app.latest_shell.unwrap();
    app.tool_ended(ix, false, "the shell result");
    app.entry("bob", Some(1), Kind::Tool(ToolState::Ok), "Read the next file".into(), String::new());
    let check = |app: &mut App| {
        let serial = app.entries.iter().find(|entry| app.is_personal_shell(entry)).unwrap().serial;
        app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
        let now = Instant::now();
        for browser in [false, true] {
            app.surface.browser = browser;
            let view = if browser { app.view_for_web(None, now, &[]) } else { app.view_for_tern(None, now) };
            let main = view.regions()[0].unwrap();
            let history =
                main.child_nodes().iter().find(|node| node.props().get("role").is_some_and(|role| role == screen_role!(browser, "shell.history"))).unwrap();
            let card = history.to_json().to_string();
            assert!(card.contains("the shell result") && !card.contains("member command") && !card.contains("the next file"), "{card}");
        }
    };
    check(&mut app);
    app.keep().unwrap();
    let new_data = app.paths.data.clone();
    let mut reopened = App::offline(&["ann", "bob"]);
    reopened.paths.data = new_data;
    assert!(reopened.restore());
    assert!(reopened.latest_shell.is_none());
    check(&mut reopened);
}

#[test]
fn personal_shell_latest_survives_trim_and_an_older_command_finishing() {
    let mut app = app();
    app.shell("older command");
    let older = app.latest_shell.unwrap();
    app.tools.insert("$ 10".into(), older);
    app.shell("newest command");
    let latest = app.latest_shell.unwrap();
    let serial = app.entries[latest].serial;
    app.tools.insert("$ 11".into(), latest);
    app.handle(super::super::super::Ev::Shell("$ 11".into(), true, "new result".into()));
    app.handle(super::super::super::Ev::Shell("$ 10".into(), false, "Exit code 1\nold result".into()));
    assert_eq!(app.latest_shell, Some(latest));
    for _ in 0..super::super::super::MAX_ENTRIES {
        app.entry("ann", None, Kind::Info, "Later row".into(), String::new());
    }
    let entry = &app.entries[app.latest_shell.unwrap()];
    assert_eq!(entry.serial, serial);
    assert!(entry.detail.ends_with("new result"));
    app.drop_oldest(app.entries.len());
    assert!(app.latest_shell.is_none());
}

#[test]
fn personal_shell_dock_keeps_draft_and_dismisses_only_on_its_own_screen() {
    let mut app = app();
    app.tern = true;
    app.shell("printf 'one\ntwo'");
    let now = Instant::now();
    let ix = app.latest_shell.unwrap();
    let serial = app.entries[ix].serial;
    assert!(app.personal_shell_result(now).unwrap().running);
    app.tool_ended(ix, true, "Exit code 9\n<em>two</em>\n");
    let result = app.personal_shell_result(now).unwrap();
    assert_eq!((&*result.command, &*result.status, result.output), ("printf 'one\ntwo'", "Exit 9", "<em>two</em>\n"));
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    assert!(dock(&app).contains("omp.shell.result"));
    app.input.set("keep this draft".into());
    app.on_msg(Msg::Keys);
    app.tern_key(KeyCode::Esc.into());
    assert!(dock(&app).contains("omp.shell.result"));
    app.tern_key(KeyCode::Esc.into());
    assert!(!dock(&app).contains("omp.shell.result"));
    assert_eq!(app.input.text(), "keep this draft");

    let local = std::mem::take(&mut app.surface.screen);
    app.surface.browser = true;
    let web = |app: &App| app.view_for_web(None, now, &[]).regions()[1].unwrap().to_json().to_string();
    assert!(web(&app).contains("collab.view.shell.result"));
    app.on_msg(Msg::ClosePersonalShell(serial));
    assert!(!web(&app).contains("collab.view.shell.result"));
    app.shell("another command");
    app.on_msg(Msg::ClosePersonalShell(serial));
    assert!(web(&app).contains("another command"));
    app.surface.screen = local;
    assert!(dock(&app).contains("another command"));
}

#[test]
fn personal_shell_dock_draws_only_a_failed_end_in_the_error_tone() {
    for (end, status) in [
        (None, "Running"),
        (Some((false, "error\n")), "Exit 0"),
        (Some((true, "Exit code 1\n")), "Exit 1"),
        (Some((true, "stopped\n")), "Stopped"),
        (Some((true, "could not run sh: gone")), "Failed"),
    ] {
        let mut app = app();
        app.shell("true");
        if let Some((failed, result)) = end {
            app.tool_ended(app.latest_shell.unwrap(), failed, result);
        }
        for web in [false, true] {
            let dock = app.shell_dock(Instant::now(), web).unwrap().to_json().to_string();
            assert!(dock.contains(status), "{dock}");
            let toned = dock.contains(&format!(r#"{{"t":"{status}","s":"error"}}"#));
            assert_eq!((toned, dock.contains(r#""s":"error""#)), (end.is_some_and(|(failed, _)| failed), toned), "{dock}");
        }
    }
}

#[test]
fn personal_shell_result_is_the_composers_first_child_on_every_surface() {
    let mut app = app();
    app.shell("printf report");
    let now = Instant::now();
    for (browser, web) in [(false, false), (true, false), (true, true)] {
        app.surface.browser = browser;
        let view = if web { app.view_for_web(None, now, &[]) } else { app.view_for_tern(None, now) };
        let dock = view.regions()[1].unwrap().to_json();
        let rows = dock["c"].as_array().unwrap();
        let result = screen_role!(browser, "shell.result");
        assert!(rows.iter().all(|row| row["p"]["role"] != result), "{dock}");
        let composer = rows.iter().find(|row| row["p"]["role"] == screen_role!(browser, "editor")).unwrap();
        assert_eq!(composer["c"][0]["p"]["role"], result, "{dock}");
    }
}

#[test]
fn personal_shell_stop_only_ends_the_command_named_by_the_latest_dock() {
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.shell("sleep 30");
    let old = app.personal_shell_result(Instant::now()).unwrap().serial;
    let pid = app.shells[0];
    app.shell("sleep 30");
    let latest = app.personal_shell_result(Instant::now()).unwrap().serial;
    let latest_id = format!("$ {}", app.shells[1]);
    app.on_msg(Msg::StopPersonalShell(old));
    let stale_was_ignored = app.commands.stopped.is_empty();
    app.on_msg(Msg::StopPersonalShell(latest));
    let scoped = app.commands.stopped.len() == 1 && app.commands.stopped.contains(&latest_id);
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let stopped_latest = matches!(&ev, Ev::Shell(id, _, _) if id == &latest_id);
    app.handle(ev);
    let old_remained = app.shells == [pid];
    app.stop_shells();
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert!(stale_was_ignored && scoped && stopped_latest && old_remained);
    assert!(app.shells.is_empty());
    assert_eq!(app.personal_shell_result(Instant::now()).unwrap().status, "Stopped");
}
