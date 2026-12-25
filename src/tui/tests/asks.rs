use super::*;

#[test]
fn a_claude_member_s_move_lines_call_is_allowed_once_as_its_mode_says() {
    use std::process::{Command, Stdio};
    let mut app = App::offline(&["mover"]);
    let moves = app.hub.moves.clone();
    // a program that reads its stdin to the end, as Claude Code does
    let mut reader = if cfg!(windows) { Command::new("findstr") } else { Command::new("cat") };
    if cfg!(windows) {
        reader.arg("x");
    }
    let mut child = reader.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    app.app.agents[0]
        .run_on(Box::new(crate::harness::claude::Claude::with_state(child, stdin, "mover", moves.clone(), app.app.hub.personal_mcp.clone()).unwrap()));
    let input = serde_json::json!({"source": "a.rs", "target": "b.rs"});
    // Claude Code 2.1.340's request, as a probe got it
    // the hook's mode comes in decision_reason (rules::MOVE_ASK)
    let ask = |app: &mut App, request: &str, call: &str, hook: &str| {
        let m = serde_json::json!({"type": "control_request", "request_id": request, "request": {
            "subtype": "can_use_tool", "tool_name": "mcp__collab__move_lines", "mcp_server": {"name": "collab", "source": "dynamic"},
            "display_name": "Move Lines", "input": input, "decision_reason": format!("{}{hook}", crate::rules::MOVE_ASK),
            "decision_reason_type": "hook", "decision_reason_hook_event": "PreToolUse", "tool_use_id": call}});
        let name = app.agents[0].name.clone();
        for e in crate::harness::claude::member_events(&app.hub.moves, &app.hub.personal_mcp, &name, None, m) {
            app.agent_event(0, e);
        }
    };
    // an allowed call goes on to its arguments, which are short here
    let data = tempfile::tempdir().unwrap();
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = crate::store::Session::new(db).unwrap();
    let allowed = |call: &str, input: &serde_json::Value| {
        let said = moves.call_allowed(&store, data.path(), "mover", call, input, &input.to_string()).unwrap_err();
        said.starts_with("Bad arguments for move_lines")
    };
    // auto: no card, allowed once, for that input only
    ask(&mut app, "q1", "toolu_tui_1", "auto");
    assert!(app.asks.is_empty());
    assert!(!allowed("toolu_tui_1", &serde_json::json!({"source": "a.rs", "target": "c.rs"})));
    ask(&mut app, "q2", "toolu_tui_2", "acceptEdits");
    assert!(allowed("toolu_tui_2", &input) && !allowed("toolu_tui_2", &input));
    // plan in collab or in the hook, or a mode not known: refused, nothing kept
    app.agents[0].planning = true;
    ask(&mut app, "q3", "toolu_tui_3", "auto");
    app.agents[0].planning = false;
    ask(&mut app, "q3b", "toolu_tui_3b", "plan");
    ask(&mut app, "q3c", "toolu_tui_3c", "bypassPermissions");
    assert!(app.asks.is_empty());
    assert!(["toolu_tui_3", "toolu_tui_3b", "toolu_tui_3c"].iter().all(|c| !allowed(c, &input)));
    // default in the hook while collab says auto: the card
    ask(&mut app, "q4", "toolu_tui_4", "default");
    assert_eq!(app.asks.len(), 1);
    assert!(!allowed("toolu_tui_4", &input));
    app.answer(false, false);
    // default in collab while the hook says auto: the card, and the person's answer
    app.opts.permission_mode = Some("default".into());
    ask(&mut app, "q5", "toolu_tui_5", "auto");
    assert_eq!(app.asks.len(), 1);
    app.answer(true, false);
    assert!(!allowed("toolu_tui_4", &input) && allowed("toolu_tui_5", &input));
    // a /stop ends an allowed call not yet run
    app.opts.permission_mode = None;
    ask(&mut app, "q6", "toolu_tui_6", "auto");
    app.agents[0].status = agents::Status::Working;
    app.agents[0].interrupt().unwrap();
    assert!(!allowed("toolu_tui_6", &input));
    // so does a mode change
    ask(&mut app, "q7", "toolu_tui_7", "auto");
    app.app.agents[0].leave_plan(&app.app.opts).unwrap();
    assert!(!allowed("toolu_tui_7", &input));
    // an answer that comes after a /stop allows nothing
    app.opts.permission_mode = Some("default".into());
    ask(&mut app, "q8", "toolu_tui_8", "default");
    app.agents[0].status = agents::Status::Working;
    app.agents[0].interrupt().unwrap();
    app.answer(true, false);
    assert!(!allowed("toolu_tui_8", &input));
    // nor does one of a turn that ended
    app.opts.permission_mode = None;
    ask(&mut app, "q9", "toolu_tui_9", "auto");
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(!allowed("toolu_tui_9", &input));
    // nor one Claude Code never got
    let mut ends = if cfg!(windows) { Command::new("cmd") } else { Command::new("true") };
    if cfg!(windows) {
        ends.args(["/C", "exit 0"]);
    }
    let mut gone = ends.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let mut stdin = gone.stdin.take().unwrap();
    gone.wait().unwrap();
    // a parallel test's fork holds a copy of the pipe's read end until it
    // execs: wait until no reader is left, so the answer's write fails;
    // at most 100 bytes, far below the pipe's capacity, so no write blocks
    let closed = (0..100).any(|_| match std::io::Write::write_all(&mut stdin, b"\n") {
        Ok(()) => {
            std::thread::sleep(Duration::from_millis(1));
            false
        }
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => true,
        Err(e) => panic!("writing to the exited process: {e}"),
    });
    assert!(closed, "the exited process's pipe still had a reader after 100 ms");
    app.app.agents[0]
        .run_on(Box::new(crate::harness::claude::Claude::with_state(gone, stdin, "mover", moves.clone(), app.app.hub.personal_mcp.clone()).unwrap()));
    ask(&mut app, "q10", "toolu_tui_10", "auto");
    // the answer goes on Claude's stdin thread: its failed write withdraws
    // the allowance there, after ask returns
    let start = std::time::Instant::now();
    while moves.allowed("mover", "toolu_tui_10") {
        assert!(start.elapsed() < Duration::from_secs(5), "the failed answer kept its allowance");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!allowed("toolu_tui_10", &input));
}

/// A member's program that keeps each answer it is given.
pub(super) struct Answers(pub(super) Arc<std::sync::Mutex<Vec<String>>>);

