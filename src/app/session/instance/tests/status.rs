use super::*;
use crate::agents::Status;
use crate::runtime::hub::{About, Ask, Posted, SYSTEM};
use crate::runtime::member::AgentEvent;
use crate::store::questions::Question;

fn watched(paths: &Paths) -> (Instance<'static>, Receiver<StatusEvent>) {
    let (tx, rx) = mpsc::channel();
    let instance = prepare(paths)
        .with_status(move |event| {
            let _ = tx.send(event);
        })
        .start(InstanceScreen::Page)
        .unwrap();
    (instance, rx)
}

/// Hand the hub's events to the screen as its loop does, then publish.
fn batch(instance: &mut Instance<'_>) {
    let started = instance.started.as_mut().unwrap();
    while let Ok(ev) = started.rx.try_recv() {
        started.app.handle(ev);
    }
    started.app.publish_status();
}

/// As `batch`, after the hub's events made `ready` true: they come over
/// a worker thread.
fn batch_when(instance: &mut Instance<'_>, ready: impl Fn(&App) -> bool) {
    let started = instance.started.as_mut().unwrap();
    let until = Instant::now() + WAIT;
    while !ready(&started.app) {
        let ev = started.rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap();
        started.app.handle(ev);
    }
    batch(instance);
}

fn app<'a>(instance: &'a mut Instance<'_>) -> &'a mut App {
    &mut instance.started.as_mut().unwrap().app
}

fn kinds(control: &Control) -> Vec<WaitKind> {
    control.status().waiting.iter().map(|w| w.kind).collect()
}

fn notice(app: &mut App, task: i64, kind: &str) {
    let about = About { task: Some(task), ..About::default() };
    app.handle(Ev::Post(Posted { id: 0, author: SYSTEM.into(), kind: kind.into(), body: String::new(), mentions: Vec::new(), about }));
}

fn open_poll(app: &App, question: &str) -> i64 {
    app.hub.open_poll("ann", question, &["yes", "no"], i64::MAX, &mut String::new()).unwrap().unwrap()
}

#[test]
fn status_names_working_members_and_each_wait_until_it_is_answered() {
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (mut instance, events) = watched(&paths);
    let control = instance.control();
    batch(&mut instance);
    assert_eq!(control.status(), ProjectStatus::default());
    assert!(events.try_recv().is_err(), "an empty start tells nothing");

    app(&mut instance).agents[0].status = Status::Working;
    batch(&mut instance);
    assert_eq!(control.status().working, ["ann"]);
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    batch(&mut instance);
    assert!(events.try_recv().is_err(), "the same status tells nothing");

    let a = app(&mut instance);
    let input = serde_json::json!({ "command": "ls" });
    a.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null, why: String::new() });
    let question: Question = serde_json::from_value(serde_json::json!({
        "header": "Name", "question": "Which name?\nmore", "options": [{ "label": "a", "description": "" }]
    }))
    .unwrap();
    let Ask::Sent(asked) = a.hub.open_question("ann", &[question], || false).unwrap() else { panic!("no question") };
    let plan = a.entry("ann", None, Kind::Post { to_me: true }, "[plan] ## Move the files\nsteps".into(), String::new());
    a.entries[plan].post = 77;
    a.review.formal_plans.insert(77, true);
    a.review_target_changed(77);
    let poll = open_poll(a, "Ship it?");
    batch_when(&mut instance, |app| !app.questions.is_empty());
    assert_eq!(kinds(&control), [WaitKind::Permission, WaitKind::Question, WaitKind::Plan, WaitKind::Poll]);
    assert_eq!(app(&mut instance).person_wait_count(), 4);
    let waiting = control.status().waiting;
    assert_eq!(
        waiting[1..].iter().map(|w| (w.key, w.member.as_str(), w.text.as_str())).collect::<Vec<_>>(),
        [(asked, "ann", "Which name?"), (77, "ann", "## Move the files"), (poll, "ann", "Ship it?")]
    );
    assert_eq!(waiting[0].member, "ann");
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [StatusEvent::Changed]);

    // each answer takes its item away: the denied call, the closed
    // question, the plan's verdict and the person's vote
    let a = app(&mut instance);
    a.answer(false, false);
    a.hub.answer_question(asked, "person", None, false).unwrap();
    a.read_plan_verdict(77);
    a.vote_now(poll, 1, "");
    a.agents[0].status = Status::Idle;
    batch_when(&mut instance, |app| app.questions.is_empty());
    assert_eq!(control.status(), ProjectStatus::default());
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [StatusEvent::Changed]);
    instance.stop().unwrap();
    assert!(events.try_recv().is_err(), "an empty close tells nothing");
}

