use super::*;

#[test]
fn batched_terminal_selection_starts_in_the_last_drawn_stream() {
    use crossterm::event::MouseButton::Left;
    let mut app = app();
    app.tern = false;
    for i in 0..35 {
        app.entry("alice", Some(0), Kind::Text, format!("command-{i:02}"), String::new());
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer();
    let word = "command-34";
    let (x, y) = (0..buf.area.height)
        .find_map(|y| {
            let line: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            let at = line.find(word)?;
            Some((line[..at].chars().count() as u16, y))
        })
        .expect("the command is on screen");
    let mouse = |kind, column| mouse_input(MouseEvent { kind, column, row: y, modifiers: event::KeyModifiers::NONE });
    let (tx, rx) = mpsc::channel();
    tx.send(mouse(MouseEventKind::Down(Left), x)).unwrap();
    tx.send(mouse(MouseEventKind::Drag(Left), x + 2)).unwrap();
    tx.send(mouse(MouseEventKind::Up(Left), x + word.len() as u16 - 1)).unwrap();
    // A new line moves the command on the next frame, not the frame in
    // which the user pressed. All three mouse events can be queued already.
    app.entry("alice", Some(0), Kind::Text, "the next command".into(), String::new());
    assert!(app.terminal_batch(Ev::Redraw, &rx));
    assert_eq!(app.layout.stream_selection.borrow().text().as_deref(), Some(word));
    term.draw(|f| app.draw(f)).unwrap();
    assert_eq!(app.layout.stream_selection.borrow().text().as_deref(), Some(word));

    let mut terminal = Vec::new();
    app.write_selection(&mut terminal);
    assert_eq!(terminal, tsp::osc52(word).as_bytes());
    assert_eq!(app.terminal_hint, Some(selection::SENT));
    terminal.clear();
    app.handle_drawn(Ev::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    app.write_selection(&mut terminal);
    assert_eq!(terminal, tsp::osc52(word).as_bytes());
    assert!(app.layout.stream_selection.borrow().text().is_none());
    assert!(!app.quit && app.agents.iter().all(|agent| !agent.stopped));

    terminal.clear();
    app.handle_drawn(Ev::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    app.write_selection(&mut terminal);
    assert!(terminal.is_empty());
    assert_eq!(app.terminal_hint, Some("Press Ctrl+D to exit."));
}

#[test]
fn terminal_selection_copies_rails_and_table_cells_without_decoration() {
    use crossterm::event::MouseButton::Left;
    let mut app = app();
    app.tern = false;
    app.entry(SYSTEM, None, Kind::Notice, "A quiet notice.".into(), String::new());
    app.entry("alice", Some(0), Kind::Thinking, "Thinking now.".into(), String::new());
    app.entry("alice", Some(0), Kind::Text, "| Wide header | Value |\n|---|---|\n| x | answer |".into(), String::new());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer();
    for (visible, copy) in [("A quiet notice.", "A quiet notice."), ("Thinking now.", "Thinking now."), ("answer", "x answer")] {
        let row = (0..buf.area.height)
            .find(|&y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>().contains(visible))
            .expect("the text is visible");
        let mouse = |kind, column| mouse_input(MouseEvent { kind, column, row, modifiers: event::KeyModifiers::NONE });
        app.handle_drawn(mouse(MouseEventKind::Down(Left), 0));
        app.handle_drawn(mouse(MouseEventKind::Drag(Left), 60));
        app.handle_drawn(mouse(MouseEventKind::Up(Left), 60));
        assert_eq!(app.layout.stream_selection.borrow().text().as_deref(), Some(copy));
    }
}

#[test]
fn live_thoughts_update_one_row_and_keep_only_the_masked_final_text() {
    use member_types::Preview::ThoughtDelta;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().into();
    app.agents[0].status = Status::Idle;
    let delta = |text: &str| AgentEvent::Preview(ThoughtDelta(text.into()));
    app.info("An old entry.".into());
    app.agent_event(0, delta("Inspecting gh"));
    let row = app.thoughts[0].row.unwrap();
    let serial = app.entries[row].serial;
    assert_eq!(app.entries[row].text, "Inspecting ");
    assert!(app.agents[0].status == Status::Working);
    app.agent_event(0, AgentEvent::Delta("Answer starts. ".into()));
    app.agent_event(0, delta("p_fixture0123456789abcdef before the change."));
    assert_eq!(app.thoughts[0].row, Some(row));
    assert!(app.entries[row].text.contains("[secret]") && !app.entries[row].text.contains("fixture"));

    app.keep().unwrap();
    let mut reopened = super::app();
    reopened.paths.data = dir.path().into();
    assert!(reopened.restore());
    assert!(!reopened.entries.iter().any(|e| e.kind == Kind::Thinking));
    app.drop_oldest(1);
    let row = row - 1;
    assert_eq!(app.thoughts[0].row, Some(row));
    app.agent_event(0, AgentEvent::Thinking("Revised ghp_fixture0123456789abcdef thought.".into()));
    assert_eq!(app.entries[row].serial, serial);
    assert!(app.entries[row].text.starts_with("Revised") && !app.entries[row].text.contains("fixture"));
    assert_eq!(app.entries[app.live[0].unwrap()].text, "Answer starts. ");
    assert!(app.thoughts[0].row.is_none());
    assert_eq!(app.entries.iter().filter(|e| e.kind == Kind::Thinking).count(), 1);
    app.keep().unwrap();
    assert!(reopened.restore());
    assert!(reopened.entries.iter().any(|e| e.kind == Kind::Thinking && e.text == app.entries[row].text));
}

#[test]
fn interrupted_thoughts_never_become_finished_rows() {
    use member_types::{ApiAttempt, Preview};
    for case in ["stop", "api retry", "other retry", "claude restart", "turn end", "trim"] {
        let mut app = app();
        let delta = |s: &str| AgentEvent::Preview(Preview::ThoughtDelta(s.into()));
        app.agents[0].run_on(Box::new(super::asks::Answers(Arc::new(std::sync::Mutex::new(Vec::new())))));
        app.agents[0].status = Status::Idle;
        if case == "api retry" {
            app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
        }
        app.agent_event(0, delta("Discard me. gh"));
        let row = app.thoughts[0].row.unwrap();
        match case {
            "stop" => {
                app.submit("/stop @alice");
                assert!(app.agents[0].stopped);
                app.agent_event(0, delta("Late piece."));
                app.agent_event(0, AgentEvent::Thinking("Late completion.".into()));
            }
            "api retry" => app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None))),
            "other retry" => app.agent_event(0, AgentEvent::RequestRetry("Retrying".into())),
            "claude restart" => app.agent_event(0, AgentEvent::Preview(Preview::Reset)),
            "trim" => app.drop_oldest(row + 1),
            _ => app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }),
        }
        assert!(app.thoughts[0].row.is_none(), "{case}");
        assert!(!app.entries.iter().any(|e| e.kind == Kind::Thinking && app.visible(e)), "{case}");
    }
    let mut app = app();
    app.agent_event(0, AgentEvent::Preview(Preview::ThoughtDelta("  \n".into())));
    assert!(app.thoughts[0].row.is_none());
}

#[test]
fn a_side_question_answers_as_the_member_marked_btw() {
    let mut app = app();
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    app.submit("/btw @alice");
    assert!(last(&app).starts_with("/btw @name QUESTION"));
    // no conversation yet to fork
    app.submit("/btw @alice why so slow?");
    assert_eq!(last(&app), "@alice has no conversation yet to ask aside");
    // its answer: alice's, marked, then what it cost and that it is aside
    let r = serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": "The planner reads each key twice.",
            "total_cost_usd": 0.031, "usage": {"cache_read_input_tokens": 120400}});
    let answer = harness::claude::side_answer;
    app.btw_answer("alice", "why so slow?".into(), Ok(answer(&serde_json::to_vec(&r).unwrap()).unwrap()));
    let n = app.entries.len();
    let answer = &app.entries[n - 2];
    assert!(answer.kind == Kind::Text && answer.agent == Some(0) && answer.text == "**btw** The planner reads each key twice.");
    assert_eq!(last(&app), "@alice's side answer: $0.03, 120k tokens read from its cache; not in its conversation");
    // it joins her side thread, which the next one carries
    assert_eq!(app.agents[0].side, [("why so slow?".to_owned(), "The planner reads each key twice.".to_owned())]);
    // it reached for a tool, so one turn ended it with no answer, which
    // the thread does not keep
    let r = serde_json::json!({"type": "result", "subtype": "error_max_turns", "is_error": true});
    app.btw_answer("alice", "and the lexer?".into(), Ok(harness::claude::side_answer(&serde_json::to_vec(&r).unwrap()).unwrap()));
    assert_eq!(last(&app), "@alice gave no side answer (error_max_turns)");
    assert_eq!(app.agents[0].side.len(), 1);
    // /btw @alice alone forgets the thread
    app.submit("/btw @alice");
    assert_eq!(last(&app), "@alice's side questions are forgotten: the next /btw starts afresh");
    assert!(app.agents[0].side.is_empty());
}

#[test]
fn a_text_cut_inside_a_code_block_is_marked() {
    let mut app = app();
    let text = "```\na\nb\nc\nd\ne\nf\ng\n```\nh\ni".to_owned();
    let ix = app.entry("alice", Some(0), Kind::Text, text, String::new());
    let (lines, rest) = app.render_entry(&app.entries[ix], false, false, 6, 80);
    let last: String = lines.last().unwrap().spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(last.ends_with("… 11 lines in all: a click opens them") && rest == Some(lines.len() - 1), "{last:?}");
    // a cut after a paragraph: no blank line before the mark
    let ix = app.entry("alice", Some(0), Kind::Text, "1\n2\n3\n4\n5\n6\n7\n\n9".into(), String::new());
    let (lines, _) = app.render_entry(&app.entries[ix], false, false, 6, 80);
    assert!(lines[lines.len() - 2].to_string().ends_with('7'), "{lines:?}");
}

