use super::*;
use crate::app::key::{KeyCode, KeyEvent, KeyModifiers};
use crate::app::tsp::Msg;
use crate::app::{Ev, Filter, Kind, Panel};
use crate::runtime::member::sign_in::Provider;

fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.handle(Ev::Key(KeyEvent::new(code, modifiers)));
}

fn ctrl(app: &mut App, c: char) {
    press(app, KeyCode::Char(c), KeyModifiers::CONTROL);
}

fn write(app: &mut App, text: &str) {
    text.chars().for_each(|c| press(app, KeyCode::Char(c), KeyModifiers::NONE));
}

fn undo(app: &mut App) -> (String, usize) {
    ctrl(app, 'z');
    (app.input.text().to_owned(), app.input.cursor())
}

fn redo(app: &mut App) -> (String, usize) {
    press(app, KeyCode::Char('z'), KeyModifiers::CONTROL | KeyModifiers::SHIFT);
    (app.input.text().to_owned(), app.input.cursor())
}

fn at(text: &str, cursor: usize) -> (String, usize) {
    (text.into(), cursor)
}

#[test]
fn a_word_and_its_space_are_a_step_and_a_new_edit_ends_redo() {
    let mut app = App::offline(&["ann"]);
    write(&mut app, "one two  üç");
    assert_eq!(undo(&mut app), at("one two  ", 9));
    assert_eq!(undo(&mut app), at("one ", 4));
    assert_eq!(redo(&mut app), at("one two  ", 9));
    assert_eq!(redo(&mut app), at("one two  üç", 13));
    assert_eq!(redo(&mut app), at("one two  üç", 13));
    undo(&mut app);
    write(&mut app, "x");
    assert_eq!(redo(&mut app), at("one two  x", 10));
    for left in ["one two  ", "one ", "", ""] {
        assert_eq!(undo(&mut app).0, left);
    }
}

#[test]
fn deletions_the_caret_and_a_new_line_part_the_steps() {
    let mut app = App::offline(&["ann"]);
    write(&mut app, "abcdef");
    for _ in 0..3 {
        press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    }
    assert_eq!(undo(&mut app), at("abcdef", 6));
    press(&mut app, KeyCode::Home, KeyModifiers::NONE);
    press(&mut app, KeyCode::Delete, KeyModifiers::NONE);
    press(&mut app, KeyCode::Delete, KeyModifiers::NONE);
    assert_eq!(app.input.text(), "cdef");
    assert_eq!(undo(&mut app), at("abcdef", 0));
    // typed on both sides of a caret move
    write(&mut app, "x");
    press(&mut app, KeyCode::End, KeyModifiers::NONE);
    write(&mut app, "y");
    assert_eq!(undo(&mut app), at("xabcdef", 7));
    assert_eq!(undo(&mut app), at("abcdef", 0));
    // a line's and a word's deletion are a step each
    press(&mut app, KeyCode::End, KeyModifiers::NONE);
    write(&mut app, " gh");
    ctrl(&mut app, 'j');
    write(&mut app, "ij");
    ctrl(&mut app, 'w');
    press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    ctrl(&mut app, 'u');
    assert_eq!(app.input.text(), "");
    assert_eq!(undo(&mut app).0, "abcdef gh");
    assert_eq!(undo(&mut app).0, "abcdef gh\n");
    assert_eq!(undo(&mut app).0, "abcdef gh\nij");
    assert_eq!(undo(&mut app).0, "abcdef gh\n");
}