impl harness::Harness for Answers {
    fn send(&mut self, _: &str, _: &harness::Turn) -> io::Result<()> {
        Ok(())
    }
    fn compact(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn set_model(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }
    fn set_effort(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }
    fn set_mode(&mut self, _: &str) -> io::Result<()> {
        Ok(())
    }
    fn answer(&mut self, request_id: &str, answer: harness::Answer) -> io::Result<()> {
        self.0.lock().unwrap().push(match answer {
            harness::Answer::Allow { always, .. } => format!("{request_id} allow {always}"),
            harness::Answer::Deny(why) => format!("{request_id} deny {why}"),
        });
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

/// Claude Code 2.1.346 asks of collab's own tools in plan mode, its
/// --allowedTools aside: collab answers with no card and keeps
/// no ask; `ready` and `restart` wait for the plan's approval.
#[test]
fn a_claude_member_in_plan_mode_calls_collab_s_own_tools_with_no_card() {
    let mut app = App::offline(&["planner"]);
    let answers = Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Answers(answers.clone())));
    // the request as a loopback probe of Claude Code 2.1.346 in plan mode
    // got it: decision_reason_type "mode", no decision_reason
    let asked = |app: &mut App, request: &str, tool: &str, reason: Value| {
        let mut m = serde_json::json!({"type": "control_request", "request_id": request, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "mcp_server": {"name": "collab", "source": "dynamic"},
            "display_name": "Post", "input": {"text": "hi"}, "tool_use_id": format!("toolu_{request}")}});
        for (k, v) in reason.as_object().unwrap() {
            m["request"][k] = v.clone();
        }
        for e in crate::harness::claude::member_events(&app.hub.moves, &app.hub.personal_mcp, "planner", None, m) {
            app.agent_event(0, e);
        }
    };
    let ask = |app: &mut App, request: &str, tool: &str| asked(app, request, tool, serde_json::json!({"decision_reason_type": "mode"}));
    let taken = |answers: &Arc<std::sync::Mutex<Vec<String>>>| std::mem::take(&mut *answers.lock().unwrap());
    app.agents[0].planning = true;
    ask(&mut app, "p1", "mcp__collab__post");
    ask(&mut app, "p2", "mcp__collab__done");
    assert!(app.asks.is_empty());
    assert_eq!(taken(&answers), ["p1 allow false", "p2 allow false"]);
    ask(&mut app, "p3", "mcp__collab__ready");
    ask(&mut app, "p4", "mcp__collab__restart");
    ask(&mut app, "p5", "mcp__collab__move_lines");
    assert!(app.asks.is_empty());
    assert_eq!(
        taken(&answers),
        [
            format!("p3 deny `ready` {}", crate::runtime::server::IN_PLAN_MODE),
            format!("p4 deny `restart` {}", crate::runtime::server::IN_PLAN_MODE),
            // Move Lines' own refusal, unchanged: no hook's mode comes here
            "p5 deny Move Lines cannot verify the edit permission mode.".into(),
        ]
    );
    assert_eq!(crate::runtime::server::IN_PLAN_MODE, "cannot run in plan mode. The plan's approval ends plan mode. Call it after the approval.");
    // a person's MCP tool that collab forwards is refused as before
    ask(&mut app, "p6", "mcp__collab__fixture__echo");
    assert_eq!(taken(&answers), ["p6 deny mcp__collab__fixture__echo refused: this member has no MCP server settings."]);
    // the reason's type decides, not its words: "mode" with words is
    // answered; the words "mode" with no type, or a rule's ask, are cards
    asked(&mut app, "p10", "mcp__collab__post", serde_json::json!({"decision_reason_type": "mode", "decision_reason": "plan mode"}));
    assert_eq!(taken(&answers), ["p10 allow false"]);
    asked(&mut app, "p11", "mcp__collab__post", serde_json::json!({"decision_reason": "mode"}));
    let rule = serde_json::json!({"decision_reason_type": "hook", "decision_reason": format!("{}not yours", crate::rules::RULE_ASK)});
    asked(&mut app, "p12", "mcp__collab__post", rule);
    assert!(taken(&answers).is_empty());
    assert_eq!(app.asks.len(), 2);
    // Claude entered plan mode without Collab setting the member's mode.
    app.agents[0].planning = false;
    ask(&mut app, "p7", "mcp__collab__post");
    ask(&mut app, "p13", "mcp__collab__ask");
    ask(&mut app, "p14", "mcp__collab__ready");
    ask(&mut app, "p15", "mcp__collab__restart");
    assert_eq!(
        taken(&answers),
        [
            "p7 allow false".into(),
            "p13 allow false".into(),
            format!("p14 deny `ready` {}", crate::runtime::server::IN_PLAN_MODE),
            format!("p15 deny `restart` {}", crate::runtime::server::IN_PLAN_MODE),
        ]
    );
    assert_eq!(app.asks.len(), 2);
    // Another tool or after a /stop: the card, no answer.
    app.agents[0].planning = true;
    ask(&mut app, "p8", "Bash");
    app.agents[0].status = agents::Status::Working;
    app.agents[0].interrupt().unwrap();
    ask(&mut app, "p9", "mcp__collab__post");
    assert!(taken(&answers).is_empty());
    assert_eq!(app.asks.len(), 4);
}

/// A Claude member adds no task before its plan's approval.
/// Collab does not see EnterPlanMode: in an auto session, Claude Code's
/// plan-mode ask is the only sign. A session started in plan mode stays in
/// it after the approval: there, only a plan that waits refuses `task`.
#[test]
fn a_claude_member_adds_no_task_before_its_plan_s_approval() {
    for started_in_plan in [false, true] {
        let mut app = App::offline(&["planner"]);
        app.hub.set_person("robin");
        app.opts.permission_mode = started_in_plan.then(|| "plan".to_owned());
        let answers = Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Answers(answers.clone())));
        let ask = |app: &mut App, request: &str| {
            let m = serde_json::json!({"type": "control_request", "request_id": request, "request": {
                "subtype": "can_use_tool", "tool_name": "mcp__collab__task", "mcp_server": {"name": "collab", "source": "dynamic"},
                "display_name": "Task", "input": {"title": "Split the parser", "claim": true}, "tool_use_id": format!("toolu_{request}"),
                "decision_reason_type": "mode"}});
            for e in crate::harness::claude::member_events(&app.hub.moves, &app.hub.personal_mcp, "planner", None, m) {
                app.agent_event(0, e);
            }
            assert!(app.asks.is_empty(), "{started_in_plan}: no card");
            std::mem::take(&mut *answers.lock().unwrap())
        };
        let deny = |request: &str| vec![format!("{request} deny `task` {}", crate::runtime::server::IN_PLAN_MODE)];
        let allow = |request: &str| vec![format!("{request} allow false")];
        // after EnterPlanMode, before ExitPlanMode: no plan of collab's yet
        assert_eq!(ask(&mut app, "t1"), if started_in_plan { allow("t1") } else { deny("t1") });
        // its plan posted, waiting; then sent back
        crate::runtime::server::plan(&app.hub, "planner", "1. split the parser").unwrap();
        app.agents[0].planning = true;
        let last = app.hub.write(|s| s.last_ids()).unwrap().0;
        let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).unwrap();
        assert_eq!(ask(&mut app, "t2"), deny("t2"));
        assert_eq!(app.plan_settled(id, false), Some(false));
        assert_eq!(ask(&mut app, "t3"), deny("t3"));
        // approved: a session started in plan mode asks again, and may add
        assert_eq!(app.plan_settled(id, true), Some(true));
        if started_in_plan {
            assert_eq!(ask(&mut app, "t4"), allow("t4"));
        }
    }
}

#[test]
fn a_permission_request_is_not_repeated_in_the_stream() {
    let mut app = app();
    tool(&mut app, "1", "rm x");
    let input = serde_json::json!({ "command": "rm x" });
    app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null, why: String::new() });
    assert_eq!(app.asks.len(), 1);
    assert_eq!(shown(&app), ["Bash rm x"]);
}

#[test]
fn antigravity_permission_headings_show_the_action_not_raw_input() {
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    for (tool, input, text) in [
        ("read_file", serde_json::json!({"Path":"../main/src/lib.rs","EndLine":160}), "Read a file\n../main/src/lib.rs"),
        (
            "run_command",
            serde_json::json!({"CommandLine":"git status --short","toolSummary":"Inspect status","WaitMsBeforeAsync":1000}),
            "Run a command\ngit status --short",
        ),
    ] {
        app.agent_event(0, AgentEvent::Ask { request_id: tool.into(), tool: tool.into(), input: input.clone(), suggestions: Value::Null, why: String::new() });
        let ask = &app.entries[*app.asks.back().unwrap()];
        assert_eq!(ask.text, text);
        assert_eq!(ask.ask.as_ref().unwrap().input, input);
    }
    assert!(app.entries[*app.asks.back().unwrap()].detail.contains("git status --short"));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let frame = buffer_text(term.backend().buffer(), false);
    assert!(frame.contains("Read a file") && frame.contains("../main/src/lib.rs"), "{frame}");
    assert!(!frame.contains("EndLine"), "{frame}");
}