#[test]
fn enter_opens_an_edit_numbered_in_its_box() {
    let mut app = app();
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let content = (1..=15).map(|n| format!("let x{n} = {n};")).collect::<Vec<_>>().join("\n");
    let input = serde_json::json!({ "file_path": "/x/a.rs", "content": content });
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Write".into(), input });
    let w = app.entries.len() - 1;
    assert!(!text(&app).contains("let x15"));
    // its box: the card's lines, whole, and the call in its title
    app.sel = Some(w);
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let s = text(&app);
    assert!(app.detail == Some((w, 0)) && s.contains(" 1 + let x1 = 1;") && s.contains("15 + let x15 = 15;"), "{s}");
    assert!(s.contains("· Write /x/a.rs ─") && s.contains("└ Esc  Close ─") && !s.contains("@@"), "{s}");
    // the wheel is the box's, the selection behind stays; it all
    // fits, so it does not scroll
    app.handle(Ev::Scroll(1));
    assert_eq!((app.detail, app.sel), (Some((w, 0)), Some(w)));
}

#[test]
fn box_shows_a_long_edit_line_whole_and_scrolls_to_its_end() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    // as typed, with a message sent: the arrows are the box's, not the composer's recall
    app.sent = vec!["@alice go".into()];
    let key = |app: &mut App, code| app.handle(Ev::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    // a line wider than the box: the card cuts it, the box goes on
    // under its text, on its green ground
    let long = format!("let s = \"{}END\";", "word ".repeat(30));
    let input = serde_json::json!({ "file_path": "/x/a.rs", "old_string": "a", "new_string": long });
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Edit".into(), input });
    let ix = app.entries.len() - 1;
    term.draw(|f| app.draw(f)).unwrap();
    assert!(!buffer_text(term.backend().buffer(), false).contains("END"));
    app.sel = Some(ix);
    key(&mut app, KeyCode::Enter);
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer();
    let s = buffer_text(buf, false);
    let (y, row) = s.lines().enumerate().find(|(_, l)| l.contains("END")).unwrap_or_else(|| panic!("{s}"));
    assert!(!row.contains('+') && row.contains("word"), "{s}");
    let x = row.chars().position(|c| c == 'E').unwrap() as u16;
    assert_eq!(buf[(x, y as u16)].bg, ADD_BG);
    key(&mut app, KeyCode::Esc);
    // a long box: PgDn and the wheel stop at its last line, one Up moves it
    let content = (1..=80).map(|n| format!("let x{n} = {n};")).collect::<Vec<_>>().join("\n");
    let input = serde_json::json!({ "file_path": "/x/b.rs", "content": content });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Write".into(), input });
    app.sel = Some(app.entries.len() - 1);
    key(&mut app, KeyCode::Enter);
    term.draw(|f| app.draw(f)).unwrap();
    let end = app.navigation.detail_end.get();
    assert!(end > 0 && end < 80, "{end}");
    for _ in 0..5 {
        key(&mut app, KeyCode::PageDown);
        app.handle(Ev::Scroll(1));
    }
    assert_eq!(app.detail.unwrap().1, end);
    term.draw(|f| app.draw(f)).unwrap();
    assert!(buffer_text(term.backend().buffer(), false).contains("80 + let x80 = 80;"));
    key(&mut app, KeyCode::Up);
    assert_eq!((app.detail.unwrap().1, app.input.text()), (end - 1, ""));
}

#[test]
fn a_long_edit_line_goes_on_by_cells_in_its_colours() {
    // a wide character takes two cells: no row is wider than the box
    let diff = vec![(Mark::Add, "日本".repeat(20))];
    let (lines, _) = term::edit_lines(&diff, 30, None, usize::MAX, true, false);
    assert!(lines.len() == 4 && lines.iter().all(|l| l.width() == 30), "{lines:?}");
    // a string a row break cuts keeps its colour on the next row
    let diff = vec![(Mark::Add, format!("let s = \"{}\";", "word ".repeat(10)))];
    let lang = crate::text::syntax::lang("a.rs");
    let (lines, _) = term::edit_lines(&diff, 30, lang, usize::MAX, true, false);
    let fg = |l: &Line, word: &str| l.spans.iter().find(|s| s.content.contains(word)).and_then(|s| s.style.fg);
    assert!(fg(&lines[0], "word").is_some() && fg(&lines[1], "word") == fg(&lines[0], "word"), "{lines:?}");
    // the card cuts it at its first row
    assert_eq!(term::edit_lines(&diff, 30, lang, usize::MAX, false, false).0, lines[..1]);
}

#[test]
fn a_text_cut_opens_whole_on_a_click_and_folds_again() {
    let mut app = app();
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let long = (1..=12).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
    let ix = app.entry("alice", Some(0), Kind::Text, long, String::new());
    let short = app.entry("alice", Some(0), Kind::Text, "short".into(), String::new());
    let s = text(&app);
    assert!(s.contains("row 8") && !s.contains("row 9") && s.contains("… 12 lines in all: a click opens them"), "{s}");
    // a click on that line shows the whole in place
    let row = s.lines().position(|l| l.contains("12 lines in all")).unwrap() as u16;
    app.handle(Ev::Click(40, row));
    let s = text(&app);
    assert!(app.opened.contains(&ix) && s.contains("row 12") && !s.contains("lines in all"), "{s}");
    // one on its head folds it again
    let row = s.lines().position(|l| l.contains("row 1")).unwrap() as u16;
    app.handle(Ev::Click(40, row));
    assert!(!app.opened.contains(&ix) && !text(&app).contains("row 12"));
    // a short one is whole already: nothing to click
    assert!(app.entry_lines(short, false, 6, 80).1.is_empty());
}

#[test]
fn wheel_reads_a_tall_answer_from_its_head_and_holds_while_posts_come() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let mut text = |app: &App| -> String {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let rows = |s: &str| s.lines().filter(|l| l.contains("row ")).map(str::to_owned).collect::<Vec<_>>();
    let long = (1..=60).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
    let ix = app.entry("alice", Some(0), Kind::Text, long, String::new());
    app.entry("alice", Some(0), Kind::Text, "short".into(), String::new());
    app.opened.push(ix);
    let s = text(&app);
    assert!(s.contains("row 60") && s.contains("short") && !s.contains("row 30"), "{s}");
    // a step up: three rows higher, not the entry before it
    app.handle(Ev::Scroll(-1));
    let s = text(&app);
    assert!(s.contains("row 58") && !s.contains("row 59") && !s.contains("short"), "{s}");
    assert!(s.contains("↓ more below: Esc returns to the end") && app.sel.is_none(), "{s}");
    // on up to its head, and no further: one step down moves at once
    for _ in 0..30 {
        app.handle(Ev::Scroll(-1));
    }
    let s = text(&app);
    assert!(s.lines().any(|l| l.contains("alice") && l.trim_end().ends_with("row 1")), "{s}");
    let top = app.lift.get();
    app.handle(Ev::Scroll(1));
    text(&app);
    assert_eq!(app.lift.get(), top - 3);
    // a post coming in does not move it; the last row counts it
    let before = text(&app);
    app.entry("bob", Some(1), Kind::Text, "new post".into(), String::new());
    let after = text(&app);
    assert_eq!(rows(&after), rows(&before));
    assert!(after.contains("↓ 1 newer below: Esc returns to the end"), "{after}");
    // Esc returns to the end and keeps what is written; a second clears it
    app.input.insert_str("draft");
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    let s = text(&app);
    assert!(s.contains("new post") && !s.contains("below:") && app.input.text() == "draft", "{s}");
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert_eq!(app.input.text(), "");
    // an entry picked, Esc drops the pick and keeps the draft too
    app.input.insert_str("draft");
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)));
    app.sel = app.sel.or(Some(ix));
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.sel.is_none() && app.input.text() == "draft");
    // an entry's box open over a peek: one Esc closes the box
    app.peek = Some("alice".into());
    app.detail = Some((ix, 0));
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.detail.is_none() && app.peek.is_some());
    // in a draft of two lines ↑ moves the caret to the first, a second
    // ↑ picks in the stream; ↓ comes back down
    app.input.set("one\ntwo".into());
    app.handle(Ev::Key(KeyEvent::from(KeyCode::Up)));
    assert!(app.sel.is_none() && app.input.cursor() == 3);
    app.handle(Ev::Key(KeyEvent::from(KeyCode::Up)));
    assert!(app.sel.is_some() && app.input.cursor() == 3);
    app.sel = None;
    app.handle(Ev::Key(KeyEvent::from(KeyCode::Down)));
    assert_eq!(app.input.cursor(), "one\ntwo".len());
}

#[test]
fn head_lines_keeps_the_first_lines() {
    assert_eq!(head_lines("a\nb\nc", 2), "a\nb");
    assert_eq!(head_lines("a\nb", 5), "a\nb");
    assert_eq!(head_lines("", 3), "");
}

#[test]
fn a_member_thinks_again_once_its_calls_are_answered() {
    let mut app = app();
    let result = |app: &mut App, id: &str| app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() });
    tool(&mut app, "1", "ls");
    tool(&mut app, "2", "pwd");
    result(&mut app, "1");
    assert_eq!(app.agents[0].doing.as_deref(), Some("Bash pwd"), "a call still runs");
    result(&mut app, "2");
    assert_eq!(app.agents[0].doing, None);
    // a call cut off with its turn does not hold the next turn's status
    tool(&mut app, "3", "sleep 9");
    app.agents[0].on_turn_end(None, 0);
    tool(&mut app, "4", "ls");
    result(&mut app, "4");
    assert_eq!(app.agents[0].doing, None);
    // a collab call made while one runs: the running one stays named
    tool(&mut app, "5", "cargo build");
    app.agent_event(0, AgentEvent::ToolUse { id: "6".into(), name: "mcp__collab__query".into(), input: serde_json::json!({}) });
    result(&mut app, "6");
    assert_eq!(app.agents[0].doing.as_deref(), Some("Bash cargo build"));
}