#[test]
fn a_paste_and_a_picked_name_are_steps_of_their_own() {
    let mut app = App::offline(&["ann"]);
    write(&mut app, "a");
    app.handle(Ev::Paste("b".into()));
    write(&mut app, "c @a");
    press(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(app.input.text(), "abc @ann ");
    for left in ["abc @a", "abc ", "ab", "a", ""] {
        assert_eq!(undo(&mut app).0, left);
    }
}

#[test]
fn a_mark_comes_back_with_what_it_stands_for() {
    let mut app = App::offline(&["ann"]);
    let image = std::env::temp_dir().join(format!("collab-undo-{}.png", std::process::id()));
    std::fs::write(&image, b"png").unwrap();
    let long = "a pasted line\n".repeat(8);
    let sent = |app: &App| app.prepare_input(app.input.text());
    app.handle(Ev::Paste(long.clone()));
    app.handle(Ev::Paste(image.display().to_string()));
    let (draft, whole) = (app.input.text().to_owned(), sent(&app));
    assert!(draft.contains("[Pasted text #1 ") && draft.contains("[image "), "{draft}");
    assert!(whole.contains(&long) && whole.contains(&*image.to_string_lossy()), "{whole}");
    press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(app.input.is_empty());
    // the same mark, and each stands for its own paste
    app.handle(Ev::Paste("another line\n".repeat(8)));
    assert_eq!(app.input.text(), "[Pasted text #1 +8 lines]");
    let newer = app.input.text().to_owned();
    assert_eq!(undo(&mut app).0, "");
    assert_eq!((undo(&mut app).0, sent(&app)), (draft.clone(), whole.clone()));
    undo(&mut app);
    undo(&mut app);
    assert!(app.input.is_empty());
    redo(&mut app);
    assert_eq!((redo(&mut app).0, sent(&app)), (draft, whole));
    redo(&mut app);
    assert_eq!((redo(&mut app).0, sent(&app)), (newer, "another line\n".repeat(8)));
    std::fs::remove_file(image).unwrap();
}

#[test]
fn a_mark_typed_after_its_paste_is_gone_is_plain_text() {
    let image = std::env::temp_dir().join(format!("collab-typed-mark-{}.png", std::process::id()));
    std::fs::write(&image, b"png").unwrap();
    let sent = |app: &App| app.prepare_input(app.input.text());
    for paste in ["a pasted line\n".repeat(8), image.display().to_string()] {
        let mut app = App::offline(&["ann"]);
        app.handle(Ev::Paste(paste));
        let (mark, whole) = (app.input.text().to_owned(), sent(&app));
        assert_ne!(mark, whole);
        for clear in [KeyCode::Esc, KeyCode::Char('u')] {
            press(&mut app, clear, if clear == KeyCode::Esc { KeyModifiers::NONE } else { KeyModifiers::CONTROL });
            write(&mut app, &mark);
            assert_eq!((app.input.text(), sent(&app)), (&*mark, mark.clone()));
            // each word of the typed mark is a step, and the clear is one
            let steps = mark.split(' ').count() + 1;
            for (back, becomes) in [(true, &whole), (false, &mark), (true, &whole)] {
                for _ in 0..steps {
                    if back {
                        undo(&mut app)
                    } else {
                        redo(&mut app)
                    };
                }
                assert_eq!((app.input.text(), &sent(&app)), (&*mark, becomes));
            }
        }
        // a mark mended by hand is text, one mended by undo is not
        press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        write(&mut app, "]");
        assert_eq!((app.input.text(), sent(&app)), (&*mark, mark.clone()));
        undo(&mut app);
        assert_eq!((undo(&mut app).0, sent(&app)), (mark.clone(), whole.clone()));
        // a paste takes no mark that is text in the draft
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        write(&mut app, "[Pasted text #1 +8 lines]");
        app.handle(Ev::Paste("another line\n".repeat(8)));
        assert_eq!(sent(&app), format!("[Pasted text #1 +8 lines]{}", "another line\n".repeat(8)));
    }
    std::fs::remove_file(image).unwrap();
}

#[test]
fn the_draft_put_aside_by_a_recall_keeps_its_paste() {
    let mut app = App::offline(&["ann"]);
    write(&mut app, "sent before");
    press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    let long = "a pasted line\n".repeat(8);
    app.handle(Ev::Paste(long.clone()));
    let mark = app.input.text().to_owned();
    let body = |app: &App| app.prepare_input(app.input.text());
    press(&mut app, KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(app.input.text(), "sent before");
    press(&mut app, KeyCode::Down, KeyModifiers::NONE);
    assert_eq!((app.input.text(), body(&app)), (&*mark, long.clone()));
    // edited, the recalled message is the draft: the one put aside is a step back
    press(&mut app, KeyCode::Up, KeyModifiers::NONE);
    ctrl(&mut app, 'u');
    write(&mut app, &mark);
    assert_eq!(body(&app), mark);
    for _ in 0..mark.split(' ').count() + 1 {
        undo(&mut app);
    }
    assert_eq!(app.input.text(), "sent before");
    assert_eq!((undo(&mut app).0, body(&app)), (mark, long));
}

/// What the history holds, counted afresh.
fn held(app: &App) -> usize {
    let bytes: usize = app.drafts.undo.iter().chain(&app.drafts.redo).map(Step::bytes).sum();
    assert_eq!(app.drafts.bytes, bytes);
    assert!(bytes <= MAX_BYTES, "{bytes}");
    app.drafts.undo.iter().chain(&app.drafts.redo).map(|step| step.held.len()).sum()
}

#[test]
fn the_limit_counts_the_pastes_the_history_holds() {
    let mut app = App::offline(&["ann"]);
    // past the limit alone: the draft keeps it, the history does not
    for delete in ['u', 'z'] {
        app.handle(Ev::Paste("x".repeat(MAX_BYTES + 1)));
        assert_eq!((app.pasted.len(), held(&app)), (1, 0));
        ctrl(&mut app, delete);
        assert_eq!((app.input.text(), app.pasted.len(), held(&app)), ("", 0, 0));
        assert_eq!((undo(&mut app).0, redo(&mut app).0), (String::new(), String::new()));
    }
    // the oldest goes for the newest
    for c in ["a", "b", "c", "d"] {
        app.handle(Ev::Paste(c.repeat(MAX_BYTES / 3)));
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.pasted.is_empty());
    }
    assert_eq!(held(&app), 2);
    for c in ["d", "c"] {
        undo(&mut app);
        assert_eq!(app.prepare_input(app.input.text()), c.repeat(MAX_BYTES / 3));
        undo(&mut app);
        held(&app);
    }
    assert_eq!((undo(&mut app).0, app.pasted.len(), held(&app)), (String::new(), 0, 2));
    // a new edit lets go of what redo held
    write(&mut app, "x");
    assert_eq!((app.pasted.len(), held(&app)), (0, 0));
}

#[test]
fn a_dropped_step_takes_the_paste_of_no_draft_put_aside() {
    let mut app = App::offline(&["ann", "bob"]);
    let large = "x".repeat(MAX_BYTES + 1);
    app.handle(Ev::Paste(large.clone()));
    let ix = app.entry("bob", None, Kind::Post { to_me: true }, "[say] which?".into(), "which?".into());
    app.entries[ix].post = 7;
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(ix));
    app.handle(Ev::Paste("y".repeat(MAX_BYTES + 1)));
    assert_eq!(app.pasted.len(), 2);
    ctrl(&mut app, 'u');
    assert_eq!((app.pasted.len(), held(&app)), (1, 0));
    app.read(None);
    assert_eq!(app.prepare_input(app.input.text()), large);
}

