use super::*;

#[test]
fn the_tasks_sheet_delegates_plan_approval_for_each_root_task() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    let mut t = String::new();
    let parser = app.hub.add_task("Parser", "robin", None, &[], i64::MAX, &mut t).unwrap().unwrap();
    app.hub.add_task("Lexer", "robin", Some(parser), &[], i64::MAX, &mut t).unwrap();
    let docs = app.hub.add_task("Docs", "robin", None, &[], i64::MAX, &mut t).unwrap().unwrap();
    // a scheduled task is not on the board yet: no row
    app.hub.add_task_due("Later", "robin", None, &[], i64::MAX, Some((4_000_000_000, None)), None, &mut t).unwrap();
    // each root's row: its title, then the label and the buttons' text
    let rows = |app: &App| -> Vec<String> {
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        app.checklist(&board, "full");
        let Some(plans) = app.plan_approval(&board) else { return Vec::new() };
        let plans = plans.to_json();
        plans["c"].as_array().unwrap().iter().map(|r| r.to_string()).collect()
    };
    let has = |row: &String, s: &str| row.contains(&format!(r#""{s}""#));
    let shown = rows(&app);
    // the head, then the roots as the checklist orders them: a part is no row
    assert_eq!(shown.len(), 3, "{shown:?}");
    assert!(has(&shown[1], &format!("task {parser} · Parser")) && has(&shown[2], &format!("task {docs} · Docs")), "{shown:?}");
    assert!(shown.iter().skip(1).all(|r| has(r, "Delegate") && !has(r, "Revoke")), "{shown:?}");
    let posted = |app: &mut App| rx.try_iter().for_each(|p| app.posted(p));
    posted(&mut app);
    // the button takes the command's path, which reads the roots again:
    // the board kept is the same
    let _ = rows(&app);
    app.on_msg(Msg::PlanDelegation(parser, false));
    posted(&mut app);
    let shown = rows(&app);
    assert!(has(&shown[1], "members approve plans") && has(&shown[1], "Revoke") && !has(&shown[1], "Delegate"), "{shown:?}");
    assert!(has(&shown[2], "Delegate"), "{shown:?}");
    // the command and the button are one path: revoked, the row offers it again
    app.submit(&format!("/plan-delegate {parser} revoke"));
    posted(&mut app);
    let shown = rows(&app);
    assert!(has(&shown[1], "Delegate") && !has(&shown[1], "Revoke"), "{shown:?}");
    // a second revoke is refused, as the command's
    app.on_msg(Msg::PlanDelegation(parser, true));
    assert!(app.entries.last().is_some_and(|e| e.text.contains(&format!("Task {parser} has no delegation to revoke."))));
    // a group of one: the command's reason where the buttons would be
    app.agents[1].removed = true;
    let shown = rows(&app);
    assert!(has(&shown[1], super::super::super::commands::ONE_MEMBER) && shown.iter().skip(2).all(|r| !has(r, "Delegate")), "{shown:?}");
    app.agents[1].removed = false;
    // a read that fails shows no button, as either may be wrong, and is not
    // kept: with the store mended, the same board reads the grant
    app.on_msg(Msg::PlanDelegation(docs, false));
    app.hub.write(|s| s.exec("ALTER TABLE tasks RENAME COLUMN plan_delegate_through TO hidden_through")).unwrap();
    let shown = rows(&app);
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(shown[1].contains("Could not read plan approval") && shown.iter().all(|r| !has(r, "Revoke") && !has(r, "Delegate")), "{shown:?}");
    app.hub.write(|s| s.exec("ALTER TABLE tasks RENAME COLUMN hidden_through TO plan_delegate_through")).unwrap();
    let shown = rows(&app);
    assert!(has(&shown[2], "Revoke") && has(&shown[1], "Delegate"), "{shown:?}");
    assert_eq!(button(&Msg::PlanDelegation(1, false)).as_deref(), Some("/plan-delegate"));
}
#[test]
fn the_board_lists_the_last_tasks_done_under_finished() {
    // A task done alone left the board, and no panel showed it
    let app = App::offline(&["alice"]);
    let mut t = String::new();
    app.hub.add_task("Lexer: the EOF case", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the panel", "robin", Some(2), &[], i64::MAX, &mut t).unwrap();
    for id in [1, 3] {
        app.hub.write(|s| s.claim(id, "alice", &mut t)).unwrap();
        app.hub.write(|s| s.done(id, "alice", Some("n"), None, &mut t)).unwrap();
    }
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    // a member's read is as it was: only the open task
    assert!(!board.contains("Lexer") && board.contains("Docs"), "{board}");
    let phases = app.board_phases(&board).unwrap();
    let titles: Vec<&str> = phases.as_array().unwrap().iter().map(|p| p["title"].as_str().unwrap()).collect();
    // a part done stays under its task; only the one done alone is finished
    assert_eq!(titles, ["task 2 · open · Docs", "finished"]);
    assert_eq!(phases[1]["items"], serde_json::json!([{ "id": "1", "text": "1 · Lexer: the EOF case", "status": "done", "note": "@alice" }]));
    assert_eq!(app.open_task_rows(&board), 0, "an open parent with all parts done stays a heading");
    // with nothing open, the finished ones still show
    assert_eq!(app.board_phases("").unwrap()[0]["title"], "finished");
}

#[test]
fn task_groups_show_open_parts_before_closed_parts() {
    let mut app = TerminalApp::offline(&["alice", "bob"]);
    app.hub.write(|s| {
        let mut text = String::new();
        s.add_task(1, "Parser", "robin", None, None).unwrap();
        s.add_task(2, "Check input", "robin", Some(1), None).unwrap();
        s.add_task_due(3, "Check corner cases", "robin", Some(1), None, Some((2_000_000_000, Some("bob"))), None).unwrap();
        s.add_task(4, "Validate the grammar", "robin", Some(1), None).unwrap();
        s.add_task(5, "Try the old grammar", "robin", Some(1), None).unwrap();
        s.add_task(6, "Review the error messages", "robin", Some(1), None).unwrap();
        s.claim(4, "alice", &mut text).unwrap();
        s.drop_task(5, "robin", "No longer needed", &mut text).unwrap();
        s.claim(6, "alice", &mut text).unwrap();
        s.done(6, "alice", None, Some("bob"), &mut text).unwrap();
        for id in 7..=20 {
            s.add_task(id, &format!("Check fixture {}", id - 6), "robin", Some(1), None).unwrap();
            s.claim(id, "alice", &mut text).unwrap();
            s.done(id, "alice", None, None, &mut text).unwrap();
        }
    });
    app.panel = Some((Panel::Tasks, 0));

    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    let phases = app.board_phases(&board).unwrap();
    assert_eq!(phases.as_array().unwrap().len(), 1, "{phases}");
    let items = phases[0]["items"].as_array().unwrap();
    let ids: Vec<_> = items.iter().map(|item| number(&item["id"]).unwrap()).collect();
    assert_eq!(ids, [6, 4, 3, 2, 20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 5]);
    assert_eq!(items[0]["note"], "@alice, in review by @bob");
    assert_eq!(items[1]["note"], "@alice");
    assert!(items[2]["note"].as_str().unwrap().starts_with("scheduled for "));
    assert_eq!(items[3]["status"], "pending");
    assert_eq!(items[18]["status"], "dropped");
    assert_eq!(app.open_task_rows(&board), 4, "the scheduled part counts, but the heading and settled parts do not");

    for mode in ["full", "hud"] {
        assert_eq!(app.checklist(&board, mode).unwrap().props()["phases"], phases);
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::super::buffer_text(term.backend().buffer(), false);
    assert!(text.contains("14/19 done"), "{text}");
    assert!(text.find("Check input").unwrap() < text.find("Check fixture 14").unwrap(), "{text}");
    let plans = app.plan_approval(&board).unwrap().to_json().to_string();
    assert!(plans.contains("task 1 · Parser") && !plans.contains("Check corner cases"), "{plans}");
}

fn task_wait_scene() -> (App, i64) {
    let mut app = App::offline(&["alice", "bob"]);
    app.opts.human = "robin".into();
    app.hub.set_person("robin");
    let question = "@robin Should the new task view show the project check below the title?";
    let post = app.hub.post("alice", "question", question).unwrap();
    let i = app.entry("alice", None, Kind::Post { to_me: true }, format!("[question] {question}"), question.into());
    app.entries[i].post = post;
    app.hub.write(|s| {
        use crate::store::TaskWait;
        s.add_task(1, "Add the project check", "alice", None, None).unwrap();
        s.add_task(2, "Update the task view", "alice", None, None).unwrap();
        s.add_task(3, "Finish the task delivery", "bob", None, None).unwrap();
        s.claim(2, "alice", &mut String::new()).unwrap();
        s.claim(3, "bob", &mut String::new()).unwrap();
        s.set_task_wait(1, TaskWait::Reply(post)).unwrap();
        s.set_task_wait(2, TaskWait::Task(3)).unwrap();
    });
    app.panel = Some((Panel::Tasks, 0));
    (app, post)
}

fn held_task_wait_scene() -> (App, i64) {
    let (mut app, question) = task_wait_scene();
    app.sync_roster();
    app.hub.write(|s| s.set_task_wait(1, crate::store::TaskWait::HeldReply { question, reply: None })).unwrap();
    assert!(app.open_task_question(1, question));
    app.submit_text("Not yet. Wait for the merge.", true);
    let Some(crate::store::TaskWait::HeldReply { reply: Some(reply), .. }) = app.hub.read(|s| s.task_wait(1)).unwrap() else {
        panic!("expected the held reply")
    };
    app.panel = Some((Panel::Tasks, 0));
    (app, reply)
}

fn pr_wait_scene(pr_mode: bool) -> App {
    use crate::platform::paths::MainFlow;
    use crate::runtime::hub::Hub;
    use crate::store::{PrObservation, Session, TaskWait};
    use std::sync::Arc;
    let mut app = App::offline(&["alice", "bob"]);
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let flow = if pr_mode { MainFlow::Pr } else { MainFlow::Local };
    app.hub = Arc::new(Hub::with_main_flow(Session::new(db).unwrap(), flow).unwrap());
    app.hub.set_person("robin");
    app.panel = Some((Panel::Tasks, 0));
    let approved = "abc1234".to_owned() + &"a".repeat(33);
    let merged = "def5678".to_owned() + &"b".repeat(33);
    for (task, pr, title, observed) in [
        (4, 71, "Check the release notes", PrObservation::Open),
        (5, 72, "Update the packaged example", PrObservation::Closed),
        (6, 73, "Publish the reader guide", PrObservation::Different(&merged)),
    ] {
        let base = task - 3;
        let base = app.hub.write(|s| {
            s.add_task(base, "Deliver the PR", "alice", None, None).unwrap();
            s.claim(base, "alice", &mut String::new()).unwrap();
            s.done_delivery(base, "alice", None, None, false, Some(&approved), None, Some(pr), None, false, false, &mut String::new()).unwrap();
            s.add_task(task, title, "bob", None, None).unwrap();
            s.set_task_wait(task, TaskWait::Task(base)).unwrap();
            s.wait_target(base).unwrap().unwrap()
        });
        app.hub.observe_pr_wait(&base, observed, &|| false).unwrap();
    }
    app
}

const PR_WAIT_LABELS: [&str; 3] = ["waits for PR #71 to merge", "PR #72 closed without a merge", "PR #73 merged a different commit"];

#[test]
fn pr_wait_states_are_projected_on_all_boards_and_refresh_on_reopen() {
    let mut app = TerminalApp::new(pr_wait_scene(true));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 32)).unwrap();
    terminal.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::super::buffer_text(terminal.backend().buffer(), false);
    app.tern = true;
    let tern = format!("{:?}", app.view());
    app.surface.browser = true;
    let props = |app: &App| {
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        app.web_tasks_panel(&board).to_json()["c"][0]["p"].clone()
    };
    let list = props(&app);
    for (i, label) in PR_WAIT_LABELS.iter().enumerate() {
        assert!(terminal.contains(label), "{terminal}");
        assert!(tern.contains(label), "{tern}");
        let row = list["rows"].as_array().unwrap().iter().find(|r| r["id"] == i + 4).unwrap();
        assert_eq!(row["prWait"], *label);
        assert_eq!(row["needsYou"], false);
    }
    app.on_msg(Msg::WebTask(web_tasks::Action::Detail(5)));
    let closed = &props(&app)["detail"]["prWait"];
    assert_eq!(closed["release"], true);
    assert!(closed["url"].is_null() && closed["commits"].is_null());
    app.review.prs = vec![["73".into(), "alice".into(), "https://github.com/fixture/project/pull/73".into(), String::new()]];
    app.on_msg(Msg::WebTask(web_tasks::Action::Detail(6)));
    let detail = &props(&app)["detail"];
    assert_eq!(detail["prWait"]["commits"], serde_json::json!(["abc1234", "def5678"]));
    assert_eq!(detail["prWait"]["release"], true);
    assert_eq!(detail["prWait"]["url"], "https://github.com/fixture/project/pull/73");
    assert!(detail["history"].as_array().unwrap().iter().any(|row| row["step"] == "task.wait.pr"));
    let target = app.hub.read(|s| s.wait_target(3)).unwrap().unwrap();
    app.hub.observe_pr_wait(&target, crate::store::PrObservation::Open, &|| false).unwrap();
    let detail = &props(&app)["detail"];
    assert_eq!(detail["row"]["prWait"], "waits for PR #73 to merge");
    assert_eq!(detail["prWait"]["release"], false);

    let local = pr_wait_scene(false);
    let before = serde_json::to_vec(&props(&local)).unwrap();
    let target = local.hub.read(|s| s.wait_target(1)).unwrap().unwrap();
    local.hub.observe_pr_wait(&target, crate::store::PrObservation::Closed, &|| false).unwrap();
    local.surface.web_tasks.borrow_mut().clear();
    assert_eq!(serde_json::to_vec(&props(&local)).unwrap(), before);
    assert!(props(&local)["rows"].as_array().unwrap().iter().all(|row| row.get("prWait").is_none()));
}

#[test]
#[ignore = "capture PR waits in a terminal or Tern pane"]
fn pr_wait_fixture() {
    let mut app = TerminalApp::new(pr_wait_scene(true));
    if std::env::var_os("COLLAB_PR_WAIT_TERMINAL").is_some() {
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(15));
    } else {
        let session = connect().expect("run in a Tern pane");
        let (_tx, rx) = std::sync::mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
    }
}

