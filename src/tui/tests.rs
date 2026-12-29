use super::startup::StatusMsg;
use super::*;
use crate::app::help::help_commands;
use crate::tui::TerminalApp as App;
use crate::tui::render::*;
use crate::tui::term::sgr;
use crate::tui::terminal_input::read_keys_using;
use crate::tui::*;
use crossterm::event::{self, Event as TermEvent, MouseEvent, MouseEventKind};
use member_types::TurnRetry::{Never, PlanLimit, ProviderText};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

#[path = "tests/asks.rs"]
mod asks;
#[path = "tests/clear_rename.rs"]
mod clear_rename;
#[path = "tests/close.rs"]
mod close;
#[path = "tests/composer.rs"]
mod composer;
#[path = "tests/context.rs"]
mod context;
#[path = "tests/fast_mode.rs"]
mod fast_mode;
#[path = "tests/git.rs"]
mod git;
#[path = "tests/idle.rs"]
mod idle;
#[path = "tests/key_lines.rs"]
mod key_lines;
#[path = "tests/member_command.rs"]
mod member_command;
#[path = "tests/openai.rs"]
mod openai;
#[path = "tests/other_address.rs"]
mod other_address;
#[path = "tests/panels.rs"]
mod panels;
#[path = "tests/plan.rs"]
mod plan;
#[path = "tests/prepare.rs"]
mod prepare;
#[path = "tests/quick.rs"]
mod quick;
#[path = "tests/restart.rs"]
mod restart;
#[path = "tests/spend.rs"]
mod spend;
#[path = "tests/stream.rs"]
mod stream;
#[path = "tests/task_edit.rs"]
mod task_edit;
#[path = "tests/terminal_hint.rs"]
mod terminal_hint;
#[path = "tests/tern.rs"]
mod tern;

pub(super) fn app() -> TerminalApp {
    App::offline(&["alice"])
}

pub(super) fn core_app() -> super::App {
    super::App::offline(&["alice"])
}

fn mouse_input(event: MouseEvent) -> Ev {
    Ev::Mouse(Pointer::from_terminal(event).unwrap())
}

#[test]
fn trimming_history_cancels_a_held_terminal_hit() {
    use crossterm::event::MouseButton::Left;
    let mut app = app();
    app.tern = false;
    app.filter = Filter::Group;
    app.entry("alice", Some(0), Kind::Text, "An old entry".into(), String::new());
    app.layout.hits.borrow_mut().push((Rect::new(3, 4, 1, 1), tsp::Msg::ShowAll));
    let mouse = |kind| mouse_input(MouseEvent { kind, column: 3, row: 4, modifiers: event::KeyModifiers::NONE });
    app.handle_drawn(mouse(MouseEventKind::Down(Left)));
    app.drop_oldest(1);
    app.handle_drawn(mouse(MouseEventKind::Up(Left)));
    assert!(matches!(app.filter, Filter::Group));
    app.handle_drawn(mouse(MouseEventKind::Down(Left)));
    app.handle_drawn(mouse(MouseEventKind::Up(Left)));
    assert!(matches!(app.filter, Filter::All));
}

fn measure_terminal_frame(app: &TerminalApp) {
    use std::sync::atomic::Ordering::Relaxed;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        term.draw(|f| app.draw(f)).unwrap();
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

#[test]
fn a_checks_nextest_place_fills_its_bar_in_the_terminal() {
    let app = app();
    let line = |app: &App| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        s.lines().find(|l| l.contains("check · task 4")).map(str::trim).map(str::to_owned)
    };
    app.hub.check_start(4, "1a2b3c4");
    // no place yet: the bar sweeps, four cells lit
    let sweep = line(&app).unwrap();
    assert_eq!(sweep.matches('━').count(), 4, "{sweep}");
    let progress = |done, failed| Some(crate::nextest::Progress { done, total: 1710, failed });
    app.hub.check_progress(4, "1a2b3c4", progress(855, 0));
    let half = line(&app).unwrap();
    assert!(half.starts_with("check · task 4 · 855/1710 ━━━━━━━━━─────────"), "{half}");
    app.hub.check_progress(4, "1a2b3c4", progress(1710, 2));
    let full = line(&app).unwrap();
    assert!(full.starts_with("check · task 4 · 1710/1710 · 2 failed ━━━━━━━━━━━━━━━━━━"), "{full}");
    app.hub.check_progress(4, "1a2b3c4", None);
    assert_eq!(line(&app).unwrap().matches('━').count(), 4);
}