#[test]
fn a_sent_draft_and_another_field_leave_no_history() {
    let mut app = App::offline(&["ann", "bob"]);
    for text in ["hello", "/stop @ann"] {
        write(&mut app, text);
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.input.is_empty(), "{text}");
        assert_eq!((undo(&mut app).0, redo(&mut app).0), (String::new(), String::new()), "{text}");
    }
    // the draft is the same one whoever is watched
    write(&mut app, "one two");
    app.filter = Filter::Agent(1);
    assert_eq!(undo(&mut app).0, "one ");
    // a reply starts with no step of the draft put aside, nor leaves one
    let ix = app.entry("bob", None, Kind::Post { to_me: true }, "[say] which?".into(), "which?".into());
    app.entries[ix].post = 7;
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(ix));
    assert_eq!((undo(&mut app).0, redo(&mut app).0), (String::new(), String::new()));
    write(&mut app, "that one");
    assert_eq!(undo(&mut app).0, "that ");
    app.read(None);
    app.panel = None;
    assert_eq!((undo(&mut app).0, redo(&mut app).0), ("one ".into(), "one ".into()));
}

#[test]
fn a_sent_reply_keeps_the_pastes_of_the_draft_put_aside() {
    let mut app = App::offline(&["ann", "bob"]);
    let long = "a pasted line\n".repeat(8);
    app.handle(Ev::Paste(long.clone()));
    let ix = app.entry("bob", None, Kind::Post { to_me: true }, "[say] which?".into(), "which?".into());
    app.entries[ix].post = 7;
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(ix));
    write(&mut app, "that one");
    app.submit_input(true);
    app.read(None);
    assert_eq!(app.prepare_input(app.input.text()), long);
}

#[test]
fn what_the_program_did_is_a_step_of_its_own() {
    let mut app = App::offline(&["ann"]);
    write(&mut app, "ab");
    app.input.insert('c');
    write(&mut app, "d");
    for left in ["abc", "ab", ""] {
        assert_eq!(undo(&mut app).0, left);
    }
}

