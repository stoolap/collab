use super::*;

fn finish(app: &mut App, id: &str, result: member_types::JobResult, jobs: Vec<(String, String)>) {
    app.update_live_jobs(0, jobs.into_iter().map(|(id, label)| (id, label, None)), Some((id.into(), result)));
}

fn completed(outcome: member_types::JobOutcome, exit_code: i32, log: &str) -> member_types::JobResult {
    member_types::JobResult::Finished { outcome, exit_code: Some(exit_code), log: log.into() }
}

#[test]
fn background_outcomes_survive_only_as_long_as_needed() {
    use job_output::Readout;
    use member_types::JobOutcome::{Failed, Passed};
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    let job = |id: &str| (id.to_owned(), format!("run {id}"));
    let ongoing = vec![job("server"), job("failed"), job("stopped"), job("unknown"), job("tests")];
    let mut initial = ongoing.clone();
    initial.push(job("passed"));
    app.agent_event(0, AgentEvent::Jobs(initial));
    let since = app.agents[0].jobs[0].since;
    finish(&mut app, "passed", completed(Passed, 0, "done"), ongoing);
    assert_eq!(app.completed_jobs["alice/passed"].0, Passed);
    assert_eq!(app.agents[0].jobs[0].since, since);

    let failed = Readout::Tests(crate::nextest::Progress { done: 2, total: 40, failed: 1 }, vec!["assertion failed".into()]);
    app.job_readouts.insert("alice/tests".into(), Some(failed.clone()));
    app.job_readouts.insert("alice/stopped".into(), Some(failed.clone()));
    app.job_readouts.insert("alice/failed".into(), Some(Readout::Tail(vec!["running".into()])));
    app.job_readouts.insert("alice/unknown".into(), Some(Readout::Tests(crate::nextest::Progress { done: 2, total: 40, failed: 0 }, Vec::new())));
    finish(&mut app, "failed", completed(Failed, 1, "failed output"), vec![job("server"), job("stopped")]);
    let native = &app.completed_jobs["alice/failed"];
    assert_eq!((native.0, native.1.what.as_str(), &native.3, native.4, native.1.web_log.as_str()), (Failed, "run failed", &None, Some(1), "failed output"));
    assert_eq!(app.completed_jobs["alice/tests"].3, Some(failed));
    assert!(!app.completed_jobs.contains_key("alice/unknown"));

    finish(&mut app, "stopped", member_types::JobResult::Stopped, vec![job("server")]);
    assert!(!app.completed_jobs.contains_key("alice/stopped"));
    finish(&mut app, "server", completed(Passed, 0, "done"), Vec::new());
    assert!(app.agents[0].jobs.is_empty());
    assert!(app.expire_completed_jobs(Instant::now(), false).0);
    assert_eq!(app.completed_jobs.len(), 2);
    assert!(app.completed_jobs.values().all(|(outcome, ..)| *outcome == Failed));
    assert!(app.job_readouts.is_empty());
}

#[test]
fn background_passes_and_failures_expire_while_jobs_run() {
    use job_output::COMPLETED_JOB_LINGER;
    use member_types::JobOutcome::{Failed, Passed};
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    let job = |id: &str| (id.to_owned(), format!("run {id}"));
    app.agent_event(0, AgentEvent::Jobs(vec![job("first"), job("second"), job("pass"), job("running")]));
    finish(&mut app, "first", completed(Failed, 1, "first failure"), vec![job("second"), job("pass"), job("running")]);
    finish(&mut app, "second", completed(Failed, 1, "second failure"), vec![job("pass"), job("running")]);
    finish(&mut app, "pass", completed(Passed, 0, "passed"), vec![job("running")]);
    let start = Instant::now();
    for (name, seconds) in [("first", 0), ("pass", 1), ("second", 2)] {
        let job = app.completed_jobs.get_mut(&format!("alice/{name}")).unwrap();
        job.1.since = start;
        job.2 = Duration::from_secs(seconds);
    }
    let first_due = start + COMPLETED_JOB_LINGER;
    let pass_due = first_due + Duration::from_secs(1);
    let second_due = pass_due + Duration::from_secs(1);
    assert_eq!(app.expire_completed_jobs(first_due - Duration::from_millis(1), false), (false, Some(first_due)));
    assert_eq!(app.completed_jobs.len(), 3);
    assert_eq!(app.expire_completed_jobs(first_due, false), (true, Some(pass_due)));
    assert!(!app.completed_jobs.contains_key("alice/first"));
    assert_eq!(app.expire_completed_jobs(pass_due, false), (true, Some(second_due)));
    assert!(!app.completed_jobs.contains_key("alice/pass"));
    assert!(app.completed_jobs.contains_key("alice/second"));
    assert_eq!(app.expire_completed_jobs(second_due, false), (true, None));
    assert!(app.completed_jobs.is_empty());
    assert_eq!(app.agents[0].jobs[0].id, "running");
}

