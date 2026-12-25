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
        ("an entry", with(over("group", None), |app| app.detail = Some((0, 0))), "↑↓  Scroll    Esc  Close"),
        ("stop", command("/stop"), "↑↓  Pick    Enter  Stop    Esc  Close"),
        ("compact", command("/compact"), "↑↓  Pick    Enter  Compact    Esc  Close"),
        ("diff", diff(None, false), "←→  File    ↑↓  Scroll    Esc  Close"),
        ("task diff", diff(Some(1), false), "←→  File    ↑↓  Line    Enter  Add note    a  Approve    b  Send back    Esc  Close"),
        ("task diff, a note", diff(Some(1), true), "Enter  Add note    Esc  Cancel"),
        ("plan", plan(true, None), "↑↓  Line    Enter  Add note    a  Approve    b  Send back    c  Cancel plan    Esc  Close"),
        ("plan, a note", plan(true, Some("why")), "Enter  Add note    Esc  Cancel"),
        ("plan, sent back", with(plan(true, None), |app| app.plan_verdict(false)), "Enter  Send back    Esc  Cancel"),
        ("plan, cancelled", with(plan(true, None), |app| app.review.cancel_plan = Some(70)), "Enter  Cancel plan    Esc  Keep plan"),
        ("question", over("question", None), "Enter  Choose    s  Send    ←→  Question    ↑↓  Pick    Esc  Close"),
        (
            "question, Other",
            with(over("question", None), |app| {
                let id = app.questions[0].id;
                app.on_msg(tsp::Msg::Question(id, 0, crate::app::question::Action::EditOther));
            }),
            "Enter  Save    Esc  Back",
        ),
    ];
    for (name, app, keys) in windows {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        // the second frame knows the sizes the first one measured
        for _ in 0..2 {
            term.draw(|f| app.draw(f)).unwrap();
        }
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
fn a_question_names_its_scroll_key_only_where_its_content_scrolls() {
    let app = with(over("question", None), |app| app.questions[0].questions.truncate(1));
    let shown = |height| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, height)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    assert!(shown(30).contains("└ Enter  Choose    s  Send    ↑↓  Pick    Esc  Close "), "{}", shown(30));
    assert!(shown(8).contains("└ Enter  Choose    s  Send    ↑↓  Pick    PgDn  Scroll    Esc  Close "), "{}", shown(8));
}
