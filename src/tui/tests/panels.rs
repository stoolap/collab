use super::*;

#[test]
fn tape_takes_keys_before_my_messages_and_the_composer() {
    let mut app = app();
    app.tape = true;
    let inbox = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
    app.key(inbox);
    app.key(KeyEvent::from(KeyCode::Char('x')));
    assert!(app.tape && app.panel.is_none() && app.input.is_empty());
    app.key(KeyEvent::from(KeyCode::Esc));
    app.key(inbox);
    assert!(app.panel == Some((Panel::Inbox, 0)));
    app.key(inbox);
    app.key(KeyEvent::from(KeyCode::Char('x')));
    assert_eq!(app.input.text(), "x");
}

#[test]
fn members_effort_label_preserves_explicit_levels_and_names_the_default() {
    for claude in ["default · Claude Code's own", "default, Claude Code's own"] {
        assert_eq!(members_effort_label(harness::Kind::Claude, "default", claude), claude);
        assert_eq!(members_effort_label(harness::Kind::OpenAi, "default", claude), "default · OpenAI model default");
        for kind in [harness::Kind::Claude, harness::Kind::OpenAi] {
            assert_eq!(members_effort_label(kind, "high", claude), "high");
        }
    }
}

#[test]
fn a_plan_read_in_my_messages_is_reviewed_with_ctrl_r() {
    // No need to find it in the stream
    let mut app = app();
    for (id, kind) in [(1, "question"), (2, "plan")] {
        app.posted(Posted {
            id,
            author: "bob".into(),
            kind: kind.into(),
            body: format!("@robin the {kind}\n\n1. the lexer"),
            mentions: vec!["robin".into()],
            about: Default::default(),
        });
    }
    let at = |app: &App, id| app.entries.iter().position(|e| e.post == id).unwrap();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 20)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
    // a question: its hint has no review, Ctrl+R is the stream's search
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    let first = at(&app, 1);
    app.read(Some(first));
    assert!(!draw(&mut app).contains("Ctrl+R review"));
    app.key(ctrl_r);
    assert!(matches!(app.panel, Some((Panel::Inbox, _))) && app.searching.is_some());
    app.searching = None;
    // a plan: its hint says Ctrl+R, which opens its Plan panel
    let second = at(&app, 2);
    app.read(Some(second));
    assert!(draw(&mut app).contains("└ Ctrl+R  Review plan    Ctrl+G  Show in stream    PgUp/PgDn  Scroll    Esc  Back ─"));
    app.key(ctrl_r);
    assert!(app.panel == Some((Panel::Plan, 0)) && app.plan.as_ref().is_some_and(|p| p.0 == at(&app, 2)));
    let s = draw(&mut app);
    assert!(s.contains("Enter  Add note") && !s.contains("Approve") && !s.contains("Send back"), "{s}");
    // at 80 columns the line drops whole keys, Ctrl+R and Esc kept
    app.panel = Some((Panel::Inbox, 0));
    let second = at(&app, 2);
    app.read(Some(second));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("┌ My messages ─") && s.contains("└ Ctrl+R  Review plan    Ctrl+G  Show in stream    Esc  Back ─"), "{s}");
}

#[test]
fn terminal_plan_approval_returns_to_the_conversation() {
    let mut app = app();
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] @robin Split the lexer".into(), "Split the lexer".into());
    app.entries[plan].post = 7;
    app.review.formal_plans.insert(7, true);
    app.input.set("group draft".into());
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.reading, Some(plan));
    app.input.set("conversation draft".into());
    app.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    assert!(matches!(app.panel, Some((Panel::Plan, _))));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
    term.draw(|frame| app.draw(frame)).unwrap();
    app.key_at(KeyEvent::from(KeyCode::Char('a')), Instant::now() + Duration::from_secs(1));
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    assert_eq!(app.reading, Some(plan));
    assert_eq!(app.input.text(), "conversation draft");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!(app.reading, None);
    assert_eq!(app.input.text(), "group draft");
}

