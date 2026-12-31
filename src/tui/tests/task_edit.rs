use super::*;

fn reply(app: &App, expected: &str) {
    assert!(app.entries.last().is_some_and(|entry| entry.text.contains(expected)), "expected {expected}: {:?}", app.entries.last().map(|e| &e.text));
}

const LEXER_ANSWER: &str = "Start with the lexer.";

fn wait_for_lexer(app: &App) -> i64 {
    use crate::store::TaskWait;
    let human = app.opts.human.clone();
    app.hub.set_person(&human);
    app.hub.set_roster(app.agents.iter().map(|a| a.name.clone()).collect());
    let question = app.hub.post("ann", "question", &format!("@{human} Can we start?")).unwrap();
    app.hub
        .write(|s| {
            s.add_task(1, "Follow-up", "ann", None, None)?;
            assert!(s.claim(1, "ann", &mut String::new())?.is_none());
            s.set_task_wait(1, TaskWait::Reply(question))
        })
        .unwrap();
    app.hub.join("ann").unwrap();
    question
}

fn record_wakes(app: &mut App, i: usize, status: Status) -> Arc<std::sync::Mutex<Vec<String>>> {
    let turns = Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[i].run_on(Box::new(super::quick::Records(turns.clone(), false)));
    app.agents[i].status = status;
    turns
}

fn lexer_turn(turns: &std::sync::Mutex<Vec<String>>) {
    let turns = turns.lock().unwrap();
    assert_eq!(turns.len(), 1, "{turns:#?}");
    assert!(turns[0].contains(LEXER_ANSWER) && turns[0].contains("Task 1 is no longer waiting."), "{turns:#?}");
}

#[test]
fn a_user_reply_and_its_task_release_start_one_turn() {
    for (status, socket_first) in [(Status::Idle, false), (Status::Idle, true), (Status::Working, false)] {
        let mut app = App::offline(&["ann", "bob"]);
        let question = wait_for_lexer(&app);
        let pending = crate::store::TaskWait::Reply(question);
        app.hub
            .write(|s| {
                s.add_task(2, "Check results with @bob", "ann", None, None)?;
                s.set_task_wait(2, pending)
            })
            .unwrap();
        let ann = record_wakes(&mut app, 0, status);
        let bob = record_wakes(&mut app, 1, Status::Idle);
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);

        let body = format!("@ann re://{question} {LEXER_ANSWER}");
        if socket_first {
            // The socket's reply reaches the listener before the server settles waits.
            let human = app.opts.human.clone();
            let answer = app.hub.post(&human, "say", &body).unwrap();
            assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), Some(pending));
            app.handle(Ev::Post(rx.try_recv().unwrap()));
            crate::runtime::server::wait_answered(&app.hub, &human, answer, &body).unwrap();
        } else {
            app.submit(&body);
        }
        for post in rx.try_iter() {
            app.handle(Ev::Post(post));
        }
        app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));

        assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), None);
        assert_eq!(app.hub.read(|s| s.task_wait(2)).unwrap(), None);
        lexer_turn(&ann);
        let bob = bob.lock().unwrap();
        assert_eq!(bob.len(), 1, "{bob:#?}");
        assert!(bob[0].contains("Task 2 is no longer waiting.") && !bob[0].contains(LEXER_ANSWER), "{bob:#?}");
        assert!(app.hub.read(crate::store::Session::question_deliveries).unwrap().is_empty());
    }
}

#[test]
fn an_unwritten_reply_release_reaches_the_next_wake_once() {
    for restart in [false, true] {
        let mut app = App::offline(&["ann"]);
        let question = wait_for_lexer(&app);
        // This harness rejects a saved wake before its transport write starts.
        app.agents[0].run_on(Box::new(super::asks::Answers(Arc::default())));
        app.agents[0].status = Status::Idle;
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        app.submit(&format!("@ann re://{question} {LEXER_ANSWER}"));
        let answer = rx.try_recv().unwrap();
        let id = answer.id;
        app.handle(Ev::Post(answer));
        assert!(app.hub.seen("ann") < id);
        let pending = app.hub.read(crate::store::Session::question_deliveries).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(!pending[0].writing);

        let turns = if restart {
            let db = app.hub.read(crate::store::Session::database);
            drop(app);
            app = App::offline(&["ann"]);
            app.hub = Arc::new(crate::runtime::hub::Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
            app.hub.join("ann").unwrap();
            let turns = record_wakes(&mut app, 0, Status::Idle);
            let mut wakes = Vec::new();
            app.recover_question_answers(&mut wakes);
            app.held = wakes;
            app.deliver_held();
            turns
        } else {
            let turns = record_wakes(&mut app, 0, Status::Idle);
            for post in rx.try_iter() {
                app.handle(Ev::Post(post));
            }
            turns
        };
        lexer_turn(&turns);
        assert!(app.hub.read(crate::store::Session::question_deliveries).unwrap().is_empty());
    }
}

#[test]
fn task_wait_command_holds_after_a_reply_and_can_replace_or_release_the_wait() {
    use crate::store::TaskWait;
    let mut app = App::offline(&["ann"]);
    let human = app.opts.human.clone();
    app.hub.set_person(&human);
    app.hub.set_roster(vec!["ann".into()]);
    let question = app.hub.post("ann", "question", &format!("@{human} Can we start?")).unwrap();
    app.hub
        .write(|s| {
            s.add_task(1, "Follow-up", "ann", None, None)?;
            s.add_task(2, "Dependency", "ann", None, None)
        })
        .unwrap();
    app.submit("/task-wait 1 bad");
    reply(&app, "Use /task-wait N");
    app.submit(&format!("/task-wait 1 reply {question}"));
    reply(&app, "Changed the wait");
    assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), Some(TaskWait::HeldReply { question, reply: None }));
    let body = format!("@ann re://{question} Not yet");
    let first = app.hub.post(&human, "say", &body).unwrap();
    let second = app.hub.post(&human, "say", &body).unwrap();
    crate::runtime::server::wait_answered(&app.hub, &human, second, &body).unwrap();
    assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), Some(TaskWait::HeldReply { question, reply: Some(first) }));
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.submit("/task-wait 1 2");
    app.handle(rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap());
    assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), Some(TaskWait::Task(2)));
    app.submit("/task-wait 1");
    assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), None);
}

