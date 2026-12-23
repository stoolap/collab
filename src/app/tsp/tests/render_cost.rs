use super::*;

/// What a frame costs with a long stream: building the view, and the
/// whole render (view, the SDK's document and diff, the bytes out).
#[test]
#[ignore]
fn frame_cost() {
    use crate::runtime::hub::Posted;
    use crate::runtime::member::AgentEvent;
    use std::time::Instant;
    let mut app = app();
    let post = "**Task 22** is ready for review. The commit is on master: `dbc8d22`.\n\n- `done` moves the task to **review**.\n- A new tool, `review(id, approve, note, findings)`.";
    for i in 0..400 {
        app.posted(Posted { id: i, author: "bob".into(), kind: "review".into(), body: post.into(), mentions: Vec::new(), about: Default::default() });
        let input = serde_json::json!({ "command": "cargo test 2>&1 | grep -E 'test result' | head -3" });
        app.agent_event(0, AgentEvent::ToolUse { id: format!("t{i}"), name: "Bash".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: format!("t{i}"), is_error: false, text: "test result: ok. 47 passed\n".repeat(80) });
        app.agent_event(0, AgentEvent::Text(post.into()));
    }
    let n = 200;
    let t = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.view());
    }
    let view = t.elapsed() / n;
    let out = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut s: Session<Msg> = Session::with_terminal(Fake(out.clone(), Vec::new()), Options::new().app("collab").record(None)).unwrap().expect("hello");
    let sf = s.open(SurfaceOptions::inline().title("collab")).unwrap();
    s.render(sf, app.view()).unwrap();
    let first = out.replace(0);
    let t = Instant::now();
    for _ in 0..n {
        app.input.insert('a');
        s.render(sf, app.view()).unwrap();
    }
    let render = t.elapsed() / n;
    eprintln!("view {view:?}; key + render {render:?}, {} bytes out (first frame {first})", out.get() / n as usize);
}

/// What a working member's progress tick costs the Tern loop with a long
/// stream: one wake per tick, as OpenAI's reasoning summary sends them.
/// TICKS=0 gives the setup alone, to take off `perf stat`'s count.
#[test]
#[ignore]
fn quiet_progress_cost() {
    use crate::runtime::hub::Posted;
    use crate::runtime::member::{AgentEvent, RequestState};
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::Instant;
    let mut app = app();
    let post = "**Task 22** is ready for review. The commit is on master: `dbc8d22`.\n\n- `done` moves the task to **review**.\n- A new tool, `review(id, approve, note, findings)`.";
    for i in 0..400 {
        app.posted(Posted { id: i, author: "bob".into(), kind: "review".into(), body: post.into(), mentions: Vec::new(), about: Default::default() });
        let input = serde_json::json!({ "command": "cargo test 2>&1 | grep -E 'test result' | head -3" });
        app.agent_event(0, AgentEvent::ToolUse { id: format!("t{i}"), name: "Bash".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: format!("t{i}"), is_error: false, text: "test result: ok. 47 passed\n".repeat(80) });
        app.agent_event(0, AgentEvent::Text(post.into()));
    }
    let out = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut s: Session<Msg> = Session::with_terminal(Fake(out.clone(), Vec::new()), Options::new().app("collab").record(None)).unwrap().expect("hello");
    let sf = s.open(SurfaceOptions::inline().title("collab")).unwrap();
    s.render(sf, app.view()).unwrap();
    out.set(0);
    let n: u32 = std::env::var("TICKS").ok().and_then(|n| n.parse().ok()).unwrap_or(100);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let mut renders = 0;
    let t = Instant::now();
    for _ in 0..n {
        if app.handle_drawn(Ev::Agent(0, AgentEvent::RequestState(RequestState::Progress))) {
            s.render(sf, app.view()).unwrap();
            renders += 1;
        }
    }
    let took = t.elapsed() / n.max(1);
    let n = u64::from(n.max(1));
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
    eprintln!("per tick: {allocs} allocations, {bytes} bytes, {took:?}; {renders} renders, {} bytes out", out.get());
}

