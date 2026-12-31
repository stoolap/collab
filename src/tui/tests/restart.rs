use super::*;

#[test]
fn idle_tasks_stop_cancels_the_old_notice_but_not_the_next_request() {
    for stop in ["all", "alice"] {
        let mut app = app();
        app.hub.set_person(&app.opts.human);
        app.hub.set_roster(vec!["alice".into()]);
        app.hub.set_role("alice", Some(Role::Advisor));
        let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Suggests(turns.clone())));
        app.agents[0].status = Status::Idle;
        app.events.context_auto.insert("alice".into());
        let (tx, rx) = mpsc::channel();
        app.tx = Some(tx);
        let (post_tx, posts) = mpsc::channel();
        app.hub.set_listener(post_tx);
        app.hub.write(|s| s.add_task(1, "First task", "alice", None, None)).unwrap();
        app.prepare_report();
        app.handle(rx.try_recv().unwrap());
        let stopped = posts.try_recv().unwrap();

        app.stop_named(&[stop.into()]);
        app.hub.post(&app.opts.human, "say", "@alice Start new work.").unwrap();
        app.handle(Ev::Post(stopped));
        assert!(turns.lock().unwrap().is_empty());
        assert!(app.hub.read(|s| s.question_deliveries()).unwrap().is_empty());

        app.handle(Ev::Post(posts.try_recv().unwrap()));
        assert_eq!(turns.lock().unwrap().len(), 1);
        app.hub.write(|s| s.add_task(2, "New task", "alice", None, None)).unwrap();
        app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
        app.prepare_report();
        app.handle(rx.try_recv().unwrap());
        let wake = posts.try_recv().unwrap();
        assert!(wake.body.contains("#1 First task\n- #2 New task"));
        app.handle(Ev::Post(wake));
        assert_eq!(turns.lock().unwrap().len(), 2);
    }
}

#[test]
fn idle_tasks_reach_a_member_after_the_last_background_job_ends() {
    let mut app = app();
    app.hub.set_person(&app.opts.human);
    app.hub.set_role("alice", Some(Role::Writer));
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    app.agents[0].harness = harness::Kind::Claude;
    app.agents[0].status = Status::Idle;
    app.events.context_auto.insert("alice".into());
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let (post_tx, post_rx) = mpsc::channel();
    app.hub.set_listener(post_tx);
    app.hub.write(|s| s.add_task(1, "Writer task", "alice", None, None)).unwrap();
    app.hub.post(SYSTEM, "task", "Alice added task 1.").unwrap();
    app.handle(Ev::Post(post_rx.try_recv().unwrap()));
    app.agents[0].jobs.push(member_types::Job::new("job".into(), "Work".into()));
    app.prepare_report();
    assert!(rx.try_recv().is_err());

    app.handle(Ev::Agent(0, AgentEvent::Jobs(Vec::new())));
    app.prepare_report();
    let event = rx.try_recv().unwrap();
    assert!(matches!(event, Ev::IdleTasks(_)));
    app.handle(event);
    let post = post_rx.try_recv().unwrap();
    assert_eq!(post.mentions, ["alice"]);
    assert!(post.body.contains("#1 Writer task"));
    app.handle(Ev::Post(post));
    assert_eq!(*turns.lock().unwrap(), [None]);
    app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
    app.prepare_report();
    assert!(rx.try_recv().is_err());
}

#[test]
fn antigravity_stop_during_join_does_not_send_a_late_wake() {
    let mut app = app();
    let at = Instant::now();
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    app.agents[0].harness = harness::Kind::Antigravity;
    app.agents[0].status = Status::Idle;
    app.agents[0].joining = Some(at);
    app.agents[0].queue.push((0, "a queued user wake".into()));
    app.stop_named(&["alice".into()]);
    app.handle(Ev::Joined(0, at));
    app.handle(Ev::Agent(0, AgentEvent::Exited));
    assert!(turns.lock().unwrap().is_empty());
    assert_eq!(app.agents[0].queue.len(), 1);
}

#[test]
fn both_screens_deliver_one_report_through_the_member_turn() {
    for tern in [false, true] {
        let mut app = app();
        app.tern = tern;
        app.hub.set_person(&app.opts.human);
        app.hub.set_role("alice", Some(Role::Advisor));
        let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Suggests(turns.clone())));
        app.agents[0].status = Status::Idle;
        app.events.context_auto.insert("alice".into());
        let (tx, rx) = mpsc::channel();
        app.tx = Some(tx);
        app.hub.write(|s| {
            s.add_task(1, "A finished task", "alice", None, None).unwrap();
            let mut title = String::new();
            assert!(s.claim(1, "alice", &mut title).unwrap().is_none());
            assert!(s.done(1, "alice", None, None, &mut title).unwrap().is_none());
        });

        app.prepare_report();
        let wake = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(&wake, Ev::Report(w) if w.text.contains("A finished task")));
        app.handle(wake);
        assert_eq!(*turns.lock().unwrap(), [None]);
        assert!(app.agents[0].status == Status::Working);
        app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
        app.prepare_report();
        assert!(app.hub.read(|s| s.report_batch().unwrap().is_none()));
        assert_eq!(*turns.lock().unwrap(), [None]);
    }
}

#[test]
fn a_report_plan_limit_holds_user_wakes_until_manual_retry() {
    let mut app = app();
    app.hub.set_person(&app.opts.human);
    app.hub.set_role("alice", Some(Role::Advisor));
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    app.agents[0].status = Status::Idle;
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let hub = app.hub.clone();
    let finish_task = |id| {
        hub.write(|s| {
            s.add_task(id, "A finished task", "alice", None, None).unwrap();
            let mut title = String::new();
            assert!(s.claim(id, "alice", &mut title).unwrap().is_none());
            assert!(s.done(id, "alice", None, None, &mut title).unwrap().is_none());
        });
    };
    finish_task(1);
    app.prepare_report();
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    app.tell(0, 0, "A queued user wake".into());
    let error = "HTTP 429: the ChatGPT plan's usage is used up (subscription_sharing_usage_limit_exceeded)";
    app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: PlanLimit }));
    assert!(app.agents[0].limited);
    assert!(!app.events.retries.contains_key("alice"));
    let card = app.entries.iter().rposition(|e| e.text.contains("nothing until you choose Retry")).unwrap();
    let (_, buttons) = app.special_lines(card, &app.entries[card], false, 8, 100).unwrap();
    assert!(buttons.iter().any(|(_, _, _, msg)| matches!(*msg, tsp::Msg::Retry(ix) if ix == card)));
    finish_task(2);
    hub.report_changed();
    app.handle(Ev::Retry("alice".into(), 1));
    assert!(hub.prepare_report(&app.agents).unwrap().is_none());
    assert_eq!(turns.lock().unwrap().len(), 1);
    assert_eq!(app.agents[0].queue.len(), 1);

    app.retry(card);
    app.retry(card);
    assert!(!app.agents[0].limited);
    assert_eq!(turns.lock().unwrap().len(), 2);
    assert!(app.agents[0].queue.is_empty());
    let end = || Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.handle(end());
    app.prepare_report();
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(turns.lock().unwrap().len(), 3);
    app.handle(end());
    app.prepare_report();
    assert!(hub.read(|s| s.report_batch().unwrap().is_none()));
    assert_eq!(turns.lock().unwrap().len(), 3);
}

/// Held through /pause, a member's notice and then
/// the person's post go as two turns; only the person's one guesses.
#[test]
fn the_turn_that_carries_the_person_s_post_is_the_one_that_guesses() {
    let mut app = App::offline(&["alice"]);
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    app.agents[0].status = Status::Idle;
    app.pause(true);
    for (id, author) in [(1, "bob"), (2, "robin")] {
        app.posted(Posted {
            id,
            author: author.into(),
            kind: "say".into(),
            body: "@alice look".into(),
            mentions: vec!["alice".into()],
            about: Default::default(),
        });
    }
    app.pause(false);
    // the notice's turn runs; the person's post waits for its end
    assert_eq!(*turns.lock().unwrap(), [None]);
    app.agents[0].status = Status::Idle;
    app.agents[0].flush(0, || None).unwrap();
    assert_eq!(*turns.lock().unwrap(), [None, Some("robin".to_owned())]);
    assert!(app.agents[0].asked.is_empty());
}

