use super::*;

fn reply(app: &App, expected: &str) {
    assert!(app.entries.last().is_some_and(|entry| entry.text.contains(expected)), "expected {expected}: {:?}", app.entries.last().map(|e| &e.text));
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