#[test]
fn two_projects_keep_their_status_apart_and_a_close_empties_only_its_own() {
    let (_a, this) = paths();
    let (_b, other) = paths();
    start(&this).0.stop().unwrap();
    start(&other).0.stop().unwrap();
    let (mut a, a_events) = watched(&this);
    let (mut b, b_events) = watched(&other);
    let (a_control, b_control) = (a.control(), b.control());
    open_poll(app(&mut a), "Only in A?");
    app(&mut b).agents[0].status = Status::Working;
    batch(&mut a);
    batch(&mut b);
    assert_eq!(kinds(&a_control), [WaitKind::Poll]);
    assert!(a_control.status().working.is_empty());
    assert!(b_control.status().waiting.is_empty());
    assert_eq!(b_control.status().working, ["ann"]);
    assert_eq!(a_events.try_iter().count(), 1);
    assert_eq!(b_events.try_iter().count(), 1);

    a.stop().unwrap();
    assert_eq!(a_control.status(), ProjectStatus::default());
    assert_eq!(a_events.try_iter().collect::<Vec<_>>(), [StatusEvent::Changed]);
    assert!(b_events.try_recv().is_err());
    assert_eq!(b_control.status().working, ["ann"]);
    app(&mut b).agents[0].status = Status::Idle;
    b.stop().unwrap();
}

fn say(app: &mut App, id: i64, kind: &str, body: &str) {
    let person = app.opts.human.clone();
    app.handle(Ev::Post(Posted { id, author: "ann".into(), kind: kind.into(), body: body.into(), mentions: vec![person], about: About::default() }));
}

/// The desktop app has no terminal of a local project: a message to the
/// person reaches it in the status, whatever else waits.
#[test]
fn a_message_to_the_person_is_in_the_project_status_until_it_is_read() {
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (mut instance, events) = watched(&paths);
    let control = instance.control();
    let told = |control: &Control| control.status().message.map(|m| (m.serial, m.text, m.failed));
    batch(&mut instance);
    let a = app(&mut instance);
    let input = serde_json::json!({ "command": "ls" });
    a.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null, why: String::new() });
    say(a, 71, "answer", "**The report** is ready.\nmore");
    let first = a.entries.last().unwrap().serial;
    batch(&mut instance);
    assert_eq!(told(&control), Some((first, "@ann: The report is ready.".into(), false)));
    assert_eq!(kinds(&control), [WaitKind::Permission], "a message is no wait of the badge");
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [StatusEvent::Changed]);
    batch(&mut instance);
    assert!(events.try_recv().is_err());

    // several before one status are one event, the newest with the count of the others
    let a = app(&mut instance);
    say(a, 72, "finding", "Second.");
    say(a, 73, "finding", "Third.");
    batch(&mut instance);
    let (serial, text, _) = told(&control).unwrap();
    assert!(serial > first && text == "@ann: Third. (+2 more)", "{text}");
    assert_eq!(events.try_iter().count(), 1);

    // read: gone, and an older one that still waits does not come back as new
    let a = app(&mut instance);
    let newest = a.entries.len() - 1;
    a.read(Some(newest));
    batch(&mut instance);
    assert_eq!(told(&control), None);
    assert_eq!(kinds(&control), [WaitKind::Permission]);

    // a poll is in the waits already
    say(app(&mut instance), 74, "poll", "Ship it?");
    batch(&mut instance);
    assert_eq!(told(&control), None);

    // a failed turn is told as a message is, until it is seen
    let a = app(&mut instance);
    a.tern = true;
    a.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "detail".into(), retry: crate::runtime::member::TurnRetry::Never });
    let (_, failed, _) = a.unseen_failures().next().unwrap();
    batch(&mut instance);
    let (_, text, is_failed) = told(&control).unwrap();
    assert!(is_failed && text.starts_with("@ann's turn failed: ") && !text.contains("detail"), "{text}");
    // a message after it is told, and once read the failure is not told again
    let a = app(&mut instance);
    say(a, 75, "finding", "After it.");
    let last = a.entries.len() - 1;
    batch(&mut instance);
    assert!(told(&control).unwrap().1.starts_with("@ann: After it."));
    app(&mut instance).read(Some(last));
    batch(&mut instance);
    assert_eq!(told(&control), None);
    assert_eq!(control.status().failures.len(), 1);
    app(&mut instance).read(Some(failed));
    instance.stop().unwrap();
}