#[test]
fn the_dock_says_who_works_and_no_toast_says_again_what_came() {
    let text = screen("group", 120, 30, false).unwrap();
    // what each busy member does, after a spinner and the time since the first began
    let spun = |l: &str| l.chars().skip(1).take(2).filter(|c| ('\u{2800}'..='\u{28ff}').contains(c)).count() == 2;
    assert!(text.lines().any(|l| spun(l) && l.get(7..).is_some_and(|r| r.starts_with(" 2m | @claude asks you · @alice Bash cargo test --release"))), "{text}");
    // a message for the person shows in the stream and the footer counts
    // it new; no toast under the status line says it again
    let rows: Vec<&str> = text.lines().collect();
    assert!(rows[1].trim().is_empty() && !text.contains("wrote to you"), "{text}");
    assert!(text.contains("task 31 is ready") && text.contains("messages · 1 new"), "{text}");
    let mut app = App::offline(&["alice"]);
    app.posted(Posted {
        id: 1,
        author: "alice".into(),
        kind: "say".into(),
        body: "@robin ok?".into(),
        mentions: vec!["robin".into()],
        about: About::default(),
    });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    let now = Instant::now();
    let mut draw = |app: &App| {
        term.draw(|f| app.draw_at(f, now)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let text = draw(&app);
    assert!(text.contains("@robin ok?") && !text.contains("@alice wrote to you"), "{text}");
    // a permission ask as Claude Code's: its call, then
    // the answers numbered, ❯ on the first
    let ask = |app: &mut App, command: &str| {
        let input = serde_json::json!({ "command": command });
        app.agent_event(0, AgentEvent::Ask { request_id: command.into(), tool: "Bash".into(), input, suggestions: Value::Null, why: String::new() });
    };
    ask(&mut app, "ls");
    ask(&mut app, "pwd");
    // with nothing written, a card in the composer's place
    let text = draw(&app);
    assert!(
            text.contains("@alice asks (+1 more)\n Run a command\n ls\n\n ❯ 1. Allow once\n   2. Always allow, every member\n   3. Deny\n\n ↑↓/1–3  Pick    Enter  Allow once    Esc  Deny\n─"),
            "{text}"
        );
    assert!(!text.lines().any(|l| l.starts_with('>')), "{text}");
    // a click on an answer's row answers with it
    let y = text.lines().position(|l| l.contains("3. Deny")).unwrap_or_else(|| panic!("{text}"));
    app.handle(Ev::Click(40, y as u16));
    assert_eq!(app.asks.len(), 1);
    assert!(app.entries.iter().any(|e| e.text == "Run a command\nls" && e.kind == Kind::Ask(AskState::Denied)));
    // ↓ and a number move the ❯ and do not answer; Enter answers with it
    let press = |app: &mut App, code| app.key_at(KeyEvent::from(code), now + Duration::from_millis(300));
    draw(&app);
    press(&mut app, KeyCode::Down);
    // the key line names the answer Enter gives
    let text = draw(&app);
    assert!(text.contains(" ❯ 2. Always allow") && text.contains("Enter  Always allow    Esc  Deny"), "{text}");
    press(&mut app, KeyCode::Char('3'));
    let text = draw(&app);
    assert!(text.contains(" ❯ 3. Deny") && text.contains("Enter  Deny    Esc  Deny") && app.asks.len() == 1 && app.input.is_empty(), "{text}");
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Enter);
    assert!(app.asks.is_empty() && app.entries.iter().any(|e| e.text == "Run a command\npwd" && e.kind == Kind::Ask(AskState::Allowed)));
    // Esc denies; but with the stream lifted or an entry picked it
    // returns the stream to its end first
    ask(&mut app, "date");
    draw(&app);
    app.lift.set(3);
    press(&mut app, KeyCode::Esc);
    app.sel = Some(0);
    press(&mut app, KeyCode::Esc);
    assert!(app.asks.len() == 1 && app.lift.get() == 0 && app.sel.is_none());
    press(&mut app, KeyCode::Esc);
    assert!(app.asks.is_empty() && app.entries.iter().any(|e| e.text == "Run a command\ndate" && e.kind == Kind::Ask(AskState::Denied)));
    // with something written the keys are the message's, Ctrl's answer
    ask(&mut app, "id");
    press(&mut app, KeyCode::Char('h'));
    press(&mut app, KeyCode::Char('1'));
    press(&mut app, KeyCode::Down);
    // and the composer is back under the ask
    let text = draw(&app);
    assert!(app.input.text() == "h1" && app.asks.len() == 1 && text.contains(" Ctrl+Y  Allow once    Ctrl+A  Always allow    Ctrl+X  Deny"), "{text}");
    assert!(text.lines().any(|l| l.starts_with("> h1")), "{text}");
    app.key_at(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL), now + Duration::from_millis(300));
    assert!(app.asks.is_empty() && app.input.text() == "h1");
    // under a panel, which has the keys till Esc, only a click is named,
    // and it answers
    app.input = Prompt::default();
    ask(&mut app, "whoami");
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    let text = draw(&app);
    assert!(app.panel.is_some() && text.contains(" Click  Answer    Its keys work after Esc") && !text.contains("↑↓/1–3"), "{text}");
    let y = text.lines().position(|l| l.contains("3. Deny")).unwrap_or_else(|| panic!("{text}"));
    app.handle(Ev::Click(40, y as u16));
    assert!(app.asks.is_empty() && app.panel.is_some());
}

#[test]
fn a_post_for_the_user_waits_until_seen() {
    let mut app = app();
    let post = |id: i64, to: &str| Posted {
        id,
        author: "bob".into(),
        kind: "question".into(),
        body: format!("@{to} ok?"),
        mentions: vec![to.into()],
        about: Default::default(),
    };
    // a full head: "for you" ends the post's last line, not cut at the edge
    {
        let mut a = App::offline(&["ann"]);
        let body = "@robin re #: No: with the last byte read, the end is the file's length already. The clamp goes, and its test turns into one for a file with no newline.";
        a.posted(Posted { id: 9, author: "ann".into(), kind: "answer".into(), body: body.into(), mentions: vec!["robin".into()], about: Default::default() });
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 4)).unwrap();
        term.draw(|f| a.draw_stream(f, f.area())).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        let rows: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        assert!(rows[0].ends_with("already. The") && rows[1].ends_with("newline.  for you"), "{text}");
    }
    app.posted(post(1, "robin"));
    app.posted(post(2, "carol"));
    app.posted(post(3, "robin"));
    assert_eq!(app.unread, [0, 2]);
    let (lines, _) = app.render_entry(&app.entries[0], false, false, 6, 80);
    let mark = lines[0].spans[2].style;
    assert!(mark.fg == Some(Color::Yellow) && mark.add_modifier.contains(Modifier::BOLD) && mark.bg.is_none());
    // Ctrl+G goes to the oldest, then the next
    app.filter = Filter::Agent(0);
    app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!((app.sel, app.filter == Filter::All, app.unread.clone()), (Some(0), true, vec![2]));
    // selecting it with the arrows reads it too
    app.select(1);
    app.select(1);
    assert!(app.unread.is_empty());
    app.posted(post(4, "robin"));
    // answering reads everything
    app.input.insert_str("@bob yes");
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.unread.is_empty());
}

#[test]
fn each_ones_turn_reads_apart_and_the_selected_entry_stands_out() {
    let mut app = app();
    app.entry("bob", Some(1), Kind::Text, "one".into(), String::new());
    app.entry("bob", Some(1), Kind::Text, "two".into(), String::new());
    app.entry("alice", Some(0), Kind::Text, "three".into(), String::new());
    let text: Vec<String> = app.stream_lines(10, 40).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    let at = text.iter().position(|l| l.ends_with("two")).unwrap_or_else(|| panic!("{text:?}"));
    // none between bob's two, one before alice's
    assert!(text[at - 1].ends_with("one") && text[at + 1].is_empty() && text[at + 2].ends_with("three"), "{text:?}");
    app.sel = Some(1);
    let lines = app.stream_lines(10, 40);
    let two = lines.iter().find(|l| l.spans.iter().any(|s| s.content == "two")).unwrap();
    assert_eq!((two.width(), two.style.bg), (40, Some(SELECTED)));
    // a click on an entry selects it; Enter opens it, the box as tall as it
    let draw = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let s = draw(&app);
    let row = s.lines().position(|l| l.ends_with("one")).unwrap_or_else(|| panic!("{s}"));
    app.handle(Ev::Click(30, row as u16));
    assert_eq!(app.sel, Some(0));
    app.key(KeyEvent::from(KeyCode::Enter));
    let s = draw(&app);
    // a blank row between the status line and its top border
    assert!(s.lines().nth(1).is_some_and(|l| l.trim().is_empty()) && s.lines().nth(4).is_some_and(|l| l.contains('└')), "{s}");
    // in a full stream a click selects in place: nothing moves
    app.key(KeyEvent::from(KeyCode::Esc));
    app.key(KeyEvent::from(KeyCode::Esc));
    for n in 0..30 {
        app.entry(["bob", "alice"][n % 2], Some(n % 2), Kind::Text, format!("line {n}"), String::new());
    }
    let before = draw(&app);
    let row = before.lines().position(|l| l.ends_with("line 25")).unwrap_or_else(|| panic!("{before}"));
    app.handle(Ev::Click(30, row as u16));
    assert_eq!(app.entries[app.sel.unwrap()].text, "line 25");
    assert_eq!(draw(&app), before);
}

#[test]
fn a_wake_held_over_a_restart_goes_if_its_member_read_past_it() {
    let app = App::offline(&["alice", "bob"]);
    // bob read to message 10 while the restart waited; alice never joined
    app.hub.write(|s| s.join("bob").and_then(|_| s.set_seen("bob", 10))).unwrap();
    let wake = |name: &str, about: i64| (name.to_owned(), about, format!("{name} {about}"));
    let mut told = vec![wake("bob", 7), wake("bob", 12), wake("bob", 0), wake("alice", 7)];
    app.unread_wakes(&mut told);
    let kept: Vec<&str> = told.iter().map(|t| t.2.as_str()).collect();
    assert_eq!(kept, ["bob 12", "bob 0", "alice 7"]);
}

#[test]
fn restart_updates_the_saved_advisor_instruction_without_losing_the_message() {
    let app = App::offline(&["bob"]);
    const OLD: &str = "\n\nPlan it and add its tasks; the writer claims them.";
    let message = format!("Did it say this?{OLD}");
    let raw = format!("[collab] #7 @robin wrote to everyone, for you to plan:\n{message}{OLD}{}", wake::READ_FIRST);
    let quote = format!("[collab] #8 @robin wrote to you:\n{raw}");
    let saved = [("bob".to_owned(), 7, raw), ("bob".to_owned(), 8, quote.clone())];
    let mut told: Vec<(String, i64, String)> = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    app.unread_wakes(&mut told);
    let head = "[collab] #7 @robin wrote to everyone, for you to handle";
    assert_eq!(told[0].2, format!("{head}:\n{message}{}{}", wake::ADVISOR_ACTION, wake::READ_FIRST));
    assert_eq!(told[1].2, quote);
    let read = "No new messages.";
    let wake = wake::woken(&[(7, told[0].2.clone())], read);
    assert!(wake.starts_with(&format!("{head}:\n{message}{}", wake::ADVISOR_ACTION)), "{wake}");
    assert_eq!(wake.matches(OLD).count(), 1);
}

