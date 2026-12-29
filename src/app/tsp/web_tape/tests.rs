//! Tests of the web Timeline: its steps, periods, ranges and task stories.
use super::*;
use crate::runtime::hub::{About, SYSTEM};

fn child<'a>(node: &'a serde_json::Value, key: &str) -> &'a serde_json::Value {
    node["c"].as_array().and_then(|children| children.iter().find(|node| node["p"]["key"] == key)).unwrap_or(&serde_json::Value::Null)
}

#[test]
fn web_tape_shows_only_selected_steps_and_expands_one_period() {
    let mut app = App::offline(&["alice"]);
    app.tape = true;
    app.surface.browser = true;
    for id in [7, 8] {
        app.hub.write(|s| s.add_task(id, "Write the report", "alice", None, None)).unwrap();
        app.hub.post_about(SYSTEM, "claim", "Task claimed", &About::of("alice", Some(id), None)).unwrap();
    }
    for n in 1..=24 {
        let ix = app.entry("alice", Some(0), Kind::Tool(ToolState::Failed), format!("Read report-{n}.md"), String::new());
        let e = &mut app.entries[ix];
        e.about.task = Some(7);
        e.took = Some(Duration::from_millis(12));
    }
    app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Edit ambiguous.md".into(), String::new());
    let read = |app: &App| app.web_tape_history(chrono::Utc::now().timestamp_millis()).to_json();
    let grouped = |app: &App| child(&read(app), "task-steps")["c"][0].clone();
    assert!(!read(&app).to_string().contains("report-1.md"));
    app.on_msg(Msg::TapeStory(7));
    let limited = grouped(&app);
    assert_eq!(limited["p"]["detail"], 24);
    assert_eq!(limited["c"].as_array().unwrap().len(), 20);
    let first = &limited["c"][0]["p"]["detail"];
    assert_eq!((first["tool"].as_str(), first["target"].as_str(), first["state"].as_str()), (Some("Read"), Some("report-1.md"), Some("failed")));
    assert_eq!(first["millis"], 12);
    assert_eq!(first["file"], true);
    app.on_msg(Msg::TapeExpandSteps(1));
    assert_eq!(grouped(&app), limited);
    app.on_msg(Msg::TapeExpandSteps(0));
    let all = grouped(&app);
    assert_eq!(all["c"].as_array().unwrap().len(), 24);
    assert_eq!(all["c"][0], limited["c"][0]);
    assert!(!all.to_string().contains("ambiguous.md"));
    drop(app.view()); // Check the selected story's vocabulary.

    let previous = read(&app);
    let ix = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Read new.md".into(), String::new());
    app.entries[ix].about.task = Some(7);
    let current = read(&app);
    assert_eq!(current["p"], previous["p"]);
    let group = grouped(&app);
    assert_eq!(group["p"]["detail"], 25);
    assert_eq!(&group["c"].as_array().unwrap()[..24], all["c"].as_array().unwrap());
    assert_eq!(group["c"][24]["p"]["detail"]["state"], "running");

    let prior = std::mem::take(&mut app.surface.screen);
    app.surface.browser = true;
    assert!(child(&read(&app), "task-steps").is_null());
    app.surface.screen = prior;
    assert_eq!(grouped(&app), group);

    app.on_msg(Msg::TapeStory(8));
    assert!(child(&read(&app), "task-steps")["c"].is_null());
    app.surface.tape_restored_through(app.entries[ix].serial);
    app.on_msg(Msg::TapeStory(7));
    assert!(child(&read(&app), "task-steps")["c"].is_null());
}

#[test]
fn web_tape_reopens_without_the_previous_story_before_the_range_arrives() {
    let mut app = App::offline(&["alice"]);
    app.tape = true;
    app.surface.browser = true;
    let now = chrono::Utc::now().timestamp_millis();
    app.on_msg(Msg::TapeMidnight(now - HOUR));
    app.on_msg(Msg::TapeStageWindow(now));
    app.hub.write(|s| s.add_task(7, "Report", "alice", None, None)).unwrap();
    app.hub.post_about(SYSTEM, "claim", "Task claimed", &About::of("alice", Some(7), None)).unwrap();
    app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Read old-story.md".into(), String::new());
    let read = |app: &App| app.web_tape_history(now).to_json();
    read(&app);
    app.on_msg(Msg::TapeStory(7));
    assert!(child(&read(&app), "task-steps").to_string().contains("old-story.md"));
    assert!(!child(&read(&app), "segments").is_null());
    app.on_msg(Msg::TapeTask(7));
    assert!(!app.tape && matches!(app.panel, Some((Panel::Tasks, _))));
    app.on_msg(Msg::Tape(true));
    let reopened = read(&app);
    assert!(reopened["p"].get("detail").is_none());
    assert!(child(&reopened, "task-steps").is_null());
    assert!(child(&reopened, "segments").is_null());
}