#[test]
fn a_running_subagent_keeps_a_pass_until_it_ends() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    app.agent_event(
        0,
        AgentEvent::ToolUse { id: "agent".into(), name: "Agent".into(), input: serde_json::json!({"description": "Read a file", "subagent_type": "Explore"}) },
    );
    app.agent_event(0, AgentEvent::ToolResult { id: "agent".into(), is_error: false, text: "Async agent launched successfully.\nagentId: a1".into() });
    app.agent_event(0, AgentEvent::Jobs(vec![("check".into(), "Check exports".into())]));
    finish(&mut app, "check", completed(member_types::JobOutcome::Passed, 0, "done"), Vec::new());
    let now = Instant::now();
    assert!(app.completed_jobs.contains_key("alice/check"));
    assert!(!app.expire_completed_jobs(now, false).0);
    app.agent_event(0, AgentEvent::SubAgentDone { id: "agent".into(), is_error: false, report: "File read".into() });
    assert_eq!(app.expire_completed_jobs(now, false), (true, None));
    assert!(app.completed_jobs.is_empty());
}

/// A Claude Code member whose process stays up, fed its stream lines, with
/// `calls` launched as background subagents: (call id, task id, run id).
/// The lines have the shapes of the Agent SDK's types (0.3.356).
fn with_subagents(calls: &[(&str, &str, Option<&str>)]) -> (App, impl FnMut(&mut App, serde_json::Value) + use<>) {
    use serde_json::json;
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    let mut parse = harness::claude::process_events("alice".into(), None, None);
    let mut feed = move |app: &mut App, line| parse(line).into_iter().for_each(|e| app.agent_event(0, e));
    for &(call, task, run) in calls {
        let input = json!({"description": call, "subagent_type": "Explore", "run_in_background": true});
        feed(&mut app, json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": call, "name": "Agent", "input": input}]}}));
        let mut started = json!({"type": "system", "subtype": "task_started", "task_id": task, "tool_use_id": call, "task_type": "local_agent", "description": call, "is_backgrounded": true});
        if let Some(run) = run {
            started["run_id"] = json!(run);
        }
        feed(&mut app, started);
        let launched = format!("Async agent launched successfully.\nagentId: {task} (internal ID)");
        feed(&mut app, json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": call, "content": launched}]}}));
    }
    (app, feed)
}

fn running(app: &App) -> Vec<&str> {
    app.subs().map(|(id, _)| id.as_str()).collect()
}

fn snapshot(tasks: &[(&str, Option<&str>)]) -> serde_json::Value {
    let tasks: Vec<_> = tasks
        .iter()
        .map(|(task, run)| {
            let mut t = serde_json::json!({"task_id": task, "task_type": "local_agent", "description": "d"});
            if let Some(run) = run {
                t["run_id"] = serde_json::json!(run);
            }
            t
        })
        .collect();
    serde_json::json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks})
}

#[test]
fn a_subagents_end_without_a_tool_use_id_ends_its_own_row() {
    let end = serde_json::json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "status": "completed", "output_file": "", "summary": "It holds hello."});
    // a run id on both, and a Claude Code that sends none
    for run in [Some("r1"), None] {
        let (mut app, mut feed) = with_subagents(&[("t1", "a1", run), ("t2", "a2", run.map(|_| "r2"))]);
        assert_eq!(running(&app), ["t1", "t2"]);
        let mut end = end.clone();
        if let Some(run) = run {
            end["run_id"] = serde_json::json!(run);
        }
        feed(&mut app, end);
        assert_eq!(running(&app), ["t2"], "run {run:?}");
        let ended = app.entries.iter().find(|e| e.call == "t1").unwrap();
        assert!(ended.kind == Kind::Tool(ToolState::Ok) && ended.detail.ends_with("It holds hello."));
    }
}