#[test]
fn after_a_restart_every_member_goes_on() {
    let mut app = App::offline(&["alice", "bob"]);
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    // what they are told is kept, as while a restart waits
    app.waiting = true;
    // a first start wakes only who holds something
    app.resume_held(None, &[]);
    let told: Vec<&str> = app.held.iter().map(|(n, ..)| n.as_str()).collect();
    assert_eq!(told, ["alice"]);
    // after a restart the rest go on too, when something was said and a goal is kept
    let id = app.hub.post("robin", "say", "Goal: collab on Windows").unwrap();
    app.submit(&format!("/keep {id}"));
    app.held.clear();
    app.resume_held(Some("bob"), &[]);
    assert!(app.held[0].2.contains("task 1 is yours"), "{}", app.held[0].2);
    assert_eq!(app.held[1].0, "bob");
    assert!(app.held[1].2.starts_with("[collab] collab restarted (@bob asked for it)"), "{}", app.held[1].2);
    // each goes with its read, not a word asking for one
    assert!(app.agents.iter().all(|a| a.read_due) && !app.held.iter().any(|h| h.2.contains("Call `read`")));
    // one woken anyway for what it was told while the restart waited is not woken twice
    app.held.clear();
    app.resume_held(Some("bob"), &["bob"]);
    let told: Vec<&str> = app.held.iter().map(|(n, ..)| n.as_str()).collect();
    assert_eq!(told, ["alice"]);
}

#[test]
fn a_waiting_owner_gets_no_compaction_or_restart_reminder() {
    let mut app = App::offline(&["alice", "bob"]);
    app.waiting = true;
    app.hub.write(|s| {
        let mut title = String::new();
        s.add_task(1, "Waiting task", "alice", None, None).unwrap();
        s.add_task(2, "Target", "bob", None, None).unwrap();
        s.claim(1, "alice", &mut title).unwrap();
        s.claim(2, "bob", &mut title).unwrap();
        s.set_task_wait(1, crate::store::TaskWait::Task(2)).unwrap();
    });
    assert!(!app.works_on("alice"));
    assert!(app.compacted_note("alice").is_none());
    assert!(app.compacted_note("bob").unwrap().contains("task 2 is yours"));
    app.resume_held(Some(""), &[]);
    assert_eq!(app.held.iter().map(|(name, ..)| name.as_str()).collect::<Vec<_>>(), ["bob"]);
}

#[test]
fn after_a_restart_one_with_nothing_goes_toward_what_the_person_keeps() {
    let mut app = App::offline(&["alice"]);
    app.waiting = true;
    let said = |app: &App| app.held.iter().map(|(.., t)| t.clone()).collect::<String>();
    app.hub.post("robin", "say", "hello").unwrap();
    app.resume_held(Some(""), &[]);
    // an empty board and no goal kept: nothing to go on with, so no wake
    assert!(app.held.is_empty(), "{}", said(&app));
    // the person keeps a goal: the wake names it, and no work of its own
    let id = app.hub.post("robin", "say", "Goal: collab on Windows\nfirst the paths").unwrap();
    app.submit(&format!("/keep {id}"));
    app.held.clear();
    app.resume_held(Some(""), &[]);
    let s = said(&app);
    // a kept rule is no goal: the member then goes on as before
    assert!(s.contains(&format!("is a goal, open a task for its next step and invent no other work:\n- #{id}: Goal: collab on Windows\n\nWith no goal among them (a rule is not one), there is nothing.")), "{s}");
    assert!(!s.contains("first the paths"), "{s}");
}

#[test]
fn after_a_restart_as_many_go_on_as_there_is_work_for() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    app.waiting = true;
    let told = |app: &App| app.held.iter().map(|(n, ..)| n.clone()).collect::<Vec<_>>();
    // nothing open and nothing said: no one is woken for nothing
    app.resume_held(Some(""), &[]);
    assert!(told(&app).is_empty());
    // nothing open and no goal kept, though something was said: still no one
    let id = app.hub.post("robin", "say", "Goal: collab on Windows").unwrap();
    app.resume_held(Some(""), &[]);
    assert!(told(&app).is_empty());
    // a goal kept: one goes on, to open its next step
    app.submit(&format!("/keep {id}"));
    app.held.clear();
    app.resume_held(Some(""), &[]);
    assert_eq!(told(&app), ["alice"]);
    // two open tasks to take; the larger one is done through its part
    let mut t = String::new();
    app.hub.add_task("tern", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("logo", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("fmt", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.held.clear();
    app.resume_held(Some(""), &[]);
    assert_eq!(told(&app), ["alice", "bob"]);
}

#[test]
fn a_review_whose_check_runs_again_wakes_its_reviewer_by_the_pass() {
    let mut app = App::offline(&["alice", "bob"]);
    app.waiting = true;
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    app.resume_held(Some(""), &[]);
    assert!(app.held.iter().any(|(n, _, m)| n == "bob" && m.contains("you review task 1")), "{:?}", app.held);
    // its check cut short runs again: the pass wakes bob, not this too
    app.hub.check_start(1, "c0ffee");
    app.held.clear();
    app.resume_held(Some(""), &[]);
    assert!(!app.held.iter().any(|(n, ..)| n == "bob"), "{:?}", app.held);
}

/// The notices a restart posted of reviews handed over, and who reviews task 1.
fn handed(app: &App) -> (Vec<String>, Vec<String>) {
    let mut said = Vec::new();
    app.hub.read(|s| s.recent(50, &mut said)).unwrap();
    let notices = said.into_iter().filter(|m| m.body.contains("cannot review")).map(|m| m.body).collect();
    let mut by = Vec::new();
    for name in ["robin", "bob", "carol"] {
        let mut ids = Vec::new();
        app.hub.read(|s| s.reviews_of(name, &mut ids)).unwrap();
        if ids.iter().any(|(id, ..)| *id == 1) {
            by.push(name.to_owned());
        }
    }
    (notices, by)
}

/// Task 1 by ann, done, and in review by `reviewer`.
fn in_review(app: &App, reviewer: &str) {
    let mut t = String::new();
    app.hub.set_person("robin");
    app.hub.set_roster(app.agents.iter().map(|a| a.name.clone()).collect());
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "ann", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "ann", Some("x"), Some(reviewer), &mut t)).unwrap();
}

#[test]
fn a_restart_gives_the_person_s_review_to_a_member_that_can_take_it_once() {
    let mut app = App::offline(&["ann", "bob"]);
    in_review(&app, "robin");
    app.resume_held(Some(""), &[]);
    app.resume_held(Some(""), &[]);
    let (notices, by) = handed(&app);
    assert_eq!(by, ["bob"]);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].starts_with("@robin cannot review task 1 by @ann; @bob reviews it: look at the change"), "{notices:?}");
}

#[test]
fn a_restart_gives_a_removed_member_s_review_to_the_person_once() {
    let mut app = App::offline(&["ann", "carol"]);
    in_review(&app, "carol");
    app.agents[1].removed = true;
    app.hub.set_roster(vec!["ann".into()]);
    app.resume_held(Some(""), &[]);
    app.resume_held(Some(""), &[]);
    let (notices, by) = handed(&app);
    assert_eq!(by, ["robin"]);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].starts_with("@carol cannot review task 1 by @ann; @robin reviews it, as no other member can"), "{notices:?}");
}

#[test]
fn the_person_opens_votes_on_and_closes_a_poll() {
    let mut app = app();
    app.hub.set_roster(vec!["alice".into()]);
    app.submit("/poll Sub-agents? | yes | no");
    let row: String = app.tasks_line(100).spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(row.contains(" poll 1 0/1  Sub-agents?"), "{row}");
    // the Ctrl+T panel lists it under the tasks
    app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30));
    let Ok(_) = term.draw(|f| app.draw(f));
    let shown = buffer_text(term.backend().buffer(), false);
    assert!(shown.contains("poll 1  0/1 voted") && shown.contains("  Sub-agents?"), "{shown}");
    app.panel = None;
    app.submit("/vote 1 yes");
    assert!(app.entries.last().is_some_and(|e| e.text.contains("the why too")));
    app.submit("/vote 1 yes big searches");
    assert!(app.entries.last().is_some_and(|e| e.text.starts_with("voted on poll 1 (0 of 1 voters)")), "{}", app.entries.last().unwrap().text);
    app.submit("/poll close 1");
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(!board.contains("poll 1"), "{board}");
    assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("closed poll 1"));
}

