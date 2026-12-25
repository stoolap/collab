//! The long runs of the members' shell calls, as the screens show them.
#![cfg(unix)]

use std::path::Path;
use std::process::{Child, Command};

use super::*;
use crate::app::live_runs::NO_OUTPUT;
use crate::platform::proc;
use crate::runtime::member::{JobSource, NativeJob};
use crate::runtime::runs::{Progress, Report, Run, Step, What};

/// A shell call of a member: a session of its own that a stop ends.
struct Call(Child);

impl Call {
    fn new(out: &Path) -> Self {
        let mut cmd = Command::new("sleep");
        cmd.arg("60").current_dir(out.parent().unwrap()).stdout(std::fs::File::create(out).unwrap());
        Self(proc::spawn_group(&mut cmd).unwrap())
    }

    /// The run that a program of the call reports, `age` ago.
    fn run(&self, what: What, number: Option<u64>, age: u64) -> Run {
        let report = Report { member: "alice".into(), run: what, package: None, number, repo: None, out: None };
        let mut run = Run::of(report, self.0.id()).unwrap();
        run.since -= Duration::from_secs(age);
        run
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let _ = proc::kill_group(self.0.id());
        let _ = self.0.wait();
        proc::ended(self.0.id());
    }
}

fn dock(app: &App) -> Vec<String> {
    app.job_hud(false).map_or(Vec::new(), |list| list.to_json()["c"].as_array().unwrap().iter().map(Value::to_string).collect())
}

fn drawn(app: &TerminalApp) -> String {
    let text = |draw: &dyn Fn(&mut ratatui::Frame)| {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 24)).unwrap();
        terminal.draw(|f| draw(f)).unwrap();
        super::super::super::buffer_text(terminal.backend().buffer(), false)
    };
    text(&|f| app.draw(f)) + &text(&|f| app.draw_peek(f, f.area()))
}

