use super::*;
use crate::app::staged;

/// `scene` with `panel` open over it.
fn over(scene: &str, panel: Option<Panel>) -> App {
    let mut app = App::new(staged(scene).unwrap());
    if let Some(panel) = panel {
        app.asks.clear();
        app.panel = Some((panel, 0));
    }
    app
}

/// Drawn twice: the second frame knows the sizes the first one measured.
fn drawn(app: &App, w: u16, h: u16) -> ratatui::Terminal<ratatui::backend::TestBackend> {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    for _ in 0..2 {
        term.draw(|f| app.draw(f)).unwrap();
    }
    term
}

/// A plan open for its answer: `waiting` for the person, or only read.
fn plan(waiting: bool, note: Option<&str>) -> App {
    let mut app = over("group", None);
    app.asks.clear();
    let entry = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] @robin the lexer".into(), "the lexer".into());
    app.entries[entry].post = 70;
    app.review.formal_plans.insert(70, waiting);
    app.review.cancellable_plans.insert(70);
    app.open_plan(entry);
    if let Some(note) = note {
        app.note_at(0);
        app.input.set(note.into());
    }
    app
}

fn diff(task: Option<i64>, noting: bool) -> App {
    let mut app = over("group", Some(Panel::Diff));
    app.diff = Some((task, "task 1".into(), vec![("a.rs".into(), "@@ -1 +1 @@\n-a\n+b\n".into(), "+1 −1".into())], 0));
    if noting {
        app.note_on(1);
    }
    app
}

fn command(text: &str) -> App {
    let mut app = over("group", None);
    app.asks.clear();
    app.input.clear();
    app.submit(text);
    app
}

fn with(mut app: App, change: impl FnOnce(&mut App)) -> App {
    change(&mut app);
    app
}

#[test]
fn every_window_has_its_key_line_whole_in_its_lower_edge() {
    let rewind = |ask: bool| {
        with(over("group", Some(Panel::Rewind(0))), |app| {
            app.agents[0].turns.push(crate::agents::Turn { at: "12:00".into(), text: "Read the lexer".into(), seen: 0, uuid: String::new() });
            if ask {
                app.on_msg(tsp::Msg::RewindAsk("0".into()));
            }
        })
    };
    let windows: Vec<(&str, App, &str)> = vec![
        ("help", over("help", None), "↑↓  Scroll    Esc  Close"),
        ("usage", over("spend", None), "↑↓  Scroll    ←→  Show details    Enter  Hide details    Click  Filter chart    Esc  Close"),
        ("tasks", over("tasks", None), "↑↓  Scroll    Esc  Close"),
        ("messages", over("messages", None), "↑↓  Pick    Enter  Open    Esc  Close"),
        ("message", over("message", None), "Ctrl+G  Show in stream    PgUp/PgDn  Scroll    Esc  Back"),
        ("tape", over("tape", None), "Click  Open a member's stream    Esc  Close"),
        ("members", over("members", None), "Tab  Member    ↑↓  Model    Enter  Use this model    ←→  Effort    r  Role    Esc  Close"),
        ("model", over("group", Some(Panel::Model(0))), "↑↓  Pick    Enter  Use this model    Esc  Close"),
        ("effort", over("group", Some(Panel::Effort(0))), "↑↓  Pick    Enter  Use this effort    Esc  Close"),
        ("rewind", rewind(false), "↑↓  Pick    Enter  Rewind    Esc  Close"),
        ("rewind, asked", rewind(true), "Enter  Rewind    Esc  Keep"),
        ("copy", over("group", Some(Panel::Copy)), "↑↓  Pick    Enter  Copy    PgUp/PgDn  Scroll    Esc  Close"),
        ("context", over("group", Some(Panel::Context)), "↑↓  Pick    Enter  Ask again    Esc  Close"),
        ("branches", over("group", Some(Panel::Branch)), "↑↓  Pick    PgUp/PgDn  Scroll    Esc  Close"),
        ("a member's sheet", over("group", Some(Panel::Member(0))), "↑↓/PgUp/PgDn  Scroll    Esc  Close"),
        ("an entry", with(over("group", None), |app| app.detail = Some((0, 0))), "Esc  Close"),
        ("close", with(over("group", None), |app| app.close_screen.confirming = true), "Ctrl+D  Close Collab    Esc  Cancel"),
        ("stop", command("/stop"), "↑↓  Pick    Enter  Stop    Esc  Close"),
        ("compact", command("/compact"), "↑↓  Pick    Enter  Compact    Esc  Close"),
        ("diff", diff(None, false), "←→  File    ↑↓  Scroll    Esc  Close"),
        ("task diff", diff(Some(1), false), "←→  File    ↑↓  Line    Enter  Add note    a  Approve    b  Send back    Esc  Close"),
        ("task diff, a note", diff(Some(1), true), "Enter  Add note    Esc  Cancel"),
        ("plan", plan(true, None), "↑↓  Line    Enter  Add note    a  Approve    b  Send back    c  Cancel plan    Esc  Close"),
        ("plan, a note", plan(true, Some("why")), "Enter  Add note    Esc  Cancel"),
        ("plan, sent back", with(plan(true, None), |app| app.plan_verdict(false)), "Enter  Send back    Esc  Cancel"),
        ("plan, cancelled", with(plan(true, None), |app| app.review.cancel_plan = Some(70)), "Enter  Cancel plan    Esc  Keep plan"),
        ("question", over("question", None), "Enter  Choose    s  Send    ←→  Question    ↑↓  Pick    Esc  Dismiss"),
        (
            "question, Other",
            with(over("question", None), |app| {
                let id = app.questions[0].id;
                app.on_msg(tsp::Msg::Question(id, 0, crate::app::question::Action::EditOther));
            }),
            "Enter  Save    Esc  Cancel",
        ),
    ];
    for (name, app, keys) in windows {
        let term = drawn(&app, 100, 30);
        let text = buffer_text(term.backend().buffer(), false);
        assert!(text.contains(&format!("└ {keys} ")), "{name}: {keys}\n{text}");
        // the upper edge has the title alone, and both end in their corner
        let top = text.lines().find(|l| l.contains('┌')).unwrap();
        assert!(!top.contains("Esc") && !top.contains("↑↓") && top.trim_end().ends_with("─┐"), "{name}\n{text}");
        assert!(text.lines().any(|l| l.contains(keys) && l.trim_end().ends_with('┘')), "{name}\n{text}");
        // the name is no weaker than the keys
        let buffer = term.backend().buffer();
        let corner = buffer.content.iter().position(|c| c.symbol() == "┌").unwrap();
        assert!(buffer.content[corner + 2].modifier.contains(Modifier::BOLD), "{name}\n{text}");
    }
}

