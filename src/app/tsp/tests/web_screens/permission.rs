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

fn server_card(app: &mut App, event: AgentEvent) -> std::sync::mpsc::Receiver<crate::mcp_tools::Approval> {
    use crate::runtime::forward::Card;

    app.agents[0].status = crate::agents::Status::Working;
    app.agents[0].planning = true;
    let (answer, rx) = std::sync::mpsc::channel();
    app.handle(Ev::Forwarded(app.agents[0].name.clone(), Card::Ask { event: Box::new(event), answer, warning: false, stop: Default::default() }));
    rx
}

fn browser(app: &mut App, origin: String) -> std::sync::mpsc::Receiver<crate::mcp_tools::Approval> {
    server_card(app, AgentEvent::BrowserAsk { request_id: "browser:fixture".into(), origin })
}

/// A member's message to another project, on its card.
fn outside(app: &mut App, project: &str, text: &str) -> std::sync::mpsc::Receiver<crate::mcp_tools::Approval> {
    server_card(app, AgentEvent::OutsideAsk { request_id: "outside:fixture".into(), project: project.into(), text: text.into(), at: String::new() })
}

fn pending_post(roster: &[&str]) -> TerminalApp {
    let mut app = TerminalApp::offline(roster);
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_forwarded(tx, false);
    let project = "/projects/green-fern";
    let text = "@moss The export is ready. The total is in the last column.";
    app.hub.write(|s| s.keep_outside_post("kite", project, project, "fixture", text)).unwrap().unwrap();
    crate::runtime::server::outside::restore(&app.hub, &app.paths).unwrap();
    let (member, card) = rx.try_recv().unwrap();
    app.handle(Ev::Forwarded(member, card));
    app
}

#[test]
fn a_restored_post_stays_pending_when_the_member_is_idle() {
    let mut app = pending_post(&["kite"]);
    let card = app.ask_serial().unwrap();
    let detail = &app.entries[*app.asks.front().unwrap()].detail;
    assert!(detail.contains("Requested: ") && detail.contains("The total is in the last column."), "{detail}");
    app.withdraw_asks(0);
    assert_eq!(app.ask_serial(), Some(card));
}

#[test]
fn a_restored_post_can_be_denied_when_its_sender_is_not_in_the_roster() {
    let mut app = pending_post(&["lark"]);
    let ix = *app.asks.front().unwrap();
    assert_eq!(app.entries[ix].who, "kite");
    assert_eq!(app.entries[ix].agent, None);
    assert_eq!(app.answers().len(), 2);
    app.answer(false, false);
    assert!(matches!(app.entries[ix].kind, Kind::Ask(AskState::Denied)));
    let until = Instant::now() + Duration::from_secs(2);
    while !app.hub.read(|s| s.outside_posts()).unwrap().is_empty() {
        assert!(Instant::now() < until, "the post was not denied");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "run in a Tern pane"]
fn restored_outside_post_shot_fixture() {
    use std::io::Write as _;
    let mut app = pending_post(&["lark"]);
    app.tern = std::env::var_os("APPROVAL_TERN").is_some();
    let _surface = if app.tern {
        let mut session = Session::connect(options()).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline().title("Pending post").role("omp.session")).unwrap();
        session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
        session.render(sf, app.view()).unwrap();
        Some(session)
    } else {
        let (cols, rows) = crossterm::terminal::size().unwrap();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text = crate::app::buffer_text(terminal.backend().buffer(), true);
        let mut stdout = std::io::stdout().lock();
        write!(stdout, "\x1b[2J\x1b[H{}", text.trim_end_matches('\n')).unwrap();
        stdout.flush().unwrap();
        None
    };
    std::thread::sleep(Duration::from_secs(5));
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

/// The person allows the very words that go, once: nothing in them is drawn
/// as something else, hidden or cut, and no answer is kept.
#[test]
fn a_message_to_another_project_shows_its_whole_text_and_is_allowed_once() {
    use crate::mcp_tools::Approval;

    const PROJECT: &str = "/projects/green-fern";
    let text = "@moss **See** [this](https://site.test/?a=b) <!-- and this -->\n\n    indented\n```\n\ttabbed";
    for (allow, outcome, expected) in [(true, "allowed", Approval::Once), (false, "denied", Approval::Deny)] {
        let mut app = App::offline(&["kite"]);
        app.agents[0].harness = crate::harness::Kind::Claude;
        let rx = outside(&mut app, PROJECT, text);
        app.tern = true;
        let card = |app: &App| {
            let view = app.view();
            Doc::from_view(view).unwrap();
            let view = app.view();
            let card = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
            card.props().clone()
        };
        let shown = format!("{PROJECT}\n\n{text}");
        // Tern draws this role's text with its line ends, scrolled when long.
        let tern = card(&app);
        assert_eq!((&tern["role"], &tern["target"]), (&json!("collab.ask.command"), &json!("")));
        assert_eq!((&tern["ask"]["text"], &tern["ask"]["always"]), (&json!(shown), &json!(false)));
        app.surface.browser = true;
        let web = card(&app);
        assert_eq!(web["permission"]["request"], "wants to post to another project");
        assert_eq!(web["permission"]["literal"], shown);
        assert_eq!((&web["permission"]["detail"], &web["ask"]), (&json!(""), &json!({"always": false})));
        // The key that would keep an approval leaves the card open.
        app.answer(true, true);
        assert!(rx.try_recv().is_err() && app.asks.len() == 1);
        app.answer(allow, false);
        assert_eq!(rx.try_recv(), Ok(expected));
        app.ask_log.flush();
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT member, tool, input, source, reason, outcome FROM asks", 3000, &mut out)).unwrap();
        for value in ["kite", "post", PROJECT, "Send this message to the group of another project.", outcome] {
            assert!(out.contains(value), "{out}");
        }
        assert!(!out.contains("tabbed"), "{out}");
    }
}

/// On a small terminal the whole of the longest text scrolls through the
/// card, and both answers stay in view.
#[test]
fn the_longest_message_to_another_project_is_read_whole_on_a_small_terminal() {
    use ratatui::backend::TestBackend;

    let words: Vec<String> = (0..2340).map(|n| format!("w{n:05}")).collect();
    let text = words.chunks(9).map(|line| line.join(" ")).collect::<Vec<_>>().join("\n");
    assert!((16_300..=16 << 10).contains(&text.len()), "{}", text.len());
    let mut app = TerminalApp::offline(&["kite"]);
    let _rx = outside(&mut app, "/projects/green-fern", &text);
    let mut terminal = ratatui::Terminal::new(TestBackend::new(80, 24)).unwrap();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..words.len() {
        terminal.draw(|f| app.draw(f)).unwrap();
        let screen: String = terminal.backend().buffer().content().chunks(80).map(|row| row.iter().map(|c| c.symbol()).collect::<String>() + "\n").collect();
        assert!(screen.contains("1. Allow once") && screen.contains("2. Deny"), "{screen}");
        seen.extend(screen.split_whitespace().filter(|w| w.starts_with('w') && w.len() == 6).map(str::to_owned));
        let before = app.navigation.ask_text.get().top;
        app.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        if app.navigation.ask_text.get().top == before {
            break;
        }
    }
    let missing: Vec<_> = words.iter().filter(|w| !seen.contains(*w)).take(3).collect();
    assert!(missing.is_empty(), "{missing:?}");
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