#[test]
fn an_earlier_runs_late_end_leaves_the_new_run() {
    let late = |run: Option<&str>| {
        let mut m =
            serde_json::json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "status": "completed", "output_file": "", "summary": "old"});
        if let Some(run) = run {
            m["run_id"] = serde_json::json!(run);
        }
        m
    };
    // each of the three lines can lack its run id
    for ids in 0..8 {
        let id = |bit: u8, run| (ids & bit == 0).then_some(run);
        let (first, second, end) = (id(1, "r1"), id(2, "r2"), id(4, "r1"));
        let (mut app, mut feed) = with_subagents(&[("t1", "a1", first), ("t2", "a1", second)]);
        feed(&mut app, late(end));
        // only an id on both says which run ended
        let known = first.is_some() && end.is_some();
        assert_eq!(running(&app), if known { vec!["t2"] } else { vec!["t1", "t2"] }, "{first:?} {second:?} {end:?}");
        // the list names the new run alone
        feed(&mut app, snapshot(&[("a1", second)]));
        assert_eq!(running(&app), ["t2"], "{first:?} {second:?} {end:?}");
        feed(&mut app, late(end));
        assert_eq!(running(&app), ["t2"], "{first:?} {second:?} {end:?}");
        // the new run's own end, told by the list alone
        feed(&mut app, snapshot(&[]));
        assert!(running(&app).is_empty(), "{first:?} {second:?} {end:?}");
    }
}

#[test]
fn a_subagent_gone_from_the_running_list_ends_with_no_result() {
    let (mut app, mut feed) = with_subagents(&[("t1", "a1", Some("r1")), ("t2", "a2", Some("r2"))]);
    let step = serde_json::json!({"type": "assistant", "parent_tool_use_id": "t1", "message": {"content": [{"type": "tool_use", "id": "s1", "name": "Read", "input": {"file_path": "/a"}}]}});
    feed(&mut app, step);
    // a list from before the start names neither: nothing ended
    feed(&mut app, snapshot(&[]));
    assert_eq!(running(&app), ["t1", "t2"]);
    feed(&mut app, snapshot(&[("a1", Some("r1")), ("a2", Some("r2"))]));
    assert_eq!(running(&app), ["t1", "t2"]);
    feed(&mut app, snapshot(&[("a2", Some("r2"))]));
    assert_eq!(running(&app), ["t2"]);
    for id in ["t1", "s1"] {
        assert!(app.entries[app.tools[id]].kind == Kind::Tool(ToolState::Interrupted), "{id}");
    }
    // a paused one leaves the list too, but has not ended
    feed(&mut app, serde_json::json!({"type": "system", "subtype": "task_updated", "task_id": "a2", "run_id": "r2", "patch": {"status": "paused"}}));
    feed(&mut app, snapshot(&[]));
    assert_eq!(running(&app), ["t2"]);
    // a report that comes after all still fills its card
    feed(
        &mut app,
        serde_json::json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "run_id": "r1", "status": "completed", "output_file": "", "summary": "Late."}),
    );
    let ended = app.entries.iter().find(|e| e.call == "t1").unwrap();
    assert!(ended.kind == Kind::Tool(ToolState::Ok) && ended.detail.ends_with("Late."));
}

#[test]
fn the_last_active_member_leaving_clears_passed_jobs_but_keeps_final_failures() {
    use job_output::Readout;
    use member_types::JobOutcome::{Failed, Passed};
    for remove in [false, true] {
        let mut app = App::offline(&["alice", "bob"]);
        app.agents.iter_mut().for_each(|a| a.harness = harness::Kind::Claude);
        let job = |id: &str| (id.to_owned(), format!("run {id}"));
        app.agent_event(0, AgentEvent::Jobs(vec![job("pass"), job("fail")]));
        app.agent_event(1, AgentEvent::Jobs(vec![job("server")]));
        finish(&mut app, "pass", completed(Passed, 0, "done"), vec![job("fail")]);
        let structured = Readout::Tests(crate::nextest::Progress { done: 2, total: 8, failed: 0 }, vec!["still running".into()]);
        app.job_readouts.insert("alice/fail".into(), Some(structured.clone()));
        finish(&mut app, "fail", completed(Failed, 1, "assertion failed"), Vec::new());
        assert_eq!(app.completed_jobs.len(), 2);

        if remove {
            app.remove("bob");
        } else {
            app.agent_event(1, AgentEvent::Exited);
        }
        assert!(app.agents[1].jobs.is_empty());
        assert!(app.expire_completed_jobs(Instant::now(), false).0);
        assert_eq!(app.completed_jobs.len(), 1);
        let (outcome, job, _, readout, _, _) = &app.completed_jobs["alice/fail"];
        assert_eq!((*outcome, readout.as_ref(), job.web_log.as_str()), (Failed, Some(&structured), "assertion failed"));
    }
}