#[test]
fn the_cancel_plan_question_is_as_tall_as_its_sentence_and_off_its_frame() {
    let app = with(plan(true, None), |app| app.review.cancel_plan = Some(70));
    for (w, rows) in [(100, 1), (44, 2)] {
        let text = buffer_text(drawn(&app, w, 30).backend().buffer(), false);
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let top = lines.iter().position(|l| l.starts_with('┌')).unwrap();
        let bottom = lines.iter().position(|l| l.starts_with('└')).unwrap();
        assert_eq!(bottom - top - 1, rows, "{text}");
        assert!(lines[top + 1].starts_with("│ @bob will not"), "{text}");
        assert!(lines[bottom].contains("Esc  Keep plan"), "{text}");
    }
}

#[test]
fn a_question_names_its_scroll_key_only_where_its_content_scrolls() {
    let app = with(over("question", None), |app| app.questions[0].questions.truncate(1));
    let shown = |height| buffer_text(drawn(&app, 100, height).backend().buffer(), false);
    assert!(shown(30).contains("└ Enter  Choose    s  Send    ↑↓  Pick    Esc  Dismiss "), "{}", shown(30));
    assert!(shown(8).contains("└ Enter  Choose    s  Send    ↑↓  Pick    PgDn  Scroll    Esc  Dismiss "), "{}", shown(8));
    // its buttons have the names of its keys
    assert!(shown(30).contains("Send  Dismiss"), "{}", shown(30));
}