#[test]
fn web_tape_has_activity_without_tasks_and_keeps_archived_ends_honest() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tape = true;
    app.surface.browser = true;
    let now = chrono::Utc::now();
    let archived = now - chrono::Duration::minutes(10);
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    db.execute("INSERT INTO turns (name, cost, context, at) VALUES ('bob', 0, 0, $1)", (archived,)).unwrap();
    app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
    let ended = Instant::now();
    let started = ended - Duration::from_secs(100);
    app.surface.tape_turn_ended("alice", started, ended - Duration::from_secs(90));
    app.surface.tape_turn_ended("alice", ended - Duration::from_secs(45), ended);
    let from = app.surface.web_tape.timestamp(started);
    let step = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Read no-task.txt".into(), String::new());
    app.entries[step].since = ended - Duration::from_secs(30);
    let read = |app: &App| app.web_tape_history(now.timestamp_millis()).to_json();
    let initial = read(&app);
    let pairs = &child(&initial, "activity")["p"]["detail"];
    assert_eq!(pairs["alice"].as_array().unwrap().len(), 1);
    assert_eq!(pairs["bob"][0][0], pairs["bob"][0][1]);
    assert!(!initial.to_string().contains("no-task.txt"));
    app.on_msg(Msg::TapeActivityStory(format!("alice:{from}")));
    assert!(child(&read(&app), "activity-story").to_string().contains("no-task.txt"));
    let serial = app.entries[step].serial;
    app.surface.tape_restored_through(serial);
    assert!(child(&read(&app), "activity-story")["c"].is_null());
    app.on_msg(Msg::TapeActivityStory(format!("bob:{}", archived.timestamp_millis())));
    let old = read(&app);
    let story = child(&old, "activity-story");
    assert_eq!(story["p"]["detail"]["knownStart"], false);
    assert_eq!(story["p"]["detail"]["to"], archived.timestamp_millis());
    assert!(story["c"].is_null());
    app.on_msg(Msg::TapeActivityStory("bob:0".into()));
    assert!(child(&read(&app), "activity-story").is_null());
}

#[test]
fn web_tape_limits_stage_projection_to_the_requesting_screen_and_bucket() {
    let mut app = App::offline(&["alice"]);
    app.tape = true;
    app.surface.browser = true;
    let now = chrono::Utc::now().timestamp_millis();
    let day = now - 2 * HOUR;
    app.on_msg(Msg::TapeMidnight(day));
    app.hub.write(|s| s.add_task(7, "Report", "alice", None, None)).unwrap();
    app.hub.post_about(SYSTEM, "claim", "Claimed", &About::of("alice", Some(7), None)).unwrap();
    let read = |app: &App| app.web_tape_history(now).to_json();
    assert!(child(&read(&app), "segments").is_null());
    for bucket in [day - HOUR, day + 1, now + HOUR] {
        app.on_msg(Msg::TapeStageWindow(bucket));
        assert!(child(&read(&app), "segments").is_null());
    }
    app.on_msg(Msg::TapeStageWindow(now));
    let first = read(&app);
    let segments = child(&first, "segments");
    assert_eq!(segments["p"]["start"], now);
    assert_eq!(segments["p"]["detail"][0][0], 7);
    assert_eq!(segments["p"]["detail"][0][1][0][2], true);
    let prior = std::mem::take(&mut app.surface.screen);
    assert!(child(&read(&app), "segments").is_null());
    app.surface.screen = prior;
    app.hub.post_about(SYSTEM, "done", "Ready for checks", &About::of("alice", Some(7), Some("done.check"))).unwrap();
    let updated = read(&app);
    assert_eq!(child(&updated, "segments")["p"]["detail"][0][1][1][2], false);
    assert_eq!(read(&app), updated);
}