/// A message in the open conversation waits in the status while the local
/// project's page is not in front, and is read once it is.
#[test]
fn a_message_in_the_open_conversation_is_told_while_the_person_is_away() {
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (mut instance, _events) = watched(&paths);
    let control = instance.control();
    let a = app(&mut instance);
    say(a, 71, "question", "Which lexer?");
    let open = a.entries.len() - 1;
    a.panel = Some((Panel::Inbox, 0));
    a.read(Some(open));
    a.seen_at(news::Seen::Away);
    say(a, 72, "answer", "re://71 The new one.");
    batch(&mut instance);
    assert_eq!(control.status().message.map(|m| m.text).as_deref(), Some("@ann: The new one."));
    app(&mut instance).seen_at(news::Seen::Here);
    batch(&mut instance);
    assert_eq!(control.status().message, None);
    // at the page, the next one is read as it comes
    say(app(&mut instance), 73, "answer", "re://71 And tests.");
    batch(&mut instance);
    assert_eq!(control.status().message, None);
    instance.stop().unwrap();
}

#[test]
fn a_task_finishes_once_and_a_restart_sends_no_old_one_but_what_still_waits() {
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (mut instance, events) = watched(&paths);
    let a = app(&mut instance);
    let mut body = String::new();
    let mut task = |title| a.hub.add_task(title, "ann", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    let (done, dropped, in_review) = (task("Ship"), task("Drop"), task("Review"));
    let set = |id: i64, status: &str| {
        a.hub.read(|s| s.database().execute("UPDATE tasks SET status = $2 WHERE id = $1", (id, status))).unwrap();
    };
    set(done, "done");
    set(dropped, "dropped");
    set(in_review, "review");
    batch(&mut instance);
    events.try_iter().for_each(drop);

    let a = app(&mut instance);
    notice(a, done, "review");
    notice(a, dropped, "drop");
    notice(a, in_review, "done");
    batch(&mut instance);
    let a = app(&mut instance);
    notice(a, done, "merge");
    batch(&mut instance);
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [StatusEvent::TaskFinished { id: done, title: "Ship".into() }]);

    // a poll left open: the next start tells it at once
    open_poll(app(&mut instance), "Still open?");
    instance.stop().unwrap();
    events.try_iter().for_each(drop);
    let (mut next, next_events) = watched(&paths);
    batch(&mut next);
    assert_eq!(kinds(&next.control()), [WaitKind::Poll]);
    assert_eq!(next_events.try_iter().collect::<Vec<_>>(), [StatusEvent::Changed]);
    assert!(events.try_recv().is_err(), "the old instance tells nothing more");
    next.stop().unwrap();
}

