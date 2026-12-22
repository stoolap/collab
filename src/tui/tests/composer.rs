use super::*;

/// The person's last message in the group, as stored.
fn last_body(app: &App) -> String {
    let mut last = Vec::new();
    app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
    last.pop().map(|m| m.body).unwrap_or_default()
}

#[test]
fn shell_draft_hint_matches_what_submit_does() {
    let mut app = App::offline(&["alice", "bob"]);
    for (draft, command) in [
        ("$ ls", Some("ls")),
        ("$ printf one\nprintf two", Some("printf one\nprintf two")),
        ("$ ", Some("")),
        ("$", None),
        (" $ ls", None),
        ("$\tls", None),
        ("costs $5", None),
        (" text $ ls", None),
        ("a message\n$ ls", None),
        ("$ls", None),
        ("$HOME", None),
    ] {
        let previous = last_body(&app);
        let entries = app.entries.len();
        app.input.set(draft.into());
        let bar = app.composer_line(120).0.to_string();
        assert_eq!(bar.contains(">_ Shell"), command.is_some(), "{draft}: {bar}");
        if command.is_some() {
            assert!(bar.contains("Members see it.") && !bar.contains("→ everyone"), "{bar}");
            app.hub.set_role("alice", Some(crate::runtime::hub::Role::Advisor));
            let bar = app.composer_line(120).0.to_string();
            assert!(bar.contains("Advisor sees it."), "{bar}");
            app.hub.set_role("alice", None);
        }
        app.submit_input(true);
        match command {
            Some("") => {
                assert_eq!(last_body(&app), previous);
                assert_eq!(app.entries.len(), entries);
                assert_eq!(app.input.text(), draft);
            }
            Some(command) => {
                assert_eq!(last_body(&app), previous);
                assert_eq!(app.entries.last().unwrap().text, format!("Bash {command}"));
            }
            None => assert_eq!(last_body(&app), draft.trim()),
        }
    }
}

#[test]
fn terminal_dollar_expands_only_when_typed_in_an_empty_composer() {
    let mut app = App::offline(&["alice", "bob"]);
    let dollar = KeyEvent::from(KeyCode::Char('$'));
    let backspace = KeyEvent::from(KeyCode::Backspace);
    let enter = KeyEvent::from(KeyCode::Enter);

    app.key(dollar);
    assert_eq!((app.input.text(), app.input.cursor()), ("$ ", 2));
    app.key(enter);
    assert_eq!(app.input.text(), "$ ");
    app.key(backspace);
    assert_eq!(app.input.text(), "$");
    assert_eq!(app.recipients().as_deref(), Some("→ everyone"));
    app.key(KeyEvent::from(KeyCode::Char(' ')));
    assert!(app.shell_draft_hint(app.input.text()).is_some());
    app.key(backspace);
    for c in "git log".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    app.key(enter);
    assert_eq!(last_body(&app), "$git log");

    app.input.set("costs ".into());
    app.key(dollar);
    assert_eq!(app.input.text(), "costs $");

    for (text, shell) in [("$", false), ("$git log", false), ("$ git log", true)] {
        app.input.set(String::new());
        app.handle(Ev::Paste(text.into()));
        assert_eq!(app.input.text(), text);
        assert_eq!(app.shell_draft_hint(app.input.text()).is_some(), shell);
    }

    app.sent.push("$ git log".into());
    app.input.set(String::new());
    app.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
    app.key(dollar);
    assert_eq!(app.input.text(), "$");
    app.key(enter);
    assert_eq!(app.input.text(), "$ git log");
    assert!(app.shell_draft_hint(app.input.text()).is_some());
}

#[test]
fn tern_dollar_needs_a_manually_entered_space() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.on_msg(tsp::Msg::Edit(0, 0, "$".into(), 1, 0));
    assert_eq!(app.input.text(), "$");
    assert!(app.shell_draft_hint(app.input.text()).is_none());
    app.on_msg(tsp::Msg::ComposerSend("$".into(), None));
    assert_eq!(last_body(&app), "$");
    app.on_msg(tsp::Msg::ComposerSend("$ ".into(), None));
    assert_eq!(app.input.text(), "$ ");
    assert!(app.shell_draft_hint(app.input.text()).is_some());
}

#[test]
fn a_watched_member_gets_what_names_no_one_and_the_rest_goes_as_written() {
    let mut app = App::offline(&["alice", "bob"]);
    app.filter = Filter::Agent(1);
    // the line under the composer and what is sent come from one rule
    for (draft, sent, to) in [
        ("run the tests", "@bob run the tests", Some("→ @bob")),
        ("!stop now", "!@bob stop now", Some("interrupts @bob")),
        ("@alice look", "@alice look", Some("→ @alice")),
        ("@all look", "@all look", Some("→ everyone")),
        ("$", "@bob $", Some("→ @bob")),
        ("$git", "@bob $git", Some("→ @bob")),
        (" $ ls", "@bob $ ls", Some("→ @bob")),
    ] {
        app.input.set(draft.into());
        assert_eq!(app.recipients().as_deref(), to, "{draft}");
        app.submit_input(true);
        assert_eq!(app.sent.last().map(String::as_str), Some(sent), "{draft}");
    }
    assert_eq!(last_body(&app), "@bob $ ls");
    // a command and a shell line go as written, an empty draft nowhere
    assert_eq!(app.addressed_draft("/help"), None);
    assert_eq!(app.addressed_draft("$ ls"), None);
    assert_eq!(app.addressed_draft("  "), None);
    app.input.set("$ ls".into());
    assert_eq!(app.recipients(), None);
    app.submit_input(true);
    assert_eq!(last_body(&app), "@bob $ ls");
    assert_eq!(app.entries.last().unwrap().text, "Bash ls");
    // the whole stream: a message goes as written
    app.filter = Filter::All;
    assert_eq!(app.addressed_draft("run the tests"), None);
}