#[test]
fn answered_task_waits_show_the_reply_and_author_on_all_boards() {
    let (app, reply) = held_task_wait_scene();
    let mut app = TerminalApp::new(app);
    let note = format!("Reply #{reply} received; waits for @alice to release");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 32)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = super::super::super::buffer_text(term.backend().buffer(), false);
    assert!(terminal.contains(&note), "{terminal}");
    app.tern = true;
    let tern = format!("{:?}", app.view());
    assert!(tern.contains(&note) && !tern.contains("Open question"), "{tern}");
    app.surface.browser = true;
    let props = |app: &App| {
        let mut board = String::new();
        app.hub.board(&mut board).unwrap();
        app.web_tasks_panel(&board).to_json()["c"][0]["p"].clone()
    };
    let panel = props(&app);
    let row = panel["rows"].as_array().unwrap().iter().find(|r| r["id"] == 1).unwrap();
    assert_eq!(row["heldReply"], reply);
    assert_eq!(row["releaseBy"], "alice");
    assert_eq!(row["needsYou"], false);
    assert!(row["question"].is_null());
    app.on_msg(Msg::WebTask(web_tasks::Action::Detail(1)));
    assert!(!props(&app)["detail"]["actions"].as_array().unwrap().iter().any(|a| a == "assign"));
    app.agents[0].removed = true;
    app.sync_roster();
    assert!(props(&app)["detail"]["row"].get("releaseBy").is_none());
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("Reply #{reply} received; waits for the user to release")), "{board}");
}

