use super::*;

#[test]
fn a_background_shell_is_a_job_card_in_the_tray() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    // past the welcome, which has no tray
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let tray = |app: &App| {
        let view = app.view();
        view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
    };
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("shell.output");
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch the tests".into())]));
    let started = format!("Command running in background with ID: b1. Output is being written to: {}. You will be notified when it completes.", out.display());
    app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text: started });
    std::fs::write(&out, "Compiling collab\n   Running tests\n50%\r100%\n").unwrap();
    std::fs::File::options().write(true).open(&out).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    assert!(app.handle_drawn(rx.recv_timeout(Duration::from_secs(3)).unwrap()));
    let t = tray(&app);
    // a running shell keeps the tray open, its card after the members'
    assert_eq!(t["p"]["quiet"], false);
    let card = t["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").expect("the job card");
    assert_eq!((&card["p"]["ref"], &card["p"]["status"]), (&serde_json::json!("alice/b1"), &serde_json::json!("running")));
    let c = card.to_string();
    for want in [r#""text":"Watch the tests""#, r#""text":"@alice""#, r#""k":"elapsed""#, r#""text":"100%""#] {
        assert!(c.contains(want), "{want} missing: {c}");
    }
    // its closer look: the last lines it wrote, a progress bar at its latest
    app.peek = Some("alice/b1".into());
    let t = tray(&app);
    let peek = t["c"].as_array().unwrap().last().unwrap();
    assert_eq!((&peek["p"]["role"], &peek["p"]["ref"]), (&serde_json::json!("omp.tray.peek"), &serde_json::json!("alice/b1")));
    assert!(peek.to_string().contains(r#""text":"Compiling collab\n   Running tests\n100%""#), "{peek}");
    // its Stop: the request to its member, whose process here is gone
    let stop = &peek["c"][0]["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "stop").expect("Stop");
    assert_eq!(stop["p"]["text"], "Stop", "{stop}");
    app.stop("alice/b1".into());
    assert!(app.entries.last().unwrap().text.contains("could not stop @alice's Watch the tests: not running"));
    // a job gone already: nothing
    let n = app.entries.len();
    app.stop("alice/b9".into());
    assert_eq!(app.entries.len(), n);
    // Claude Code refusing it: said, not left at "stopping"
    app.agent_event(0, AgentEvent::StopRefused("No task found with ID: b1".into()));
    assert!(app.entries.last().unwrap().text.contains("@alice could not stop a background task: No task found with ID: b1"));
    // a list that changes keeps the start; an ended shell's card goes
    let since = app.agents[0].jobs[0].since;
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch the tests".into()), ("b2".into(), "Serve".into())]));
    assert_eq!((app.agents[0].jobs[0].since, app.agents[0].jobs.len()), (since, 2));
    app.agent_event(0, AgentEvent::Jobs(Vec::new()));
    let t = tray(&app);
    assert!(!t.to_string().contains(r#""item":"job""#));
    assert_eq!(t["p"]["quiet"], true);
}

#[cfg(unix)]
#[test]
fn background_fifo_does_not_block_cards_or_peeks() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shell.output");
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (done, result) = std::sync::mpsc::channel();
    let render = std::thread::spawn(move || {
        let mut app = app();
        let (tx, _rx) = std::sync::mpsc::channel();
        app.tx = Some(tx);
        app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
        app.agent_event(
            0,
            AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({"command": "cargo nextest run", "run_in_background": true}) },
        );
        app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch tests".into())]));
        let text = format!("Command running in background with ID: b1. Output is being written to: {}.", path.display());
        app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text });
        assert!(app.job_reader.is_some());
        app.peek = Some("alice/b1".into());
        let app = TerminalApp::new(app);
        let dock = app.view().regions()[1].unwrap().to_json().to_string();
        assert!(dock.contains("Watch tests") && dock.contains("no output yet"), "{dock}");
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        terminal.draw(|f| app.draw_peek(f, f.area())).unwrap();
        let shown = super::super::super::buffer_text(terminal.backend().buffer(), false);
        assert!(shown.contains("Watch tests") && shown.contains("no output yet"), "{shown}");
        done.send(()).unwrap();
    });
    result.recv_timeout(Duration::from_secs(3)).expect("background output blocks a renderer");
    render.join().unwrap();
}