/// The first ask as each front end shows it: the terminal's frame, Tern's
/// card text and the Web card's.
fn ask_on_each_front_end(app: &mut App) -> [String; 3] {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let card = |app: &App| {
        let view = app.view();
        view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap().props().clone()
    };
    app.tern = true;
    let tern = card(app)["ask"]["text"].as_str().unwrap().to_owned();
    app.surface.browser = true;
    let web = card(app)["permission"]["literal"].as_str().unwrap().to_owned();
    (app.tern, app.surface.browser) = (false, false);
    [buffer_text(term.backend().buffer(), false), tern, web]
}

#[test]
fn an_ask_shows_every_line_of_its_command_on_each_front_end() {
    let secret = "ghp_0123456789abcdefABCDEF0123456789abcd";
    let command = format!("if git add -A; then\n\tGH_TOKEN={secret} git push\nfi\n");
    let lines = ["if git add -A; then", "    GH_TOKEN=ghp_…[secret] git push", "fi"];
    let (bash, agy) = (serde_json::json!({ "command": command }), serde_json::json!({ "CommandLine": command }));
    let (request_id, suggestions, why) = ("r".to_owned(), Value::Null, String::new());
    for event in [
        AgentEvent::Ask { request_id: request_id.clone(), tool: "Bash".into(), input: bash.clone(), suggestions: suggestions.clone(), why: why.clone() },
        AgentEvent::Ask { request_id: request_id.clone(), tool: "run_command".into(), input: agy.clone(), suggestions, why },
        AgentEvent::GroupCommandAsk { request_id: request_id.clone(), tool: "run_command".into(), input: agy },
        AgentEvent::RuleAsk { request_id, tool: "Bash".into(), input: bash.clone(), rule: "collab's rule: no".into() },
    ] {
        let mut app = app();
        app.agent_event(0, event);
        for shown in ask_on_each_front_end(&mut app) {
            let at = shown.find(lines[0]).unwrap_or_else(|| panic!("{shown}"));
            let rows: Vec<&str> = shown[at..].lines().take(3).map(str::trim_end).collect();
            assert_eq!(rows.len(), lines.len(), "{shown}");
            assert!(rows.iter().zip(lines).all(|(row, line)| row.trim() == line.trim() && row.ends_with(line)), "{rows:#?}");
            assert!(!shown.contains(&secret[4..]), "{shown}");
        }
        // the kept row has what the card shows
        app.ask_log.flush();
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT input FROM asks", 10_000, &mut out)).unwrap();
        assert!(out.contains("Run a command") && out.contains("git push") && !out.contains(&secret[4..]), "{out}");
    }
    // the call's heading in the stream keeps its one line
    assert_eq!(agents::summary("Bash", &bash, Path::new("/")), "Bash if git add -A; then");
    // a commit's message is not cut to its first line, as its heading is
    let commit = serde_json::json!({"command": "git commit -m \"$(cat <<'EOF'\nFix it\n\nWhy.\nEOF\n)\" && git log"});
    assert_eq!(crate::app::approval_text("Bash", &commit, Path::new("/")), format!("Run a command\n{}", commit["command"].as_str().unwrap()));
}

#[test]
fn an_ask_shows_a_command_s_hidden_characters_as_text() {
    let secret = "sk-ant-api03-AbCdEf0123456789xyz";
    let hidden = ('\0'..='\u{1f}')
        .filter(|c| !matches!(c, '\t' | '\n'))
        .chain('\u{7f}'..='\u{9f}')
        .chain(['\u{61c}', '\u{feff}', '\u{2028}', '\u{2029}', '\u{2060}'])
        .chain('\u{200b}'..='\u{200f}')
        .chain('\u{202a}'..='\u{202e}')
        .chain('\u{2066}'..='\u{2069}');
    for c in hidden {
        let mut app = app();
        let input = serde_json::json!({ "command": format!("ls\nA={c}{secret}{c} rm{c}") });
        app.agent_event(0, AgentEvent::RuleAsk { request_id: "r".into(), tool: "Bash".into(), input, rule: "no".into() });
        let escape = c.escape_default();
        for shown in ask_on_each_front_end(&mut app) {
            assert!(shown.contains(&format!("A={escape}sk-ant-…[secret]{escape} rm{escape}")), "{escape}: {shown}");
            assert!(!shown.contains(c) && !shown.contains("api03"), "{escape}: {shown}");
        }
        assert!(!app.entries[app.asks[0]].detail.contains(c), "{escape}: the rule's own body");
    }
    // nor does JSON's escape hide a credential in an MCP call's arguments
    let input = serde_json::json!({"q": [format!("\0{secret}\u{202e}")]});
    assert_eq!(crate::app::shown_input(&input, Value::to_string), r#"{"q":["\u0000sk-ant-…[secret]\u{202e}"]}"#);
    // a target of one line stays one line
    let input = serde_json::json!({"file_path": "a\u{202e}b"});
    assert_eq!(crate::app::approval_text("Read", &input, Path::new("/")), "Read a file\na\\u{202e}b");
    assert_eq!(crate::app::approval_line("Change files", "a\r\nb"), "Change files\na\\r\\nb");
}

#[test]
fn an_ask_s_row_says_how_many_lines_it_leaves_out() {
    for (text, row) in [
        ("docs · search", "docs · search"),
        ("Run a command\nls", "Run a command: ls"),
        ("Run a command\nls\npwd", "Run a command: ls … 1 more line"),
        ("Run a command\nls\n\npwd", "Run a command: ls … 2 more lines"),
    ] {
        assert_eq!(crate::app::ask_row(text), row);
    }
}

#[test]
fn antigravity_tool_runs_show_the_same_readable_actions() {
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    for (tool, input, label) in [
        ("run_command", serde_json::json!({"CommandLine":"git status","WaitMsBeforeAsync":10,"toolSummary":"Status"}), "run_command git status"),
        ("write_file", serde_json::json!({"Path":"notes.txt","Content":"New note"}), "write_file notes.txt"),
        ("edit_file", serde_json::json!({"Path":"notes.txt"}), "edit_file notes.txt"),
        ("call_mcp_tool", serde_json::json!({"ServerName":"collab","ToolName":"post","Arguments":{"body":"A note"}}), "post"),
        ("read_file", serde_json::json!({"Path":"notes.txt","StartLine":3,"EndLine":8}), "read_file notes.txt:3-8"),
    ] {
        app.agent_event(0, AgentEvent::ToolUse { id: tool.into(), name: tool.into(), input });
        assert_eq!(app.agents[0].doing.as_deref(), Some(label));
        // a new file's lines are added lines, as a Write's: its head counts them
        let count = if tool == "write_file" { "  +1" } else { "" };
        assert_eq!(app.entries.last().unwrap().text, format!("{label}{count}"));
        app.agent_event(0, AgentEvent::ToolResult { id: tool.into(), is_error: false, text: String::new() });
    }
    // the write is a change to the code: it stands alone, and the run starts again after it
    let last = app.entries.last().unwrap();
    assert_eq!(last.run + 1, 3);
    assert!(!last.hidden);
}

#[test]
fn a_pending_ask_outlives_the_streams_cut() {
    let mut app = app();
    while app.entries.len() < 100 {
        app.info("x".into());
    }
    let input = serde_json::json!({ "command": "rm x" });
    app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null, why: String::new() });
    // the stream grows past its bound: it is cut up to the ask, not past it
    while app.entries.len() < MAX_ENTRIES {
        app.info("x".into());
    }
    app.info("x".into());
    assert_eq!(app.asks.iter().copied().collect::<Vec<_>>(), [0]);
    assert!(matches!(app.entries[0].kind, Kind::Ask(AskState::Pending)) && app.entries[0].ask.is_some());
    // and once answered, the next cut drops it with the oldest half
    app.asks.pop_front();
    app.settle(0, AskState::Allowed);
    while app.entries.len() < MAX_ENTRIES {
        app.info("x".into());
    }
    app.info("x".into());
    assert!(app.asks.is_empty() && app.entries.len() == MAX_ENTRIES / 2 + 1);
}