#[test]
fn the_wheel_scrolls_a_conversation_in_my_messages_as_pgup_and_pgdn_do() {
    // It counts up from the newest, so the wheel up goes up
    let mut app = app();
    let body: String = (1..=40).map(|n| format!("line {n}\n\n")).collect();
    app.posted(Posted {
        id: 1,
        author: "bob".into(),
        kind: "question".into(),
        body: format!("@robin {body}"),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    // a click on its row opens it, as Enter
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    app.click(Position::new(6, s.lines().position(|l| l.contains("line 1")).unwrap() as u16));
    assert!(app.reading.is_some());
    term.draw(|f| app.draw(f)).unwrap();
    assert!(app.panel_end.get() > 3 && app.panel == Some((Panel::Inbox, 0)));
    app.handle(Ev::Scroll(-1));
    assert!(app.panel == Some((Panel::Inbox, 3)));
    term.draw(|f| app.draw(f)).unwrap();
    app.key(KeyEvent::from(KeyCode::PageUp));
    assert!(app.panel == Some((Panel::Inbox, 13)));
    app.handle(Ev::Scroll(1));
    assert!(app.panel == Some((Panel::Inbox, 10)));
}

#[test]
fn my_messages_opens_on_ctrl_p_and_a_conversation_is_read_and_answered_there() {
    let mut app = app();
    let post = |id: i64, body: &str| Posted {
        id,
        author: "bob".into(),
        kind: "question".into(),
        body: body.into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    };
    app.posted(post(1, "@robin first?"));
    app.posted(post(2, "@robin second?"));
    let key = |app: &mut App, code: KeyCode, m: KeyModifiers| app.key(KeyEvent::new(code, m));
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(matches!(app.panel, Some((Panel::Inbox, 0))));
    // PgDn and the wheel stop on the last of the two
    app.panel_end.set(50);
    key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
    assert!(matches!(app.panel, Some((Panel::Inbox, 1))));
    app.handle(Ev::Scroll(1));
    assert!(matches!(app.panel, Some((Panel::Inbox, 1))));
    key(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
    // newest first: ↓ picks the first post, Enter opens it and reads it;
    // a draft waits aside
    app.input.insert_str("draft");
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!((app.reading, app.unread.clone(), app.input.text()), (Some(0), vec![1], ""));
    // what is written answers it, the composer's rule says to whom
    app.input.insert_str("yes");
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    let mut said = Vec::new();
    app.hub.read(|s| s.recent(1, &mut said)).unwrap();
    assert_eq!(said[0].body, "@bob re #1 (\"first?\"): yes");
    // Esc goes back to the list, Esc again closes it: the draft is back
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(app.panel, Some((Panel::Inbox, _))) && app.reading.is_none());
    assert_eq!(app.input.text(), "draft");
    // back on the row it opened, Enter opens it again;
    // Ctrl+G in a conversation shows it in the stream
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
    assert_eq!((app.panel.is_none(), app.sel), (true, Some(0)));
    // Ctrl+P closes it
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(app.panel.is_none());
    // an answer to the person's post is to them without their @name;
    // one to another's is not
    let mine = 10;
    app.posted(Posted { author: "robin".into(), kind: "say".into(), mentions: Vec::new(), ..post(mine, "how does it look?") });
    let answer = |id: i64, to: i64| Posted { mentions: Vec::new(), ..post(id, &format!("re://{to} it reads well")) };
    app.posted(answer(mine + 1, mine));
    app.posted(answer(mine + 2, 1));
    let inbox: Vec<String> = app.inbox().into_iter().map(|(_, _, first, ..)| first).collect();
    assert_eq!(inbox.iter().filter(|f| f.contains("it reads well")).count(), 1, "{inbox:?}");
}

/// The person's own message has no kind: one that starts with an
/// image's mark is body whole, live and after a restart, in the reply
/// panel of both front ends and the `#` list. A member's
/// post keeps its kind, its body starting with an image too.
#[test]
fn the_persons_message_has_no_kind_however_it_starts() {
    let image = "[image: /tmp/a/image.png (open it with Read)] what is this?";
    let answer = |to: i64| format!("@robin re #{to} (\"what is this?\"): [image: /tmp/b/image.png (open it with Read)] a toast");
    for restored in [false, true] {
        let mut app = app();
        let (mine, theirs) = if restored {
            let mine = app.hub.post("robin", "say", image).unwrap();
            let theirs = app.hub.post("bob", "answer", &answer(mine)).unwrap();
            assert!(app.replay());
            (mine, theirs)
        } else {
            let said = |id: i64, author: &str, kind: &str, body: String| Posted {
                id,
                author: author.into(),
                kind: kind.into(),
                body,
                mentions: vec!["robin".into()],
                about: Default::default(),
            };
            app.posted(said(1, "robin", "say", image.into()));
            app.posted(said(2, "bob", "answer", answer(1)));
            (1, 2)
        };
        let at = |app: &App, id: i64| app.entries.iter().position(|e| e.post == id).unwrap();
        let (m, t) = (at(&app, mine), at(&app, theirs));
        let (mine_at, theirs_at) = (app.surface.clock(&app.entries[m].at), app.surface.clock(&app.entries[t].at));
        assert_eq!(
            app.conversation(t),
            [(m, mine_at.clone(), image.to_owned()), (t, format!("{theirs_at} · answer"), "[image: /tmp/b/image.png (open it with Read)] a toast".to_owned())],
            "restored: {restored}"
        );
        // the terminal's reply panel: the person's head is the time alone
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.reading, Some(t));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let shown = buffer_text(term.backend().buffer(), false);
        let head = shown.lines().find(|l| l.contains(&format!("you  {mine_at}"))).unwrap_or_else(|| panic!("{shown}"));
        assert!(!head.contains("image"), "{shown}");
        app.key(KeyEvent::from(KeyCode::Esc));
        app.key(KeyEvent::from(KeyCode::Esc));
        // the `#` list shows its first line whole
        app.input.set("re #".into());
        let listed = app.list();
        assert!(listed.iter().any(|(r, l)| *r == format!("re://{mine}") && l.starts_with("@robin · [image: /tmp/a/")), "{listed:?}");
        // a picked re:// chip's hover card: the same first line, and a
        // member's post without its kind
        let card = |i: usize| {
            let e = &app.entries[i];
            crate::app::refs::card("re", e.post as u64, &[], || None, &[], || Some((e.who.clone(), e.first_line().to_owned())), 0)
        };
        assert_eq!(card(m), Some((image.to_owned(), format!("@robin · #{mine}"))));
        assert_eq!(card(t), Some((answer(mine), format!("@bob · #{theirs}"))));
        // the chip's colour and card are in web/registry.json: view() checks it
        app.input.set(format!("see re://{mine} "));
        let bar: String = app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect();
        assert!(bar.contains("\"decor\"") && bar.contains("\"hovercard\""), "{bar}");
    }
}

#[test]
fn spend_draws_the_costs_the_limits_and_activity() {
    assert_eq!(meter(0.5, 4), "██░░");
    // a full block at the top given, or the highest; a bar two columns
    assert_eq!(spark(&[1.0, 2.0], 0.0, 80), "▅▅ ██ ");
    assert_eq!(spark(&[50.0], 100.0, 80), "▅▅ ");
    // the last that fit in the width
    assert_eq!(spark(&[1.0, 2.0, 2.0], 0.0, 2), "██");
    let mut app = app();
    app.submit("/spend");
    assert!(matches!(app.panel, Some((Panel::Spend, 0))));
    let text = screen("spend", 80, 70, false).unwrap();
    assert!(!text.contains("tool calls per 10 minutes"), "{text}");
    for said in [
        "┌ Usage ─",
        "└ ↑↓  Scroll    ←→  Show details    Enter  Hide details    Esc  Close ─",
        "Usage · $8.60 · 3.5M tok",
        "Reported USD per merge · $3.15 (mean of 4)",
        "│OpenAI   ",
        "│ChatGPT plan · subscription   ",
        "│Claude   ",
        "│Claude plan · subscription   ",
        "5-hour limit  ████████████████░░░░ 80%",
        "│Activity",
        "longest streak",
        "Manage ChatGPT usage: https://chatgpt.com/settings/usage",
    ] {
        assert!(text.contains(said), "{said}\n{text}");
    }
    let bob = text.lines().find(|row| row.contains("@bob · 95% · 190k of 200k tokens")).unwrap();
    let alice = text.lines().find(|row| row.contains("@alice · 41% · 82k of 200k tokens")).unwrap();
    assert!(bob.contains("Claude plan") && bob.contains("$2.20 reported") && !alice.contains('$'), "{text}");
    assert!(text.contains("3.4M in (84% cached)"), "{text}");
    let value_end = |row: &str| Span::raw(row.trim_end_matches('│').trim_end()).width();
    assert_eq!(value_end(bob), value_end(alice));
    assert!(text.find(alice).unwrap() < text.find("Manage ChatGPT usage").unwrap(), "{text}");
}

#[test]
fn the_queue_shows_over_the_composer_and_alt_up_takes_the_newest_back() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    let id = app.hub.post("robin", "say", "@alice wait, not that").unwrap();
    let body = "@alice wait, not that";
    app.posted(Posted { id, author: "robin".into(), kind: "say".into(), body: body.into(), mentions: vec!["alice".into()], about: Default::default() });
    app.held.push(("bob".into(), id, format!("[collab] #{id} @robin wrote to you:\n{body}")));
    let text: Vec<String> = app.queue_lines(100).iter().map(|l| l.0.to_string()).collect();
    assert_eq!(text, [" ↳ @alice wait, not that  waits for @alice @bob   steer   Alt+↑ edit "]);
    // Tab's suggestion is in the editor; the older one has a click target above it.
    let now = Instant::now();
    app.remember_suggestion("alice", "go on", now);
    app.remember_suggestion("bob", "merge it", now);
    assert_eq!(app.queue_lines(100)[1].0.to_string(), "  @alice go on");
    // a click on a button does what tern's does
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut click = |app: &mut App, label: &str| {
        term.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        let (y, line) = text.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{text}"));
        let x = line[..line.find(label).unwrap()].chars().count() as u16;
        app.handle(Ev::Click(x + 1, y as u16));
    };
    click(&mut app, "@alice go on");
    assert_eq!(app.input.text(), "@alice go on");
    app.input.clear();
    click(&mut app, "Alt+↑ edit");
    assert!(app.queued().is_empty() && app.queue_lines(100).iter().all(|l| !l.0.to_string().contains('↳')));
    assert_eq!(app.input.text(), body);
}

/// Only the person's own post makes the member's next turn one
/// it guesses their next message after; a member's post does not.
#[test]
fn only_the_person_s_post_asks_for_a_suggestion_after_the_turn() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Working;
    let post = |id, author: &str, to: &str| Posted {
        id,
        author: author.into(),
        kind: "say".into(),
        body: format!("@{to} look"),
        mentions: vec![to.into()],
        about: Default::default(),
    };
    app.posted(post(1, "bob", "alice"));
    assert!(app.agents[0].asked.is_empty());
    app.posted(post(2, "robin", "bob"));
    assert_eq!(app.agents[1].asked, [(2, "robin".to_owned())]);
    assert!(app.agents[0].asked.is_empty());
}

#[test]
fn direct_and_queued_answers_ignore_the_ordinary_read_cursor() {
    use crate::runtime::hub::saved_test_answer;
    for queued in [false, true] {
        let mut app = App::offline(&["ann", "bob"]);
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Suggests(sent.clone())));
        app.agents[0].status = if queued { Status::Working } else { Status::Idle };
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        let slot = app.hub.join("ann").unwrap();
        let id = saved_test_answer(&app.hub, "ann");
        let _opening = rx.try_recv().unwrap();
        app.hub.set_seen(slot, id);
        app.posted(rx.try_recv().unwrap());
        if queued {
            assert!(sent.lock().unwrap().is_empty());
            app.agents[0].status = Status::Idle;
            app.flush_member(0);
        }
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert!(app.agents[1].queue.is_empty());
        assert!(app.hub.read(|s| s.question_deliveries()).unwrap().is_empty());
    }
}

/// A process that takes each send and never writes it: what it was given
/// waits, as in a writer thread collab stops before it runs.
struct Unwritten(Suggests, Vec<Box<dyn FnOnce(bool) + Send>>);