#[test]
fn completed_ci_watch_keeps_its_known_result_without_requiring_a_shell_exit() {
    use member_types::JobOutcome::{Failed, Passed};
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    let job = |id: &str| (id.to_owned(), format!("watch {id}"));
    let ci = |state| ci::Job { state, name: "check".into(), took: String::new(), link: String::new(), why: String::new() };
    app.agent_event(0, AgentEvent::Jobs(vec![job("pass"), job("fail"), job("running"), job("other")]));
    for (id, states) in
        [("pass", vec![ci::State::Pass, ci::State::Skipped]), ("fail", vec![ci::State::Pass, ci::State::Fail]), ("running", vec![ci::State::Queued])]
    {
        app.watched.insert(format!("alice/{id}"), Some(states.into_iter().map(ci).collect()));
    }
    app.agent_event(0, AgentEvent::Jobs(vec![job("other")]));
    assert_eq!(app.completed_jobs.len(), 2);
    assert_eq!(app.completed_jobs["alice/pass"].0, Passed);
    let (outcome, _, _, retained, ..) = &app.completed_jobs["alice/fail"];
    assert_eq!(*outcome, Failed);
    assert!(matches!(retained, Some(job_output::Readout::Ci(rows)) if rows[1].state == ci::State::Fail));
}

#[test]
fn guarded_member_events_do_not_take_the_general_path() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    app.agents[0].context_asked = true;
    app.agent_event(0, AgentEvent::Delta("not a transcript fragment".into()));
    assert!(app.entries.is_empty());
    app.agents[0].context_asked = false;

    app.agents[0].resuming = true;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 200_000, error: String::new(), retry: member_types::TurnRetry::Never });
    assert!(app.agents[0].resuming);
    assert_ne!(app.agents[0].window, 200_000);

    app.agents[0].session = Some("expired".into());
    std::fs::write(app.paths.data.join("alice.stderr"), "No conversation found").unwrap();
    app.agent_event(0, AgentEvent::Exited);
    assert!(!app.agents[0].resuming);
    assert!(app.agents[0].session.is_none());
    assert!(app.entries.iter().any(|entry| entry.text.contains("session could not be continued")));

    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "plan".into(),
            tool: "ExitPlanMode".into(),
            input: serde_json::json!({"plan": "Split the parser."}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    assert!(app.agents[0].planning);
    assert!(app.asks.is_empty());
}

#[test]
fn provider_answers_drop_the_unused_forwarded_sender() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    std::fs::write(app.paths.data.join(permissions::ALLOWED), "Read\n").unwrap();
    let saved = AgentEvent::Ask {
        request_id: "read".into(),
        tool: "Read".into(),
        input: Value::Null,
        suggestions: permissions::with_rule(Value::Null, "Read", &Value::Null),
        why: String::new(),
    };
    let denied = AgentEvent::McpAsk {
        request_id: "mcp".into(),
        tool: "mcp__collab__fixture__echo".into(),
        input: Value::Null,
        server: "fixture".into(),
        target: "fixture".into(),
        name: "echo".into(),
        warning: false,
    };
    for event in [saved, denied] {
        // A stopped Claude member's adapter refuses the MCP call itself.
        app.agents[0].stopped = true;
        let (answer, received) = mpsc::channel();
        let first = app.entries.len();
        app.agent_event_with_reply(0, event, Some(answer));
        assert!(app.asks.is_empty());
        assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        // Neither answer could go to the provider: this fixture has no subprocess.
        assert!(app.entries[first..].iter().any(|entry| entry.text.contains("could not answer @alice")));
    }
}

