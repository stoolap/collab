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
        let db = stoolap::Database::open_in_memory().expect("an in-memory database");
        crate::store::init_schema(&db).expect("the schema");
        let hub = Arc::new(Hub::new(crate::store::Session::new(db).expect("a session")).expect("a hub"));
        Ok(App {
            hub,
            paths,
            opts: Options { model: None, permission_mode: None, human: "semih".into(), resume: Vec::new(), name: None, hub: None },
            agents: names.iter().map(|n| Agent::new(n, root.clone(), None, None)).collect(),
            agent_tx: mpsc::channel().0,
            entries: Vec::new(),
            tools: HashMap::new(),
            shells: Vec::new(),
            side_runs: Vec::new(),
            stopped: HashSet::new(),
            asks: VecDeque::new(),
            sign_in: None,
            turns: vec![(false, None); names.len()],
            runs: vec![None; names.len()],
            live: vec![None; names.len()],
            input: Prompt::default(),
            sel: None,
            detail: None,
            panel: None,
            crew: None,
            spend_detail: None,
            spend_list_top: Default::default(),
            api_limits_line: Default::default(),
            tape: false,
            tape_top: Default::default(),
            peek: None,
            hits: Default::default(),
            panel_end: std::cell::Cell::new(0),
            detail_end: std::cell::Cell::new(0),
            view: std::cell::Cell::new(None),
            lift: std::cell::Cell::new(0),
            list_top: std::cell::Cell::new(0),
            pick: 0,
            filter: Filter::All,
            quit: false,
            close_screen: Default::default(),
            restart: false,
            pasted: Vec::new(),
            sent: Vec::new(),
            recall: None,
            searching: None,
            tx: None,
            building: false,
            stale: None,
            branches: HashMap::new(),
            head: String::new(),
            title: String::new(),
            logo: None,
            spin: None,
            reviews: Vec::new(),
            diff: None,
            notes: Vec::new(),
            noting: None,
            plan: None,
            log: None,
            branch_pick: String::new(),
            branch_all: false,
            copy_pick: String::new(),
            copied: None,
            usages: HashMap::new(),
            context_pick: String::new(),
            context_auto: HashSet::new(),
            limits: Vec::new(),
            codex_read: None,
            codex_missing: false,
            codex: "codex".into(),
            days: Vec::new(),
            rewind_pick: String::new(),
            rewind_ask: None,
            steps: String::new(),
            prs: Vec::new(),
            pr_seen: HashMap::new(),
            pr_reading: HashSet::new(),
            watched: HashMap::new(),
            wide: false,
            cols: 0,
            reading: None,
            draft: None,
            ghosts: Vec::new(),
            shots: HashMap::new(),
            titles: HashMap::new(),
            waiting_plans: HashSet::new(),
            waits: HashMap::new(),
            settled: HashSet::new(),
            reached: HashSet::new(),
            put_off: HashSet::new(),
            poll_at: (0, 0),
            poll_why: None,
            ask_at: (0, 0),
            claims: HashMap::new(),
            unpriced: Vec::new(),
            given: Vec::new(),
            due: Vec::new(),
            paying: HashMap::new(),
            works: 0,
            leaving: Vec::new(),
            assigned: Vec::new(),
            ended: HashMap::new(),
            spent_merged: 0.0,
            checked: None,
            reading_git: false,
            clear_reads: None,
            unread: Vec::new(),
            opened: Vec::new(),
            quiet: true,
            tern: false,
            asked: None,
            waiting: false,
            waited: None,
            held: Vec::new(),
            paused: false,
            signed_out: false,
            sign_stamp: (None, false, false),
            api_stamp: None,
            api_catalog: None,
            sign_who: None,
            logout_ask: None,
            logout_stop: Arc::new(AtomicBool::new(false)),
            logging_out: false,
            openai_fit: Vec::new(),
            retries: HashMap::new(),
            phases: Default::default(),
            flow_lanes: Default::default(),
            gh_refs: Default::default(),
            _offline_root: Some(dir),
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
        "group" | "commands" | "tasks" | "members" | "messages" | "message" | "spend" | "tape" | "markdown" => {
            // an edit is placed by the file it changes
            let dir = tempfile::tempdir()?;
            let file = dir.path().join("src/tui.rs");
            std::fs::create_dir(dir.path().join("src"))?;
            std::fs::write(&file, "fn draw(&self) {\n    let rows = self.rows();\n    let h = rows.len().clamp(1, 8);\n    self.input(h);\n}\n")?;
            let edit = serde_json::json!({ "file_path": file, "old_string": "    let h = rows.len().clamp(3, 10);", "new_string": "    let h = rows.len().clamp(1, 8);" });
            app.agents[2].dir = dir.path().to_owned();
            app.posted(post(1, "semih", "say", "How does the new screen look?"));
            app.posted(post(2, "claude", "decision", "**Wave 1**, in parallel:\n- **@alice** the tool rows\n- **@bob** the status line, `status_line`"));
            app.agent_event(2, call("e1", "Edit", edit));
            drop(dir);
            app.agent_event(2, done("e1", false, "ok"));
            app.agent_event(1, call("b1", "Bash", serde_json::json!({ "command": "cargo test" })));
            app.agent_event(1, done("b1", true, "Exit code 101\n   Compiling collab\nerror[E0425]: cannot find value `rows` in this scope"));
            app.posted(post(3, "bob", "review", "@semih task 31 is ready: `/merge @bob`. The message box starts at one line."));
            app.agent_event(1, call("b2", "Bash", serde_json::json!({ "command": "cargo test --release" })));
            app.agent_event(
                0,
                AgentEvent::Ask {
                    request_id: "r1".into(),
                    tool: "Bash".into(),
                    input: serde_json::json!({ "command": "git push origin collab/claude" }),
                    suggestions: Value::Null,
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
                app.limits = vec![agents::Limit { name: "five_hour".into(), used: 0.8, resets: chrono::Utc::now().timestamp() + 3600, status: String::new() }];
                let today = chrono::Local::now().date_naive();
                app.days = (0..7).rev().map(|d| (today - chrono::Days::new(d), [3.0, 5.5, 0.0, 8.2, 6.1, 9.4, 4.3][6 - d as usize])).collect();
                for (a, (cost, contexts)) in app.agents.iter_mut().zip([(6.4, vec![40, 90, 130, 30, 70]), (4.9, vec![60, 110, 20, 50]), (2.2, vec![30, 45])]) {
                    a.carry(&contexts.into_iter().map(|k| (cost, k * 1000)).collect::<Vec<_>>(), None);
                    // on a Claude subscription: its limits show
                    a.init = Some(agents::Init { key_source: "none".into(), ..Default::default() });
                    a.login = crate::store::Paid::Plan;
                }
                // alice moved to a OpenAI model on the plan, signed in: its tokens
                app.agents[1].harness = crate::harness::Kind::OpenAi;
                app.sign_stamp.2 = true;
                app.agents[1].tokens = [225, 3_412_000, 2_900_000, 41_500];
                app.panel = Some((Panel::Spend, 0));
            }
            // a member's report in markdown: a table, a list, a rule, a link
            if scene == "markdown" {
                let text = "## Done\n\n| Task | Who | What |\n|---|---|---|\n| 575 | alice | a click selects the entry in place, the view staying |\n| 579 | bob | panels end above the composer |\n\n---\n- *italic*, ~~struck~~ and **bold**\n- the [PR](https://github.com/x/y/pull/1), `code`";
                app.agent_event(0, AgentEvent::Text(text.into()));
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
