//! Capture the actual Tern views of a group with no running members.

use super::*;
use crate::app::preview::staged;
use crate::store::{Receipt, ReceiptKind, ReceiptResult, ReceiptRows};
use crate::tui::TerminalApp;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use web_day::{HELLO, record_day};

#[path = "web_screens/addressed.rs"]
mod addressed;
#[path = "web_screens/approval.rs"]
mod approval;
#[path = "web_screens/command_replies.rs"]
mod command_replies;
#[path = "web_screens/diff.rs"]
mod diff;
#[path = "web_screens/filter.rs"]
mod filter;
#[path = "web_screens/member_sheet.rs"]
mod member_sheet;
#[path = "web_screens/notices.rs"]
mod notices;
#[path = "web_screens/permission.rs"]
mod permission;
#[path = "web_screens/question.rs"]
mod question;

fn peer() -> Fake {
    let peer = Rc::new(RefCell::new(Peer { input: [HELLO.to_vec()].into(), ..Peer::default() }));
    let (tx, _rx) = mpsc::sync_channel(0);
    Fake(peer, tx, None)
}

fn session(path: &Path, terminal: impl Terminal + 'static) -> Session<Msg> {
    Session::with_terminal(terminal, options().version("fixture").record(Some(path.into()))).unwrap().unwrap()
}

/// A start screen polls until its first frame is drawn, then sees EOF.
struct SetupTerminal {
    fake: Fake,
    started: Instant,
}

impl Terminal for SetupTerminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.fake.write(bytes)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        let peer = self.fake.0.borrow();
        let frame = b"\x1b_tsp;f;";
        let ready = !peer.input.is_empty() || peer.writes.windows(frame.len()).any(|chunk| chunk == frame);
        drop(peer);
        if ready {
            return self.fake.read(buf, timeout);
        }
        assert!(self.started.elapsed() < Duration::from_secs(5), "Setup did not draw a frame");
        std::thread::sleep(timeout.unwrap_or_default().min(Duration::from_millis(1)));
        Ok(None)
    }
}

fn start_screen(path: &Path, run: impl FnOnce(&mut Session<Msg>)) -> String {
    let mut session = session(path, SetupTerminal { fake: peer(), started: Instant::now() });
    run(&mut session);
    session.close().unwrap();
    normalized(path)
}

#[test]
#[ignore = "export fake provider choice in Tern and at 100×30 for screenshot checks"]
fn provider_choice_recording() {
    let dir = Path::new(&std::env::var_os("COLLAB_PROVIDER_SHOTS").unwrap()).canonicalize().unwrap();
    assert!(dir.starts_with(std::env::temp_dir()) && dir != std::env::temp_dir());
    let raw = tempfile::tempdir().unwrap();
    let project = "/work/demo/warehouse";
    for (name, selected, marker, path, claude_sign_in) in [
        ("not-installed", 0, "Show installation instructions", project, false),
        ("ready", 1, "Start with Claude Code", project, false),
        ("sign-in-again", 2, "Sign in to OpenAI", project, false),
        ("narrow-claude", 1, "Sign in to Claude Code", project, true),
        ("long-path", 1, "Start with Claude Code", "/work/customers/northwind/platform/services/warehouse-inventory-service", false),
    ] {
        let mut terminal = Vec::new();
        let log = start_screen(&raw.path().join(name), |session| terminal = crate::app::setup::record_provider_choice(session, selected, path, claude_sign_in));
        assert!(log.contains(marker) && String::from_utf8_lossy(&terminal).contains(marker));
        std::fs::write(dir.join(format!("{name}.jsonl")), log).unwrap();
        std::fs::write(dir.join(format!("{name}.ansi")), terminal).unwrap();
    }
}

fn record(path: &Path, app: &mut App) -> String {
    record_as(path, app, SurfaceOptions::screen())
}

#[cfg(unix)]
#[test]
#[ignore = "export fake sign-in screens for Tern and Web screenshot checks"]
fn external_sign_in_recording() {
    let dir = Path::new(&std::env::var_os("COLLAB_EXTERNAL_SIGNIN_SHOTS").unwrap()).canonicalize().unwrap();
    assert!(dir.starts_with(std::env::temp_dir()) && dir != std::env::temp_dir());
    for (name, waiting, marker) in [("waiting", true, "Waiting for Claude Code sign-in"), ("failure", false, "Claude Code sign-in did not finish")] {
        let mut terminal = String::new();
        let log = start_screen(&dir.join(format!("{name}-raw.jsonl")), |session| terminal = crate::app::setup::record_external(session, waiting));
        assert!(log.contains(marker) && terminal.contains(marker));
        std::fs::write(dir.join(format!("{name}.jsonl")), log).unwrap();
        std::fs::write(dir.join(format!("{name}.txt")), terminal).unwrap();
    }
}

#[cfg(unix)]
#[test]
#[ignore = "export fake install screens for Tern and Web screenshot checks"]
fn claude_install_recording() {
    let dir = Path::new(&std::env::var_os("COLLAB_INSTALL_SHOTS").unwrap()).canonicalize().unwrap();
    assert!(dir.starts_with(std::env::temp_dir()) && dir != std::env::temp_dir());
    for (name, marker) in [("offer", crate::app::setup::INSTALL_COMMAND), ("waiting", "Installing Claude Code"), ("failure", "Permission denied")] {
        let mut terminal = String::new();
        let log = start_screen(&dir.join(format!("{name}-raw.jsonl")), |session| terminal = crate::app::setup::record_install(session, name));
        assert!(log.contains(marker) && terminal.split_whitespace().collect::<Vec<_>>().join(" ").contains(marker));
        std::fs::write(dir.join(format!("{name}.jsonl")), log).unwrap();
        std::fs::write(dir.join(format!("{name}.txt")), terminal).unwrap();
    }
}

#[test]
#[ignore = "export the same work run for Web and Tern screenshot comparisons"]
fn stream_redesign_comparison_recording() {
    let dir = Path::new(&std::env::var_os("COLLAB_STREAM_INVENTORY").unwrap()).canonicalize().unwrap();
    assert!(dir.starts_with(std::env::temp_dir()) && dir != std::env::temp_dir());
    let (mut app, now) = stream_redesign_scene();
    record(&dir.join("tern-stream-work.jsonl"), &mut app);
    app.surface.browser = true;
    record_view(&dir.join("web-stream-work.jsonl"), SurfaceOptions::inline(), app.view_for_web(None, now, &[]));
}

#[test]
#[ignore = "export the delivery and review verdict scenes for screenshot comparisons"]
fn handover_comparison_recording() {
    use crate::runtime::hub::{About, SYSTEM};

    let dir = Path::new(&std::env::var_os("COLLAB_REVIEW_REFERENCE").unwrap()).canonicalize().unwrap();
    assert!(dir.starts_with(std::env::temp_dir()) && dir != std::env::temp_dir());
    let shot = std::fs::read(dir.join("fixture-shot.png")).unwrap();
    let (w, h) = png_size(&shot).unwrap();
    let (w, h) = shot_preview_size(w, h);
    let (mut app, now) = stream_redesign_scene();
    if app.entries.last().is_some_and(|entry| entry.text == "could not reach @cedar: not running") {
        app.entries.pop();
    }
    app.agents[0].dir = app.paths.data.join("worktrees/cedar");
    let human = app.opts.human.clone();
    let save = |app: &mut App, name: &str| {
        for entry in &mut app.entries {
            entry.at = "09:05:00".into();
        }
        for (profile, cols, browser) in [("wide", 168, true), ("narrow", 46, true), ("tern", 168, false)] {
            app.surface.cols = cols;
            app.surface.browser = browser;
            let path = dir.join(format!("{name}-{profile}.jsonl"));
            let mut session = session(&path, peer());
            let surface = session.open(if browser { SurfaceOptions::inline() } else { SurfaceOptions::screen() }).unwrap();
            session.stylesheet(surface, "collab", Some(SHEET)).unwrap();
            let id = session.blob(shot.clone(), Some("image/png")).unwrap();
            app.surface.shots.insert("fixture-shot.png".into(), Some((id, w, h)));
            let view = if browser { app.view_for_web(None, now, &[]) } else { app.view_at(now) };
            session.render(surface, view).unwrap();
            session.close_surface(surface, false).unwrap();
            session.close().unwrap();
        }
    };
    let post = |app: &mut App, task, kind: &str, actor, step, body: &str, whom| {
        let about = About { whom, ..About::of(actor, Some(task), Some(step)) };
        let id = app.hub.post_about(SYSTEM, kind, body, &about).unwrap();
        app.posted(crate::app::Posted { id, author: SYSTEM.into(), kind: kind.into(), body: body.into(), mentions: vec![human.clone()], about });
        app.entries.len() - 1
    };
    app.reviews.push(TaskReview {
        id: 31,
        title: "Show the preview heading".into(),
        commit: "ab12cd3".into(),
        summary: "3 files +3 −3".into(),
        reviewer: Some("finch".into()),
        ..TaskReview::default()
    });
    post(
        &mut app,
        31,
        "done",
        "cedar",
        "done.check",
        "@cedar finished task 31 at ab12cd3 (Added the heading without changing the saved report.); @finch reviews it once its check passes\nshot: fixture-shot.png\n· 2m 18s · $0.42",
        Some("finch".into()),
    );
    save(&mut app, "card-waiting-with-trail");
    app.reviews.push(TaskReview {
        id: 32,
        title: "Keep the fallback label when the report has no date".into(),
        commit: "bc13de4".into(),
        summary: "5 files +41 −12".into(),
        reviewer: Some(human.clone()),
        ..TaskReview::default()
    });
    let folded = post(
        &mut app,
        32,
        "done",
        "cedar",
        "done.check",
        &format!(
            "@cedar finished task 32 at bc13de4 (The label falls back to Unknown when the saved report has no date.\n\n- Kept the original report in place.\n- Compared the preview output.\n- Checked the empty report.\n- Ran the saved fixture again.); @{human} reviews it once its check passes\n· 4m 10s · $0.64"
        ),
        Some(human.clone()),
    );
    save(&mut app, "card-folded-facts");
    post(
        &mut app,
        33,
        "review",
        "finch",
        "review.approve",
        "@finch approved task 33 by @cedar (Preview heading): Checked the empty preview.",
        Some("cedar".into()),
    );
    post(
        &mut app,
        35,
        "merge",
        "cedar",
        "merge.ok",
        "merged collab/cedar into main (ab12cd3..bc13de4): 3 files changed, 3 insertions(+), 3 deletions(-)",
        None,
    );
    post(
        &mut app,
        34,
        "review",
        "finch",
        "review.back",
        "@finch sent back task 34 by @cedar (Fallback label): Keep the label when the date is absent.",
        Some("cedar".into()),
    );
    save(&mut app, "card-verdicts");
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(folded));
    save(&mut app, "inbox-handover");
}

fn restored_review_verdicts(dir: &Path) -> App {
    use crate::runtime::hub::{About, SYSTEM};

    let mut before = App::offline(&["cedar", "finch"]);
    before.paths.data = dir.into();
    before
        .hub
        .post_about(
            SYSTEM,
            "review",
            "@finch approved task 33 by @cedar (Preview heading): Checked the empty preview.",
            &About::of("finch", Some(33), Some("review.approve")),
        )
        .unwrap();
    before
        .hub
        .post_about(SYSTEM, "merge", "merged collab/cedar into main (ab12cd3..bc13de4): 3 files changed", &About::of("cedar", Some(33), Some("merge.ok")))
        .unwrap();
    for (id, step) in [(34, Some("review.back")), (35, None)] {
        before
            .hub
            .post_about(
                SYSTEM,
                "review",
                &format!("@finch sent back task {id} by @cedar (Fallback): This contradicts approved task 33."),
                &About::of("finch", Some(id), step),
            )
            .unwrap();
    }
    let mut app = App::offline(&["cedar", "finch"]);
    app.paths.data = dir.into();
    app.hub = before.hub.clone();
    assert!(app.replay());
    app
}

#[test]
fn restored_review_verdicts_keep_web_capsules_out_of_tern() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = restored_review_verdicts(dir.path());
    let tern = record(&dir.path().join("tern-verdicts"), &mut app);
    assert!(tern.contains("approved task 33") && tern.contains("merged collab/cedar"));
    assert!(!tern.contains("reviewState"));
    app.surface.browser = true;
    let web = record_view(&dir.path().join("web-verdicts"), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
    for state in ["approved", "merged"] {
        assert!(web.contains(&format!("\"reviewState\":\"{state}\"")), "Missing {state}");
    }
    assert_eq!(web.matches("\"reviewState\":\"approved\"").count(), 1, "Only the actual approval gets a capsule");
    assert_eq!(web.matches("\"role\":\"collab.view.review.sent-back\"").count(), 2);
    assert!(web.contains("This contradicts approved task 33."));
    assert!(web.contains("collab.step.ok"));
}

fn stream_redesign_scene() -> (App, Instant) {
    use crate::runtime::member::{AgentEvent, TurnRetry::Never};

    let mut app = App::offline(&["cedar", "finch"]);
    app.tern = true;
    let now = Instant::now();
    app.agents[0].since = Some(now - Duration::from_secs(12));
    app.entry("robin", None, Kind::Mine, "Keep the saved export unchanged. Add its missing preview header.".into(), String::new());
    app.agent_event(0, AgentEvent::Thinking("**Compare headers**\n\nThe saved report includes both column names. The fix belongs in the preview.".into()));
    let cases = [
        ("Read", json!({"file_path":"demo/report.ts"}), "export const columns = ['Date', 'Amount'];", false),
        (
            "Edit",
            json!({"file_path":"demo/report.ts", "old_string":"  return rows.map(format);", "new_string":"  if (!rows.length) return header(report);\n  return rows.map(format);"}),
            "Updated the empty preview.",
            false,
        ),
        ("Write", json!({"file_path":"demo/header.txt", "content":"Date · Amount\n"}), "Saved the preview fixture.", false),
        ("Bash", json!({"command":"git push origin collab/cedar"}), "Denied", true),
        (
            "TodoWrite",
            json!({"todos":[{"content":"Read the saved columns", "status":"completed"},{"content":"Check the preview fixture", "status":"in_progress"},{"content":"Record the comparison", "status":"pending"}]}),
            "Checklist updated.",
            false,
        ),
    ];
    for (i, (name, input, text, is_error)) in cases.into_iter().enumerate() {
        let id = format!("preview-{i}");
        app.agent_event(0, AgentEvent::ToolUse { id: id.clone(), name: name.into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id, is_error, text: text.into() });
    }
    app.agent_event(0, AgentEvent::Text("The empty preview now keeps both columns. The saved export did not change.".into()));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    (app, now)
}