#[test]
fn background_progress_shows_nextest_while_compiling() {
    background_progress_before_counts("cargo nextest run", "Compiling collab\n");
}

#[test]
fn background_progress_keeps_the_nextest_row_when_the_summary_clears_its_counter() {
    use crate::app::job_output::Readout;
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.tx = None;
    app.agent_event(0, AgentEvent::Jobs(vec![("test".into(), "Run tests".into())]));
    start_background_job(&mut app, "test", "cargo nextest run", std::path::Path::new("/nonexistent/test.output"));
    let key = "alice/test";
    let begun = app.agents[0].jobs[0].since;
    app.job_readouts.insert(key.into(), None);
    let row = |app: &App| app.job_hud(false).unwrap().to_json()["c"][0].clone();
    let pending = row(&app);
    let progress = crate::nextest::Progress { done: 1, total: 2, failed: 0 };
    assert!(app.handle_drawn(Ev::JobOutput(key.into(), begun, Some(Readout::Tests(progress, vec![])))));
    let running = row(&app);
    assert!(running.to_string().contains("1/2"), "{running}");
    assert!(app.handle_drawn(Ev::JobOutput(key.into(), begun, Some(Readout::Tail(vec!["Summary [ 0.1s] 2 tests run".into()])))));
    let summary = row(&app);
    assert!(!summary.to_string().contains("1/2"), "{summary}");
    assert_eq!((&pending["p"]["key"], &summary["p"]["key"]), (&running["p"]["key"], &running["p"]["key"]));
}

#[test]
fn background_progress_shows_ci_before_the_jobs_block() {
    background_progress_before_counts(
        r#"until id=$(gh run list -q '.[0].databaseId' 2>/dev/null); do sleep 1; done; gh run watch "$id""#,
        "Refreshing run status every 30 seconds.\n",
    );
}

#[test]
fn background_progress_shows_ci_even_if_its_output_is_discarded() {
    for command in
        [r#"gh run watch "$id" > /dev/null"#, r#"gh run watch "$id" | tail"#, r#"gh run watch "$id" > relative.log"#, r#"gh run watch "$id" > "$log""#]
    {
        // Even a recognizable counter in the shell's own log is only a
        // plain tail; it is not the redirected runner's output.
        background_progress_before_counts(command, "JOBS\n✓ Build in 21s (ID 1)\n\n");
    }
}

#[test]
fn background_progress_keeps_the_literal_ci_run_poll_even_without_log_counts() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.tx = None; // Observe the registered watch without starting gh.
    app.agent_event(0, AgentEvent::Jobs(vec![("ci".into(), "Watch CI".into())]));
    start_background_job(&mut app, "ci", "gh run watch 123 > /dev/null", std::path::Path::new("/nonexistent/ci.output"));
    assert_eq!(app.watched.get("alice/ci"), Some(&None));
    assert_eq!(app.progress_jobs()[0].key, "alice/ci");
    let ci = "\nJOBS\n✓ Build in 21s (ID 1)\n* Test (ID 2)\n\n";
    app.watched.insert("alice/ci".into(), crate::app::ci::read_watch_tail(ci));
    let row = app.job_hud(false).unwrap().to_json().to_string();
    assert!(row.contains("Watch CI @alice") && row.contains("1/2"), "{row}");
}

fn start_background_job(app: &mut App, id: &str, command: &str, path: &std::path::Path) {
    use crate::runtime::member::AgentEvent;
    app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({"command": command, "run_in_background": true}) });
    app.agent_event(
        0,
        AgentEvent::ToolResult {
            id: id.into(),
            is_error: false,
            text: format!("Command running in background with ID: {id}. Output is being written to: {}.", path.display()),
        },
    );
}