#[cfg(unix)]
#[test]
fn task_wait_dependency_stops_before_and_during_git() {
    use crate::store::TaskWait;
    use std::time::{Duration, Instant};
    const SHIM: &str = "COLLAB_TEST_TASK_WAIT_GIT";
    let Some(dir) = std::env::var_os(SHIM) else {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let git = tmp.path().join("git");
        std::fs::write(&git, "#!/bin/sh\nif [ \"$3\" != cherry ]; then exit 1; fi\n: > \"$COLLAB_TEST_TASK_WAIT_GIT/started\"\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(std::iter::once(tmp.path().to_owned()).chain(std::env::split_paths(&path))).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "app::tests::task_edit::task_wait_dependency_stops_before_and_during_git", "--nocapture"])
            .env("PATH", path)
            .env(SHIM, tmp.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    };
    let started = std::path::PathBuf::from(dir).join("started");
    let mut app = App::offline(&["ann"]);
    let person = app.opts.human.clone();
    app.hub.set_person(&person);
    let old = TaskWait::HeldReply { question: 17, reply: None };
    app.hub.write(|s| {
        s.add_waiting_task(1, "Follow-up", "ann", None, None, old, None).unwrap();
        s.add_task(2, "Dependency", "ann", None, None).unwrap();
        let mut title = String::new();
        assert!(s.claim(2, "ann", &mut title).unwrap().is_none());
        assert!(s.done(2, "ann", None, None, &mut title).unwrap().is_none());
        s.set_done_at(2, "test-head").unwrap();
    });
    let result = crate::runtime::server::person_task_wait(&app.hub, &app.paths.root, &person, 1, Some(TaskWait::Task(2)), || true).unwrap();
    assert!(result.unwrap_err().contains("stopped"));
    assert!(!started.exists());
    assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), Some(old));

    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.submit("/task-wait 1 2");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(started.exists(), "Git must start while the screen can still handle commands");
    app.submit("/stop @all");
    app.handle(rx.recv_timeout(Duration::from_secs(1)).unwrap());
    reply(&app, "stopped before it was saved");
    assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), Some(old));
}

#[test]
fn task_edit_commands_keep_review_commands_and_change_only_the_target() {
    let mut app = App::offline(&["ann"]);
    app.hub
        .write(|s| {
            s.add_task(1, "Old (from #42)", "someone else", None, Some("old"))?;
            s.add_accept(1, "$ true")?;
            s.add_task(2, "Part", "ann", Some(1), None)?;
            Ok::<_, stoolap::Error>(())
        })
        .unwrap();
    app.submit("/task-edit 1 New\n--\nnew");
    reply(&app, "Keep the review command");
    app.submit("/task-edit 1 New\n--\nnew\n$ true");
    reply(&app, "Edited task 1");
    app.submit("/task-reopen 1 Keep it open");
    reply(&app, "it is open");
    app.submit("/assign 1 @ann");
    app.submit("/task-edit 1\n--\nlatest\n$ true");
    reply(&app, "Edited task 1");
    assert_eq!(app.hub.read(|s| s.accept(1)).unwrap(), "latest\n$ true");
    app.submit("/task-reopen 1 Keep the parser test");
    reply(&app, "Task 1 reopened");
    assert_eq!(app.hub.read(|s| s.handoff(1)).unwrap(), "Keep the parser test");
    assert_eq!(app.hub.read(|s| s.task(1)).unwrap().unwrap(), ("open".into(), None, "New (from #42)".into(), None));
    app.submit("/task-drop 1 Not needed");
    reply(&app, "1 unfinished part left as-is");
    assert_eq!(app.hub.read(|s| s.task(2)).unwrap().unwrap().0, "open");
    app.submit("/task-drop 2 Part no longer needed");
    let mut news = Vec::new();
    app.hub.read(|s| s.recent(i64::MAX, &mut news)).unwrap();
    assert!(!news.iter().any(|m| m.about.step.as_deref() == Some("parts.done")));
    app.submit("/task-reopen 1 Check again");
    reply(&app, "Task 1 reopened");
    assert_eq!(app.hub.read(|s| s.handoff(1)).unwrap(), "Check again");
}