fn record_browser_work_thoughts(path: &Path) -> String {
    use crate::runtime::member::AgentEvent;
    use crate::store::About;

    let mut app = App::offline(&["cedar", "finch"]);
    app.tern = true;
    app.surface.browser = true;
    let now = Instant::now();
    app.agent_event(
        0,
        AgentEvent::Thinking("**Checking the export**\n\nThe saved report uses the same columns. Check the preview before changing the export.".into()),
    );
    let note = app.entry("collab", None, Kind::Notice, "@cedar claimed task 43: Preview the saved report".into(), String::new());
    app.entries[note].about = About::of("cedar", Some(43), None);
    app.agent_event(
        0,
        AgentEvent::ToolUse { id: "audit".into(), name: "Agent".into(), input: json!({"description":"Fix the preview test", "subagent_type":"Explore"}) },
    );
    app.agent_event(0, AgentEvent::Step { parent: "audit".into(), event: Box::new(AgentEvent::Text("The child checked the saved report.".into())) });
    app.agent_event(0, AgentEvent::SubAgent { id: "audit".into(), doing: "Checking the preview".into(), last: "Read".into(), calls: 2 });
    app.agent_event(
        0,
        AgentEvent::ToolUse {
            id: "todo".into(),
            name: "TodoWrite".into(),
            input: json!({"todos":[{"content":"Read the saved columns","status":"completed"},
            {"content":"Check the preview fixture","status":"in_progress"},{"content":"Record the comparison","status":"pending"}]}),
        },
    );
    app.agent_event(0, AgentEvent::ToolResult { id: "todo".into(), text: "Checklist updated.".into(), is_error: false });

    let mut session = session(path, peer());
    let surface = session.open(SurfaceOptions::inline()).unwrap();
    session.stylesheet(surface, "collab", Some(SHEET)).unwrap();
    session.render(surface, app.view_for_web(None, now, &[])).unwrap();
    app.agent_event(0, AgentEvent::SubAgentDone { id: "audit".into(), is_error: false, report: "Preview verified.\n\nThe saved report was unchanged.".into() });
    app.agent_event(0, AgentEvent::Text("The saved report did not change.".into()));
    session.render(surface, app.view_for_web(None, now, &[])).unwrap();
    app.open("cedar/audit");
    session.render(surface, app.view_for_web(None, now, &[])).unwrap();
    session.close().unwrap();
    normalized(path)
}

fn record_browser_work_permission(path: &Path) -> String {
    use crate::mcp_tools::Approval;
    use crate::runtime::member::AgentEvent;

    let mut app = App::offline(&["cedar"]);
    app.tern = true;
    app.surface.browser = true;
    let mut session = session(path, peer());
    let surface = session.open(SurfaceOptions::inline()).unwrap();
    session.stylesheet(surface, "collab", Some(SHEET)).unwrap();

    let first = "cargo fmt --check";
    let second = "git status --short";
    let use_tool = |app: &mut App, id: &str, target: &str| {
        app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: json!({ "command": target }) });
    };
    let ask = |app: &mut App, request: &str, call: &str, target: &str| {
        app.agent_event(0, AgentEvent::AskCall { request_id: request.into(), call: call.into() });
        app.agent_event(
            0,
            AgentEvent::Ask {
                request_id: request.into(),
                tool: "Bash".into(),
                input: json!({ "command": target }),
                suggestions: Value::Null,
                why: String::new(),
            },
        );
    };
    let inspect = |view: &View<Msg>, statuses: [&str; 2], deciding: bool| {
        let regions = view.regions();
        let main = regions[0].unwrap().child_nodes();
        for (target, expected) in [first, second].into_iter().zip(statuses) {
            let row = main.iter().find(|row| row.kind() == "tool" && row.props().get("target").is_some_and(|value| value == target)).unwrap();
            assert_eq!(row.props()["status"], expected, "{target}");
            for key in ["ask", "permission", "confirm"] {
                assert!(row.props().get(key).is_none(), "{target} has inline decision data: {key}");
            }
            assert!(row.props().get("actions").is_none_or(|actions| actions.get("allow").is_none() && actions.get("deny").is_none()));
        }
        assert_eq!(regions[1].unwrap().child_nodes().iter().filter(|node| node.props().contains_key("permission")).count(), usize::from(deciding));
    };
    use_tool(&mut app, "first", first);
    use_tool(&mut app, "second", second);
    ask(&mut app, "r1", "first", first);
    for i in 0..6 {
        let id = format!("filler-{i}");
        use_tool(&mut app, &id, &format!("echo report-{i}"));
        app.agent_event(0, AgentEvent::ToolResult { id, is_error: false, text: "header".into() });
    }
    app.surface.browser = false;
    inspect(&app.view_for_tern(None, Instant::now()), ["running", "running"], false);
    app.surface.browser = true;
    let mut draw = |app: &App, statuses, deciding| {
        let view = app.view_for_web(None, Instant::now(), &[]);
        inspect(&view, statuses, deciding);
        session.render(surface, view).unwrap();
    };
    // Draw the first frame with an ask already pending, as on reconnect.
    draw(&app, ["ask", "running"], true);
    let (answer, received) = std::sync::mpsc::channel();
    let ix = *app.asks.front().unwrap();
    app.entries[ix].ask.as_mut().unwrap().server_answer = Some(answer);
    app.answer(true, false);
    assert_eq!(received.try_recv().unwrap(), Approval::Once);
    draw(&app, ["running", "running"], false);
    ask(&mut app, "r2", "second", second);
    draw(&app, ["running", "ask"], true);
    app.agent_event(0, AgentEvent::AskWithdrawn { request_id: "r2".into() });
    draw(&app, ["running", "running"], false);
    session.close_surface(surface, false).unwrap();
    session.close().unwrap();

    // A pending read must not inherit the status of an aggregate file-read row.
    let input = json!({ "file_path": "demo/report.txt" });
    app.agent_event(0, AgentEvent::ToolUse { id: "read".into(), name: "Read".into(), input: input.clone() });
    app.agent_event(0, AgentEvent::AskCall { request_id: "r3".into(), call: "read".into() });
    app.agent_event(0, AgentEvent::Ask { request_id: "r3".into(), tool: "Read".into(), input, suggestions: Value::Null, why: String::new() });
    let view = app.view_for_web(None, Instant::now(), &[]);
    let row = view.regions()[0].unwrap().child_nodes().iter().find(|row| row.props().get("target").is_some_and(|target| target == "demo/report.txt")).unwrap();
    assert_eq!(row.props()["status"], "ask");
    normalized(path)
}

#[test]
fn restored_citation_markers_do_not_show_in_tern_web_or_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = TerminalApp::offline(&["aspen"]);
    let raw = concat!(
        "#35750’deki kaynak işaretlerini düzeltiyorum: çoklu görsel dönüşü ve paralel çağrılar **Function calling** belgesinde. ",
        "Yerleşik araçlar aynı paralel gruba giremiyor. \u{e200}cite\u{e202}turn250998search3\u{e201} ",
        "**Tool Search** için Responses tarafında GPT‑5.4 veya sonrası gerekiyor. Keşfedilen tanımlar bağlamın sonuna ekleniyor. ",
        "\u{e200}cite\u{e202}turn250998search0\u{e202}turn250998search7\u{e201}",
    );
    let id = app.hub.post("aspen", "answer", raw).unwrap();
    app.replayed(crate::store::Recent { id, author: "aspen".into(), kind: "answer".into(), body: raw.into(), at: None, about: Default::default() });
    let entry = app.entries.iter().find(|entry| entry.post == id).unwrap();
    assert!(entry.detail.contains("giremiyor. **Tool Search**"));
    let (lines, _) = app.render_entry(entry, false, false, 10, 80);
    assert!(lines.iter().any(|line| line.to_string().contains("Tool Search")));
    assert!(lines.iter().all(|line| !line.to_string().contains('\u{e200}')));
    let frames = |app: &mut App, tag: &str| {
        let tern = record(&dir.path().join(format!("tern-{tag}.jsonl")), app);
        app.surface.browser = true;
        let web = record_view(&dir.path().join(format!("web-{tag}.jsonl")), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
        [("tern", tern), ("web", web)]
    };
    let after = frames(&mut app, "after");
    for (_, frame) in &after {
        assert!(frame.contains("giremiyor. **Tool Search**"));
        assert!(!frame.contains('\u{e200}'));
    }
    if let Some(out) = std::env::var_os("COLLAB_CITATION_SHOTS") {
        let out = Path::new(&out).canonicalize().unwrap();
        let tmp = std::env::temp_dir().canonicalize().unwrap();
        assert!(out.starts_with(&tmp) && out != tmp);
        let mut before = App::offline(&["aspen"]);
        // The original renderer received the stored body unchanged.
        before.entry("aspen", None, Kind::Post { to_me: false }, format!("[answer] {raw}"), raw.into());
        for (name, frame) in frames(&mut before, "before") {
            assert!(frame.contains('\u{e200}'));
            std::fs::write(out.join(format!("{name}-before.jsonl")), frame).unwrap();
        }
        for (name, frame) in after {
            std::fs::write(out.join(format!("{name}-after.jsonl")), frame).unwrap();
        }
    }
}