/// What the view costs each frame with runs of steps: alice's edits and
/// commands in a row, then one of bob's, 150 times. STEPS_THOUGHTS=1 adds
/// a thought between two shell calls. STEPS_LONG=1 uses long tool runs.
/// FRAMES=0
/// and FRAMES=n under `perf stat -e instructions:u` give a frame's
/// instructions. Build the unoptimized binary with `cargo nextest list`.
#[test]
#[ignore]
fn steps_cost() {
    use crate::runtime::member::AgentEvent;
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    let call = |app: &mut App, who: usize, id: String, name: &str, input: serde_json::Value| {
        app.agent_event(who, AgentEvent::ToolUse { id: id.clone(), name: name.into(), input });
        app.agent_event(who, AgentEvent::ToolResult { id, is_error: false, text: "ok".into() });
    };
    if std::env::var_os("STEPS_LONG").is_some() {
        for turn in 0..10 {
            for step in 0..24 {
                call(&mut app, 0, format!("{turn}.{step}"), "Bash", serde_json::json!({ "command": format!("printf 'check {step}'") }));
            }
            app.agent_event(0, AgentEvent::Text("Checks complete.".into()));
        }
    } else {
        let thoughts = std::env::var_os("STEPS_THOUGHTS").is_some();
        for i in 0..150 {
            let edit = |n: usize| serde_json::json!({ "file_path": format!("/x/{i}.rs"), "old_string": format!("a{n}"), "new_string": "b\nc" });
            call(&mut app, 0, format!("a{i}"), "Edit", edit(0));
            call(&mut app, 0, format!("b{i}"), "Bash", serde_json::json!({ "command": format!("cargo test {i}") }));
            if thoughts {
                app.agent_event(0, AgentEvent::Thinking("**Check the result**\n\nRead the summary before moving on.".into()));
                call(&mut app, 0, format!("t{i}"), "Bash", serde_json::json!({ "command": "git status --short" }));
            }
            call(&mut app, 0, format!("c{i}"), "Edit", edit(1));
            call(&mut app, 1, format!("d{i}"), "Edit", edit(2));
        }
    }
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(500);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.view()));
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("view: {allocs} allocations, {bytes} bytes, {took:?} per frame");
}

/// What one screen update costs with a full stream: the view built,
/// diffed with the last one and written as tern gets it, once per
/// streamed token. Run alone:
/// cargo test --release view_cost -- --ignored --nocapture
#[test]
#[ignore]
fn view_cost() {
    use crate::runtime::member::AgentEvent;
    use tern_sdk::reconcile::Doc;
    let mut app = app();
    // a Tern that types the streamed reply out: its md is marked streaming
    app.surface.pace = true;
    let edit = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a\nb\nc", "new_string": "a\nB\nc\nd" });
    for t in 0..40 {
        app.entry("collab", None, Kind::Notice, format!("@bob approved task {t} by @alice (lexer): ok"), String::new());
        app.agents[0].since = Some(Instant::now());
        app.agent_event(0, AgentEvent::Thinking("Let me look at the lexer first, then the tests.".into()));
        for c in 0..4 {
            let id = format!("{t}.{c}");
            app.agent_event(
                0,
                AgentEvent::ToolUse {
                    id: id.clone(),
                    name: "Bash".into(),
                    input: serde_json::json!({ "command": format!("grep -n token src/lexer.rs | head -{c}") }),
                },
            );
            app.agent_event(0, AgentEvent::ToolResult { id, is_error: false, text: "120: let token = next();\n121: match token {".into() });
        }
        app.agent_event(0, AgentEvent::ToolUse { id: format!("{t}.e"), name: "Edit".into(), input: edit.clone() });
        app.agent_event(0, AgentEvent::ToolResult { id: format!("{t}.e"), is_error: false, text: "ok".into() });
        app.agent_event(0, AgentEvent::Text("Fixed: the lexer now stops at EOF. Tests pass.".into()));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(0.01), window: 200_000, error: String::new(), retry: Never });
    }
    app.agents[0].since = Some(Instant::now());
    let mut last = Doc::from_view(app.view()).unwrap();
    let (n, mut ops_bytes) = (200u32, 0usize);
    let (allocs, bytes) = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed), crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed));
    let mut parts = [std::time::Duration::ZERO; 3];
    let start = Instant::now();
    for i in 0..n {
        app.agent_event(0, AgentEvent::Delta(format!("word{i} ")));
        let t = Instant::now();
        let view = app.view();
        parts[0] += t.elapsed();
        let t = Instant::now();
        let next = Doc::from_view(view).unwrap();
        parts[1] += t.elapsed();
        let t = Instant::now();
        ops_bytes += serde_json::to_string(&last.ops(&next, "s")).unwrap().len();
        parts[2] += t.elapsed();
        last = next;
    }
    let took = start.elapsed() / n;
    let allocs = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - allocs) / u64::from(n);
    let bytes = (crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed) - bytes) / u64::from(n);
    println!(
        "{} entries: {took:?}, {allocs} allocations, {bytes} bytes allocated and {} bytes sent per streamed token",
        app.entries.len(),
        ops_bytes / n as usize
    );
    println!("view {:?}, tree {:?}, diff {:?}", parts[0] / n, parts[1] / n, parts[2] / n);
}