#[test]
fn a_run_of_a_member_s_own_call_is_a_live_row_and_no_background_job() {
    let dir = tempfile::tempdir().unwrap();
    let call = Call::new(&dir.path().join("out"));
    let mut app = TerminalApp::new(app());
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    assert!(!app.handle_drawn(Ev::Runs(false)), "no run: nothing to do");

    // It opens its row by itself once it has run for three seconds.
    let runs = app.hub.runs.clone();
    let mut new = call.run(What::CargoNextest, None, 0);
    new.since -= Duration::from_millis(2800);
    new.report.package = Some("collab".into());
    let id = runs.keep(new).unwrap();
    assert!(!app.handle_drawn(Ev::Runs(false)));
    assert!(dock(&app).is_empty());
    let timer = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(timer, Ev::Runs(true)));
    assert!(app.handle_drawn(timer));
    let rows = dock(&app);
    assert!(rows.len() == 1 && rows[0].contains("cargo nextest run -p collab @alice") && !rows[0].contains("0/0"), "{rows:?}");

    runs.progress(id, Progress::Testing { done: 3, total: Some(9), failed: 1 });
    assert!(app.handle_drawn(Ev::Runs(false)));
    assert!(!app.handle_drawn(Ev::Runs(false)), "the same counts draw no frame");
    let rows = dock(&app);
    assert!(rows[0].contains("3/9") && rows[0].contains(" · 1 failed"), "{rows:?}");
    assert!(rx.try_recv().is_err(), "an open run needs no timer");

    // A tool that tells no total: the row names what it counts.
    let building = |step, name: Option<&str>, warnings, errors| Progress::Building { step, name: name.map(str::to_owned), warnings, errors };
    for (progress, place, failures) in [
        (building(Some(Step::Compiling), Some("dep-one"), 0, 0), "compiling dep-one", ""),
        (building(Some(Step::Checking), Some("app"), 1, 1), "checking app · 1 warning", " · 1 error"),
        (building(None, None, 2, 0), "building · 2 warnings", ""),
        (building(Some(Step::Finished), None, 2, 0), "finished · 2 warnings", ""),
        (building(Some(Step::Failed), None, 0, 2), "failed", " · 2 errors"),
        (Progress::Testing { done: 1, total: None, failed: 0 }, "1 test", ""),
        (Progress::Testing { done: 12, total: None, failed: 1 }, "12 tests", " · 1 failed"),
        (Progress::Packages { done: 1, failed: 1 }, "1 package", " · 1 failed"),
        (Progress::Packages { done: 3, failed: 0 }, "3 packages", ""),
    ] {
        runs.progress(id, progress);
        assert!(app.handle_drawn(Ev::Runs(false)));
        let row = &dock(&app)[0];
        assert!(row.contains(&format!("\"t\":\"{place}\"")) && row.contains(failures), "{row}");
        assert_eq!(row.contains(r#""t":" · "#), !failures.is_empty(), "{row}");
        let text = drawn(&app);
        assert!(text.contains(&format!("@alice {place}{failures} ")), "{text}");
    }
    runs.progress(id, Progress::Testing { done: 3, total: Some(9), failed: 1 });
    app.handle_drawn(Ev::Runs(false));

    // No count of background work has it.
    assert!(app.agents[0].jobs.is_empty());
    let key = format!("alice/run-{id}");
    app.surface.background.open = true;
    let web = app.web_background_jobs().unwrap().to_json();
    assert_eq!((&web["p"]["runs"], &web["p"]["states"]), (&serde_json::json!(1), &serde_json::json!("")));
    assert_eq!(web["c"][0]["p"]["key"], key.as_str());
    app.surface.background.peek = Some(key.clone());
    let detail = app.web_background_jobs().unwrap().to_json()["c"][0].clone();
    assert_eq!((&detail["p"]["label"], &detail["p"]["run"]), (&serde_json::json!("@alice · run"), &serde_json::json!(true)));
    assert_eq!(detail["p"]["log"], format!("3/9 · 1 failed\n{NO_OUTPUT}"));
    assert!(!detail.to_string().contains("background.stop"), "{detail}");

    // The closer look has no Stop: the member waits for this command.
    app.peek = Some(key.clone());
    let peek = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(peek.contains(NO_OUTPUT) && peek.contains("@alice · run") && !peek.contains(r#""text":"Stop""#), "{peek}");
    let text = drawn(&app);
    assert!(text.contains("└─ cargo nextest run -p collab @alice 3/9 · 1 failed"), "{text}");
    assert!(text.contains(NO_OUTPUT) && text.contains("@alice · run") && !text.contains("Stop") && !text.contains("background"), "{text}");
    let said = app.entries.len();
    app.stop(key);
    assert_eq!(app.entries.len(), said);
}

/// A `gh` that writes each call to `calls`, with its folder, and answers
/// with `answer`.
fn fake_gh(dir: &Path, answer: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let gh = dir.join("gh");
    std::fs::write(dir.join("answer"), answer).unwrap();
    std::fs::write(&gh, format!("#!/bin/sh\necho \"$COLLAB_RUN_INSIDE $PWD $*\" >> '{0}/calls'\ncat '{0}/answer'\n", dir.display())).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    gh
}

fn calls(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
}

fn ci_answer(status: &str) -> String {
    format!(
        r#"{{"status":"{status}","jobs":[{{"name":"Build","status":"completed","conclusion":"success"}},{{"name":"Test on macOS","status":"in_progress","conclusion":""}}]}}"#
    )
}

/// Handles events until `ready`.
fn until(app: &mut App, rx: &Receiver<Ev>, what: &str, ready: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ready(app) {
        let left = end.checked_duration_since(Instant::now()).unwrap_or_else(|| panic!("{what}"));
        if let Ok(ev) = rx.recv_timeout(left) {
            app.handle_drawn(ev);
        }
    }
}

#[test]
fn a_loop_that_asks_for_a_ci_run_shows_its_jobs_between_the_calls_until_it_stops() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = TerminalApp::new(app());
    app.live_runs.gh = fake_gh(dir.path(), &ci_answer("in_progress")).into();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let runs = app.hub.runs.clone();

    // A single call that ends within three seconds shows and asks nothing.
    let single = Call::new(&dir.path().join("single"));
    runs.keep(single.run(What::GhRunView, Some(5), 0)).unwrap();
    app.handle_drawn(Ev::Runs(false));
    drop(single);
    until(&mut app, &rx, "the single call is forgotten", |app| app.hub.runs.list().is_empty());
    app.handle_drawn(Ev::Runs(false));
    assert!(dock(&app).is_empty() && calls(dir.path()).is_empty());

    // Two calls of one loop, and one of another call of the member.
    let (looped, other) = (Call::new(&dir.path().join("loop")), Call::new(&dir.path().join("other")));
    runs.keep(looped.run(What::GhRunView, Some(5), 4)).unwrap();
    runs.keep(looped.run(What::GhRunWatch, Some(5), 4)).unwrap();
    runs.keep(other.run(What::GhRunView, Some(5), 4)).unwrap();
    assert!(app.handle_drawn(Ev::Runs(false)));
    until(&mut app, &rx, "the jobs are read", |app| dock(app).iter().any(|row| row.contains("1/2")));
    // The loop sleeps: the timer comes and the row stays.
    let timer = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!app.handle_drawn(timer));
    let rows = dock(&app);
    assert!(rows.len() == 1 && rows[0].contains("gh run 5 @alice"), "{rows:?}");
    app.peek = Some(app.progress_jobs()[0].key.clone());
    let text = drawn(&app);
    assert!(text.contains("✓ Build") && text.contains("● Test on macOS") && !text.contains("Stop"), "{text}");
    let folder = dir.path().canonicalize().unwrap();
    assert_eq!(calls(dir.path()), [format!("1 {} run view 5 --json status,jobs", folder.display())]);

    // One of the two shells ends: the other still asks.
    drop(looped);
    until(&mut app, &rx, "the loop is forgotten", |app| app.hub.runs.list().len() == 1);
    app.handle_drawn(Ev::Runs(false));
    assert_eq!(dock(&app).len(), 1);
    // A stop ends the last: the row and the query go at the next look.
    drop(other);
    let start = Instant::now();
    until(&mut app, &rx, "the row is gone", |app| dock(app).is_empty());
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(app.watched.is_empty() && app.agents[0].runs.is_empty());
    while let Ok(ev) = rx.recv_timeout(Duration::from_millis(1500)) {
        app.handle_drawn(ev);
    }
    let asked = calls(dir.path()).len();
    std::thread::sleep(Duration::from_millis(200));
    assert!(asked <= 2 && calls(dir.path()).len() == asked, "one query for each shell that had the row");
}

#[test]
fn a_ci_run_that_ended_has_no_row_and_no_query_for_the_calls_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.live_runs.gh = fake_gh(dir.path(), &ci_answer("completed")).into();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let runs = app.hub.runs.clone();
    let call = Call::new(&dir.path().join("loop"));
    runs.keep(call.run(What::GhRunView, Some(5), 4)).unwrap();
    app.handle_drawn(Ev::Runs(false));
    until(&mut app, &rx, "the run has ended", |app| dock(app).is_empty());
    for _ in 0..3 {
        runs.keep(call.run(What::GhRunView, Some(5), 4)).unwrap();
        assert!(!app.handle_drawn(Ev::Runs(false)));
    }
    assert!(dock(&app).is_empty() && app.watched.is_empty());
    assert_eq!(calls(dir.path()).len(), 1);
}