#[test]
fn a_full_stream_keeps_pending_asks_and_moves_open_messages() {
    let mut app = app();
    for request_id in ["first", "second"] {
        app.agent_event(
            0,
            AgentEvent::Ask {
                request_id: request_id.into(),
                tool: "Bash".into(),
                input: serde_json::json!({"command": "ls"}),
                suggestions: serde_json::Value::Null,
                why: String::new(),
            },
        );
        app.info("after ask".into());
    }
    let expired = app.entry("bob", None, Kind::Post { to_me: true }, "expired".into(), String::new());
    app.unread.push(expired);
    for _ in 0..2 {
        while app.entries.len() < MAX_ENTRIES - 1 {
            app.info("ordinary entry".into());
        }
        let open = app.entry("bob", None, Kind::Post { to_me: true }, "open message".into(), String::new());
        app.unread.push(open);
        app.reading = Some(open);
        app.info("newest".into());

        assert_eq!(app.entries.len(), MAX_ENTRIES / 2 + 1);
        assert_eq!(app.asks.iter().copied().collect::<Vec<_>>(), [0, 1]);
        assert_eq!(app.unread, [MAX_ENTRIES / 2 - 1]);
        assert_eq!(app.reading, app.unread.first().copied());
        assert_eq!(app.entries[app.unread[0]].text, "open message");
    }
    for request_id in ["first", "second"] {
        let i = app.asks.pop_front().unwrap();
        assert_eq!(app.entries[i].ask.as_ref().unwrap().request_id, request_id);
        app.settle(i, AskState::Denied);
        assert!(matches!(app.entries[i].kind, Kind::Ask(AskState::Denied)));
    }
}

/// Each card shown leaves one asks row with its source, reason and answer,
/// and `query` reads it; a card never shown leaves none.
#[test]
fn each_card_shown_leaves_one_asks_row_with_its_answer() {
    let mut app = app();
    let ask = |id: &str, tool: &str, why: &str| AgentEvent::Ask {
        request_id: id.into(),
        tool: tool.into(),
        input: serde_json::json!({"command": "git push origin main", "file_path": "src/a.rs"}),
        suggestions: Value::Null,
        why: why.into(),
    };
    // a plan goes to the group, not a card: not counted twice
    app.agent_event(0, ask("plan", "ExitPlanMode", ""));
    app.agent_event(0, ask("p1", "Bash", "classifier: pushes to the default branch"));
    app.answer(true, false);
    app.agent_event(0, ask("p2", "Bash", "classifier: pushes to the default branch"));
    app.answer(true, true);
    app.agent_event(
        0,
        AgentEvent::RuleAsk {
            request_id: "r1".into(),
            tool: "Write".into(),
            input: serde_json::json!({"file_path": "/home/x/.zshrc", "content": "x"}),
            rule: "collab's rule: not yours".into(),
        },
    );
    app.answer(false, false);
    app.agent_event(0, AgentEvent::FileChangeAsk { request_id: "f1".into(), tool: "apply_patch".into(), input: Value::Null, target: "src/a.rs".into() });
    app.answer(false, false);
    app.agent_event(0, AgentEvent::GroupCommandAsk { request_id: "c1".into(), tool: "run_command".into(), input: serde_json::json!({"CommandLine": "ls"}) });
    app.agent_event(0, AgentEvent::AskWithdrawn { request_id: "c1".into() });
    app.agent_event(
        0,
        AgentEvent::McpAsk {
            request_id: "m1".into(),
            tool: "mcp__docs__search".into(),
            input: serde_json::json!({"text": "token sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}),
            server: "docs".into(),
            target: crate::mcp_tools::sent_at("docs", "https://mcp.example.invalid/v1", "search"),
            name: "search".into(),
            warning: false,
        },
    );
    app.answer(true, false);
    // a Move Lines call in default mode is the one that shows a card
    app.hub.moves.asked("alice", "v1", "toolu_v1", Some("default"));
    app.agent_event(0, ask("v1", "mcp__collab__move_lines", "hook: move"));
    // drawn more than once: still one row each (Tern: tsp's
    // a_tern_card_drawn_again_keeps_one_asks_row)
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    for _ in 0..2 {
        term.draw(|f| app.draw(f)).unwrap();
    }
    app.ask_log.flush();
    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT member, tool, source, reason, outcome, answered_at IS NULL FROM asks ORDER BY id", 10_000, &mut out)).unwrap();
    let rows: Vec<&str> = out.lines().skip(1).collect();
    assert_eq!(
        rows,
        [
            "alice | Bash | provider | classifier: pushes to the default branch | allowed | false",
            "alice | Bash | provider | classifier: pushes to the default branch | always | false",
            "alice | Write | rule | collab's rule: not yours | denied | false",
            "alice | apply_patch | files |  | denied | false",
            "alice | run_command | commands |  | withdrawn | false",
            "alice | mcp__docs__search | mcp |  | allowed | false",
            "alice | mcp__collab__move_lines | move | hook: move | NULL | true",
        ],
        "{out}"
    );
    // the card's line only, masked: no argument the card hides
    out.clear();
    app.hub.read(|s| s.query("SELECT input FROM asks WHERE source = 'provider'", 10_000, &mut out)).unwrap();
    assert!(out.contains("git push origin main") && !out.contains("src/a.rs"), "{out}");
    // a provider's reason is masked as the card is
    app.agent_event(0, ask("s1", "Bash", "classifier: sends sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"));
    app.ask_log.flush();
    out.clear();
    app.hub.read(|s| s.query("SELECT reason FROM asks WHERE id = (SELECT MAX(id) FROM asks)", 10_000, &mut out)).unwrap();
    assert!(out.contains("classifier: sends") && !out.contains("AAAAAAAAAAAAAAAA"), "{out}");
    app.answer(false, false);
    // a URL's query and fragment stay out of both columns: a sign-in
    // return's code and state, an access token
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "w1".into(),
            tool: "WebFetch".into(),
            input: serde_json::json!({"url": "http://localhost:1455/auth/callback?code=FAKECODE123&state=FAKESTATE456", "prompt": "read it"}),
            suggestions: Value::Null,
            why: "classifier: opens https://example.invalid/cb#access_token=FAKETOKEN789".into(),
        },
    );
    app.answer(false, false);
    app.ask_log.flush();
    out.clear();
    app.hub.read(|s| s.query("SELECT input, reason FROM asks WHERE tool = 'WebFetch'", 10_000, &mut out)).unwrap();
    assert!(out.contains("localhost:1455/auth/callback…") && out.contains("example.invalid/cb…"), "{out}");
    assert!(!["FAKECODE123", "FAKESTATE456", "FAKETOKEN789"].iter().any(|v| out.contains(v)), "{out}");

    // a restart answers nothing: the open card is withdrawn on the screen,
    // its row stays without an answer
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = app.paths.data.clone();
    next.hub = app.hub.clone();
    assert!(next.restore());
    next.ask_log.flush();
    out.clear();
    next.hub.read(|s| s.query("SELECT COUNT(*) FROM asks WHERE outcome IS NULL", 10_000, &mut out)).unwrap();
    assert_eq!(out, "COUNT(*)\n1");
}