/// The desktop hears it with no page open, and not again on its own.
#[test]
fn idle_members_are_told_once_to_the_desktop() {
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (mut instance, events) = watched(&paths);
    let a = app(&mut instance);
    a.agents[0].status = Status::Working;
    a.handle(Ev::Agent(
        0,
        AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: crate::runtime::member::TurnRetry::Never },
    ));
    let now = Instant::now();
    let left = a.idle_tick(now, false).0.unwrap();
    events.try_iter().for_each(drop);
    a.idle_tick(now + left, false);
    a.idle_tick(now + left * 2, false);
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [StatusEvent::Idle { text: "All members are idle".into() }]);
    instance.stop().unwrap();
}

#[test]
fn a_vote_from_the_board_or_the_command_ends_the_wait_while_the_poll_stays_open() {
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (mut instance, _events) = watched(&paths);
    let control = instance.control();
    let a = app(&mut instance);
    let (board, command) = (open_poll(a, "From the board?"), open_poll(a, "From the command?"));
    // the polls' own posts come first: their read again must not hide a vote
    let opened = |app: &App| app.entries.iter().filter(|e| e.text.contains(" poll ")).count() == 2;
    batch_when(&mut instance, opened);
    assert_eq!(control.status().waiting.iter().map(|w| w.key).collect::<Vec<_>>(), [board, command]);

    let a = app(&mut instance);
    a.input.set(format!("/vote {board} 1 "));
    assert!(a.cast());
    batch(&mut instance);
    assert_eq!(control.status().waiting.iter().map(|w| w.key).collect::<Vec<_>>(), [command]);

    app(&mut instance).submit(&format!("/vote {command} 2 not yet"));
    batch(&mut instance);
    assert!(control.status().waiting.is_empty());
    // ann has not voted: both polls stay open, so no poll post read them again
    assert_eq!(app(&mut instance).hub.with_open_polls(|polls| polls.len()), 2);
    instance.stop().unwrap();
}

#[test]
fn the_status_follows_rename_and_the_close_keeps_the_name() {
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    // The members' title is no name.
    std::fs::write(paths.data.join("title"), "Fix the lexer").unwrap();
    let (mut instance, events) = watched(&paths);
    let control = instance.control();
    batch(&mut instance);
    assert_eq!(control.status().name, None);
    app(&mut instance).submit("/rename Paper Kite");
    batch(&mut instance);
    assert_eq!(control.status().name.as_deref(), Some("Paper Kite"));
    batch(&mut instance);
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [StatusEvent::Changed], "the same name tells nothing");
    app(&mut instance).submit("/rename -");
    batch(&mut instance);
    assert_eq!(control.status().name, None);
    assert_eq!(events.try_iter().collect::<Vec<_>>(), [StatusEvent::Changed]);

    let a = app(&mut instance);
    a.submit("/rename Kite 2");
    a.agents[0].status = Status::Working;
    batch(&mut instance);
    app(&mut instance).agents[0].status = Status::Idle;
    instance.stop().unwrap();
    assert_eq!(control.status(), ProjectStatus { name: Some("Kite 2".into()), ..ProjectStatus::default() });
}