#[test]
fn an_empty_list_says_so_and_names_no_key_that_does_nothing() {
    let none = |panel| with(App::offline(&[]), |app| app.panel = Some((panel, 0)));
    let sessions = |read: bool| {
        with(none(Panel::Sessions), |app| {
            let mut pick = crate::app::claude_sessions::tests::made_up();
            pick.rows = read.then(Vec::new);
            app.session_pick = Some(pick);
        })
    };
    let no_diff = |task| with(diff(task, false), |app| app.diff.as_mut().unwrap().2.clear());
    let windows = [
        ("members", none(Panel::Members), "No members yet", "Esc  Close"),
        ("context", none(Panel::Context), "No members yet", "Esc  Close"),
        ("sessions", sessions(true), "No sessions yet", "Esc  Close"),
        ("sessions, not read", sessions(false), "Reading this folder's Claude Code sessions…", "Esc  Close"),
        ("rewind", over("group", Some(Panel::Rewind(0))), "No messages yet", "Esc  Close"),
        ("copy", none(Panel::Copy), "Nothing to copy yet", "Esc  Close"),
        ("tasks", none(Panel::Tasks), "No open tasks", "Esc  Close"),
        ("messages", none(Panel::Inbox), "Nothing for you yet", "Esc  Close"),
        ("branches", none(Panel::Branch), "No branch history yet", "Esc  Close"),
        ("tape", with(App::offline(&[]), |app| app.tape = true), "Nothing ran yet", "Esc  Close"),
        // a review is given with no file changed too, as on the Web
        ("task diff", no_diff(Some(1)), "No change against the main checkout", "a  Approve    b  Send back    Esc  Close"),
        ("commit", no_diff(None), "No change against the main checkout", "Esc  Close"),
    ];
    for (name, app, text, keys) in windows {
        let shown = buffer_text(drawn(&app, 100, 30).backend().buffer(), false);
        let inside: Vec<&str> = shown.lines().filter_map(|l| l.trim().strip_prefix('│')?.strip_suffix('│')).map(str::trim).filter(|l| !l.is_empty()).collect();
        assert_eq!(inside, [text], "{name}\n{shown}");
        assert!(shown.contains(&format!("└ {keys} ─")), "{name}\n{shown}");
    }
}

#[test]
fn members_with_no_member_stays_open_until_its_keys_close_it() {
    let mut app = with(App::offline(&[]), |app| app.panel = Some((Panel::Members, 0)));
    for key in [KeyCode::Up, KeyCode::Enter, KeyCode::Tab, KeyCode::Char('r')] {
        app.key_at(KeyEvent::from(key), Instant::now());
        assert!(app.panel.is_some(), "{key:?}");
    }
    app.key_at(KeyEvent::from(KeyCode::Esc), Instant::now());
    assert!(app.panel.is_none());
}

#[test]
fn an_opened_call_shows_its_fields() {
    let mut app = over("group", None);
    app.asks.clear();
    let input = serde_json::json!({"command": "git status --short", "description": "Show the changed files", "timeout": 120000});
    app.agent_event(0, AgentEvent::ToolUse { id: "status".into(), name: "Bash".into(), input });
    app.agent_event(0, AgentEvent::ToolResult { id: "status".into(), is_error: false, text: " M src/main.rs".into() });
    app.detail = Some((app.entries.len() - 1, 0));
    let shown = buffer_text(drawn(&app, 100, 30).backend().buffer(), false);
    for row in ["│command      git status --short ", "│description  Show the changed files ", "│timeout      120000 ", "│ M src/main.rs "] {
        assert!(shown.contains(row), "{row}\n{shown}");
    }
    assert!(!shown.contains(r#""command""#), "{shown}");
    // it names its scroll key only where the text does not fit
    assert!(shown.contains("└ Esc  Close ─"), "{shown}");
    let low = buffer_text(drawn(&app, 100, 9).backend().buffer(), false);
    assert!(low.contains("└ ↑↓  Scroll    Esc  Close ─"), "{low}");
}

#[test]
fn a_cut_row_of_a_window_ends_in_an_ellipsis() {
    let long = "Keep the saved report as it is and write the heading of the preview for every section";
    let app = with(over("group", Some(Panel::Rewind(0))), |app| {
        app.agents[0].turns.push(crate::agents::Turn { at: "12:00".into(), text: long.into(), seen: 0, uuid: String::new() });
    });
    let shown = buffer_text(drawn(&app, 100, 30).backend().buffer(), false);
    let row = shown.lines().find(|l| l.contains("12:00 Keep")).unwrap();
    assert!(row.split('│').nth(1).unwrap().ends_with('…'), "{shown}");

    let shorten = |spans: &[&str], w| {
        let mut line = Line::from(spans.iter().map(|s| Span::raw(s.to_string())).collect::<Vec<_>>());
        render::shorten(&mut line, w);
        line.to_string()
    };
    assert_eq!(shorten(&["one ", "two"], 7), "one two");
    assert_eq!(shorten(&["one ", "two"], 6), "one t…");
    assert_eq!(shorten(&["one ", "two"], 4), "one…");
    assert_eq!(shorten(&["one ", "two"], 5), "one …");
    // a wide character counts two; blanks past the edge are no text
    assert_eq!(shorten(&["界界"], 3), "界…");
    assert_eq!(shorten(&["one", "   "], 4), "one   ");
}