#[test]
#[ignore = "measure on a quiet core"]
fn brackets_frame_cost() {
    let mut app = app();
    app.entry("alice", Some(0), Kind::Text, "[".repeat(2_000), String::new());
    measure_terminal_frame(&app);
}

#[test]
#[ignore = "measure on a quiet core"]
fn ballots_frame_cost() {
    let mut app = app();
    app.submit("/poll Build? | debug | release");
    app.submit("/poll Tabs? | two | four");
    measure_terminal_frame(&app);
}

#[test]
#[ignore = "measure on a quiet core"]
fn selection_frame_cost() {
    use crossterm::event::MouseButton::Left;
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    app.tern = false;
    for i in 0..200 {
        let line = format!("A command to check the result of a build: `cargo nextest run -E test({i})`. Türkçe 👩‍💻界.");
        app.entry("alice", Some(0), Kind::Text, line, String::new());
    }
    app.input.set("type a message".into());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    if std::env::var_os("COLLAB_BENCH_DRAG").is_some() {
        for (kind, row, column) in [(MouseEventKind::Down(Left), 5, 20), (MouseEventKind::Drag(Left), 12, 55)] {
            app.handle_drawn(mouse_input(MouseEvent { kind, row, column, modifiers: event::KeyModifiers::NONE }));
        }
        term.draw(|f| app.draw(f)).unwrap();
    }
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        term.draw(|f| app.draw(f)).unwrap();
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

/// A probe process opens the database once its lock is free. Under `cargo
/// test`, another test's fork holds a copy of a released lock until it
/// execs. A lock that is never released still fails after 5 s.
fn open_freed(dsn: &str) -> stoolap::Database {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match stoolap::Database::open(dsn) {
            Err(stoolap::Error::DatabaseLocked) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            db => return db.unwrap(),
        }
    }
}

/// How long a /stop queued behind an OpenAI member's turn end waits on
/// the UI thread: the end with its receipt's read of the turn's requests,
/// after ROWS kept ones of four sessions, then /stop taken. N times:
/// `ROWS=50000 N=200 taskset -c 2 cargo nextest run --run-ignored only stop_behind_a_turn_end_cost --no-capture`
#[test]
#[ignore = "measure on a quiet core"]
fn stop_behind_a_turn_end_cost() {
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    let env = |k: &str, d: u32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (rows, n) = (env("ROWS", 50_000), env("N", 200));
    let mut app = app();
    app.agents[0].harness = harness::Kind::OpenAi;
    app.agents[0].session = Some("s1".into());
    let usage = Usage::default();
    let ended = Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 };
    app.hub
        .write(|s| {
            for i in 0..rows {
                let session = ["s1", "s2", "s3", "s4"][i as usize % 4];
                s.request_add(&Request { name: "alice", session, turn: i64::from(i / 40), seq: 0, kind: "turn", model: "m", effort: None }, &ended)?;
            }
            Ok::<_, stoolap::Error>(())
        })
        .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    app.commands.side_runs.push(SideWork { name: "alice".into(), stop: flag.clone(), thread: thread::spawn(|| ()) });
    let input = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a", "new_string": "b" });
    let mut took = Duration::ZERO;
    for k in 0..n {
        app.agents[0].since = Some(Instant::now());
        app.agents[0].turn_from = (app.agents[0].cost(), app.agents[0].tokens_to.as_ref().map_or(0, |t| t.1));
        app.agent_event(0, AgentEvent::ToolUse { id: k.to_string(), name: "Edit".into(), input: input.clone() });
        flag.store(false, Ordering::Release);
        let t = Instant::now();
        app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
        app.handle(Ev::Paste("/stop @all".into()));
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        took += t.elapsed();
        assert!(flag.load(Ordering::Acquire));
    }
    assert!(app.entries.iter().any(|e| e.topic.starts_with("receipt")));
    println!("{rows} rows: /stop taken {:?} after the turn end came", took / n);
}