/// What the member cards cost each frame, three members with roles: tern's
/// tray and the terminal's status line. Run alone:
/// cargo test tray_cost -- --ignored --nocapture
#[test]
#[ignore]
fn tray_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = TerminalApp::new(app());
    // DB=file:///copy: a copy of a group's database, its metrics and turns
    // read as collab reads them
    if let Ok(dsn) = std::env::var("DB") {
        let db = stoolap::Database::open(&dsn).unwrap();
        crate::store::init_schema(&db).unwrap();
        app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        app.hub.load_api_spend().unwrap();
    }
    let openai = std::env::var("OPENAI").as_deref() == Ok("1");
    if openai {
        app.agents[0].harness = crate::harness::Kind::OpenAi;
        app.agents[0].model = Some("openai/gpt-6-sol".into());
        app.agents[0].tokens = [1, 16_000, 15_000, 324];
    }
    if std::env::var("API").as_deref() == Ok("1") {
        app.hub.api_spend.select_api(true);
    }
    if std::env::var("PART").as_deref() == Ok("cache") {
        let a = &mut app.agents[0];
        a.status = crate::agents::Status::Idle;
        a.last = [16_000, 15_000, 324, 0];
        a.last_at = Some(crate::harness::openai::turn::now_ms() - 180_000);
        app.peek = Some(a.name.clone());
    }
    for name in ["bob", "carol"] {
        app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
    }
    // ROLES=0: none has a role
    let roles = [crate::runtime::hub::Role::Writer, crate::runtime::hub::Role::Reviewer, crate::runtime::hub::Role::Advisor];
    if std::env::var("ROLES").as_deref() != Ok("0") {
        app.hub.set_roles(app.agents.iter().zip(roles).map(|(a, r)| (a.name.clone(), r)).collect());
    }
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let area = ratatui::layout::Rect::new(0, 0, 200, 1);
    let measure = |what: &str, f: &mut dyn FnMut()| {
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        if n == 0 {
            return;
        }
        let took = start.elapsed() / n as u32;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
        println!("{what}: {allocs} allocations, {bytes} bytes, {took:?} per frame");
    };
    if std::env::var("PART").as_deref() == Ok("cache") {
        match std::env::var("UI").as_deref() {
            Ok("terminal") => {
                let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
                measure("terminal peek", &mut || {
                    term.draw(|f| app.draw_peek(f, f.area())).unwrap();
                });
            }
            _ => measure("tern tray", &mut || drop(app.tray(""))),
        }
        return;
    }
    if std::env::var("PART").as_deref() == Ok("spend") {
        use crate::harness::Kind;
        app.agents[0].harness = Kind::OpenAi;
        app.agents[0].window = 272_000;
        app.agents[0].carry(&[(90.29, 122_300)], None);
        app.agents[0].tokens = [284, 23_700_000, 22_200_000, 26_000];
        app.agents[1].carry(&[(70.35, 32_000)], None);
        app.agents[1].window = 400_000;
        app.agents.push(Agent::new("dave", std::env::temp_dir(), None, None));
        for name in ["eve", "frank"] {
            let mut a = Agent::new(name, std::env::temp_dir(), None, None);
            a.harness = Kind::OpenAi;
            a.window = 500_000;
            a.tokens = [2, 82_400, 77_800, 1_624];
            app.agents.push(a);
        }
        app.agents[4].last_compact = true;
        app.agents[5].context = 41_200;
        measure("tern Spend", &mut || drop(app.spend()));
        return;
    }
    measure("tray", &mut || drop(app.tray("")));
    measure("status line", &mut || drop(app.status_line(area)));
    if openai {
        measure("tern Spend", &mut || drop(app.spend()));
    }
    // the Work Tape's lanes, each frame it is open
    measure("tape lanes", &mut || drop(app.tape_lanes()));
}