fn background_progress_before_counts(command: &str, log: &str) {
    use crate::runtime::member::AgentEvent;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shell.output");
    let mut app = TerminalApp::new(app());
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    app.agent_event(0, AgentEvent::Jobs(vec![("run".into(), "Background run".into()), ("serve".into(), "Serve docs".into())]));
    start_background_job(&mut app, "run", command, &path);
    start_background_job(&mut app, "serve", "serve-docs", &dir.path().join("serve.output"));

    let check_row = |app: &TerminalApp| {
        let view = app.view();
        let jobs = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.jobs")));
        let rows = jobs.expect(command).to_json();
        let row = &rows["c"][0];
        assert_eq!(rows["c"].as_array().unwrap().len(), 1, "{rows}");
        assert_eq!(row["p"]["key"], "alice/run");
        let text = row.to_string();
        assert!(text.contains("Background run @alice") && text.contains("elapsed") && !text.contains("0/0"), "{text}");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 24)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let text = super::super::super::buffer_text(term.backend().buffer(), false);
        assert!(text.contains("└─ Background run @alice") && !text.contains("0/0") && !text.contains("└─ Serve docs"), "{text}");
    };
    // Neither log has produced bytes yet.
    check_row(&app);
    std::fs::write(&path, log).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(1)).unwrap();
    assert!(app.handle_drawn(rx.recv_timeout(Duration::from_secs(3)).unwrap()));
    assert_eq!(app.job_tail("alice/run"), log.lines().filter(|line| !line.is_empty()).collect::<Vec<_>>());
    assert!(app.job_ci("alice/run").is_none());
    assert!(app.job_tests("alice/run").is_none());
    assert!(!app.watched.contains_key("alice/run"));
    check_row(&app);
    let begun = app.agents[0].jobs[0].since;
    let late = app.job_readouts["alice/run"].clone();
    app.agent_event(0, AgentEvent::Jobs(vec![("serve".into(), "Serve docs".into())]));
    assert!(!app.handle_drawn(Ev::JobOutput("alice/run".into(), begun, late)));
    assert!(app.progress_jobs().is_empty());
}

#[test]
fn background_progress_rows_share_counters_and_open_the_job_in_both_views() {
    use crate::app::job_output::Readout;

    let mut app = TerminalApp::new(app());
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let jobs = [("first", "Earlier test"), ("ci", "Watch release CI"), ("test", "Run tests"), ("plain", "Serve")];
    app.agent_event(0, AgentEvent::Jobs(jobs.into_iter().map(|(id, name)| (id.into(), name.into())).collect()));
    let now = Instant::now();
    for (n, j) in app.agents[0].jobs.iter_mut().enumerate() {
        j.since = now - Duration::from_secs(30 - n as u64);
    }
    let ci = "\nJOBS\n✓ Build in 21s (ID 1)\nX Lint in 9s (ID 2)\n- Upload (ID 3)\n* Test (ID 4)\n* Package (ID 5)\n\n";
    app.job_readouts.insert("alice/ci".into(), crate::app::ci::read_watch_tail(ci).map(Readout::Ci));
    for key in ["alice/first", "alice/test"] {
        app.job_readouts.insert(key.into(), Some(Readout::Tests(crate::nextest::Progress { done: 7, total: 10, failed: 0 }, vec![])));
    }
    app.job_readouts.insert("alice/plain".into(), Some(Readout::Tail(vec!["ready".into()])));

    let rows = |app: &App| {
        let view = app.view();
        let dock = view.regions()[1].unwrap().child_nodes();
        let at = dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.jobs"))).unwrap();
        assert_eq!(dock[at - 1].props().get("role"), Some(&serde_json::json!("omp.hud.activity")));
        dock[at].to_json()["c"].as_array().unwrap().clone()
    };
    let idle = rows(&app);
    assert_eq!(idle.len(), 3);
    for (row, name, count) in [(&idle[0], "Watch release CI @alice", "3/5"), (&idle[1], "Run tests @alice", "7/10"), (&idle[2], "+1 more", "")] {
        let s = row.to_string();
        assert!(s.contains(name) && s.contains(count) && !s.contains("omp.hud.job.hook"), "{s}");
    }
    let failure = &idle[0]["c"][2]["p"]["spans"][1];
    assert_eq!(failure, &serde_json::json!({"t":" · 1 failed", "s":"error"}));
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(now);
    assert!(rows(&app).iter().all(|r| r.to_string().contains("omp.hud.job.hook")));

    let action = r#"{"ev":"action","sf":"s1","id":"dock.jobs.more","act":"click"}"#;
    let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{action}\x1b\\").into_bytes()]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(Msg::Peek(key), _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no overflow action") };
    assert_eq!(key, "alice/first");

    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = super::super::super::buffer_text(term.backend().buffer(), false);
    for want in ["├─ Watch release CI @alice 3/5 · 1 failed", "├─ Run tests @alice 7/10", "└─ +1 more"] {
        assert!(text.contains(want), "{want} missing from {text}");
    }
    let y = text.lines().position(|line| line.contains("├─ Watch release CI @alice")).unwrap() as u16;
    assert!(app.layout.hits.borrow().iter().any(|(area, m)| area.y == y && matches!(m, Msg::Peek(key) if key == "alice/ci")));

    let since = app.agents[0].jobs.iter().find(|j| j.id == "ci").unwrap().since;
    let readout = app.job_readouts["alice/ci"].clone();
    assert!(!app.handle_drawn(Ev::JobOutput("alice/ci".into(), since, readout)));
    app.agent_event(0, AgentEvent::Jobs(vec![("first".into(), "Earlier test".into()), ("test".into(), "Run tests".into())]));
    let new = rows(&app);
    assert_eq!(new.len(), 2);
    assert!(new[0].to_string().contains("Earlier test"));
    assert_eq!(idle[1]["p"]["key"], new[1]["p"]["key"]);
}