/// What one keystroke costs: the key, then a whole frame, with a
/// stream like a working group's. `cargo test --release keystroke -- --ignored --nocapture`
#[test]
#[ignore]
fn keystroke_cost() {
    let mut app = app();
    let post = "**Task 22** is ready for review. The commit is on master: `dbc8d22`.\n\n            - `done` moves the task to **review**; the reviewer is the member other than its owner with the least work.\n            - A new tool, `review(id, approve, note, findings)`: anyone but the owner can review.\n            - `/quit` and `/restart` keep the claims; on start, a member holding a task is woken.";
    for i in 0..400 {
        app.posted(Posted { id: i, author: "bob".into(), kind: "review".into(), body: post.into(), mentions: Vec::new(), about: Default::default() });
        tool(&mut app, &format!("t{i}"), "cargo test 2>&1 | grep -E 'test result' | head -3");
        app.agent_event(0, AgentEvent::Text(post.into()));
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 45)).unwrap();
    let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    let n = 300;
    let t = Instant::now();
    for _ in 0..n {
        app.key(key('a'));
        term.draw(|f| app.draw(f)).unwrap();
    }
    let frame = t.elapsed() / n;
    let t = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.stream_lines(40, 160));
    }
    let stream = t.elapsed() / n;
    let t = Instant::now();
    for _ in 0..n {
        app.publish();
    }
    let publish = t.elapsed() / n;
    let t = Instant::now();
    let s = stale(&std::env::current_dir().unwrap());
    let stale_t = t.elapsed();
    eprintln!("key + frame {frame:?}, of it stream_lines {stream:?}, publish {publish:?}; stale() {stale_t:?} ({s:?})");
    // a member's long answers on screen: each is cut to a few lines
    let long = format!("{post}\n\n").repeat(100);
    for _ in 0..3 {
        app.agent_event(0, AgentEvent::Text(long.clone()));
    }
    let t = Instant::now();
    for _ in 0..n {
        app.key(key('a'));
        term.draw(|f| app.draw(f)).unwrap();
    }
    eprintln!("with three {} KB texts on screen: key + frame {:?}", long.len() >> 10, t.elapsed() / n);
}

fn tool(app: &mut App, id: &str, cmd: &str) {
    let input = serde_json::json!({ "command": cmd });
    app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input });
}

fn shown(app: &App) -> Vec<String> {
    app.entries.iter().filter(|e| app.visible(e)).map(|e| e.text.clone()).collect()
}

/// A member's /context reply, of `model`, 129.5k used of `window` ("400k").
pub(super) fn context_table(model: &str, window: &str) -> String {
    format!(
        "## Context Usage\n\n**Model:** {model}  \n**Tokens:** 129.5k / {window} (32%)\n\n### Estimated usage by category\n\n\
        | Category | Tokens | Percentage |\n|----------|--------|------------|\n| Messages | 114.3k | 28.6% |\n| Free space | 237.5k | 59.4% |\n"
    )
}

/// A part its member works on, from its spend in all at `since`.
fn working(who: &str, since: f64, paid: (Paid, u32)) -> Part {
    let mut part = Part::new(who, since, paid, 0);
    part.waits = None;
    part
}

/// Model-picker row projection, before and after dynamic catalog rows.
/// N=0 gives the setup alone for `perf stat`. Both paths get the same app.
#[test]
#[ignore]
fn model_picker_rows_cost() {
    use std::hint::black_box;
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    app.picker.external_models = Some(vec!["google/gemini-4-hydrogen".to_owned()]);
    let before = std::env::var_os("BASE").is_some();
    let n = std::env::var("N").ok().and_then(|n| n.parse::<u32>().ok()).unwrap_or(100_000);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        if before {
            let ready = app.sign_stamp.2;
            let api = app.picker.api_catalog.as_ref();
            let catalog: Vec<_> = api.into_iter().flatten().map(|m| (format!("openai/{m}"), String::new())).collect();
            let use_plan = ready && api.is_none();
            for row in model_rows(true)
                .filter(move |(m, _)| use_plan || Provider::for_model(m).is_none())
                .chain(catalog)
                .chain(app.sign_in_rows().map(|p| (format!("login:{}", p.id()), p.button().to_owned())))
            {
                black_box(row);
            }
        } else {
            for row in app.picker_models() {
                black_box(row);
            }
        }
    }
    let ended = start.elapsed() / n.max(1);
    let count = u64::from(n.max(1));
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / count, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / count);
    println!("rows: {ended:?}, {allocs} allocations, {bytes} bytes per pass");
}