/// A process that counts the turns collab starts for its jobs' ends, and
/// keeps what it was sent.
struct Wakes(std::sync::Arc<std::sync::atomic::AtomicUsize>, std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl crate::harness::Harness for Wakes {
    fn send(&mut self, text: &str, _: &crate::harness::Turn) -> std::io::Result<()> {
        self.1.lock().unwrap().push(text.to_owned());
        Ok(())
    }
    fn wake_jobs(&mut self, _: &crate::harness::Turn) -> std::io::Result<()> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    fn compact(&mut self) -> std::io::Result<()> {
        self.1.lock().unwrap().push("/compact".into());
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

/// A member with a task waits for a job and a word, past 200k: collab
/// compacts it, and what comes meanwhile goes to it once, after the
/// compaction, with the board's word on its task.
#[test]
fn what_wakes_a_member_with_a_task_during_its_compaction_goes_once_after_it() {
    use std::sync::atomic::Ordering::SeqCst;
    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: member_types::TurnRetry::Never };
    let mut app = App::offline(&["ann"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &["a test for tabs"], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "ann", &mut t)).unwrap();
    let (wakes, said) = (std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)), std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
    app.agents[0].run_on(Box::new(Wakes(wakes.clone(), said.clone())));
    app.agents[0].works();
    app.agents[0].context = TASK_COMPACT_AT;
    app.agent_event(0, end());
    assert_eq!(*said.lock().unwrap(), ["/compact"]);
    assert!(app.agents[0].compacting);
    // its job ends and a word comes while it compacts: both wait
    app.agent_event(0, AgentEvent::JobEnded);
    app.tell(0, 0, "bob says go".into());
    assert_eq!((wakes.load(SeqCst), said.lock().unwrap().len(), app.agents[0].jobs_due), (0, 1, true));
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: TASK_COMPACT_AT, after: 0, summary: None });
    app.agent_event(0, end());
    {
        let said = said.lock().unwrap();
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(said[1].matches("bob says go").count(), 1, "{said:?}");
        assert!(said[1].contains("\n- task 1 is yours: parser\n  - accept: a test for tabs"), "{said:?}");
    }
    // the turn that began takes the end; collab's wake after it is the
    // last, and the summary is not compacted again
    app.agent_event(0, end());
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (1, false));
    app.agent_event(0, end());
    assert_eq!((wakes.load(SeqCst), said.lock().unwrap().len()), (1, 2));
}

/// A native member's job ends: idle, collab starts its turn for the end
/// at once; working, at its turn's end (the end may come after the
/// turn's last request); at the end of a turn the person stopped, not:
/// their next turn's end does.
#[test]
fn a_job_s_end_wakes_an_idle_member_or_waits_for_its_turn_s_end() {
    use std::sync::atomic::Ordering::SeqCst;
    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: member_types::TurnRetry::Never };
    let mut app = App::offline(&["ann"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    app.agents[0].run_on(Box::new(Wakes(wakes.clone(), Default::default())));
    app.agents[0].status = Status::Idle;
    app.agent_event(0, AgentEvent::JobEnded);
    assert_eq!((wakes.load(SeqCst), app.agents[0].status == Status::Working, app.agents[0].jobs_due), (1, true, false));
    // one more ends while that turn runs: its end starts the next
    app.agent_event(0, AgentEvent::JobEnded);
    assert_eq!(wakes.load(SeqCst), 1);
    app.agent_event(0, end());
    assert_eq!((wakes.load(SeqCst), app.agents[0].status == Status::Working), (2, true));
    // the person stops the turn: no turn starts at its end
    app.agent_event(0, AgentEvent::JobEnded);
    app.agents[0].interrupt().unwrap();
    app.agent_event(0, end());
    assert_eq!((wakes.load(SeqCst), app.agents[0].status == Status::Idle, app.agents[0].jobs_due), (2, true, true));
    // the person's next turn ends: then
    app.agents[0].works();
    app.agent_event(0, end());
    assert_eq!(wakes.load(SeqCst), 3);
    // a restart waits: nothing starts
    app.agent_event(0, end());
    app.waiting = true;
    app.agent_event(0, AgentEvent::JobEnded);
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (3, true));
}

/// A job's end that came under /pause or a waiting restart wakes its idle
/// member once the wait lifts: /resume, a failed build, a restart given
/// up; with nothing held for it too.
#[test]
fn a_job_s_end_held_by_a_pause_or_a_restart_wakes_its_member_as_the_wait_lifts() {
    use std::sync::atomic::Ordering::SeqCst;
    let end = || AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: member_types::TurnRetry::Never };
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    app.agents[0].run_on(Box::new(Wakes(wakes.clone(), Default::default())));
    app.agents[0].status = Status::Idle;
    app.agents[1].status = Status::Idle;
    app.pause(true);
    app.agent_event(0, AgentEvent::JobEnded);
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (0, true));
    app.pause(false);
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (1, false));
    // a restart waits, and its build fails
    app.agent_event(0, end());
    app.waiting = true;
    app.agent_event(0, AgentEvent::JobEnded);
    app.handle(Ev::Built(Err("error".into())));
    assert_eq!((wakes.load(SeqCst), app.agents[0].jobs_due), (2, false));
    // a restart waits past its time behind bob's turn, and gives up
    app.agent_event(0, end());
    app.waiting = true;
    app.asked = Some("bob".into());
    app.agents[1].works();
    app.agent_event(0, AgentEvent::JobEnded);
    app.commands.waited = Some(std::time::Instant::now() - RESTART_WAIT - std::time::Duration::from_secs(1));
    app.restart_if_idle();
    assert_eq!((wakes.load(SeqCst), app.waiting, app.agents[0].jobs_due), (3, false, false));
}