#[test]
fn a_background_subagent_is_a_job_card_in_the_tray() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let tray = |app: &App| {
        let view = app.view();
        view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
    };
    let card = |app: &App| tray(app)["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").cloned();
    // one in the foreground has no card: its member's card says it works
    let input = serde_json::json!({ "description": "Look", "subagent_type": "Explore" });
    app.agent_event(0, AgentEvent::ToolUse { id: "f1".into(), name: "Agent".into(), input });
    assert!(card(&app).is_none());
    app.agent_event(0, AgentEvent::ToolResult { id: "f1".into(), is_error: false, text: "found it".into() });
    // one sent to the background is a card from its launch to its report
    let input = serde_json::json!({ "description": "Review the branch", "subagent_type": "general-purpose", "run_in_background": true });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "Async agent launched successfully.".into() });
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.agent_event(0, AgentEvent::SubAgent { id: "t1".into(), doing: "Reading tui.rs".into(), last: "Read".into(), calls: 3 });
    let t = tray(&app);
    assert_eq!(t["p"]["quiet"], false);
    let c = card(&app).expect("the subagent's card");
    assert_eq!(
        (&c["p"]["ref"], &c["p"]["status"], &c["p"]["look"]),
        (&serde_json::json!("alice/t1"), &serde_json::json!("running"), &serde_json::json!(false))
    );
    let s = c.to_string();
    for want in [r#""text":"Review the branch""#, r#""text":"@alice""#, r#""k":"elapsed""#, r#""text":"Reading tui.rs · Read · 3 tool calls""#] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // what it does is words in the member cards' font, not a shell's output
    let doing = c["c"].as_array().unwrap().iter().find(|n| n["p"]["key"] == "doing").unwrap();
    assert_eq!((&doing["p"]["role"], &doing["c"][0]["p"]["role"]), (&serde_json::json!("omp.tray.doing"), &serde_json::json!("omp.tray.call")));
    // a click opens its member
    app.open("alice/t1");
    assert!(matches!(app.panel, Some((Panel::Member(0), _))));
    // its report ends the card
    app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: false, report: "Fine.".into() });
    assert!(card(&app).is_none());
    assert_eq!(tray(&app)["p"]["quiet"], true);
}