#[test]
fn a_start_shows_the_posts_from_before_then_a_rule() {
    let mut app = App::offline(&["alice"]);
    let first = app.entries.len();
    // a first start: nothing before, no rule, so the intro is said
    assert!(!app.replay());
    assert_eq!(app.entries.len(), first);
    app.hub.post("robin", "say", "hello").unwrap();
    app.hub.post("alice", "question", "@robin tabs?").unwrap();
    app.hub.notice_to("ready", "@alice marked collab/alice ready to merge into master", None, About::default()).unwrap();
    app.hub.notice_to("leave", "@alice left", None, About::default()).unwrap();
    assert!(app.replay());
    let shown: Vec<(&str, &str)> = app.entries[first..].iter().map(|e| (e.text.as_str(), e.topic.as_str())).collect();
    assert_eq!(
        shown,
        [
            ("hello", ""),
            ("[question] @robin tabs?", ""),
            ("@alice marked collab/alice ready to merge into master", "ready"),
            ("collab started again", "restarted")
        ]
    );
    // as posted, a post to the person stands out; nothing is done again
    assert!(app.entries[first].kind == Kind::Mine && app.entries[first + 1].kind == (Kind::Post { to_me: true }));
    assert!(app.unread.is_empty());
    assert_eq!(app.entries[first].at.len(), 5);
}

#[test]
fn a_restart_shows_the_stream_as_it_was_the_members_work_too() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    app.info("collab for /r. Members: @alice.".into());
    let t = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Edit a.rs".into(), "the call".into());
    app.entries[t].diff = vec![(Mark::Del, "old".into()), (Mark::Add, "new".into())];
    app.entries[t].took = Some(Duration::from_millis(1500));
    app.entry("alice", Some(0), Kind::Text, "done".into(), String::new());
    app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Bash cargo test".into(), String::new());
    app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Bash git push".into(), String::new());
    let n = app.entry(SYSTEM, None, Kind::Notice, "@alice claimed task 7: the lexer".into(), String::new());
    app.entries[n].topic = "claim".into();
    app.sent = vec!["hi\nall".into(), "/help".into()];
    app.keep().unwrap();
    // the next start: the stream as it was, nothing live, then the rule
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    let first = next.entries.len();
    next.replay();
    // ↑ has what was sent before
    assert_eq!(next.sent, ["hi\nall", "/help"]);
    let shown: Vec<(&str, Option<usize>)> = next.entries[first..].iter().map(|e| (e.text.as_str(), e.agent)).collect();
    assert_eq!(
        shown,
        [
            ("Edit a.rs", Some(0)),
            ("done", Some(0)),
            ("Bash cargo test", Some(0)),
            ("Bash git push", Some(0)),
            ("@alice claimed task 7: the lexer", None),
            ("collab started again", None)
        ]
    );
    let kinds: Vec<Kind> = next.entries[first..].iter().map(|e| e.kind).collect();
    assert!(kinds == [Kind::Tool(ToolState::Ok), Kind::Text, Kind::Tool(ToolState::Interrupted), Kind::Ask(AskState::Withdrawn), Kind::Notice, Kind::Info]);
    let edit = &next.entries[first];
    assert_eq!((edit.diff.len(), edit.took, edit.detail.as_str()), (2, Some(Duration::from_millis(1500)), "the call"));
    assert_eq!(next.titles.get(&7).map(String::as_str), Some("the lexer"));
    // read once: a second start finds none and replays the posts
    assert!(!dir.path().join(STREAM_FILE).exists());
}

#[test]
fn a_restart_keeps_what_is_unread_unread() {
    // After a restart, what was unread showed as read
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let read = app.entry("alice", None, Kind::Post { to_me: true }, "[answer] @robin read".into(), String::new());
    let unread = app.entry("alice", None, Kind::Post { to_me: true }, "[answer] @robin not yet".into(), String::new());
    app.unread = vec![unread];
    assert_ne!(read, unread);
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.replay();
    let shown: Vec<&str> = next.unread.iter().map(|&i| next.entries[i].text.as_str()).collect();
    assert_eq!(shown, ["[answer] @robin not yet"]);
}

#[test]
fn a_restart_reads_inbox_conversations_outside_the_kept_stream() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    for n in 0..tsp::MEMBER_SHOWN {
        app.hub.post("alice", "say", &format!("@robin Earlier conversation {n}")).unwrap();
    }
    let root = app.hub.post("alice", "say", "@robin Archive root").unwrap();
    // The root and its answers lie on different pages of the store read.
    for _ in 0..2050 {
        app.hub.post("alice", "say", "@bob Unrelated stored work").unwrap();
    }
    let mine = app.hub.post("robin", "say", &format!("@alice re #{root}: My old answer")).unwrap();
    let reply = app.hub.post("alice", "answer", &format!("re #{mine}: Old unread reply")).unwrap();
    let elsewhere = app.hub.post("bob", "finding", "Not a message to Robin").unwrap();
    app.hub.post("alice", "answer", &format!("@bob re #{elsewhere} (\"@robin\"): Only @bob should read `@all`.")).unwrap();
    let i = app.entry("alice", None, Kind::Post { to_me: true }, "[answer] Old unread reply".into(), format!("re #{mine}: Old unread reply"));
    app.entries[i].post = reply;
    app.unread.push(i);
    for n in 0..KEPT {
        app.info(format!("Filler stream entry {n}"));
    }
    app.keep().unwrap();

    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.hub = app.hub.clone();
    assert!(next.replay());
    let rows = next.inbox();
    assert_eq!(rows.len(), tsp::MEMBER_SHOWN);
    assert_eq!(next.entries[rows[0].0].post, reply);
    assert_eq!(next.entries[rows.last().unwrap().0].post, 2);
    assert!(rows[0].3);
    assert!(rows[1..].iter().all(|r| !r.3));
    assert_eq!(next.conversation(rows[0].0).into_iter().map(|(i, _, _)| next.entries[i].post).collect::<Vec<_>>(), [root, mine, reply]);
    assert!(!next.entries.iter().any(|e| e.post == root && next.visible(e)));
    assert!(!next.copy_rows().iter().any(|(_, _, _, body)| body.contains("Archive root")));
    next.read(Some(rows[0].0));
    assert!(!next.inbox()[0].3);
    next.keep().unwrap();

    let mut again = App::offline(&["alice"]);
    again.paths.data = dir.path().to_path_buf();
    again.hub = next.hub.clone();
    assert!(again.replay());
    assert!(!again.inbox()[0].3, "Opening a restored row keeps it read on the next restart");
}

#[test]
fn a_restart_does_not_reopen_archived_cancelled_plans() {
    let dir = tempfile::tempdir().unwrap();
    let mut before = App::offline(&["alice", "bob"]);
    before.paths.data = dir.path().into();
    let about = About { step: Some("plan.user".into()), ..About::default() };
    let linked = before.hub.post_about("alice", "plan", "@robin Archived cancelled plan", &about).unwrap();
    let alone = before.hub.post_about("bob", "plan", "@robin Standalone cancelled plan", &about).unwrap();
    before.hub.write(|s| {
        for id in [linked, alone] {
            s.set_plan(id, "plan.cancelled").unwrap();
        }
    });
    let reply = before.hub.post("alice", "answer", &format!("@robin re #{linked}: Nothing is going to run.")).unwrap();
    before.info("The last saved line is not a post.".into());
    before.keep().unwrap();

    let mut after = App::offline(&["alice", "bob"]);
    after.paths.data = dir.path().into();
    after.hub = before.hub.clone();
    assert!(after.replay());
    let rows = after.inbox();
    assert_eq!(rows.iter().map(|row| after.entries[row.0].post).collect::<Vec<_>>(), [reply]);
    let thread = after.thread(rows[0].0);
    assert_eq!(thread.iter().map(|&i| after.entries[i].post).collect::<Vec<_>>(), [linked, reply]);
    assert_eq!(after.closed_plan(linked).as_deref(), Some("Plan cancelled. No work will start."));
    assert!(!after.plan_waiting(thread[0]));
}

#[test]
fn a_restart_only_restores_inbox_posts_after_clear() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    app.hub.post("alice", "say", "@robin Before clear").unwrap();
    app.submit("/clear");
    app.keep().unwrap();

    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.hub = app.hub.clone();
    next.replay();
    assert!(next.inbox().is_empty());
    let post = next.hub.post("alice", "say", "@robin After clear").unwrap();
    for n in 0..KEPT {
        next.info(format!("Filler stream entry {n}"));
    }
    next.keep().unwrap();

    let mut again = App::offline(&["alice"]);
    again.paths.data = dir.path().to_path_buf();
    again.hub = next.hub.clone();
    assert!(again.replay());
    assert_eq!(again.inbox().iter().map(|row| again.entries[row.0].post).collect::<Vec<_>>(), [post]);
}

#[test]
#[ignore]
fn inbox_replay_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let loops = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse::<usize>().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    app.hub.write(|s| {
        for i in 1..=10_000 {
            let body = if i % 100 == 0 { "@robin An answer for you" } else { "@bob Unrelated work in the group" };
            s.post(i, "alice", "say", body, &About::default()).unwrap();
        }
    });
    for n in 0..KEPT {
        app.info(format!("Filler stream entry {n}"));
    }
    app.keep().unwrap();
    let kept = std::fs::read(dir.path().join(STREAM_FILE)).unwrap();
    let (mut allocs, mut bytes, mut elapsed) = (0, 0, 0);
    for _ in 0..loops {
        app.entries.clear();
        std::fs::write(dir.path().join(STREAM_FILE), &kept).unwrap();
        let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        assert!(app.replay());
        elapsed += start.elapsed().as_nanos();
        allocs += crate::ALLOCS.load(Relaxed) - a;
        bytes += crate::ALLOC_BYTES.load(Relaxed) - b;
    }
    println!("COLLAB_BENCH {allocs} {bytes} {elapsed}");
}

