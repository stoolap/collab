use super::*;

#[test]
fn escape_clears_the_selection_before_it_closes_a_panel() {
    use crossterm::event::MouseButton::Left;
    let mut app = app();
    app.tern = false;
    app.panel = Some((Panel::Keys, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(10, 1)).unwrap();
    let stream = app.layout.stream_selection.get_mut();
    let region = app.layout.overlay_selection.get_mut().next();
    term.draw(|f| {
        let area = f.area();
        let range = selection::Range { id: Some((1, 0)), left: 0, right: 6, join: crate::text::LineBreak::Hard };
        stream.draw(f, area, vec![Line::raw("hidden")], &[range]);
        region.draw(f, area, vec![Line::raw("abcdef")], &[range]);
    })
    .unwrap();
    for (kind, column) in [(MouseEventKind::Down(Left), 0), (MouseEventKind::Drag(Left), 2), (MouseEventKind::Up(Left), 2)] {
        app.handle_drawn(mouse_input(MouseEvent { kind, column, row: 0, modifiers: event::KeyModifiers::NONE }));
    }
    let mut terminal = Vec::new();
    app.write_selection(&mut terminal);
    assert_eq!(terminal, b"\x1b]52;c;YWJj\x1b\\");
    terminal.clear();
    app.handle(Ev::Key(KeyEvent::from(KeyCode::Esc)));
    app.write_selection(&mut terminal);
    assert!(terminal.is_empty());
    assert!(app.layout.overlay_selection.borrow().text().is_none());
    assert!(app.panel.is_some());
    app.handle(Ev::Key(KeyEvent::from(KeyCode::Esc)));
    assert!(app.panel.is_none());
}
use crossterm::event::MouseButton;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const BUSY: &str = "Use /stop to stop members. Press Ctrl+D to exit.";
const IDLE: &str = "Press Ctrl+D to exit.";

fn ctrl_c(app: &mut App) {
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
}

fn press(app: &mut App, code: KeyCode) {
    app.handle(Ev::Key(KeyEvent::from(code)));
}

#[test]
fn ctrl_c_explains_without_stopping_and_the_next_key_still_works() {
    let mut app = app();
    ctrl_c(&mut app);
    assert_eq!(app.terminal_hint, Some(IDLE));
    app.agents[0].status = Status::Working;
    ctrl_c(&mut app);
    assert_eq!(app.terminal_hint, Some(BUSY));
    assert!(!app.quit && !app.close_screen.confirming && !app.agents[0].stopped);
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(app.input.text(), "x");
    assert!(app.terminal_hint.is_none());
    ctrl_c(&mut app);
    assert_eq!(app.terminal_hint, Some("Use /stop to stop members. Clear the draft, then press Ctrl+D to exit."));
    let mut term = Terminal::new(TestBackend::new(32, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    assert!(buffer_text(term.backend().buffer(), false).contains("Use /stop to stop members."));
    app.input.set("/stop".into());
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.panel, Some((Panel::MemberCommand, _))));
    assert!(app.terminal_hint.is_none());
}

#[test]
fn key_in_history_clears_the_hint_without_hiding_the_recalled_post() {
    let mut app = app();
    app.sent.push("earlier".into());
    ctrl_c(&mut app);
    press(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), "earlier");
    assert!(app.terminal_hint.is_none());
}

#[test]
fn escape_only_explains_when_busy_and_it_has_no_other_action() {
    let mut app = app();
    press(&mut app, KeyCode::Esc);
    assert!(app.terminal_hint.is_none());

    app.agents[0].status = Status::Working;
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.terminal_hint, Some(BUSY));
    app.panel = Some((Panel::Tasks, 0));
    press(&mut app, KeyCode::Esc);
    assert!(app.panel.is_none() && app.terminal_hint.is_none());

    app.input.set("draft".into());
    app.lift.set(1);
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.lift.get(), 0);
    assert_eq!(app.input.text(), "draft");
    assert!(app.terminal_hint.is_none());
    press(&mut app, KeyCode::Esc);
    assert!(app.input.is_empty() && app.terminal_hint.is_none());
}

#[test]
fn permission_and_poll_keep_their_keys() {
    let mut app = app();
    app.agents[0].status = Status::Working;
    app.opts.permission_mode = Some("default".into());
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "echo test"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    assert_eq!(app.asks.len(), 1);
    ctrl_c(&mut app);
    assert_eq!(app.asks.len(), 1);
    assert!(app.terminal_hint.is_none());

    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let mut escape = |app: &mut App| {
        let shown = Instant::now();
        term.draw(|f| app.draw_at(f, shown)).unwrap();
        app.key_at(KeyEvent::from(KeyCode::Esc), shown + Duration::from_millis(300));
        assert!(app.terminal_hint.is_none());
    };
    escape(&mut app);
    assert!(app.asks.is_empty());

    app.submit("/poll Which? | This | That");
    assert!(app.ballot().is_some());
    escape(&mut app);
    assert!(app.ballot().is_none());
}