#[test]
fn a_tool_call_is_terns_card_and_a_click_on_its_head_opens_it() {
    let mut app = app();
    let result = |id: &str, is_error: bool, text: String| AgentEvent::ToolResult { id: id.into(), is_error, text };
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // a member's plan: its items, the count in the head
    let todos = serde_json::json!({ "todos": [
            { "content": "read the code", "status": "completed" },
            { "content": "write the card", "status": "in_progress" },
            { "content": "test it", "status": "pending" },
        ] });
    app.agent_event(0, AgentEvent::ToolUse { id: "t".into(), name: "TodoWrite".into(), input: todos });
    app.agent_event(0, result("t", false, "ok".into()));
    let s = text(&app);
    assert!(s.contains("TodoWrite") && s.contains("1/3 done") && s.contains("✓ read the code") && s.contains("◐ write the card"), "{s}");
    // a failure: its exit as a chip, its last 3 lines under it, folded
    tool(&mut app, "b", "cargo test");
    let out: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    app.agent_event(0, result("b", true, format!("Exit code 101\n{out}")));
    let s = text(&app);
    assert!(s.contains("Bash cargo test") && s.contains(" exit 101 ") && s.contains("▸"), "{s}");
    assert!(s.contains("line 28") && s.contains("line 30") && !s.contains("line 27"), "{s}");
    // a click on its head opens its output's last lines; again, closes it
    let row = s.lines().position(|l| l.contains("Bash cargo test")).unwrap() as u16;
    app.handle(Ev::Click(30, row));
    let s = text(&app);
    assert!(s.contains("▾") && s.contains("line 11") && !s.contains("line 10\n") && s.contains("10 earlier lines"), "{s}");
    app.handle(Ev::Click(30, row));
    assert!(!text(&app).contains("line 11"));
    // a long edit's lines numbered, folded past EDIT_LINES
    let old: String = (0..14).map(|n| format!("a{n}\n")).collect();
    let input = serde_json::json!({ "file_path": "/x/b.rs", "old_string": old, "new_string": "b\n" });
    app.agent_event(0, AgentEvent::ToolUse { id: "e".into(), name: "Edit".into(), input });
    let s = text(&app);
    assert!(s.contains("Edit /x/b.rs") && s.contains("5 more lines"), "{s}");
}

#[test]
fn a_run_is_terns_trace_and_a_test_runs_failures_show_as_its_view() {
    let mut app = app();
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let result = |id: &str, is_error: bool, text: &str| AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() };
    tool(&mut app, "1", "ls");
    app.agent_event(0, result("1", false, "a.rs"));
    tool(&mut app, "2", "git status");
    app.agent_event(0, result("2", false, "clean"));
    tool(&mut app, "3", "cargo test");
    let out = "Exit code 101\nrunning 2 tests\ntest lex::a ... ok\ntest lex::b ... FAILED\n\nfailures:\n\n---- lex::b stdout ----\nboom\n\nfailures:\n    lex::b\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";
    app.agent_event(0, result("3", true, out));
    let s = text(&app);
    // the run is one line, which a click opens to a line per call
    let (row, _) = s.lines().enumerate().find(|(_, l)| l.contains("3 tool calls · Bash")).unwrap_or_else(|| panic!("{s}"));
    assert!(!s.contains("✓ Bash ls"), "{s}");
    app.handle(Ev::Click(30, row as u16));
    let s = text(&app);
    assert!(s.contains("✓ Bash ls") && s.contains("✓ Bash git status") && s.contains("✗ Bash cargo test"), "{s}");
    assert!(s.contains("1 passed, 1 failed") || s.contains("1 failed"), "{s}");
    // under one member alone, the failed test run is a card that shows
    // its counts and the failed test, open
    app.filter = Filter::Agent(0);
    let s = text(&app);
    assert!(s.contains("1 passed") && s.contains("1 failed") && s.contains("lex::b"), "{s}");
}

#[test]
fn terns_special_rows_are_drawn_as_its_cards_with_their_buttons() {
    let mut app = app();
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // a task sent back stays a card: its head, the task's title under
    // it, a long note folded past three lines, its facts dim on their own line
    let note = "one\n\ntwo\n\nthree\n\nfour\n\nfive\n· 14m · $1.20";
    app.posted(Posted {
        id: 5,
        author: SYSTEM.into(),
        kind: "review".into(),
        body: format!("@bob sent back task 3 by @alice (Lexer): {note}"),
        mentions: Vec::new(),
        about: Default::default(),
    });
    let back = app.entries.len() - 1;
    let s = text(&app);
    assert!(s.contains("@bob sent back task 3 by @alice") && s.contains("Lexer") && s.contains("14m · $1.20"), "{s}");
    assert!(s.contains("more lines: a click on the head opens them") && !s.contains("five"), "{s}");
    // in the stream, not the toast under the status line
    let row = s.lines().skip(2).position(|l| l.contains("@bob sent back task 3")).unwrap() as u16 + 2;
    app.handle(Ev::Click(40, row));
    assert!(app.opened.contains(&back) && text(&app).contains("five"));
    // the quiet ones in a row are one rail: a line each, joins on one
    // line, a done with its title and a dot; a click opens its note
    for (id, kind, body) in
        [(6, "join", "@carol joined"), (7, "join", "@dan joined"), (8, "done", "@alice finished task 4 (Parser): (tests pass); @bob reviews it")]
    {
        app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body: body.into(), mentions: Vec::new(), about: Default::default() });
    }
    let done = app.entries.len() - 1;
    let s = text(&app);
    assert!(s.contains("┊ · @carol, @dan joined") && s.contains("┊ ○ @alice finished task 4 · Parser ▸"), "{s}");
    let row = s.lines().position(|l| l.contains("finished task 4")).unwrap() as u16;
    app.handle(Ev::Click(40, row));
    assert!(app.opened.contains(&done) && text(&app).contains("tests pass; @bob reviews it"), "{}", text(&app));
    // a member's thoughts in a row: one rail, who once, a line each,
    // in full on a click
    let t = app.entry("alice", Some(0), Kind::Thinking, "the lexer first\nthen the parser".into(), String::new());
    app.entry("alice", Some(0), Kind::Thinking, "tests after".into(), String::new());
    let s = text(&app);
    let at = s.lines().position(|l| l.contains("alice  ∴ the lexer first ▸")).unwrap_or_else(|| panic!("{s}"));
    assert!(s.lines().nth(at + 1).is_some_and(|l| l.trim_start().starts_with("∴ tests after")), "{s}");
    app.handle(Ev::Click(40, at as u16));
    assert!(app.opened.contains(&t) && text(&app).contains("then the parser"));
    // a thought of two parts: its line is the newest title, no bold marks
    app.entry("alice", Some(0), Kind::Thinking, "**Measuring overhead**\n\nOne run.\n\n**Running the suite**".into(), String::new());
    let s = text(&app);
    assert!(s.lines().any(|l| l.contains("∴ Running the suite ▸")) && !s.contains("**"), "{s}");
    // a compaction is a rule across the stream
    let c = app.entry(SYSTEM, Some(0), Kind::Info, "@alice compacted".into(), String::new());
    app.entries[c].topic = "compacted".into();
    assert!(text(&app).lines().any(|l| l.contains("── @alice compacted · ")));
    // a failed turn: why, when collab tries again, and Retry, which tells it to go on
    let f = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed; collab retries at 21:30".into(), "API Error: 529".into());
    app.entries[f].topic = "failed".into();
    let s = text(&app);
    let (row, line) = s.lines().enumerate().find(|(_, l)| l.contains("turn failed")).unwrap();
    assert!(line.contains("API Error: 529") && line.contains("retries at 21:30") && line.contains(" Retry"), "{s}");
    let x = line[..line.find(" Retry").unwrap()].chars().count() as u16 + 2;
    app.handle(Ev::Click(x, row as u16));
    assert_eq!(app.entries[f].topic, "retried");
    assert!(text(&app).contains("retried"));
    // a long why is cut, Retry stays on the line and clicks
    let f = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), format!("API Error: 500 {}", "the server said more ".repeat(10)));
    app.entries[f].topic = "failed".into();
    let s = text(&app);
    let (row, line) = s.lines().enumerate().find(|(_, l)| l.contains("API Error: 500")).unwrap();
    assert!(line.contains("…") && line.trim_end().ends_with(" Retry"), "{s}");
    let x = line[..line.find(" Retry").unwrap()].chars().count() as u16 + 2;
    app.handle(Ev::Click(x, row as u16));
    assert_eq!(app.entries[f].topic, "retried");
}