/// `gh pr checks` in another project's folder is not this project's.
#[test]
fn a_pull_request_is_read_in_the_folder_of_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.live_runs.gh = fake_gh(dir.path(), r#"[{"name":"Lint","bucket":"pending","link":""}]"#).into();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let folders = ["one", "two"].map(|name| dir.path().join(name));
    let calls_of: Vec<_> = folders
        .iter()
        .map(|folder| {
            std::fs::create_dir(folder).unwrap();
            let call = Call::new(&folder.join("out"));
            app.hub.runs.keep(call.run(What::GhPrChecks, Some(7), 4)).unwrap();
            call
        })
        .collect();
    app.handle_drawn(Ev::Runs(false));
    until(&mut app, &rx, "both are read", |app| dock(app).iter().filter(|row| row.contains("0/1")).count() == 2);
    let mut asked = calls(dir.path());
    asked.sort();
    let want = folders.map(|folder| format!("1 {} pr checks 7 --json name,bucket,link,startedAt,completedAt", folder.canonicalize().unwrap().display()));
    assert_eq!(asked, want);
    drop(calls_of);
}

#[test]
fn a_run_of_a_background_job_shows_on_the_job_s_row_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.tx = None; // Observe the queries without starting gh.
    let runs = app.hub.runs.clone();
    let bash = |app: &mut App, id: &str, command: &str, text: String| {
        let input = serde_json::json!({"command": command, "run_in_background": true});
        app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: false, text });
    };
    let list = |ids: &[&str]| AgentEvent::Jobs(ids.iter().map(|id| ((*id).to_owned(), format!("Job {id}"))).collect());

    // The run comes first, in a call that Claude Code moves to the background.
    let out = dir.path().join("b1.output");
    let call = Call::new(&out);
    let id = runs.keep(call.run(What::CargoNextest, None, 4)).unwrap();
    runs.progress(id, Progress::Testing { done: 2, total: Some(8), failed: 0 });
    app.handle_drawn(Ev::Runs(false));
    assert!(dock(&app)[0].contains("cargo nextest run @alice"));
    app.agent_event(0, list(&["b1"]));
    let moved = format!(
        "Command did not complete within its 120s timeout and was moved to the background (ID: b1). Output is being written to: {}. You will be notified.",
        out.display()
    );
    bash(&mut app, "x", "timeout 900 cargo nextest run 2>&1 | tail -5", moved);
    let rows = dock(&app);
    assert!(rows.len() == 1 && rows[0].contains("Job b1 @alice") && rows[0].contains("2/8"), "{rows:?}");
    assert!(app.agents[0].runs.is_empty());

    // Its command names the run too: only the report opens a query.
    let out = dir.path().join("b2.output");
    let ci = Call::new(&out);
    app.agent_event(0, list(&["b1", "b2"]));
    bash(
        &mut app,
        "y",
        r#"until [ "$(gh run view 5 --json status -q .status)" = completed ]; do sleep 30; done"#,
        format!("Command running in background with ID: b2. Output is being written to: {}.", out.display()),
    );
    assert_eq!(app.live_runs.queries(), 0);
    runs.keep(ci.run(What::GhRunView, Some(5), 4)).unwrap();
    app.handle_drawn(Ev::Runs(false));
    assert_eq!(app.live_runs.queries(), 1);
    // A call of the member for the same run opens no second row.
    let single = Call::new(&dir.path().join("single"));
    runs.keep(single.run(What::GhRunView, Some(5), 4)).unwrap();
    app.handle_drawn(Ev::Runs(false));
    assert_eq!((dock(&app).len(), app.live_runs.queries()), (2, 1));

    drop((call, ci, single));
    app.agent_event(0, list(&[]));
    assert_eq!((app.live_runs.queries(), app.watched.len()), (0, 0));

    // A native member's job is known by the session of its command.
    let native = Call::new(&dir.path().join("native"));
    let source = JobSource { command: "R=5; gh run view $R".into(), path: "/nonexistent".into(), session: native.0.id(), lock: None };
    app.agent_event(0, AgentEvent::NativeJobs(vec![NativeJob { id: "n1".into(), label: "Wait for CI".into(), source }]));
    runs.keep(native.run(What::GhRunView, Some(6), 0)).unwrap();
    app.handle_drawn(Ev::Runs(false));
    assert_eq!((app.live_runs.queries(), app.watched.get("alice/n1")), (1, Some(&None)));
    assert!(app.progress_jobs().iter().any(|row| row.key == "alice/n1"));
    // The job ends: its query ends with it.
    drop(native);
    app.agent_event(0, AgentEvent::NativeJobs(Vec::new()));
    assert_eq!((app.live_runs.queries(), app.watched.get("alice/n1")), (0, None));
}