#[test]
fn tern_has_no_terminal_hints() {
    let mut app = app();
    app.tern = true;
    app.agents[0].status = Status::Working;
    ctrl_c(&mut app);
    press(&mut app, KeyCode::Esc);
    assert!(app.terminal_hint.is_none() && !app.agents[0].stopped && !app.quit);
}

#[test]
fn input_reader_sends_left_gestures_and_wheel() {
    use event::KeyModifiers;
    let mouse = |kind, modifiers| TermEvent::Mouse(MouseEvent { kind, column: 3, row: 2, modifiers });
    let left = MouseEventKind::Drag(MouseButton::Left);
    let plain = KeyModifiers::NONE;
    let mut input = [
        mouse(MouseEventKind::Down(MouseButton::Left), plain),
        mouse(MouseEventKind::Drag(MouseButton::Right), plain),
        mouse(left, plain),
        mouse(left, KeyModifiers::SHIFT),
        mouse(MouseEventKind::Up(MouseButton::Left), plain),
        mouse(MouseEventKind::ScrollUp, plain),
        mouse(MouseEventKind::ScrollDown, plain),
        TermEvent::Resize(80, 25),
    ]
    .into_iter();
    let (tx, rx) = mpsc::channel();
    terminal_input::read_keys_using(tx, move || input.next().ok_or(io::Error::other("end"))).unwrap();
    let events: Vec<_> = rx.into_iter().collect();
    assert!(matches!(
        events.as_slice(),
        [
            Ev::Mouse(Pointer { phase: PointerPhase::Down, column: 3, row: 2, .. }),
            Ev::Mouse(Pointer { phase: PointerPhase::Drag, modifiers: 0, .. }),
            Ev::Mouse(Pointer { phase: PointerPhase::Drag, modifiers: shifted, .. }),
            Ev::Mouse(Pointer { phase: PointerPhase::Up, .. }),
            Ev::Mouse(Pointer { phase: PointerPhase::Scroll(-1), column: 3, row: 2, .. }),
            Ev::Mouse(Pointer { phase: PointerPhase::Scroll(1), column: 3, row: 2, .. }),
            Ev::TerminalResize,
            Ev::KeyReadFailed(_)
        ] if *shifted == KeyModifiers::SHIFT.bits()
    ));
}

#[test]
fn a_drag_does_not_click_but_releasing_inside_the_same_button_does() {
    use tsp::Msg::Keys;
    let mut app = app();
    let hit = |y, target| (Rect::new(3, y, 8, 1), target);
    let mouse = |kind, column| mouse_input(MouseEvent { kind, column, row: 2, modifiers: event::KeyModifiers::NONE });
    let down = MouseEventKind::Down(MouseButton::Left);
    let drag = MouseEventKind::Drag(MouseButton::Left);
    let up = MouseEventKind::Up(MouseButton::Left);

    *app.layout.hits.borrow_mut() = vec![hit(2, Keys)];
    assert!(!app.handle_drawn(mouse(down, 3)));
    assert!(!app.handle_drawn(mouse(drag, 4)));
    assert!(!app.handle_drawn(mouse(up, 4)));
    assert!(app.panel.is_none());
    assert!(!app.handle_drawn(mouse(down, 3)));
    assert!(app.handle_drawn(mouse(up, 4)));
    assert!(matches!(app.panel, Some((Panel::Keys, _))));
}

#[test]
fn release_answers_the_pressed_permission_not_the_one_that_moved_under_it() {
    use tsp::Msg::Answer;
    let mut app = app();
    app.agents[0].status = Status::Working;
    app.opts.permission_mode = Some("default".into());
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "echo test"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let ix = app.asks[0];
    let serial = app.ask_serial().unwrap();
    let old = Rect::new(3, 2, 8, 1);
    let moved = Rect::new(3, 3, 8, 1);
    let press = MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: 3, row: 2, modifiers: event::KeyModifiers::NONE };
    let release = MouseEvent { kind: MouseEventKind::Up(MouseButton::Left), ..press };
    *app.layout.hits.borrow_mut() = vec![(old, Answer(serial, true, false))];
    assert!(!app.handle_drawn(mouse_input(press)));
    *app.layout.hits.borrow_mut() = vec![(old, Answer(serial, false, false))];
    assert!(!app.handle_drawn(mouse_input(release)));
    assert_eq!(app.ask_serial(), Some(serial));

    *app.layout.hits.borrow_mut() = vec![(old, Answer(serial, true, false))];
    assert!(!app.handle_drawn(mouse_input(press)));
    *app.layout.hits.borrow_mut() = vec![(old, Answer(serial, false, false)), (moved, Answer(serial, true, false))];
    assert!(app.handle_drawn(mouse_input(release)));
    assert!(app.asks.is_empty());
    assert!(matches!(app.entries[ix].kind, Kind::Ask(AskState::Allowed)));
}