/// What a shut thought's lines cost a frame: `thought_lines` of one long
/// thought (a title of WORDS words, then more) at W columns, N times.
/// N=0 gives the setup alone, for `perf stat`.
/// `cargo test --release --lib thought_line_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn thought_line_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|n| n.parse().ok()).unwrap_or(d);
    let mut app = app();
    let head = vec!["checking"; env("WORDS", 40) as usize].join(" ");
    let i = app.entry("alice", Some(0), Kind::Thinking, format!("{head}\nmore"), String::new());
    let (n, w) = (env("N", 100_000), env("W", 100) as usize);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.thought_lines(&[i], None, 5, w));
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("thought_lines: {allocs} allocations, {bytes} bytes, {took:?} per call");
}

/// What scrolling an open box costs: ↓ or ↑ moves it a row, then the
/// frame after it (its buttons, its last line), 160×45. N=0 gives the
/// setup alone, for `perf stat`.
#[test]
#[ignore]
fn scroll_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    let content = (1..=400).map(|n| format!("let x{n} = {n};")).collect::<Vec<_>>().join("\n");
    let input = serde_json::json!({ "file_path": "/x/b.rs", "content": content });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Write".into(), input });
    app.sel = Some(app.entries.len() - 1);
    let key = |app: &mut App, code| app.handle(Ev::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    key(&mut app, KeyCode::Enter);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 45)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    // each ↓ moves the box a row, each ↑ back
    key(&mut app, KeyCode::Down);
    assert_eq!(app.detail.unwrap().1, 1);
    key(&mut app, KeyCode::Up);
    let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for i in 0..n {
        key(&mut app, if i % 2 == 0 { KeyCode::Down } else { KeyCode::Up });
        term.draw(|f| app.draw(f)).unwrap();
    }
    let took = start.elapsed() / n.max(1);
    let n = u64::from(n.max(1));
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
    println!("scroll: {allocs} allocations, {bytes} bytes, {took:?} per key and frame");
}

/// What a turn end's cost check costs: `costed` with CLAIMS
/// tasks claimed, none done; PENDING=1 has another member's give-back
/// wait for its turn end. N=0 gives the setup alone, for `perf stat`.
#[test]
#[ignore]
fn costed_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|n| n.parse().ok()).unwrap_or(d);
    let mut app = App::offline(&["alice", "bob"]);
    let notice = |app: &mut App, kind: &str, who: &str, task: i64| {
        let body = format!("@{who} {kind} task {task}");
        let id = app.hub.notice_to(kind, &body, None, About::of(who, Some(task), None)).unwrap();
        app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about: About::of(who, Some(task), None) });
    };
    for task in 1..=env("CLAIMS", 200) as i64 {
        notice(&mut app, "claim", if task == 1 { "bob" } else { "alice" }, task);
    }
    if env("PENDING", 0) == 1 {
        app.agents[1].status = Status::Working;
        notice(&mut app, "drop", "bob", 1);
    }
    let n = env("N", 2000);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        app.costed("alice");
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("costed: {allocs} allocations, {bytes} bytes, {took:?} per turn end");
}

/// What the metrics table costs the budget: ROWS rows, a
/// fifth of them collab's `cost` with a route; a read of them all, and
/// a turn end's budget check of a member holding a task. N=0 gives the
/// setup alone, for `perf stat`; PART picks `load` or `budget`.
#[test]
#[ignore]
fn budget_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|n| n.parse().ok()).unwrap_or(d);
    let mut app = App::offline(&["alice"]);
    let rows = env("ROWS", 100_000) as i64;
    app.hub
        .write(|s| {
            (0..rows).try_for_each(|r| {
                let (name, note) = match r % 5 {
                    0 => ("cost", Some(if r % 10 == 0 { "api" } else { "plan" })),
                    n => (["", "q6", "rows", "size", "ms"][n as usize], None),
                };
                s.add_metric(r / 5 + 1, SYSTEM, name, 1.0, Some("$"), None, note).map(drop)
            })
        })
        .unwrap();
    app.hub.add_task("t", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut String::new())).unwrap();
    app.agents[0].init = Some(member_types::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = Paid::Plan;
    app.delivery.claims.insert(1, Claim { owner: Some(working("alice", 0.0, (Paid::Plan, 0))), ..Claim::default() });
    let n = env("N", 20);
    let load = std::env::var("PART").as_deref() == Ok("load");
    let mut all = Vec::new();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        if load {
            all.clear();
            app.hub.read(|s| s.metrics(&mut all)).unwrap();
        } else {
            app.over_budget(0);
        }
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("{}: {allocs} allocations, {bytes} bytes, {took:?} per call", if load { "load" } else { "budget" });
}