/// A failed turn's status is kept over a restart. An entry with none
/// keeps the bytes it had before collab kept a status, and such an old
/// line reads back with no status. A line keeps the words it was kept with,
/// also those that collab no longer writes.
#[test]
fn a_restart_keeps_a_failed_turns_status_and_old_lines_read_without() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let why = "HTTP 429: the ChatGPT plan's usage is used up (subscription_sharing_usage_limit_exceeded)";
    let text = format!("@alice's turn failed: {why}; collab sends @alice nothing until you choose Retry");
    let failed = app.entry("alice", Some(0), Kind::Info, text.clone(), why.into());
    app.entries[failed].topic = "failed".into();
    app.entries[failed].code = Some(429);
    app.entry("alice", Some(0), Kind::Info, "@alice's turn failed: lost".into(), "lost".into());
    app.keep().unwrap();
    let kept = std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap();
    let lines: Vec<&str> = kept.lines().collect();
    assert!(lines[0].ends_with(r#","unread":false,"code":429}"#), "{}", lines[0]);
    assert!(lines[1].ends_with(r#","unread":false}"#), "{}", lines[1]);
    // a line from before: no code key at all
    let old = lines[0].replace(r#","code":429"#, "");
    std::fs::write(dir.path().join(STREAM_FILE), format!("{}\n{old}\n", lines[0])).unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.replay();
    let read: Vec<_> = next.entries.iter().filter(|e| e.text.contains("turn failed")).map(|e| (e.text.as_str(), e.detail.as_str(), e.code)).collect();
    assert_eq!(read, [(text.as_str(), why, Some(429)), (text.as_str(), why, None)]);
}

#[test]
fn which_failures_collab_retries_and_when() {
    let min = |m: u64| Some(Duration::from_secs(m * 60));
    // a passing fault: 1, 5, 15 minutes, then the person's
    for e in ["API Error: 529 Overloaded", "API Error: 500 Internal server error", "API Error: Connection lost mid-response."] {
        assert_eq!([0, 1, 2, 3].map(|n| retry_after(e, n)), [min(1), min(5), min(15), None], "{e}");
    }
    assert_eq!(retry_after("API Error: The response stopped arriving.", 0), min(1));
    assert_eq!(retry_after("API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)", 0), min(1));
    // a usage limit: every 30 minutes for 6 hours
    for e in ["Claude AI usage limit reached|1733400000", "You've hit your limit · resets 3pm (Europe/Istanbul)", "API Error: 429 rate_limit_error"] {
        assert_eq!((retry_after(e, 0), retry_after(e, 11), retry_after(e, 12)), (min(30), min(30), None), "{e}");
    }
    // one a retry repeats
    for e in [
        "API Error: 400 Prompt is too long",
        "API Error: 401 authentication_error",
        "Invalid API key · Please run /login",
        "API Error: 400 Connection field is invalid",
    ] {
        assert_eq!(retry_after(e, 0), None, "{e}");
    }
}

#[test]
fn the_openai_retry_budget_ends_without_a_turn_timer() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    app.agents[0].harness = harness::Kind::OpenAi;
    app.agents[0].status = Status::Working;
    app.tx = Some(mpsc::channel().0);
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    // An older pending timer must not retry the new failed turn.
    app.events.retries.insert("alice".into(), 1);
    app.agent_event(
        0,
        AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "Retry limit reached. Choose Retry to continue".into(), retry: Never },
    );
    let card = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
    assert_eq!(app.events.retries.get("alice"), None, "{}", app.entries[card].text);
    let (_, buttons) = app.special_lines(card, &app.entries[card], false, 8, 100).unwrap();
    assert!(buttons.iter().any(|(_, _, _, msg)| matches!(*msg, tsp::Msg::Retry(ix) if ix == card)));
    app.handle(Ev::Retry("alice".into(), 1));
    assert!(turns.lock().unwrap().is_empty());
    assert_eq!(app.entries[card].topic, "failed");

    app.keep().unwrap();
    let mut reopened = App::offline(&["alice"]);
    reopened.paths.data = dir.path().to_path_buf();
    reopened.agents[0].harness = harness::Kind::OpenAi;
    reopened.agents[0].run_on(Box::new(Suggests(turns.clone())));
    assert!(reopened.restore());
    assert!(reopened.entries.iter().any(|e| e.detail.contains("Choose Retry")));
    reopened.handle(Ev::Retry("alice".into(), 1));
    assert!(reopened.events.retries.is_empty() && turns.lock().unwrap().is_empty());

    app.retry(card);
    app.retry(card);
    assert_eq!(*turns.lock().unwrap(), [None]);
}

#[test]
fn a_repeated_openai_policy_refusal_leaves_one_active_retry_and_no_timer() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    app.agents[0].harness = harness::Kind::OpenAi;
    app.tx = Some(mpsc::channel().0);
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    let refusal = |app: &mut App| {
        let reason = "OpenAI blocked this request under its cybersecurity policy.";
        app.agents[0].status = Status::Working;
        app.events.retries.insert("alice".into(), 1);
        app.agent_event(
            0,
            AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: reason.into(), retry: member_types::TurnRetry::Refused(reason) },
        );
        assert!(app.events.retries.is_empty());
        assert!(!app.agents[0].limited);
    };
    refusal(&mut app);
    let first = app.entries.iter().position(|e| e.topic == "failed").unwrap();
    app.retry(first);
    refusal(&mut app);
    assert_eq!(app.entries[first].topic, "retried");
    assert_eq!(app.entries.iter().filter(|e| e.topic == "failed").count(), 1);
    assert_eq!(*turns.lock().unwrap(), [None]);
}

#[test]
fn the_chatgpt_plan_s_usage_limit_holds_the_member_until_retry() {
    let mut app = app();
    let (tx, _rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    // a passing failure first: its timer is set
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "API Error: 529 Overloaded".into(), retry: ProviderText });
    assert_eq!(app.events.retries.get("alice"), Some(&1));
    app.agents[0].status = Status::Working;
    let error =
        "HTTP 429: the ChatGPT plan's usage is used up (subscription_sharing_usage_limit_exceeded). Manage ChatGPT usage: https://chatgpt.com/settings/usage";
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: PlanLimit });
    // no timer and no reset time guessed: it waits for the person
    let ix = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
    assert!(app.agents[0].limited && !app.events.retries.contains_key("alice"));
    // the timer of the failure before comes: it ends no hold
    app.handle(Ev::Retry("alice".into(), 1));
    assert!(app.agents[0].limited && app.entries[ix].topic == "failed");
    // nor does a side question go
    app.agents[0].session = Some("s1".into());
    app.submit("/btw @alice what now?");
    assert!(app.entries.last().unwrap().text.contains("no side question goes until then"), "{}", app.entries.last().unwrap().text);
    assert!(app.entries[ix].text.contains("collab sends @alice nothing until you choose Retry") && !app.entries[ix].text.contains("retries at"));
    // a mention and a compaction wait; neither is sent
    app.tell(0, 5, "[collab] @bob wrote to you.".into());
    app.agents[0].compact().unwrap();
    assert_eq!(app.agents[0].queue.len(), 1);
    assert!(app.agents[0].status == Status::Idle);
    // Retry ends the hold
    app.retry(ix);
    assert!(!app.agents[0].limited);
    // a side question the limit refuses holds the member too, with Retry
    app.btw_answer("alice", "what now?".into(), Ok(harness::SideAnswer::PlanLimit(error.into())));
    let ix = app.entries.iter().rposition(|e| e.topic == "btw failed").unwrap();
    assert!(app.agents[0].limited && app.entries[ix].detail.contains("nothing until you choose Retry"));
    // a turn that ends meanwhile leaves the side question's Retry be
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].limited && app.entries[ix].topic == "btw failed");
    // its Retry asks the question again aside: the member's conversation
    // is told nothing
    let queued = app.agents[0].queue.len();
    app.retry(ix);
    assert!(!app.agents[0].limited && app.entries[ix].topic == "btw retried");
    assert_eq!(app.agents[0].queue.len(), queued);
    assert!(app.agents[0].status == Status::Idle);
    assert!(!app.entries.iter().any(|e| e.text.contains("Your last turn failed")));
    assert_eq!(app.entries.last().unwrap().text, "asking @alice aside: what now?");
    // Even the exact display text does not hold an ordinary error.
    app.btw_answer("alice", "what now?".into(), Err(error.into()));
    assert!(!app.agents[0].limited);
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: Never });
    assert!(!app.agents[0].limited && !app.events.retries.contains_key("alice"));
    // a failure that passes holds nothing
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "API Error: 529 Overloaded".into(), retry: ProviderText });
    assert!(!app.agents[0].limited && app.events.retries.contains_key("alice"));
}

#[test]
fn a_restart_keeps_a_subagents_type() {
    use crate::runtime::member::AgentEvent;
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let input = serde_json::json!({ "description": "Read a file", "subagent_type": "Explore", "prompt": "Read a.txt" });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "It holds hello.".into() });
    app.agent_event(0, AgentEvent::ToolUse { id: "t2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.replay();
    let sub = |text: &str| next.entries.iter().find(|e| e.text.starts_with(text)).unwrap().sub.clone();
    assert_eq!(sub("Agent Read a file"), Some(("Explore".to_owned(), String::new())));
    assert_eq!(sub("Bash ls"), None);
}

#[test]
fn a_subagents_long_report_gives_way_to_what_it_was_sent_for() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["alice"]);
    let input = serde_json::json!({ "description": "Find where the plan reads a key row", "subagent_type": "general-purpose", "prompt": "Look" });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    let report = format!("The change is right: {}", "the key row is read once per output row ".repeat(4));
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: report });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    let head = s.lines().find(|l| l.contains("Agent ")).unwrap();
    // the description whole, the report cut to the line with its …
    assert!(head.contains("Find where the plan reads a key row  general-purpose ·") && head.contains("…  ▸"), "{s}");
}