#[test]
fn thought_lines_keep_names_and_markdown_muted_without_bold() {
    use ratatui::style::{Color, Modifier};

    let mut app = app();
    let i = app.entry("alice", Some(0), Kind::Thinking, "A thought\n\n**A heading**\nBody with `code`.".into(), String::new());
    for open in [false, true] {
        if open {
            app.opened.push(i);
        }
        let (lines, _) = app.thought_lines(&[i], None, 5, 80);
        let spans: Vec<_> = lines.iter().flat_map(|line| &line.spans).filter(|span| !span.content.trim().is_empty()).collect();
        assert!(spans.iter().any(|span| span.content == "alice"));
        assert!(spans.iter().any(|span| span.content == "A heading"));
        assert_eq!(spans.iter().any(|span| span.content.trim() == "code"), open);
        for span in spans {
            assert_eq!(span.style.fg, Some(Color::DarkGray), "{span:?}");
            assert!(!span.style.add_modifier.contains(Modifier::BOLD), "{span:?}");
        }
    }
    // a shut thought is one row; cut to it, or of more lines, it ends in ▸,
    // which says a click opens it; one that fits whole has none
    let long = "I am checking whether the diff card can fold a long hunk behind a click before I answer";
    for (text, mark) in [(long.to_owned(), true), (format!("{long}\nmore"), true), ("short and whole".to_owned(), false)] {
        let j = app.entry("alice", Some(0), Kind::Thinking, text.clone(), String::new());
        let (lines, buttons) = app.thought_lines(&[j], None, 5, 40);
        let rows: Vec<String> = lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].chars().count() <= 14 + 40, "{rows:?}");
        assert_eq!(rows[0].ends_with(" ▸"), mark, "{text}: {rows:?}");
        assert_eq!(rows[0].contains('…'), text.starts_with(long), "{rows:?}");
        assert!(matches!(buttons[..], [(0, _, _, super::tsp::Msg::Unfold(i, true))] if i == j), "{buttons:?}");
    }
}

#[test]
fn a_member_s_text_grows_as_it_is_written_and_comes_once() {
    let mut app = app();
    let delta = |app: &mut App, d: &str| app.agent_event(0, AgentEvent::Delta(d.into()));
    delta(&mut app, "\n");
    assert!(app.entries.is_empty());
    delta(&mut app, "Rivers car");
    delta(&mut app, "ry water.");
    assert_eq!(shown(&app), ["Rivers carry water."]);
    // the whole text replaces what was written, in the same entry
    app.agent_event(0, AgentEvent::Text("Rivers carry water.".into()));
    assert_eq!(shown(&app), ["Rivers carry water."]);
    assert_eq!(app.turns[0].1, Some(0));
    // the next text is a new entry; one cut short ends with the turn
    delta(&mut app, "Next");
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never });
    delta(&mut app, "Later");
    assert_eq!(shown(&app), ["Rivers carry water.", "Next", "@alice's turn ended early (interrupted or failed)", "Later"]);
}

#[test]
fn reported_usd_survives_missing_reports_and_clear_but_not_a_harness_change() {
    let mut app = app();
    let end = |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost, window: 0, error: String::new(), retry: Never });
    let reload = |app: &App| super::kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, "alice").0;
    let reported_before = |app: &App| app.hub.read(|s| s.turn_cost("alice", Some("claude"))).unwrap().1;
    end(&mut app, None);
    assert_eq!(reported_before(&app), None);
    end(&mut app, Some(0.0));
    assert_eq!(reload(&app).reported_usd, Some(0.0));

    for (report, total) in [(Some(0.5), 0.5), (None, 0.5)] {
        end(&mut app, report);
        assert_eq!(reported_before(&app), Some(total));
        assert_eq!(app.agents[0].cost(), total);
    }
    assert_eq!(app.spent_since_merge(), 0.5);
    app.agents[0] = reload(&app);
    end(&mut app, Some(0.7));
    assert!((app.spent_since_merge() - 0.2).abs() < 1e-12);
    assert_eq!(app.agents[0].cost(), 0.7);
    assert_eq!(reported_before(&app), Some(0.7));

    assert!(app.agents[0].clear());
    assert_eq!(app.agents[0].reported_usd, Some(0.7));
    assert_eq!(reload(&app).reported_usd, Some(0.7));
    app.agents[0].set_model(Some("openai/gpt-5.4".into()), None).unwrap();
    assert_eq!(app.agents[0].cost(), 0.7);
    assert_eq!(app.agents[0].reported_usd, None);
    assert_eq!(app.spent_since_merge(), 0.0);
    app.paths.keep_picks([("alice", Some("openai/gpt-5.4"), None)].into_iter()).unwrap();
    assert_eq!(reload(&app).reported_usd, None);
}

#[test]
fn the_same_call_with_the_same_result_three_times_is_a_loop_its_hook_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    let call = |app: &mut App, id: &str, cmd: &str, out: &str| {
        tool(app, id, cmd);
        app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: true, text: out.into() });
    };
    let event = serde_json::json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test" } }).to_string();
    let refused = |app: &App| crate::rules::hook(&app.paths.data, Some("alice"), &event).is_some();
    call(&mut app, "1", "cargo test", "FAILED");
    call(&mut app, "2", "cargo test", "FAILED");
    // collab's own tools neither count nor break the run
    app.agent_event(0, AgentEvent::ToolUse { id: "q".into(), name: "mcp__collab__read".into(), input: serde_json::json!({}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "q".into(), is_error: false, text: "news".into() });
    assert!(!app.agents[0].looping() && !refused(&app));
    call(&mut app, "3", "cargo test", "FAILED");
    assert!(app.agents[0].looping() && refused(&app));
    assert!(shown(&app).iter().any(|s| s.starts_with("@alice made the same Bash call 3 times")));
    // the refusal is another result: the loop is forgotten
    call(&mut app, "4", "cargo test", "collab's rule: you made this Bash call 3 times");
    assert!(!app.agents[0].looping() && !refused(&app));
    // the same call with another result is no loop; other digits are no other result
    call(&mut app, "5", "cargo test", "FAILED");
    call(&mut app, "6", "cargo test", "FAILED");
    call(&mut app, "7", "cargo test", "ok");
    assert!(!app.agents[0].looping());
    call(&mut app, "8", "cargo test", "FAILED in 0.41s");
    call(&mut app, "9", "cargo test", "FAILED in 0.38s");
    call(&mut app, "10", "cargo test", "FAILED in 0.40s");
    assert!(app.agents[0].looping() && refused(&app));
    // a loop kept by an earlier run of collab: its refusal forgets it
    let mut app = super::tests::app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    assert!(refused(&app));
    call(&mut app, "1", "cargo test", "collab's rule: you made this Bash call 3 times");
    assert!(!refused(&app));
}

#[test]
fn split_credentials_are_hidden_before_text_and_after_interruption() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice", "bob"]);
    app.paths.data = dir.path().to_path_buf();
    for (member, piece) in [(0, "before gh"), (0, "p_fixture"), (1, "other member"), (0, "0123456789abcdef"), (0, " after")] {
        app.agent_event(member, AgentEvent::Delta(piece.into()));
        assert!(app.entries.iter().all(|e| !e.text.contains("fixture") && !e.detail.contains("fixture")));
        app.keep().unwrap();
        assert!(!std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap().contains("fixture"));
    }
    app.agent_event(0, AgentEvent::Delta(" and Bearer somepartial".into()));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.entries.iter().any(|e| e.text == "before ghp_…[secret] after and Bearer …[secret]" && e.text == e.detail));
    assert!(app.entries.iter().any(|e| e.text == "other member"));
    app.keep().unwrap();
    let saved = std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap();
    assert!(saved.contains(secrets::HIDDEN) && !saved.contains("fixture") && !saved.contains("somepartial"));
}

#[test]
fn the_final_text_cannot_restore_a_credentials_interrupted_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    // ACP flushes the whole text before it reports the interrupted turn.
    for event in [
        AgentEvent::Delta("before and Bear".into()),
        AgentEvent::Delta("er somepartial".into()),
        AgentEvent::Text("before and Bearer somepartial".into()),
        AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never },
    ] {
        app.agent_event(0, event);
        assert!(app.entries.iter().all(|e| !e.text.contains("somepartial") && !e.detail.contains("somepartial")));
        app.keep().unwrap();
        assert!(!std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap().contains("somepartial"));
    }
    assert!(app.entries.iter().any(|e| e.text == "before and Bearer …[secret]" && e.text == e.detail));
}

#[test]
fn a_discarded_attempt_cannot_carry_mask_state_into_a_retry() {
    use member_types::ApiAttempt::{Begin, Commit, Discard};
    let mut app = app();
    app.agent_event(0, AgentEvent::ApiAttempt(Begin));
    app.agent_event(0, AgentEvent::Delta("key ghp_fixture".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(Discard(None)));
    app.agent_event(0, AgentEvent::ApiAttempt(Begin));
    app.agent_event(0, AgentEvent::Delta("retry0123456789 succeeded".into()));
    assert_eq!(app.entries.last().unwrap().text, "retry0123456789 succeeded");
    app.agent_event(0, AgentEvent::Text("retry0123456789 succeeded".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(Commit));
    assert!(app.entries.iter().all(|e| !e.text.contains("fixture") && !e.detail.contains("fixture")));
}

#[test]
fn a_key_in_a_call_its_result_or_a_members_text_is_hidden_on_screen() {
    let key = "ghp_0123456789abcdefABCDEF0123456789abcd";
    let mut app = app();
    tool(&mut app, "1", &format!("GH_TOKEN={key} gh pr list"));
    // what it does, on its tray card and the bar
    assert_eq!(app.agents[0].doing.as_deref(), Some("Bash GH_TOKEN=ghp_…[secret] gh pr list"));
    app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: false, text: format!("token: {key}") });
    let e = app.entries.last().unwrap();
    assert!(e.text.contains("GH_TOKEN=ghp_…[secret]") && !e.detail.contains(key), "{} {}", e.text, e.detail);
    assert!(e.detail.ends_with("token: ghp_…[secret]"), "{}", e.detail);
    // a member's text: its deltas, then the whole, which hides it
    app.agent_event(0, AgentEvent::Delta(format!("it is {key}")));
    app.agent_event(0, AgentEvent::Text(format!("it is {key}")));
    let e = app.entries.last().unwrap();
    assert_eq!((e.text.as_str(), e.detail.as_str()), ("it is ghp_…[secret]", "it is ghp_…[secret]"));
    // a key a member writes into a file: its diff's lines
    let dir = tempfile::tempdir().unwrap();
    let input = serde_json::json!({ "file_path": dir.path().join(".env").to_str().unwrap(), "content": format!("A=1\nGH_TOKEN={key}\n") });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Write".into(), input });
    let e = app.entries.last().unwrap();
    assert!(e.diff.iter().any(|(_, l)| l == "GH_TOKEN=ghp_…[secret]") && e.diff.iter().all(|(_, l)| !l.contains(key)), "{:?}", e.diff);
    // the person's own message keeps its detail, for taking it back
    let ix = app.entry("you", None, Kind::Mine, format!("@bob use {key}"), format!("@bob use {key}"));
    assert_eq!((app.entries[ix].text.as_str(), app.entries[ix].detail.contains(key)), ("@bob use ghp_…[secret]", true));
}

