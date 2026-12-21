// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The offline group: a scene, its shot and the drawn buffer as text.

use super::*;

#[derive(Default)]
pub(super) struct State {
    /// No bell for a test or `collab screen`.
    pub(super) quiet: bool,
    /// Keep an offline screen's private root until the screen closes.
    _root: Option<tempfile::TempDir>,
}

impl App {
    #[cfg(test)]
    pub(super) fn offline(names: &[&str]) -> App {
        Self::try_offline(names).expect("an offline screen")
    }

    /// A screen with no members running and the group in memory: for tests
    /// and `collab screen`.
    pub(super) fn try_offline(names: &[&str]) -> io::Result<App> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().to_owned();
        let paths = Paths::new(root.clone(), root.join("unused.sock"));
        paths.make_data()?;
        let db = stoolap::Database::open_in_memory().map_err(io::Error::other)?;
        crate::store::init_schema(&db).map_err(io::Error::other)?;
        let session = crate::store::Session::new(db).map_err(io::Error::other)?;
        let member_palette = session.sync_member_palette(&names.iter().map(|&name| name.to_owned()).collect::<Vec<_>>()).map_err(io::Error::other)?;
        let hub = Arc::new(Hub::new(session).map_err(io::Error::other)?);
        Ok(App {
            hub,
            paths,
            opts: Options { model: None, permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None },
            agents: names.iter().map(|n| Agent::new(n, root.clone(), None, None)).collect(),
            member_palette,
            entries: Vec::new(),
            inbox_history: Default::default(),
            next_entry_serial: 0,
            tools: HashMap::new(),
            ask_calls: HashMap::new(),
            denied: HashSet::new(),
            shells: Vec::new(),
            shell_workers: HashMap::new(),
            commands: Default::default(),
            asks: VecDeque::new(),
            ask_log: Default::default(),
            sign_in: None,
            in_tern: false,
            light: false,
            other_endpoints: None,
            turns: vec![(false, None); names.len()],
            runs: vec![None; names.len()],
            live: vec![None; names.len()],
            live_masks: (0..names.len()).map(|_| Default::default()).collect(),
            thoughts: (0..names.len()).map(|_| Default::default()).collect(),
            input: Prompt::default(),
            terminal_hint: None,
            sel: None,
            detail: None,
            panel: None,
            crew: None,
            spend_detail: None,
            spend: spend::State::new(),
            tape: false,
            peek: None,
            panel_end: std::cell::Cell::new(0),
            entry_revision: 0,
            navigation: Default::default(),
            lift: std::cell::Cell::new(0),
            pick: 0,
            filter: Filter::All,
            quit: false,
            close_screen: Default::default(),
            restart: false,
            pasted: Vec::new(),
            sent: Vec::new(),
            searching: None,
            tx: None,
            finished: None,
            building: false,
            branches: HashMap::new(),
            head: String::new(),
            surface: Default::default(),
            reviews: Vec::new(),
            diff: None,
            notes: Vec::new(),
            noting: None,
            plan: None,
            log: None,
            branch_pick: String::new(),
            review: Default::default(),
            copy_pick: String::new(),
            usages: HashMap::new(),
            context_pick: String::new(),
            member_command: None,
            mcp_cut: HashMap::new(),
            merges: None,
            events: Default::default(),
            limits: Vec::new(),
            days: Vec::new(),
            rewind_pick: String::new(),
            rewind_ask: None,
            steps: String::new(),
            watched: HashMap::new(),
            job_reader: None,
            job_readouts: HashMap::new(),
            completed_jobs: HashMap::new(),
            reading: None,
            ghosts: Vec::new(),
            titles: HashMap::new(),
            settled: HashSet::new(),
            put_off: HashSet::new(),
            poll_at: (0, 0),
            questions: Vec::new(),
            question_drafts: question::State::default(),
            delivery: delivery::State::new(mpsc::channel().0),
            checked: None,
            rules_said: Ok(Vec::new()),
            clear_reads: None,
            unread: Vec::new(),
            opened: Vec::new(),
            tern: false,
            terminal_title: None,
            asked: None,
            waiting: false,
            held: Vec::new(),
            paused: false,
            signed_out: false,
            sign_stamp: (None, false, false),
            picker: Default::default(),
            logout_stop: Arc::new(AtomicBool::new(false)),
            project_check: Default::default(),
            phases: Default::default(),
            delegated: Default::default(),
            gh_refs: Default::default(),
            preview: State { quiet: true, _root: Some(dir) },
            recap: Default::default(),
            event_workers: Default::default(),
            project_control: None,
            status_feed: Default::default(),
        })
    }
}