/// A row collab cannot write neither hides the card nor holds its answer.
#[test]
fn a_card_shows_and_answers_when_its_row_cannot_be_written() {
    use crate::platform::log::Target;

    let mut app = app();
    let other = app.paths.data.join("other.log");
    let other_log = Target::open(&other).unwrap();
    let _other = other_log.enter();
    let path = app.paths.data.join("collab.log");
    let project_log = Target::open(&path).unwrap();
    let scope = project_log.enter();
    app.hub.write(|s| s.exec("DROP TABLE asks")).unwrap();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let ix = *app.asks.front().expect("the card is shown");
    app.answer(true, false);
    assert!(app.asks.is_empty() && matches!(app.entries[ix].kind, Kind::Ask(AskState::Allowed)));
    // the writer goes on after the failed row
    drop(scope);
    app.ask_log.flush();
    assert!(std::fs::read_to_string(path).unwrap().contains("could not keep @alice's ask:"));
    assert_eq!(std::fs::read_to_string(other).unwrap(), "");
}

/// While another holds the group's lock, a card opens and its answer goes
/// on; its row is written once the lock is free.
#[test]
fn a_card_opens_and_answers_while_the_group_lock_is_held() {
    use std::sync::mpsc;
    let mut app = app();
    let (held_tx, held) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let hub = app.hub.clone();
    let holder = std::thread::spawn(move || {
        hub.read(|_| {
            held_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        })
    });
    held.recv().unwrap();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: Value::Null,
            why: "classifier: lists".into(),
        },
    );
    let ix = *app.asks.front().expect("the card is shown under the lock");
    app.answer(true, false);
    assert!(app.asks.is_empty() && matches!(app.entries[ix].kind, Kind::Ask(AskState::Allowed)));
    release.send(()).unwrap();
    holder.join().unwrap();
    app.ask_log.flush();
    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT tool, reason, outcome FROM asks", 10_000, &mut out)).unwrap();
    assert_eq!(out, "tool | reason | outcome\nBash | classifier: lists | allowed");
}

#[test]
fn a_collab_permission_and_status_name_the_action_without_json() {
    let mut app = app();
    let input = serde_json::json!({"id": 952, "reopen": true, "note": "A different writer takes it"});
    app.agent_event(0, AgentEvent::ToolUse { id: "c1".into(), name: "mcp__collab__drop".into(), input: input.clone() });
    assert_eq!(app.agents[0].doing.as_deref(), Some("Return task 952: A different writer takes it"));
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "c1".into(), tool: "mcp__collab__drop".into(), input: input.clone(), suggestions: Value::Null, why: String::new() },
    );
    let ask = &app.entries[*app.asks.front().unwrap()];
    assert_eq!((ask.text.as_str(), ask.detail.as_str()), ("Return task 952: A different writer takes it", "Return task 952: A different writer takes it"));
    assert_eq!(ask.ask.as_ref().unwrap().input, input, "the approval keeps the original input");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = buffer_text(term.backend().buffer(), false);
    assert!(
        terminal.contains("Return task 952: A different writer takes it") && !terminal.contains("mcp__collab__") && !terminal.contains("{\""),
        "{terminal}"
    );
}

#[test]
fn a_move_lines_call_shows_in_the_stream_with_its_paths_and_range_not_its_guards() {
    let mut app = app();
    app.opts.permission_mode = Some("default".into());
    let input = serde_json::json!({"source": "src/a.rs", "first": 3, "last": 9, "first_text": "fn secret_guard() {", "last_text": "}", "target": "src/b.rs", "at": "end"});
    app.agent_event(0, AgentEvent::ToolUse { id: "m1".into(), name: "mcp__collab__move_lines".into(), input: input.clone() });
    let line = "Move 7 lines: src/a.rs:3–9 to src/b.rs";
    let call = app.entries.iter().find(|e| matches!(e.kind, Kind::Tool(_))).expect("a Move Lines call is no quiet collab call");
    assert_eq!((call.text.as_str(), call.detail.as_str()), (line, ""));
    // the hook saw default too (claude::member_events keeps it so)
    app.hub.moves.asked(&app.agents[0].name, "m1", "toolu_card_1", Some("default"));
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "m1".into(), tool: "mcp__collab__move_lines".into(), input, suggestions: Value::Null, why: String::new() },
    );
    let ask = &app.entries[*app.asks.front().unwrap()];
    assert_eq!((ask.text.as_str(), ask.detail.as_str()), (line, line));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = buffer_text(term.backend().buffer(), false);
    assert!(terminal.contains(line) && !terminal.contains("secret_guard"), "{terminal}");
    // a range out of bounds or reversed draws, as no lines
    let dir = std::path::Path::new(".");
    let huge = serde_json::json!({"source": "a", "first": 1, "last": u64::MAX, "target": "b"});
    assert_eq!(agents::summary("mcp__collab__move_lines", &huge, dir), format!("Move {} lines: a:1–{} to b", u64::MAX - 1, u64::MAX));
    let back = serde_json::json!({"source": "a", "first": 9, "last": 3, "target": "b", "at": "end"});
    assert_eq!(agents::summary("mcp__collab__move_lines", &back, dir), "Move 0 lines: a:9–3 to b");
}

#[test]
fn collab_permissions_distinguish_opposite_verdicts_and_show_full_post() {
    let dir = std::path::Path::new(".");
    let call = |name, input| agents::summary(name, &input, dir);
    let approve = serde_json::json!({"id": 9, "approve": true, "plan": false, "note": "looks good"});
    let reject = serde_json::json!({"id": 9, "approve": false, "plan": true, "note": "looks good"});
    assert_eq!(call("mcp__collab__review", approve), "Approve task 9: looks good");
    assert_eq!(call("mcp__collab__review", reject), "Send back plan 9: looks good");
    assert_eq!(call("mcp__collab__vote", serde_json::json!({"id": 3, "option": "No", "reason": "not safe"})), "Vote in poll 3 for No: not safe");
    assert_eq!(
        call("mcp__collab__metric", serde_json::json!({"task": 4, "name": "speed", "value": 12.5, "unit": "ms"})),
        "Record task 4 metric speed: 12.5 ms"
    );

    let mut app = app();
    let input = serde_json::json!({"kind": "finding", "body": "First line\nSecond line with the reason"});
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "p1".into(), tool: "mcp__collab__post".into(), input: input.clone(), suggestions: Value::Null, why: String::new() },
    );
    let ask = &app.entries[*app.asks.front().unwrap()];
    assert_eq!(ask.text, "Post finding: First line");
    assert_eq!(ask.detail, "Post finding: First line\n\nFirst line\nSecond line with the reason");
    assert_eq!(ask.ask.as_ref().unwrap().input, input);
    let prompt = app.ask_lines(80).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(prompt.contains("Second line with the reason"), "{prompt}");
}