/// The hub reads no name in a quote or code, nor one no member has: a
/// draft naming only such goes to the watched member, as the line under
/// the composer says. What is shown is read from what is sent: the pastes
/// put back and the draft trimmed.
#[test]
fn a_watched_draft_is_addressed_as_the_hub_reads_it_and_shown_as_sent() {
    let mut app = App::offline(&["alice", "bob"]);
    app.filter = Filter::Agent(1);
    app.pasted.push(("[Pasted text #1 +2 lines]".into(), "first\n@alice look here".into()));
    for (draft, sent, to) in [
        (r#"example: "@alice""#, r#"@bob example: "@alice""#, "→ @bob"),
        ("in `@alice` code", "@bob in `@alice` code", "→ @bob"),
        ("fix @types/node", "@bob fix @types/node", "→ @bob"),
        ("  !stop now", "!@bob stop now", "interrupts @bob"),
        ("see [Pasted text #1 +2 lines]", "see first\n@alice look here", "→ @alice"),
    ] {
        app.input.set(draft.into());
        assert_eq!(app.recipients().as_deref(), Some(to), "{draft}");
        app.submit_input(true);
        assert_eq!(app.sent.last().map(String::as_str), Some(sent), "{draft}");
        // the stream shows it under the member it went to
        assert_eq!(app.addressed(sent), [if draft.contains("Pasted") { 0 } else { 1 }], "{draft}");
        app.pasted.push(("[Pasted text #1 +2 lines]".into(), "first\n@alice look here".into()));
    }
    // a quoted name in the group's stream is no one's: the message is everyone's
    app.filter = Filter::All;
    app.input.set(r#"example: "@alice""#.into());
    assert_eq!(app.recipients().as_deref(), Some("→ everyone"));
    assert_eq!(app.addressed(r#"example: "@alice""#), [0, 1]);
}

/// A cut-in stops whom the line under the composer names: an @all in a
/// quote stops no one else.
#[test]
fn a_quoted_all_in_a_watched_cut_in_stops_only_the_watched_member() {
    let mut app = App::offline(&["alice", "bob"]);
    for a in &mut app.agents {
        a.run_on(Box::new(Suggests(Default::default())));
        a.status = Status::Working;
    }
    app.filter = Filter::Agent(1);
    app.input.set(r#"!example: "@all""#.into());
    assert_eq!(app.recipients().as_deref(), Some("interrupts @bob"));
    app.submit_input(true);
    assert_eq!(app.sent.last().map(String::as_str), Some(r#"!@bob example: "@all""#));
    let body = last_body(&app);
    let author = app.opts.human.clone();
    app.posted(Posted { id: 1, author, kind: "say".into(), body, mentions: vec!["bob".into()], about: Default::default() });
    assert!(app.agents[1].stopped && !app.agents[0].stopped);
}

#[derive(Default)]
struct SteerCalls {
    posts: Vec<(i64, String)>,
    normal: Vec<String>,
    stops: usize,
}

struct SteerMember(std::sync::Arc<std::sync::Mutex<SteerCalls>>);

impl harness::Harness for SteerMember {
    fn send(&mut self, text: &str, _: &harness::Turn) -> std::io::Result<()> {
        self.0.lock().unwrap().normal.push(text.into());
        Ok(())
    }
    fn steer(&mut self, id: i64, text: &str) -> std::io::Result<bool> {
        self.0.lock().unwrap().posts.push((id, text.into()));
        Ok(true)
    }
    fn interrupt(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().stops += 1;
        Ok(())
    }
    fn compact(&mut self) -> std::io::Result<()> {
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
    fn answer(&mut self, _: &str, _: harness::Answer) -> std::io::Result<()> {
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

fn steer_member(app: &mut App, i: usize) -> std::sync::Arc<std::sync::Mutex<SteerCalls>> {
    let calls = std::sync::Arc::default();
    app.agents[i].harness = harness::Kind::Claude;
    app.agents[i].run_on(Box::new(SteerMember(std::sync::Arc::clone(&calls))));
    app.agents[i].works();
    calls
}

fn saved_post(app: &mut App, id: i64, body: String, name: &str) {
    let author = app.opts.human.clone();
    app.posted(Posted { id, author, kind: "say".into(), body, mentions: vec![name.into()], about: Default::default() });
}

#[test]
fn steer_delivers_composer_card_and_queue_posts_once_in_order() {
    let mut app = App::offline(&["alice"]);
    let calls = steer_member(&mut app, 0);
    app.on_msg(tsp::Msg::Steer("alice".into()));
    assert_eq!(app.input.text(), "!@alice ");
    app.input.set("!@alice first".into());
    app.submit_input(true);
    let body = last_body(&app);
    saved_post(&mut app, 1, body, "alice");
    saved_post(&mut app, 2, "@alice second".into(), "alice");
    let action = tsp::Msg::SteerQueued(2, vec!["alice".into()]);
    app.on_msg(action.clone());
    app.on_msg(action);
    assert_eq!(calls.lock().unwrap().posts.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [1, 2]);
    assert!(calls.lock().unwrap().posts[0].1.contains("@alice first"));
    assert!(app.queued().is_empty());
    assert!(!app.cancellable(1));

    let result = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never };
    // The old turn ended, but Claude Code, not Collab, starts the two posts.
    app.agent_event(0, AgentEvent::SteerContinues);
    app.agent_event(0, result());
    assert!(app.agents[0].status == Status::Working);
    assert!(calls.lock().unwrap().normal.is_empty());
    app.agent_event(0, AgentEvent::SteerTaken(1));
    app.agent_event(0, AgentEvent::SteerTaken(2));
    app.agent_event(0, result());
    assert!(app.agents[0].status == Status::Idle);
    assert!(app.agents[0].queue.is_empty());
    assert!(calls.lock().unwrap().normal.is_empty());
    assert_eq!(calls.lock().unwrap().stops, 0);
}

#[test]
fn steer_all_does_not_stop_idle_members_or_bypass_permission() {
    let mut app = App::offline(&["alice", "bob", "cara", "dan"]);
    let alice = steer_member(&mut app, 0);
    let bob = steer_member(&mut app, 1);
    let cara = steer_member(&mut app, 2);
    let dan = steer_member(&mut app, 3);
    app.agents[1].status = Status::Idle;
    app.agents[2].status = Status::Asking;
    app.agents[3].harness = harness::Kind::OpenAi;
    app.input.set("!@all adjust".into());
    app.submit_input(true);
    let body = last_body(&app);
    saved_post(&mut app, 1, body, "all");
    assert_eq!(alice.lock().unwrap().posts.len(), 1);
    assert_eq!(bob.lock().unwrap().normal.len(), 1);
    assert_eq!(bob.lock().unwrap().stops, 0);
    assert_eq!(cara.lock().unwrap().stops, 1);
    assert!(cara.lock().unwrap().posts.is_empty());
    // an OpenAI member's harness says whether it takes it (`Live::steer`)
    assert_eq!(dan.lock().unwrap().posts.len(), 1);
    assert_eq!(dan.lock().unwrap().stops, 0);
    app.on_msg(tsp::Msg::Stop("alice".into()));
    assert_eq!(alice.lock().unwrap().stops, 1);
}

#[test]
fn steer_written_but_not_taken_survives_a_member_exit() {
    let mut app = App::offline(&["alice"]);
    let calls = steer_member(&mut app, 0);
    saved_post(&mut app, 19, "@alice keep this".into(), "alice");
    app.on_msg(tsp::Msg::SteerQueued(19, vec!["alice".into()]));
    assert_eq!(calls.lock().unwrap().posts.len(), 1);
    app.waiting = true;
    app.agent_event(0, AgentEvent::Exited);
    assert!(app.agents[0].steering.is_empty());
    assert!(app.agents[0].queue.is_empty());
    assert_eq!(app.held.len(), 1);
    assert_eq!((&*app.held[0].0, app.held[0].1), ("alice", 19));
    assert!(app.held[0].2.contains("keep this"));
}

#[test]
fn late_steer_cancel_returns_to_idle_without_a_second_turn() {
    let mut app = App::offline(&["alice"]);
    let calls = steer_member(&mut app, 0);
    saved_post(&mut app, 19, "@alice cancel this".into(), "alice");
    app.on_msg(tsp::Msg::SteerQueued(19, vec!["alice".into()]));
    app.agent_event(0, AgentEvent::SteerContinues);
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].status == Status::Working);
    app.on_msg(tsp::Msg::Stop("alice".into()));
    app.agent_event(0, AgentEvent::SteerTaken(19));
    app.agent_event(0, AgentEvent::SteerDrained);
    assert!(app.agents[0].status == Status::Idle);
    assert!(app.agents[0].queue.is_empty());
    assert!(calls.lock().unwrap().normal.is_empty());
}

/// The terminal reads its queued events before it draws again: a click on
/// ⏎ Send from a frame that showed bob's stream, read after Ctrl+F moved
/// the view, sends nothing and keeps the draft.
#[test]
fn a_terminal_send_click_from_another_view_keeps_the_draft() {
    let mut app = App::offline(&["alice", "bob"]);
    app.filter = Filter::Agent(1);
    app.input.set("check this".into());
    let click = tsp::Msg::Submit(app.watched().map(str::to_owned));
    app.filter = Filter::Agent(0);
    app.on_msg(click.clone());
    assert_eq!(app.input.text(), "check this");
    assert!(app.sent.is_empty());
    app.filter = Filter::Agent(1);
    app.on_msg(click);
    assert_eq!(app.sent.last().map(String::as_str), Some("@bob check this"));
}

#[test]
fn a_message_sent_while_watching_keeps_its_member_after_the_view_moves() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[1].status = Status::Working;
    app.filter = Filter::Agent(1);
    app.input.set("run the tests".into());
    app.submit_input(true);
    let body = last_body(&app);
    // the person moves to alice before the post reaches bob's queue
    app.filter = Filter::Agent(0);
    let human = app.opts.human.clone();
    app.posted(Posted { id: 1, author: human, kind: "say".into(), body, mentions: vec!["bob".into()], about: Default::default() });
    assert!(app.agents[0].queue.is_empty());
    assert_eq!(app.agents[1].queue.len(), 1);
    // the person's message stays in the stream of the member it went to
    let mine = app.entries.iter().rposition(|e| e.kind == Kind::Mine).unwrap();
    assert!(!app.visible(&app.entries[mine]));
    app.filter = Filter::Agent(1);
    assert!(app.visible(&app.entries[mine]));
}

#[test]
fn a_reply_in_my_messages_keeps_its_own_recipient_while_watching() {
    let mut app = App::offline(&["alice", "bob"]);
    let ix = app.entry("bob", None, Kind::Post { to_me: true }, "[say] which branch?".into(), "which branch?".into());
    app.entries[ix].post = 7;
    app.panel = Some((Panel::Inbox, 0));
    app.reading = Some(ix);
    app.filter = Filter::Agent(0);
    assert!(app.replying().is_some());
    assert_eq!(app.addressed_draft("main"), None);
}

#[test]
fn status_and_spend_aliases_open_panels_without_posting() {
    use tsp::Msg;

    for tern in [false, true] {
        let mut app = App::offline(&["alice"]);
        app.tern = tern;
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        app.agent_event(0, AgentEvent::Skills(["usage", "spend", "cost"].map(|name| (name.into(), "Skill with a reserved name".into())).into()));
        if tern {
            app.on_msg(Msg::Members);
        } else {
            app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        }
        let members = app.panel.take();
        assert!(matches!(members, Some((Panel::Members, _))));
        let send = |app: &mut App, cmd: &str| {
            app.panel = None;
            if tern {
                app.on_msg(Msg::ComposerSend(cmd.into(), None));
            } else {
                app.input.set(cmd.into());
                app.key(KeyEvent::from(KeyCode::Enter));
            }
        };
        let usage = Some((Panel::Spend, 0));
        for (cmd, panel) in [("/sta", members), ("/status", members), ("/usage", usage), ("/spend", usage), ("/cost", usage)] {
            send(&mut app, cmd);
            assert!(app.panel == panel, "tern={tern}, {cmd}");
            assert!(app.input.is_empty(), "tern={tern}, {cmd}");
        }
        send(&mut app, "/staus");
        assert!(app.entries.last().is_some_and(|e| e.text.starts_with("unknown command /staus")));
        assert!(rx.try_recv().is_err());
        app.input.set("/".into());
        let commands = app.list();
        assert!(commands.iter().any(|(name, _)| name.trim_end() == "/usage"));
        assert!(commands.iter().all(|(name, _)| !matches!(name.trim_end(), "/spend" | "/cost")));
    }
}

#[test]
fn status_from_a_stale_tern_composer_send_does_not_submit_an_attached_reply() {
    use tsp::Msg;

    let mut app = App::offline(&["alice"]);
    app.tern = true;
    let ix = app.entry("alice", None, Kind::Post { to_me: true }, "[say] which branch?".into(), "which branch?".into());
    app.entries[ix].post = 7;
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(ix));
    app.input.set("An unsent reply".into());
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);

    app.on_msg(Msg::ComposerSend("/status".into(), None));

    assert!(app.panel == Some((Panel::Members, 0)));
    assert_eq!(app.reading, Some(ix));
    assert_eq!(app.input.text(), "An unsent reply");
    assert!(rx.try_recv().is_err());
}

#[test]
fn uses_lists_the_commands_used_most_first_then_those_never_used() {
    let mut app = app();
    app.submit("/context @nobody");
    app.submit("/context @nobody");
    // a message and an unknown word are not commands
    app.submit("hello all");
    app.submit("/nosuch");
    app.submit("/uses");
    let said = shown(&app).last().cloned().unwrap_or_default();
    let (used, never) = said.split_once("\nNever used: ").unwrap();
    assert_eq!(used, "Used: /context 2 · /uses 1");
    assert!(never.starts_with("/help, /status, /model, "), "{never}");
    assert!(!never.contains("/context") && !never.contains("/uses"), "{never}");
}

#[test]
fn command_use_keeps_the_snapshot_and_the_plain_detail() {
    use super::super::history::{CommandUse, USES_TOPIC};

    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    app.uses();
    let empty = CommandUse::from_entry(app.entries.last().unwrap()).unwrap();
    assert!(empty.used.is_empty());
    assert_eq!(empty.never, COMMANDS.iter().map(|(c, _)| c.split_whitespace().next().unwrap()).collect::<Vec<_>>());
    for name in ["/help", "/status", "/model", "/login", "/stop", "/copy", "/recap", "/check", "/quit", "/context", "/task", "/assign"] {
        app.used(name);
    }
    app.used("/status");
    app.uses();
    let report = CommandUse::from_entry(app.entries.last().unwrap()).unwrap();
    assert_eq!(report.used[..3], [("/status".into(), 2), ("/help".into(), 1), ("/model".into(), 1)]);
    assert_eq!(report.ranked().len(), 10);
    assert_eq!(report.used[10..], [("/task".into(), 1), ("/assign".into(), 1)]);
    assert_eq!(report.share(1), 0.5);
    assert_eq!(report.never[0], "/poll");
    let legacy = "Used: /stop 1\nNever used: /help";
    app.info(legacy.into());
    app.keep().unwrap();

    let mut next = super::app();
    next.paths.data = dir.path().to_path_buf();
    assert!(next.restore());
    let index = next.entries.iter().rposition(|e| e.topic == USES_TOPIC).unwrap();
    let restored = CommandUse::from_entry(&next.entries[index]).unwrap();
    assert_eq!(restored.used, report.used);
    assert_eq!(restored.never, report.never);
    assert!(next.entries.iter().any(|e| e.text == legacy && CommandUse::from_entry(e).is_none()));

    next.detail = Some((index, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 35)).unwrap();
    term.draw(|f| next.draw(f)).unwrap();
    let screen = buffer_text(term.backend().buffer(), false);
    assert!(screen.contains("Used: /status 2"), "{screen}");
    assert!(!screen.contains(r#"{"used""#), "{screen}");
}

#[test]
fn pasted_images_with_the_same_name_keep_their_own_paths() {
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let paths = dirs.each_ref().map(|dir| dir.path().join("screen.png"));
    let mut app = app();
    for path in [&paths[0], &paths[1], &paths[1]] {
        std::fs::write(path, b"png").unwrap();
        app.handle(Ev::Paste(path.display().to_string()));
        app.handle(Ev::Paste(" ".into()));
    }
    let first = format!("[image: {} (open it with Read)]", paths[0].display());
    let second = format!("[image: {} (open it with Read)]", paths[1].display());
    assert_eq!(app.input.text(), "[image screen.png] [image screen.png #2] [image screen.png #3] ");
    assert_eq!(app.prepare_input(app.input.text()), format!("{first} {second} {second} "));
    assert_eq!(app.prepare_input("[image screen.png #2]"), second);
    assert_eq!(app.prepare_input("[image screen.png] [image screen.png]"), format!("{first} [image screen.png]"));
    assert_eq!(app.prepare_input("[image screen.png #z]"), "[image screen.png #z]");
    app.submit_input(true);
    assert_eq!(app.sent.last().map(String::as_str), Some(format!("{first} {second} {second}").as_str()));
}

#[test]
fn a_pasted_image_does_not_take_an_existing_full_mark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("screen.png");
    std::fs::write(&path, b"png").unwrap();
    let mut app = app();
    app.handle(Ev::Paste(path.display().to_string()));
    app.input.insert_str(" [image screen.png #2] ");
    app.handle(Ev::Paste(path.display().to_string()));
    assert_eq!(app.input.text(), "[image screen.png] [image screen.png #2] [image screen.png #3]");
    let full = format!("[image: {} (open it with Read)]", path.display());
    assert_eq!(app.prepare_input(app.input.text()), format!("{full} [image screen.png #2] {full}"));
}

#[test]
fn wraps_at_spaces_and_splits_long_words() {
    assert_eq!(wrap("one two three", 7), ["one two", "three"]);
    assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
    assert_eq!(wrap("a\n\nb", 10), ["a", "", "b"]);
    assert_eq!(wrap("çok güzel", 4), ["çok", "güze", "l"]);
}

#[test]
fn context_share() {
    assert!(context_span(0, 200_000).is_none());
    assert_eq!(context_span(141_000, 0).unwrap().0, "141K");
    let (t, st) = context_span(82_000, 200_000).unwrap();
    assert_eq!((t.as_str(), st.fg), ("41%", Some(Color::DarkGray)));
    assert_eq!(context_span(150_000, 200_000).unwrap().1.fg, Some(Color::Yellow));
    assert_eq!(context_span(190_000, 200_000).unwrap().1.fg, Some(Color::Red));
}

#[test]
fn the_status_line_has_each_member_short_and_the_panel_the_rest() {
    let mut app = app();
    for name in ["bob", "carol"] {
        app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
    }
    for (a, ctx) in app.agents.iter_mut().zip([82_000, 150_000, 0]) {
        a.status = Status::Working;
        a.since = Some(std::time::Instant::now() - Duration::from_secs(130));
        a.doing = Some("Bash cargo test --release --all-targets 2>&1 | tail".into());
        (a.context, a.window) = (ctx, 200_000);
    }
    let text: String = app.status_line(Rect::default()).spans.iter().map(|s| s.content.as_ref()).collect();
    // the dot and the name, the context only once it fills up: what
    // each does and for how long is the dock's spinner row (poll 21)
    assert_eq!(text, "⠋ alice   ⠋ bob context 75%   ⠋ carol   usage · Ctrl+O members".replace('⠋', &text[..3]), "{text}");
    // too narrow: the context goes first, then the members are cut; the
    // spend and the key stay whole at the right
    let narrow = |w| -> String { app.status_line(Rect::new(0, 0, w, 1)).spans.iter().map(|s| s.content.as_ref()).collect() };
    assert_eq!(narrow(55), "⠋ alice   ⠋ bob   ⠋ carol   usage · Ctrl+O members".replace('⠋', &text[..3]));
    app.layout.hits.borrow_mut().clear();
    assert_eq!(narrow(39), "⠋ alice   ⠋ b…   usage · Ctrl+O members".replace('⠋', &text[..3]));
    // a click on bob's "b…" peeks at him; carol, cut away, has none
    let peeks: Vec<String> =
        app.layout.hits.borrow().iter().filter(|(_, m)| matches!(m, tsp::Msg::Peek(_))).map(|(r, m)| format!("{}+{} {m:?}", r.x, r.width)).collect();
    assert!(peeks.len() == 2 && peeks[1].starts_with("10+4 ") && peeks[1].contains("bob"), "{peeks:?}");
    // a member's role, dim after its name; too narrow: the
    // role goes first, then the context
    app.hub.set_roles(vec![("bob".into(), Role::Reviewer)]);
    assert_eq!(narrow(0), "⠋ alice   ⠋ bob reviewer context 75%   ⠋ carol   usage · Ctrl+O members".replace('⠋', &text[..3]));
    let role = app.status_line(Rect::default()).spans.into_iter().find(|s| s.content == "reviewer").map(|s| s.style.fg);
    assert_eq!(role, Some(Some(Color::DarkGray)));
    assert_eq!(narrow(68), "⠋ alice   ⠋ bob context 75%   ⠋ carol   usage · Ctrl+O members".replace('⠋', &text[..3]));
    assert_eq!(narrow(55), "⠋ alice   ⠋ bob   ⠋ carol   usage · Ctrl+O members".replace('⠋', &text[..3]));
    app.hub.set_roles(Vec::new());
    // one stopped says so: no other row does
    app.agents[2].status = Status::Exited;
    let text: String = app.status_line(Rect::default()).spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(text.contains("○ carol stopped   usage"), "{text}");
    // Ctrl+O shows the one picked in full, beside its models and
    // efforts; Ctrl+T switches to the tasks, Esc closes
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30));
    let Ok(_) = term.draw(|f| app.draw(f));
    let shown = buffer_text(term.backend().buffer(), false);
    for want in [
        "Members · @alice runs on Claude Code's default at default effort",
        "alice  Bash cargo test --release --all-targets 2>&1 | tail  for 2m",
        "context 41% (82k of 200k tokens) · Usage not recorded",
        &format!("✓ {:<21}Claude Code's own", "default"),
        "   anthropic/opus",
        "Effort  default · Claude Code's own",
        "│ ──────────────────────────────────────── ",
        "│ low     medium  high    xhigh   max     default │",
    ] {
        assert!(shown.contains(want), "{want:?} missing:\n{shown}");
    }
    // narrower, a fact a line, each under the name, not wrapped to the edge
    let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30));
    let Ok(_) = term.draw(|f| app.draw(f));
    let shown = buffer_text(term.backend().buffer(), false);
    for want in ["│   context 41% ", "│     (82k of 200k tokens) ", "│   Usage not recorded "] {
        assert!(shown.contains(want), "{want:?} missing:\n{shown}");
    }
    app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert!(app.panel == Some((Panel::Tasks, 0)));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn suggestion_deadlines_follow_receipt_order_and_only_the_replaced_member_gets_more_time() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    let t0 = Instant::now();
    let t1 = t0 + Duration::from_secs(1);
    let t2 = t0 + Duration::from_secs(2);
    app.remember_suggestion("alice", "first", t0);
    app.remember_suggestion("bob", "second", t1);
    app.remember_suggestion("alice", "updated", t2);
    let b = t1 + SUGGESTION_TTL;
    let a = t2 + SUGGESTION_TTL;
    assert_eq!(app.suggestion_tick(t0 + SUGGESTION_TTL), (false, Some(b)));
    assert_eq!(suggestion_texts(&app), ["@bob second", "@alice updated"]);
    assert_eq!(app.suggestion_tick(b), (true, Some(a)));
    assert_eq!(suggestion_texts(&app), ["@alice updated"]);
    assert_eq!(app.suggestion_tick(a), (true, None));
    assert_eq!(app.suggestion_tick(a), (false, None));
}

#[test]
fn neither_a_late_click_nor_tab_takes_an_expired_suggestion_before_the_next_frame() {
    let mut app = App::offline(&["alice", "bob"]);
    let now = Instant::now();
    let old = now - SUGGESTION_TTL;
    app.remember_suggestion("alice", "first", old);
    app.remember_suggestion("bob", "second", old);
    app.on_msg(tsp::Msg::Suggest("@alice first".into()));
    app.key(KeyEvent::from(KeyCode::Tab));
    assert!(app.input.is_empty());
    assert_eq!(app.suggestion_tick(now), (true, None));
}

#[test]
fn the_idle_terminal_redraws_when_its_suggestion_expires() {
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "Review the example".into(), String::new());
    let viewport = ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 100, 24));
    let mut output = Vec::new();
    let mut term = ratatui::Terminal::with_options(ratatui::backend::CrosstermBackend::new(&mut output), ratatui::TerminalOptions { viewport }).unwrap();
    let (tx, rx) = mpsc::channel();
    let left = Duration::from_millis(500);
    app.remember_suggestion("alice", "newest suggestion", Instant::now() - (SUGGESTION_TTL - left));
    let close = thread::spawn(move || {
        thread::sleep(left + Duration::from_millis(250));
        drop(tx);
    });
    app.run(&mut term, &rx).unwrap();
    close.join().unwrap();
    drop(term);
    assert!(String::from_utf8_lossy(&output).contains("@alice newest suggestion"));
    assert_eq!(app.surface.frames, 2);
    assert!(app.ghosts.is_empty());
}