/// The command names the pull request, but its folder is another project's:
/// the one query is that of the report, and a run that has ended is not read
/// again.
#[test]
fn a_background_job_s_pull_request_is_read_once_in_the_folder_of_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.live_runs.gh = fake_gh(dir.path(), r#"[{"name":"Lint","bucket":"pass","link":""}]"#).into();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let other = dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let out = other.join("b1.output");
    let call = Call::new(&out);
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Wait for the checks".into())]));
    let input = serde_json::json!({"command": "cd other && gh pr checks 7 --watch", "run_in_background": true});
    app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input });
    let text = format!("Command running in background with ID: b1. Output is being written to: {}.", out.display());
    app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text });
    app.hub.runs.keep(call.run(What::GhPrChecks, Some(7), 0)).unwrap();
    app.handle_drawn(Ev::Runs(false));
    until(&mut app, &rx, "the checks are read", |app| app.job_ci("alice/b1").is_some());
    // The answer says that the checks have ended: later calls ask nothing.
    app.hub.runs.keep(call.run(What::GhPrChecks, Some(7), 0)).unwrap();
    app.handle_drawn(Ev::Runs(false));
    assert_eq!(app.live_runs.queries(), 0);
    while let Ok(ev) = rx.recv_timeout(Duration::from_millis(1200)) {
        app.handle_drawn(ev);
    }
    let folder = other.canonicalize().unwrap();
    assert_eq!(calls(dir.path()), [format!("1 {} pr checks 7 --json name,bucket,link,startedAt,completedAt", folder.display())]);
    assert!(app.job_ci("alice/b1").is_some(), "the job keeps the last answer");
}