#[test]
fn always_allowed_is_the_group_s_and_not_asked_again() {
    let mut app = App::offline(&["alice", "bob"]);
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("unused.sock"));
    std::fs::create_dir_all(&app.paths.data).unwrap();
    let ask = |app: &mut App, i: usize| {
        let suggestions = serde_json::json!([{ "type": "addRules", "behavior": "allow", "destination": "session",
                "rules": [{ "toolName": "Bash", "ruleContent": "cargo test:*" }] }]);
        let input = serde_json::json!({ "command": "cargo test -q" });
        app.agent_event(i, AgentEvent::Ask { request_id: format!("r{i}"), tool: "Bash".into(), input, suggestions, why: String::new() });
    };
    ask(&mut app, 0);
    assert_eq!(app.asks.len(), 1);
    // Ctrl+A: kept for the group, as --allowedTools takes it
    app.answer(true, true);
    assert_eq!(permissions::allowed(&app.paths), ["Bash(cargo test:*)"]);
    // another member's same request is allowed unasked
    ask(&mut app, 1);
    assert!(app.asks.is_empty());
    // a plain allow keeps nothing
    assert_eq!(permissions::allow_rules(&serde_json::Value::Null), Vec::<String>::new());
}

/// A local server's card shows its program and each argument as pinned,
/// quoted, not escaped a second time.
#[test]
fn an_mcp_card_of_a_local_server_shows_its_command_as_pinned() {
    let mut app = App::offline(&["alice"]);
    let command = crate::mcp::stdio::shown("/opt/bin/server", &["a b".into(), "x\u{200b}".into()]);
    app.agent_event(
        0,
        AgentEvent::McpAsk {
            request_id: "c1".into(),
            tool: "mcp__local__peek".into(),
            input: serde_json::json!({}),
            server: "local".into(),
            target: crate::mcp_tools::sent_by("local", &command, "peek"),
            name: "peek".into(),
            warning: false,
        },
    );
    let card = &app.entries[*app.asks.front().unwrap()];
    assert_eq!(
        card.detail,
        format!(
            "local · peek\n\nSend to MCP server local, command \"/opt/bin/server\" \"a b\" \"x\\u{{200b}}\", tool peek\n{}\nArguments: {{}}",
            crate::mcp_tools::APPROVAL_SCOPE
        )
    );
}

/// An MCP call's card names where it goes as the member pinned it, and
/// the arguments sent and the scope of the lasting choice.
#[test]
fn an_mcp_card_shows_its_pinned_target_and_arguments() {
    let mut app = App::offline(&["alice"]);
    let input = serde_json::json!({"text": "hello"});
    app.agent_event(
        0,
        AgentEvent::McpAsk {
            request_id: "c1".into(),
            tool: "mcp__docs__search".into(),
            input: input.clone(),
            server: "docs".into(),
            target: crate::mcp_tools::sent_at("docs", "https://mcp.example.invalid/v1", "search"),
            name: "search".into(),
            warning: false,
        },
    );
    let ix = *app.asks.front().unwrap();
    let card = &app.entries[ix];
    assert_eq!(
        card.detail,
        format!(
            "docs · search\n\nSend to MCP server docs at https://mcp.example.invalid:443/v1, tool search\n{}\nArguments: {{\"text\":\"hello\"}}",
            crate::mcp_tools::APPROVAL_SCOPE
        )
    );
    let ask = card.ask.as_ref().unwrap();
    assert_eq!((ask.request_id.as_str(), &ask.input, &ask.suggestions), ("c1", &input, &Value::Null));
    let shown = app.ask_lines(100).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(shown.contains("https://mcp.example.invalid:443/v1, tool search") && shown.contains("Always Allow"), "{shown}");
    app.answer(true, true);
    assert!(app.asks.is_empty());
}

/// An MCP card names the server as the person added it and the tool as
/// the server lists it, escaped as at add, on every platform: never the
/// full name the model calls. An Antigravity member's own line of the
/// call takes the same names.
#[test]
fn an_mcp_card_and_its_line_name_the_server_and_the_tool() {
    let ask = |request_id: &str, tool: &str, server: &str, name: &str| AgentEvent::McpAsk {
        request_id: request_id.into(),
        tool: tool.into(),
        input: serde_json::json!({}),
        server: server.into(),
        target: crate::mcp_tools::sent_at(server, "https://mcp.example.invalid/v1", name),
        name: name.into(),
        warning: false,
    };
    // OpenAI's full name, then Claude Code's and Antigravity's: both call through collab's server
    for (harness, full) in [
        (harness::Kind::OpenAi, "mcp__stoolap__version"),
        (harness::Kind::Claude, "mcp__collab__stoolap__version"),
        (harness::Kind::Antigravity, "mcp__collab__stoolap__version"),
    ] {
        let mut app = App::offline(&["alice"]);
        app.agents[0].harness = harness;
        app.agent_event(0, ask("c1", full, "stoolap", "version"));
        let card = &app.entries[*app.asks.front().unwrap()];
        assert_eq!(card.text, "stoolap · version", "{harness:?}");
        assert!(card.detail.starts_with("stoolap · version\n\nSend to MCP server stoolap at https://mcp.example.invalid:443/v1, tool version\n"));
        let shown = app.ask_lines(100).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
        assert!(shown.contains("stoolap · version") && !shown.contains("mcp__"), "{shown}");
    }

    // a tool's name as the server lists it is escaped, as add shows it
    let mut app = App::offline(&["alice"]);
    app.agent_event(0, ask("c1", "mcp__stoolap__ver\u{200b}sion", "stoolap", "ver\u{200b}sion"));
    assert_eq!(app.entries[*app.asks.front().unwrap()].text, "stoolap · ver\\u{200b}sion");

    // an Antigravity member's own line of the call, from ACP as its
    // harness names it, under another id than its card's
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, _log) = crate::mcp::fake::serve(crate::mcp::fake::recorded("call_json"));
    crate::mcp_config::save(&dir, "fixture", &url, None, &[crate::mcp::fake::echo()]).unwrap();
    let db = stoolap::Database::open("memory://").unwrap();
    crate::store::init_schema(&db).unwrap();
    let mut app = App::offline(&["alice"]);
    crate::runtime::forward::list(&app.hub.personal_mcp, &crate::store::Session::new(db).unwrap(), Some(&dir), 0, "alice", &AtomicBool::new(false), drop);
    app.agents[0].harness = harness::Kind::Antigravity;
    let input = serde_json::json!({"ServerName": "collab", "ToolName": "fixture__fixture_echo", "Arguments": {"text": "hi"}});
    let (name, input) = crate::runtime::forward::acp_line(&app.hub.personal_mcp, "alice", "call_mcp_tool".into(), input);
    app.agent_event(0, AgentEvent::ToolUse { id: "step-7".into(), name, input });
    app.agent_event(0, ask("acp-1", "mcp__collab__fixture__fixture_echo", "fixture", "fixture_echo"));
    assert_eq!(app.entries[*app.asks.front().unwrap()].text, "fixture · fixture_echo");
    let lines: Vec<&str> = app.entries.iter().map(|e| e.text.as_str()).collect();
    assert!(lines.contains(&"fixture · fixture_echo {\"text\":\"hi\"}"), "{lines:?}");
    assert!(lines.iter().all(|l| !l.contains("__")), "{lines:?}");
}

