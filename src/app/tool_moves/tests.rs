use std::path::PathBuf;

use super::*;

const OLD: &str = "earlier instructions\ncollab tool set: ask";
const SUMMARY: &str = "The last step was to review the report.";

fn fixture() -> (App, String, PathBuf) {
    let mut app = App::offline(&["ann"]);
    let root = &app.paths.root;
    let config = root.join("config");
    std::fs::create_dir_all(app.paths.data.join("env")).unwrap();
    std::fs::write(app.paths.data.join("env/ann"), format!("CLAUDE_CONFIG_DIR={}\n", config.display())).unwrap();
    let prompt = prompt_file(&app.paths, "ann");
    std::fs::create_dir_all(prompt.parent().unwrap()).unwrap();
    std::fs::write(prompt, OLD).unwrap();
    let id = FirstTurn::generate().unwrap().session_id().to_owned();
    let path = FirstTurn::transcript(&app.paths, "ann", root, &id).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{\"type\":\"thinking\",\"text\":\"old private data\"}\n").unwrap();
    app.agents[0].session = Some(id.clone());
    app.hub.write(|s| s.save_session("ann", &id, None)).unwrap();
    (app, id, path)
}

fn pending(app: &App) -> Option<ToolMove> {
    app.hub.read(|s| s.pending_tool_move("ann")).unwrap()
}

fn open_store(dsn: &str) -> Arc<Hub> {
    let db = stoolap::Database::open(dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    Arc::new(Hub::new(crate::store::Session::new(db).unwrap()).unwrap())
}

#[cfg(unix)]
fn fake(app: &mut App, transcript: &Path, no_summary: bool) -> (PathBuf, mpsc::Receiver<(usize, AgentEvent)>) {
    use std::os::unix::fs::PermissionsExt;

    let root = &app.paths.root;
    let input = root.join("input.jsonl");
    let executable = root.join("claude");
    let env = app.paths.data.join("env/ann");
    let config = std::fs::read_to_string(&env).unwrap();
    std::fs::write(
        env,
        format!("{config}FAKE_DIR={}\nFAKE_INPUT={}\nFAKE_NO_SUMMARY={}\n", transcript.parent().unwrap().display(), input.display(), no_summary),
    )
    .unwrap();
    std::fs::write(&executable, include_str!("fake-claude.sh")).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    harness::claude::FAKE_EXECUTABLE.with(|cell| cell.set(executable).unwrap());
    let (tx, rx) = mpsc::channel();
    app.delivery.agent_tx = tx;
    (input, rx)
}

#[cfg(unix)]
fn until(app: &mut App, rx: &mpsc::Receiver<(usize, AgentEvent)>, ready: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready(app) {
        let (i, event) = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|e| panic!("Claude test did not reach the expected state in five seconds: {e}"));
        app.agent_event(i, event);
    }
}

#[cfg(unix)]
fn inputs(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[cfg(unix)]
#[test]
fn tool_move_uses_the_current_tools_and_the_queued_wake_once() {
    let (mut app, old, old_path) = fixture();
    let (input, rx) = fake(&mut app, &old_path, false);
    app.tell(0, 0, "Finish the report.".into());
    until(&mut app, &rx, |app| app.awaiting_tool_summary(0));
    assert!(app.agents[0].prompt_stale, "the fake old prompt is also stale");
    app.tell(0, 0, "Next, check the totals.".into());
    until(&mut app, &rx, |app| app.agents[0].session.as_ref().is_some_and(|s| s != &old) && app.agents[0].status == Status::Idle);

    let rows = inputs(&input);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0]["tools"]["mcpServers"]["collab"]["args"][4], "--ask");
    assert!(rows[1]["wire"]["message"]["content"].as_str().unwrap().starts_with("/compact "));
    let next = &rows[2];
    let newest = format!("--{}", crate::runtime::mcp::Query::newest().name());
    assert_eq!(next["tools"]["mcpServers"]["collab"]["args"][4], newest);
    let body = next["wire"]["message"]["content"].as_str().unwrap();
    assert!(body.starts_with(&format!("{FIRST}\nPrevious transcript: {}\n\n{SUMMARY}\n\n", old_path.display())), "{body}");
    assert_eq!(body.matches("Next, check the totals.").count(), 1);
    assert!(!body.contains("fake-pointer") && !body.contains("old private data"));
    assert_eq!(next["resume"], "");
    assert!(pending(&app).is_none() && !app.wants_tool_summary(0));
    assert_eq!(
        app.entries.iter().filter(|e| e.topic == "member notice" && e.text == "@ann moved to a new conversation for new tools and kept its summary.").count(),
        1
    );
    assert_eq!(std::fs::read_to_string(old_path).unwrap(), "{\"type\":\"thinking\",\"text\":\"old private data\"}\n");
}