/// The group `screen` draws in `scene`, its times all one.
pub(super) fn staged(scene: &str) -> io::Result<App> {
    let mut app = App::try_offline(&["claude", "alice", "bob"])?;
    let ago = |s| Some(std::time::Instant::now() - Duration::from_secs(s));
    let post = |id: i64, author: &str, kind: &str, body: &str| {
        let mut mentions = Vec::new();
        for_each_mention(body, |n| mentions.push(n.to_owned()));
        Posted { id, author: author.into(), kind: kind.into(), body: body.into(), mentions, about: About::default() }
    };
    let call = |id: &str, name: &str, input: Value| AgentEvent::ToolUse { id: id.into(), name: name.into(), input };
    let done = |id: &str, is_error: bool, text: &str| AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() };
    // a working member only queues what it is told: nothing is started
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    match scene {
        "question" => {
            let (tx, rx) = mpsc::channel();
            app.hub.set_listener(tx);
            let questions = serde_json::from_str::<Vec<_>>(include_str!("question-example.json")).map_err(io::Error::other)?;
            app.hub.open_question("alice", &questions, || false).map_err(io::Error::other)?;
            app.posted(rx.try_recv().map_err(io::Error::other)?);
        }
        "agy-model" => {
            let model = "google/gemini-4-hydrogen";
            app.picker.external_models = Some(vec![model.to_owned()]);
            app.agents[0].harness = harness::Kind::Antigravity;
            app.agents[0].model = Some(model.to_owned());
            app.panel = Some((Panel::Model(0), app.picker_at(model)));
        }
        "clipboard" => {
            app.entry(
                "alice",
                Some(1),
                Kind::Text,
                "Select the wrapped command.\n\n```sh\ncargo nextest run --locked --workspace --all-targets --no-fail-fast --manifest-path demo/fixtures/terminal-selection/very-long-workspace-name-for-the-wrap-test/Cargo.toml\n```".into(),
                String::new(),
            );
        }
        "group" | "commands" | "tasks" | "members" | "messages" | "message" | "spend" | "tape" | "markdown" | "reply" => {
            // an edit is placed by the file it changes
            let dir = tempfile::tempdir()?;
            let file = dir.path().join("src/tui.rs");
            std::fs::create_dir(dir.path().join("src"))?;
            std::fs::write(&file, "fn draw(&self) {\n    let rows = self.rows();\n    let h = rows.len().clamp(1, 8);\n    self.input(h);\n}\n")?;
            let edit = serde_json::json!({ "file_path": file, "old_string": "    let h = rows.len().clamp(3, 10);", "new_string": "    let h = rows.len().clamp(1, 8);" });
            app.agents[2].dir = dir.path().to_owned();
            app.posted(post(1, "robin", "say", "How does the new screen look?"));
            app.posted(post(2, "claude", "decision", "**Wave 1**, in parallel:\n- **@alice** the tool rows\n- **@bob** the status line, `status_line`"));
            app.agent_event(2, call("e1", "Edit", edit));
            drop(dir);
            app.agent_event(2, done("e1", false, "ok"));
            app.agent_event(1, call("b1", "Bash", serde_json::json!({ "command": "cargo test" })));
            app.agent_event(1, done("b1", true, "Exit code 101\n   Compiling collab\nerror[E0425]: cannot find value `rows` in this scope"));
            app.posted(post(3, "bob", "review", "@robin task 31 is ready: `/merge @bob`. The message box starts at one line."));
            app.agent_event(1, call("b2", "Bash", serde_json::json!({ "command": "cargo test --release" })));
            app.agent_event(
                0,
                AgentEvent::Ask {
                    request_id: "r1".into(),
                    tool: "Bash".into(),
                    input: serde_json::json!({ "command": "git push origin collab/claude" }),
                    suggestions: Value::Null,
                    why: String::new(),
                },
            );
            let task = app.hub.add_task("Composer: a rule above the message line", "bob", None, &[], i64::MAX, &mut String::new());
            if let Some(n) = task.map_err(io::Error::other)? {
                app.hub.write(|s| s.claim(n, "bob", &mut String::new())).map_err(io::Error::other)?;
            }
            for (a, (status, since, ctx)) in
                app.agents.iter_mut().zip([(Status::Asking, ago(40), 140_000), (Status::Working, ago(125), 82_000), (Status::Idle, None, 190_000)])
            {
                (a.status, a.since, a.context, a.window) = (status, since, ctx, 200_000);
            }
            app.input.insert_str(if scene == "commands" { "/" } else { "@bob look at this" });
            if scene == "tasks" {
                let mut title = String::new();
                // task 3 is a part of task 2
                for (t, parent) in [("Task panel: the board row is a short summary; Ctrl+T opens every task in full", None), ("Docs: the panel", Some(2))] {
                    app.hub.add_task(t, "claude", parent, &[], i64::MAX, &mut title).map_err(io::Error::other)?;
                }
                app.hub
                    .write(|s| -> stoolap::Result<()> {
                        s.claim(2, "claude", &mut title)?;
                        s.done(2, "claude", Some("x"), Some("alice"), &mut title)?;
                        Ok(())
                    })
                    .map_err(io::Error::other)?;
                super::render::used(&app.hub, 1, [63, 7_711_038, 7_607_042, 12_134]).map_err(io::Error::other)?;
                app.hub.add_metric(1, SYSTEM, "group cost", 0.17, Some("$"), None, None).map_err(io::Error::other)?;
                for v in [12.5, 7.25] {
                    app.hub.add_metric(1, "bob", "layout", v, Some("ms"), None, None).map_err(io::Error::other)?;
                }
                app.panel = Some((Panel::Tasks, 0));
            }
            if scene == "members" {
                app.panel = Some((Panel::Members, 0));
            }
            // My messages, its list or bob's post read in it
            if scene.starts_with("message") {
                app.input.clear();
                app.panel = Some((Panel::Inbox, 0));
            }
            if scene == "message" {
                let bob = app.entries.iter().position(|e| e.post == 3);
                app.read(bob);
            }
            if scene == "spend" {
                for (n, (merge, task)) in [(4.1, 1.2), (3.2, 0.9), (2.5, 1.1), (2.8, 0.7)].into_iter().enumerate() {
                    let id = n as i64 + 10;
                    app.hub.add_metric(id, SYSTEM, "group cost", merge, Some("$"), None, None).map_err(io::Error::other)?;
                    app.hub.add_metric(id, SYSTEM, "cost", task, Some("$"), None, None).map_err(io::Error::other)?;
                }
                app.limits =
                    vec![member_types::Limit { name: "five_hour".into(), used: 0.8, resets: chrono::Utc::now().timestamp() + 3600, status: String::new() }];
                let today = chrono::Local::now().date_naive();
                app.days = (0..7).rev().map(|d| (today - chrono::Days::new(d), [3.0, 5.5, 0.0, 8.2, 6.1, 9.4, 4.3][6 - d as usize])).collect();
                app.spend.activity = super::activity::Activity::from_counts(
                    (0..140).filter(|&d| d % 13 < 8).map(|d| (today - chrono::Days::new(d), (d * 137) % 600 + 1)).collect(),
                );
                for (a, (cost, contexts)) in app.agents.iter_mut().zip([(6.4, vec![40, 90, 130, 30, 70]), (4.9, vec![60, 110, 20, 50]), (2.2, vec![30, 45])]) {
                    a.carry(&contexts.into_iter().map(|k| (cost, k * 1000)).collect::<Vec<_>>(), None);
                    a.reported_usd = Some(cost);
                    // on a Claude subscription: its limits show
                    a.init = Some(member_types::Init { key_source: "none".into(), ..Default::default() });
                    a.login = crate::store::Paid::Plan;
                }
                // alice moved to a OpenAI model on the plan, signed in: its tokens
                app.agents[1].harness = crate::harness::Kind::OpenAi;
                app.agents[1].reported_usd = None;
                app.sign_stamp.2 = true;
                app.agents[1].tokens = [225, 3_412_000, 2_900_000, 41_500];
                app.hub
                    .api_spend
                    .record(&app.agents[1].name, crate::harness::openai::pricing::Total::count("fixture", false, 225, [3_412_000, 2_900_000, 41_500], 100_000));
                app.panel = Some((Panel::Spend, 0));
            }
            // a member's report in markdown: a table, a list, a rule, a link
            if scene == "markdown" {
                let text = "## Done\n\n| Task | Who | What |\n|---|---|---|\n| 575 | alice | a click selects the entry in place, the view staying |\n| 579 | bob | panels end above the composer |\n\n---\n- *italic*, ~~struck~~ and **bold**\n- the [PR](https://github.com/x/y/pull/1), `code`";
                // after a long closing note, a flat post with its Copy on hover
                app.agent_event(1, AgentEvent::Text("Task 4078 is merged.\nThe check passed.\nThe summary is in #4078.".into()));
                if let Some(e) = app.entries.last_mut() {
                    e.fold = true;
                }
                app.agent_event(0, AgentEvent::Text(text.into()));
                app.input.clear();
            }
            // a member's reply still arriving
            if scene == "reply" {
                app.agent_event(0, AgentEvent::Delta("Fixed: the lexer now stops at EOF.\n\nRunning the tests on the".into()));
                app.input.clear();
            }
            // the calls spread over the last five minutes, the task's claim before them
            if scene == "tape" {
                let calls = app.entries.iter_mut().filter(|e| matches!(e.kind, Kind::Tool(_) | Kind::Ask(_)));
                for (n, e) in calls.enumerate() {
                    e.since = ago(300 - n as u64 * 60).unwrap_or(e.since);
                    e.took = e.took.map(|_| Duration::from_secs(40));
                }
                app.hub.post(SYSTEM, "claim", "@bob claimed task 1: Composer: a rule above the message line").map_err(io::Error::other)?;
                app.input.clear();
                app.tape = true;
            }
        }
        // an OpenAI member's MCP call waits on its card: a made-up event,
        // no server and no MCP settings
        "mcp-ask" => {
            app.agents[1].harness = crate::harness::Kind::OpenAi;
            app.posted(post(1, "robin", "say", "@alice find our retry policy"));
            app.agent_event(
                1,
                AgentEvent::McpAsk {
                    request_id: "c1".into(),
                    tool: "mcp__docs__search".into(),
                    input: serde_json::json!({ "query": "retry policy", "limit": 3 }),
                    server: "docs".into(),
                    target: crate::mcp_tools::sent_at("docs", "https://docs.example.invalid/mcp/v1", "search"),
                    name: "search".into(),
                    warning: false,
                },
            );
        }
        // the same card for a local server: its program and arguments, each
        // quoted, a space and an invisible character shown
        "mcp-ask-local" => {
            app.agents[1].harness = crate::harness::Kind::OpenAi;
            app.posted(post(1, "robin", "say", "@alice count the open orders"));
            let args = ["--path", "/srv/data/team orders.db", "--read-only", "--max-rows", "50", "--allow-root", "/srv/data\u{200b}"].map(String::from);
            app.agent_event(
                1,
                AgentEvent::McpAsk {
                    request_id: "c1".into(),
                    tool: "mcp__orders__query".into(),
                    input: serde_json::json!({ "sql": "SELECT count(*) FROM orders WHERE state = 'open'" }),
                    server: "orders".into(),
                    target: crate::mcp_tools::sent_by(
                        "orders",
                        &crate::mcp::stdio::shown("/opt/tools/stoolap-mcp/node_modules/.bin/stoolap-mcp", &args),
                        "query",
                    ),
                    name: "query".into(),
                    warning: false,
                },
            );
        }
        // nothing said yet
        "welcome" => app.info("collab for /r. Members: @claude, @alice, @bob.".into()),
        "help" => {
            app.info("collab for /r. Members: @claude, @alice, @bob.".into());
            app.panel = Some((Panel::Keys, 0));
        }
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("no scene {scene:?}"))),
    }
    // the same frame each time: no clock in it
    for e in &mut app.entries {
        e.at = "20:15".into();
    }
    Ok(app)
}