impl crate::harness::Harness for Unwritten {
    fn send(&mut self, text: &str, turn: &crate::harness::Turn) -> std::io::Result<()> {
        self.0.send(text, turn)
    }
    fn written(&mut self, then: Box<dyn FnOnce(bool) + Send>) {
        self.1.push(then);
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

/// An ordinary @ wake, sent now (`tell_inner`) or from the queue
/// (`flush_member`), stores the member's read position only once its
/// program wrote the wake. A collab that stops after the program took the
/// wake and before it wrote it: on restart the message is unread, and the
/// restart wakes no one for it (poll 29).
#[test]
fn an_ordinary_wake_cut_before_its_write_is_unread_after_restart() {
    use crate::runtime::hub::Hub;
    use crate::store::{Session, init_schema};
    use std::sync::Arc;
    // as the server joins a member: its row, its slot, its stored read
    let join = |hub: &Hub| {
        let (_, seen) = hub.write(|s| s.join("ann")).unwrap();
        let slot = hub.join("ann").unwrap();
        hub.start_seen(slot, seen);
    };
    for queued in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let db = stoolap::Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let mut app = App::offline(&["ann", "bob"]);
        app.hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        // takes the wake and writes nothing: collab stops before the write
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Unwritten(Suggests(sent.clone()), Vec::new())));
        app.agents[0].status = if queued { Status::Working } else { Status::Idle };
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        join(&app.hub);
        while rx.try_recv().is_ok() {}
        let id = app.hub.post("bob", "say", "@ann run the lexer tests").unwrap();
        app.posted(rx.try_recv().unwrap());
        if queued {
            assert!(sent.lock().unwrap().is_empty());
            app.agents[0].status = Status::Idle;
            app.flush_member(0);
        }
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert!(app.hub.read(|s| s.seen_of("ann")).unwrap() < id);
        drop(app);
        db.close().unwrap();

        let db = stoolap::Database::open(&dsn).unwrap();
        let mut app = App::offline(&["ann", "bob"]);
        app.hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        assert!(app.hub.read(|s| s.seen_of("ann")).unwrap() < id);
        app.agents[0].status = Status::Idle;
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Suggests(sent.clone())));
        app.resume_held(Some(""), &[]);
        // no task to take: the restart wakes nobody for the cut message
        assert!(sent.lock().unwrap().is_empty());
        join(&app.hub);
        let (read, mark) = crate::runtime::server::read_for(&app.hub, "ann", false).unwrap();
        assert!(read.contains("run the lexer tests"), "{read}");
        // written now: a further restart has it read
        mark.written(true);
        assert!(app.hub.read(|s| s.seen_of("ann")).unwrap() >= id);
        drop(app);
        db.close().unwrap();
    }
}

#[test]
fn stop_all_remains_clickable_beside_a_pending_question() {
    let mut app = TerminalApp::new(staged("question").unwrap());
    let id = app.questions[0].id;
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    app.agents[0].status = Status::Working;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    assert!(buffer_text(term.backend().buffer(), false).contains("■ Stop all"));
    let stop = app.layout.hits.borrow().iter().find(|(_, msg)| matches!(msg, tsp::Msg::StopAll)).unwrap().0;
    app.handle(Ev::Click(stop.x, stop.y));
    assert!(app.agents[0].stopped);
    app.refresh_questions();
    assert_eq!(app.questions[0].id, id);
}

#[test]
fn unfinished_tool_bands_close_at_the_end_of_work() {
    for end in ["turn", "exit", "stop"] {
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].run_on(Box::new(Suggests(Default::default())));
        app.agents[0].status = Status::Working;
        let call = |id: &str, name: &str| AgentEvent::ToolUse { id: id.into(), name: name.into(), input: serde_json::json!({"command":"ls"}) };
        app.agent_event(0, call("a", "Bash"));
        app.agent_event(1, call("b", "Bash"));
        app.agent_event(0, call("background", "Agent"));
        app.agent_event(0, AgentEvent::ToolResult { id: "background".into(), is_error: false, text: "Async agent launched successfully.\nagentId: a1".into() });
        app.agent_event(0, AgentEvent::Step { parent: "background".into(), event: Box::new(call("child", "Bash")) });
        let [tool, other, sub, child] = ["a", "b", "background", "child"].map(|id| app.tools[id]);
        app.entries[tool].since -= Duration::from_secs(3);
        let span_width = |app: &App, ix| {
            let span = app.tape_lanes().2.into_iter().flat_map(|l| l.spans).find(|s| s.key == ix).unwrap();
            span.t1.map(|t1| t1 - span.t0)
        };
        assert!(span_width(&app, tool).is_none());
        match end {
            "turn" => app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }),
            "exit" => app.agent_event(0, AgentEvent::Exited),
            _ => app.stop_named(&["alice".into()]),
        }
        let ended = span_width(&app, tool).unwrap_or_else(|| panic!("{end} left the tool band open"));
        assert!(ended >= 3000 && app.entries[tool].kind == Kind::Tool(ToolState::Interrupted));
        let lane = |app: &App| app.tape_lanes().2.into_iter().find(|lane| lane.key == "alice").unwrap();
        let closed = lane(&app);
        // A process crash is a lane failure, unlike a turn ending or a stop.
        assert_eq!(closed.status == "failed", end == "exit");
        let span = closed.spans.iter().find(|s| s.key == tool).unwrap();
        assert!(span.label.ends_with(" · interrupted") && span.state == "ok");
        assert!(span_width(&app, other).is_none());
        for ix in [sub, child] {
            assert_eq!(span_width(&app, ix).is_some(), end == "exit", "{end}: wrong state for background work");
            let expected = if end == "exit" { ToolState::Interrupted } else { ToolState::Running };
            assert!(app.entries[ix].kind == Kind::Tool(expected), "{end}: wrong result for background work");
        }
        assert!(closed.spans.iter().all(|s| s.state != "err"));
        assert_eq!(app.subs().count(), usize::from(end != "exit"));
        let check_card = |app: &App, ix| {
            let e = &app.entries[ix];
            let term = app.tool_lines(ix, e, ToolState::Interrupted, false, 8, 80)[0].to_string();
            assert!(term.contains("■") && term.contains(&took(e.took.unwrap()).unwrap()), "{term}");
            let tern = app.transcript_node(ix, false, false, true).to_json();
            assert_eq!(tern["p"]["status"], "cancelled");
            assert_eq!(tern["p"]["took"], ended);
            assert!(["at", "age"].iter().all(|p| tern["p"].get(p).is_none()));
        };
        // A delayed tool result can fill the card, but cannot move the end.
        if end == "stop" {
            let since = app.entries[tool].since;
            app.entries[tool].since -= Duration::from_secs(30);
            check_card(&app, tool);
            app.agent_event(0, AgentEvent::ToolResult { id: "a".into(), is_error: false, text: "late result".into() });
            app.entries[tool].since = since;
            assert_eq!(span_width(&app, tool), Some(ended));
            assert!(app.entries[tool].kind == Kind::Tool(ToolState::Ok));
            assert!(app.entries[tool].detail.contains("late result"));
            let after = lane(&app);
            let span = after.spans.iter().find(|s| s.key == tool).unwrap();
            assert!(!span.label.contains("interrupted") && span.state == "ok");
        } else if end == "turn" {
            app.keep().unwrap();
            let path = app.paths.data.join(STREAM_FILE);
            let saved = std::fs::read_to_string(&path).unwrap();
            assert!(!saved.contains("Interrupted"));
            app.entries.clear();
            assert!(app.restore());
            let restored = app.entries.iter().position(|e| e.agent == Some(0) && e.text.starts_with("Bash ") && e.under.is_empty()).unwrap();
            assert_eq!(span_width(&app, restored), Some(ended));
            check_card(&app, restored);
            assert!(app.entries.iter().any(|e| e.agent == Some(1) && e.kind == Kind::Tool(ToolState::Interrupted) && e.took.is_none()));
        }
    }
}