/// The cost of a Claude member's MCP ask as the TUI takes it, per ask:
/// `taskset -c 2 cargo nextest run --run-ignored only mcp_ask_cost --no-capture`.
#[test]
#[ignore]
fn mcp_ask_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    let rounds = 2000;
    let events: Vec<_> = (0..rounds)
        .map(|n| AgentEvent::McpAsk {
            request_id: format!("r{n}"),
            tool: "mcp__collab__stoolap__version".into(),
            input: serde_json::json!({"text": "hi"}),
            server: "stoolap".into(),
            target: "Send to MCP server stoolap at https://mcp.example.invalid:443/v1, tool version".into(),
            name: "version".into(),
            warning: false,
        })
        .collect();
    let (allocs, bytes, at) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), std::time::Instant::now());
    for e in events {
        app.agent_event(0, e);
    }
    let took = at.elapsed() / rounds;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(rounds), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(rounds));
    assert_eq!(app.asks.len(), rounds as usize);
    println!("mcp ask: {took:?}, {allocs} allocations, {bytes} bytes per ask");
}

/// The cost of a turn's events on the screen, for each provider: a tool
/// line, the context, the use, and the turn's end. `N` rounds (2000 by
/// default; 0 measures the rest of the run for `perf stat`).
/// `taskset -c 2 cargo nextest run --run-ignored only turn_events_cost --no-capture`.
#[test]
#[ignore]
fn turn_events_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let rounds: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    for kind in [harness::Kind::Claude, harness::Kind::OpenAi, harness::Kind::Antigravity] {
        let mut app = App::offline(&["alice"]);
        app.agents[0].harness = kind;
        let events: Vec<_> = (0..rounds)
            .flat_map(|n| {
                [
                    AgentEvent::ToolUse { id: format!("t{n}"), name: "Read".into(), input: serde_json::json!({"file_path": "src/lib.rs"}) },
                    AgentEvent::Context(40_000, Some(std::time::Duration::from_secs(300))),
                    AgentEvent::Used([1, 30_000, 20_000, 500]),
                    AgentEvent::TurnEnd { is_error: false, cost: None, window: 200_000, error: String::new(), retry: Never },
                ]
            })
            .collect();
        let (allocs, bytes, at) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), std::time::Instant::now());
        for e in events {
            app.agent_event(0, e);
        }
        let per = rounds.max(1);
        let took = at.elapsed() / per;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(per), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(per));
        println!("turn events {kind:?}: {took:?}, {allocs} allocations, {bytes} bytes per turn");
    }
}

/// A process that keeps each turn's `suggest`.
struct Suggests(std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>);

impl crate::harness::Harness for Suggests {
    fn send(&mut self, _: &str, turn: &crate::harness::Turn) -> std::io::Result<()> {
        self.0.lock().unwrap().push(turn.suggest.map(str::to_owned));
        Ok(())
    }
    fn send_question(&mut self, text: &str, turn: &crate::harness::Turn, wake: crate::runtime::hub::QuestionWake) -> std::io::Result<()> {
        assert!(text.contains("The user answered question #") || text.contains("Open tasks you can claim:") || crate::runtime::wake::is_quick(text));
        wake.write_local(|| self.send(text, turn))
    }
    fn compact(&mut self) -> std::io::Result<()> {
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

/// What the user's post to no one costs to hand out, with no advisor:
/// `cargo test -q --lib user_post_cost -- --ignored --nocapture`, run
/// alone for the allocations.
#[test]
#[ignore]
fn user_post_cost() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    // POSTS sets the count: perf stat's instructions at two counts, less
    // one another, are the posts' own
    let n: u32 = std::env::var("POSTS").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let mut took = Duration::ZERO;
    let (mut allocs, mut bytes) = (0, 0);
    for i in 0..n {
        let p = Posted {
            id: i64::from(i) + 1,
            author: "robin".into(),
            kind: "say".into(),
            body: "add a parser".into(),
            // as the hub names a message to no one
            mentions: vec!["all".into()],
            about: Default::default(),
        };
        let start = Instant::now();
        let before = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed), crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed));
        app.posted(p);
        allocs += crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - before.0;
        bytes += crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed) - before.1;
        took += start.elapsed();
        for a in &mut app.agents {
            a.queue.clear();
        }
        app.entries.clear();
    }
    println!("{:?}, {} allocations, {} bytes per post", took / n, allocs as f64 / f64::from(n), bytes as f64 / f64::from(n));
}