#[test]
fn a_light_terminal_gets_light_diff_grounds() {
    // xterm's answers, BEL or ST ended, in 4, 2 and 1 hex digits
    assert!(is_light("\x1b]11;rgb:ffff/ffff/ffff\x07"));
    assert!(is_light("\x1b]11;rgb:fa/f8/f5\x1b\\"));
    assert!(!is_light("\x1b]11;rgb:1e1e/1e1e/2e2e\x07"));
    assert!(!is_light("\x1b]11;rgb:0/0/0\x07"));
    // no answer, or one collab cannot read: the dark grounds
    assert!(!is_light(""));
    assert!(!is_light("\x1b]11;rgb:zz/ff\x07"));
    assert_eq!((grounds_for(false), grounds_for(true)), ((ADD_BG, DEL_BG), (LIGHT_ADD_BG, LIGHT_DEL_BG)));
}

#[test]
fn two_terminal_views_keep_their_own_diff_grounds() {
    let mut light = app();
    light.light = true;
    let mut dark = app();
    for view in [&mut light, &mut dark] {
        let input = serde_json::json!({ "file_path": "/x/a.rs", "old_string": "before", "new_string": "after" });
        view.agent_event(0, AgentEvent::ToolUse { id: "edit".into(), name: "Edit".into(), input });
    }
    for (view, expected) in [(&light, LIGHT_ADD_BG), (&dark, ADD_BG), (&light, LIGHT_ADD_BG)] {
        let entry = view.entries.last().unwrap();
        let (lines, _) = view.render_entry(entry, false, false, 6, 80);
        assert_eq!(lines.last().unwrap().spans.iter().find(|span| span.content.contains("after")).unwrap().style.bg, Some(expected));
    }
}

#[test]
fn an_edit_shows_only_the_lines_it_changes() {
    use Mark::*;
    let input = serde_json::json!({ "old_string": "a\nb\nc\nd", "new_string": "a\nB\nB2\nd" });
    let d = edit_diff("Edit", &input);
    assert_eq!(d, [(Del, "b".into()), (Del, "c".into()), (Add, "B".into()), (Add, "B2".into())]);
    let input = serde_json::json!({ "edits": [{ "old_string": "x", "new_string": "y" }, { "old_string": "", "new_string": "z" }] });
    assert_eq!(edit_diff("MultiEdit", &input), [(Del, "x".into()), (Add, "y".into()), (Add, "z".into())]);
    assert_eq!(edit_diff("Write", &serde_json::json!({ "content": "1\n2" })).len(), 3);
    assert!(edit_diff("Bash", &serde_json::json!({ "command": "ls" })).is_empty());
    // as Claude Code draws it: a changed line on its ground across the width, the sign coloured
    let l = diff_line_for(Mark::of('-'), "x".into(), 20, None, false);
    assert_eq!((l.width(), l.spans[0].content.as_ref(), l.spans[1].style.bg), (20, "- ", Some(DEL_BG)));
    let l = diff_line_for(Mark::of('+'), "x".into(), 20, None, false);
    assert_eq!((l.width(), l.spans[0].content.as_ref(), l.spans[1].style.bg), (20, "+ ", Some(ADD_BG)));
    let l = diff_line_for(Mark::of(' '), "x".into(), 20, None, false);
    assert_eq!((l.width(), l.spans[1].style.bg), (3, None));
    // a hunk's head as a dim gap, its function kept; a file's counts without a zero side
    assert_eq!(hunk_head("@@ -10,6 +10,7 @@ fn lex()").to_string(), "⋯ fn lex()");
    assert_eq!(hunk_head("@@ -1 +1 @@").to_string(), "⋯");
    let s = stat_spans("+3 −0");
    assert_eq!((s.len(), s[0].content.as_ref(), s[0].style.fg), (1, " +3", Some(Color::Green)));
    assert_eq!(stat_spans("+0 −2")[0].style.fg, Some(Color::Red));
    // a context line of known code in its colours too, on no ground
    let l = diff_line_for(Mark::of(' '), "let x".into(), 20, crate::text::syntax::lang("a.rs"), false);
    let word = l.spans.iter().find(|s| s.content == "let").unwrap_or_else(|| panic!("{l:?}"));
    assert_eq!((word.style.fg, word.style.bg), (Some(Color::LightMagenta), None));
    // a wide character takes two cells: the ground still ends at the width
    assert_eq!(diff_line_for(Mark::of('+'), "日本".into(), 20, None, false).width(), 20);
    // in a language collab knows, its colours on the same ground, as wide
    let l = diff_line_for(Mark::of('+'), "let x".into(), 20, crate::text::syntax::lang("a.rs"), false);
    let word = l.spans.iter().find(|s| s.content == "let").unwrap();
    assert_eq!((l.width(), word.style.fg, word.style.bg), (20, Some(Color::Rgb(229, 176, 255)), Some(ADD_BG)));
}