#[test]
fn hash_lists_tasks_and_pull_requests_and_tab_writes_them() {
    let mut app = app();
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    app.hub.add_task("Release notes", "robin", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.gh_refs.borrow_mut().refs =
        vec![refs::GhRef { kind: "PR", number: 1364, state: "merged".into(), title: "Read a key row".into(), author: "ann".into(), updated: 0 }];
    app.input.insert_str("see #");
    let listed: Vec<String> = app.list().into_iter().map(|(i, _)| i).collect();
    assert_eq!(listed, ["task://1", "pr://1364"]);
    // a pull request shows with its glyph, and is sent as members' brief
    // reads it, not as a message's #N
    app.input.insert_str("key");
    app.key(tab);
    assert_eq!(app.input.text(), "see ⇄\u{a0}1364 ");
    assert_eq!(refs::written(app.input.text()), "see pr://1364 ");
    app.input.set("#rel".into());
    app.key(tab);
    assert_eq!(app.input.text(), "☑\u{a0}1 ");
    // after "re ", a message first, and re://2841 takes the "re " in
    let ix = app.entry("bob", None, Kind::Post { to_me: false }, "[finding] the index plan".into(), String::new());
    app.entries[ix].post = 2841;
    app.input.set("ok, re #".into());
    assert_eq!(app.list()[0], ("re://2841".into(), "@bob · the index plan".into()));
    app.key(tab);
    assert_eq!(app.input.text(), "ok, ↩\u{a0}2841 ");
    app.input.set("more #".into());
    assert_eq!(app.list()[0].0, "task://1");
    // a message number written whole that the list has not: Enter sends
    // it, not the PR its digits start
    app.input.set("re #136".into());
    assert_eq!(app.list()[0].0, "pr://1364");
    assert!(!app.complete(true));
    assert_eq!(app.input.text(), "re #136");
    // offline, no gh read was started; nothing for a word without #
    assert!(!app.gh_refs.borrow().reading);
    app.input.set("issue".into());
    assert!(app.list().is_empty());
    // one Backspace takes a reference whole, here as in tern
    app.input.set("ğ see pr://1364".into());
    app.key(KeyEvent::from(KeyCode::Backspace));
    assert_eq!(app.input.text(), "ğ see ");
    app.key(KeyEvent::from(KeyCode::Backspace));
    assert_eq!(app.input.text(), "ğ see");
    app.input.set("ğ see ⇄\u{a0}1364".into());
    app.key(KeyEvent::from(KeyCode::Backspace));
    assert_eq!(app.input.text(), "ğ see ");
}

#[test]
fn arrows_pick_in_the_lists_and_enter_completes() {
    let mut app = app();
    app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
    let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
    // @: ↓ picks bob, ↑ wraps to @all, Enter completes without sending
    app.input.insert_str("look @");
    app.key(key(KeyCode::Down));
    assert_eq!(app.pick, 1);
    app.key(key(KeyCode::Up));
    app.key(key(KeyCode::Up));
    assert_eq!(app.pick, 2);
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    assert_eq!(app.input.text(), "look @bob ");
    // typing starts the pick over
    app.input.set("@".into());
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Char('b')));
    assert_eq!(app.pick, 0);
    // a name written whole is sent by Enter
    app.input.set("hi @bob".into());
    app.key(key(KeyCode::Enter));
    assert!(app.input.is_empty());
    // /: Enter on a command that takes an argument completes it
    app.input.set("/".into());
    let i = app.commands().iter().position(|(c, _)| c.starts_with("/merge")).unwrap();
    for _ in 0..i {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
    assert_eq!(app.input.text(), "/merge ");
    // one that takes nothing runs
    app.input.set("/hel".into());
    app.key(key(KeyCode::Enter));
    assert!(app.input.is_empty());
}

#[test]
fn a_click_on_the_terminal_screen_does_what_terns_does() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    app.input.set("/re".into());
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    // the / list's second item, clicked: taken as Tab takes it
    let (row, line) = text.lines().enumerate().filter(|(_, l)| l.contains("/re")).nth(1).unwrap();
    let name = line.split_whitespace().find(|w| w.starts_with("/re")).unwrap().to_owned();
    app.handle(Ev::Click(10, row as u16));
    assert_eq!(app.input.text().trim_end(), name, "{text}");
    // where nothing was drawn to click, nothing happens
    app.handle(Ev::Click(0, 0));
    assert_eq!(app.input.text().trim_end(), name);
}

#[test]
fn help_is_terns_keys_panel_in_the_terminal_too() {
    assert_eq!((keycap("ctrl+r"), keycap("alt+up"), keycap("enter")), ("Ctrl+R".into(), "Alt+↑".into(), "Enter".into()));
    let mut app = app();
    app.submit("/help");
    assert!(app.panel == Some((Panel::Keys, 0)));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(150, 104)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    for want in [
        "Writing",
        "Ctrl+R ",
        "A member asks",
        "In a terminal",
        "Shift+↑ ↓",
        "Rules",
        "Bash | git stash pop",
        "/login [platform]",
        "Type /skill-name",
        "Group",
        "Members",
        "Tasks",
        "Session",
    ] {
        assert!(s.contains(want), "{want}: {s}");
    }
    assert!(s.contains("Always allow, if the card offers it") && s.contains("Antigravity has no"), "{s}");
    for want in ["Drops open,", "claimed and scheduled", "@ann: context"] {
        assert!(s.contains(want), "{want}: {s}");
    }
    assert!(s.lines().any(|line| line.contains("/help") && line.contains("Show commands and keys")), "{s}");
    // longer than the screen, it ends over the composer, never on it
    term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    let rows: Vec<&str> = s.lines().collect();
    let prompt = rows.iter().rposition(|l| l.starts_with('>')).unwrap();
    assert!(rows[prompt - 2].contains('┘') && !rows[prompt].contains('│') && !rows[prompt - 1].contains('│'), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn help_groups_cover_each_command_once() {
    let mut grouped: Vec<_> = help_commands().flat_map(|(_, commands)| commands.map(|(usage, _)| usage)).collect();
    let mut choices: Vec<_> = COMMANDS.iter().map(|&(usage, _)| usage).collect();
    grouped.sort_unstable();
    choices.sort_unstable();
    assert_eq!(grouped, choices);
    assert_eq!(choices.len(), 44);
    assert_eq!(
        COMMANDS.iter().map(|(usage, _)| usage.split(' ').next().unwrap()).collect::<Vec<_>>(),
        [
            "/help",
            "/status",
            "/model",
            "/login",
            "/stop",
            "/copy",
            "/recap",
            "/check",
            "/quit",
            "/context",
            "/task",
            "/assign",
            "/poll",
            "/vote",
            "/review",
            "/plan-delegate",
            "/keep",
            "/export",
            "/merge",
            "/compact",
            "/rewind",
            "/effort",
            "/role",
            "/btw",
            "/spawn",
            "/logout",
            "/kill",
            "/rename",
            "/restart",
            "/pause",
            "/resume",
            "/clear",
            "/uses",
            "/usage",
            "/tape",
            "/web",
            "/task-edit",
            "/task-drop",
            "/task-reopen",
            "/task-wait",
            "/fast",
            "/ultrafast",
            "/quick",
            "/browser-sites",
        ]
    );
}

#[test]
fn terminal_help_keeps_whole_groups_at_narrow_and_wide_widths() {
    let app = app();
    for width in [50, 80, 111, 112, 120, 130, 148, 180, 220] {
        let lines = app.keys_lines(width);
        let mut columns = [Vec::new(), Vec::new()];
        for line in &lines {
            assert!(line.width() <= width, "{width}: {line:?}");
            let text = line.to_string();
            let end = if width < 112 { text.len() } else { text.char_indices().nth(width / 2).map_or(text.len(), |(at, _)| at) };
            let (left, right) = text.split_at(end);
            columns[0].push(left.trim().to_owned());
            columns[1].push(right.trim().to_owned());
        }
        for column in &columns {
            if let Some(line) = column.iter().find(|line| !line.is_empty()) {
                assert!(
                    help::KEYS.iter().any(|(name, ..)| name == line)
                        || line == "In a terminal"
                        || line == "Rules"
                        || help_commands().any(|(name, _)| name == line),
                    "{width}: {line}"
                );
            }
        }
        for (heading, entries) in help_commands() {
            let column = columns.iter().find(|column| column.iter().any(|line| line == heading)).unwrap();
            let start = column.iter().position(|line| line == heading).unwrap() + 1;
            let section = column[start..].iter().take_while(|line| !line.is_empty()).collect::<Vec<_>>();
            for (label, _) in entries {
                assert!(section.iter().any(|line| line.starts_with(label)), "{width}: {heading}: {label}: {section:?}");
            }
        }
    }
}

#[test]
fn help_summaries_fit_and_the_picker_keeps_safety_warnings() {
    let keys = help::KEYS.iter().flat_map(|(_, _, keys)| keys.iter().map(|(_, what)| what.short));
    assert_eq!(keys.clone().count(), 20);
    for short in COMMANDS.iter().map(|(_, short)| *short).chain(keys) {
        assert!(!short.is_empty() && short.chars().count() <= 45 && !short.contains('\n'), "{short}");
    }
    for (usage, warning) in [("/clear", "Drop tasks"), ("/kill @name", "remove"), ("/quit", "without asking")] {
        assert!(COMMANDS.iter().any(|&(command, summary)| command == usage && summary.contains(warning)));
    }
}

#[test]
fn command_usage_keeps_details_out_of_help_rows() {
    let mut app = app();
    app.tern = true;
    for (command, details) in [
        ("/task", ["2026-12-08 18:00", "group if no member is named"]),
        ("/role", ["Writers get open tasks first", "write no code"]),
        ("/btw", ["without tools", "last 3 side exchanges"]),
        ("/compact name", ["Antigravity must advertise", "does not compact Antigravity automatically"]),
        ("/export ?", ["notices and posts", "data directory"]),
    ] {
        app.submit(command);
        let said = &app.entries.last().unwrap().text;
        assert!(details.iter().all(|detail| said.contains(detail)), "{command}: {said}");
    }
}

#[test]
fn up_walks_what_was_sent_and_shift_up_picks_an_entry() {
    let mut app = app();
    app.entry("bob", None, Kind::Info, "a line".into(), String::new());
    app.sent = vec!["run the tests".into()];
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)));
    assert_eq!(app.input.text(), "run the tests");
    assert!(app.sel.is_none());
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)));
    assert!(app.sel.is_some());
}