#[test]
fn restored_inbox_draws_the_same_conversations_in_web_and_tern() {
    let dir = tempfile::tempdir().unwrap();
    let mut before = App::offline(&["alice", "bob"]);
    before.paths.data = dir.path().into();
    let root = before.hub.post("alice", "answer", "@robin The archived export passed.").unwrap();
    before.hub.post("robin", "say", &format!("@alice re #{root}: Thanks for checking the export.")).unwrap();
    before.hub.post("bob", "finding", "@robin The old report is ready.").unwrap();
    before.info("Current work is separate from My messages.".into());
    before.keep().unwrap();

    let mut app = App::offline(&["alice", "bob"]);
    app.paths.data = dir.path().into();
    app.hub = before.hub.clone();
    assert!(app.replay());
    app.panel = Some((Panel::Inbox, 0));
    let tern = record(&dir.path().join("tern"), &mut app);
    app.surface.browser = true;
    let web = record_view(&dir.path().join("web"), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
    for frame in [&tern, &web] {
        assert!(frame.contains("layer.inbox"));
        let first = frame.find("The old report is ready.").unwrap();
        assert!(first < frame.find("The archived export passed.").unwrap());
        assert!(!frame.contains("Thanks for checking the export."), "The answer belongs in the opened conversation only");
    }
    if let Some(out) = std::env::var_os("COLLAB_RESTORED_INBOX_SHOTS") {
        let out = Path::new(&out).canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert!(out.starts_with(&temp) && out != temp);
        // The Reader capture selects group.jsonl as its group scene.
        std::fs::write(out.join("group.jsonl"), web).unwrap();
        std::fs::write(out.join("tern-inbox.jsonl"), tern).unwrap();
    }
}

#[test]
fn open_questions_use_existing_inbox_rows_in_all_three_frontends() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    for (author, kind, body) in [
        ("alice", "question", "@robin Shall we keep the existing report format?"),
        ("bob", "question", "@robin Can we publish the audit results?"),
        ("alice", "finding", "@robin The export tests passed."),
    ] {
        let id = app.hub.post(author, kind, body).unwrap();
        app.posted(crate::app::Posted {
            id,
            author: author.into(),
            kind: kind.into(),
            body: body.into(),
            mentions: vec!["robin".into()],
            about: Default::default(),
        });
    }
    app.panel = Some((Panel::Inbox, 0));
    app.tern = false;
    let mut app = TerminalApp::new(app);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(terminal.contains("@bob · question  needs answer · now"), "{terminal}");
    app.tern = true;
    let tern = record(&dir.path().join("tern"), &mut app);
    app.surface.browser = true;
    let web = record_view(&dir.path().join("web"), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
    assert!(tern.contains("needs answer") && tern.contains(" · now"));
    assert!(web.contains(r#""state":"answer""#) && web.contains(r#""time":"now""#));
    if let Some(out) = std::env::var_os("COLLAB_OPEN_QUESTION_SHOTS") {
        let out = Path::new(&out).canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert!(out.starts_with(&temp) && out != temp);
        std::fs::write(out.join("web-open-questions.jsonl"), web).unwrap();
        std::fs::write(out.join("terminal-open-questions.ansi"), crate::tui::buffer_text(term.backend().buffer(), true)).unwrap();
    }
}

fn inbox_search_scene() -> (App, i64, i64) {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.input.set("A separate draft".into());
    let root = app.hub.post("alice", "plan", "@robin Archive the monthly report.").unwrap();
    let reply = app.hub.post("bob", "answer", &format!("@robin re #{root}: The **checksum** is in the [export guide](https://example.com).")).unwrap();
    app.hub.post("alice", "answer", &format!("@robin re #{root}: The checksum is now in the manifest.")).unwrap();
    let body = "@robin The checksum of the archived bundle is saved.";
    let id = app.hub.post("bob", "finding", body).unwrap();
    app.replayed(crate::store::Recent { id, author: "bob".into(), kind: "finding".into(), body: body.into(), at: None, about: Default::default() });
    app.on_msg(Msg::Inbox);
    (app, reply, id)
}

#[test]
#[ignore = "drive the live offline search scene from a Tern pane"]
fn inbox_search_tern_interactive() {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _, _) = inbox_search_scene();
    app.paths.data = dir.path().into();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let session = super::super::connect().expect("run in a Tern pane");
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

fn inbox_search_recordings(dir: &Path) -> Vec<(&'static str, String, &'static str)> {
    let (mut app, reply, id) = inbox_search_scene();
    let mut frames = Vec::new();
    let mut capture = |app: &mut App, names: [&'static str; 2], marker: &'static str| {
        for (browser, name) in [false, true].into_iter().zip(names) {
            app.surface.browser = browser;
            let view = if browser { app.view_for_web(None, Instant::now(), &[]) } else { app.view_for_tern(None, Instant::now()) };
            web_registry::check(&view, Some(browser));
            let options = if browser { SurfaceOptions::inline() } else { SurfaceOptions::screen() };
            let log = record_view(&dir.join(format!("{name}.jsonl")), options, view);
            assert!(log.contains(marker));
            frames.push((name, log, marker));
        }
    };
    capture(&mut app, ["tern-search-empty", "browser-search-empty"], "Search messages");
    assert_eq!(app.on_msg(Msg::InboxSearchFocus).caret, Some(INBOX_SEARCH));
    app.on_msg(Msg::InboxSearchEdit(0, 0, "missing phrase".into(), 14));
    capture(&mut app, ["tern-search-none", "browser-search-none"], "No messages match");
    app.tern_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.surface.inbox_search.edit.is_empty());
    assert!(app.inbox_search_list());
    app.on_msg(Msg::InboxSearchEdit(0, 0, "checksum".into(), 8));
    app.surface.inbox_search.edit.select_all();
    assert_eq!(app.surface.inbox_search.hits.len(), 2);
    capture(&mut app, ["tern-search-results", "browser-search-results"], "2 matches");
    assert_eq!(app.tern_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)).caret, Some(INBOX_RESULTS));
    assert_eq!(app.surface.inbox_search.selected, Some(0));
    app.tern_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.tern_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let i = app.reply_index().unwrap();
    assert_eq!(app.entries[i].post, reply);
    let serial = app.entries[i].serial;
    assert_eq!(app.inbox_search_reveal().as_deref(), Some(format!("layer.inbox.conversation.thread.{serial}").as_str()));
    assert!(app.inbox_search_reveal().is_none());
    capture(&mut app, ["tern-search-thread", "browser-search-thread"], ".inbox.match");
    assert_eq!(app.on_msg(Msg::Read(None)).caret, Some(INBOX_SEARCH));
    assert_eq!(app.surface.inbox_search.edit.text(), "checksum");
    assert_eq!(app.surface.inbox_search.selected, Some(1));
    assert_eq!(app.input.text(), "A separate draft");
    assert_eq!(app.entries.iter().filter(|entry| entry.post > 0).map(|entry| entry.post).collect::<Vec<_>>(), [id]);

    let search = &app.surface.inbox_search;
    app.on_msg(Msg::InboxSearchOpen(search.list_revision, search.hits[1].root));
    assert_eq!(app.entries[app.reply_index().unwrap()].post, reply);
    let draft = "A private reply";
    app.on_msg(Msg::Edit(0, 0, draft.into(), draft.len(), 0));
    assert_eq!(app.input.text(), draft);
    assert_eq!(app.on_msg(Msg::ClosePanel).caret, Some(EDITOR));
    assert!(app.panel.is_none() && app.reading.is_none() && app.surface.draft.is_none());
    assert_eq!(app.input.text(), "A separate draft");
    assert_eq!(app.entries.iter().filter(|entry| entry.post > 0).map(|entry| entry.post).collect::<Vec<_>>(), [id]);
    frames
}

fn web_tasks_search_recordings(dir: &Path) -> Vec<(&'static str, String, &'static str)> {
    use super::super::web_tasks::Action;
    let mut app = App::offline(&["kite", "moss"]);
    app.opts.name = Some("Paper Kite".into());
    app.opts.human = "kite".into();
    app.tern = true;
    app.surface.browser = true;
    app.hub.write(|s| {
        s.add_task(40, "Fold the map", "kite", None, Some("Show the legend.")).unwrap();
        s.claim(40, "moss", &mut String::new()).unwrap();
        s.done(40, "moss", Some("The folded map shows the route."), None, &mut String::new()).unwrap();
        s.add_task(42, "Check the paper map", "kite", None, Some("Read the scale on the printed copy.")).unwrap();
        s.add_task(43, "Verify the north arrow", "kite", Some(42), Some("Match the map legend.")).unwrap();
        s.add_task(44, "Draft a compass diagram", "kite", None, None).unwrap();
        s.drop_task(44, "kite", "Replaced by the map.", &mut String::new()).unwrap();
    });
    app.on_msg(Msg::WebTask(Action::List));
    let mut frames = Vec::new();
    let mut capture = |app: &App, name, marker: &'static str| {
        let view = app.view_for_web(None, Instant::now(), &[]);
        web_registry::check(&view, Some(true));
        let log = record_view(&dir.join(format!("{name}.jsonl")), SurfaceOptions::inline(), view);
        assert!(log.contains(marker));
        frames.push((name, log, marker));
    };
    capture(&app, "browser-task-search-empty", "Search tasks");
    app.on_msg(Msg::WebTask(Action::SearchEdit(0, 0, "map".into(), 3)));
    app.tern_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    capture(&app, "browser-task-search-word", "searchFirst");
    app.on_msg(Msg::WebTask(Action::SearchEdit(0, 3, "#42".into(), 3)));
    capture(&app, "browser-task-search-number", "searchRows");
    app.on_msg(Msg::WebTask(Action::SearchEdit(0, 3, "no such task".into(), 12)));
    capture(&app, "browser-task-search-none", "no such task");
    app.on_msg(Msg::WebTask(Action::SearchEdit(0, 12, "#42".into(), 3)));
    app.tern_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    capture(&app, "browser-task-search-detail", "Read the scale on the printed copy.");
    frames
}

#[test]
fn web_tasks_search_recording() {
    let dir = tempfile::tempdir().unwrap();
    let frames = web_tasks_search_recordings(dir.path());
    if let Some(export) = std::env::var_os("COLLAB_WEB_TASK_SEARCH_SHOTS") {
        let export = Path::new(&export).canonicalize().unwrap();
        let tmp = std::env::temp_dir().canonicalize().unwrap();
        assert!(export.starts_with(&tmp) && export != tmp);
        for (name, log, _) in frames {
            std::fs::write(export.join(format!("{name}.jsonl")), log).unwrap();
        }
    }
}

#[test]
#[ignore = "export the Tern job detail recording for comparison"]
fn tern_background_peek_fixture() {
    use crate::app::{AgentEvent, job_output::Readout};

    let dir = Path::new(&std::env::var_os("COLLAB_WEB_TODAY_DIR").unwrap()).canonicalize().unwrap();
    let tmp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&tmp) && dir != tmp);
    let mut app = App::offline(&["finch"]);
    let entry = app.entry("robin", None, Kind::Mine, "Check the exported report.".into(), String::new());
    app.entries[entry].at = "09:05".into();
    app.agent_event(0, AgentEvent::Jobs(vec![("check".into(), "Check the exported report".into())]));
    app.agents[0].jobs[0].since = Instant::now() + Duration::from_secs(30);
    let key = "finch/check";
    app.job_readouts.insert(key.into(), Some(Readout::Tail(vec!["Checking headers…".into(), "4 files checked".into()])));
    app.peek = Some(key.into());
    let scratch = tempfile::tempdir().unwrap();
    let log = record(&scratch.path().join("tern-background.jsonl"), &mut app);
    assert!(log.contains("omp.tray.peek.head"));
    std::fs::write(dir.join("tern-background.jsonl"), log).unwrap();
}

#[test]
#[ignore = "capture the My messages conversation in Tern or export browser frames"]
fn inbox_head_fixture() {
    if let Some(dir) = std::env::var_os("COLLAB_INBOX_CAPTURES") {
        let dir = Path::new(&dir).canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert!(dir.starts_with(&temp) && dir != temp);
        for (file, scene) in [("conversation", "message"), ("list", "messages"), ("tasks", "tasks"), ("long-name", "message")] {
            let mut app = staged(scene).unwrap();
            app.surface.browser = true;
            if file == "long-name" {
                for entry in app.entries.iter_mut().filter(|e| e.who == "bob") {
                    entry.who = "bob-with-an-exceptionally-long-name-in-the-messages-panel".into();
                }
            }
            let _ = record_as(&dir.join(format!("{file}.jsonl")), &mut app, SurfaceOptions::inline());
        }
    } else {
        let mut app = staged("message").unwrap();
        app.tern = true;
        crate::platform::run::Run::from_env().state();
        let (mut session, _) = super::super::connect_counted().expect("run in a Tern pane");
        let sf = session.open(SurfaceOptions::screen()).unwrap();
        session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
        session.render(sf, app.view_for_tern(None, Instant::now())).unwrap();
        while let Some(input) = session.next(None).unwrap() {
            if let Input::Key(key) = input
                && let Some(key) = super::super::key_event(&key)
            {
                app.tern_key(key);
                session.render(sf, app.view_for_tern(None, Instant::now())).unwrap();
            }
        }
    }
}

#[test]
#[ignore = "export Web and Tern window header scenes"]
fn window_head_recordings() {
    let dir = Path::new(&std::env::var_os("COLLAB_WINDOW_HEAD_FRAMES").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    for scene in ["members", "messages", "tasks", "tape", "spend"] {
        let mut app = staged(scene).unwrap();
        for (profile, options) in [("web", SurfaceOptions::inline()), ("tern", SurfaceOptions::screen())] {
            app.surface.browser = profile == "web";
            record_as(&dir.join(format!("{scene}-{profile}.jsonl")), &mut app, options);
        }
    }
}

#[test]
#[ignore = "measure the browser conversation on a quiet core"]
fn inbox_head_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = staged("message").unwrap();
    app.tern = true;
    app.surface.browser = true;
    let now = Instant::now();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    drop(app.view_for_web(None, now, &[]));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.view_for_web(None, now, &[])));
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

fn task_rows_app() -> App {
    let mut app = App::offline(&["cedar", "finch"]);
    app.tern = true;
    let entry = app.entry("cedar", Some(0), Kind::Text, "The export is ready to review.".into(), String::new());
    app.entries[entry].at = "09:05".into();
    let add = |title, parent| app.hub.add_task(title, "robin", parent, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    let parent = add("Review the export", None);
    add("Check the headers", Some(parent));
    add("Compare the totals", Some(parent));
    add("Write the release notes", None);
    app
}

#[test]
fn task_row_counts_match_the_web_and_tern_checklists() {
    fn prop<'a>(node: &'a Node<Msg>, key: &str, name: &str) -> Option<&'a Value> {
        if node.props().get("key").and_then(Value::as_str) == Some(key) {
            return node.props().get(name);
        }
        node.child_nodes().iter().find_map(|child| prop(child, key, name))
    }

    let mut app = task_rows_app();
    app.panel = Some((Panel::Tasks, 0));
    let tern = app.view_for_tern(None, Instant::now());
    app.surface.browser = true;
    let web = app.view_for_web(None, Instant::now(), &[]);
    let phases = prop(tern.regions()[2].unwrap(), "tasks.full", "phases").unwrap();
    assert_eq!(Some(phases), prop(web.regions()[2].unwrap(), "tasks.topbar", "phases"));
    assert_eq!(phases[0]["id"], "1");
    let rows: usize = phases.as_array().unwrap().iter().map(|phase| phase["items"].as_array().unwrap().len()).sum();
    assert_eq!(rows, 3);
    assert_eq!(prop(web.regions()[1].unwrap(), "tasks", "count"), Some(&json!(rows)));
    assert_eq!(prop(tern.regions()[1].unwrap(), "tasks", "text"), Some(&json!(format!("Tasks · {rows}"))));
}

#[test]
#[ignore = "export the Tasks segment and sheet for Tern screenshots"]
fn task_rows_tern_capture() {
    let dir = Path::new(&std::env::var_os("COLLAB_TASK_ROWS_TERN").unwrap()).canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert!(dir.starts_with(&temp) && dir != temp);
    let mut app = task_rows_app();
    for (file, panel) in [("task-seg", None), ("task-sheet", Some((Panel::Tasks, 0)))] {
        app.panel = panel;
        let _ = record(&dir.join(format!("{file}.jsonl")), &mut app);
    }
}

#[test]
#[ignore = "measure a task board Web frame on a quiet core"]
fn task_rows_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    use tern_sdk::reconcile::Doc;

    let mut app = task_rows_app();
    app.surface.browser = true;
    let now = Instant::now();
    let frame = || Doc::from_view(app.view_for_web(None, now, &[])).unwrap();
    std::hint::black_box(frame());
    let loops: usize = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..loops {
        std::hint::black_box(frame());
    }
    println!("COLLAB_BENCH {} {} {}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes, start.elapsed().as_nanos());
}

fn composer_suggestions_app() -> App {
    let mut app = App::offline(&["cedar", "finch", "pebble"]);
    app.tern = true;
    let entry = app.entry("cedar", Some(0), Kind::Text, "The group has three suggestions.".into(), String::new());
    app.entries[entry].at = "09:05".into();
    let now = Instant::now();
    app.remember_suggestion("cedar", "Review the last change", now);
    app.remember_suggestion(
        "finch",
        "Compare the layout at a narrow width and make sure the longest suggestion still stays on one line.\nCheck both themes.",
        now,
    );
    app.remember_suggestion("pebble", "Open the test report", now);
    app
}

#[test]
#[ignore = "export the composer suggestions for a Tern screenshot"]
fn composer_suggestions_tern_capture() {
    let mut app = composer_suggestions_app();
    let path = std::env::var_os("COLLAB_TERN_SUGGESTIONS").unwrap();
    let path = Path::new(&path);
    assert!(path.parent().unwrap().canonicalize().unwrap().starts_with(std::env::temp_dir().canonicalize().unwrap()));
    let log = record(path, &mut app);
    std::fs::write(path, log).unwrap();
}

#[test]
#[ignore = "measure the browser composer with suggestions on a quiet core"]
fn composer_suggestions_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = composer_suggestions_app();
    app.surface.browser = true;
    let now = Instant::now();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    drop(app.view_for_web(None, now, &[]));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.view_for_web(None, now, &[])));
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