#[cfg(unix)]
#[test]
fn tool_move_missing_summary_retries_only_at_two_work_boundaries() {
    let (mut app, old, old_path) = fixture();
    let (input, rx) = fake(&mut app, &old_path, true);
    for _ in 0..3 {
        app.tell(0, 0, "Work in the old conversation.".into());
        until(&mut app, &rx, |app| app.agents[0].status == Status::Idle);
        assert_eq!(app.agents[0].session.as_deref(), Some(old.as_str()));
        assert!(pending(&app).is_none());
    }
    let rows = inputs(&input);
    assert_eq!(rows.len(), 5);
    assert_eq!(rows.iter().filter(|r| r["wire"]["message"]["content"].as_str().unwrap().starts_with("/compact ")).count(), 2);
    assert_eq!(app.entries.iter().filter(|e| e.text.contains("Use /clear @ann")).count(), 1);
}

#[cfg(unix)]
#[test]
fn tool_move_ignores_compaction_inside_a_task_until_the_next_free_boundary() {
    let (mut app, old, old_path) = fixture();
    let (input, rx) = fake(&mut app, &old_path, false);
    app.hub.write(|s| s.add_task(1, "Held", "robin", None, None)).unwrap();
    app.hub.write(|s| s.claim(1, "ann", &mut String::new())).unwrap();
    app.tell(0, 0, "Check the report while the task is held.".into());
    until(&mut app, &rx, |app| app.agents[0].status == Status::Idle);
    assert_eq!(inputs(&input).len(), 1);
    app.agents[0].compact().unwrap();
    until(&mut app, &rx, |app| app.agents[0].status == Status::Idle);
    assert!(pending(&app).is_none());
    assert_eq!(app.agents[0].session.as_deref(), Some(old.as_str()));
    let before = inputs(&input).len();
    app.hub.write(|s| s.release("ann", &mut Vec::new())).unwrap();
    app.tell(0, 0, "The task is no longer held.".into());
    until(&mut app, &rx, |app| app.queue_for_tool_move(0));
    assert!(pending(&app).is_some());
    assert_eq!(inputs(&input).len(), before + 2);
}

#[cfg(unix)]
#[test]
fn tool_move_pending_summary_survives_restart_and_is_sent_on_the_next_wake() {
    let (mut app, old, old_path) = fixture();
    app.hub = open_store(&app.paths.dsn);
    app.hub.write(|s| s.save_session("ann", &old, None)).unwrap();
    let (input, rx) = fake(&mut app, &old_path, false);
    app.tell(0, 0, "Finish the report.".into());
    until(&mut app, &rx, |app| app.queue_for_tool_move(0));
    let saved = pending(&app).unwrap();
    app.agents[0].kill();
    until(&mut app, &rx, |app| app.agents[0].status == Status::Exited);
    app.delivery.tool_moves = State::default();
    app.hub = App::offline(&[]).hub.clone();
    app.hub = open_store(&app.paths.dsn);
    app.recover_tool_moves();
    assert_eq!(inputs(&input).len(), 2);
    assert_eq!(pending(&app).unwrap().message, saved.message);
    app.tell(0, 0, "Read the next report.".into());
    until(&mut app, &rx, |app| app.agents[0].session.as_deref() == Some(&saved.session) && app.agents[0].status == Status::Idle);
    let rows = inputs(&input);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[2]["wire"]["uuid"], saved.message);
    assert!(rows[2]["wire"]["message"]["content"].as_str().unwrap().contains("Read the next report."));
}