#[test]
fn a_task_follows_another_from_the_command() {
    assert_eq!(followed("follows 7 Lexer"), Ok((Some(7), "Lexer")));
    assert_eq!(followed("follows  7  at 18:00 @bob Lexer"), Ok((Some(7), "at 18:00 @bob Lexer")));
    for title in ["follows the spec", "follows 7th", "follows", "Lexer follows 7"] {
        assert_eq!(followed(title), Ok((None, title)));
    }
    assert!(followed("follows 7").is_err() && followed("follows 7 ").is_err());

    let mut app = app();
    app.submit("/task Parser");
    app.submit("/task follows 1 Lexer");
    app.submit("/task follows 1 at +1h @alice Docs");
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains("task 2 (open) [follows 1] Lexer\n"), "{board}");
    let docs = board.lines().find(|line| line.starts_with("task 3 (scheduled for ")).unwrap();
    assert!(docs.ends_with(", @alice) [follows 1] Docs"), "{board}");
    for (command, said) in [("/task follows 9 x", "There is no task 9."), ("/task follows 1", TASK_FOLLOWS_USAGE)] {
        app.submit(command);
        assert_eq!(app.entries.last().unwrap().text, said);
    }
    assert!(app.hub.read(|s| s.task(4)).unwrap().is_none());
}

#[test]
fn task_at_a_time_is_scheduled_for_a_member() {
    use chrono::TimeZone;
    let now = chrono::Local.with_ymd_and_hms(2026, 12, 7, 20, 0, 0).unwrap();
    let at = |d, h| chrono::Local.with_ymd_and_hms(2026, 12, d, h, 0, 0).unwrap().timestamp();
    assert_eq!(scheduled("Lexer at noon", now), Ok(None));
    assert_eq!(scheduled("at 18:00 @alice measure it", now), Ok(Some((at(8, 18), Some("alice"), "measure it"))));
    assert_eq!(scheduled("at 2026-12-09 10:00 look again", now), Ok(Some((at(9, 10), None, "look again"))));
    assert_eq!(scheduled("at +2h look", now), Ok(Some((at(7, 22), None, "look"))));
    for bad in ["at 18:00", "at 18:00 @alice", "at 2026-12-01 10:00 past"] {
        assert!(scheduled(bad, now).is_err(), "{bad}");
    }
    // a title may start with "at": no time follows
    assert_eq!(scheduled("at least one test", now), Ok(None));
    assert_eq!(scheduled("at soon look", now), Ok(None));
    assert!(scheduled("at 18;00 x", now).is_err());
    // from the screen: off the board until then, held for alice
    let mut app = app();
    app.submit("/task at +1h @alice measure it");
    app.submit("/task at +1h @nobody x");
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains("task 1 (scheduled for ") && board.contains(", @alice) measure it") && !board.contains("task 2"), "{board}");
}

#[test]
fn a_done_waiting_on_review_opens_its_diff_to_note_and_answer() {
    let mut app = app();
    app.submit("/task Lexer");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    app.posted(Posted {
        id: 9,
        author: SYSTEM.into(),
        kind: "done".into(),
        body: "@alice finished task 1 (x); @bob reviews it".into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    let ix = app.entries.len() - 1;
    app.reviews = vec![crate::app::tsp::TaskReview { id: 1, commit: "c1".into(), stat: "lex.rs +2 −1".into(), ..Default::default() }];
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let s = draw(&mut app);
    assert!(s.contains("lex.rs +2 −1 ·   Diff    Approve    Send back"), "{s}");
    // its owner works in the root: approving merges nothing, and the card says so
    assert!(s.contains("Its change is already in this directory: Approve closes the task, nothing merges."), "{s}");
    // in a worktree of its own it does not
    app.agents[0].dir = app.paths.data.join("worktrees/alice");
    assert!(!draw(&mut app).contains("already in this directory"));
    // Enter on the notice opens the Diff panel, not its detail
    app.sel = Some(ix);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel == Some((Panel::Diff, 0)) && app.detail.is_none());
    let patch = "diff --git a/src/lex.rs b/src/lex.rs\n@@ -10,2 +10,3 @@\n-let a = 1;\n+let a = 2;\n+let b = 3;\n";
    let files = vec![("src/lex.rs".to_owned(), patch.to_owned(), "+2 −1".to_owned()), ("README.md".to_owned(), String::new(), "+1 −0".to_owned())];
    app.diff = Some((Some(1), "task 1".into(), files, 0));
    let s = draw(&mut app);
    assert!(
        s.contains("task 1 · 2 files") && s.contains("src/lex.rs +2 −1") && s.contains("10 + let a = 2;") && s.contains("a  Approve    b  Send back"),
        "{s}"
    );
    // the wheel moves the line as ↓↑ do, to the change's last line, not
    // where another panel's end was left
    app.panel_end.set(0);
    app.handle(Ev::Scroll(1));
    assert!(app.panel == Some((Panel::Diff, 3)));
    app.handle(Ev::Scroll(1));
    assert!(app.panel == Some((Panel::Diff, 3)));
    app.handle(Ev::Scroll(-1));
    assert!(app.panel == Some((Panel::Diff, 0)));
    // ↓ to a line, Enter writes a note on it, Enter adds it
    app.input.set("my draft".into());
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.noting.as_ref().is_some_and(|n| n.0 == 2) && app.input.is_empty());
    for c in "why 2?".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    assert!(draw(&mut app).contains("✎ src/lex.rs:10: why 2?"));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.notes.len(), app.input.text()), (1, "my draft"));
    let s = draw(&mut app);
    assert!(s.contains("✎ why 2?") && s.contains("task 1 · 2 files · 1 note ─"), "{s}");
    // a click on a file shows it from its first line, as → does
    app.key(KeyEvent::from(KeyCode::Down));
    app.click(Position::new(3, s.lines().position(|l| l.contains("README.md +1")).unwrap() as u16));
    assert!(app.panel == Some((Panel::Diff, 0)) && app.diff.as_ref().is_some_and(|d| d.3 == 1));
    app.key(KeyEvent::from(KeyCode::Left));
    // → the next file, from its first line; b writes the verdict
    app.key(KeyEvent::from(KeyCode::Right));
    assert!(app.panel == Some((Panel::Diff, 0)) && app.diff.as_ref().is_some_and(|d| d.3 == 1));
    app.key(KeyEvent::from(KeyCode::Char('b')));
    assert_eq!((app.input.text(), app.panel.is_none()), ("/review task:1 back ", true));
    assert!(draw(&mut app).contains("Task 1 is not sent back yet. Write what to fix, then press Enter."));
    // Line notes do not replace the send-back reason.
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.input.text(), "/review task:1 back ");
    assert_eq!(app.hub.read(|s| s.task(1)).unwrap().unwrap().0, "review");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(!draw(&mut app).contains("Task 1 is not sent back yet."));

    app.panel = Some((Panel::Diff, 0));
    app.key(KeyEvent::from(KeyCode::Char('a')));
    assert_eq!((app.input.text(), app.panel.is_none()), ("/review task:1 ok ", true));
    assert!(draw(&mut app).contains("Press Enter to approve task 1. You can add a note."));
    assert_eq!(app.hub.write(|s| s.task(1)).unwrap().unwrap().0, "review");

    // The terminal's card buttons also put the verdict into the composer.
    app.on_msg(tsp::Msg::Review(1, "ok".into()));
    assert!(draw(&mut app).contains("Press Enter to approve task 1."));
    app.input.insert_str("Reviewed the change.");
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_ne!(app.hub.write(|s| s.task(1)).unwrap().unwrap().0, "review");
    assert!(!draw(&mut app).contains("Press Enter to approve task 1."));
}