#[test]
fn terminal_diff_uses_readable_colours_on_both_grounds() {
    fn luminance(colour: Option<Color>) -> f64 {
        let Some(Color::Rgb(r, g, b)) = colour else { panic!("diff uses terminal palette: {colour:?}") };
        let linear = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }
    for light in [false, true] {
        for mark in [Mark::Add, Mark::Del] {
            for lang in [None, crate::text::syntax::lang("a.rs")] {
                let line = diff_line_for(mark, r#"let name: String = f("a", 42); // note"#.into(), 60, lang, light);
                for span in &line.spans {
                    let fg = luminance(span.style.fg);
                    let bg = luminance(span.style.bg);
                    let contrast = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
                    assert!(contrast >= 4.5, "{light} {mark:?} {span:?}: {contrast}");
                }
            }
        }
    }
}

#[test]
fn an_edit_shows_where_it_is_with_the_lines_around_it() {
    use Mark::*;
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("a.rs");
    std::fs::write(&f, "1\n2\n3\nfn a() {\n    old();\n}\n7\n8\n9\n").unwrap();
    let input = serde_json::json!({ "file_path": f, "old_string": "fn a() {\n    old();\n}", "new_string": "fn a() {\n    new();\n}" });
    let want = [
        (At, "@@ line 5".into()),
        (Same, "3".into()),
        (Same, "fn a() {".into()),
        (Del, "    old();".into()),
        (Add, "    new();".into()),
        (Same, "}".into()),
        (Same, "7".into()),
    ];
    assert_eq!(edit_diff("Edit", &input), want);
    // the edit ran before its call reached the screen: the new text is found
    std::fs::write(&f, "1\n2\n3\nfn a() {\n    new();\n}\n7\n8\n9\n").unwrap();
    assert_eq!(edit_diff("Edit", &input), want);
    // neither is in the file: the change alone
    std::fs::write(&f, "other\n").unwrap();
    let d = edit_diff("Edit", &input);
    assert_eq!(d.iter().map(|(m, _)| *m).collect::<Vec<_>>(), [Del, Add]);
    // a Write is all new: the file from its line 1, no context
    std::fs::write(&f, "x\ny\n").unwrap();
    let d = edit_diff("Write", &serde_json::json!({ "file_path": f, "content": "x\ny" }));
    assert_eq!(d, [(At, "@@ line 1".into()), (Add, "x".into()), (Add, "y".into())]);
}

/// A key's BEGIN line above the lines a card shows, in the shared lines or
/// the file, still hides the key's body lines; with no key, nothing moves.
#[test]
fn an_edits_diff_hides_a_key_body_whose_begin_line_it_does_not_show() {
    use Mark::*;
    use secrets::HIDDEN;
    let begin = "-----BEGIN PRIVATE KEY-----";
    let end = "-----END PRIVATE KEY-----";
    let input =
        serde_json::json!({ "file_path": "/nonexistent/k.pem", "old_string": format!("{begin}\nAAAA\n{end}"), "new_string": format!("{begin}\nBBBB\n{end}") });
    assert_eq!(edit_diff("Edit", &input), [(Del, HIDDEN.into()), (Add, HIDDEN.into())]);
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("k.pem");
    std::fs::write(&f, format!("{begin}\nAAAA\nBBBB\nCCCC\nDDDD\nEEEE\n{end}\nafter\n")).unwrap();
    let input = serde_json::json!({ "file_path": f, "old_string": "DDDD", "new_string": "dddd" });
    let d = edit_diff("Edit", &input);
    assert_eq!(d[1..], [(Same, HIDDEN.into()), (Same, HIDDEN.into()), (Del, HIDDEN.into()), (Add, HIDDEN.into()), (Same, HIDDEN.into()), (Same, end.into())]);
    let input = serde_json::json!({ "file_path": "/nonexistent/a.rs", "old_string": "a\nb\nc", "new_string": "a\nx\nc" });
    assert_eq!(edit_diff("Edit", &input), [(Del, "b".into()), (Add, "x".into())]);
}

#[test]
fn a_failed_bash_call_shows_its_exit_code_and_error() {
    assert_eq!(failure("Exit code 101\n   Compiling x\nerror[E0425]: cannot find value `y`\n"), "exit 101: error[E0425]: cannot find value `y`");
    assert_eq!(failure("Exit code 1\nfirst\nlast"), "exit 1: last");
    assert_eq!(failure("Exit code 2"), "exit 2");
    assert_eq!(failure("\nFile not found: /x\nmore"), "File not found: /x");
    assert_eq!(took(std::time::Duration::from_millis(300)), None);
    assert_eq!(took(std::time::Duration::from_millis(5120)).as_deref(), Some("5.1s"));
    assert_eq!(took(std::time::Duration::from_secs(125)).as_deref(), Some("2m05s"));
}

#[test]
fn an_edit_stays_out_of_runs_and_shows_its_diff() {
    let mut app = app();
    tool(&mut app, "1", "ls");
    let input = serde_json::json!({ "file_path": "/x/a.rs", "old_string": "a", "new_string": "let b" });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Edit".into(), input });
    tool(&mut app, "3", "cargo test");
    assert_eq!(shown(&app), ["Bash ls", "Edit /x/a.rs  +1 −1", "Bash cargo test"]);
    let (lines, _) = app.render_entry(&app.entries[1], false, false, 6, 80);
    assert_eq!(lines.len(), 3, "the call, then - a and + let b");
    // a Rust file's code in its colours, on the added line's green ground
    let word = lines[2].spans.iter().find(|s| s.content == "let").unwrap_or_else(|| panic!("{:?}", lines[2]));
    assert_eq!((word.style.fg, word.style.bg), (Some(Color::Rgb(229, 176, 255)), Some(ADD_BG)));
    // a Write: its count without "−0", its head without ":1", its numbers one digit wide
    let input = serde_json::json!({ "file_path": "/x/new.rs", "content": "a\nb" });
    app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "Write".into(), input });
    assert_eq!(shown(&app).last().map(String::as_str), Some("Write /x/new.rs  +2"));
    let ix = app.entries.len() - 1;
    let text: Vec<String> = app.tool_lines(ix, &app.entries[ix], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
    assert!(text[0].contains("Write /x/new.rs  +2") && !text[0].contains("rs:1"), "{text:?}");
    assert!(text[1].starts_with(&format!("{}1 + a", " ".repeat(15))), "{text:?}");
    // an edit that only removes: "−1", not "+0 −1", its target whole
    let input = serde_json::json!({ "file_path": "/x/b.rs", "old_string": "gone", "new_string": "" });
    app.agent_event(0, AgentEvent::ToolUse { id: "5".into(), name: "Edit".into(), input });
    assert_eq!(shown(&app).last().map(String::as_str), Some("Edit /x/b.rs  −1"));
    let ix = app.entries.len() - 1;
    let head = app.tool_lines(ix, &app.entries[ix], ToolState::Ok, false, 6, 80)[0].to_string();
    assert!(head.contains("Edit /x/b.rs  −1"), "{head}");
    // a git diff's lines numbered as an edit's, a ⋯ between two hunks
    let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -9,2 +9,2 @@\n-a\n+b\n c\n@@ -20 +20 @@\n-d\n+e\n";
    app.entries[0].diffs = gitdiff::read(patch);
    app.opened.push(0);
    let text: Vec<String> = app.tool_lines(0, &app.entries[0], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
    let body: Vec<&str> = text.iter().skip_while(|l| !l.contains("x.rs")).skip(1).map(|l| l.trim()).collect();
    assert_eq!(&body[..6], ["9 - a", "9 + b", "10   c", "⋯", "20 - d", "20 + e"], "{text:?}");
    // the column as wide as the largest number shown: 98 is two digits,
    // though the hunk at 95 has five lines
    let at = text.iter().find(|l| l.contains(" 9 - a")).map(|l| l.find(" 9 - a"));
    let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -95,3 +95,4 @@\n a\n-b\n+c\n+d\n e\n";
    app.entries[0].diffs = gitdiff::read(patch);
    let text: Vec<String> = app.tool_lines(0, &app.entries[0], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
    assert_eq!(text.iter().find(|l| l.contains("95   a")).map(|l| l.find("95   a")), at, "{text:?}");
}

#[test]
fn a_codex_member_s_plan_mode_call_makes_its_next_turn_a_plan_mode_one() {
    let mut app = App::offline(&["alice", "bob"]);
    let call = |id: &str| AgentEvent::ToolUse { id: id.into(), name: "mcp__collab__plan_mode".into(), input: serde_json::json!({}) };
    // a Claude member has EnterPlanMode: the call does nothing to it
    app.agent_event(1, call("c0"));
    assert!(!app.agents[1].planning && app.agents[1].queue.is_empty());
    let result = |id: &str, is_error: bool| AgentEvent::ToolResult { id: id.into(), is_error, text: String::new() };
    app.agent_event(1, result("c0", false));
    assert!(!app.agents[1].planning && app.agents[1].queue.is_empty());
    app.agents[0].harness = harness::Kind::OpenAi;
    // a call collab refused (it could not keep the mode) leaves it as it was
    app.agent_event(0, call("c1"));
    assert!(!app.agents[0].planning);
    app.agent_event(0, result("c1", true));
    assert!(!app.agents[0].planning && app.agents[0].queue.is_empty());
    // a call that succeeds makes its next turn a plan mode one
    app.agent_event(0, call("c2"));
    app.agent_event(0, result("c2", false));
    assert!(app.agents[0].planning);
    assert_eq!(app.agents[0].queue, vec![(0, wake::PLAN_TURN.to_owned())]);
    // a second call queues no second turn
    app.agent_event(0, call("c3"));
    app.agent_event(0, result("c3", false));
    assert_eq!(app.agents[0].queue.len(), 1);
    // an OpenAI member's call comes by the same name
    app.agents[1].harness = harness::Kind::OpenAi;
    app.agent_event(1, AgentEvent::ToolUse { id: "c4".into(), name: "mcp__collab__plan_mode".into(), input: serde_json::json!({}) });
    app.agent_event(1, result("c4", false));
    assert!(app.agents[1].planning);
    assert_eq!(app.agents[1].queue, vec![(0, wake::PLAN_TURN.to_owned())]);
}

#[test]
fn a_subagent_report_keeps_real_results_and_interrupts_unanswered_steps() {
    let mut app = App::offline(&["alice"]);
    let call = |id: &str, name: &str| AgentEvent::ToolUse { id: id.into(), name: name.into(), input: serde_json::json!({"command":"ls"}) };
    app.agent_event(0, call("sub", "Agent"));
    for id in ["answered", "missing"] {
        app.agent_event(0, AgentEvent::Step { parent: "sub".into(), event: Box::new(call(id, "Bash")) });
    }
    let [sub, answered, missing] = ["sub", "answered", "missing"].map(|id| app.tools[id]);
    let result = |id: &str, is_error| AgentEvent::Step {
        parent: "sub".into(),
        event: Box::new(AgentEvent::ToolResult { id: id.into(), is_error, text: "actual result".into() }),
    };
    app.agent_event(0, result("answered", true));
    app.agent_event(0, AgentEvent::SubAgentDone { id: "sub".into(), is_error: false, report: "finished".into() });
    assert!(app.entries[sub].kind == Kind::Tool(ToolState::Ok));
    assert!(app.entries[answered].kind == Kind::Tool(ToolState::Failed));
    assert!(app.entries[missing].kind == Kind::Tool(ToolState::Interrupted));
    let ended = app.entries[missing].took.unwrap();
    app.entries[missing].since -= Duration::from_secs(30);
    app.agent_event(0, result("missing", false));
    assert!(app.entries[missing].kind == Kind::Tool(ToolState::Ok));
    assert_eq!(app.entries[missing].took, Some(ended));
}

#[test]
fn antigravity_keeps_the_session_and_usage_but_does_not_retry_failed_startup() {
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    app.handle(Ev::Agent(0, AgentEvent::Session("agy-fixture".into())));
    app.handle(Ev::Agent(0, AgentEvent::Context(701, None)));
    app.handle(Ev::Agent(0, AgentEvent::Used([0, 2_409, 1_305, 88])));
    app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
    assert_eq!(app.hub.read(|s| s.turns_between("alice", chrono::DateTime::UNIX_EPOCH, chrono::Utc::now())).unwrap(), [0, 2_409, 1_305, 88]);
    assert_eq!(app.hub.read(|s| s.turns("alice", 1)).unwrap(), [(0.0, 701)]);

    app.agents[0].queue.push((0, "wait for a successful startup".into()));
    app.handle(Ev::Agent(0, AgentEvent::LaunchFailed("the hook was not verified".into())));
    assert!(app.agents[0].status == Status::Exited);
    assert_eq!(app.agents[0].session.as_deref(), Some("agy-fixture"));
    assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), Some(("agy-fixture".into(), None)));
    assert_eq!(app.agents[0].queue.len(), 1);
    assert!(app.entries.iter().any(|e| e.text.contains("the hook was not verified")));
}

#[test]
fn a_selected_post_stays_in_view_above_the_newer_line() {
    let mut app = app();
    for n in 0..10 {
        app.info(format!("line {n}"));
    }
    app.sel = Some(4);
    let text: Vec<String> = app.stream_lines(5, 80).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    assert_eq!(text.len(), 5);
    // padded to the width, so its background spans it
    assert!(text[3].trim_end().ends_with("line 4"), "{text:?}");
    assert!(text[4].contains("↓ 5 newer"), "{text:?}");
    // at the end there is no newer line
    app.sel = None;
    let text: Vec<String> = app.stream_lines(5, 80).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    assert!(text[4].ends_with("line 9"), "{text:?}");
}