#[test]
fn a_cleared_stream_stays_cleared_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    app.info("hello".into());
    app.submit("/clear");
    app.keep().unwrap();
    // the next start: the welcome, not the posts from before the clear
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.hub.post("robin", "say", "hello").unwrap();
    let first = next.entries.len();
    assert!(!next.replay());
    assert_eq!(next.entries.len(), first);
}

#[test]
fn api_attempt_receipts_count_only_kept_output() {
    use member_types::ApiAttempt;
    for (answered, kept_tool) in [(false, false), (true, false), (true, true)] {
        let mut app = app();
        app.agents[0].works();
        app.agents[0].since = Some(Instant::now());
        app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
        app.agent_event(0, AgentEvent::ToolUse { id: "discard".into(), name: "Bash".into(), input: serde_json::json!({"command":"fixture"}) });
        app.agent_event(0, AgentEvent::Text("discarded partial text".into()));
        app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
        if answered {
            app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
            if kept_tool {
                app.agent_event(0, AgentEvent::ToolUse { id: "keep".into(), name: "web_search".into(), input: serde_json::json!({"query":"fixture"}) });
            }
            app.agent_event(0, AgentEvent::Text("final reply".into()));
            app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
        }
        app.agent_event(0, AgentEvent::TurnEnd { is_error: !answered, cost: None, window: 0, error: String::new(), retry: Never });
        let receipts: Vec<_> = app.entries.iter().filter(|e| e.topic.starts_with("receipt")).collect();
        assert_eq!(receipts.len(), usize::from(kept_tool));
        assert!(receipts.iter().all(|e| e.text.ends_with("1 tool call")));
    }
}

#[test]
fn a_design_the_advisor_leaves_unanswered_is_told_to_it_once() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    app.hub.set_role("bob", Some(Role::Advisor));
    let post = |app: &mut App, author: &str, kind: &str, body: &str, mentions: &[&str]| {
        let id = app.hub.post(author, kind, body).unwrap();
        let about = About { actor: (author == SYSTEM).then(|| "alice".into()), ..Default::default() };
        app.posted(Posted {
            id,
            author: author.into(),
            kind: kind.into(),
            body: body.into(),
            mentions: mentions.iter().map(|m| m.to_string()).collect(),
            about,
        });
        id
    };
    let designs = |app: &App, i: usize| app.agents[i].designs.iter().map(|(id, by)| (*id, by.clone())).collect::<Vec<_>>();
    // its turn ended: what collab tells it then
    let end = |app: &mut App, i: usize| {
        for a in &mut app.agents {
            a.queue.clear();
        }
        app.unanswered_designs(i);
        app.agents[i].queue.drain(..).map(|(_, t)| t).collect::<Vec<_>>()
    };
    let d1 = post(&mut app, "alice", "design", "the wire format", &[]);
    assert_eq!(designs(&app, 1), [(d1, "alice".to_owned())]);
    // still in its queue: not told
    app.unanswered_designs(1);
    assert_eq!(designs(&app, 1), [(d1, "alice".to_owned())]);
    let told = end(&mut app, 1);
    assert_eq!(
        told,
        [format!(
            "[collab]\n@alice's design #{d1} waits for your answer. Your turn ended with no post to it. Text at the end of a turn \
             wakes no one. Answer it with post and reply_to {d1}."
        )]
    );
    // once: the warning waits for nothing, and its next turn is silent
    assert!(designs(&app, 1).is_empty() && end(&mut app, 1).is_empty());
    // a stopped or failed turn keeps it for the next
    let d2 = post(&mut app, "alice", "design", "the store", &[]);
    app.agents[1].queue.clear();
    app.agent_event(1, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!(designs(&app, 1), [(d2, "alice".to_owned())]);
    // answered by reply: no warning
    let reply = crate::runtime::hub::reply("alice", d2, "the store", "bob", "fine");
    post(&mut app, "bob", "answer", &reply, &["alice"]);
    assert!(end(&mut app, 1).is_empty() && designs(&app, 1).is_empty());
    // the author's newer design takes the old one's place
    post(&mut app, "alice", "design", "one", &[]);
    let d4 = post(&mut app, "alice", "design", "one, again", &[]);
    assert_eq!(designs(&app, 1), [(d4, "alice".to_owned())]);
    // its task ended: no wait
    post(&mut app, SYSTEM, "drop", "@alice dropped task 3", &[]);
    assert!(designs(&app, 1).is_empty());
    // a design to another member, and the advisor's own: no wait
    post(&mut app, "alice", "design", "@carol the prompt", &["carol"]);
    post(&mut app, "bob", "design", "the store", &[]);
    assert!(designs(&app, 1).is_empty());
    // two advisors: one's answer is the other's too
    app.hub.set_role("carol", Some(Role::Advisor));
    let d5 = post(&mut app, "alice", "design", "the cache", &[]);
    assert_eq!((designs(&app, 1), designs(&app, 2)), (vec![(d5, "alice".to_owned())], vec![(d5, "alice".to_owned())]));
    post(&mut app, "carol", "answer", "@alice the cache is fine", &["alice"]);
    assert!(end(&mut app, 1).is_empty() && end(&mut app, 2).is_empty());
}

#[test]
fn a_design_the_advisor_read_in_its_turn_is_told_at_its_end_and_an_unread_one_waits() {
    let mut app = App::offline(&["alice", "bob"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    app.hub.set_role("bob", Some(Role::Advisor));
    let bob = app.hub.join("bob").unwrap();
    let post = |app: &mut App, body: &str| {
        let id = app.hub.post("alice", "design", body).unwrap();
        let p = Posted { id, author: "alice".into(), kind: "design".into(), body: body.into(), mentions: vec![], about: About::default() };
        app.posted(p);
        id
    };
    let d1 = post(&mut app, "the wire format");
    // it read the design with read in its turn: the queued wake goes unsent
    app.hub.set_seen(bob, d1);
    app.unanswered_designs(1);
    assert!(app.agents[1].designs.is_empty());
    assert!(app.agents[1].queue.iter().any(|(about, t)| *about == 0 && t.contains(&format!("design #{d1} waits for your answer"))));
    // one it did not read waits for the turn its wake starts
    let d2 = post(&mut app, "the store");
    app.unanswered_designs(1);
    assert_eq!(app.agents[1].designs, [(d2, "alice".to_owned())]);
    assert_eq!(app.agents[1].queue.iter().filter(|(_, t)| t.contains("waits for your answer")).count(), 1);
}

#[test]
fn the_user_s_message_to_no_one_wakes_the_advisors_first() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    // at work, so each wake waits in its queue
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    // the post as the hub hands it on, its mentions the hub's: it names a
    // message to no one "all"
    app.hub.set_roster(vec!["alice".into(), "bob".into(), "carol".into()]);
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    let say = |app: &mut App, body: &str| {
        let id = app.hub.post("robin", "say", body).unwrap();
        let p = rx.try_recv().unwrap();
        assert_eq!(p.id, id);
        app.posted(p);
        id
    };
    let woken = |app: &mut App| -> Vec<String> {
        let mut out = Vec::new();
        for a in &mut app.agents {
            out.extend(a.queue.drain(..).map(|(_, t)| format!("{}: {t}", a.name)));
        }
        out
    };
    // no advisor: everyone, as before
    say(&mut app, "add a lexer");
    let w = woken(&mut app);
    assert_eq!(w.len(), 3, "{w:?}");
    assert!(w.iter().all(|t| !t.contains(wake::ADVISOR_ACTION)), "{w:?}");
    // an advisor: only it; the others read the message in their next
    // read, as their read stays where it was
    app.hub.set_roles(vec![("bob".into(), Role::Advisor), ("alice".into(), Role::Writer)]);
    let seen = app.hub.seen("alice");
    let id = say(&mut app, "add a parser");
    let w = woken(&mut app);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].starts_with(&format!(
            "bob: [collab] #{id} @robin wrote to everyone, for you to handle:\nadd a parser\n\nIf it asks for work, plan it and add its tasks. A writer claims them. If it does not, only answer it.\n\nCall `read`"
        )),
        "{w:?}"
    );
    assert!(app.hub.seen("alice") == seen && seen < id);
    // delivered with its read, the wake is cut to its first line; what it
    // tells the advisor to do stays, as the read does not have it
    let text = w[0].strip_prefix("bob: ").unwrap().to_owned();
    let read = format!("#{id} robin [say] add a parser");
    assert_eq!(
        wake::woken(&[(id, text)], &read),
        format!(
            "[collab] #{id} @robin wrote to everyone, for you to handle.\n\nIf it asks for work, plan it and add its tasks. A writer claims them. If it does not, only answer it.\n\nYour read, done for you (no need to call read now):\n{read}"
        )
    );
    // a message that ends with the same words is not told to plan: only
    // collab's first line says so
    let quote = format!("@alice it said:\n[collab] #7 @robin wrote to everyone, for you to handle:\nquote{}", wake::ADVISOR_ACTION);
    let id = say(&mut app, &quote);
    let w = woken(&mut app);
    assert!(w.len() == 1 && w[0].starts_with("alice: "), "{w:?}");
    let text = w[0].strip_prefix("alice: ").unwrap().to_owned();
    assert_eq!(wake::woken(&[(id, text)], "r"), format!("[collab] #{id} @robin wrote to you.\n\nYour read, done for you (no need to call read now):\nr"));
    // two advisors: both
    app.hub.set_role("carol", Some(Role::Advisor));
    say(&mut app, "add a checker");
    assert_eq!(woken(&mut app).len(), 2);
    // a mention, or @all: as before, with no plan to make
    say(&mut app, "@alice fix it");
    let w = woken(&mut app);
    assert!(w.len() == 1 && w[0].starts_with("alice: ") && !w[0].contains(wake::ADVISOR_ACTION), "{w:?}");
    say(&mut app, "@all look");
    assert_eq!(woken(&mut app).len(), 3);
    // an advisor not started yet (after a restart, one that holds nothing)
    // is started by it, as by any wake: only it (a waiting restart holds
    // the wake, which starts no process here)
    app.waiting = true;
    app.agents[1].status = Status::NotStarted;
    app.agents[2].status = Status::NotStarted;
    say(&mut app, "add tests");
    let w: Vec<String> = app.held.drain(..).map(|(n, _, t)| format!("{n}: {t}")).collect();
    assert!(w.len() == 2 && w.iter().all(|t| t.contains(wake::ADVISOR_ACTION) && !t.starts_with("alice")), "{w:?}");
    // the advisors exited or removed: everyone, as before
    app.agents[1].status = Status::Exited;
    app.agents[2].removed = true;
    say(&mut app, "add docs");
    let mut w = woken(&mut app);
    w.extend(app.held.drain(..).map(|(n, _, t)| format!("{n}: {t}")));
    assert!(w.len() == 2 && w.iter().all(|t| !t.contains(wake::ADVISOR_ACTION)), "{w:?}");
    // and the tips say so: the advisor that runs is the one they name
    assert_eq!(app.wakes(), "a message wakes everyone, @name only that member");
    app.agents[1].status = Status::Idle;
    assert_eq!(app.wakes(), "a message wakes the advisor, who answers or plans it; @name only that member");
}