#[test]
fn the_branch_panels_change_scrolls_by_the_wheel_to_its_last_line() {
    // The wheel did nothing, as it stopped at the end
    // another panel had left
    let mut app = app();
    app.branches.insert("alice".into(), (1, 0));
    app.panel = Some((Panel::Branch, 0));
    app.branch_pick = "m:alice".into();
    let patch: String = (1..=60).map(|n| format!("+let a{n} = {n};\n")).collect();
    let patch = format!("diff --git a/src/lex.rs b/src/lex.rs\n@@ -0,0 +1,60 @@\n{patch}");
    app.diff = Some((None, "m:alice".into(), vec![("src/lex.rs".into(), patch, "+60".into())], 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    assert!(!draw(&mut app).contains("let a40 "));
    for _ in 0..10 {
        app.handle(Ev::Scroll(1));
    }
    let s = draw(&mut app);
    assert!(s.contains("let a40 ") && !s.contains("let a1 "), "{s}");
    // PgDn past the end stops at the last line, and the wheel back up
    // moves at once
    for _ in 0..5 {
        app.key(KeyEvent::from(KeyCode::PageDown));
    }
    let end = app.panel_end.get();
    assert!(end > 0 && app.panel == Some((Panel::Branch, end)), "{end}");
    assert!(draw(&mut app).contains("let a60 "));
    app.handle(Ev::Scroll(-1));
    assert!(app.panel == Some((Panel::Branch, end - 3)));
}

#[test]
fn copy_lists_the_latest_messages_and_their_pieces_and_enter_copies_one() {
    let mut app = app();
    let text = "Merged at 22786fe, see https://github.com/stoolap/collab/pull/12.\n```\ncargo test\n```";
    app.entry("bob", Some(0), Kind::Post { to_me: false }, format!("[finding] {text}"), String::new());
    let input = serde_json::to_string_pretty(&serde_json::json!({ "command": "cd x &&\ncargo test" })).unwrap();
    app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash cd x &&".into(), format!("{input}\n\n── result ──\nok"));
    app.submit("/copy");
    assert!(app.panel == Some((Panel::Copy, 0)));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // newest first: the command whole in the preview; the post, then
    // what is in it under it
    let s = draw(&mut app);
    assert!(
        s.contains("  $ cd x &&") && !s.contains("$ $") && s.contains("◆ @bob: Merged at 22786fe") && s.contains("  · 22786fe") && s.contains("cargo test"),
        "{s}"
    );
    // a click picks a row
    app.click(Position::new(4, s.lines().position(|l| l.contains("◆ @bob")).unwrap() as u16));
    assert_eq!(app.copy_pick, "0");
    // a short preview: PgDn does not scroll it past its last line
    app.key(KeyEvent::from(KeyCode::PageDown));
    assert!(app.panel == Some((Panel::Copy, 0)));
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.copy_pick, "0.0");
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.surface.copied.as_ref().map(|c| c.1.as_str()), Some("22786fe"));
    assert!(app.panel.is_none());
}

#[test]
fn role_sets_a_members_role_as_the_members_window_does() {
    let mut app = app();
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    app.submit("/role @alice reviewer");
    assert_eq!((app.hub.role("alice"), last(&app)), (Some(Role::Reviewer), "@alice is a reviewer now".to_owned()));
    // kept for the next start, as r keeps it
    assert_eq!(app.paths.roles(), [("alice".into(), "reviewer".into())]);
    // a wrong role, no role, no member: the choices, nothing changed
    app.submit("/role @alice boss");
    assert_eq!(last(&app), "/role @alice boss: not one of writer, reviewer, advisor, none");
    app.submit("/role @alice");
    assert_eq!(last(&app), "@alice is reviewer: /role @alice ROLE, one of writer, reviewer, advisor, none");
    app.submit("/role @nobody writer");
    assert_eq!(last(&app), "/role @name ROLE: one of writer, reviewer, advisor, none");
    assert_eq!(app.hub.role("alice"), Some(Role::Reviewer));
    for (role, article) in [(Role::Advisor, "an"), (Role::Writer, "a")] {
        app.submit(&format!("/role @alice {}", role.name()));
        assert_eq!(app.hub.role("alice"), Some(role));
        assert_eq!(last(&app), format!("@alice is {article} {} now", role.name()));
    }
    // none takes it away
    app.submit("/role @alice none");
    assert_eq!((app.hub.role("alice"), last(&app)), (None, "@alice has no role now".to_owned()));
    assert!(app.paths.roles().is_empty());
    // listed when / is typed, and in /help
    assert!(COMMANDS.iter().any(|(c, what)| c.starts_with("/role ") && what.contains("member's role")));
    assert!(help_commands().flat_map(|(_, entries)| entries).any(|(c, what)| c.starts_with("/role ") && what.detail.contains("Members window")));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("@alice has no role now"), "{s}");
}