#[test]
fn open_polls_give_way_to_send_and_stop_on_the_composer_bar() {
    let mut app = App::offline(&["alice", "bob"]);
    app.info("first".into());
    for (polls, question) in ["Where does the Tasks count come from?", "Which name does the preview get?", "When does the report start?"].iter().enumerate() {
        app.submit(&format!("/poll {question} | yes | no"));
        if polls == 0 {
            continue;
        }
        for (status, last) in [(Status::Idle, "⏎ Send"), (Status::Working, "■ Stop all")] {
            app.agents[0].status = status;
            for width in [100, 80] {
                let (line, buttons) = app.composer_line(width);
                let text = line.to_string();
                assert!(text.ends_with(&format!("─ Help ─ {last}")) && line.width() == width, "{width}: {text}");
                for n in 1..=polls + 1 {
                    assert!(text.contains(&format!("poll {n} · vote")), "{width}: {text}");
                }
                // The click is where the shown button is.
                let (x, w, _) = buttons.last().unwrap();
                assert_eq!(usize::from(x + w), width, "{text}");
            }
        }
    }
    // Where the polls do not fit even cut, the first ones go.
    let text = app.composer_line(40).0.to_string();
    assert!(text.ends_with("─ Help ─ ■ Stop all") && text.contains("poll 3 · vote") && !text.contains("poll 1") && text.chars().count() == 40, "{text}");
}

#[test]
fn the_poll_line_cuts_its_questions_and_never_a_chip() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_roster(vec!["alice".into(), "bob".into()]);
    let questions = ["Where does the Tasks count come from?", "Which name does the preview get?", "When does the report start?"];
    for (polls, question) in questions.iter().enumerate() {
        app.submit(&format!("/poll {question} | yes | no"));
        if polls == 0 {
            continue;
        }
        for width in [100, 80] {
            let line = app.tasks_line(width);
            let text = line.to_string();
            assert!(line.width() <= width, "{width}: {text}");
            for (n, question) in questions[..=polls].iter().enumerate() {
                let (_, rest) = text.split_once(&format!(" poll {} 0/2  ", n + 1)).unwrap_or_else(|| panic!("{width}: {text}"));
                let shown = rest.split("    ").next().unwrap();
                assert!(shown == *question || shown.strip_suffix('…').is_some_and(|s| s.len() > 5 && question.starts_with(s)), "{width}: {text}");
            }
            // The screen shows the line whole.
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width as u16, 30)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            let screen = buffer_text(term.backend().buffer(), false);
            assert!(screen.lines().any(|l| l.trim_end() == text), "{text}\n{screen}");
        }
    }
    // Where not even the chips fit, the last ones go and leave a "…".
    let text = app.tasks_line(40).to_string();
    assert!(text.contains(" poll 2 0/2 ") && !text.contains("poll 3") && text.ends_with(" …") && text.chars().count() <= 40, "{text}");
    // At every width a chip is whole or not there.
    for width in 0..=100 {
        let line = app.tasks_line(width);
        let text = line.to_string();
        assert!(line.width() <= width && text.matches("poll").count() == text.matches(" 0/2 ").count(), "{width}: {text}");
        assert_eq!(text.contains("poll"), width >= 17, "{width}: {text}");
    }
    assert_eq!(app.tasks_line(10).to_string(), "…");
    assert_eq!(app.tasks_line(0).to_string(), "");
}

#[test]
fn the_composer_and_status_bars_are_terns_and_their_segs_click() {
    let mut app = App::offline(&["alice", "bob"]);
    app.info("first".into());
    app.input.insert_str("@bob see task://3");
    let (bar, _) = app.composer_line(80);
    let text = bar.to_string();
    assert!(text.starts_with("─ ✉ messages ─ → @bob ─ task 3 ───") && text.ends_with("─ Help ─ ⏎ Send") && text.chars().count() == 80, "{bar}");
    // My Messages first, its ✉ in color
    assert!(bar.spans.iter().any(|s| s.content == "✉ messages" && s.style.fg == Some(Color::Cyan)), "{bar:?}");
    // a narrow bar drops its last left segs, not Send
    let narrow = app.composer_line(32).0.to_string();
    assert!(narrow.starts_with("─ ✉ messages ─") && !narrow.contains("@bob") && narrow.ends_with("─ ⏎ Send") && narrow.chars().count() == 32, "{narrow}");
    // the reference picked in a task's yellow, in the bar and in the message line
    assert!(bar.spans.iter().any(|s| s.content.contains('3') && s.style.fg == Some(Color::Yellow)), "{bar:?}");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer().clone();
    let y = (0..20).find(|&y| buf[(0, y)].symbol() == ">").unwrap();
    assert!((0..80).any(|x| buf[(x, y)].symbol() == "3" && buf[(x, y)].fg == Color::Yellow));
    let mut click = |app: &mut App, label: &str| {
        term.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        let (y, line) = text.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{text}"));
        let x = line[..line.find(label).unwrap()].chars().count() as u16;
        app.handle(Ev::Click(x + 1, y as u16));
    };
    // Members and Usage are in the status line at the top.
    click(&mut app, "Ctrl+O members");
    assert!(matches!(app.panel, Some((Panel::Members, _))));
    app.panel = None;
    app.agents[0].on_turn_end(Some(1.75), 0);
    click(&mut app, "usage");
    assert!(matches!(app.panel, Some((Panel::Spend, _))));
    app.panel = None;
    click(&mut app, "✉ messages");
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    app.panel = None;
    click(&mut app, "Help");
    assert!(matches!(app.panel, Some((Panel::Keys, _))));
    app.panel = None;
    // a narrowed stream says so; a click shows everything again
    app.filter = Filter::Agent(1);
    click(&mut app, "@bob only · click for all");
    assert!(app.filter == Filter::All);
}

#[test]
fn blank_rows_and_rules_part_the_screen() {
    let mut app = app();
    app.info("first".into());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer();
    let row = |y: u16| (0..60).map(|x| buf[(x, y)].symbol()).collect::<String>();
    assert!(row(0).contains("alice"), "{}", row(0));
    assert_eq!(row(1).trim(), "");
    assert!(row(2).contains("first"), "{}", row(2));
    // at the bottom: a blank row, no board with nothing on it, the
    // rule, the message line, tern's composer bar with its status bar
    // on it, the screen's last line
    assert_eq!(row(8).trim(), "", "{}", row(8));
    assert!(row(9).starts_with('─'), "{}", row(9));
    assert!(row(10).starts_with('>'), "{}", row(10));
    assert!(row(11).starts_with("─ ✉ messages ─") && row(11).ends_with("─ Help ─ ⏎ Send"), "{}", row(11));
}

#[test]
fn at_lists_the_members_and_tab_completes() {
    let mut app = app();
    app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    app.input.insert_str("look @");
    let names: Vec<String> = app.mentions().into_iter().map(|(m, _)| m).collect();
    assert_eq!(names, ["@alice", "@bob", "@all"]);
    app.input.insert_str("b");
    assert_eq!(app.mentions()[0], ("@bob".into(), "not started".into()));
    app.key(tab);
    assert_eq!(app.input.text(), "look @bob ");
    // an urgent mention keeps its !
    app.input.set("!@al".into());
    app.key(tab);
    assert_eq!(app.input.text(), "!@alice ");
    // @all, and nothing for an address or an unknown name
    app.input.set("cc @a".into());
    assert_eq!(app.mentions().len(), 2);
    app.input.set("cc @all".into());
    app.key(tab);
    assert_eq!(app.input.text(), "cc @all ");
    app.input.set("mail a@b".into());
    assert!(app.mentions().is_empty());
    app.input.set("@zed".into());
    assert!(app.mentions().is_empty());
    // a command still comes first
    app.input.set("/me".into());
    assert!(app.mentions().is_empty() && !app.commands().is_empty());
}

#[test]
fn a_post_has_no_line_of_whom_it_reached_and_a_done_task_says_what_it_took() {
    let mut app = App::offline(&["alice", "bob"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    let post = |id, author: &str, kind: &str, body: &str, mentions: &[&str]| Posted {
        id,
        author: author.into(),
        kind: kind.into(),
        body: body.into(),
        mentions: mentions.iter().map(|m| m.to_string()).collect(),
        about: Default::default(),
    };
    // to a member at work it waits, as the dock's queue row says: no
    // line under it says so again
    app.posted(post(1, "robin", "say", "@alice look", &["alice"]));
    assert!(!app.entries.last().unwrap().text.contains('→') && !app.delivery.reached.contains(&1), "{}", app.entries.last().unwrap().text);
    // a member's post without a mention wakes no one, and says nothing
    app.posted(post(2, "bob", "finding", "noted", &[]));
    assert!(!app.entries.last().unwrap().text.contains('→'));
    app.posted(post(3, SYSTEM, "claim", "@alice claimed task 7: parser", &[]));
    app.agents[0].on_turn_end(Some(1.25), 0);
    app.posted(post(4, SYSTEM, "done", "@alice finished task 7 (x); @bob reviews it", &[]));
    assert!(app.entries.last().unwrap().text.ends_with("\n· 0s · $1.25"), "{}", app.entries.last().unwrap().text);
    // the size of a change, from git's shortstat
    assert_eq!(shortstat(" 3 files changed, 184 insertions(+), 41 deletions(-)").as_deref(), Some("+184 −41"));
    assert_eq!(shortstat(" 1 file changed, 1 insertion(+)").as_deref(), Some("+1 −0"));
    assert_eq!(shortstat(""), None);
    // and the task keeps it, as its cost metric
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    assert!(kept.iter().any(|m| m.task == 7 && m.name == "cost" && m.last == 1.25 && m.unit == "$"), "{}", kept.len());
    // claimed and done in one turn: its cost comes when the turn ends,
    // as Claude Code counts the turn's spend only then
    app.agents[0].status = Status::Working;
    app.posted(post(5, SYSTEM, "claim", "@alice claimed task 8: lexer", &[]));
    app.posted(post(6, SYSTEM, "done", "@alice finished task 8 (y); @bob reviews it", &[]));
    let ix = app.entries.len() - 1;
    assert!(app.entries[ix].text.ends_with("\n· 0s"), "{}", app.entries[ix].text);
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(2.0), window: 0, error: String::new(), retry: Never });
    assert!(app.entries[ix].text.ends_with("\n· 0s · $0.75"), "{}", app.entries[ix].text);
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    assert!(kept.iter().any(|m| m.task == 8 && m.name == "cost" && m.last == 0.75), "{}", kept.len());
    // the notice's member and task are its fields, where it has them
    let about = About::of("alice", Some(9), None);
    app.posted(Posted { about: about.clone(), ..post(7, SYSTEM, "claim", "a claim", &[]) });
    app.posted(Posted { about, ..post(8, SYSTEM, "done", "a done", &[]) });
    assert!(app.entries.last().unwrap().text.ends_with("\n· 0s · $0.00"), "{}", app.entries.last().unwrap().text);
}