/// What tern's status costs a loop with three messages unread:
/// `program_status` N times. N=0 gives the setup alone, for `perf stat`.
/// `cargo test --release --lib program_status_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn program_status_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(100_000u64);
    let mut app = app();
    for (id, body) in
        [(7, "@robin the **lexer** is done"), (8, "@robin re #7 (\"the lexer\"): and `parse` too"), (9, "@robin **Done**: all 898 tests pass.\nMore.")]
    {
        let i = app.entry("lark", None, Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
        app.entries[i].post = id;
        app.unread.push(i);
    }
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        app.program_status(&mut out, &mut msg);
        std::hint::black_box(&out);
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("program_status: {allocs} allocations, {bytes} bytes, {took:?} per call; {}", msg.text);
}

fn suggestion_texts(app: &App) -> Vec<&str> {
    app.ghosts.iter().map(|g| g.text.as_str()).collect()
}

/// What the full welcome logo costs per draw. FRAMES=0 for the setup alone
/// under `perf stat -e cpu_core/instructions/u`. Run alone:
/// cargo nextest run logo_cost --run-ignored only --no-capture
#[test]
#[ignore]
fn logo_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(5000);
    drop(std::hint::black_box(logo(usize::MAX)));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(logo(usize::MAX)));
    }
    let n = n.max(1);
    println!(
        "{:.1} allocs, {:.1} B, {:.2} µs per draw",
        (crate::ALLOCS.load(Relaxed) - allocs) as f64 / n as f64,
        (crate::ALLOC_BYTES.load(Relaxed) - bytes) as f64 / n as f64,
        start.elapsed().as_secs_f64() * 1e6 / n as f64,
    );
}

/// What a waiting restart's check costs a loop pass, with two turns under
/// way: N of them (N=0 for the setup alone, under perf).
#[test]
#[ignore = "measure on a quiet core"]
fn waiting_restart_tick_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob", "carol"]);
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Asking;
    app.waiting = true;
    app.asked = Some("carol".into());
    app.restart_if_idle();
    let n: u32 = std::env::var("N").ok().and_then(|s| s.parse().ok()).unwrap_or(100_000);
    let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        app.restart_if_idle();
    }
    let n = f64::from(n.max(1));
    eprintln!(
        "{:.2} ns / {:.2} allocations / {:.2} bytes per pass",
        start.elapsed().as_secs_f64() * 1e9 / n,
        (crate::ALLOCS.load(Relaxed) - a) as f64 / n,
        (crate::ALLOC_BYTES.load(Relaxed) - b) as f64 / n,
    );
    assert!(app.waiting);
}

/// What reading the sign-in costs a message to an OpenAI member:
/// N reads of a signed-in record, as `tell` makes one.
#[test]
#[ignore]
fn sign_state_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let home = tempfile::tempdir().unwrap();
    harness::openai::oauth::sign_in_fake(home.path());
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    let n = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000u64);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        app.sign_state();
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("sign_state: {allocs} allocations, {bytes} bytes, {took:?} per message");
    harness::openai::models::HOME.set(None);
}

/// What an OpenAI request's Context costs the screen: its card's
/// tokens read again from openai_requests, ROWS of its session (250: a
/// day of `test`'s). TTL=300 includes the warmth signal. N=0 gives the setup
/// alone, for `perf stat`.
#[test]
#[ignore]
fn context_cost() {
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    use std::sync::atomic::Ordering::Relaxed;
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|n| n.parse().ok()).unwrap_or(d);
    let mut app = App::offline(&["test"]);
    let a = &mut app.agents[0];
    (a.harness, a.model, a.session, a.window) = (harness::Kind::OpenAi, Some("openai/gpt-6-sol".into()), Some("s1".into()), 272_000);
    let usage = Usage { input: 170_000, cached: 169_000, output: 900, reasoning: 0, tier: None };
    let r = Request { name: "test", session: "s1", turn: 1, seq: 0, kind: "turn", model: "gpt-6-sol", effort: None };
    app.hub
        .write(|s| {
            (0..env("ROWS", 250)).try_for_each(|_| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 }).map(drop))
        })
        .unwrap();
    let n = env("N", 2000);
    let ttl = env("TTL", 0);
    let ttl = (ttl > 0).then_some(Duration::from_secs(ttl));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        app.agent_event(0, AgentEvent::Context(170_900, ttl));
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("context: {allocs} allocations, {bytes} bytes, {took:?} per event; {:?}", app.agents[0].tokens);
}