/// The line under the composer names the members the message then wakes.
#[test]
fn the_recipient_line_names_the_members_the_message_wakes() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    app.hub.set_roster(vec!["alice".into(), "bob".into(), "carol".into()]);
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    let all = ["alice", "bob", "carol"].as_slice();
    for (advisors, draft, line, woken) in [
        ([].as_slice(), "add a lexer", "→ everyone", all),
        (&[], "@zed look", "→ everyone: no member is named @zed", all),
        (&["bob"], "add a lexer", "→ @bob", &["bob"]),
        (&["bob"], r#"example: "@alice""#, "→ @bob", &["bob"]),
        (&["bob"], "fix @types/node", "→ @bob: no member is named @types", &["bob"]),
        (&["bob"], "@alice fix it", "→ @alice", &["alice"]),
        (&["bob"], "@all look", "→ everyone", all),
        (&["bob", "carol"], "add a lexer", "→ @bob @carol", &["bob", "carol"]),
    ] {
        app.hub.set_roles(advisors.iter().map(|&name| (name.into(), Role::Advisor)).collect());
        app.input.set(draft.into());
        assert_eq!(app.recipients().as_deref(), Some(line), "{draft}");
        app.hub.post("robin", "say", draft).unwrap();
        app.posted(rx.try_recv().unwrap());
        let got: Vec<String> = app.agents.iter_mut().filter_map(|a| (a.queue.drain(..).count() > 0).then(|| a.name.clone())).collect();
        assert_eq!(got, woken, "{draft}");
    }
    // an advisor that ended gets nothing: everyone does
    app.input.set("add a lexer".into());
    app.agents[1].status = Status::Exited;
    app.agents[2].removed = true;
    assert_eq!(app.recipients().as_deref(), Some("→ everyone"));
}

/// A start as it came: the roles from the data's file, as a start loads
/// them, the members not started (a restart) or idle, the post the hub's
/// own. A message to no one wakes the advisor alone, and the tips say so.
#[test]
fn after_a_restart_the_user_s_message_to_no_one_wakes_the_advisor_alone() {
    let mut app = App::offline(&["claude", "aspen", "maple", "moss"]);
    app.hub.set_roster(app.agents.iter().map(|a| a.name.clone()).collect());
    app.paths.keep_roles([("claude", "writer"), ("aspen", "reviewer"), ("maple", "advisor"), ("moss", "writer")].into_iter()).unwrap();
    assert_eq!(app.wakes(), "a message wakes everyone, @name only that member");
    load_roles(&app.paths, &app.hub);
    assert_eq!(app.wakes(), "a message wakes the advisor, who answers or plans it; @name only that member");
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    // a restart holds the wakes; then the advisor idle, the others not started
    app.waiting = true;
    app.agents[2].status = Status::Idle;
    let id = app.hub.post("robin", "say", "Bu test mesajıdır herkese gitti mi?").unwrap();
    let p = rx.try_recv().unwrap();
    assert_eq!(p.mentions, ["all"], "the hub names it all");
    app.posted(p);
    let w: Vec<String> = app.held.drain(..).map(|(n, _, t)| format!("{n}: {t}")).collect();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].starts_with(&format!("maple: [collab] #{id} @robin wrote to everyone, for you to handle:\nBu test mesajıdır herkese gitti mi?"))
            && w[0].contains(wake::ADVISOR_ACTION),
        "{w:?}"
    );
    // an @all in a quote, or an @word that is no one, addresses no one too
    for body in ["what does `@all` do?", "ask @allison"] {
        app.hub.post("robin", "say", body).unwrap();
        app.posted(rx.try_recv().unwrap());
        let w: Vec<String> = app.held.drain(..).map(|(n, _, _)| n).collect();
        assert_eq!(w, ["maple"], "{body}");
    }
}

#[test]
fn a_branch_is_counted_ahead_and_behind() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    let commit = |m: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["branch", "collab/alice"]);
    commit("main moves on");
    git(&["checkout", "-q", "collab/alice"]);
    commit("one");
    commit("two");
    git(&["checkout", "-q", "main"]);
    let b = branches(dir.path(), &["alice".into(), "bob".into()], crate::platform::paths::MainFlow::Local, &|| false);
    assert_eq!(b.get("alice"), Some(&(2, 1)));
    assert!(!b.contains_key("bob"));
    assert_eq!(ahead_behind(2, 1), "2 ahead, 1 behind");
    assert_eq!(ahead_behind(0, 0), "even with the main checkout");
}

#[test]
fn keep_marks_a_message_a_standing_decision_and_again_takes_it_back() {
    let mut app = App::offline(&["alice"]);
    let id = app.hub.post("robin", "say", "no sed").unwrap();
    app.submit("/keep x");
    assert!(app.entries.last().is_some_and(|e| e.text.contains("the message's number")));
    app.submit(&format!("/keep #{id}"));
    app.submit(&format!("/keep {id}"));
    app.submit("/keep 999");
    assert!(app.entries.last().is_some_and(|e| e.text == "no message #999"));
    let mut said = Vec::new();
    app.hub.write(|s| s.recent(10, &mut said)).unwrap();
    let keeps: Vec<&str> = said.iter().filter(|p| p.kind == "keep").map(|p| p.body.as_str()).collect();
    assert_eq!(
        keeps,
        [
            format!("@robin keeps #{id} as a standing decision: every member's brief carries it from its next start"),
            format!("@robin no longer keeps #{id} as a standing decision")
        ]
    );
}

#[test]
fn a_wake_reads_for_the_member_idle_now_busy_at_its_turn_end() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.join("alice");
    app.hub.join("bob");
    // a wake's read counts once its program wrote it
    for a in &mut app.agents {
        a.run_on(Box::new(Suggests(Default::default())));
    }
    let say = |app: &mut App, body: &str, to: &str| {
        let id = app.hub.post("robin", "say", body).unwrap();
        app.posted(Posted { id, author: "robin".into(), kind: "say".into(), body: body.into(), mentions: vec![to.into()], about: Default::default() });
        id
    };
    // idle alice: her wake goes now, with her read, which marks it read
    app.agents[0].status = Status::Idle;
    let id = say(&mut app, "@alice look", "alice");
    assert_eq!(app.hub.seen("alice"), id);
    // working bob: queued, and read for him when his turn ends
    app.agents[1].status = Status::Working;
    let id = say(&mut app, "@bob look", "bob");
    assert!(app.hub.seen("bob") < id && app.agents[1].queue.len() == 1);
    app.agent_event(1, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!(app.hub.seen("bob"), id);
}