#[cfg(unix)]
#[test]
fn tool_move_start_failure_returns_the_wake_and_a_later_transcript_confirms_success() {
    let (mut app, old, old_path) = fixture();
    app.agents[0].carry(&[(4.0, 0)], Some(2.0));
    let (input, rx) = fake(&mut app, &old_path, false);
    let dir = old_path.parent().unwrap();
    let fail = dir.join("fail-new");
    std::fs::write(&fail, "").unwrap();
    app.tell(0, 0, "Finish the report.".into());
    until(&mut app, &rx, |app| app.queue_for_tool_move(0));
    let (tx, _events) = mpsc::channel();
    app.tx = Some(tx);
    app.tell(0, 0, "This belongs in the old conversation on failure.".into());
    until(&mut app, &rx, |app| app.agents[0].session.as_deref() == Some(&old) && app.agents[0].joining.is_some());
    assert!(pending(&app).is_none());
    assert_eq!(app.delivery.tool_moves.failures[&0], 1);
    assert_eq!((app.agents[0].base(), app.agents[0].cost()), (2.0, 4.0));
    let started = app.agents[0].joining.unwrap();
    app.joined(0, started);
    until(&mut app, &rx, |app| app.awaiting_tool_summary(0));
    let rows = inputs(&input);
    let wake = &rows[2];
    assert_eq!(wake["resume"], old);
    assert_eq!(wake["tools"]["mcpServers"]["collab"]["args"][4], "--ask");
    assert!(wake["wire"]["message"]["content"].as_str().unwrap().starts_with("This belongs in the old conversation on failure."));

    std::fs::remove_file(fail).unwrap();
    std::fs::write(dir.join("exit-after-write"), "").unwrap();
    until(&mut app, &rx, |app| app.queue_for_tool_move(0));
    let new = pending(&app).unwrap().session;
    app.tell(0, 0, "Write the next report.".into());
    until(&mut app, &rx, |app| app.tool_move_session_pending(0) && app.agents[0].joining.is_some());
    let started = app.agents[0].joining.unwrap();
    app.joined(0, started);
    until(&mut app, &rx, |app| app.agents[0].status == Status::Exited && pending(app).is_none());
    assert_eq!(app.agents[0].session.as_deref(), Some(new.as_str()));
    assert_eq!(app.delivery.tool_moves.failures[&0], 1);
    assert!(!app.entries.iter().any(|e| e.text.contains("Use /clear @ann")));
}

#[cfg(unix)]
#[test]
fn tool_move_waits_for_a_wake_and_stop_cancels_it() {
    let (mut app, old, old_path) = fixture();
    let (input, rx) = fake(&mut app, &old_path, false);
    app.tell(0, 0, "Finish the report.".into());
    until(&mut app, &rx, |app| app.queue_for_tool_move(0));
    assert_eq!(inputs(&input).len(), 2);
    assert!(pending(&app).is_some());
    app.interrupt(&["ann".into()]);
    assert!(pending(&app).is_none());
    assert_eq!(app.agents[0].session.as_deref(), Some(old.as_str()));

    app.tell(0, 0, "Finish the totals.".into());
    until(&mut app, &rx, |app| app.queue_for_tool_move(0));
    app.tell(0, 0, "A wake before stop.".into());
    assert!(matches!(app.delivery.tool_moves.moves.get(&0), Some(Phase::Closing(_))));
    app.interrupt(&["ann".into()]);
    until(&mut app, &rx, |app| app.agents[0].status == Status::Exited);
    assert_eq!(inputs(&input).len(), 4);
    assert_eq!(app.agents[0].session.as_deref(), Some(old.as_str()));
    assert!(pending(&app).is_none());
}