#[test]
fn tape_now_marks_the_exact_waiting_task_and_uses_the_decision_time() {
    let mut app = App::offline(&["alice"]);
    let post = app.hub.post("alice", "question", "Should I keep the current heading?").unwrap();
    app.hub
        .write(|s| {
            for (id, title) in [(7, "Report"), (8, "Proofread")] {
                s.add_task(id, title, "alice", None, None)?;
                s.claim(id, "alice", &mut String::new())?;
            }
            s.set_task_wait(7, crate::store::TaskWait::Reply(post))?;
            Ok::<_, stoolap::Error>(())
        })
        .unwrap();
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    let row = |app: &App| app.web_tape_now(&board).to_json()["p"]["detail"]["alice"].clone();
    let linked = row(&app);
    assert_eq!(linked["task"], 7);
    assert_eq!(linked["waitingTask"], 7);
    assert_eq!(linked["decision"], serde_json::json!(["Answer", format!("reply:7:{post}")]));
    assert!(linked["since"].as_i64().is_some());
    assert_eq!(row(&app), linked);

    let ask = app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Read report".into(), String::new());
    app.asks.push_back(ask);
    let unlinked = row(&app);
    assert_eq!(unlinked["task"], 8);
    assert!(unlinked["waitingTask"].is_null());
    assert_eq!(unlinked["decision"][0], "Allow");
    assert_eq!(unlinked["since"], app.surface.web_tape.timestamp(app.entries[ask].since));
}

#[test]
fn tape_now_uses_the_active_action_start_and_the_idle_last_action_end() {
    let mut app = App::offline(&["alice", "bob"]);
    let start = Instant::now() - Duration::from_secs(20);
    let work = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Read report".into(), String::new());
    app.entries[work].since = start;
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(start - Duration::from_secs(10));
    let end = Duration::from_secs(3);
    let done = app.entry("bob", Some(1), Kind::Tool(ToolState::Ok), "Read draft".into(), String::new());
    app.entries[done].since = start;
    app.entries[done].took = Some(end);
    let draw = || app.web_tape_now("").to_json();
    let now = draw();
    let rows = &now["p"]["detail"];
    let timestamp = |at| app.surface.web_tape.timestamp(at);
    assert_eq!(rows["alice"]["since"], timestamp(start));
    assert_eq!(rows["bob"]["since"], timestamp(start + end));
    assert_eq!(rows["bob"]["idle"], true);
    assert_eq!(draw(), now);
}

#[test]
fn tape_doors_open_exact_decisions_without_answering_or_losing_the_draft() {
    use crate::app::AgentEvent;
    use serde_json::{Value, json};

    let mut app = App::offline(&["alice", "bob"]);
    app.surface.browser = true;
    app.input.set("a draft".into());
    let click = |app: &mut App, door: Door| {
        app.tape = true;
        app.on_msg(Msg::TapeDecision(door.link().1));
        assert!(!app.tape);
        assert_eq!(app.input.text(), "a draft");
    };
    let dock = |app: &App| app.view_for_web(None, Instant::now(), &[]).regions()[1].unwrap().to_json().to_string();
    let plan = app.entry("alice", None, Kind::Post { to_me: true }, "[plan] Review this report".into(), "Review this report".into());
    app.entries[plan].post = 100;
    app.review.formal_plans.insert(100, true);
    click(&mut app, Door::Plan(100));
    assert!(matches!(app.panel, Some((Panel::Plan, 0))));
    assert!(app.plan_waiting(plan));
    app.on_msg(Msg::ClosePanel);

    for (i, name) in ["first", "second"].into_iter().enumerate() {
        app.agent_event(
            i,
            AgentEvent::Ask {
                request_id: name.into(),
                tool: "Bash".into(),
                input: json!({"command": format!("echo {name}")}),
                suggestions: Value::Null,
                why: String::new(),
            },
        );
    }
    let serial = app.entries[app.asks[1]].serial;
    click(&mut app, Door::Permission(serial));
    assert_eq!(app.asks.len(), 2);
    assert_eq!(app.ask_serial(), Some(serial));
    assert!(dock(&app).contains("echo second"));
    assert!(!dock(&app).contains("echo first"));

    for (id, member) in [(101, "alice"), (102, "bob")] {
        let mut questions: Vec<crate::store::questions::Question> = serde_json::from_str(include_str!("../../question-example.json")).unwrap();
        questions[0].question = format!("Question {id}");
        app.questions.push(crate::store::questions::PendingQuestion { id, member: member.into(), questions });
    }
    click(&mut app, Door::Question(102));
    assert_eq!(app.questions.len(), 2);
    assert!(dock(&app).contains("Question 102"));
    assert!(!dock(&app).contains("Question 101"));

    app.hub.set_person(&app.opts.human);
    app.hub.set_roster(vec!["alice".into(), "bob".into()]);
    for prompt in ["First ballot?", "Second ballot?"] {
        app.hub.open_poll("alice", prompt, &["yes", "no"], i64::MAX, &mut String::new()).unwrap();
    }
    click(&mut app, Door::Poll(2));
    assert!(app.hub.ballot(2, &app.opts.human, &mut Vec::new()).unwrap());
    let view = app.view_for_web(None, Instant::now(), &[]);
    let ballot = view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "ballot").unwrap();
    assert_eq!(ballot.props()["poll"]["id"], 2);
    assert!(ballot.to_json().to_string().contains("Second ballot?"));

    for stale in [Door::Plan(99), Door::Permission(99), Door::Question(99), Door::Poll(99), Door::Reply(99, 100)] {
        app.tape = true;
        app.on_msg(Msg::TapeDecision(stale.link().1));
        assert!(app.tape);
        assert_eq!(app.input.text(), "a draft");
    }
}