#[test]
fn a_command_of_several_lines_shows_whole_in_its_card() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let commit = "git commit -m \"$(cat <<'EOF'\nIndex: one read\nEOF\n)\"";
    app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({ "command": commit }) });
    app.agent_event(0, AgentEvent::ToolUse { id: "y".into(), name: "Bash".into(), input: serde_json::json!({ "command": "git log -1" }) });
    let n = app.entries.len();
    // the head has it as one line, the heredoc's first line in its place;
    // the card's body the whole of it
    assert_eq!(tool_line(&app.entries[n - 2].text).target, "git commit -m \"Index: one read\"");
    let cmd = command_node(&app.entries[n - 2]).expect("its command").to_json();
    assert_eq!((&cmd["k"], &cmd["p"]["text"], &cmd["p"]["lang"]), (&serde_json::json!("code"), &serde_json::json!(commit), &serde_json::json!("bash")));
    // one line: the head says it all
    assert!(command_node(&app.entries[n - 1]).is_none());
}

#[test]
fn a_background_ci_watch_reads_the_redirected_log_without_a_literal_run_id() {
    use crate::runtime::member::AgentEvent;

    let mut app = app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("ci.log");
    let command = format!(
        r#"id=$(gh run list --limit 1 --json databaseId -q '.[0].databaseId'); gh run watch "$id" --exit-status --interval 30 > '{}' 2>&1"#,
        log.display()
    );
    app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({"command": command, "run_in_background": true}) });
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Watch CI".into())]));
    std::fs::write(&log, "Refreshing run status every 30 seconds. Press Ctrl+C to quit.\n\n* main CI · 123\n\nJOBS\n✓ Build in 21s (ID 1)\nX Lint in 9s (ID 2)\n* Test (ID 3)\n\n").unwrap();
    std::fs::File::options().write(true).open(&log).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(1)).unwrap();
    let started = format!("Command running in background with ID: b1. Output is being written to: {}.", dir.path().join("shell.output").display());
    app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text: started });
    assert!(app.job_reader.is_some());
    let read = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(app.handle_drawn(read));

    let view = app.view();
    let dock = view.regions()[1].unwrap().to_json().to_string();
    assert!(dock.contains("1 failed · 1 running · 1 passed"), "the background card has no CI counts from the redirected log");
}

#[test]
fn a_shell_waiting_on_a_ci_run_shows_its_jobs() {
    use crate::app::ci::{Job as CiJob, State};
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let tray = |app: &App| {
        let view = app.view();
        view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).unwrap().to_json()
    };
    let wait = "until [ \"$(gh run view 5 -R o/r --json status -q .status)\" = completed ]; do sleep 30; done";
    app.agent_event(0, AgentEvent::ToolUse { id: "x".into(), name: "Bash".into(), input: serde_json::json!({"command": wait, "run_in_background": true}) });
    app.agent_event(0, AgentEvent::Jobs(vec![("b1".into(), "Wait for the run".into())]));
    let started = "Command running in background with ID: b1. Output is being written to: /nonexistent/b1.output.".to_owned();
    app.agent_event(0, AgentEvent::ToolResult { id: "x".into(), is_error: false, text: started });
    // collab reads the run itself; until gh answers, the card is as before
    assert!(app.watched.contains_key("alice/b1"));
    let job = |name: &str, state, why: &str| CiJob { name: name.into(), state, took: String::new(), link: String::new(), why: why.into() };
    let jobs = vec![job("build (linux)", State::Pass, ""), job("build (macos)", State::Running, ""), job("test", State::Fail, "Run cargo test")];
    let args = vec!["run".to_owned(), "view".to_owned(), "5".to_owned(), "-R".to_owned(), "o/r".to_owned()];
    app.handle(super::super::super::Ev::Run("alice/b1".into(), args.clone(), Some((jobs, false))));
    let t = tray(&app);
    let card = t["c"].as_array().unwrap().iter().find(|c| c["p"]["item"] == "job").expect("the job card");
    assert!(card.to_string().contains(r#""text":"1 failed · 1 running · 1 passed""#), "{card}");
    // its closer look: each job and its state, in a tail that scrolls
    app.peek = Some("alice/b1".into());
    let t = tray(&app);
    let peek = t["c"].as_array().unwrap().last().unwrap();
    let tail = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["role"] == "omp.tray.tail").expect("its tail");
    let p = tail.to_string();
    for want in ["build (linux)", "build (macos)", "Run cargo test"] {
        assert!(p.contains(want), "{want} missing: {p}");
    }
    // the shell ended: the next read forgets the run
    app.agent_event(0, AgentEvent::Jobs(Vec::new()));
    app.handle(super::super::super::Ev::Run("alice/b1".into(), args, None));
    assert!(!app.watched.contains_key("alice/b1"));
}

