use super::*;
use crate::app::AgentEvent;
use tern_sdk::reconcile::Doc;

const SECRET_FIXTURE: &str = "ghp_0123456789abcdefABCDEF0123456789abcd";

fn command(app: &mut App, id: &str, command: &str) {
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: id.into(), tool: "Bash".into(), input: json!({"command": command}), suggestions: Value::Null, why: String::new() },
    );
}

fn browser(app: &mut App, origin: String) -> std::sync::mpsc::Receiver<crate::mcp_tools::Approval> {
    use crate::runtime::forward::Card;

    app.agents[0].status = crate::agents::Status::Working;
    app.agents[0].planning = true;
    let (answer, rx) = std::sync::mpsc::channel();
    let event = AgentEvent::BrowserAsk { request_id: "browser:fixture".into(), origin };
    app.handle(Ev::Forwarded(app.agents[0].name.clone(), Card::Ask { event: Box::new(event), answer, warning: false, stop: Default::default() }));
    rx
}

fn long_origin() -> String {
    let host = format!("{}.{}.{}.{}.test", "a".repeat(63), "b".repeat(63), "c".repeat(63), "d".repeat(56));
    assert_eq!(host.len(), 253);
    let origin = format!("https://{host}:443");
    assert_eq!(crate::browser::Origin::parse(&origin).unwrap().to_string(), origin);
    origin
}

pub(super) fn scene(kind: &str) -> App {
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = crate::harness::Kind::Claude;
    match kind {
        "command" => {
            command(&mut app, "first", "git status --short");
            command(&mut app, "second", "cargo fmt --check");
            command(&mut app, "third", "cargo check");
        }
        "mcp" => app.agent_event(
            0,
            AgentEvent::McpAsk {
                request_id: "mcp".into(),
                tool: "mcp__fixture__search".into(),
                input: json!({"query": "offline_queue_".repeat(120), "fixture": SECRET_FIXTURE}),
                server: "fixture".into(),
                target: format!("Send to MCP server fixture at https://example.test/mcp, tool search\nFixture detail: {SECRET_FIXTURE}"),
                name: "search".into(),
                warning: true,
            },
        ),
        "once" => app.agent_event(
            0,
            AgentEvent::RuleAsk {
                request_id: "once".into(),
                tool: "Read".into(),
                input: json!({"file_path": "notes.txt"}),
                rule: "Allow only this read".into(),
            },
        ),
        "short" => command(&mut app, "short", &format!("for crate in cli server; do\n\tCARGO_TOKEN={SECRET_FIXTURE} cargo publish -p $crate\ndone")),
        "lines" => {
            let steps: String = (1..=99).map(|n| format!("step {n}\n\n")).collect();
            command(&mut app, "lines", &format!("sh <<'EOF'\n{steps}EOF"));
        }
        "wide" => command(
            &mut app,
            "wide",
            "cargo nextest run --workspace --all-features --no-fail-fast --test-threads 4 --config 'build.jobs=16' -E 'test(permission) or test(command)' && cargo clippy --workspace --all-targets --all-features -- -D warnings && cargo doc --no-deps",
        ),
        "long" => command(&mut app, "long", &format!("printf %s {}", "x".repeat(2048))),
        _ => unreachable!(),
    }
    app
}

#[test]
fn browser_origin_uses_the_same_approval_payload_and_records_the_whole_origin() {
    use crate::mcp_tools::Approval;

    for (action, outcome, expected) in [("allow", "allowed", Approval::Once), ("always", "always", Approval::Always), ("deny", "denied", Approval::Deny)] {
        let mut app = App::offline(&["moss"]);
        let origin = long_origin();
        let rx = browser(&mut app, origin.clone());
        let props = |app: &App| app.view().regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap().props().clone();
        app.tern = true;
        let view = app.view();
        let tern = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
        assert_eq!(tern.props()["target"], "");
        assert!(tern.props().get("command").is_none());
        assert_eq!(tern.props()["role"], "collab.ask.command");
        assert_eq!(tern.props()["ask"]["text"], format!("{origin}\n\n{}", crate::app::asks::BROWSER_SCOPE));
        app.surface.browser = true;
        let p = props(&app);
        assert_eq!(p["permission"]["literal"], origin);
        assert_eq!(p["permission"]["detail"], crate::app::asks::BROWSER_SCOPE);
        assert_eq!(p["ask"], json!({"always": true}));

        // Exactly the three actions the existing Web renderer sends.
        let action = json!({"ev":"action","sf":"s1","id":format!("dock.ask{}", app.ask_serial().unwrap()),"act":action});
        let terminal = peer();
        terminal.0.borrow_mut().input.push_back(format!("\x1b_tsp;e;{action}\x1b\\").into_bytes());
        let mut session = Session::with_terminal(terminal, options().record(None)).unwrap().unwrap();
        let surface = session.open(SurfaceOptions::screen()).unwrap();
        session.render(surface, app.view()).unwrap();
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("browser card action did not route") };
        app.on_msg(msg);
        assert_eq!(rx.try_recv(), Ok(expected));
        app.ask_log.flush();
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT tool, input, source, reason, outcome FROM asks", 3000, &mut out)).unwrap();
        for value in [origin.as_str(), "browser", "Open this origin in the site browser.", outcome] {
            assert!(out.contains(value), "{out}");
        }
    }

    let mut app = TerminalApp::offline(&["moss"]);
    let origin = long_origin();
    let _rx = browser(&mut app, origin.clone());
    let lines: String = app.ask_lines(75).into_iter().map(|(line, _)| line.to_string().trim().to_owned()).collect();
    assert!(lines.contains(&origin), "{lines}");
}