/// The Context sheet's cost: an OpenAI member's request reads its last request's
/// tokens too (one more query), and the Context sheet builds its rows each
/// frame. `cargo test --release openai_context_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn openai_context_cost() {
    use crate::store::{Ended, Request};
    use harness::openai::responses::Usage;
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    let mut app = App::offline(&["test"]);
    let a = &mut app.agents[0];
    (a.harness, a.model, a.session, a.status, a.window) = (harness::Kind::OpenAi, Some("openai/gpt-6-sol".into()), Some("s1".into()), Status::Idle, 272_000);
    // ROWS requests, a tenth of them the member's session's (200 at 2000);
    // or DB=file:///copy and SESSION=its session, a database on disk
    let rows: u64 = std::env::var("ROWS").ok().and_then(|n| n.parse().ok()).unwrap_or(2_000);
    if let Ok(dsn) = std::env::var("DB") {
        let db = stoolap::Database::open(&dsn).unwrap();
        app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        app.agents[0].session = std::env::var("SESSION").ok();
    }
    for seq in (0..rows).filter(|_| std::env::var("DB").is_err()) {
        let usage = Usage { input: 100_000 + seq, cached: 90_000, output: 900, reasoning: 300, tier: None };
        let session = if seq % 10 == 0 { "s1" } else { "other" };
        let r = Request { name: "test", session, turn: 1, seq: seq as i64, kind: "turn", model: "gpt-6-sol", effort: None };
        app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 })).unwrap();
    }
    app.agents[0].context = 101_000;
    let n: u32 = std::env::var("RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(2_000);
    // the card's count as a start leaves it
    app.tokens(0);
    let counted = app.agents[0].tokens[0];
    // `pre` runs before each call, not measured
    let mut measure_after = |what: &str, pre: &mut dyn FnMut(&mut App), f: &mut dyn FnMut(&mut App)| {
        let (mut allocs, mut bytes, mut took) = (0, 0, Duration::ZERO);
        for _ in 0..n {
            pre(&mut app);
            let (c, b, t) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
            f(&mut app);
            took += t.elapsed();
            (allocs, bytes) = (allocs + crate::ALLOCS.load(Relaxed) - c, bytes + crate::ALLOC_BYTES.load(Relaxed) - b);
        }
        println!("{what}: {} allocations, {} bytes, {:?} per call", allocs / n as u64, bytes / n as u64, took / n);
    };
    let mut measure = |what: &str, f: &mut dyn FnMut(&mut App)| measure_after(what, &mut |_| (), f);
    measure("requests_in (all)", &mut |app| {
        let session = app.agents[0].session.clone().unwrap();
        app.hub.write(|s| s.requests_in(&session, 0)).unwrap();
    });
    measure("tokens (after: + last_in)", &mut |app| app.tokens(0));
    // the rows the Context sheet adds each frame
    measure("requested (a frame's rows)", &mut |app| drop(requested(&app.agents[0], app.route(&app.agents[0]))));
    // a request of its session before each, as a turn's Context event
    // follows one: the count goes on by one each time
    let mut seq = 0;
    measure_after(
        "tokens (a new request each)",
        &mut |app| {
            let session = app.agents[0].session.clone().unwrap();
            let usage = Usage { input: 100_000, cached: 90_000, output: 900, reasoning: 300, tier: None };
            let r = Request { name: "test", session: &session, turn: 2, seq, kind: "turn", model: "gpt-6-sol", effort: None };
            app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 })).unwrap();
            seq += 1;
        },
        &mut |app| app.tokens(0),
    );
    assert_eq!(app.agents[0].tokens[0], counted + u64::from(n));
}