#[test]
fn tape_story_sends_held_step_text_only_on_request_and_omits_empty_steps() {
    let mut app = super::super::super::tests::app();
    app.tape = true;
    app.surface.browser = true;
    app.hub.write(|s| s.add_task(7, "Report", "alice", None, None)).unwrap();
    app.hub.write(|s| s.add_task(8, "Proofread", "alice", Some(7), None)).unwrap();
    app.hub.post_about(SYSTEM, "claim", "@alice claimed task 7", &About::of("alice", Some(7), None)).unwrap();
    let read = |app: &App| app.web_tape_history(chrono::Utc::now().timestamp_millis()).to_json();
    read(&app);
    app.on_msg(Msg::TapeStory(7));
    let story = |app: &App| read(app)["p"]["detail"].clone();
    assert_eq!(story(&app)["parts"], serde_json::json!([8]));
    assert!(child(&read(&app), "task-steps")["c"].is_null());
    app.entry("bob", None, Kind::Tool(ToolState::Ok), "Not Alice's step".into(), String::new());
    app.entry("alice", Some(0), Kind::Tool(ToolState::Failed), "Read report".into(), String::new());
    let steps = child(&read(&app), "task-steps")["c"][0].clone();
    assert_eq!(steps["p"]["detail"], 1);
    assert_eq!(steps["c"][0]["p"]["detail"]["label"], "Read report");
    assert!(story(&app)["marks"].as_array().unwrap().is_empty());
    app.on_msg(Msg::TapeStory(0));
    assert!(read(&app)["p"].get("detail").is_none());
}

#[test]
fn tape_task_target_expires_when_tasks_closes_and_help_is_web_only() {
    let mut app = super::super::super::tests::app();
    app.surface.browser = true;
    app.tape = true;
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let session = crate::store::Session::new(db.clone()).unwrap();
    for id in 1..=20 {
        session.add_task(id, &format!("Record {id}"), "alice", None, None).unwrap();
    }
    db.execute("UPDATE tasks SET status = 'done', done_at = NOW()", ()).unwrap();
    session.add_task(21, "Open task", "alice", None, None).unwrap();
    app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(session).unwrap());
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    app.on_msg(Msg::TapeTask(1));
    assert!(!app.tape);
    assert!(matches!(app.panel, Some((Panel::Tasks, 0))));
    let panel = app.web_tasks_panel(&board).to_json();
    assert_eq!(panel["c"][0]["p"]["selected"], 1);
    assert_eq!(panel["c"][0]["p"]["detail"]["row"]["title"], "Record 1");
    app.on_msg(Msg::ClosePanel);
    app.on_msg(Msg::Tasks);
    let panel = app.web_tasks_panel(&board).to_json();
    assert!(panel["c"][0]["p"].get("selected").is_none());
    assert!(panel["c"][0]["p"]["finished"].as_array().unwrap().iter().all(|item| item["id"] != 1));
    let help = |web| (0..HELP_SECTIONS).map(|section| keys_panel(String::new(), String::new(), web, section).to_json().to_string()).collect::<String>();
    assert!(help(true).contains("Esc closes the story, then the Tape."));
    assert!(!help(true).contains("Select a member's name to open its stream."));
    assert!(help(false).contains("Select a member's name to open its stream."));
}