#[test]
fn antigravity_command_approval_only_persists_on_its_scoped_card() {
    let mut app = App::offline(&["alice"]);
    let tmp = tempfile::tempdir().unwrap();
    app.paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    app.paths.make_data().unwrap();
    app.agents[0].harness = harness::Kind::Antigravity;
    let command = || AgentEvent::GroupCommandAsk { request_id: "1".into(), tool: "run_command".into(), input: serde_json::json!({"CommandLine":"git status"}) };
    app.agent_event(0, command());
    let card = app.ask_lines(80).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(card.contains(AGY_COMMAND_ANSWERS[1].0) && card.contains(AGY_COMMAND_WARNING), "{card}");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let now = Instant::now();
    let press = |term: &mut ratatui::Terminal<_>, app: &mut App, key| {
        term.draw(|f| app.draw_at(f, now)).unwrap();
        app.key_at(key, now + Duration::from_millis(300));
    };
    press(&mut term, &mut app, KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert!(app.asks.is_empty());
    assert!(!permissions::antigravity_commands_allowed(&app.paths.data));

    app.agent_event(0, AgentEvent::Ask { request_id: "2".into(), tool: "read_file".into(), input: Value::Null, suggestions: Value::Null, why: String::new() });
    let always = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    press(&mut term, &mut app, always);
    assert_eq!(app.asks.len(), 1);
    assert!(!permissions::antigravity_commands_allowed(&app.paths.data));
    app.answer(false, false);

    app.agent_event(0, command());
    press(&mut term, &mut app, always);
    assert!(app.asks.is_empty());
    assert!(permissions::antigravity_commands_allowed(&app.paths.data));
    assert!(permissions::allowed(&app.paths).is_empty());
}

#[test]
fn an_expired_antigravity_card_withdraws_only_its_own_approval() {
    check_forwarded_approval(false);
}

#[test]
fn a_forwarded_approval_keeps_its_reply_channel_when_history_trims() {
    check_forwarded_approval(true);
}

fn check_forwarded_approval(trim: bool) {
    use crate::runtime::forward::{Card, EXPIRED};
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    app.agents[0].status = Status::Working;
    let (send1, recv1) = mpsc::channel();
    let (send2, recv2) = mpsc::channel();
    for (id, answer) in [("first", send1), ("second", send2)] {
        if trim && id == "second" {
            while app.entries.len() < MAX_ENTRIES {
                app.info("ordinary entry".into());
            }
        }
        let event = AgentEvent::McpAsk {
            request_id: id.into(),
            tool: "mcp__collab__fixture__echo".into(),
            input: serde_json::json!({"text":"hi"}),
            target: crate::mcp_tools::sent_at("fixture", "http://127.0.0.1:8000/mcp", "echo"),
            server: "fixture".into(),
            name: "echo".into(),
            warning: false,
        };
        app.handle(Ev::Forwarded("alice".into(), Card::Ask { event: Box::new(event), answer, warning: id == "second", stop: Default::default() }));
    }
    if trim {
        assert_eq!(app.entries.len(), MAX_ENTRIES / 2 + 1);
    }
    assert_eq!(app.asks.len(), 2);
    app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: true }));
    assert_eq!(app.asks.len(), 1);
    assert!(app.entries.iter().any(|e| e.text.contains(EXPIRED)));
    assert!(app.entries[app.asks[0]].detail.contains("previous call's result is unknown"));
    assert!(matches!(recv1.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    app.answer(true, true);
    assert_eq!(recv2.try_recv(), Ok(crate::mcp_tools::Approval::Always));
    assert!(app.asks.is_empty());
}

/// A call under a saved approval asks the screen as a card would show:
/// it goes while its member works, not after /stop, a stop of the call,
/// or its turn's end.
#[test]
fn a_saved_mcp_call_goes_only_while_its_member_works() {
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    let ask = |app: &mut App, stopped: bool| {
        let (answer, got) = mpsc::channel();
        app.handle(Ev::Forwarded("alice".into(), Card::Saved { answer, stop: Arc::new(AtomicBool::new(stopped)) }));
        got.try_recv().ok()
    };
    app.agents[0].status = Status::Working;
    assert_eq!(ask(&mut app, false), Some(Approval::Once));
    assert_eq!(ask(&mut app, true), None);
    app.agents[0].stopped = true;
    assert_eq!(ask(&mut app, false), None);
    app.agents[0].stopped = false;
    app.agents[0].status = Status::Idle;
    assert_eq!(ask(&mut app, false), None);
    assert!(app.asks.is_empty() && !app.entries.iter().any(|e| e.ask.is_some()));
}

#[test]
#[cfg(unix)]
fn a_rule_s_ask_shows_the_change_and_allows_only_that_call() {
    use std::process::{Command, Stdio};
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("unused.sock"));
    std::fs::create_dir_all(&app.paths.data).unwrap();
    // what collab answers Claude Code, line by line
    let said = dir.path().join("said.jsonl");
    let mut child = Command::new("sh").arg("-c").arg("cat > \"$0\"").arg(&said).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(child, stdin, "alice").unwrap()));
    let check = dir.path().join("check");
    std::fs::write(&check, "cargo test -q\n").unwrap();
    let rule = format!("collab's rule: {} is collab's, not yours to change: post what should change in it, or ask the person", check.display());
    // Claude Code 2.1.340's request, as a probe got it: the
    // hook's reason comes in decision_reason
    let ask = |app: &mut App, request: &str, tool: &str, input: &Value| {
        let m = serde_json::json!({"type": "control_request", "request_id": request, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "display_name": tool, "input": input, "description": "check",
            "decision_reason": format!("{}{rule}", crate::rules::RULE_ASK), "decision_reason_type": "hook",
            "decision_reason_hook_event": "PreToolUse", "decision_reason_hook_source": "settings", "tool_use_id": format!("toolu_{request}")}});
        for e in crate::harness::claude::events(m) {
            app.agent_event(0, e);
        }
    };
    let edit = serde_json::json!({"file_path": check, "old_string": "cargo test -q", "new_string": "cargo nextest run"});
    ask(&mut app, "q1", "Edit", &edit);
    assert_eq!(app.asks.len(), 1);
    // the card: the rule, then the change itself; tern shows what follows its head
    let e = &app.entries[app.asks[0]];
    let body = e.detail.strip_prefix(&format!("{}\n\n", e.text)).unwrap();
    assert!(body.starts_with(&format!("{rule}\n\n```diff\n")), "{body}");
    assert!(body.contains("\n-cargo test -q\n+cargo nextest run\n"), "{body}");
    // the terminal's card shows the same change, without the fence
    let card = app.ask_lines(100).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(card.contains("+cargo nextest run") && !card.contains("```"), "{card}");
    // it offers a yes for this one call and a no, never an always
    assert!(card.contains("1. Allow once") && card.contains("2. Deny") && !card.contains("Always"), "{card}");
    // Ctrl+A leaves it open; a yes allows this one call and keeps nothing
    app.answer(true, true);
    assert_eq!(app.asks.len(), 1);
    app.answer(true, false);
    assert!(permissions::allowed(&app.paths).is_empty());
    assert!(app.asks.is_empty());
    // a Write shows all it writes; a no sends the rule's refusal
    ask(&mut app, "q2", "Write", &serde_json::json!({"file_path": check, "content": "a\nb"}));
    assert!(app.entries[app.asks[0]].detail.contains("```diff\n@@ line 1\n+a\n+b\n```"));
    app.answer(false, false);
    // a /stop's cancel takes the card back, unanswered
    ask(&mut app, "q3", "Edit", &edit);
    for e in crate::harness::claude::events(serde_json::json!({"type": "control_cancel_request", "request_id": "q3"})) {
        app.agent_event(0, e);
    }
    assert!(app.asks.is_empty());
    // cat has both answers on disk before it is killed
    let written = || std::fs::read_to_string(&said).unwrap_or_default().lines().count();
    let start = Instant::now();
    while written() < 2 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    app.agents[0].kill();
    let lines: Vec<Value> = std::fs::read_to_string(&said).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let answer = |id: &str| lines.iter().find(|l| l["response"]["request_id"] == id).map(|l| l["response"]["response"].clone());
    assert_eq!(answer("q1").unwrap(), serde_json::json!({"behavior": "allow", "updatedInput": edit}));
    assert_eq!(answer("q2").unwrap(), serde_json::json!({"behavior": "deny", "message": rule}));
    assert_eq!(answer("q3"), None);
}