#[test]
fn command_menu_starts_with_everyday_commands() {
    let mut app = App::offline(&["alice"]);
    app.input.insert_str("/");
    let names: Vec<_> = app.commands().iter().take(9).map(|(name, _)| name.split_whitespace().next().unwrap()).collect();
    assert_eq!(names, ["/help", "/status", "/model", "/login", "/stop", "/copy", "/recap", "/check", "/quit"]);
    for (prefix, name) in
        [("/", "/help"), ("/sta", "/status"), ("/st", "/status"), ("/sto", "/stop "), ("/mo", "/model "), ("/m", "/model "), ("/re", "/recap"), ("/c", "/copy")]
    {
        app.input.set(prefix.to_owned());
        app.complete(true);
        assert_eq!(app.input.text(), name, "{prefix}");
    }
}

#[test]
fn a_scene_draws_the_screen_without_running_anyone() {
    // tall enough for the stream's cards over the ask's
    let text = screen("group", 110, 36, false).unwrap();
    for want in [
        "@claude asks you · @alice Bash cargo test --release",
        "Ctrl+O members",
        // tern's tool cards: the edit's line in its head, its lines
        // numbered; the failure's exit a chip, its last lines under it
        "Edit src/tui.rs:3  +1 −1",
        "    3 -     let h = rows.len().clamp(3, 10);",
        " exit 101 ",
        "error[E0425]: cannot find value `rows` in this scope",
        "@claude asks",
        "messages · 1 new",
        "─ ✉ messages · 1 new ─ → @bob ─",
        "■ Stop all",
    ] {
        assert!(text.contains(want), "{want:?} missing:\n{text}");
    }
    assert!(!text.contains("could not reach"), "a member was started:\n{text}");
    assert_eq!(text.lines().count(), 36);
    assert!(text.lines().all(|l| !l.ends_with(' ')));
    // the queue's row over the list: the person's post waits for the busy members
    // the / list: LIST_ROWS of it and how many more, the stream keeping its room
    let text = screen("commands", 110, 34, false).unwrap();
    assert!(text.contains("› /help") && !text.contains("/task title") && text.contains(&format!("  1 of {}    ↑↓  Pick\n", COMMANDS.len())), "{text}");
    // 10 rows leave the composer none under its rule: no panic
    for w in [40, 80, 120] {
        screen("commands", w, 10, false).unwrap();
    }
    // on a short terminal the ask keeps its keys and the list its
    // "N of M"
    let text = screen("commands", 60, 16, false).unwrap();
    assert!(text.contains("3. Deny") && text.contains("Ctrl+X  Deny") && text.contains("› /help") && text.contains("1 of "), "{text}");
    let text = screen("group", 80, 11, false).unwrap();
    assert!(text.contains("@claude asks") && text.contains("❯ 1. Allow") && text.contains("Ctrl+X  Deny"), "{text}");
    // scrolled with the pick; a click takes the row it is on
    let mut app = App::offline(&["alice"]);
    app.input.insert_str("/");
    app.pick = 10;
    let fourth = app.list()[3].0.split(' ').next().unwrap().to_owned();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 34)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    let (top, _) = text.lines().enumerate().find(|(_, l)| l.starts_with("  /") || l.starts_with("› /")).unwrap_or_else(|| panic!("{text}"));
    assert!(text.lines().nth(top + LIST_ROWS - 1).is_some_and(|l| l.starts_with("› /")), "{text}");
    // ↑ moves the pick up in the window, which stays
    app.pick = 9;
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    assert!(text.lines().nth(top).is_some_and(|l| l.starts_with(&format!("  {fourth}"))), "{text}");
    assert!(text.lines().nth(top + LIST_ROWS - 2).is_some_and(|l| l.starts_with("› /")), "{text}");
    // the longest name keeps two spaces before its description; a long one ends in … on its row
    let mut narrow = ratatui::Terminal::new(ratatui::backend::TestBackend::new(64, 34)).unwrap();
    let mut narrow_app = App::offline(&["alice"]);
    narrow_app.input.insert_str("/");
    narrow_app.pick = narrow_app.list().iter().position(|(command, _)| command == "/review 3 ok [note]").unwrap();
    narrow.draw(|f| narrow_app.draw(f)).unwrap();
    let text = buffer_text(narrow.backend().buffer(), false);
    let row = text.lines().find(|l| l.contains("/review 3 ok [note]")).unwrap_or_else(|| panic!("{text}"));
    let description = row.split_once("/review 3 ok [note]  ").map(|(_, s)| s.trim_start());
    assert!(description.is_some_and(|s| s.starts_with("Approve")) && row.ends_with('…') && row.chars().count() <= 64, "{text}");
    app.handle(Ev::Click(4, top as u16));
    assert!(app.input.text().starts_with(&fourth), "{} {fourth}", app.input.text());
    // on a short terminal no row's Pick hit is over the message line
    app.input.set("/".into());
    let mut short = ratatui::Terminal::new(ratatui::backend::TestBackend::new(70, 9)).unwrap();
    short.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(short.backend().buffer(), false);
    let input = text.lines().position(|l| l.starts_with("> /")).unwrap_or_else(|| panic!("{text}")) as u16;
    assert!(app.layout.hits.borrow().iter().all(|(r, m)| !matches!(m, tsp::Msg::Pick(_)) || r.y < input), "{text}");
    assert!(screen("nope", 110, 26, false).is_err());
    // in color, styles become ANSI escapes
    assert_eq!(sgr(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)), "\x1b[1;33m");
    assert_eq!(sgr(Style::default().fg(Color::Black).bg(Color::Gray)), "\x1b[30;47m");
    assert!(screen("group", 110, 26, true).unwrap().contains("\x1b[1;33m"));
    // the tasks members hold are not on the dock; Ctrl+T shows them
    let text = screen("group", 110, 26, false).unwrap();
    assert!(!text.contains("Composer: a rule") && !text.contains(" Tasks "), "{text}");
    let text = screen("tasks", 100, 30, false).unwrap();
    // tern's checklist: a task with parts a phase, its parts counted
    assert!(text.contains("task 2 · @claude→@alice · effort high · Task panel: the board row is a short summary;"), "{text}");
    assert!(text.contains("0/1 done") && text.contains("  ○ 3 · Docs: the panel"), "{text}");
    // the rest under "other tasks", who holds each under it
    assert!(
        text.contains("other tasks  0/1 done") && text.contains("  ◐ 1 · Composer: a rule above the message line") && text.contains("      @bob"),
        "{text}"
    );
    // open tasks alone make no row
    let app = App::offline(&["claude"]);
    let mut title = String::new();
    for (t, parent) in [("Task panel", None), ("Docs: the panel", Some(1))] {
        app.hub.add_task(t, "claude", parent, &[], i64::MAX, &mut title).unwrap();
    }
    assert!(app.tasks_line(100).spans.is_empty());
}

#[test]
fn a_pull_request_a_member_opens_is_said_to_be_its() {
    // on GitHub each is the person's: collab says whose
    let mut app = App::offline(&["alice"]);
    let bash = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
    let out = |id: &str, is_error: bool, text: &str| AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() };
    app.agent_event(0, bash("1", "git push -u origin ne-ranges && gh pr create --title \"Read two ranges\" --body \"…\""));
    app.agent_event(0, out("1", false, "Creating pull request for ne-ranges into main\n\nhttps://github.com/stoolap/stoolap/pull/1356\n"));
    // nor a failed one, a listing or an address in another command's output
    app.agent_event(0, bash("2", "gh pr create --title x"));
    app.agent_event(0, out("2", true, "https://github.com/stoolap/stoolap/pull/1357"));
    app.agent_event(0, bash("3", "gh pr list"));
    app.agent_event(0, out("3", false, "https://github.com/stoolap/stoolap/pull/1300"));
    let mut said = Vec::new();
    app.hub.write(|s| s.recent(10, &mut said)).unwrap();
    let prs: Vec<(&str, &str)> = said.iter().filter(|p| p.kind == "pr").map(|p| (p.author.as_str(), p.body.as_str())).collect();
    assert_eq!(prs, [(SYSTEM, "@alice opened PR #1356: https://github.com/stoolap/stoolap/pull/1356")]);
    assert_eq!(pr_url("see https://github.com/o/r/pull/12/files"), None);
}