#[test]
fn web_tape_reopens_yesterdays_task_and_updates_an_unclaimed_child() {
    let mut app = super::super::super::tests::app();
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let session = crate::store::Session::new(db.clone()).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let midnight = now - HOUR;
    let old = stoolap::Value::Timestamp(chrono::DateTime::from_timestamp_millis(midnight - HOUR).unwrap());
    for id in [7_i64, 8] {
        session.add_task(id, "Report", "ann", None, None).unwrap();
        db.execute("UPDATE tasks SET owner='ann', status=$1 WHERE id=$2", (if id == 7 { "done" } else { "claimed" }, id)).unwrap();
        db.execute("INSERT INTO messages (id, author, kind, body, at, task, actor) VALUES ($1, 'collab', 'claim', '', $2, $1, 'ann')", (id, old.clone()))
            .unwrap();
    }
    db.execute("INSERT INTO messages (id, author, kind, body, at, task, step, actor) VALUES (9, 'collab', 'merge', '', $1, 7, 'merge.ok', 'ann')", (old,))
        .unwrap();
    app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(session).unwrap());
    app.surface.web_tape.set_midnight(midnight);
    let rows = |app: &App| app.web_tape_history(now).to_json()["c"].as_array().unwrap().clone();
    let base = rows(&app);
    assert_eq!(base.len(), 1);
    assert_eq!(base[0]["p"]["detail"]["hasParts"], false);

    app.hub.write(|s| s.add_task(11, "Waiting child", "ann", Some(8), None)).unwrap();
    app.hub.post_about(SYSTEM, "task", "@ann added task 11", &About::of("ann", Some(11), None)).unwrap();
    let child_delta = rows(&app);
    assert_eq!(child_delta.len(), 1);
    assert_eq!(child_delta[0]["p"]["detail"]["hasParts"], true);
    assert_eq!(app.surface.web_tape.day.borrow().tasks[&11].parent, Some(8));

    app.hub.post_about(SYSTEM, "done", "@ann delivered task 7 again", &About::of("ann", Some(7), Some("done.check"))).unwrap();
    let reopened = rows(&app);
    let expected_start = midnight - HOUR;
    assert_eq!(reopened.len(), 2);
    assert_eq!(reopened[0]["p"]["detail"]["from"], expected_start);
    assert!(reopened[0]["p"]["detail"].get("to").is_none());
    app.surface.web_tape.clear_range();
    app.surface.web_tape.set_midnight(midnight);
    assert_eq!(rows(&app), reopened);
    assert_eq!(app.surface.web_tape.day.borrow().tasks[&11].parent, Some(8));

    for (kind, step) in [("check", "check.pass"), ("review", "review.approve"), ("merge", "merge.ok")] {
        app.hub.post_about(SYSTEM, kind, "Second delivery", &About::of("ann", Some(7), Some(step))).unwrap();
    }
    let closed = rows(&app);
    assert_eq!(closed[0]["p"]["detail"]["outcome"], "merged");
    assert!(closed[0]["p"]["detail"]["to"].as_i64().unwrap() >= now);
    app.surface.web_tape.clear_range();
    app.surface.web_tape.set_midnight(midnight);
    assert_eq!(rows(&app), closed);
}

#[test]
fn web_tape_updates_only_its_own_history_after_a_notice() {
    let mut app = super::super::super::tests::app();
    app.hub.write(|s| s.add_task(7, "Report", "ann", None, None)).unwrap();
    app.hub.post_about(SYSTEM, "claim", "@ann claimed task 7", &About::of("ann", Some(7), None)).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let tern = app.tape().to_json();
    assert_eq!(app.surface.web_tape.day.borrow().through, None);
    app.surface.browser = true;
    app.tape = true;
    drop(app.view()); // Validate the history node in the Web frame's registry.
    let read = |app: &App| app.web_tape_history(now).to_json();
    let first = read(&app);
    let start = first["p"]["start"].as_i64().unwrap();
    assert!((now - 24 * HOUR..now - 24 * HOUR + 1_000).contains(&start));
    assert_eq!(first["c"][0]["p"]["detail"]["title"], "Report");
    assert!(first["p"].get("detail").is_none());
    assert_eq!(read(&app), first);
    app.on_msg(Msg::TapeStory(7));
    assert_eq!(read(&app)["p"]["detail"]["stages"][0]["count"], 1);
    app.hub.post_about(SYSTEM, "drop", "@ann dropped task 7", &About::of("ann", Some(7), Some("drop.drop"))).unwrap();
    let second = read(&app);
    assert_eq!(second["c"][0]["p"]["detail"]["outcome"], "dropped");
    assert_eq!(second["p"]["detail"]["stages"][0]["count"], 1);
    assert_eq!(read(&app), second);
    assert!(!tern.to_string().contains("history"));
}