#[test]
fn a_foreign_advisor_wake_waits_through_a_pause_restart_or_turn() {
    for state in ["paused", "restart", "busy"] {
        let mut app = App::offline(&["alice", "bob"]);
        app.hub.join("bob");
        app.hub.set_role("bob", Some(Role::Advisor));
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[1].run_on(Box::new(Suggests(sent.clone())));
        app.agents[1].status = if state == "busy" { Status::Working } else { Status::Idle };
        if state == "paused" {
            app.pause(true);
        }
        app.waiting = state == "restart";
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        let id = app.hub.post("kite (Paper Kite)", crate::store::FOREIGN, "The lexer is ready.").unwrap();
        app.posted(rx.try_recv().unwrap());
        assert!(sent.lock().unwrap().is_empty(), "{state}");
        assert!(app.hub.seen("bob") < id && app.agents[0].queue.is_empty(), "{state}");
        match state {
            "paused" => {
                assert_eq!(app.held.len(), 1);
                app.pause(false);
            }
            "restart" => {
                assert_eq!(app.held.len(), 1);
                let saved = serde_json::to_string(&app.held).unwrap();
                let mut wakes = serde_json::from_str(&saved).unwrap();
                app.unread_wakes(&mut wakes);
                app.recover_question_answers(&mut wakes);
                assert_eq!(wakes, app.held);
                app.held = wakes;
                app.waiting = false;
                app.deliver_held();
            }
            _ => {
                assert_eq!(app.agents[1].queue.len(), 1);
                app.agent_event(1, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
            }
        }
        assert_eq!(sent.lock().unwrap().len(), 1, "{state}");
        assert_eq!(app.hub.seen("bob"), id, "{state}");
        assert!(app.held.is_empty() && app.agents[1].queue.is_empty(), "{state}");
    }
}

#[test]
fn a_waiting_restart_holds_new_turns_and_says_what_it_waits_for() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Idle;
    app.waiting = true;
    // the person writes to everyone: idle bob is not woken, it is held
    app.posted(Posted { id: 7, author: "robin".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
    assert_eq!(app.held.iter().map(|(n, id, _)| (n.as_str(), *id)).collect::<Vec<_>>(), [("bob", 7)]);
    assert!(app.agents[1].status == Status::Idle);
    assert!(!app.entries.iter().any(|e| e.text.contains("could not reach")));
    // alice, working, queues it; when her turn ends it is held too, not sent
    assert_eq!(app.agents[0].queue.len(), 1);
    // the composer's rule says it, at its right, before Stop all; and
    // whom a message goes to at its left
    let row = |app: &App| {
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20));
        let Ok(_) = term.draw(|f| app.draw(f));
        buffer_text(term.backend().buffer(), false).lines().last().unwrap_or_default().to_owned()
    };
    assert!(row(&app).ends_with(" ⟳ Restart waits for @alice ─ ■ Stop all"), "{}", row(&app));
    app.input.insert_str("@bob hi");
    assert!(row(&app).starts_with("─ ✉ messages ─ → @bob ─"), "{}", row(&app));
    app.input = Prompt::default();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].queue.is_empty());
    assert_eq!(app.held.len(), 2);
    app.restart_if_idle();
    assert!(app.restart && app.quit);
}

#[test]
fn a_restart_held_too_long_by_a_turn_gives_up() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Asking;
    app.agents[1].status = Status::Idle;
    app.waiting = true;
    app.asked = Some("bob".into());
    app.posted(Posted { id: 7, author: "robin".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
    assert_eq!(app.held.len(), 1);
    // alice asks the person, who is away: the restart waits on
    app.restart_if_idle();
    assert!(app.waiting && app.commands.waited.is_some() && !app.quit);
    // past RESTART_WAIT it gives up: no restart, what it held goes, and
    // bob, who asked, is told
    app.commands.waited = Some(Instant::now() - RESTART_WAIT - Duration::from_secs(1));
    app.restart_if_idle();
    assert!(!app.waiting && app.commands.waited.is_none() && app.asked.is_none() && !app.restart && !app.quit);
    assert!(app.held.is_empty());
    let mut last = Vec::new();
    app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
    assert!(last[0].kind == "restart" && last[0].body.starts_with("@bob your restart waited 10m"), "{}", last[0].body);
}

#[test]
fn a_waiting_restart_says_once_whose_turns_it_waits_for_and_at_its_give_up() {
    let restarts = |app: &App| {
        let mut all = Vec::new();
        app.hub.read(|s| s.recent(50, &mut all)).unwrap();
        all.into_iter().filter(|m| m.kind == "restart").map(|m| (m.id, m.body, m.about.step)).collect::<Vec<_>>()
    };
    let mut app = App::offline(&["alice", "bob", "carol"]);
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(Instant::now() - Duration::from_secs(250));
    app.agents[1].status = Status::Asking;
    app.agents[1].since = Some(Instant::now() - Duration::from_secs(12));
    app.waiting = true;
    app.asked = Some("carol".into());
    // the wait begins: one notice, which wakes no one
    app.restart_if_idle();
    let wait =
        "@carol your restart waits for these turns to end, each with its time so far: @alice 4m, @bob 12s. collab gives the restart up after it waits 10m.";
    let first = restarts(&app);
    assert_eq!(first.iter().map(|(_, b, s)| (b.as_str(), s.as_deref())).collect::<Vec<_>>(), [(wait, Some("restart.wait"))]);
    assert!(app.agents.iter().all(|a| a.queue.is_empty()));
    // no more while it waits; a turn that begins meanwhile is not in it
    app.agents[2].status = Status::Working;
    app.agents[2].since = Some(Instant::now());
    for _ in 0..3 {
        app.restart_if_idle();
    }
    assert_eq!(restarts(&app).len(), 1);
    // its give-up names every turn that is under way then
    app.agents[1].status = Status::Idle;
    app.commands.waited = Some(Instant::now() - RESTART_WAIT - Duration::from_secs(1));
    app.restart_if_idle();
    let all = restarts(&app);
    assert_eq!(all.len(), 2);
    assert_eq!(
        all[1].1,
        "@carol your restart waited 10m and was given up. These turns did not end, each with its time so far: @alice 4m, @carol 0s. collab goes on as it is. Call restart again after these turns end."
    );
    assert_eq!(all[1].2.as_deref(), Some("restart.giveup"));
    // its notice coming back to the app is no new ask
    let id = first[0].0;
    app.posted(Posted {
        id,
        author: SYSTEM.into(),
        kind: "restart".into(),
        body: wait.into(),
        mentions: Vec::new(),
        about: About::of("carol", None, Some("restart.wait")),
    });
    assert!(app.asked.is_none() && !app.waiting && !app.building);
    // the give-up, back as the group's, is one line in the stream
    let (id, body, _) = all[1].clone();
    app.posted(Posted {
        id,
        author: SYSTEM.into(),
        kind: "restart".into(),
        body,
        mentions: vec!["carol".into()],
        about: About::of("carol", None, Some("restart.giveup")),
    });
    assert_eq!(app.entries.iter().filter(|e| e.text.contains("given up")).count(), 1);

    // when no turn is under way it restarts at once, with no notice
    let mut app = App::offline(&["alice"]);
    app.waiting = true;
    app.asked = Some("alice".into());
    app.restart_if_idle();
    assert!(app.restart && app.quit && restarts(&app).is_empty());
    // the wait that ends as the turns end adds none either
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.waiting = true;
    app.asked = Some("bob".into());
    app.restart_if_idle();
    app.agents[0].status = Status::Idle;
    app.restart_if_idle();
    assert!(app.restart && restarts(&app).len() == 1);
}

#[test]
fn a_resume_that_fails_for_another_reason_keeps_the_session() {
    // A typo in env/<name> made collab forget the session
    let mut app = App::offline(&["alice"]);
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_path_buf(), dir.path().join("unused.sock"));
    std::fs::create_dir_all(&app.paths.data).unwrap();
    std::fs::write(app.paths.data.join("alice.stderr"), "env: ‘CLAUDE_X’: No such file or directory\n").unwrap();
    let a = &mut app.agents[0];
    a.session = Some("s1".into());
    a.resuming = true;
    a.first = Some("[collab] task 1 is yours".into());
    app.agent_event(0, AgentEvent::Exited);
    let a = &app.agents[0];
    assert_eq!(a.session.as_deref(), Some("s1"));
    assert!(!a.resuming);
    // the message it was started for waits for its next start
    assert_eq!(a.queue, [(0, "[collab] task 1 is yours".to_owned())]);
    assert!(app.entries.last().is_some_and(|e| e.text.contains("process ended; a message to @alice starts it again")));
}

#[test]
fn a_scheduled_task_held_for_one_removed_waits_for_anyone() {
    // held() has no scheduled tasks, so the sweep missed them
    let mut app = App::offline(&["alice"]);
    let mut t = String::new();
    app.hub.add_task_due("measure", "robin", None, &[], i64::MAX, Some((i64::MAX - 1, Some("carol"))), None, &mut t).unwrap();
    app.resume_held(None, &[]);
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains("measure") && !board.contains("@carol"), "{board}");
}

#[test]
fn a_member_spawned_on_a_model_is_kept_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    // openai/X runs on OpenAI, as the plan lists X
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let astra =
        Model { slug: "gpt-6.2-astra".into(), display_name: "GPT-6.2 Astra".into(), window: None, priority: None, tiers: None, effort_updates: Some(false) };
    // signed in first: a sign-in drops the list kept before it
    harness::openai::oauth::sign_in_fake(home.path());
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[astra]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    app.submit("/spawn carol openai/gpt-6.2-astra");
    app.submit("/spawn dan haiku");
    app.submit("/spawn erin");
    let kind = |app: &App, i: usize| harness::Kind::of(app.agents[i].model.as_deref());
    assert_eq!(kind(&app, 1), harness::Kind::OpenAi);
    assert_eq!(kind(&app, 2), harness::Kind::Claude);
    assert_eq!(app.agents[3].model, None);
    // the next start reads them from picks
    assert_eq!(app.paths.picks("carol").0.as_deref(), Some("openai/gpt-6.2-astra"));
    assert_eq!(app.paths.picks("dan").0.as_deref(), Some("haiku"));
    // not a model: nobody joins
    for bad in ["/spawn fred gpt", "/spawn fred openai/", "/spawn fred default", "/spawn fred haiku x"] {
        app.submit(bad);
    }
    assert_eq!(app.agents.len(), 4);
    // back after /kill on its own model; /model switches it
    app.agents[1].removed = true;
    app.submit("/spawn carol haiku");
    assert!(app.agents[1].removed);
    app.submit("/spawn carol");
    assert!(!app.agents[1].removed && kind(&app, 1) == harness::Kind::OpenAi);
    models::HOME.set(None);
}