#[test]
fn project_status_follows_the_unseen_failure_rows() {
    use crate::runtime::member::TurnRetry;

    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (mut instance, events) = watched(&paths);
    let control = instance.control();
    let fail = |app: &mut App| {
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "fixture provider detail".into(), retry: TurnRetry::Never });
        let (_, entry, _) = app.unseen_failures().next().unwrap();
        (entry, app.entries[entry].serial)
    };
    batch(&mut instance);
    let a = app(&mut instance);
    a.tern = true;
    let (entry, _) = fail(a);
    a.read(Some(entry));
    batch(&mut instance);
    assert!(events.try_recv().is_err(), "a failure read before a snapshot is not published");

    let (entry, serial) = fail(app(&mut instance));
    batch(&mut instance);
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    assert_eq!(control.status().failures, [FailedMember { serial, member: "ann".into() }]);
    batch(&mut instance);
    assert!(events.try_recv().is_err(), "the same failure does not publish again");
    app(&mut instance).read(Some(entry));
    batch(&mut instance);
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    assert!(control.status().failures.is_empty());

    let (entry, next) = fail(app(&mut instance));
    assert!(next > serial);
    batch(&mut instance);
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    let a = app(&mut instance);
    // Retry a report without starting a provider in this test.
    a.entries[entry].topic = "report failed".into();
    a.retry(entry);
    batch(&mut instance);
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    assert!(control.status().failures.is_empty());

    fail(app(&mut instance));
    batch(&mut instance);
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    let a = app(&mut instance);
    a.agents[0].status = Status::Idle;
    a.agent_event(0, AgentEvent::Text("back at work".into()));
    batch(&mut instance);
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    assert_eq!(control.status().working, ["ann"]);
    assert!(control.status().failures.is_empty());
    app(&mut instance).agents[0].status = Status::Idle;
    fail(app(&mut instance));
    batch(&mut instance);
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    instance.stop().unwrap();
    assert_eq!(events.try_recv(), Ok(StatusEvent::Changed));
    assert_eq!(control.status(), ProjectStatus::default());
}

#[test]
fn an_older_and_a_newer_project_process_can_read_each_others_status() {
    #[derive(serde::Deserialize)]
    struct Older {
        working: Vec<String>,
        waiting: Vec<Waiting>,
    }
    let status = ProjectStatus {
        working: vec!["ann".into()],
        name: Some("Kite".into()),
        failures: vec![FailedMember { serial: 19, member: "bea".into() }],
        message: Some(UnreadMessage { serial: 20, text: "@ann: Hi.".into(), failed: false }),
        ..ProjectStatus::default()
    };
    let older: Older = serde_json::from_str(&serde_json::to_string(&status).unwrap()).unwrap();
    assert!(older.working == ["ann"] && older.waiting.is_empty());
    let newer: ProjectStatus = serde_json::from_str(r#"{"working":["ann"],"waiting":[]}"#).unwrap();
    assert_eq!(newer, ProjectStatus { name: None, failures: Vec::new(), message: None, ..status });
}

/// One batch's publish with a member at work, a permission card, a plan
/// and a poll that stay as they are: the steady state of each batch.
fn publish_cost(watch: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (mut instance, _events) = if watch { watched(&paths) } else { (prepare(&paths).start(InstanceScreen::Page).unwrap(), mpsc::channel().1) };
    let a = app(&mut instance);
    a.agents[0].status = Status::Working;
    let input = serde_json::json!({ "command": "ls" });
    a.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null, why: String::new() });
    let plan = a.entry("ann", None, Kind::Post { to_me: true }, "[plan] ## Move the files".into(), String::new());
    a.entries[plan].post = 77;
    a.review.formal_plans.insert(77, true);
    open_poll(a, "Ship it?");
    batch(&mut instance);
    assert_eq!(instance.control().status().waiting.len(), if watch { 3 } else { 0 });
    let n: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let a = app(&mut instance);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let at = Instant::now();
    for _ in 0..n {
        a.publish_status();
    }
    let took = at.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    a.agents[0].status = Status::Idle;
    instance.stop().unwrap();
}

#[test]
#[ignore = "measure on a quiet core"]
fn status_publish_cost_without_a_watcher() {
    publish_cost(false);
}

#[test]
#[ignore = "measure on a quiet core"]
fn status_publish_cost_with_a_watcher() {
    publish_cost(true);
}

#[test]
fn an_instance_without_a_watcher_keeps_no_status() {
    let (_tmp, paths) = paths();
    let (mut instance, control) = start(&paths);
    let a = app(&mut instance);
    a.agents[0].status = Status::Working;
    notice(a, 1, "review");
    batch(&mut instance);
    assert_eq!(control.status(), ProjectStatus::default());
    assert!(app(&mut instance).status_feed.pending.is_empty());
    app(&mut instance).agents[0].status = Status::Idle;
    instance.stop().unwrap();
}