#[test]
fn web_tape_checks_browser_midnight_and_resets_on_day_change() {
    let now = chrono::Utc::now().timestamp_millis();
    assert_eq!(valid_midnight(now - 25 * HOUR, now), Some(now - 25 * HOUR));
    assert_eq!(valid_midnight(now - 30 * HOUR, now), None);
    assert_eq!(valid_midnight(now + 1, now), None);
    let mut history = History::default();
    assert_eq!(history.midnight, None);
    history.set_midnight(now - HOUR);
    assert_eq!(history.midnight, Some(now - HOUR));
    history.day.get_mut().through = Some(7);
    history.set_midnight(now - HOUR);
    assert_eq!(history.day.get_mut().through, Some(7));
    history.set_midnight(now - 30 * HOUR);
    assert_eq!(history.midnight, None);
    assert_eq!(history.day.get_mut().through, None);
}

#[test]
fn web_tape_folds_returns_and_terminal_events_into_one_task() {
    let mut day = Day::default();
    let mut event = |task, at, kind: &str, step: &str, actor: &str, no_commit| {
        day.fold(TapeNotice {
            task,
            at,
            kind: kind.into(),
            step: step.into(),
            actor: actor.into(),
            no_commit,
            reviewer: String::new(),
            title: "Report".into(),
            parent: None,
            has_parts: false,
            body: "Verdict\n- checked: tests\n- First finding\n- Other finding".into(),
        })
    };
    event(1, 10, "claim", "", "ann", false);
    event(1, 20, "done", "done.check", "ann", false);
    event(1, 30, "check", "check.back", "ann", false);
    event(1, 40, "done", "done.review", "ann", false);
    event(1, 50, "review", "review.back", "bob", false);
    event(1, 70, "done", "done.review", "ann", false);
    event(1, 80, "review", "review.approve", "bob", false);
    event(4, 65, "claim", "", "ann", false);
    event(4, 70, "done", "done.review", "ann", false);
    event(5, 60, "claim", "", "ann", false);
    event(5, 75, "drop", "drop.reopen", "robin", false);
    event(4, 80, "review", "review.approve", "bob", false);
    event(1, 85, "check", "check.carry", "ann", false);
    event(1, 90, "merge", "merge.ok", "ann", false);
    event(2, 20, "claim", "", "bob", true);
    event(2, 30, "done", "done.review", "bob", true);
    event(2, 40, "review", "review.approve", "ann", true);
    event(3, 20, "claim", "", "ann", false);
    event(3, 30, "drop", "drop.drop", "ann", false);
    let a = &day.tasks[&1];
    assert_eq!((a.start, a.end, a.outcome), (Some(10), Some(90), Some("merged")));
    assert_eq!(a.stages.each_ref().map(|s| (s.count, s.millis)), [(3, 40), (1, 10), (2, 20), (1, 10)]);
    assert_eq!(
        a.periods.iter().map(|p| (p.from, p.to, p.result)).collect::<Vec<_>>(),
        [
            (10, Some(20), None),
            (20, Some(30), Some("check-back")),
            (30, Some(40), None),
            (40, Some(50), Some("review-back")),
            (50, Some(70), None),
            (70, Some(80), Some("approved")),
            (80, Some(90), Some("merged")),
        ],
    );
    assert!(a.marks.iter().any(|m| m.at == 30 && m.kind == "check-back"));
    assert!(a.marks.iter().any(|m| m.at == 50 && m.actor == "bob" && m.kind == "review-back" && m.finding == "First finding"));
    assert_eq!(day.tasks[&2].outcome, Some("approved"));
    assert_eq!(day.tasks[&3].outcome, Some("dropped"));
    assert_eq!((day.tasks[&4].end, day.tasks[&4].outcome), (Some(90), Some("merged")));
    assert_eq!(day.tasks[&5].periods[0].actor, "ann");
    assert_eq!(day.tasks[&5].periods[0].to, Some(75));
}