#[test]
fn suggestions_keep_one_address_and_only_the_first_line() {
    let mut app = App::offline(&["fable"]);
    for text in ["@fable check", "@Fable, check", "@fable @fable check", "@Fable: @fable, check\r\nother text"] {
        app.agent_event(0, AgentEvent::Suggestion(text.into()));
        assert_eq!(suggestion_texts(&app), ["@fable check"]);
    }
    for text in ["\nsecond line", "@FABLE:", "@Fable, [collab] notice"] {
        app.agent_event(0, AgentEvent::Suggestion(text.into()));
        assert_eq!(suggestion_texts(&app), ["@fable check"]);
    }
    app.agent_event(0, AgentEvent::Suggestion("@fable-bob check @fable: later".into()));
    assert_eq!(suggestion_texts(&app), ["@fable @fable-bob check @fable: later"]);
}

#[test]
fn suggestions_expire_for_paused_recipients_and_new_turns() {
    let mut app = App::offline(&["alice", "bob"]);
    let suggest = |app: &mut App, i, text: &str| app.agent_event(i, AgentEvent::Suggestion(text.into()));
    let end = AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never };
    app.agents[0].status = Status::Idle;
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    app.pause(true);
    suggest(&mut app, 0, "old");
    suggest(&mut app, 1, "other member");
    app.app.posted(Posted {
        id: 1,
        author: app.app.opts.human.clone(),
        kind: "say".into(),
        body: "@alice wait".into(),
        mentions: vec!["alice".into()],
        about: Default::default(),
    });
    suggest(&mut app, 0, "late while paused");
    assert_eq!(suggestion_texts(&app), ["@bob other member"]);
    app.pause(false);
    assert!(app.agents[0].status == Status::Working);
    suggest(&mut app, 0, "late during next turn");
    assert_eq!(suggestion_texts(&app), ["@bob other member"]);
    app.agent_event(0, end);
    suggest(&mut app, 0, "after its result");
    assert_eq!(suggestion_texts(&app), ["@bob other member", "@alice after its result"]);

    app.agents[0].queue.push((0, "a queued wake".into()));
    app.flush_member(0);
    assert!(app.agents[0].status == Status::Working);
    assert_eq!(suggestion_texts(&app), ["@bob other member"]);

    // Tern may fetch context between the result and the suggestion.
    app.agents[0].context_asked = true;
    suggest(&mut app, 0, "during context read");
    assert_eq!(suggestion_texts(&app), ["@bob other member", "@alice during context read"]);
    app.pause(true);
    app.app.posted(Posted {
        id: 2,
        author: app.app.opts.human.clone(),
        kind: "say".into(),
        body: "Everyone wait".into(),
        mentions: vec![],
        about: Default::default(),
    });
    assert!(app.ghosts.is_empty());
}