#[test]
fn a_search_of_sent_messages_is_one_step() {
    let mut app = App::offline(&["ann"]);
    write(&mut app, "find me");
    press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    write(&mut app, "draft");
    ctrl(&mut app, 'r');
    write(&mut app, "find");
    // the query is no draft
    ctrl(&mut app, 'z');
    assert_eq!(app.input.text(), "find");
    press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.input.text(), "find me");
    assert_eq!(undo(&mut app).0, "draft");
}

#[test]
fn a_secret_has_no_history() {
    let mut app = App::offline(&["ann"]);
    write(&mut app, "one two");
    app.open_sign_in(Provider::Codex);
    ctrl(&mut app, 'k');
    app.handle(Ev::Paste("pasted".into()));
    write(&mut app, "sk-secret");
    let (steps, field) = (app.drafts.undo.len(), app.draft_field());
    undo(&mut app);
    redo(&mut app);
    app.on_msg(Msg::Undo(field));
    assert_eq!((app.input.text(), app.drafts.undo.len(), app.drafts.redo.len()), ("one two", steps, 0));
    let held = app.drafts.undo.iter().any(|step| step.added.contains("sk-") || step.added.contains("pasted"));
    assert!(!held && !app.drafts.text.contains("sk-"));
}

#[test]
fn alt_z_is_redo_outside_the_page_and_altgr_types() {
    let mut app = App::offline(&["ann"]);
    for (browser, text) in [(true, "z"), (false, "one")] {
        app.surface.browser = browser;
        app.input.clear();
        write(&mut app, "one");
        undo(&mut app);
        press(&mut app, KeyCode::Char('z'), KeyModifiers::ALT);
        assert_eq!(app.input.text(), text);
    }
    for c in ['@', '€', '\\'] {
        press(&mut app, KeyCode::Char(c), KeyModifiers::CONTROL | KeyModifiers::ALT);
    }
    // a chord with no character of its own
    press(&mut app, KeyCode::Char('z'), KeyModifiers::CONTROL | KeyModifiers::ALT);
    assert_eq!(app.input.text(), "one@€\\");
    // Ctrl+Y answers a request and is no redo
    undo(&mut app);
    ctrl(&mut app, 'y');
    assert_eq!(app.input.text(), "one");
}

#[test]
fn the_history_has_a_limit() {
    let mut app = App::offline(&["ann"]);
    for _ in 0..MAX_STEPS + 20 {
        write(&mut app, "a ");
    }
    assert_eq!(app.drafts.undo.len(), MAX_STEPS);
    let (mut drafts, mut draft) = (Drafts::default(), Prompt::default());
    let field = app.draft_field();
    drafts.compare(field, &draft, false);
    for _ in 0..5 {
        draft.set("x".repeat(MAX_BYTES / 3));
        drafts.compare(field, &draft, false);
        draft.clear();
        drafts.compare(field, &draft, false);
    }
    assert_eq!(drafts.undo.len(), 3);
    assert_eq!(drafts.bytes, drafts.undo.iter().map(Step::bytes).sum::<usize>());
}

#[test]
fn every_step_goes_back_and_forth_over_any_edit() {
    let app = App::offline(&["ann"]);
    let field = app.draft_field();
    let pieces = ["a", " ", "é", "è", "\n", "👩‍💻", "e\u{301}", "abab", "", "😀😁"];
    let mut seed = 7usize;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    let (mut drafts, mut draft) = (Drafts::default(), Prompt::default());
    drafts.compare(field, &draft, false);
    for _ in 0..300 {
        for _ in 0..8 {
            let len = draft.text().encode_utf16().count() + 1;
            let from = next(len);
            let to = from + next(3);
            let piece = pieces[next(pieces.len())];
            draft.edit(from, to, piece, from + piece.encode_utf16().count());
            drafts.compare(field, &draft, false);
            assert_eq!((drafts.text.as_str(), drafts.cursor), (draft.text(), draft.cursor()));
        }
        let end = draft.text().to_owned();
        let steps = drafts.undo.len();
        let mut passed = vec![end];
        for _ in 0..steps {
            drafts.step(&mut draft, false);
            passed.push(draft.text().to_owned());
        }
        for text in passed.iter().rev().skip(1) {
            drafts.step(&mut draft, true);
            assert_eq!(draft.text(), text);
            assert_eq!(drafts.text, draft.text());
        }
        assert_eq!(drafts.bytes, drafts.undo.iter().map(Step::bytes).sum::<usize>());
    }
}