#[test]
#[ignore = "export tool icon screenshots outside the worktree"]
fn tool_icon_shot_fixture() {
    use crate::app::AgentEvent;

    let dir = std::env::var_os("COLLAB_TOOL_ICON_RECORDS").unwrap();
    let dir = Path::new(&dir);
    let mut app = App::offline(&["claude", "openai", "antigravity"]);
    for (i, name, input) in [
        (0, "WebFetch", json!({"url":"https://example.test/notes"})),
        (0, "Agent", json!({"description":"Check the release notes"})),
        (0, "MultiEdit", json!({"file_path":"notes.md"})),
        (1, "Bash", json!({"command":"git status --short"})),
        (1, "Write", json!({"file_path":"release.txt","content":"Fixture release"})),
        (2, "run_command", json!({"CommandLine":"cargo check"})),
        (2, "search_web", json!({"query":"Tern tool icons"})),
        (2, "update_steps", json!({"steps":[]})),
    ] {
        app.agent_event(i, AgentEvent::ToolUse { id: name.into(), name: name.into(), input });
        app.agent_event(i, AgentEvent::ToolResult { id: name.into(), is_error: false, text: "fixture result".into() });
    }
    app.agent_event(1, AgentEvent::ToolUse { id: "claim".into(), name: "mcp__collab__claim".into(), input: json!({"id":7}) });
    app.agents[1].status = Status::Working;
    app.panel = Some((Panel::Member(1), 0));
    let _ = record(&dir.join("tool-member.jsonl"), &mut app);
    app.panel = None;
    app.agent_event(
        2,
        AgentEvent::Ask {
            request_id: "command".into(),
            tool: "run_command".into(),
            input: json!({"CommandLine":"cargo check"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let _ = record(&dir.join("tool-icons.jsonl"), &mut app);
}

#[test]
#[ignore = "export native patch tool rows for the Tern and web shots"]
fn refused_patch_shot_fixture() {
    use crate::app::AgentEvent;
    use crate::harness::native::patch::shown;
    use crate::runtime::member::{RecordedFile, RecordedHunk, RecordedPatch};

    let dir = std::env::var_os("COLLAB_PATCH_ROW_RECORDS").unwrap();
    let mut app = App::offline(&["lark", "fir"]);
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    for (member, id, name, input, patch, result) in [
        (0, "bash", "Bash".into(), json!({"command": "nl -ba src/check.rs"}), None, Ok("one")),
        (0, "single", "Write".into(), json!({"file_path": "src/check.rs", "content": "one"}), None, Err("apply_patch refused: cannot write this file.")),
        (0, "move", "mcp__collab__move_lines".into(), json!({"source": "src/check.rs", "target": "src/next.rs", "first": 20, "last": 21}), None, Ok("moved")),
        (
            1,
            "multi",
            "Write".into(),
            json!({"file_path": "src/other.rs", "content": "one"}),
            Some(RecordedPatch::default()),
            Err("apply_patch refused: check the path."),
        ),
        (
            1,
            "confirmed",
            "Write".into(),
            json!({"file_path": "src/kept.rs", "content": "one"}),
            Some(RecordedPatch {
                files: vec![RecordedFile::new("src/kept.rs".into(), vec![RecordedHunk { old_start: 1, new_start: 1, lines: vec!["+one".into()] }])],
                uncertain: true,
            }),
            Err("apply_patch refused: could not restore the file."),
        ),
    ] {
        app.agent_event(member, AgentEvent::ToolUse { id: id.into(), name, input });
        if let Some(patch) = patch {
            app.agent_event(member, AgentEvent::PatchRecorded { id: id.into(), patch });
        }
        app.agent_event(member, AgentEvent::ToolResult { id: id.into(), is_error: result.is_err(), text: result.unwrap_or_else(|err| err).into() });
    }
    let (name, input) = shown("*** Begin Patch\n*** Add File: ready.rs\n+ready\n*** End Patch", Path::new(""));
    app.agent_event(1, AgentEvent::ToolUse { id: "success".into(), name, input });
    app.agent_event(1, AgentEvent::ToolResult { id: "success".into(), is_error: false, text: "ok".into() });
    app.agent_event(1, AgentEvent::Text("Checked the files.".into()));
    let path = Path::new(&dir).join("patch-rows.jsonl");
    let _ = std::fs::remove_file(&path);
    let log: String = record_as(&path, &mut app, SurfaceOptions::inline()).lines().filter(|l| !l.contains(r#""verb":"x""#)).map(|l| format!("{l}\n")).collect();
    std::fs::write(&path, log).unwrap();
}

/// A new file's lines as added lines: cedar's Write caught while it
/// is written, and pine's finished Antigravity write_file, unfolded.
/// COLLAB_NEW_FILE_TERN draws them in a Tern pane instead.
#[test]
#[ignore = "export new-file rows for the Tern and web shots"]
fn new_file_rows_shot_fixture() {
    use crate::app::AgentEvent;
    use crate::runtime::member::PartialCall;

    let mut app = App::offline(&["cedar", "pine"]);
    app.agents[1].harness = crate::harness::Kind::Antigravity;
    app.entry("robin", None, Kind::Mine, "Add a report row type and its test.".into(), String::new());
    let row = "use std::fmt;\n\n/// One line of the report.\npub struct Row {\n    pub date: String,\n    pub amount: u64,\n}\n\nimpl fmt::Display for Row {\n    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {\n        write!(f, \"{} · {}\", self.date, self.amount)\n    }\n}\n";
    app.agent_event(1, AgentEvent::ToolUse { id: "agy".into(), name: "write_file".into(), input: json!({"Path": "src/row.rs", "Content": row}) });
    app.agent_event(1, AgentEvent::ToolResult { id: "agy".into(), is_error: false, text: "Wrote src/row.rs".into() });
    let serial = app.entries.last().unwrap().serial;
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    let dir = std::env::var_os("COLLAB_NEW_FILE_RECORDS");
    let save = |app: &mut App, name: &str| {
        let path = Path::new(dir.as_ref().unwrap()).join(name);
        let _ = std::fs::remove_file(&path);
        let log: String = record_as(&path, app, SurfaceOptions::inline()).lines().filter(|l| !l.contains(r#""verb":"x""#)).map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, log).unwrap();
    };
    if dir.is_some() {
        save(&mut app, "new-file-done.jsonl");
    }
    let test = (1..=96)
        .map(|n| format!("    assert_eq!(Row {{ date: \"2029-03-{n:02}\".into(), amount: {n} }}.to_string(), \"2029-03-{n:02} · {n}\");\n"))
        .collect::<String>();
    let input = json!({"file_path": "tests/row.rs", "content": format!("use report::Row;\n\n#[test]\nfn rows_print_their_date_and_amount() {{\n{test}}}\n")})
        .to_string();
    app.agents[0].status = Status::Working;
    let mut call = PartialCall::new("Write");
    let chars: Vec<char> = input.chars().collect();
    for (k, piece) in chars[..chars.len() * 3 / 4].chunks(16).enumerate() {
        if call.feed(&piece.iter().collect::<String>()) || k == 0 {
            app.agent_event(0, call.preview("live", "Write".into(), k == 0));
        }
    }
    if std::env::var_os("COLLAB_NEW_FILE_TERN").is_some() {
        app.tern = true;
        let session = super::super::connect().expect("run in a Tern pane");
        let (_tx, rx) = mpsc::channel();
        app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
        return;
    }
    save(&mut app, "new-file-live.jsonl");
}

/// The Members window and /model picker of an eleven-member group with
/// models of three providers and two of the user's endpoints, to shoot
/// the same records in Tern and the web: members.jsonl and model.jsonl.
/// The first member is in fast mode; web-main.jsonl and web-members.jsonl
/// are the browser's own page, with its card and with the window.
#[test]
#[ignore = "export the Members window and /model records outside the worktree"]
fn members_shot_fixture() {
    use crate::harness::others::{endpoint, fake};
    let dir = std::env::var_os("COLLAB_MEMBERS_RECORDS").unwrap();
    let home = tempfile::tempdir().unwrap();
    let list = r#"{"data":[{"id":"qwen3-coder"}]}"#;
    let (url, _, server) = fake::serve(vec![fake::json_reply(200, list), fake::json_reply(200, list)]);
    for name in ["local", "openrouter"] {
        endpoint::add(home.path(), name, &url, "fake-shot-key".into(), &std::sync::atomic::AtomicBool::new(false)).unwrap();
    }
    server.join().unwrap();
    let mut app = App::offline(&["claude", "maple", "lark", "moss", "aspen", "fir", "cobalt", "oak1", "oak2", "oak3", "oak4"]);
    for a in &mut app.agents[..4] {
        a.status = Status::Working;
    }
    app.agents[0].model = Some("fable".into());
    app.agents[0].effort = Some("medium".into());
    app.agents[0].speed = Some(crate::harness::Speed::Fast);
    // one model a provider, so the /model picker shows the endpoints' rows too
    app.picker.api_catalog = Some(vec!["gpt-6.3-astra".into()]);
    app.picker.external_models = Some(vec!["google/gemini-4-neon".into()]);
    app.read_others(home.path());
    let save = |name: &str, log: &mut dyn FnMut(&Path) -> String| {
        let path = Path::new(&dir).join(format!("{name}.jsonl"));
        let _ = std::fs::remove_file(&path);
        // the surface stays open, so the player leaves the window on screen
        let log: String = log(&path).lines().filter(|l| !l.contains(r#""verb":"x""#)).map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, log).unwrap();
    };
    for (panel, name) in [(Panel::Members, "members"), (Panel::Model(0), "model")] {
        app.panel = Some((panel, 0));
        save(name, &mut |path| record(path, &mut app));
    }
    (app.surface.browser, app.surface.cols) = (true, 150);
    for (panel, name) in [(None, "web-main"), (Some((Panel::Members, 0)), "web-members")] {
        app.panel = panel;
        save(name, &mut |path| record_view(path, SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[])));
    }
}

#[test]
#[ignore = "writes the closing note records the Tern and web shots play"]
fn closing_note_shot_fixture() {
    use super::super::super::Kind;
    let dir = std::env::var_os("COLLAB_NOTE_RECORDS").unwrap();
    let mut app = App::offline(&["lark", "oak1"]);
    let add = |app: &mut App, who: &str, agent, text: &str, fold| {
        let i = app.entry(who, Some(agent), Kind::Text, text.into(), String::new());
        app.entries[i].fold = fold;
    };
    add(&mut app, "lark", 0, "Kaydı yeniden çekiyorum; Tern ve web aynı kayıtla açılacak.", false);
    add(
        &mut app,
        "lark",
        0,
        "Chromium’da etkileşim denetimleri yeniden çalışıyor.\nAynı kayıtla Tern/web çekimlerini ve kare maliyetini de karşılaştırıyorum.\nSonuçları göreve yazacağım.",
        true,
    );
    add(&mut app, "lark", 0, "Bir şey daha: dar ekranda da aynı sonuç çıktı.", false);
    add(&mut app, "oak1", 1, "#2279 tamamlandı; ölçüm göreve yazıldı.", true);
    for (name, open) in [("notes", false), ("notes-open", true)] {
        let path = Path::new(&dir).join(format!("{name}.jsonl"));
        let _ = std::fs::remove_file(&path);
        let log = record(&path, &mut app);
        // Tern and the web keep a card's fold locally: the open shot starts it open
        let log = if open { log.replace(r#""collapsed":true"#, r#""collapsed":false"#) } else { log };
        let log: String = log.lines().filter(|l| !l.contains(r#""verb":"x""#)).map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, log).unwrap();
    }
}

fn browser_closing_notes(cols: u32) -> App {
    use super::super::super::Kind;
    let mut app = App::offline(&["lark"]);
    app.surface.browser = true;
    app.surface.cols = cols;
    for (text, fold) in [
        ("I am checking the report.", false),
        ("Four lines.\n\nThe checks pass.\n\nThe report is saved.\n\nReady for review.", true),
        ("I will send the report in the morning.", false),
        ("One quiet line.", true),
        ("A note that wraps.\n\nThe check passed.\n\nThe report is ready.\n\nThe full report and test results are in the review folder.", true),
        (
            "[Five lines.](https://example.invalid/start)\n\nThe tests pass.\n\nThe report is saved.\n\nThe team has the link.\n\nThe [final detail](https://example.invalid/detail) stays available.",
            true,
        ),
    ] {
        let i = app.entry("lark", Some(0), Kind::Text, text.into(), String::new());
        app.entries[i].fold = fold;
        app.entries[i].at = "14:17".into();
    }
    app
}

/// The stream's end: a member's turn ended and three of
/// its background jobs still run. With `working`, another member works.
fn browser_activity_end(working: bool) -> App {
    use super::super::super::Kind;
    use crate::app::AgentEvent;
    let mut app = App::offline(&["cobalt", "lark"]);
    app.surface.browser = true;
    app.surface.cols = 180;
    // Enough rows to fill the page, so the activity row follows the last one.
    for n in 0..12 {
        let i = app.entry("cobalt", Some(0), Kind::Text, format!("Report check {n} runs in the background."), String::new());
        app.entries[i].at = "14:17".into();
    }
    let i = app.entry("cobalt", Some(0), Kind::Info, "turn ended".into(), "1 tool call".into());
    app.entries[i].topic = "receipt".into();
    app.entries[i].at = "14:17".into();
    app.agent_event(0, AgentEvent::Jobs((0..3).map(|i| (i.to_string(), format!("Check report {i}"))).collect()));
    if working {
        app.agents[1].status = Status::Working;
        app.agents[1].since = Some(Instant::now());
    }
    app
}

/// Review cards: a finished task with a shot, a
/// long one-paragraph note and its accept lines, a sent-back task with two
/// findings and two checked lines, and a sent-back task with one line.
fn review_cards() -> App {
    use crate::runtime::hub::{About, SYSTEM};

    let mut app = App::offline(&["cedar", "finch"]);
    let human = app.opts.human.clone();
    let post = |app: &mut App, task, kind: &str, actor, step, body: String, whom: &str| {
        let about = About { whom: Some(whom.into()), ..About::of(actor, Some(task), Some(step)) };
        let id = app.hub.post_about(SYSTEM, kind, &body, &about).unwrap();
        app.posted(crate::app::Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: vec![human.clone()], about });
    };
    let note = [
        "The export now keeps the saved report's date when an older file has no date field, and the preview heading reads the same label as the saved file.",
        "A clean release build of the export tool took 4m 38s before the change and 4m 41s after it, measured three times on the same machine with the same cache.",
        "The preview no longer reads the whole report to find its heading: it stops at the first heading line, so a 40 MB report opens in 0.21 s instead of 1.9 s.",
        "Old reports without a date show Unknown in the heading and keep their file name; reports with a date show it in the reader's own time zone.",
        "The saved file is not written again when only the preview changes, so its checksum and its modification time stay the same after a preview.",
        "Both the light and the dark preview were checked at 1440 and 390 pixels, and the heading stays on one line in each of them.",
        "The fixture folder holds the three reports used for the measurements, and the [run log](https://example.com/run-log) holds the logs of every run.",
        "No other part of the export changed: the command line, the file format and the stored settings are the same as on main.",
    ]
    .join(" ");
    app.reviews.push(TaskReview {
        id: 41,
        title: "Keep the saved report's date, label and preview heading when an older export has no date field".into(),
        commit: "cd34ef5".into(),
        summary: "4 files +86 −12".into(),
        reviewer: Some("finch".into()),
        ..TaskReview::default()
    });
    post(
        &mut app,
        41,
        "done",
        "cedar",
        "done.check",
        format!(
            "@cedar finished task 41 at cd34ef5 ({note}); @finch reviews it once its check passes\n- accept: An older report without a date keeps its label and shows Unknown in the preview heading.\n- accept: The saved file is not written again when only the preview changes.\nshot: fixture-shot.png\n· 12m 10s · $1.84"
        ),
        "finch",
    );
    post(
        &mut app,
        42,
        "review",
        "finch",
        "review.back",
        "@finch sent back task 42 by @cedar (Keep the fallback label when the report has no date): The fallback label is lost in two places.\n- report.rs:118 the label is read before the date check, so an empty date still clears it.\n- preview.rs:42 the heading uses the file name, not the saved label.\n- checked: ran the saved fixture again: the label is empty.\n- checked: opened the preview at 390 px: the heading shows the file name.".into(),
        "cedar",
    );
    post(&mut app, 43, "review", "finch", "review.back", "@finch sent back task 43 by @cedar (Short label): The label is empty.".into(), "cedar");
    for entry in &mut app.entries {
        entry.at = "14:17".into();
    }
    receipt(
        &app,
        41,
        &[
            (ReceiptKind::Check, "sh checks/all.sh", ReceiptResult::Pass, None, Some(125_400)),
            (ReceiptKind::Command, "sh checks/label.sh --old-report", ReceiptResult::Pass, None, Some(4_200)),
        ],
    );
    app
}

/// A receipt row's kind, what, result, reason and time.
type Row<'a> = (ReceiptKind, &'a str, ReceiptResult, Option<&'a str>, Option<i64>);

fn receipt(app: &App, task: i64, rows: &[Row]) {
    let row = |&(kind, what, result, reason, ms): &Row| Receipt { result, reason: reason.map(str::to_owned), ms, ..Receipt::waiting(kind, what, None) };
    receipt_of(app, task, rows.iter().map(row).collect());
}

/// Writes the receipt of `task`: `rows`, then the shot that each scene's done
/// notice has.
fn receipt_of(app: &App, task: i64, mut rows: Vec<Receipt>) {
    rows.push(Receipt::given(ReceiptKind::Shot, "fixture-shot.png".into(), None, "cedar", None));
    app.hub.write_receipt(task, |s| s.scene_receipt(task, &ReceiptRows { sha: Some("cd34ef5"), tree: None, rows: &rows }).map(|()| true));
}

/// Three finished tasks. The checks of two did not pass: one has a command
/// that failed, the other one that took too long. The member ran the third
/// one's commands with `collab verify`.
fn receipt_cards() -> App {
    use crate::runtime::hub::{About, SYSTEM};

    let mut app = App::offline(&["cedar", "finch"]);
    for (task, actor, whom, note) in [
        (44, "cedar", "finch", "The label keeps its spaces."),
        (45, "finch", "cedar", "The preview reads a report of any length."),
        (46, "cedar", "finch", "The label keeps its tabs."),
    ] {
        let about = About { whom: Some(whom.into()), ..About::of(actor, Some(task), Some("done.check")) };
        let body = format!("@{actor} finished task {task} at cd34ef5 ({note}); @{whom} reviews it once its check passes\nshot: fixture-shot.png");
        let id = app.hub.post_about(SYSTEM, "done", &body, &about).unwrap();
        app.posted(crate::app::Posted { id, author: SYSTEM.into(), kind: "done".into(), body, mentions: Vec::new(), about });
    }
    for entry in &mut app.entries {
        entry.at = "14:17".into();
    }
    let earlier = Some("an earlier command did not pass");
    receipt(
        &app,
        44,
        &[
            (ReceiptKind::Check, "sh checks/all.sh", ReceiptResult::Pass, None, Some(41_300)),
            (ReceiptKind::Command, "sh checks/spaces.sh", ReceiptResult::Fail, Some("exit status: 1"), Some(2_100)),
            (ReceiptKind::Command, "sh checks/tabs.sh", ReceiptResult::NotRun, earlier, None),
        ],
    );
    let none = Receipt::no_check("none is set");
    receipt(
        &app,
        45,
        &[
            (none.kind, &none.what, none.result, none.reason.as_deref(), None),
            (ReceiptKind::Command, "sh checks/long-report.sh", ReceiptResult::TimedOut, Some("check limit: 600 s"), Some(600_000)),
            (ReceiptKind::Command, "sh checks/short-report.sh", ReceiptResult::NotRun, earlier, None),
        ],
    );
    let run = |what: &str, result, reason: Option<&str>, ms, old: Option<&str>| {
        let (reason, old) = (reason.map(str::to_owned), old.map(str::to_owned));
        Receipt { result, reason, ms, old, ..Receipt::started(what.into(), "cedar", None) }
    };
    receipt_of(
        &app,
        46,
        vec![
            none,
            run("sh checks/tabs.sh", ReceiptResult::Pass, None, Some(12_300), None),
            run("sh checks/fix-labels.sh", ReceiptResult::Changed, Some("tree changed: 2 paths; exit status: 0"), Some(3_800), None),
            run("sh checks/all-reports.sh", ReceiptResult::Unknown, Some("its `collab verify` ended first"), None, None),
            run("sh checks/spaces.sh", ReceiptResult::Pass, None, Some(2_400), Some("1a2b3c4d5e6f")),
            Receipt::not_needed(ReceiptKind::Metric, String::new(), "only a comment changed", "cedar", "reports/**: metric".into()),
            Receipt::bad_rule("evidence line 3: write GLOB: shot, GLOB: metric or GLOB: $ COMMAND"),
        ],
    );
    app
}

/// Records review cards for the browser or for Tern, with the shot's png sent as a blob.
fn record_review_cards(path: &Path, mut app: App, browser: bool, cols: u32) -> String {
    let shot = include_bytes!("../../../../assets/screens/terminal-dark.png");
    let (w, h) = png_size(shot).unwrap();
    let (w, h) = shot_preview_size(w, h);
    app.surface.browser = browser;
    app.surface.cols = cols;
    let mut session = session(path, peer());
    let surface = session.open(if browser { SurfaceOptions::inline() } else { SurfaceOptions::screen() }).unwrap();
    session.stylesheet(surface, "collab", Some(SHEET)).unwrap();
    let id = session.blob(shot.to_vec(), Some("image/png")).unwrap();
    app.surface.shots.insert("fixture-shot.png".into(), Some((id, w, h)));
    let view = if browser { app.view_for_web(None, Instant::now(), &[]) } else { app.view_at(Instant::now()) };
    session.render(surface, view).unwrap();
    session.close_surface(surface, false).unwrap();
    session.close().unwrap();
    normalized(path)
}

#[test]
fn review_cards_fold_four_lines_only_in_the_browser() {
    let dir = tempfile::tempdir().unwrap();
    let cards = |log: &str| -> Vec<Value> {
        let mut cards = Vec::new();
        let mut stack: Vec<Value> = log
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok()?["body"]["ops"].as_array().cloned())
            .flatten()
            .map(|op| op[4].clone())
            .collect();
        while let Some(node) = stack.pop() {
            if node["k"] == "card"
                && (node["p"]["head"].as_str().is_some_and(|head| head.contains("task 4"))
                    || node["p"]["role"].as_str().is_some_and(|r| r.starts_with("collab.view.review.")))
            {
                cards.push(node["p"].clone());
            }
            stack.extend(node["c"].as_array().into_iter().flatten().cloned());
        }
        cards
    };
    let web = cards(&record_review_cards(&dir.path().join("web"), review_cards(), true, 180));
    assert_eq!(web.len(), 3);
    for card in &web {
        assert_eq!((&card["collapsible"], &card["collapsed"], &card["preview"]), (&json!(true), &json!(true), &json!({ "lines": 4 })), "{card}");
    }
    // Tern draws the same notices as before: the card with a shot stays open, a sent-back note folds past three lines.
    let tern = cards(&record_review_cards(&dir.path().join("tern"), review_cards(), false, 180));
    let fold = |head: &str| {
        let card = tern.iter().find(|card| card["head"].as_str().is_some_and(|h| h.contains(head))).unwrap_or_else(|| panic!("{head}: {tern:?}"));
        (card["collapsible"].clone(), card["preview"].clone())
    };
    assert_eq!(fold("task 41"), (Value::Null, Value::Null));
    assert_eq!(fold("task 42"), (json!(true), json!({ "lines": 3 })));
    assert_eq!(fold("task 43"), (Value::Null, Value::Null));
}

#[test]
#[ignore = "compare a mixed set of tool rows with tests/bench-compare.sh"]
fn tool_row_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let mut app = App::offline(&["alice"]);
    let rows = [
        app.call_entry(0, "Bash", &json!({"command":"git status --short"})),
        app.call_entry(0, "WebFetch", &json!({"url":"https://example.test/notes"})),
        app.call_entry(0, "Agent", &json!({"description":"Check the release notes"})),
        app.call_entry(0, "MultiEdit", &json!({"file_path":"notes.md"})),
        app.entry("alice", Some(0), super::super::super::Kind::Tool(crate::app::ToolState::Ok), "Search group history: SELECT 1".into(), String::new()),
    ];
    let a = crate::ALLOCS.load(Relaxed);
    let b = crate::ALLOC_BYTES.load(Relaxed);
    let start = Instant::now();
    for i in 0..n {
        let row = rows[i as usize % rows.len()];
        std::hint::black_box(app.transcript_node(row, false, false, true));
    }
    let elapsed = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - a, crate::ALLOC_BYTES.load(Relaxed) - b);
}

/// The web page's own surface is inline (`web_screen.rs`): its Reader draws only that.
/// The pickers whose place, preview, notice or empty state the browser checks,
/// each with a text of its recording.
const PICKERS: [(&str, &str); 12] = [
    ("model", "Model · @cedar"),
    ("effort", "Effort · @cedar"),
    ("assign", "Assign task"),
    ("sessions", "layer.sessions"),
    ("members", "collab.effort-step"),
    ("context", "Memory files"),
    ("rewind", "Keep the saved report"),
    ("copy", "Row 60 of the saved report"),
    ("copy-empty", "Nothing to copy yet"),
    ("sessions-empty", "No sessions yet"),
    ("model-failed", "model query · timed out"),
    ("members-failed", "model query · no model list"),
];

fn picker_scene(name: &str) -> App {
    use crate::app::model_picker::ExternalError;
    let mut app = App::offline(&["cedar", "finch", "moss", "birch", "alder"]);
    app.surface.browser = true;
    let panel = match name.trim_start_matches("browser-picker-") {
        "model" => Panel::Model(0),
        "effort" => Panel::Effort(0),
        "assign" => {
            use super::super::web_tasks::Action;
            app.submit("/task Read the summary");
            app.on_msg(Msg::WebTask(Action::Detail(1)));
            app.on_msg(Msg::WebTask(Action::Assign(1)));
            Panel::Tasks
        }
        "sessions" => {
            app.session_pick = Some(crate::app::claude_sessions::tests::made_up());
            Panel::Sessions
        }
        "members" => Panel::Members,
        "context" => {
            app.agents[0].status = Status::Idle;
            app.agents[0].context = 97_000;
            app.agents[0].window = 200_000;
            let rows = [
                ("System prompt", 3_100, 1.6),
                ("System tools", 14_800, 7.4),
                ("Memory files", 9_300, 4.7),
                ("Messages", 69_800, 34.9),
                ("Free space", 103_000, 51.5),
            ];
            let rows = rows.map(|(name, tokens, share)| (name.to_owned(), tokens, share)).to_vec();
            app.usages.insert("cedar".into(), crate::app::Usage { model: "claude-opus-5-6".into(), used: 97_000, window: 200_000, rows, request_cache: None });
            Panel::Context
        }
        "rewind" => {
            for n in 0..12 {
                let text = format!("Part {n}: compare the saved reports.\nKeep the saved report as it is.");
                app.agents[0].turns.push(crate::agents::Turn { at: "12:00".into(), text, seen: 0, uuid: String::new() });
            }
            Panel::Rewind(0)
        }
        "copy" => {
            for n in 0..8 {
                app.entry("finch", Some(1), Kind::Text, format!("Report {n} is ready."), String::new());
            }
            let text = (1..=60).map(|n| format!("Row {n} of the saved report")).collect::<Vec<_>>().join("\n");
            app.entry("cedar", Some(0), Kind::Text, text, String::new());
            Panel::Copy
        }
        "copy-empty" => Panel::Copy,
        "sessions-empty" => {
            let mut pick = crate::app::claude_sessions::tests::made_up();
            pick.rows = Some(Vec::new());
            app.session_pick = Some(pick);
            Panel::Sessions
        }
        "model-failed" => {
            app.picker.external_error = Some(ExternalError::TimedOut);
            Panel::Model(0)
        }
        "members-failed" => {
            app.picker.external_error = Some(ExternalError::NoList);
            Panel::Members
        }
        _ => unreachable!("{name}"),
    };
    app.panel = Some((panel, 0));
    app
}

fn record_as(path: &Path, app: &mut App, options: SurfaceOptions) -> String {
    app.tern = true;
    // Help includes the paths of its two config files. The view does not read them.
    app.paths.data = "demo/.collab".into();
    record_view(path, options, app.view())
}

fn record_view(path: &Path, options: SurfaceOptions, view: View<Msg>) -> String {
    let mut session = session(path, peer());
    let surface = session.open(options).unwrap();
    session.stylesheet(surface, "collab", Some(SHEET)).unwrap();
    session.render(surface, view).unwrap();
    session.close_surface(surface, false).unwrap();
    session.close().unwrap();
    normalized(path)
}

fn normalized(path: &Path) -> String {
    let mut log = String::new();
    for (i, line) in std::fs::read_to_string(path).unwrap().lines().enumerate() {
        let mut message: Value = serde_json::from_str(line).unwrap();
        message["t"] = json!(i * 100);
        writeln!(log, "{message}").unwrap();
    }
    log
}

fn record_browser_thought(path: &Path) -> String {
    use crate::app::AgentEvent;
    use crate::runtime::member::Preview;

    let mut session = session(path, peer());
    let surface = session.open(SurfaceOptions::inline()).unwrap();
    session.stylesheet(surface, "collab", Some(SHEET)).unwrap();
    let mut app = App::offline(&["cedar", "pebble"]);
    app.tern = true;
    app.surface.browser = true;
    app.agent_event(0, AgentEvent::Preview(Preview::ThoughtDelta("**Checking".into())));
    session.render(surface, app.view()).unwrap();
    let chunk = " the guard**";
    app.agent_event(0, AgentEvent::Preview(Preview::ThoughtDelta(chunk.into())));
    session.render(surface, app.view()).unwrap();
    session.close_surface(surface, false).unwrap();
    session.close().unwrap();

    let log = normalized(path);
    assert!(log.contains(r#""actor":{"text":"cedar","seed":"cedar","variant":"pixel""#));
    let frame = log.lines().rev().map(|line| serde_json::from_str::<Value>(line).unwrap()).find(|line| line["verb"] == "f").unwrap();
    let ops = frame["body"]["ops"].as_array().unwrap();
    let thought_ops: Vec<_> = ops.iter().filter(|op| op[1].as_str().is_some_and(|id| id.contains(".thought"))).collect();
    let [append] = thought_ops.as_slice() else { panic!("expected one thought append: {thought_ops:?}") };
    let id = append[1].as_str().unwrap();
    assert!(id.ends_with(".thought.body"));
    assert_eq!(thought_ops, [&json!(["text", id, "append", chunk])]);
    log
}

#[derive(Default, serde::Serialize)]
struct Inventory {
    kinds: BTreeMap<String, u64>,
    props: BTreeMap<String, BTreeMap<String, u64>>,
    roles: BTreeMap<String, u64>,
}

impl Inventory {
    fn props(&mut self, kind: &str, props: &serde_json::Map<String, Value>) {
        let counts = self.props.entry(kind.into()).or_default();
        for key in props.keys() {
            *counts.entry(key.clone()).or_default() += 1;
        }
        if let Some(role) = props.get("role").and_then(Value::as_str) {
            *self.roles.entry(role.into()).or_default() += 1;
        }
    }

    fn node(&mut self, node: &Value, ids: &mut BTreeMap<String, String>) {
        let kind = node["k"].as_str().unwrap();
        *self.kinds.entry(kind.into()).or_default() += 1;
        ids.insert(node["id"].as_str().unwrap().into(), kind.into());
        if let Some(props) = node["p"].as_object() {
            self.props(kind, props);
        }
        if let Some(children) = node["c"].as_array() {
            for child in children {
                self.node(child, ids);
            }
        }
    }

    fn recording(&mut self, name: &str, log: &str, marker: &str) {
        let lines: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let first = |verb| lines.iter().position(|line| line["dir"] == "out" && line["verb"] == verb).unwrap_or_else(|| panic!("{name}: no {verb}"));
        assert!(first("o") < first("s") && first("s") < first("f") && first("f") < first("x"), "{name}: message order");
        assert_eq!(lines[first("s")]["body"]["css"], SHEET, "{name}");
        assert!(log.contains(marker), "{name}: missing {marker}");
        for private in ["/home/", "/Users/", "/tmp/", "file://", "sk-proj-", "eyJhbGci", "access_token", "refresh_token"] {
            assert!(!log.contains(private), "{name}: recording contains {private}");
        }
        let mut ids = BTreeMap::<String, String>::new();
        for op in lines.iter().filter_map(|line| line["body"]["ops"].as_array()).flatten() {
            match op[0].as_str() {
                Some("add") => self.node(&op[4], &mut ids),
                Some("set") => self.props(&ids[op[1].as_str().unwrap()], op[2].as_object().unwrap()),
                Some("text" | "splice") => {
                    *self.props.entry(ids[op[1].as_str().unwrap()].clone()).or_default().entry("text".into()).or_default() += 1;
                }
                _ => {}
            }
        }
    }
}

#[test]
fn terminal_windows_over_an_empty_session() {
    use crate::app::other_endpoints::{Action as EndpointAction, Window};
    use ratatui::backend::{Backend, CrosstermBackend, TestBackend};
    use ratatui::style::Modifier;
    let home = tempfile::tempdir().unwrap();
    for (scene, title, keys) in [
        ("endpoints-list", "Saved endpoints", "Esc  Close"),
        ("endpoints-error", "Saved endpoints", "Esc  Back"),
        ("api-key", "Use an OpenAI API key", "Esc  Cancel"),
        ("password", "Password for your command", "Esc  Stop the command"),
        ("close", "Close Collab", "Esc  Cancel"),
        ("model", "Model · @ada", "Esc  Close"),
    ] {
        let mut app = crate::tui::TerminalApp::new(App::offline(&["ada"]));
        app.tern = false;
        assert!(app.first_screen());
        assert!(app.stream_lines(24, 80).iter().any(|line| line.width() > 0));
        match scene {
            "endpoints-list" | "endpoints-error" => {
                let mut window = Window::new(home.path().into(), false);
                if scene == "endpoints-error" {
                    window.act(EndpointAction::Add);
                    window.paste("not an address");
                    window.act(EndpointAction::Save);
                }
                app.other_endpoints = Some(window);
            }
            "api-key" => {
                app.open_sign_in(crate::runtime::member::sign_in::Provider::Codex);
                app.on_msg(Msg::SignInAction(crate::app::signin::Action::ApiKey));
            }
            "password" => {
                let shell = 7;
                app.shells.push(shell);
                let caller = crate::platform::proc::Caller { name: "ssh".into(), root: false };
                let prompt = "ada@workshop.example's password:".into();
                let question = crate::runtime::askpass::Question { shell, caller: Some(caller), prompt, confirm: false, answer: std::sync::mpsc::channel().0 };
                app.handle(Ev::Askpass(question, "ssh ada@workshop.example uptime".into()));
            }
            "close" => app.close_screen.confirming = true,
            "model" => app.panel = Some((crate::app::Panel::Model(0), 0)),
            _ => unreachable!(),
        }
        for (w, h) in [(100, 30), (80, 24)] {
            assert!(app.stream_lines(h.into(), w.into()).is_empty(), "splash under {scene} at {w}×{h}");
            let mut terminal = ratatui::Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|frame| app.draw(frame)).unwrap();
            let buf = terminal.backend().buffer();
            let text = crate::tui::buffer_text(buf, false);
            let (y, row) = text.lines().enumerate().find(|(_, row)| row.contains('┌') && row.contains(title)).unwrap_or_else(|| panic!("{scene}: {text}"));
            let x = row.chars().position(|c| c == '┌').unwrap() as u16;
            assert!(buf[(x + 2, y as u16)].modifier.contains(Modifier::BOLD));
            assert!(text.lines().any(|row| row.contains('└') && row.contains(keys)), "{scene}: {text}");
            if scene == "model" {
                let note = text.lines().find(|row| row.contains("Runs on")).unwrap_or_else(|| panic!("{text}"));
                assert_eq!(note.chars().skip(x.into()).take(3).collect::<String>(), "│ R", "{note}");
                assert!(note.contains("…│"), "{note}");
            }
            if w == 100
                && let Some(dir) = std::env::var_os("COLLAB_TERMINAL_WINDOW_SHOTS")
            {
                let file = std::fs::File::create(Path::new(&dir).join(format!("{scene}.ansi"))).unwrap();
                let mut backend = CrosstermBackend::new(file);
                backend.draw(buf.content.iter().enumerate().map(|(i, cell)| ((i % usize::from(w)) as u16, (i / usize::from(w)) as u16, cell))).unwrap();
            }
        }
    }
}

#[test]
fn sdk_web_screen_corpus() {
    let temp = tempfile::tempdir().unwrap();
    let export = std::env::var_os("COLLAB_WEB_SCREENS_DIR").map(|dir| {
        let dir = Path::new(&dir).canonicalize().unwrap();
        let tmp = Path::new("/tmp").canonicalize().unwrap();
        assert!(dir.starts_with(&tmp) && dir != tmp);
        dir
    });
    let mut inventory = Inventory::default();
    let mut save = |name: &str, log: String, marker: &str| {
        inventory.recording(name, &log, marker);
        if let Some(dir) = &export {
            std::fs::write(dir.join(format!("{name}.jsonl")), log).unwrap();
        }
    };
    for (name, log, marker) in web_tasks_search_recordings(temp.path()) {
        save(name, log, marker);
    }
    save("paper-kite", record_day(&temp.path().join("day")), "fixture-check demo/fixtures/queue.json");
    let mut shell = App::offline(&[]);
    shell.surface.browser = true;
    shell.shell("printf 'one\\ntwo\\nthree\\n'");
    shell.tool_ended(shell.latest_shell.unwrap(), false, "one\ntwo\nthree\n");
    let view = shell.view_for_web(None, Instant::now(), &[]);
    save("browser-shell-result", record_view(&temp.path().join("browser-shell-result"), SurfaceOptions::inline(), view), "collab.view.shell.result");
    let mut external = App::offline(&["kite"]);
    external.surface.browser = true;
    external.entry("kite (Paper Kite)", None, Kind::Post { to_me: false }, "[external] The export is ready.".into(), "The export is ready.".into());
    let view = external.view_for_web(None, Instant::now(), &[]);
    save("browser-external", record_view(&temp.path().join("browser-external"), SurfaceOptions::inline(), view), r#""icon":"folder""#);
    let (mut work, now) = stream_redesign_scene();
    work.surface.browser = true;
    save(
        "browser-work-actors",
        record_view(&temp.path().join("browser-work-actors"), SurfaceOptions::inline(), work.view_for_web(None, now, &[])),
        "fleet.receipt",
    );
    work.agent_event(0, AgentEvent::Compacting(true));
    save(
        "browser-compaction",
        record_view(&temp.path().join("browser-compaction"), SurfaceOptions::inline(), work.view_for_web(None, now, &[])),
        r#""compacting":true"#,
    );
    save("browser-work-permission", record_browser_work_permission(&temp.path().join("browser-work-permission")), "cargo fmt --check");
    save("browser-work-thoughts", record_browser_work_thoughts(&temp.path().join("browser-work-thoughts")), "The child checked the saved report.");
    let mut task = App::offline(&[]);
    task.surface.browser = true;
    task.submit("/task Read the summary");
    let change = |value: serde_json::Value| super::super::web_tasks::Action::Change(serde_json::from_value(value).unwrap());
    task.on_msg(Msg::WebTask(super::super::web_tasks::Action::Detail(1)));
    task.on_msg(Msg::WebTask(change(
        json!({"id":1,"request":"edit-summary","mode":"edit","title":{"base":"Read the summary","value":"Read the revised summary"}}),
    )));
    let view = task.view_for_web(None, Instant::now(), &[]);
    save("browser-task-edited", record_view(&temp.path().join("browser-task-edited"), SurfaceOptions::inline(), view), "changeResult");
    save("setup", start_screen(&temp.path().join("setup"), crate::app::setup::record_setup), "collab.view.dialog.choices");
    let missing = start_screen(&temp.path().join("setup-not-installed"), |session| {
        crate::app::setup::record_provider_choice(session, 0, "/work/demo/warehouse", false);
    });
    save("setup-not-installed", missing, "Show installation instructions");
    let dialog = StartScreen::dialog(
        None,
        StartDialog {
            title: "Check the project",
            context: Some(ui::text("Example project").key("project").into()),
            notice: Some(super::super::web_screen::StartNotice {
                title: "The check did not run",
                next: "Enter a command, then try again.",
                detail: Some("No command"),
            }),
            content: vec![
                ui::field("Command").key("command").prop("error", "Enter a command.").child(ui::input().key("input")).into(),
                ui::code("git status --short").key("example").wrap(true).into(),
                ui::button("Open guide").key("guide").href("https://example.invalid/guide").into(),
            ],
            main: Some(ui::button("Try again").key("retry")),
            danger: false,
            secondary: vec![],
            exit: ui::button("Back").key("back").keys(["esc"]),
            foot: Some("Nothing ran."),
            wide: true,
        },
    );
    save("start-dialog", record_view(&temp.path().join("start-dialog"), SurfaceOptions::screen(), dialog), "collab.setup.notice.detail");
    save("setup-api-key", start_screen(&temp.path().join("setup-api-key"), crate::app::setup::record_api_key), "API key");
    let ansi = |name: &str, buf: &ratatui::buffer::Buffer| {
        use ratatui::backend::{Backend, CrosstermBackend};
        if let Some(dir) = &export {
            let file = std::fs::File::create(dir.join(format!("{name}.ansi"))).unwrap();
            let mut backend = CrosstermBackend::new(file);
            let width = usize::from(buf.area.width);
            backend.draw(buf.content.iter().enumerate().map(|(i, cell)| ((i % width) as u16, (i / width) as u16, cell))).unwrap();
        }
    };
    for (scene, marker) in [
        ("browser-wait", "Waiting for you to sign in"),
        ("other-computer", "Paste return address"),
        ("return-address", "characters"),
        ("browser-unopened", "The browser did not open"),
        ("code-refused", "invalid_grant"),
        ("workspace-refused", "missing_codex_entitlement"),
        ("key-refused", "invalid_api_key"),
        ("key-rate-limited", "rate_limit_exceeded"),
        ("status-unknown", "Status unknown"),
        ("install-offer", "Anthropic’s installer"),
        ("install-failed", "permission denied"),
    ] {
        let log = start_screen(&temp.path().join(scene), |session| {
            let buf = match scene {
                "status-unknown" | "install-offer" | "install-failed" => crate::app::setup::record_step(session, scene),
                _ => crate::app::signin::record_start(session, scene),
            };
            ansi(scene, &buf);
        });
        assert!(!log.contains("fixture-api-key") && !log.contains("fixture-code"), "{scene}");
        save(scene, log, marker);
    }
    for (scene, failed, marker) in [
        ("first-commit", None, "Use shared directory"),
        ("git-failure-folded", Some(false), "Show Git's message"),
        ("git-failure-open", Some(true), "ada@trial.invalid"),
    ] {
        let log = start_screen(&temp.path().join(scene), |session| ansi(scene, &crate::app::nocommit::record_commit(session, failed)));
        assert_eq!(log.contains("ada@trial.invalid"), failed == Some(true));
        save(scene, log, marker);
    }
    save("missing-git", start_screen(&temp.path().join("missing-git"), crate::app::nocommit::record_missing_git), "Check again");
    for (scene, error, marker) in [("git-identity", false, "Set your Git identity"), ("git-identity-error", true, "Enter your email.")] {
        let log = start_screen(&temp.path().join(scene), |session| ansi(scene, &crate::app::nocommit::identity::record(session, error)));
        save(scene, log, marker);
    }
    for (scene, open, marker) in
        [("trust", false, "Trust it only if"), ("trust-details", true, "collab.trust.place"), ("trust-unreadable", false, "/work/paper-kite/.mcp.json")]
    {
        let log = start_screen(&temp.path().join(scene), |session| ansi(scene, &crate::app::trust::record_trust(session, open, scene == "trust-unreadable")));
        save(scene, log, marker);
    }
    let mut check = App::offline(&["cedar"]);
    check.show_project_check("cargo nextest run");
    check.project_check.editing = false;
    check.project_check.proposed = Some("cargo nextest run");
    let buf = crate::tui::setup_terminal::capture_start(|frame| check.draw_project_check(frame, frame.area()));
    ansi("project-check", &buf);
    check.surface.browser = true;
    let view = check.view_for_web(None, Instant::now(), &[]);
    save("project-check", record_view(&temp.path().join("project-check"), SurfaceOptions::inline(), view), "cargo nextest run");
    check.project_check.evidence = Some(("/work/paper-kite/data/evidence".into(), "web/**: shot\nweb/**: $ sh web/check.sh".into()));
    let view = check.view_for_web(None, Instant::now(), &[]);
    save("project-check-evidence", record_view(&temp.path().join("project-check-evidence"), SurfaceOptions::inline(), view), "to change them): /work");
    let mut suggestions = composer_suggestions_app();
    suggestions.surface.browser = true;
    let view = suggestions.view_for_web(None, Instant::now(), &[]);
    save("composer-suggestions", record_view(&temp.path().join("composer-suggestions"), SurfaceOptions::inline(), view), "collab.view.composer.suggestions");
    suggestions.input.set("A draft for the group".into());
    let view = suggestions.view_for_web(None, Instant::now(), &[]);
    let typed = record_view(&temp.path().join("composer-suggestions-typed"), SurfaceOptions::inline(), view);
    assert!(!typed.contains("collab.view.composer.suggestions"));
    save("composer-suggestions-typed", typed, "A draft for the group");
    let mut filter = filter::scene();
    filter.surface.browser = true;
    let view = filter.view_for_web(None, Instant::now(), &[]);
    save("browser-filter", record_view(&temp.path().join("browser-filter"), SurfaceOptions::inline(), view), "collab.view.composer.watch");
    let mut performance = staged("spend").unwrap();
    performance.surface.browser = true;
    performance.surface.day_history.ready = true;
    performance.on_msg(Msg::OpenPerformance);
    let view = performance.view_for_web(None, Instant::now(), &[]);
    save("browser-performance", record_view(&temp.path().join("browser-performance"), SurfaceOptions::inline(), view), "initialTab");
    for (name, marker) in [
        ("group", "task 31 is ready"),
        ("tasks", "Task panel: the board row"),
        ("members", "layer.members"),
        ("messages", "My messages"),
        ("message", "Reply to @bob"),
        ("help", "collab.help.layout"),
        ("tape", "omp.tape"),
        ("spend", "context-members"),
        ("commands", "omp.autocomplete"),
        ("mcp-ask", "find our retry policy"),
    ] {
        let mut app = staged(name).unwrap();
        if name == "spend" {
            app.spend.context_menu = true;
        }
        save(name, record(&temp.path().join(name), &mut app), marker);
    }
    for (name, section, marker) in [("help-members", 4, "Manage members"), ("help-rules", 7, "Never pop the shared stash")] {
        let mut app = staged("help").unwrap();
        app.panel = Some((Panel::Keys, section));
        app.tern = true;
        app.paths.data = Path::new("demo").join("long-directory-name-without-a-break".repeat(4));
        save(name, record_view(&temp.path().join(name), SurfaceOptions::screen(), app.view()), marker);
    }

    let mut browser = staged("messages").unwrap();
    browser.surface.browser = true;
    let log = record_view(&temp.path().join("browser-messages"), SurfaceOptions::inline(), browser.view_for_web(None, Instant::now(), &[]));
    save("browser-messages", log, "inboxRow");
    for (name, log, marker) in inbox_search_recordings(temp.path()) {
        save(name, log, marker);
    }
    let browser = notices::scene();
    let log = record_view(&temp.path().join("browser-notices"), SurfaceOptions::inline(), browser.view_for_web(None, Instant::now(), &[]));
    save("browser-notices", log, "Saved the export headers");
    let verdict_dir = tempfile::tempdir().unwrap();
    let mut browser = restored_review_verdicts(verdict_dir.path());
    browser.surface.browser = true;
    let log = record_view(&temp.path().join("browser-review-verdicts"), SurfaceOptions::inline(), browser.view_for_web(None, Instant::now(), &[]));
    save("browser-review-verdicts", log, "\"reviewState\":\"merged\"");
    for (name, cols) in [("browser-reply", 180), ("browser-reply-phone", 48), ("browser-reply-table", 180)] {
        let mut app = staged("message").unwrap();
        app.tern = true;
        app.surface.browser = true;
        app.surface.cols = cols;
        if name == "browser-reply-table" {
            let entry = app.entries.iter_mut().find(|e| e.post == 3).unwrap();
            let table = "@robin Saved export:\n\n| Batch | Rows |\n| --- | --- |\n| North | 16 |\n| South | 28 |";
            entry.text = format!("[review] {table}");
            entry.detail = table.into();
        }
        let log = record_view(&temp.path().join(name), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
        save(name, log, "\"ref\":\"reply:");
    }
    for (name, cols) in [("browser-closing-notes", 180), ("browser-closing-notes-phone", 48)] {
        let app = browser_closing_notes(cols);
        let log = record_view(&temp.path().join(name), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
        save(name, log, "https://example.invalid/detail");
    }
    for (name, working) in [("browser-activity-end", false), ("browser-activity-end-working", true)] {
        let app = browser_activity_end(working);
        let log = record_view(&temp.path().join(name), SurfaceOptions::inline(), app.view_for_web(None, Instant::now(), &[]));
        save(name, log, "background-jobs");
    }
    for (name, cols) in [("browser-review-cards", 180), ("browser-review-cards-phone", 48)] {
        save(name, record_review_cards(&temp.path().join(name), review_cards(), true, cols), "collab.view.review.sent-back");
    }
    for (name, cols) in [("browser-receipts", 180), ("browser-receipts-phone", 48)] {
        save(name, record_review_cards(&temp.path().join(name), receipt_cards(), true, cols), "sh checks/long-report.sh");
    }
    let mut browser = staged("group").unwrap();
    browser.surface.browser = true;
    browser.input.set("@".into());
    save("browser-mentions", record_as(&temp.path().join("browser-mentions"), &mut browser, SurfaceOptions::inline()), "\"mark\":");
    let mut browser = staged("spend").unwrap();
    browser.surface.browser = true;
    save("browser-spend", record_as(&temp.path().join("browser-spend"), &mut browser, SurfaceOptions::inline()), "layer.spend");
    for (name, cols) in [("browser-addressed", 120), ("browser-addressed-phone", 48)] {
        let mut browser = addressed::scene();
        browser.surface.browser = true;
        browser.surface.cols = cols;
        save(name, record_as(&temp.path().join(name), &mut browser, SurfaceOptions::inline()), "The ordinary member bubble stays grey.");
    }
    for (name, cols, pending, addressed, inbox) in [
        ("browser-approval", 120, true, true, false),
        ("browser-approval-phone", 48, true, true, false),
        ("browser-approval-ordinary", 120, true, false, false),
        ("browser-approval-ordinary-phone", 48, true, false, false),
        ("browser-approval-verdict", 120, false, true, false),
        ("browser-approval-verdict-phone", 48, false, true, false),
        ("browser-approval-inbox", 120, true, true, true),
    ] {
        let mut browser = approval::browser_scene(cols, pending, addressed, inbox);
        let log = record_as(&temp.path().join(name), &mut browser, SurfaceOptions::inline());
        assert_eq!(log.contains("\"approvalPending\":true"), pending);
        save(name, log, "Check the [saved batches]");
    }
    let name = "browser-approval-multiple";
    save(name, record_as(&temp.path().join(name), &mut approval::browser_multiple(), SurfaceOptions::inline()), "Check the second plan.");
    let name = "browser-plan-window";
    let mut browser = approval::plan_panel_scene();
    browser.surface.browser = true;
    browser.note_at(2);
    save(name, record_as(&temp.path().join(name), &mut browser, SurfaceOptions::inline()), "Line 3");
    for (kind, marker) in [("waiting", "Cancel plan…"), ("back", "Whole plan"), ("cancel", "Keep plan")] {
        let name = format!("browser-plan-{kind}");
        save(&name, record_as(&temp.path().join(&name), &mut approval::browser_plan(kind), SurfaceOptions::inline()), marker);
    }
    let mut unchanged = diff::scene();
    unchanged.surface.browser = true;
    unchanged.diff.as_mut().unwrap().2.clear();
    unchanged.notes.clear();
    let name = "browser-task-diff-empty";
    save(name, record_as(&temp.path().join(name), &mut unchanged, SurfaceOptions::inline()), crate::app::empty::DIFF);
    for kind in ["command", "short", "lines", "wide", "mcp", "once"] {
        let name = format!("browser-permission-{kind}");
        let mut app = permission::scene(kind);
        app.surface.browser = true;
        save(&name, record_as(&temp.path().join(&name), &mut app, SurfaceOptions::inline()), "\"permission\":");
    }
    for kind in ["first", "single", "multi", "other", "second", "saved"] {
        let name = format!("browser-question-{kind}");
        let mut app = question::scene(kind);
        app.surface.browser = true;
        save(&name, record_as(&temp.path().join(&name), &mut app, SurfaceOptions::inline()), "dock.question");
    }
    let name = "browser-question-error";
    save(name, question::record_error(&temp.path().join(name)), "Answer each question before you send.");
    for state in ["working", "waiting", "idle"] {
        for (width, cols) in [(1440, 144), (390, 48)] {
            let name = format!("browser-member-sheet-{state}-{width}");
            let app = member_sheet::browser_scene(state, cols);
            let view = app.view_for_web(None, Instant::now(), &[]);
            save(&name, record_view(&temp.path().join(&name), SurfaceOptions::inline(), view), "collab.view.member-details");
        }
    }
    save("browser-thought", record_browser_thought(&temp.path().join("browser-thought")), "the guard");

    let mut app = staged("group").unwrap();
    app.input.clear();
    app.diff = Some((Some(1), "Review fixture".into(), vec![("demo.txt".into(), "@@ -1 +1 @@\n-old\n+new\n".into(), "+1 −1".into())], 0));
    app.session_pick = Some(crate::app::claude_sessions::tests::made_up());
    for (name, panel, marker) in [
        ("diff", Panel::Diff, "Review fixture"),
        ("branch", Panel::Branch, "layer.branch"),
        ("model", Panel::Model(0), "Model · @claude"),
        ("effort", Panel::Effort(0), "Effort · @claude"),
        ("context", Panel::Context, "layer.context"),
        ("copy", Panel::Copy, "layer.copy"),
        ("rewind", Panel::Rewind(0), "layer.rewind"),
        ("sessions", Panel::Sessions, "layer.sessions"),
        ("steps", Panel::Steps, "layer.steps"),
        ("member", Panel::Member(0), "layer.member"),
    ] {
        app.panel = Some((panel, 0));
        save(name, record(&temp.path().join(name), &mut app), marker);
    }
    let mut task_diff = diff::scene();
    task_diff.surface.browser = true;
    task_diff.note_on(5);
    save(
        "browser-task-diff",
        record_view(&temp.path().join("browser-task-diff"), SurfaceOptions::inline(), task_diff.view_for_web(None, Instant::now(), &[])),
        "collab.view.review.task",
    );
    let mut branch = diff::branch_scene();
    branch.surface.browser = true;
    save(
        "browser-branch-paths",
        record_view(&temp.path().join("browser-branch-paths"), SurfaceOptions::inline(), branch.view_for_web(None, Instant::now(), &[])),
        "collab.view.review.path",
    );
    let plan = app.entry("bob", Some(2), Kind::Post { to_me: true }, "[plan] Compare the queue".into(), "Compare the queue".into());
    app.entries[plan].post = 7;
    app.review.formal_plans.insert(7, true);
    app.open_plan(plan);
    save("plan", record(&temp.path().join("plan"), &mut app), "Compare the queue");
    app.panel = None;
    let mut signin = TerminalApp::offline(&["cedar"]);
    signin.paths.root = "/work/demo/warehouse".into();
    let (reply, _waiting) = std::sync::mpsc::channel();
    signin.agent_event(
        0,
        crate::app::AgentEvent::LoginNeeded(crate::runtime::member::sign_in::Provider::Codex, crate::runtime::member::sign_in::Need::Missing, reply),
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    terminal.draw(|frame| signin.draw(frame)).unwrap();
    ansi("sign-in-member", terminal.backend().buffer());
    save("sign-in-member", record(&temp.path().join("sign-in-member"), &mut signin), "@cedar is waiting: the ChatGPT sign-in is missing");
    app.open_sign_in(crate::runtime::member::sign_in::Provider::Codex);
    save("sign-in", record(&temp.path().join("sign-in"), &mut app), "ChatGPT");
    app.on_msg(Msg::SignInAction(crate::app::signin::Action::ApiKey));
    save("sign-in-form", record(&temp.path().join("sign-in-form"), &mut app), "\"k\":\"field\"");
    app.handle(Ev::Paste("fixture-mask-canary".into()));
    let masked = record(&temp.path().join("sign-in-masked"), &mut app);
    assert!(!masked.contains("fixture-mask-canary"));
    save("sign-in-masked", masked, "characters");
    app.sign_in = None;
    let local = tempfile::tempdir().unwrap();
    let mut endpoints = crate::app::other_endpoints::Window::new(local.path().into(), false);
    endpoints.act(crate::app::other_endpoints::Action::Add);
    app.other_endpoints = Some(endpoints);
    save("endpoint-form", record(&temp.path().join("endpoint-form"), &mut app), "layer.endpoints");
    let (url, _, server) = crate::harness::others::fake::serve(vec![crate::harness::others::fake::json_reply(200, r#"{"data":[{"id":"qwen3-coder"}]}"#)]);
    crate::harness::others::endpoint::add(local.path(), "local", &url, "fake-key".into(), &std::sync::atomic::AtomicBool::new(false)).unwrap();
    server.join().unwrap();
    app.other_endpoints = Some(crate::app::other_endpoints::Window::new(local.path().into(), false));
    save("endpoint-list", record(&temp.path().join("endpoint-list"), &mut app), "Saved endpoints");
    let mut endpoints = crate::app::other_endpoints::Window::new(local.path().into(), false);
    for _ in 0..2 {
        endpoints.act(crate::app::other_endpoints::Action::Pick(0));
    }
    app.other_endpoints = Some(endpoints);
    save("endpoint-window", record(&temp.path().join("endpoint-window"), &mut app), crate::app::other_endpoints::WINDOW_HINT);
    app.other_endpoints = None;
    let shell = 7;
    app.shells.push(shell);
    // the second question follows a password, so it says that one may be wrong
    for (scene, expected) in [("password", "Password for your command"), ("password-again", "The command asks again.")] {
        let caller = crate::platform::proc::Caller { name: "ssh".into(), root: false };
        let prompt = "ada@workshop.example's password:".into();
        let question = crate::runtime::askpass::Question { shell, caller: Some(caller), prompt, confirm: false, answer: std::sync::mpsc::channel().0 };
        app.handle(Ev::Askpass(question, "ssh ada@workshop.example uptime".into()));
        save(scene, record(&temp.path().join(scene), &mut app), expected);
        app.handle(Ev::Paste("fixture-password-canary".into()));
        assert!(!record(&temp.path().join("password-typed"), &mut app).contains("password-canary"));
        app.on_msg(Msg::AskpassAction(crate::app::askpass::Action::Send));
    }
    app.shells.clear();
    app.close_screen.confirming = true;
    save("close", record(&temp.path().join("close"), &mut app), "Closing stops");

    use crate::app::close_screen::{Outcome, Problem, Progress, Step};
    let closing = app.closing_view(None, Progress::default().step_line(0, 2), true);
    save("closing", record_view(&temp.path().join("closing"), SurfaceOptions::screen(), closing), "collab.close.pending");
    let problem = Problem::of(&[(Step::Database, Some(Outcome::Failed))], &Ok(()), Path::new("/work/demo/warehouse/.collab"));
    let closed = app.closed_view(None, problem.as_ref(), Vec::new());
    save("closed-problem", record_view(&temp.path().join("closed-problem"), SurfaceOptions::screen(), closed), "with a problem");

    let mut empty = App::offline(&[]);
    empty.surface.browser = true;
    empty.panel = Some((Panel::Members, 0));
    save(
        "empty-members",
        record_view(&temp.path().join("empty-members"), SurfaceOptions::inline(), empty.view_for_web(None, Instant::now(), &[])),
        "No members yet",
    );
    for (name, marker) in PICKERS {
        let name = format!("browser-picker-{name}");
        let view = picker_scene(&name).view_for_web(None, Instant::now(), &[]);
        save(&name, record_view(&temp.path().join(&name), SurfaceOptions::inline(), view), marker);
    }

    use crate::app::AgentEvent;
    let mut app = App::offline(&["cedar", "finch"]);
    save("welcome", record(&temp.path().join("welcome"), &mut app), "collab.tip");
    app.panel = Some((Panel::Inbox, 0));
    save("empty-inbox", record(&temp.path().join("empty-inbox"), &mut app), "Nothing for you yet");
    app.panel = None;
    app.agent_event(0, AgentEvent::Suggestion("Compare the saved reports".into()));
    app.agent_event(1, AgentEvent::Suggestion("Read the header test".into()));
    app.hub.check_start(1, "fixture");
    app.hub.check_progress(1, "fixture", Some(crate::nextest::Progress { done: 3, total: 5, failed: 1 }));
    app.agent_event(0, AgentEvent::Jobs((0..4).map(|i| (i.to_string(), format!("Check report {i}"))).collect()));
    for job in &mut app.agents[0].jobs {
        job.show_progress = true;
    }
    for id in ["read-one", "read-two"] {
        app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Read".into(), input: json!({"file_path":"demo/report.txt"}) });
        app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "header".into() });
    }
    let i = app.entry("cedar", Some(0), Kind::Info, "The example group resumed".into(), String::new());
    app.entries[i].topic = "restarted".into();
    let i = app.entry(
        "cedar",
        Some(0),
        Kind::Text,
        "A saved report is compared with the generated one.\n\nThe generator keeps every header in the same order.\n\nThe result matches the stored report."
            .into(),
        String::new(),
    );
    app.entries[i].fold = true;
    let i = app.entry("cedar", Some(0), Kind::Info, "Retry the report".into(), "The fake provider is busy".into());
    app.entries[i].topic = "failed".into();
    app.entries[i].code = Some(529);
    let i = app.entry("cedar", Some(0), Kind::Info, "Retry the report".into(), "The fake provider closed the connection".into());
    app.entries[i].topic = "failed".into();
    let i = app.entry("cedar", Some(0), Kind::Info, "The report is ready".into(), "1 tool call\nchanged report.txt".into());
    app.entries[i].topic = "receipt".into();
    let i = app.entry("cedar", Some(0), Kind::Info, "The saved report is ready to read.".into(), String::new());
    app.entries[i].topic = "recap".into();
    for row in &mut app.entries {
        row.at = "09:05".into();
    }
    save("activity", record(&temp.path().join("activity"), &mut app), "The example group resumed");

    let mut web = App::offline(&["finch"]);
    web.surface.browser = true;
    web.agent_event(0, AgentEvent::Jobs((0..11).map(|i| (i.to_string(), format!("Watch check {i}"))).collect()));
    web.set_background_open(true);
    let view = web.view_for_web(None, Instant::now(), &[]);
    save("browser-background", record_view(&temp.path().join("browser-background"), SurfaceOptions::inline(), view), screen_role!(true, "background.more"));

    use crate::runtime::member::{JobOutcome, JobResult, JobSource, NativeJob};
    web.agent_event(
        0,
        AgentEvent::NativeJobs(vec![NativeJob {
            id: "check".into(),
            label: "Check export".into(),
            source: JobSource { command: "check export.json".into(), path: "/logs/check.log".into(), session: 0, lock: None },
        }]),
    );
    web.agent_event(
        0,
        AgentEvent::JobFinished {
            id: "check".into(),
            result: JobResult::Finished { outcome: JobOutcome::Failed, exit_code: Some(3), log: "Missing header".into() },
            jobs: Vec::new(),
        },
    );
    web.surface.background.peek = Some("finch/check".into());
    let view = web.view_for_web(None, Instant::now(), &[]);
    save("browser-background-detail", record_view(&temp.path().join("browser-background-detail"), SurfaceOptions::inline(), view), "background-detail");

    use crate::runtime::member::Job;
    web.agent_event(0, AgentEvent::Jobs(vec![("serve".into(), "Serve the docs".into())]));
    let run = |id: &str, what: &str, age| Job {
        run: true,
        show_progress: true,
        since: Instant::now() - Duration::from_secs(age),
        ..Job::new(id.into(), what.into())
    };
    web.agents[0].runs = vec![run("run-1", "cargo nextest run", 81), run("run-2", "gh run 5", 34)];
    let ci = "\nJOBS\n✓ Build in 1m21s (ID 1)\n* Test on macOS (ID 2)\n* Test on Windows (ID 3)\n\n";
    web.watched.insert("finch/run-2".into(), crate::app::ci::read_watch_tail(ci));
    for (name, peek) in [("browser-runs", None), ("browser-run-detail", Some("finch/run-1")), ("browser-run-ci", Some("finch/run-2"))] {
        web.surface.background.peek = peek.map(str::to_owned);
        let view = web.view_for_web(None, Instant::now(), &[]);
        save(name, record_view(&temp.path().join(name), SurfaceOptions::inline(), view), "\"runs\":2");
    }

    let patch = "diff --git a/demo.txt b/demo.txt\n--- a/demo.txt\n+++ b/demo.txt\n@@ -1 +1 @@\n-old\n+new\n";
    let i = app.entry("cedar", Some(0), Kind::Tool(ToolState::Ok), "Bash git diff".into(), format!("{{}}\n\n── result ──\n{patch}"));
    app.entries[i].diffs = crate::app::gitdiff::read(patch);
    app.entries[i].at = "09:05".into();
    app.entries[i].fold = false;
    app.filter = Filter::Agent(0);
    app.input.set("Read the header".into());
    app.input.select_all();
    app.agents[0].model = Some("openai/fixture".into());
    app.agents[0].effort = Some("high".into());
    save("member-work", record(&temp.path().join("member-work"), &mut app), "Viewing @cedar");

    // a full dock: four checks, two of them with a test count, a long task
    // in work, eleven members and a suggestion in the empty composer
    let names = ["claude", "maple", "lark", "fir", "cobalt", "oak1", "oak2", "oak3", "oak4", "moss", "aspen"];
    let mut app = App::offline(&names);
    let ago = |s| Some(Instant::now() - Duration::from_secs(s));
    app.entry("maple", Some(1), Kind::Text, "Palet ayrı görevde bitiyor.".into(), String::new());
    app.agent_event(1, AgentEvent::Suggestion("@maple Palet main'e girince haber ver".into()));
    for (n, a) in app.agents.iter_mut().enumerate() {
        (a.context, a.window) = (26_000 + n as u64 * 9_000, 200_000);
        a.model = Some(["claude-opus-5-5", "claude-fable-5-2", "gpt-6.2-sol"][n % 3].into());
        if n % 4 == 1 {
            (a.status, a.since) = (Status::Working, ago(81));
        } else if n % 4 == 2 {
            // done with a turn: its card in success tone
            (a.status, a.since) = (Status::Idle, ago(240));
        }
    }
    for (id, progress) in [(2066, Some((2065, 2074))), (2080, None), (2083, Some((40, 41))), (2075, None)] {
        app.hub.check_start(id, "fixture");
        app.hub.check_progress(id, "fixture", progress.map(|(done, total)| crate::nextest::Progress { done, total, failed: 0 }));
    }
    let title = "Canlı web sayfasında mesajlardaki görseller yüklenmiyor: sayfa kuralı (CSP) data: adreslerini reddediyor (from #26771)";
    let mut body = String::new();
    let task = app.hub.add_task(title, "maple", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    app.hub.write(|s| s.claim(task, "moss", &mut body)).unwrap();
    app.hub.add_task("Web alt bölüm yerleşimi", "maple", None, &[], i64::MAX, &mut body).unwrap();
    for row in &mut app.entries {
        row.at = "09:05".into();
    }
    let dock = record_as(&temp.path().join("dock"), &mut app, SurfaceOptions::inline().role("omp.session"));
    // The dock fixture keeps the stylesheet it was recorded with. Compare the scene, not the shared sheet.
    // The times since each check started differ by run.
    let ageless = |log: &str| {
        let scene = log.lines().filter(|line| !line.contains("\"verb\":\"s\"")).collect::<Vec<_>>().join("\n");
        let mut parts = scene.split("\"age\":");
        let mut out = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            out.push_str("\"age\":0");
            out.push_str(part.trim_start_matches(|c: char| c.is_ascii_digit()));
        }
        out
    };
    // Keep replaying the old wire ID and the dock from before Tern had a Tasks segment.
    let recorded = include_str!("../../../../web/fixtures/dock.jsonl")
        .replace(r#""id":"dock.line.bar.extras.spend","k":"seg","p":{"text":"spend""#, r#""id":"dock.line.bar.extras.spend","k":"seg","p":{"text":"usage""#);
    let tasks = r#",{"id":"dock.line.bar.extras.tasks","k":"seg","p":{"text":"Tasks · 2","key":"tasks","icon":"list-checks","title":"Tasks  Ctrl+T","actions":{"click":"click"}}}"#;
    assert!(dock.contains(tasks), "the new dock shows two tasks");
    let same = ageless(&dock.replacen(tasks, "", 1)) == ageless(&recorded);
    save("dock", dock, "omp.hud.activity");
    assert!(same, "web/fixtures/dock.jsonl is not this dock: copy a fresh export over it");

    assert!(inventory.kinds.contains_key("el"), "Spend member filters use el");
    let unrecorded = super::super::web_registry::check_corpus(&inventory.kinds, &inventory.props, &inventory.roles);
    if let Some(dir) = export {
        let mut report = serde_json::to_value(inventory).unwrap();
        report["unrecorded"] = unrecorded;
        std::fs::write(dir.join("inventory.json"), serde_json::to_string_pretty(&report).unwrap()).unwrap();
    }
}