#[test]
fn a_wake_to_a_member_started_for_it_waits_for_its_server() {
    let mut app = App::offline(&["alice"]);
    // started for a wake, its server not yet joined: the next waits too
    app.agents[0].status = Status::Idle;
    let start = Instant::now();
    app.agents[0].joining = Some(start);
    app.tell(0, 7, "[collab] #7 @bob wrote to you:\nlook\n\nCall `read` first".into());
    assert_eq!(app.agents[0].queue.len(), 1);
    // joined: they go, and a second word of it changes nothing
    app.joined(0, start);
    assert!(app.agents[0].joining.is_none() && app.agents[0].queue.is_empty());
    app.joined(0, start);
    assert!(app.agents[0].queue.is_empty());
}

#[test]
fn the_first_screen_is_a_welcome_in_the_middle_until_something_is_said() {
    // as tern's: collab in big letters, the version, the members, a tip, not the intro
    let word: Vec<String> = big_name().iter().map(|l| l.to_string()).collect();
    assert_eq!(word.len(), 4);
    assert!(word.iter().all(|r| r.chars().count() == 23 && r.chars().all(|c| " █▀▄".contains(c))), "{word:#?}");
    let text = screen("welcome", 100, 24, false).unwrap();
    assert!(!text.contains("collab for /r"), "{text}");
    let row = |want: &str| text.lines().position(|l| l.trim() == want).unwrap_or_else(|| panic!("{want:?} missing:\n{text}"));
    let (name, members) = (row(word[0].trim()), row("@claude  @alice  @bob"));
    assert!((1..4).all(|n| text.lines().nth(name + n).map(str::trim) == Some(word[n].trim())), "{text}");
    assert_eq!(row(&format!("v{}", env!("CARGO_PKG_VERSION"))), name + 4);
    assert_eq!(row("a message wakes everyone, @name only that member · /help"), members + 1);
    // in the middle: down from the top, in from the left
    let line = text.lines().nth(name).unwrap();
    assert!(name > 4 && line.len() - line.trim_start().len() > 40, "{text}");
    // the bloom above it, its dots discs in half blocks, with room for it; none without
    let mark: Vec<String> = logo(usize::MAX).iter().map(|l| l.to_string()).collect();
    // no wider than the name, which it sits centred over
    assert!(mark.len() == 7 && mark.iter().all(|r| r.chars().count() == 14), "{mark:#?}");
    assert!(mark.concat().chars().all(|c| " █▀▄".contains(c)), "{mark:#?}");
    assert!(text.lines().any(|line| line.trim() == mark[0].trim()), "no logo at 24 rows:\n{text}");
    let tall = screen("welcome", 100, 36, false).unwrap();
    let at = tall.lines().position(|l| l.trim() == mark[0].trim()).unwrap_or_else(|| panic!("no logo:\n{tall}"));
    assert_eq!(tall.lines().nth(at + mark.len() + 1).map(str::trim), Some(word[0].trim()));
    let short = screen("welcome", 100, 20, false).unwrap();
    assert!(!short.lines().any(|line| line.trim() == mark[0].trim()) && short.contains(word[3].trim()), "{short}");
    // any other line ends it, as /help's answer
    let mut app = App::offline(&["alice"]);
    app.info("collab for /r. Members: @alice.".into());
    assert!(app.stream_lines(20, 100).iter().any(|l| l.to_string() == word[3]));
    app.info("/help: the commands".into());
    let lines: Vec<String> = app.stream_lines(20, 100).iter().map(|l| l.to_string()).collect();
    assert!(!lines.contains(&word[3]) && lines.iter().any(|l| l.contains("/help: the commands")), "{lines:?}");
}