/// A drawn screen as lines of text, styled with ANSI escapes if `color`.
pub(super) fn buffer_text(buf: &ratatui::buffer::Buffer, color: bool) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut last = Style::default();
        for x in 0..buf.area.width {
            let cell = &buf[(x, y)];
            let style = cell.style();
            if color && style != last {
                out.push_str("\x1b[0m");
                out.push_str(&sgr(style));
                last = style;
            }
            out.push_str(cell.symbol());
        }
        let trimmed = out.trim_end_matches(' ').len();
        out.truncate(trimmed);
        if color {
            out.push_str("\x1b[0m");
        }
        out.push('\n');
    }
    out
}

/// The ANSI escape that sets `style`.
pub(super) fn sgr(style: Style) -> String {
    let code = |c: Color, bg: bool| -> Option<String> {
        let base = if bg { 40 } else { 30 };
        Some(match c {
            Color::Reset => return None,
            Color::Black => format!("{base}"),
            Color::Red => format!("{}", base + 1),
            Color::Green => format!("{}", base + 2),
            Color::Yellow => format!("{}", base + 3),
            Color::Blue => format!("{}", base + 4),
            Color::Magenta => format!("{}", base + 5),
            Color::Cyan => format!("{}", base + 6),
            Color::Gray => format!("{}", base + 7),
            Color::DarkGray => format!("{}", base + 60),
            Color::LightRed => format!("{}", base + 61),
            Color::LightGreen => format!("{}", base + 62),
            Color::LightYellow => format!("{}", base + 63),
            Color::LightBlue => format!("{}", base + 64),
            Color::LightMagenta => format!("{}", base + 65),
            Color::LightCyan => format!("{}", base + 66),
            Color::White => format!("{}", base + 67),
            Color::Indexed(n) => format!("{};5;{n}", base + 8),
            Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", base + 8),
        })
    };
    let mut parts: Vec<String> = Vec::new();
    if style.add_modifier.contains(Modifier::BOLD) {
        parts.push("1".into());
    }
    if style.add_modifier.contains(Modifier::REVERSED) {
        parts.push("7".into());
    }
    parts.extend(style.fg.and_then(|c| code(c, false)));
    parts.extend(style.bg.and_then(|c| code(c, true)));
    if parts.is_empty() { String::new() } else { format!("\x1b[{}m", parts.join(";")) }
}