/// Two background jobs wait for one CI run: one query and one job list. The
/// job that lives on goes on with both. `reported` is false as on Windows,
/// where only the jobs' commands name the run.
#[test]
fn two_background_jobs_that_wait_for_one_ci_run_share_its_query() {
    for reported in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();
        app.live_runs.reported = reported;
        app.live_runs.gh = fake_gh(dir.path(), &ci_answer("in_progress")).into();
        let (tx, rx) = mpsc::channel();
        app.tx = Some(tx);
        app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
        let command = "gh run view 5 -R o/r";
        let first = Call::new(&dir.path().join("first"));
        let second = Call::new(&dir.path().join("second"));
        let job = |id: &str, call: &Call| {
            let source = JobSource { command: command.into(), path: "/nonexistent".into(), session: call.0.id(), lock: None };
            NativeJob { id: id.into(), label: format!("Wait {id}"), source }
        };
        app.agent_event(0, AgentEvent::NativeJobs(vec![job("n1", &first), job("n2", &second)]));
        for (key, call) in [("alice/n1", &first), ("alice/n2", &second)] {
            if reported {
                app.hub.runs.keep(call.run(What::GhRunView, Some(5), 4)).unwrap();
            } else {
                app.watch_command(key, "alice", command);
            }
            app.handle_drawn(Ev::Runs(false));
        }
        until(&mut app, &rx, "the run is read", |app| app.job_ci("alice/n1").is_some());
        let look = |app: &mut App| {
            // two of the looks that come each second, while there is a query
            for _ in 0..2 {
                let Ok(ev) = rx.recv_timeout(Duration::from_millis(1200)) else { break };
                app.handle_drawn(ev);
            }
        };
        look(&mut app);
        assert_eq!((app.live_runs.queries(), calls(dir.path()).len()), (1, 1), "reported: {reported}");
        // One row shows the run's jobs, and both jobs keep their Stop. A job
        // with no run and no progress has no row in the dock.
        assert!(app.job_ci("alice/n2").is_none());
        let rows = dock(&app);
        assert!(rows.len() == 1 + usize::from(reported) && rows.iter().filter(|row| row.contains("1/2")).count() == 1, "{rows:?}");
        for key in ["alice/n1", "alice/n2"] {
            app.peek = Some(key.into());
            let peek = app.view().regions()[1].unwrap().to_json().to_string();
            assert!(peek.contains(r#""text":"Stop""#), "{key}: {peek}");
        }

        // The first job ends: the other has the jobs at once, and gh is
        // asked again only when the time between two queries has passed.
        drop(first);
        app.agent_event(0, AgentEvent::NativeJobs(vec![job("n2", &second)]));
        assert_eq!((app.live_runs.queries(), app.job_ci("alice/n2").map(<[_]>::len)), (1, Some(2)));
        look(&mut app);
        assert_eq!(calls(dir.path()).len(), 1, "reported: {reported}");
        app.live_runs.make_due();
        app.handle_drawn(Ev::Runs(false));
        until(&mut app, &rx, "the run is read again", |_| calls(dir.path()).len() == 2);

        // The last job ends: no query stays.
        drop(second);
        app.agent_event(0, AgentEvent::NativeJobs(Vec::new()));
        look(&mut app);
        assert_eq!((app.live_runs.queries(), app.watched.len(), calls(dir.path()).len()), (0, 0, 2), "reported: {reported}");
    }
}

/// The answer that the run has ended is for both jobs.
#[test]
fn a_ci_run_that_ended_is_not_read_again_for_the_second_job() {
    for reported in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app();
        app.live_runs.reported = reported;
        app.live_runs.gh = fake_gh(dir.path(), &ci_answer("completed")).into();
        let (tx, rx) = mpsc::channel();
        app.tx = Some(tx);
        let command = "gh run view 5 -R o/r";
        let both = [("n1", Call::new(&dir.path().join("n1"))), ("n2", Call::new(&dir.path().join("n2")))];
        let jobs = both.iter().map(|(id, call)| {
            let source = JobSource { command: command.into(), path: "/nonexistent".into(), session: call.0.id(), lock: None };
            NativeJob { id: (*id).into(), label: format!("Wait {id}"), source }
        });
        app.agent_event(0, AgentEvent::NativeJobs(jobs.collect()));
        for (id, call) in &both {
            if reported {
                app.hub.runs.keep(call.run(What::GhRunView, Some(5), 4)).unwrap();
            } else {
                app.watch_command(&format!("alice/{id}"), "alice", command);
            }
        }
        app.handle_drawn(Ev::Runs(false));
        until(&mut app, &rx, "the run is read", |app| app.job_ci("alice/n1").is_some());
        app.handle_drawn(Ev::Runs(false));
        assert_eq!((app.live_runs.queries(), calls(dir.path()).len()), (0, 1), "reported: {reported}");
    }
}