#[test]
fn welcome_news_wraps_at_the_centered_column_without_centering_each_row() {
    let mut app = App::offline(&["alice"]);
    app.info("collab for /r. Members: @alice.".into());
    let headline = "Update installed · collab 1234.5678.91011 is ready: /restart to use it";
    app.update_notice("update", headline.into(), String::new());
    for (width, left) in [(40, 2), (200, 70)] {
        let lines = app.stream_lines(32, width);
        let names = lines.iter().find(|line| line.to_string() == "@alice").unwrap();
        assert_eq!(names.alignment, Some(ratatui::layout::Alignment::Center));
        let tip = lines.iter().find(|line| line.to_string().ends_with("/help")).unwrap();
        assert_eq!(tip.alignment, Some(ratatui::layout::Alignment::Center));
        assert!(tip.width() <= width);
        let start = lines.iter().position(|line| line.to_string().trim_start().starts_with("Update installed")).unwrap();
        let news: Vec<String> = lines[start..].iter().map(Line::to_string).collect();
        assert!(news.len() > 1);
        assert!(news.iter().all(|row| row.len() - row.trim_start().len() == left), "{news:?}");
        assert_eq!(news.iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "), headline);
    }
}

#[test]
fn welcome_centers_a_short_news_item_at_its_own_width() {
    let mut app = App::offline(&["alice"]);
    let headline = "Update installed.";
    app.update_notice("update", headline.into(), String::new());
    let lines = app.stream_lines(32, 200);
    assert!(lines.iter().any(|line| line.to_string().find(headline) == Some((200 - headline.len()) / 2)));
}

#[test]
fn the_logo_blooms_from_the_centre_out_and_the_spinner_goes_round() {
    // a dot's colour its own: as many colours as dots shown
    let dots = |n| {
        let spans = logo(n).into_iter().flat_map(|l| l.spans);
        spans.flat_map(|s| [s.style.fg, s.style.bg]).flatten().collect::<std::collections::HashSet<_>>().len()
    };
    // one dot at first, all 29 by about a second, the same rows all along
    assert_eq!((dots(logo_shown(0)), dots(logo_shown(500)), dots(logo_shown(1000))), (1, 15, 29));
    assert_eq!(logo(1).len(), logo(29).len());
    // the centre's pale, the edge's deeper
    let fg = |n: usize| logo(n).into_iter().flat_map(|l| l.spans).find(|s| s.content != " ").and_then(|s| s.style.fg);
    assert_eq!(fg(1), Some(Color::Rgb(0x9d, 0xe4, 0xff)));
    let mut app = App::offline(&["alice"]);
    app.info("collab for /r. Members: @alice.".into());
    assert_eq!(app.blooming(), Some(1));
    app.entries[0].since -= Duration::from_secs(2);
    assert_eq!(app.blooming(), None);
    // the spinner: the bloom on a disc of dots, lit from the centre out
    // and out again in that order, round in 1.6s and never empty; two
    // cells wide in the dock (12 dots), one beside a member (8)
    let lit = |s: &String| s.chars().map(|c| (c as u32 - 0x2800).count_ones()).sum::<u32>();
    for (wide, all) in [(true, 12), (false, 8)] {
        let frames: Vec<String> = (0..16).map(|n| spin(n * 100, wide)).collect();
        let counts: Vec<u32> = frames.iter().map(lit).collect();
        assert!(frames.iter().all(|f| f.chars().count() == if wide { 2 } else { 1 }), "{frames:?}");
        // one dot first, all of them at the full bloom, then fewer, never none
        assert_eq!(lit(&spin(40, wide)), 1, "{frames:?}");
        assert_eq!(counts.iter().max(), Some(&all), "{frames:?}");
        assert!(counts.iter().all(|&n| n > 0) && counts[1] < counts[5] && counts[12] < all, "{counts:?}");
        assert_eq!(spin(0, wide), spin(1600, wide));
    }
    // the first dot is at the disc's centre, not its edge
    assert!(["⠐⠀", "⠠⠀", "⠀⠂", "⠀⠄"].contains(&spin(40, true).as_str()), "{}", spin(40, true));
}

#[test]
fn a_members_restart_waits_for_every_turn_to_end() {
    let mut app = App::offline(&["alice", "bob"]);
    let ask = |id| Posted {
        id,
        author: SYSTEM.into(),
        kind: "restart".into(),
        body: "@bob asks collab to restart: 41 is in".into(),
        mentions: Vec::new(),
        about: Default::default(),
    };
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Working;
    // nothing to build here (no sender): it waits at once
    app.posted(ask(1));
    assert!(app.waiting && app.asked.as_deref() == Some("bob"));
    app.restart_if_idle();
    assert!(!app.quit);
    // bob's turn ends; alice still works
    app.agents[1].status = Status::Idle;
    app.restart_if_idle();
    assert!(!app.quit);
    app.agents[0].status = Status::Asking;
    app.restart_if_idle();
    assert!(!app.quit);
    app.agents[0].status = Status::Idle;
    app.restart_if_idle();
    assert!(app.restart && app.quit);

    // a build: a good one waits for the turns, a failed one goes back
    let mut app = App::offline(&["alice", "bob"]);
    app.asked = Some("bob".into());
    app.building = true;
    app.agents[1].status = Status::Working;
    app.handle(Ev::Built(Ok(())));
    assert!(app.waiting && !app.quit);
    let mut app = App::offline(&["alice", "bob"]);
    app.asked = Some("bob".into());
    app.building = true;
    app.handle(Ev::Built(Err("error[E0425]".into())));
    assert!(app.asked.is_none() && !app.waiting && !app.quit);
    assert!(app.entries.last().is_some_and(|e| e.kind == Kind::Error));
    // the person's /restart over bob's waiting one, failing: nothing waits on, what was held goes
    let mut fails = App::offline(&["alice", "bob"]);
    fails.agents[0].status = Status::Working;
    fails.posted(ask(1));
    fails.posted(Posted { id: 2, author: "robin".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
    assert!(fails.waiting && fails.held.len() == 1);
    fails.asked = None;
    fails.building = true;
    fails.handle(Ev::Built(Err("error[E0425]".into())));
    assert!(!fails.waiting && fails.commands.waited.is_none() && fails.held.is_empty() && !fails.hub.restarting());
    // its notice to bob, coming back, is no new ask: no build again
    let mut last = Vec::new();
    app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
    let crate::store::Msg { id, body, .. } = last.pop().expect("the failure's notice");
    assert!(body.starts_with("@bob the build for your restart failed"), "{body}");
    app.posted(Posted { id, author: SYSTEM.into(), kind: "restart".into(), body, mentions: vec!["bob".into()], about: Default::default() });
    assert!(app.asked.is_none() && !app.building && !app.waiting);
    // a second ask while one is under way changes nothing
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.posted(ask(1));
    app.posted(Posted { body: "@alice asks collab to restart: again".into(), ..ask(2) });
    assert_eq!(app.asked.as_deref(), Some("bob"));
    // with its fields, the step says an ask, not the text
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.posted(Posted { about: About::of("bob", None, Some("restart.failed")), ..ask(1) });
    assert!(app.asked.is_none());
    app.posted(Posted { body: "a restart".into(), about: About::of("alice", None, Some("restart.ask")), ..ask(2) });
    assert_eq!(app.asked.as_deref(), Some("alice"));
}