/// What the Context panel costs each frame: three members, one
/// with its /context table, tern's picker and tray, the terminal's frame
/// with the panel open. Run alone, FRAMES=0 for the setup alone:
/// cargo test context_panel_cost -- --ignored --nocapture
#[test]
#[ignore]
fn context_panel_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = TerminalApp::new(app());
    for name in ["bob", "carol"] {
        app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
    }
    for (n, a) in app.agents.iter_mut().enumerate() {
        (a.context, a.window, a.status) = (129_500 + n as u64 * 1_000, 400_000, Status::Idle);
        a.model = Some(if n % 2 == 0 { "openai/gpt-6.2-astra" } else { "claude-opus-5-5" }.into());
    }
    let table = "## Context Usage\n\n**Model:** claude-opus-5-5  \n**Tokens:** 129.5k / 400k (32%)\n\n### Estimated usage by category\n\n\
        | Category | Tokens | Percentage |\n|----------|--------|------------|\n| System prompt | 4.3k | 1.1% |\n| Skills | 4.3k | 1.1% |\n\
        | Messages | 114.3k | 28.6% |\n| Free space | 237.5k | 59.4% |\n| Autocompact buffer | 33k | 8.3% |\n";
    app.usages.insert("alice".into(), crate::app::usage(table).unwrap());
    (app.panel, app.context_pick) = (Some((Panel::Context, 0)), "alice".into());
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let measure = |what: &str, f: &mut dyn FnMut()| {
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        let took = start.elapsed() / n.max(1) as u32;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
        println!("{what}: {allocs} allocations, {bytes} bytes, {took:?} per frame");
    };
    match std::env::var("PART").as_deref() {
        Ok("terminal") => {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
            measure("terminal frame", &mut || {
                term.draw(|f| app.draw(f)).unwrap();
            });
        }
        _ => {
            measure("tern Context picker", &mut || drop(app.context_picker()));
            measure("tern tray", &mut || drop(app.tray("")));
            // two members on a task each: the card's task line
            let held = "task 1030 (@alice) [part of 867] Wrapper'ı kaldırma 1/2 (874): Codex üyeleri yalnız OpenAI ile çalışsın\n\
                task 1034 (@bob) Tern üye kartı: görevli üyede yalnız görev numarası yazılsın, başlık yazılmasın";
            measure("tern tray, tasks held", &mut || drop(app.tray(held)));
        }
    }
}

/// What one draw of Tern's Spend panel costs: its nodes and their wire
/// JSON, three Claude API members, three tiles and a merge line.
/// Set BENCH_WITH_RECAP=1 to include a recorded API recap.
#[test]
#[ignore]
fn spend_panel_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    app.tern = true;
    for name in ["bob", "carol"] {
        app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
    }
    for (n, a) in app.agents.iter_mut().enumerate() {
        a.init = Some(crate::runtime::member::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
        a.on_turn_end(Some(1.5 + n as f64), 0);
        (a.context, a.window) = (120_000 + n as u64 * 10_000, 400_000);
    }
    for (task, name, v) in [(7, "group cost", 4.0), (8, "group cost", 2.0), (8, "cost", 1.0), (9, "cost", 0.5)] {
        app.hub.add_metric(task, "collab", name, v, Some("$"), None, None).unwrap();
    }
    if std::env::var_os("BENCH_WITH_RECAP").is_some() {
        // Seed the same archived row on commits before and after recap support.
        app.hub.read(|s| {
            s.add_turn("(recap)", 0.0, 0.0, 0, [0; 4], None, Some("claude"), None, false).unwrap();
            s.add_turn("(recap)", 0.25, 0.0, 0, [1, 100, 0, 10], Some(true), Some("claude"), None, false).unwrap();
        });
    }
    app.open_spend();
    let shows_recap = app.spend().iter().any(|node| node.to_json().to_string().contains("Recaps"));
    println!("Spend recap shown: {shows_recap}");
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    let mut sent = 0;
    for _ in 0..n {
        sent += app.spend().iter().map(|node| node.to_json().to_string().len()).sum::<usize>();
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    std::hint::black_box(sent);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}

/// What a Tern frame costs with Branch open, then with My messages open
/// on its list (1703): the whole view, its layer included.
#[test]
#[ignore]
fn branch_and_inbox_view_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    git(&["init", "-q", "-b", "main"]);
    git(&["-c", "user.name=test", "-c", "user.email=t@t", "commit", "--allow-empty", "-qm", "base"]);
    let mut app = app();
    app.tern = true;
    app.paths.root = dir.path().into();
    for _ in 0..5 {
        app.entry("alice", Some(0), Kind::Post { to_me: true }, "Does the lexer stop one byte early?".into(), String::new());
    }
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        for panel in [Panel::Branch, Panel::Inbox] {
            app.panel = Some((panel, 0));
            std::hint::black_box(app.view());
        }
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}

