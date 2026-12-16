use super::*;
use crossterm::event::MouseEvent;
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
    assert!(preview::buffer_text(term.backend().buffer(), false).contains("Use /stop to stop members."));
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
    app.handle(Ev::FirstSelectionDrag);
    assert!(app.terminal_hint.is_none() && !app.agents[0].stopped && !app.quit);
}

#[test]
fn input_reader_sends_only_the_first_plain_left_drag_and_keeps_clicks_and_wheel() {
    let mouse = |kind, modifiers| TermEvent::Mouse(MouseEvent { kind, column: 3, row: 2, modifiers });
    let left = MouseEventKind::Drag(MouseButton::Left);
    let plain = KeyModifiers::NONE;
    let mut input = [
        mouse(left, KeyModifiers::SHIFT),
        mouse(left, KeyModifiers::ALT),
        mouse(MouseEventKind::Drag(MouseButton::Right), plain),
        mouse(MouseEventKind::Down(MouseButton::Left), plain),
        mouse(left, plain),
        mouse(left, plain),
        mouse(MouseEventKind::ScrollUp, plain),
        mouse(MouseEventKind::ScrollDown, plain),
    ]
    .into_iter();
    let (tx, rx) = mpsc::channel();
    startup::read_keys_using(tx, move || input.next().ok_or(io::Error::other("end"))).unwrap();
    let events: Vec<_> = rx.into_iter().collect();
    assert!(matches!(events.as_slice(), [Ev::Click(3, 2), Ev::FirstSelectionDrag, Ev::Scroll(-1), Ev::Scroll(1), Ev::KeyReadFailed(_)]));
    let mut app = app();
    app.handle(Ev::FirstSelectionDrag);
    assert!(app.terminal_hint.is_some_and(|text| text.contains("/copy")));
    press(&mut app, KeyCode::Char('x'));
    assert!(app.terminal_hint.is_none());
}

#[test]
fn selection_hint_uses_only_known_terminal_keys() {
    let hint = |env: &[(&str, &str)]| events::selection_hint(|key| env.iter().find(|(name, _)| *name == key).map(|(_, val)| (*val).into()));
    let fallback = "Use /copy to copy text.";
    let shift = "Hold Shift and drag to select text, or use /copy.";
    assert_eq!(hint(&[("TERM_PROGRAM", "iTerm.app")]), "Hold Option and drag to select text, or use /copy.");
    assert_eq!(hint(&[("TERM_PROGRAM", "Apple_Terminal")]), fallback);
    assert_eq!(hint(&[("TERM_PROGRAM", "kitty")]), shift);
    assert_eq!(hint(&[("TERM_PROGRAM", "tern"), ("KITTY_WINDOW_ID", "1")]), fallback);
    for key in ["WT_SESSION", "GNOME_TERMINAL_SCREEN", "KITTY_WINDOW_ID"] {
        assert_eq!(hint(&[(key, "id")]), shift);
    }
    for key in ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY", "TMUX", "STY"] {
        assert_eq!(hint(&[(key, "outer"), ("TERM_PROGRAM", "iTerm.app")]), fallback);
    }
    for term in ["tmux-256color", "screen-256color", "xterm-256color"] {
        assert_eq!(hint(&[("TERM", term), ("VTE_VERSION", "8000")]), fallback);
    }
}