#[test]
#[ignore = "capture the answered wait in a Tern pane"]
fn held_task_wait_fixture() {
    let (app, _) = held_task_wait_scene();
    let mut app = TerminalApp::new(app);
    if std::env::var_os("COLLAB_TASK_WAIT_TERMINAL").is_some() {
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(15));
    } else {
        let session = connect().expect("run in a Tern pane");
        let (_tx, rx) = std::sync::mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
    }
}

#[test]
fn task_waits_show_on_both_boards_and_disappear_only_for_the_right_reply() {
    let (app, question) = task_wait_scene();
    let mut app = TerminalApp::new(app);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::super::buffer_text(term.backend().buffer(), false);
    assert!(text.contains("Waiting for robin’s answer"), "{text}");
    assert!(text.contains("Waiting for task 3 to merge"), "{text}");
    app.tern = true;
    let board = format!("{:?}", app.view());
    assert!(board.contains("Open question") && board.contains("Waiting for task 3 to merge"), "{board}");
    app.on_msg(Msg::OpenTaskQuestion(1, question));
    assert_eq!(app.replying().map(|e| e.post), Some(question));
    app.submit_text("Please move it down", true);
    assert_eq!(app.hub.read(|s| s.task_wait(1)).unwrap(), None);
    assert!(app.hub.read(|s| s.task_wait(2)).unwrap().is_some());
    assert!(!app.open_task_question(1, question));
}