#[test]
fn model_effort_and_rewind_with_no_choice_are_pickers() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // the models, on the one it runs on; ↑ and Enter switch it
    app.submit("/model @alice");
    assert!(app.panel == Some((Panel::Model(0), 4)));
    let s = draw(&mut app);
    assert!(s.contains("Model · @alice") && s.contains("✓ default") && s.contains("Claude Code's own · now") && s.contains("  anthropic/haiku"), "{s}");
    // not the codex wrapper's: its models run on OpenAI
    assert!(!s.contains("openai/"), "{s}");
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.agents[0].model.as_deref() == Some("haiku") && app.panel.is_none());
    // the levels with a bar of their depth
    app.submit("/effort @alice");
    assert!(app.panel == Some((Panel::Effort(0), 5)));
    let s = draw(&mut app);
    assert!(s.contains("Effort · @alice") && s.contains("  max       ▮▮▮▮▮▮▮▮") && s.contains("  low       ▮ "), "{s}");
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.agents[0].effort.as_deref(), Some("max"));
    // the messages it was sent, newest first, the picked one whole
    for t in ["first ask", "second ask\nin two lines"] {
        app.agents[0].turns.push(agents::Turn { at: "12:00".into(), text: t.into(), seen: 0, uuid: format!("u-{t}") });
    }
    app.submit("/rewind @alice");
    assert!(app.panel == Some((Panel::Rewind(0), 0)));
    let s = draw(&mut app);
    assert!(s.contains("Rewind @alice") && s.contains("12:00 second ask") && s.contains("in two lines"), "{s}");
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.rewind_pick, "0");
    assert!(draw(&mut app).contains("first ask"));
    // Enter asks first, with what goes; Esc keeps the conversation and the picker
    app.key(KeyEvent::from(KeyCode::Enter));
    let s = draw(&mut app);
    assert!(s.contains("It forgets 2 messages: this one and the 1 after it.") && s.contains("└ Enter  Rewind    Esc  Keep ─"), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel == Some((Panel::Rewind(0), 1)) && app.rewind_ask.is_none() && app.agents[0].turns.len() == 2);
    // a move closes the question; the newest asks for itself alone
    app.key(KeyEvent::from(KeyCode::Enter));
    app.key(KeyEvent::from(KeyCode::Up));
    assert!(app.rewind_ask.is_none() && app.agents[0].turns.len() == 2);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(draw(&mut app).contains("It forgets this one message."));
    // a message in between: the next Enter asks again, about the same one
    app.agents[0].turns.push(agents::Turn { at: "12:01".into(), text: "third ask".into(), seen: 0, uuid: "u-3".into() });
    // the preview stays on the one asked about, not the new one
    assert!(draw(&mut app).contains("in two lines"));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.agents[0].turns.len(), 3);
    let s = draw(&mut app);
    assert!(s.contains("It forgets 2 messages: this one and the 1 after it.") && s.contains("in two lines"), "{s}");
    // the second Enter goes back to before the picked one
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel.is_none());
    assert_eq!(app.agents[0].turns.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["first ask"]);
    app.submit("/rewind @alice");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn the_members_window_switches_a_members_model_and_effort() {
    let mut app = App::offline(&["alice", "bob"]);
    for n in 0..30 {
        app.entry("bob", Some(1), Kind::Text, format!("bob says {n}"), String::new());
    }
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    // on the model it runs on
    assert!(app.panel == Some((Panel::Members, 4)));
    // as high as its lines, on a screen of its own: nothing of the
    // stream beside or under it, nor a click on it
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    let rows: Vec<&str> = s.lines().collect();
    let bottom = rows.iter().position(|l| l.contains("Esc  Close")).unwrap();
    assert!(bottom == 15 && s.contains("Continue with ChatGPT") && !s.contains("bob says"), "{s}");
    assert!(rows[bottom + 1..].iter().take(8).all(|l| l.trim().is_empty()), "{s}");
    assert!(
        app.layout
            .hits
            .borrow()
            .iter()
            .all(|(r, m)| r.y < 2 || r.y > 20 || matches!(m, tsp::Msg::SetEffort(..) | tsp::Msg::SetRole(..) | tsp::Msg::Crew(_) | tsp::Msg::SetModel(..)))
    );
    // Tab the next member; ↑ and Enter switch its model, → its effort
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.crew.as_deref(), Some("bob"));
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.agents[1].model.as_deref(), app.agents[0].model.as_deref()), (Some("fable"), None));
    // effort runs low .. max, default: ← from default is max
    app.key(KeyEvent::from(KeyCode::Left));
    assert_eq!(app.agents[1].effort.as_deref(), Some("max"));
    // its bar full; a click on high's name sets high, its bar three fifths
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("Effort  max") && s.contains(&format!("│ {} ", "━".repeat(40))), "{s}");
    let high = app.layout.hits.borrow().iter().find(|(_, m)| matches!(m, tsp::Msg::SetEffort(1, e) if e == "high")).map(|(r, _)| *r).unwrap();
    app.click(Position { x: high.x + 1, y: high.y + 1 });
    assert_eq!(app.agents[1].effort.as_deref(), Some("high"));
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains(&format!("│ {}{} ", "━".repeat(24), "─".repeat(16))), "{s}");
    // r gives it the next role, a click on one that role; kept for the
    // next start, and none by default
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    assert_eq!(app.hub.role("bob"), None);
    assert!(s.contains("Role    none  writer  reviewer  advisor"), "{s}");
    app.key(KeyEvent::from(KeyCode::Char('r')));
    assert_eq!(app.hub.role("bob"), Some(Role::Writer));
    let advisor = app.layout.hits.borrow().iter().find(|(_, m)| matches!(m, tsp::Msg::SetRole(1, Some(Role::Advisor)))).map(|(r, _)| *r).unwrap();
    app.click(Position { x: advisor.x, y: advisor.y });
    assert_eq!(app.hub.role("bob"), Some(Role::Advisor));
    // the rail says it, dim after the name
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("@bob advisor │"), "{s}");
    assert_eq!(app.paths.roles(), [("bob".into(), "advisor".into())]);
    app.key(KeyEvent::from(KeyCode::Char('r')));
    assert_eq!(app.hub.role("bob"), None);
    assert!(app.paths.roles().is_empty());
    // a role not kept is not set: a restart would change it back
    std::fs::create_dir_all(dir.path().join(".collab/roles.new")).unwrap();
    app.key(KeyEvent::from(KeyCode::Char('r')));
    assert_eq!(app.hub.role("bob"), None);
    assert!(app.entries.last().unwrap().text.contains("could not keep @bob's role"), "{}", app.entries.last().unwrap().text);
    std::fs::remove_dir(dir.path().join(".collab/roles.new")).unwrap();
    // back on alice, on her own model
    app.key(KeyEvent::from(KeyCode::BackTab));
    assert!(app.crew.as_deref() == Some("alice") && app.panel == Some((Panel::Members, 4)));
    // a click on bob in the rail picks him, on his model;
    // one on a model row switches him to it
    let at = |app: &mut App, term: &mut ratatui::Terminal<ratatui::backend::TestBackend>, text: &str| {
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        let y = s.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("{text:?}:\n{s}"));
        let x = s.lines().nth(y).unwrap().split(text).next().unwrap().chars().count();
        Position::new(x as u16, y as u16)
    };
    let bob = at(&mut app, &mut term, "@bob");
    app.click(bob);
    assert!(app.crew.as_deref() == Some("bob") && app.panel == Some((Panel::Members, 3)), "{:?}", app.crew);
    let opus = at(&mut app, &mut term, "opus ");
    app.click(opus);
    assert!(app.agents[1].model.as_deref() == Some("opus") && app.panel == Some((Panel::Members, model_ids().position(|m| m == "opus").unwrap() as u16)));
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(app.panel.is_none());
    // the status line's Members click opens it on the model too: alice's
    // default, not the first row
    app.crew = Some("alice".into());
    app.on_msg(tsp::Msg::Members);
    assert!(app.panel == Some((Panel::Members, 4)));
}

#[test]
fn a_click_on_a_member_in_the_status_line_peeks_and_open_opens_its_sheet() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[1].status = Status::Working;
    app.agents[1].since = Some(Instant::now());
    app.agents[1].init = Some(member_types::Init {
        model: "claude-opus-5-5".into(),
        version: "2.1".into(),
        mode: "auto".into(),
        servers: vec![("collab".into(), "connected".into()), ("docs".into(), "failed".into())],
        ..member_types::Init::default()
    });
    for n in 0..30 {
        app.entry("bob", Some(1), Kind::Text, format!("bob says {n}"), String::new());
    }
    let call = app.entry("bob", Some(1), Kind::Tool(ToolState::Ok), "Bash cargo test".into(), String::new());
    app.entries[call].took = Some(Duration::from_secs(5));
    app.entry("alice", Some(0), Kind::Text, "alice says hi".into(), String::new());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // a click on what `label` says, on the first line that says it
    let click = |app: &mut App, s: &str, label: &str| {
        let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{s}"));
        let x = line[..line.find(label).unwrap()].chars().count() as u16;
        app.handle(Ev::Click(x + 1, y as u16));
    };
    let s = draw(&mut app);
    click(&mut app, &s, "bob");
    assert_eq!(app.peek.as_deref(), Some("bob"));
    // the peek: its state, buttons, facts and last calls timed
    let s = draw(&mut app);
    for said in ["@bob", " Open    Steer    Stop turn    × ", "1 tool call", "✓ Bash cargo test  5s"] {
        assert!(s.contains(said), "{said}\n{s}");
    }
    // Esc closes it, as a second click on the member does
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.peek.is_none());
    let s = draw(&mut app);
    click(&mut app, &s, "bob");
    let s = draw(&mut app);
    click(&mut app, &s, "bob");
    assert!(app.peek.is_none());
    let s = draw(&mut app);
    click(&mut app, &s, "bob");
    let s = draw(&mut app);
    click(&mut app, &s, " Open ");
    assert!(app.panel == Some((Panel::Member(1), 0)));
    // its row, its session, then its newest entries, none of alice's
    let s = draw(&mut app);
    for said in ["@bob", "Usage not recorded", "claude-opus-5-5 · v2.1 · auto  collab  docs failed", "bob says 29"] {
        assert!(s.contains(said), "{said}\n{s}");
    }
    assert!(!s.contains("alice says hi") && !s.contains("bob says 0 "), "{s}");
    // ↑ goes back from the newest, ↓ forth again
    app.key(KeyEvent::from(KeyCode::PageUp));
    let s = draw(&mut app);
    assert!(s.contains("bob says 0") && !s.contains("bob says 29"), "{s}");
    app.key(KeyEvent::from(KeyCode::PageDown));
    assert!(draw(&mut app).contains("bob says 29"));
    // its thoughts in a row are one rail, as in the stream
    app.entry("bob", Some(1), Kind::Thinking, "the lexer first\nthen the parser".into(), String::new());
    app.entry("bob", Some(1), Kind::Thinking, "tests after".into(), String::new());
    let s = draw(&mut app);
    let at = s.lines().position(|l| l.contains("bob ∴ the lexer first ▸")).unwrap_or_else(|| panic!("{s}"));
    assert!(s.lines().nth(at + 1).is_some_and(|l| l.contains("   ∴ tests after") && !l.contains("bob")), "{s}");
    // a card's head opens it, as in the stream
    click(&mut app, &s, "Bash cargo test");
    assert!(app.opened.contains(&call), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn a_background_shell_and_subagent_are_in_the_status_line_to_peek_and_open() {
    let mut app = App::offline(&["alice", "bob"]);
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("shell.out");
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "cargo build".into())]));
    let text = format!("Command running in background with ID: b1. Output is being written to: {}.", out.display());
    app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text });
    std::fs::write(&out, "building\nstep 2 of 3\n").unwrap();
    std::fs::File::options().write(true).open(&out).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    app.handle(rx.recv_timeout(Duration::from_secs(3)).unwrap());
    // a subagent sent to the background, with a step under it
    let sub = app.entry("bob", Some(1), Kind::Tool(ToolState::Running), "Agent Find the parser".into(), String::new());
    app.entries[sub].call = "t1".into();
    app.entries[sub].bg = Some("task1".into());
    app.tools.insert("t1".into(), sub);
    let step = app.entry("bob", Some(1), Kind::Text, "It is in tui.rs.".into(), String::new());
    app.entries[step].under = "t1".into();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let click = |app: &mut App, s: &str, label: &str| {
        let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{s}"));
        let x = line[..line.find(label).unwrap()].chars().count() as u16;
        app.handle(Ev::Click(x + 1, y as u16));
    };
    let s = draw(&mut app);
    let status = s.lines().next().unwrap();
    assert!(status.contains("⚙ cargo build @alice 0s") && status.contains("⚙ Find the parser @bob 0s"), "{s}");
    // the shell's peek: its head, Stop, its last lines
    click(&mut app, &s, "cargo build");
    let s = draw(&mut app);
    assert!(s.contains("cargo build  @alice · b1") && s.contains(" Stop ") && s.contains("step 2 of 3"), "{s}");
    // the subagent's opens its steps
    click(&mut app, &s, "Find the parser");
    assert!(app.panel == Some((Panel::Steps, 0)));
    let s = draw(&mut app);
    assert!(s.contains("@bob · Find the parser") && s.contains("It is in tui.rs."), "{s}");
}