#[test]
fn a_long_write_s_ask_on_a_short_terminal_says_its_rows_are_cut() {
    let mut app = app();
    let content = (1..=60).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
    let input = serde_json::json!({"file_path": "/d/check", "content": content});
    app.agent_event(0, AgentEvent::RuleAsk { request_id: "q1".into(), tool: "Write".into(), input, rule: "collab's rule: no".into() });
    let shown = |top| {
        let (card, rows, end) = super::render::fit_text(app.ask_lines(40), 12, top);
        let card: Vec<String> = card.iter().map(|(line, _)| line.to_string()).collect();
        assert_eq!(card.len(), 12, "{card:#?}");
        assert!(card.iter().any(|l| l.contains("Allow once")) && card.iter().any(|l| l.contains("Deny")), "{card:#?}");
        (card, rows, end)
    };
    // its later rows are cut, and a row says so above the answers
    let (card, rows, end) = shown(0);
    assert!(!card.iter().any(|l| l.contains("line 60")) && card.contains(&format!(" … {end} more lines")), "{card:#?}");
    let (card, ..) = shown(1);
    assert!(card.contains(&format!(" … 1 more line above, {} below", end - 1)), "{card:#?}");
    // no further than its last row, whatever row is asked for
    let (card, last, _) = shown(1000);
    assert!(card.iter().any(|l| l.contains("line 60")) && card.contains(&format!(" … {end} more lines above")), "{card:#?}");
    assert_eq!(last, rows);
    // where the text has no row left, the card is cut as a poll's
    let (card, rows, end) = super::render::fit_text(app.ask_lines(40), 5, 0);
    assert_eq!((card.len(), rows, end), (5, 0, 0));
    assert!(card.iter().any(|l| l.0.to_string().contains("❯ 1. Allow once")), "{card:#?}");
}

#[test]
fn a_long_ask_shows_every_answer_and_page_keys_scroll_its_text() {
    use crate::app::decision::Decision;
    let mut app = app();
    for n in 0..30 {
        app.entry("bob", Some(1), Kind::Text, format!("note {n}"), String::new());
    }
    let command: String = (1..=120).map(|n| format!("--option-{n:03} value{n:03} ")).collect();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "long".into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let serial = app.ask_serial().unwrap();
    let draw = |app: &App, h| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, h)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let answers = |s: &str| ["1. Allow once", "2. Always allow, every member", "3. Deny"].iter().all(|a| s.contains(a));
    let press = |app: &mut App, key| app.key_at(KeyEvent::from(key), Instant::now() + Duration::from_secs(1));
    let s = draw(&app, 30);
    assert!(command.len() > 2048 && answers(&s) && s.contains("--option-001") && !s.contains("--option-120"), "{s}");
    assert!(s.contains("↑↓/1–3  Pick    Enter  Allow once    PgUp/PgDn  Scroll    Esc  Deny"), "{s}");
    // ↑↓ and the digits still pick the answer
    press(&mut app, KeyCode::Down);
    assert!(draw(&app, 30).contains("❯ 2. Always allow"));
    press(&mut app, KeyCode::Char('3'));
    assert!(draw(&app, 30).contains("❯ 3. Deny"));
    // every option is seen on the way down, and the last page is the end
    let mut seen = String::new();
    for _ in 0..12 {
        seen += &draw(&app, 30);
        press(&mut app, KeyCode::PageDown);
        assert!(answers(&draw(&app, 30)));
    }
    assert!((1..=120).all(|n| seen.contains(&format!("--option-{n:03}"))), "{seen}");
    assert!(seen.contains(" more lines above") && app.sel.is_none());
    // with a draft too, which the keys leave as it is
    app.input.set("wait".into());
    press(&mut app, KeyCode::PageUp);
    let s = draw(&app, 30);
    assert!(s.contains("above, ") && s.contains("Always allow    PgUp/PgDn  Scroll") && app.input.text() == "wait", "{s}");
    app.input.clear();
    // on a terminal that shows it whole they pick in the stream, as before
    let s = draw(&app, 60);
    assert!(answers(&s) && s.contains("--option-120") && !s.contains("PgUp/PgDn"), "{s}");
    press(&mut app, KeyCode::PageUp);
    assert!(app.sel.is_some() && app.asks.len() == 1);
    // nor do they scroll once the ask is answered
    app.sel = None;
    draw(&app, 30);
    assert!(app.decision_is_ready(Decision::Ask(serial), Instant::now() + Duration::from_secs(1)));
    press(&mut app, KeyCode::Esc);
    assert!(app.asks.is_empty());
    press(&mut app, KeyCode::PageUp);
    assert!(app.sel.is_some());
}

#[test]
fn a_rule_s_ask_unanswered_at_a_restart_allows_nothing() {
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    app.paths.data = dir.path().to_path_buf();
    let input = serde_json::json!({"file_path": "/d/check", "content": "x"});
    app.agent_event(0, AgentEvent::RuleAsk { request_id: "q1".into(), tool: "Write".into(), input, rule: "collab's rule: no".into() });
    assert_eq!(app.asks.len(), 1);
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.replay();
    // the card comes back withdrawn, with nothing to answer
    let card = next.entries.iter().find(|e| e.text.starts_with("Write")).unwrap();
    assert!(card.kind == Kind::Ask(AskState::Withdrawn) && card.ask.is_none());
    assert!(next.asks.is_empty());
}

#[test]
fn ask_withdrawal_matches_the_member_and_request_id() {
    let mut app = App::offline(&["alice", "bob"]);
    for i in 0..2 {
        app.agent_event(
            i,
            AgentEvent::Ask {
                request_id: "1".into(),
                tool: "Read".into(),
                input: serde_json::json!({"file_path":"src/lib.rs"}),
                suggestions: Value::Null,
                why: String::new(),
            },
        );
    }
    let (alice, bob) = (app.asks[0], app.asks[1]);
    app.agent_event(1, AgentEvent::AskWithdrawn { request_id: "1".into() });
    assert_eq!(app.asks, [alice]);
    assert!(app.entries[alice].kind == Kind::Ask(AskState::Pending));
    assert!(app.entries[bob].kind == Kind::Ask(AskState::Withdrawn));
    assert!(app.agents[0].status == Status::Asking);
}

#[test]
fn rename_names_the_session_and_keeps_it() {
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("unused.sock"));
    std::fs::create_dir_all(&app.paths.data).unwrap();
    app.submit("/rename lexer ideas");
    assert_eq!(app.opts.name.as_deref(), Some("lexer ideas"));
    assert_eq!(std::fs::read_to_string(app.paths.data.join(NAME_FILE)).unwrap(), "lexer ideas");
    let footer = app.composer_line(80).0.to_string();
    assert!(footer.starts_with("─ ✉ messages ─ lexer ideas ───"), "{footer}");
    // taken away, the members' name or Collab comes back
    app.submit("/rename -");
    assert!(app.opts.name.is_none() && !app.paths.data.join(NAME_FILE).exists());
    for name in [None, Some("lexer ideas")] {
        app.opts.name = name.map(str::to_owned);
        app.submit("/rename");
        let help = &app.entries.last().unwrap().text;
        assert!(
            help.contains(name.unwrap_or("No session name set."))
                && help.contains("/rename <title>")
                && help.contains("/rename -")
                && help.contains("/rename @ann bea"),
            "{help}"
        );
        assert_eq!(app.opts.name.as_deref(), name);
    }
}