#[test]
fn task_waits_answer_the_old_question_from_both_inboxes() {
    for tern in [false, true] {
        let (mut app, question) = task_wait_scene();
        app.tern = tern;
        let later = format!("re://{question} @robin Another detail about the layout");
        let posted = app.hub.post("alice", "finding", &later).unwrap();
        let i = app.entry("alice", None, Kind::Post { to_me: true }, format!("[finding] {later}"), later);
        app.entries[i].post = posted;
        app.submit(&format!("@alice re://{posted} Noted"));
        assert!(app.hub.read(|s| s.task_wait(1)).unwrap().is_some());
        app.panel = Some((Panel::Inbox, 0));
        // one row for the conversation: the question it waits on
        let rows = app.inbox();
        assert_eq!(app.entries[rows[0].0].post, question);
        assert!(rows.iter().all(|r| r.0 != i));
        if tern {
            app.on_msg(Msg::Entry(app.entries[i].serial, EntryAction::Read));
        } else {
            app.key(KeyCode::Enter.into());
        }
        assert_eq!(app.replying().map(|e| e.post), Some(question));
        app.submit_text("Please move the check down.", true);
        assert!(app.hub.read(|s| s.task_wait(1)).unwrap().is_none());
    }
}

#[test]
#[ignore = "capture in Tern or a terminal"]
fn task_wait_fixture() {
    let (app, question) = task_wait_scene();
    let mut app = TerminalApp::new(app);
    if std::env::var_os("COLLAB_WAIT_TERM").is_some() {
        crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen).unwrap();
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(12));
        crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen).unwrap();
        return;
    }
    app.tern = true;
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Task waits").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    app.surface.cols = session.caps().cols;
    if std::env::var_os("COLLAB_WAIT_QUESTION").is_some() {
        assert!(app.open_task_question(1, question));
    }
    session.render(sf, app.view()).unwrap();
    while let Ok(Some(event)) = session.next(Some(Duration::from_secs(12))) {
        if let Input::Msg(msg, _) = event {
            app.on_msg(msg);
        }
        app.surface.cols = session.caps().cols;
        session.render(sf, app.view()).unwrap();
    }
}