#[test]
fn a_context_not_counted_since_its_compaction_is_unknown_not_0k() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].status = Status::Working;
    app.agents[0].window = 200_000;
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 160_000, after: 0, summary: None });
    app.submit("/context");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let s = draw(&mut app);
    assert!(s.contains("@alice  ? of 200k") && s.contains("? of 200k tokens; its table") && !s.contains(" 0 of"), "{s}");
    // its next reply counts it
    app.agent_event(0, AgentEvent::Context(97_000, None));
    let s = draw(&mut app);
    assert!(s.contains("@alice  97k of 200k") && s.contains("97k of 200k tokens; its table"), "{s}");
}

#[test]
fn a_pasted_path_is_sent_and_a_wrong_command_is_not() {
    let mut app = app();
    app.submit("/hlep");
    assert!(app.entries.last().is_some_and(|e| e.text.starts_with("unknown command /hlep")));
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    app.submit("/tmp/shots/Screenshot\\ 1.png bu ne?");
    assert!(rx.try_recv().is_ok_and(|p| p.body.starts_with("/tmp/shots/Screenshot")));
}

#[test]
fn a_task_under_way_compacts_at_a_turn_s_end_only_past_200k() {
    let mut app = App::offline(&["alice"]);
    // here no process takes the /compact: trying it is the error
    let tried = |app: &App| app.entries.iter().filter(|e| e.text.contains("could not reach @alice")).count();
    let end = |app: &mut App, context, window, is_error| {
        app.agents[0].status = Status::Working;
        app.agents[0].context = context;
        app.agent_event(0, AgentEvent::TurnEnd { is_error, cost: None, window, error: String::new(), retry: Never });
    };
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    end(&mut app, 199_999, 1_000_000, false);
    // a small window is not halved: its program's own limit comes first
    end(&mut app, 170_000, 200_000, false);
    // a session with an old prompt waits for the task's end, as before
    app.agents[0].prompt_stale = true;
    end(&mut app, 199_999, 1_000_000, false);
    app.agents[0].prompt_stale = false;
    // a turn that was stopped or failed, or a compaction that would free
    // less than 20k: none
    end(&mut app, 200_000, 1_000_000, true);
    app.agents[0].floor = Some(180_001);
    end(&mut app, 200_000, 1_000_000, false);
    assert_eq!(tried(&app), 0);
    app.agents[0].floor = Some(180_000);
    end(&mut app, 200_000, 1_000_000, false);
    assert_eq!(tried(&app), 1);
}

#[test]
fn a_turn_ending_with_no_task_under_way_compacts_a_big_context() {
    let mut app = App::offline(&["alice"]);
    // here no process takes the /compact: trying it is the error
    let tried = |app: &App| app.entries.iter().any(|e| e.text.contains("could not reach @alice"));
    let end = |app: &mut App, context| {
        app.agents[0].status = Status::Working;
        app.agents[0].context = context;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    };
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    // a task under way: its context stays whole, up to TASK_COMPACT_AT
    end(&mut app, 150_000);
    assert!(!tried(&app));
    // its task in review: a boundary, but under 150k a context stays,
    // though a merge would compact it
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    end(&mut app, 149_999);
    assert!(!tried(&app));
    // and a big one is compacted
    end(&mut app, 150_000);
    assert!(tried(&app));
    // its compaction's numbers are its context at once, so a merge before
    // its next reply sees the summary, not the 150k
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 150_000, after: 12_000, summary: None });
    assert_eq!(app.agents[0].context, 12_000);
    assert!(!compacts(app.agents[0].context, 1_000_000, COMPACT_AT));
}

#[test]
fn export_writes_the_stream_or_a_tasks_thread_as_markdown() {
    assert!(names_task("see Task 12, then", 12) && names_task("task://12", 12) && !names_task("task 123", 12) && !names_task("task 1", 12));
    assert!(!names_task("subtask 12", 12) && names_task("(task 12)", 12));
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    app.submit("/task Lexer");
    app.submit("/task Parser");
    app.submit("@alice task 1 needs numbers too, with npm_0123456789abcdefghij");
    app.submit("@bob how is task 2?");
    // the thread: task 1's notice by its column, the post by its words
    app.submit("/export 1");
    let said = app.entries.last().unwrap().text.clone();
    let path = said.strip_prefix("wrote 2 messages to ").unwrap_or_else(|| panic!("{said}"));
    let md = std::fs::read_to_string(path).unwrap();
    assert!(md.starts_with("# Task 1: Lexer\n") && md.contains("added task 1: Lexer") && md.contains("task 1 needs numbers"), "{md}");
    // no key in it
    assert!(md.contains("with npm_…[secret]") && !md.contains("0123456789abcdefghij"), "{md}");
    assert!(!md.contains("Parser") && !md.contains("task 2?"), "{md}");
    // alone, every message
    app.submit("/export");
    let said = app.entries.last().unwrap().text.clone();
    assert!(said.starts_with("wrote 4 messages to ") && said.contains(&format!("exports{}stream-", std::path::MAIN_SEPARATOR)), "{said}");
    app.submit("/export 9");
    assert_eq!(app.entries.last().unwrap().text, "there is no task 9");
}

#[test]
fn the_rule_above_the_message_says_who_it_goes_to() {
    let mut app = app();
    app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
    let to = |app: &mut App, t: &str| {
        app.input = Prompt::default();
        app.input.insert_str(t);
        app.recipients()
    };
    assert_eq!(to(&mut app, "hello").as_deref(), Some("→ everyone"));
    assert_eq!(to(&mut app, "@bob look, cc @alice").as_deref(), Some("→ @bob @alice"));
    assert_eq!(to(&mut app, "@all hi").as_deref(), Some("→ everyone"));
    assert_eq!(to(&mut app, "!@bob stop").as_deref(), Some("interrupts @bob"));
    assert_eq!(to(&mut app, "!no names").as_deref(), Some("→ everyone"));
    assert_eq!(to(&mut app, "@zed hi").as_deref(), Some("→ everyone: no member is named @zed"));
    assert_eq!(to(&mut app, "/merge @bob"), None);
}

#[test]
fn tern_hears_what_collab_waits_on() {
    let mut b = String::new();
    for (s, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("@robin ü", "QHJvYmluIMO8")] {
        b.clear();
        base64(s, &mut b);
        assert_eq!(b, want);
    }
    let mut app = app();
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert_eq!(out, "\x1b]7501;state=idle:app=collab\x1b\\");
    app.agents[0].since = Some(std::time::Instant::now());
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice working");
    assert!(out.starts_with("\x1b]7501;state=working:app=collab:msg="), "{out:?}");
    let i = app.entry("lark", None, Kind::Post { to_me: true }, "[answer] @robin done".into(), "@robin done".into());
    app.unread.push(i);
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@lark: done");
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=question:"), "{out:?}");
}