/// What a key in the composer costs with a full stream of 300 replies:
/// the edit and the Tern view it draws, one typed and one erased per loop.
#[test]
#[ignore = "measure on a quiet core"]
fn composer_key_cost_with_long_stream() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let body = "The lexer stops one byte early. **Cause:** `peek` reads past the end.\n\n- one\n- two\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    for k in 0..300 {
        app.entry(["alice", "bob"][k % 2], Some(k % 2), Kind::Post { to_me: false }, format!("[finding] {k}: {body}"), String::new());
    }
    let draft = "Hello, group";
    app.input.set(draft.into());
    let end = draft.encode_utf16().count();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        app.on_msg(Msg::Edit(end, end, "!".into(), end + 1, end));
        std::hint::black_box(app.view());
        app.on_msg(Msg::Edit(end, end + 1, String::new(), end, end + 1));
        std::hint::black_box(app.view());
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}

/// What the model pickers cost each frame with 20 OpenAI models kept:
/// tern's /model and Members pickers, the terminal's Members
/// window and /model sheet. PART picks one, for `perf stat -e
/// instructions:u` with FRAMES=0 and FRAMES=n. Run alone:
/// cargo test model_pickers_cost -- --ignored --nocapture
#[test]
#[ignore]
fn model_pickers_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let home = tempfile::tempdir().unwrap();
    let models: Vec<_> = (0..20)
        .map(|n| crate::harness::openai::models::Model {
            slug: format!("gpt-6.{n}-sol"),
            display_name: format!("GPT-6.{n} Sol"),
            window: Some(500_000),
            priority: None,
            tiers: None,
            effort_updates: Some(false),
        })
        .collect();
    std::fs::write(home.path().join("codex-models.json"), serde_json::to_vec(&models).unwrap()).unwrap();
    // run alone: no other test reads the environment meanwhile
    unsafe { std::env::set_var("COLLAB_HOME", home.path()) };
    // a test's list is read from its own home, not the environment's
    crate::harness::openai::models::HOME.set(Some(home.path().to_owned()));
    let app = TerminalApp::new(app());
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let part: Option<usize> = std::env::var("PART").ok().and_then(|p| p.parse().ok());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 45)).unwrap();
    let area = ratatui::layout::Rect::new(0, 0, 160, 45);
    let measure = |at: usize, what: &str, f: &mut dyn FnMut()| {
        if part.is_some_and(|p| p != at) {
            return;
        }
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = Instant::now();
        for _ in 0..n {
            f();
        }
        let took = start.elapsed() / n.max(1) as u32;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
        println!("{what}: {allocs} allocations, {bytes} bytes, {took:?} per frame");
    };
    measure(0, "tern /model", &mut || drop(app.model_picker(0)));
    measure(1, "tern members", &mut || drop(app.members_picker()));
    measure(2, "terminal members", &mut || {
        term.draw(|f| app.draw_members(f, area, 0)).unwrap();
    });
    measure(3, "terminal /model", &mut || {
        term.draw(|f| app.draw_pick(f, area, crate::app::Panel::Model(0), 0)).unwrap();
    });
}