/// A collab that a member starts can find the member's `gh` first, which
/// tells the group around it of a run: its own query is marked.
#[cfg(unix)]
#[test]
fn collab_s_own_ci_query_is_no_run_of_a_member() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let gh = dir.path().join("gh");
    std::fs::write(&gh, "#!/bin/sh\necho '{\"jobs\":[{\"name\":\"inside '$COLLAB_RUN_INSIDE'\",\"status\":\"queued\"}]}'\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut app = app();
    app.paths.root = dir.path().to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.live_runs.gh = gh.into();
    app.read_run("alice/b1".into(), Vec::new(), std::time::Duration::ZERO, None);
    let super::super::super::Ev::Run(_, _, Some((jobs, _))) = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap() else { panic!("no jobs") };
    assert_eq!(jobs[0].name, "inside 1");
}

#[test]
fn the_members_are_tern_tray_over_the_composer() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    // past the welcome, which has no tray
    app.entry("robin", None, Kind::Mine, "hi".into(), String::new());
    let tray = |app: &App| {
        let view = app.view();
        let dock = view.regions()[1].unwrap().child_nodes().to_vec();
        let at = dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.tray"))).expect("the tray");
        // right after the status row it rides under, the composer next
        assert_eq!(dock[at - 1].props()["role"], "omp.hud.activity");
        assert_eq!(dock[at + 1].props()["role"], "omp.editor");
        dock[at].clone()
    };
    let idle = tray(&app);
    assert_eq!(idle.props()["quiet"], true);
    assert_eq!(idle.child_nodes()[0].props()["status"], "queued");
    app.agents[0].status = crate::agents::Status::Working;
    app.agents[0].since = Some(Instant::now());
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo build --release" }) });
    let working = tray(&app);
    assert_eq!(working.props()["quiet"], false);
    // omp's activity row over it: a spinner, the turn's time, how many work
    let row = |app: &App| {
        let view = app.view();
        view.regions()[1]
            .unwrap()
            .child_nodes()
            .iter()
            .find(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.activity")))
            .unwrap()
            .to_json()
            .to_string()
    };
    let r = row(&app);
    for want in [r#""role":"omp.working""#, r#""k":"spinner""#, r#""k":"elapsed""#, r#""text":"1 working""#] {
        assert!(r.contains(want), "{want} missing: {r}");
    }
    let activity: serde_json::Value = serde_json::from_str(&r).unwrap();
    let label = &activity["c"][0]["c"][0]["c"][3];
    assert_eq!(label["k"], "shimmer");
    assert_eq!(label["p"]["key"], "label");
    assert_eq!(label["p"]["role"], "omp.working.label");
    assert_eq!(label["p"]["mode"], "classic");
    assert_eq!(label["p"]["palette"], serde_json::json!({ "low": "dim", "mid": "muted", "high": "accent" }));
    // what each does is on its card, not again over it; who waits for the
    // person is there by name, its card perhaps out of view
    assert!(!r.contains("@alice Bash cargo build"), "{r}");
    let mut bob = crate::app::Agent::new("bob", std::env::temp_dir(), None, None);
    (bob.status, bob.since) = (crate::agents::Status::Asking, Some(Instant::now()));
    app.agents.push(bob);
    assert!(row(&app).contains(r#""text":"1 working · @bob waits for you""#), "{}", row(&app));
    app.agents[0].status = crate::agents::Status::Idle;
    assert!(row(&app).contains(r#""text":"@bob waits for you""#), "{}", row(&app));
    app.agents[0].status = crate::agents::Status::Working;
    app.agents.pop();
    // once tern holds the spinner's svg, the spinner is the bloom in pixels, lit from the centre out
    app.surface.spin = Some("spin-blob".into());
    let r = row(&app);
    assert!(r.contains(r#""role":"collab.spin""#) && r.contains("spin-blob") && !r.contains(r#""k":"spinner""#), "{r}");
    // round, and a pixel goes out completely
    assert!(SHEET.contains("\n[data-role='collab.spin'] rect { animation: collab-pix 1.6s steps(1, end) infinite;"));
    assert!(SHEET.contains("\n[data-role='collab.spin'] rect:nth-child(16) { animation-delay: -0.85s; }"));
    assert!(SHEET.contains("@keyframes collab-pix { 0% { opacity: 1; } 55%, 100% { opacity: 0; } }"));
    assert_eq!(SPIN.matches("<rect ").count(), 16);
    app.surface.spin = None;
    let card = &working.child_nodes()[0];
    let p = serde_json::to_string(&card.to_json()).unwrap();
    for want in [r#""ref":"alice""#, r#""status":"running""#, r#""text":"@alice""#, "cargo build", r#""id":"tray.stop=alice""#, r#""k":"elapsed""#] {
        assert!(p.contains(want), "{want} missing: {p}");
    }
    // a click on the card: its closer look inside the tray, its calls timed
    assert!(card.props().get("look").is_none());
    app.peek = Some("alice".into());
    let t = tray(&app);
    assert_eq!(t.props()["peek"], "alice");
    let peek = t.child_nodes().last().unwrap().to_json();
    assert_eq!((&peek["p"]["role"], &peek["p"]["ref"]), (&serde_json::json!("omp.tray.peek"), &serde_json::json!("alice")));
    let tail = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["role"] == "omp.tray.tail").expect("its calls");
    assert_eq!((&tail["c"][0]["p"]["state"], &tail["c"][0]["c"][1]["p"]["text"]), (&serde_json::json!("run"), &serde_json::json!("cargo build --release")));
    let p = peek.to_string();
    assert!(p.contains(r#""text":"Stop turn""#) && p.contains(r#""text":"Open""#) && p.contains(r#""text":"Steer""#), "{p}");
    // what it has cost so far, in a line under its head (poll 11)
    (app.agents[0].context, app.agents[0].window) = (150_000, 200_000);
    app.branches.insert("alice".into(), (2, 0));
    let calls = app.entries.iter().filter(|e| e.agent == Some(0) && matches!(e.kind, Kind::Tool(_))).count();
    let peek = tray(&app).child_nodes().last().unwrap().to_json();
    let facts = peek["c"].as_array().unwrap().iter().find(|c| c["p"]["key"] == "facts").expect("its facts");
    let text = format!("context 75% (150k of 200k tokens) · {calls} tool call{} · collab/alice 2 ahead", if calls == 1 { "" } else { "s" });
    // dim as a span: tern draws no text's tone there
    assert_eq!(facts["p"]["spans"], serde_json::json!([{ "t": text, "s": "dim" }]));
    // the tray is Tern's, as omp's: the sheet sets none of it
    assert!(!SHEET.contains("omp.tray") && !SHEET.contains(".sf-tray"));
    // Tern aligns the task pill over the tray, as it does for omp.
    assert!(!SHEET.contains("omp.hud.todo"));
    app.peek = None;
    assert!(tray(&app).props().get("peek").is_none());
    // the status bar holds no member: the tray has them
    let bar = extras(&app).to_string();
    assert!(!bar.contains("alice"), "{bar}");
    // a click opens the member's sheet at the right: its row, then
    // its stream following the newest; another click closes it
    app.open("alice");
    assert!(app.panel == Some((Panel::Member(0), 0)));
    let view = app.view();
    let sheet = &view.regions()[2].expect("the layer").child_nodes()[0];
    assert_eq!((&sheet.props()["side"], &sheet.props()["head"]), (&serde_json::json!("right"), &serde_json::json!("@alice")));
    let rows = sheet.child_nodes();
    assert_eq!((rows[0].kind(), rows[1].kind(), &rows[1].props()["stick"]), ("agent", "scroll", &serde_json::json!("end")));
    assert!(serde_json::to_string(&rows[1].to_json()).unwrap().contains("cargo build"));
    assert!(app.filter == Filter::All);
    app.open("alice");
    assert!(app.panel.is_none());
    // the card names the task the member holds, not one it reviews, by
    // its number alone, uncut; its title on hover
    let board = "task 97 (@bob, in review by @alice) [part of 72] Tern: the toast\ntask 98 (@alice) [part of 72] Tern: the tape";
    app.agents[0].model = Some("openai/gpt-6.2-astra".into());
    let node = tray_card(&app.agents[0], None, board).to_json();
    let task = node["c"][2]["c"].as_array().and_then(|c| c.iter().find(|c| c["p"]["key"] == "model").cloned()).expect("the task");
    assert_eq!(
        (&task["p"]["text"], &task["p"]["title"], &task["p"]["shrink"]),
        (&serde_json::json!("#98"), &serde_json::json!("Tern: the tape"), &serde_json::json!(0))
    );
    assert!(task["p"].get("truncate").is_none(), "{task}");
    let model = node["c"][2]["c"].as_array().unwrap().iter().find(|c| c["p"]["key"] == "runs").expect("the model");
    assert_eq!(model["p"]["title"], "gpt-6.2-astra");
    assert_eq!(model["c"][0]["p"]["text"], "gpt-6.2-astra");
    let card = serde_json::to_string(&node).unwrap();
    assert!(!card.contains("97") && card.contains(r#""wrap":"none""#), "{card}");
    // a task over its budget says what it cost, the card in warning tone
    app.agents[0].over = vec![(98, 4.5)];
    let card = serde_json::to_string(&tray_card(&app.agents[0], None, board).to_json()).unwrap();
    assert!(card.contains(r##""text":"#98 · $4.50 over budget""##) && card.contains(r#""tone":"warning""#), "{card}");
    app.agents[0].over.clear();
    // the Tape: a lane per member, a span per call, open while it runs
    app.tape = true;
    let tape = |app: &App| {
        let view = app.view();
        let layer = view.regions()[2].expect("the layer").to_json();
        let o = layer["c"].as_array().unwrap().iter().find(|n| n["p"]["role"] == "omp.overlay.tape").cloned().expect("the tape");
        assert_eq!((&o["p"]["size"], &o["p"]["modal"]), (&serde_json::json!("full"), &serde_json::json!(true)));
        o["c"][0].clone()
    };
    let t = tape(&app);
    assert_eq!(t["p"]["role"], "omp.tape");
    let lane = &t["c"][0];
    assert_eq!((&lane["p"]["ref"], &lane["p"]["status"]), (&serde_json::json!("alice"), &serde_json::json!("running")));
    let span = &lane["c"][0]["p"];
    assert!(span["state"] == "run" && span.get("t1").is_none() && span["label"].as_str().unwrap().contains("cargo build") && span["tool"] == "bash", "{span}");
    assert!(t["p"]["start"].as_u64().unwrap() <= span["t0"].as_u64().unwrap());
    app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: true, text: "error".into() });
    let span = tape(&app)["c"][0]["c"][0]["p"].clone();
    assert!(span["state"] == "err" && span["t1"].as_u64() >= span["t0"].as_u64(), "{span}");
    // a permission it waits on is a span too, open until answered; its
    // spend is the lane's meta
    assert!(tape(&app)["c"][0]["p"].get("meta").is_none());
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command":"git push"}),
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    let ix = *app.asks.front().unwrap();
    app.agents[0].on_turn_end(Some(1.2), 0);
    let lane = tape(&app)["c"][0].clone();
    let span = lane["c"][1]["p"].clone();
    assert!(span["state"] == "run" && span.get("t1").is_none() && span["label"] == "asks: Run a command: git push" && span["tool"] == "ask", "{span}");
    assert_eq!(lane["p"]["meta"], "$1.20");
    app.settle(ix, AskState::Denied);
    let span = tape(&app)["c"][0]["c"][1]["p"].clone();
    assert!(span["state"] == "err" && span["t1"].as_u64() >= span["t0"].as_u64(), "{span}");
}