#[test]
fn a_gh_that_does_not_answer_ends_with_the_call_that_asked() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    std::fs::write(&gh, format!("#!/bin/sh\necho $$ >> '{}/calls'\nexec sleep 60\n", dir.path().display())).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut app = app();
    app.live_runs.gh = gh.into();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let call = Call::new(&dir.path().join("loop"));
    app.hub.runs.keep(call.run(What::GhRunView, Some(5), 4)).unwrap();
    app.handle_drawn(Ev::Runs(false));
    until(&mut app, &rx, "gh has started", |_| !calls(dir.path()).is_empty());
    let pid = calls(dir.path())[0].parse().unwrap();
    assert!(dock(&app).len() == 1 && proc::started_at(pid).is_some());

    drop(call);
    let start = Instant::now();
    until(&mut app, &rx, "the row is gone", |app| dock(app).is_empty());
    while proc::started_at(pid).is_some() {
        assert!(start.elapsed() < Duration::from_secs(3), "gh still runs");
        std::thread::sleep(Duration::from_millis(10));
    }
    while let Ok(ev) = rx.recv_timeout(Duration::from_millis(1500)) {
        app.handle_drawn(ev);
    }
    assert_eq!((app.live_runs.queries(), calls(dir.path()).len()), (0, 1));
}

/// The secret is in the call's arguments and in its output, and has the form
/// of a crate's name. The run adds it to no screen and to no record.
#[test]
fn a_run_shows_and_keeps_nothing_of_its_arguments_and_output() {
    const SECRET: &str = "ghp_FAKEfake0123456789abcdefABCDEF012345";
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let call = Call::new(&out);
    std::fs::write(&out, format!("PASS [ 0.1s] (1/2) {SECRET} {SECRET}\nTOKEN={SECRET}\n")).unwrap();
    let mut app = TerminalApp::new(app());
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let entries = app.entries.len();
    // What `cli::watched` leaves of `cargo nextest run SECRET -- -p SECRET`.
    let id = app.hub.runs.keep(call.run(What::CargoNextest, None, 4)).unwrap();
    app.hub.runs.progress(id, Progress::Testing { done: 1, total: Some(2), failed: 0 });
    app.handle_drawn(Ev::Runs(false));
    app.peek = Some(format!("alice/run-{id}"));
    app.surface.background.open = true;
    app.surface.background.peek = Some(format!("alice/run-{id}"));
    let view = |view: tern_sdk::View<Msg>| view.regions().iter().map(|node| node.map(|node| node.to_json().to_string())).collect::<Vec<_>>();
    let shown = format!("{:?}{:?}{}{:?}", view(app.view()), view(app.view_for_web(None, Instant::now(), &[])), drawn(&app), app.hub.runs.list());
    assert!(shown.contains(NO_OUTPUT) && shown.contains("1/2"), "{shown}");
    assert!(!shown.contains(SECRET), "{shown}");
    app.hub.runs.end(id);
    assert!(app.handle_drawn(Ev::Runs(false)));
    // It leaves no row, no finished job, no message and no entry behind.
    assert!(dock(&app).is_empty() && app.completed_jobs.is_empty() && app.web_background_jobs().is_none());
    assert_eq!(app.entries.len(), entries);
    let mut kept = Vec::new();
    app.hub.write(|s| s.recent(10, &mut kept)).unwrap();
    assert!(kept.is_empty());
}

/// What a Tern frame costs with one live run, or with none when
/// `COLLAB_BENCH_NO_RUN` is set.
#[test]
#[ignore = "measure on a quiet core"]
fn frame_cost_with_a_live_run() {
    use std::sync::atomic::Ordering::Relaxed;
    let dir = tempfile::tempdir().unwrap();
    let call = Call::new(&dir.path().join("out"));
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    if std::env::var_os("COLLAB_BENCH_NO_RUN").is_none() {
        let id = app.hub.runs.keep(call.run(What::CargoNextest, None, 4)).unwrap();
        app.hub.runs.progress(id, Progress::Testing { done: 3, total: Some(9), failed: 0 });
        app.handle_drawn(Ev::Runs(false));
        assert_eq!(dock(&app).len(), 1);
    }
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.view());
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}
