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