#[test]
fn tool_move_checks_claims_plans_questions_jobs_and_the_trial() {
    let (mut app, _, _) = fixture();
    assert!(!app.tool_move_blocked(0));
    app.agents[0].planning = true;
    assert!(app.tool_move_blocked(0));
    app.agents[0].planning = false;
    app.agent_event(0, AgentEvent::Jobs(vec![("job".into(), "The background job.".into())]));
    assert!(app.tool_move_blocked(0));
    app.agents[0].jobs.clear();
    let env = app.paths.data.join("env/ann");
    let config = std::fs::read_to_string(&env).unwrap();
    std::fs::write(&env, format!("{config}COLLAB_TASK_CONTEXT=1\n")).unwrap();
    assert!(app.tool_move_blocked(0));
    std::fs::write(env, config).unwrap();
    app.hub.open_question("ann", &[], || false).unwrap();
    assert!(app.tool_move_blocked(0));
    app.hub.close_member_question("ann", "robin").unwrap();
    assert!(!app.tool_move_blocked(0));
    app.hub.write(|s| s.add_task(2, "Held", "robin", None, None)).unwrap();
    app.hub.write(|s| s.claim(2, "ann", &mut String::new())).unwrap();
    assert!(app.tool_move_blocked(0));
}

#[test]
fn tool_move_missing_partial_tail_counts_as_a_failed_move() {
    let (mut app, old, _) = fixture();
    app.expect_tool_summary(0);
    app.tool_summary_tail(0, None);
    assert!(app.capture_tool_summary(0, Some(SUMMARY)));
    app.end_tool_summary(0, true);
    assert!(pending(&app).is_none());
    assert_eq!(app.agents[0].session.as_deref(), Some(old.as_str()));
    assert_eq!(app.delivery.tool_moves.failures[&0], 1);
}

#[test]
fn tool_move_restart_recovers_pending_or_confirms_the_first_message_without_replay() {
    for outcome in ["pending", "writing", "delivered"] {
        let (mut app, old, _) = fixture();
        app.hub = open_store(&app.paths.dsn);
        app.hub.write(|s| s.save_session("ann", &old, None)).unwrap();
        let m = app.stage_tool_move(0, SUMMARY, Tail::Whole).unwrap().unwrap();
        if outcome != "pending" {
            let prompt = prompt_file(&app.paths, "ann");
            std::fs::write(&prompt, "new prompt").unwrap();
            assert!(app.hub.write(|s| s.writing_tool_move("ann", &m.message)).unwrap());
            if outcome == "delivered" {
                let path = FirstTurn::transcript(&app.paths, "ann", &app.agents[0].dir, &m.session).unwrap();
                let row = serde_json::json!({"type":"user", "sessionId":m.session, "uuid":m.message, "message":{"role":"user", "content":m.body}});
                std::fs::write(path, format!("{row}\n")).unwrap();
            }
        }
        app.hub = App::offline(&[]).hub.clone();
        app.hub = open_store(&app.paths.dsn);
        app.recover_tool_moves();
        let kept = app.hub.read(|s| s.saved_session("ann")).unwrap().unwrap().0;
        assert_eq!(kept, if outcome == "delivered" { &m.session } else { &old }.as_str());
        assert_eq!(pending(&app).is_some(), outcome == "pending");
        assert_eq!(app.queue_for_tool_move(0), outcome == "pending");
        assert_eq!(app.entries.iter().any(|e| e.text.contains("Cannot confirm")), outcome == "writing");
        assert_eq!(std::fs::read_to_string(prompt_file(&app.paths, "ann")).unwrap(), if outcome == "delivered" { "new prompt" } else { OLD });
    }
}