#[test]
fn browser_sites_lists_and_revokes_only_from_the_persons_command() {
    let mut app = App::offline(&["moss"]);
    let origin = "https://site.test:443";
    app.hub.write(|store| store.save_browser_origin(origin)).unwrap();
    let generation = app.hub.personal_mcp.browser.site_generation();
    let command = "/browser-sites revoke https://SITE.test";
    let id = app.hub.post("moss", "say", command).unwrap();
    app.posted(crate::app::Posted { id, author: "moss".into(), kind: "say".into(), body: command.into(), mentions: vec![], about: Default::default() });
    assert_eq!(app.hub.read(|s| s.browser_origins()).unwrap(), [origin]);
    app.submit("/browser-sites");
    assert_eq!(app.entries.last().unwrap().text, format!("Saved browser site approvals:\n{origin}"));
    app.submit(command);
    assert_eq!(app.entries.last().unwrap().text, format!("Revoked site approval for {origin}."));
    assert_eq!(app.hub.personal_mcp.browser.site_generation(), generation + 1);
    assert!(app.hub.read(|s| s.browser_origins()).unwrap().is_empty());
    app.submit(command);
    assert_eq!(app.entries.last().unwrap().text, format!("No saved site approval for {origin}."));
    assert_eq!(app.hub.personal_mcp.browser.site_generation(), generation + 1);
}

#[test]
fn web_permission_has_one_masked_body_and_no_legacy_header() {
    for (kind, more, always, request) in
        [("command", 2, true, "wants to run a command"), ("mcp", 0, true, "wants to call fixture · search"), ("once", 0, false, "wants to use Read a file")]
    {
        let mut app = scene(kind);
        app.surface.browser = true;
        let view = app.view();
        let card = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
        let p = card.props();
        assert_eq!(p["permission"]["member"], "alice");
        assert_eq!(p["permission"]["more"], more);
        assert_eq!(p["permission"]["request"], request);
        assert_eq!(p["ask"]["always"], always);
        assert!(p.get("note").is_none() && p.get("command").is_none() && p["ask"].get("text").is_none());
        assert_eq!(card.child_nodes().len(), 1);
        assert_eq!(card.child_nodes()[0].kind(), "avatar");
        if kind == "mcp" {
            assert!(p["permission"]["literal"].as_str().unwrap().starts_with("Send to MCP server fixture at https://example.test/mcp"));
            for field in ["literal", "detail"] {
                let text = p["permission"][field].as_str().unwrap();
                assert!(text.contains("ghp_…[secret]") && !text.contains(SECRET_FIXTURE), "{field}");
            }
            assert!(p["permission"]["detail"].as_str().unwrap().contains(crate::mcp_tools::APPROVAL_SCOPE));
        }
    }
}

#[test]
#[ignore = "export permission frames outside the worktree"]
fn permission_wire_frames() {
    let dir = Path::new(&std::env::var_os("COLLAB_PERMISSION_FRAMES").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    for (label, kind, web) in [("tern-command", "command", false), ("tern-mcp", "mcp", false), ("tern-once", "once", false), ("web-long", "long", true)] {
        let mut app = scene(kind);
        app.surface.browser = web;
        let _ = record(&dir.join(format!("{label}.jsonl")), &mut app);
    }
    for (kind, origin) in [("browser", "https://site.test:443".into()), ("browser-long", long_origin())] {
        for (label, web) in [("tern", false), ("web", true)] {
            let mut app = App::offline(&["moss"]);
            let _rx = browser(&mut app, origin.clone());
            app.surface.browser = web;
            let _ = record(&dir.join(format!("{label}-{kind}.jsonl")), &mut app);
        }
        use ratatui::backend::{Backend, CrosstermBackend, TestBackend};
        let mut app = TerminalApp::offline(&["moss"]);
        let _rx = browser(&mut app, origin);
        let mut terminal = ratatui::Terminal::new(TestBackend::new(120, 36)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let mut ansi = CrosstermBackend::new(std::fs::File::create(dir.join(format!("terminal-{kind}.ansi"))).unwrap());
        ansi.draw(terminal.backend().buffer().content().iter().enumerate().map(|(i, cell)| ((i % 120) as u16, (i / 120) as u16, cell))).unwrap();
        ansi.flush().unwrap();
    }
}

#[test]
#[ignore = "measure the Web permission frame on a quiet core"]
fn permission_web_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = scene("long");
    app.tern = true;
    app.surface.browser = true;
    let now = Instant::now();
    let frame = || Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    std::hint::black_box(frame());
    let count: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..count {
        std::hint::black_box(frame());
    }
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
}
