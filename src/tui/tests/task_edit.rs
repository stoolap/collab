use super::*;

fn reply(app: &App, expected: &str) {
    assert!(app.entries.last().is_some_and(|entry| entry.text.contains(expected)), "expected {expected}: {:?}", app.entries.last().map(|e| &e.text));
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