#[test]
fn the_board_pill_shows_only_while_a_task_waits() {
    // With every task done, the pill over the composer said "All done 10/10"
    let mut app = App::offline(&["alice"]);
    app.panel = None;
    let pill = |app: &App| app.view().regions()[1].unwrap().to_json().to_string().contains("omp.hud.todo");
    let mut t = String::new();
    app.hub.add_task("Lexer", "robin", None, &[], i64::MAX, &mut t).unwrap();
    assert!(pill(&app));
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    // held, it still waits
    assert!(pill(&app));
    app.hub.write(|s| s.done(1, "alice", Some("n"), None, &mut t)).unwrap();
    assert!(!pill(&app));
    // the full list keeps the finished one
    assert_eq!(app.board_phases("").unwrap()[0]["title"], "finished");
    // a scheduled task waits too
    let due = chrono::Utc::now().timestamp() + 3600;
    app.hub.add_task_due("Later", "robin", None, &[], i64::MAX, Some((due, None)), None, &mut t).unwrap();
    assert!(pill(&app));
}

#[test]
fn a_task_s_cost_is_said_to_the_cent() {
    let m = |unit: &str, values: &[f64]| crate::store::Measured {
        task: 1,
        name: "cost".into(),
        first: values[0],
        last: values[values.len() - 1],
        unit: unit.into(),
        n: values.len() as i64,
        values: values.to_vec(),
        paid: None,
    };
    // "cost 1.4029721999999936 $"
    assert_eq!(measure(&m("$", &[1.4029721999999936])), "cost $1.40");
    assert_eq!(measure(&m("$", &[0.5, 1.4029721999999936])), "cost $0.50 → $1.40 (2)");
    assert_eq!(measure(&m("ms", &[12.5, 7.25])), "cost 12.5 → 7.25 ms (2)");
}

/// The Tasks sheet with root tasks and working buttons, for
/// tests/tern-plan-delegation.sh: Tern's shot cannot press Ctrl+T.
/// PLANS_ALONE=1: a group of one.
/// PLANS_LAYOUT=1: a delegated root and two long titles for layout shots.
#[test]
#[ignore = "run in a Tern pane"]
fn plan_delegation_fixture() {
    let mut app = App::offline(&["ann", "bob"]);
    app.hub.set_person("robin");
    let mut t = String::new();
    app.hub.add_task("Parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Lexer: tokens and spans", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the merge flow, with the review and the restart after it", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(2, "ann", &mut t)).unwrap();
    if std::env::var_os("PLANS_LAYOUT").is_some() {
        app.hub.add_task("Windows doğrulaması: çıktı, çalışma ağacı ve bağımsız plan incelemesi", "robin", None, &[], i64::MAX, &mut t).unwrap();
        app.change_plan_delegation(1, false);
    }
    if std::env::var_os("PLANS_ALONE").is_some() {
        app.agents[1].removed = true;
    }
    if std::env::var_os("PLANS_UNREAD").is_some() {
        app.hub.write(|s| s.exec("ALTER TABLE tasks RENAME COLUMN plan_delegate_through TO hidden_through")).unwrap();
    }
    app.panel = Some((Panel::Tasks, 0));
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

/// The board pill over the composer, for a shot: every task done
/// draws none; BOARD_OPEN=1 adds an open task, which draws it.
#[test]
#[ignore = "run in a Tern pane"]
fn board_pill_fixture() {
    let mut app = App::offline(&["ann", "bob"]);
    let mut t = String::new();
    for (id, title) in [(1, "Lexer: tokens and spans"), (2, "Docs: the merge flow")] {
        app.hub.add_task(title, "robin", None, &[], i64::MAX, &mut t).unwrap();
        app.hub.write(|s| s.claim(id, "ann", &mut t)).unwrap();
        app.hub.write(|s| s.done(id, "ann", Some("n"), None, &mut t)).unwrap();
    }
    if std::env::var_os("BOARD_OPEN").is_some() {
        app.hub.add_task("Parser: the EOF case", "robin", None, &[], i64::MAX, &mut t).unwrap();
    }
    app.panel = None;
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}
