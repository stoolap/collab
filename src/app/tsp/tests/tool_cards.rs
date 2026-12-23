use super::*;

/// A finished call that writes a new file shows its lines as added lines,
/// numbered from 1, whichever harness made it (2361).
#[test]
fn a_new_files_lines_are_added_lines_in_every_harness() {
    use serde_json::json;
    let mut app = App::offline(&["c", "o", "a"]);
    app.agents[1].harness = crate::harness::Kind::OpenAi;
    app.agents[2].harness = crate::harness::Kind::Antigravity;
    let (n, i) = crate::harness::native::patch::shown("*** Begin Patch\n*** Add File: o.rs\n+one\n+two\n*** End Patch", std::path::Path::new(""));
    for (m, id, name, input) in [
        (0, "c", "Write".to_owned(), json!({"file_path":"c.rs","content":"one\ntwo"})),
        (1, "o", n, i),
        (2, "a", "write_file".to_owned(), json!({"Path":"a.rs","Content":"one\ntwo"})),
    ] {
        app.agent_event(m, AgentEvent::ToolUse { id: id.into(), name, input });
        app.agent_event(m, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() });
    }
    let view = app.view();
    let tools: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").collect();
    assert_eq!(tools.len(), 3);
    for (tool, path) in tools.into_iter().zip(["c.rs", "o.rs", "a.rs"]) {
        assert_eq!(tool.props()["meta"], json!(["+2"]), "{path}");
        let diff = tool.child_nodes().iter().find(|n| n.kind() == "diff").unwrap_or_else(|| panic!("{path}: no diff"));
        assert_eq!(diff.props()["path"], path);
        assert_eq!(diff.props()["hunks"], json!([{ "oldStart": 1, "newStart": 1, "lines": ["+one", "+two"] }]), "{path}");
    }
}

#[test]
fn a_subagents_steps_are_in_its_sheet_not_the_stream() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let step = |app: &mut App, event: AgentEvent| app.agent_event(0, AgentEvent::Step { parent: "t1".into(), event: Box::new(event) });
    let input = serde_json::json!({ "description": "Find the parser", "subagent_type": "Explore", "prompt": "Where is usage parsed?" });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    let file = app.paths.root.join("a.txt");
    step(&mut app, AgentEvent::ToolUse { id: "r1".into(), name: "Read".into(), input: serde_json::json!({ "file_path": file }) });
    step(&mut app, AgentEvent::ToolResult { id: "r1".into(), is_error: false, text: "1\thello".into() });
    step(&mut app, AgentEvent::Text("It is in tui.rs.".into()));
    // none in the stream, nor the member's doing
    let shown: Vec<_> = app.entries.iter().filter(|e| app.visible(e)).map(|e| e.text.clone()).collect();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(app.agents[0].doing.as_deref().is_some_and(|d| !d.contains("a.txt")));
    // its call ended, its card running on
    assert!(!app.tools.contains_key("r1") && app.tools.contains_key("t1"));
    let view = app.view();
    let s: String = view.regions()[0].unwrap().child_nodes().iter().map(|n| n.to_json().to_string()).collect();
    assert!(s.contains(r#""2 steps""#), "{s}");
    // its card's button opens them, and again closes them
    app.open("alice/t1");
    assert!(app.panel == Some((Panel::Steps, 0)));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["@alice · Explore · Find the parser", r#""target":"a.txt""#, "1\\thello", "It is in tui.rs."] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    app.open("alice/t1");
    assert!(app.panel.is_none());
    // one with no steps opens its member, as before
    app.open("alice/t9");
    assert!(matches!(app.panel, Some((Panel::Member(0), _))));
    let member = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
    assert_eq!(keyed(&member, "stream")["p"]["gap"], "sm");
    // a step whose result never came ends with its call, not another's
    step(&mut app, AgentEvent::ToolUse { id: "r2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "sleep 99" }) });
    app.agent_event(0, AgentEvent::ToolUse { id: "x1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
    app.agent_event(0, AgentEvent::ToolResult { id: "x1".into(), is_error: false, text: "a.txt".into() });
    assert!(app.tools.contains_key("r2"));
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "It is in tui.rs.".into() });
    assert_eq!(app.tools.len(), 1);
    let r2 = &app.entries[app.tools["r2"]];
    assert!(r2.kind == Kind::Tool(ToolState::Interrupted) && r2.took.is_some());
}

#[test]
fn tool_cards_keep_their_fold_state_when_a_step_ends_or_starts() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["alice", "bob"]);
    let edit = |app: &mut App, who: usize, id: &str| {
        let input = serde_json::json!({ "file_path": format!("/x/{id}.rs"), "old_string": "a", "new_string": "b\nc" });
        app.agent_event(who, AgentEvent::ToolUse { id: id.into(), name: "Edit".into(), input });
        app.agent_event(who, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() });
    };
    edit(&mut app, 0, "1");
    edit(&mut app, 0, "2");
    edit(&mut app, 1, "3");
    edit(&mut app, 0, "4");
    app.agent_event(0, AgentEvent::ToolUse { id: "5".into(), name: "Bash".into(), input: serde_json::json!({ "command": "sleep 9" }) });
    let cards = |app: &App| {
        let view = app.view();
        let nodes = view.regions()[0].unwrap().child_nodes();
        assert!(nodes.iter().all(|n| n.kind() != "section"));
        nodes.iter().filter(|n| n.kind() == "tool").map(|n| n.props().clone()).collect::<Vec<_>>()
    };
    let running = cards(&app);
    assert_eq!(running.len(), 5);
    assert_eq!(running[2]["title"], "@bob · Edit");
    assert_eq!(running[2]["meta"][0], "+2 −1");
    assert_eq!(running[4]["collapsed"], true);
    let same_folds = |after: &[serde_json::Map<String, serde_json::Value>]| {
        assert!(after.len() >= running.len());
        for (old, new) in running.iter().zip(after) {
            assert_eq!(old["key"], new["key"]);
            assert_eq!(old.get("collapsed"), new.get("collapsed"));
        }
    };
    app.agent_event(0, AgentEvent::ToolResult { id: "5".into(), is_error: false, text: "ok".into() });
    let done = cards(&app);
    assert_eq!(done.len(), 5);
    same_folds(&done);
    app.agent_event(
        0,
        AgentEvent::ToolUse { id: "6".into(), name: "Edit".into(), input: serde_json::json!({ "file_path": "/x/6.rs", "old_string": "a", "new_string": "b" }) },
    );
    let next = cards(&app);
    assert_eq!(next.len(), 6);
    same_folds(&next);
}

// Run the exact test in a Tern pane with Fold work enabled. No member starts.
#[test]
#[ignore]
fn tool_cards_shot() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.entry("robin", None, Kind::Mine, "Check both files.".into(), String::new());
    for i in 0..4 {
        let name = format!("change{i}");
        let input = serde_json::json!({ "file_path": format!("src/check{i}.rs"), "old_string": "let limit = 3;", "new_string": "let limit = 4;" });
        app.agent_event(i / 2, AgentEvent::ToolUse { id: name.clone(), name: "Edit".into(), input });
        app.agent_event(i / 2, AgentEvent::ToolResult { id: name, is_error: false, text: "ok".into() });
    }
    app.agent_event(0, AgentEvent::Text("The first two files are ready.".into()));
    app.agents[1].status = Status::Working;
    app.agent_event(1, AgentEvent::ToolUse { id: "check".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo test --lib" }) });
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Tool cards").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    session.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(8));
    app.agent_event(1, AgentEvent::ToolResult { id: "check".into(), is_error: false, text: "test result: ok".into() });
    app.agents[1].status = Status::Idle;
    app.agent_event(1, AgentEvent::Text("The checks passed.".into()));
    session.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(8));
}

#[test]
fn a_background_subagent_runs_on_its_call_until_its_report() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let card = |app: &App| {
        let view = app.view();
        view.regions()[0].unwrap().child_nodes().iter().find(|n| n.kind() == "tool" && n.props()["title"] == "Agent").expect("the Agent card").props().clone()
    };
    let input = serde_json::json!({ "description": "Read a file", "subagent_type": "general-purpose", "prompt": "Read a.txt", "run_in_background": true });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    let launched = "Async agent launched successfully.\nagentId: a1\nThe agent is working in the background.".to_owned();
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: launched });
    // a later call leaves it apart, running
    app.agent_event(0, AgentEvent::ToolUse { id: "t2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
    app.agent_event(0, AgentEvent::SubAgent { id: "t1".into(), doing: "Reading a.txt".into(), last: "Read".into(), calls: 2 });
    let p = card(&app);
    assert_eq!((p["status"].as_str(), p["target"].as_str()), (Some("running"), Some("Read a file")));
    assert_eq!(p["meta"], serde_json::json!(["@alice", "general-purpose"]));
    assert_eq!(p["note"], "Reading a.txt · Read · 2 tool calls");
    // its card's Stop: stop_task with the id its launch named, to a
    // member whose process here is gone
    assert_eq!(app.entries[app.tools["t1"]].bg.as_deref(), Some("a1"));
    app.stop("alice/t1".into());
    assert!(app.entries.last().unwrap().text.contains("could not stop @alice's Read a file: not running"));
    // its report ends it, its first line on the head, the whole in the card
    app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: false, report: "\nIt holds hello.\nNothing else.".into() });
    let p = card(&app);
    assert_eq!((p["status"].as_str(), p["note"].as_str()), (Some("done"), Some("It holds hello.")));
    assert!(!app.tools.contains_key("t1"));
    // another's report, or one for a call that ended, is nobody's
    app.agent_event(0, AgentEvent::SubAgentDone { id: "t1".into(), is_error: true, report: "again".into() });
    app.agent_event(0, AgentEvent::SubAgentDone { id: "t2".into(), is_error: true, report: "a shell".into() });
    assert_eq!(card(&app)["status"], "done");
    assert!(app.tools.contains_key("t2"));
    // The process ends before a subagent reports: its result is unknown.
    let input = serde_json::json!({ "description": "Look again", "subagent_type": "Explore" });
    app.agent_event(0, AgentEvent::ToolUse { id: "t3".into(), name: "Agent".into(), input });
    app.agent_event(0, AgentEvent::ToolResult { id: "t3".into(), is_error: false, text: "Async agent launched successfully.".into() });
    app.agent_event(0, AgentEvent::Exited);
    assert!(app.subs().next().is_none());
    assert!(app.entries[app.tools["t3"]].kind == Kind::Tool(ToolState::Interrupted));
}

#[test]
fn native_tool_cards_and_folded_words_show_on_the_screen() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let call = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
    app.agent_event(0, call("1", "ls"));
    app.agent_event(0, call("2", "git status"));
    app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: false, text: "On branch main".into() });
    app.agent_event(0, call("3", "cargo build"));
    app.entry("alice", Some(0), Kind::Text, "Posted the plan.\nThe next two lines are details.\nNothing else.".into(), String::new());
    let folded = app.entries.len() - 1;
    app.entries[folded].fold = true;
    app.entry("alice", Some(0), Kind::Text, "And one more thing.".into(), String::new());
    let edit = serde_json::json!({ "file_path": "/x/src/a.rs", "old_string": "a", "new_string": "b\nc" });
    app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "Edit".into(), input: edit });
    let view = app.view();
    let main = view.regions()[0].unwrap();
    let nodes = main.child_nodes();
    let tools: Vec<_> = nodes.iter().filter(|n| n.kind() == "tool").collect();
    assert_eq!(tools.len(), 4);
    let targets: Vec<&str> = tools[..3].iter().map(|n| n.props()["target"].as_str().unwrap()).collect();
    assert_eq!(targets, ["ls", "git status", "cargo build"]);
    let out = tools[1].child_nodes().iter().find(|c| c.props()["key"] == "out").expect("git status's output");
    assert_eq!(out.props()["text"], "On branch main");
    assert!(tools[1].props()["took"].is_u64() && tools[2].props()["age"].is_u64());
    assert!(tools[3].props()["at"].is_u64() && tools[3].props()["age"].is_u64() && tools[3].props().get("took").is_none());
    let long = format!("{}\n\n── result ──\n{}", "{}", "line\n".repeat(2000));
    assert!(output(&long).len() <= OUTPUT && output(&long).starts_with("line"));
    // an edit: a path, and its size
    let edit = tools[3];
    assert_eq!(edit.props()["targetKind"], "path");
    assert_eq!(edit.props()["meta"], serde_json::json!(["@alice", "+2 −1"]));
    // folded words: a collapsed card that names its member and time in its
    // head, with no avatar, name or time over it; its first lines in the body
    let msg = nodes.iter().find(|n| n.kind() == "message").unwrap();
    assert!(msg.props().get("author").is_none() && msg.props().get("time").is_none());
    let [card] = msg.child_nodes() else { panic!("the card alone: {:?}", msg.child_nodes()) };
    assert_eq!(card.kind(), "card");
    assert_eq!(card.props()["collapsed"], true);
    assert_eq!(card.props()["head"], serde_json::json!([{ "t": "@alice", "s": "strong" }]));
    assert_eq!(card.props()["meta"], format!("Closing note · {}", app.surface.clock(&app.entries[folded].at)));
    assert_eq!(card.props()["preview"]["lines"], 2);
    // the words after it, by the same member, head their own message: the
    // card has no head of a message for them to continue
    let said: Vec<&Node<Msg>> = nodes.iter().filter(|n| n.kind() == "message").collect();
    assert_eq!(said[1].props()["author"], "@alice");
    assert_eq!(said[1].props()["continued"], false);
    assert!(said[1].props().get("avatar").is_some() || said[1].child_nodes().iter().any(|n| n.kind() == "avatar"));
}

#[test]
fn a_tool_card_is_folded_so_a_long_command_is_one_line() {
    let mut app = app();
    // running, nothing in it yet: folded all the same
    let run = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Bash cd /a; git show x | grep -n key; cargo test".into(), String::new());
    // an edit's head is one line too: the person opens its diff
    let edit = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Edit src/lib.rs".into(), String::new());
    app.entries[edit].diff = vec![(Mark::Del, "a".into()), (Mark::Add, "b".into())];
    let card = |i: usize| app.node(i, false, false).to_json();
    let folded = (&serde_json::json!(true), &serde_json::json!(true));
    assert_eq!((&card(run)["p"]["collapsible"], &card(run)["p"]["collapsed"]), folded);
    assert_eq!((&card(edit)["p"]["collapsible"], &card(edit)["p"]["collapsed"]), folded);
}

#[test]
fn recorded_multi_file_patch_keeps_legacy_diff_and_reads_back_every_file() {
    use crate::runtime::member::{RecordedFile, RecordedHunk, RecordedPatch};

    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let event =
        |id: &str, path: &str| AgentEvent::ToolUse { id: id.into(), name: "Write".into(), input: serde_json::json!({"file_path": path, "content": "one\n"}) };
    let result = |id: &str| AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() };
    app.agent_event(0, event("old", "old.txt"));
    app.agent_event(0, result("old"));
    app.agent_event(0, event("patch", "one.txt"));
    let file = |path: &str, lines: &[&str]| {
        RecordedFile::new(path.into(), vec![RecordedHunk { old_start: 1, new_start: 1, lines: lines.iter().map(|l| (*l).to_owned()).collect() }])
    };
    let mut moved = RecordedFile::new("moved.txt".into(), vec![]);
    moved.from = Some("before.txt".into());
    app.agent_event(
        0,
        AgentEvent::PatchRecorded {
            id: "patch".into(),
            patch: RecordedPatch { files: vec![file("one.txt", &["+one"]), file("two.txt", &["-old", "+two"]), moved], uncertain: false },
        },
    );
    app.agent_event(0, result("patch"));

    let assert_card = |app: &App| {
        let ix = app.entries.iter().position(|e| e.text.starts_with("Write one.txt")).unwrap();
        let view = app.transcript_node(ix, false, false, false);
        assert_eq!(view.props()["meta"], serde_json::json!(["@alice", "+2 −1"]));
        let files = view.child_nodes().iter().find(|n| n.props()["key"] == "patch").unwrap();
        let diffs: Vec<_> = files.child_nodes().iter().map(|n| &n.child_nodes()[1].props()["path"]).collect();
        assert_eq!(diffs, [&serde_json::json!("one.txt"), &serde_json::json!("two.txt"), &serde_json::json!("moved.txt")]);
        assert_eq!(files.child_nodes()[1].child_nodes()[1].props()["text"], "@@ -1,1 +1,1 @@\n-old\n+two\n");
        assert_eq!(files.child_nodes()[2].child_nodes()[0].props()["text"], "before.txt → moved.txt");
        assert_eq!(files.child_nodes()[2].child_nodes()[1].props()["text"], "rename from before.txt\nrename to moved.txt\n");
    };
    assert_card(&app);
    app.keep().unwrap();
    let disk = std::fs::read_to_string(dir.path().join(super::super::super::STREAM_FILE)).unwrap();
    let lines: Vec<serde_json::Value> = disk.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let old = lines.iter().find(|l| l["text"].as_str().is_some_and(|s| s.starts_with("Write old.txt"))).unwrap();
    assert!(old.get("patch").is_none());
    // An old reader gets the same first file and ignores the added field.
    #[derive(serde::Deserialize)]
    struct Legacy {
        diff: Vec<(Mark, String)>,
    }
    let new = lines.iter().find(|l| l.get("patch").is_some()).unwrap();
    let legacy: Legacy = serde_json::from_value(new.clone()).unwrap();
    assert_eq!(legacy.diff, [(Mark::At, "@@ line 1".into()), (Mark::Add, "one".into())]);
    let mut reopened = App::offline(&["alice"]);
    reopened.paths.data = dir.path().to_path_buf();
    assert!(reopened.restore());
    assert!(reopened.entries.iter().any(|e| e.text.starts_with("Write old.txt") && e.patch.is_none() && !e.diff.is_empty()));
    assert_card(&reopened);
}

#[test]
fn refused_native_patches_keep_the_owner_not_the_proposed_count() {
    use crate::harness::native::patch::shown;
    use crate::runtime::member::{RecordedFile, RecordedHunk, RecordedPatch};

    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["luna", "sol"]);
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.paths.data = dir.path().to_path_buf();
    let why = "apply_patch refused: the file changed before the patch ran.";
    let confirmed = RecordedFile::new("confirmed.txt".into(), vec![RecordedHunk { old_start: 1, new_start: 1, lines: vec!["+one".into()] }]);
    for (member, path, record, result) in [
        (0, "old.txt", None, why),
        (0, "denied.txt", Some(RecordedPatch::default()), "Denied"),
        (0, "uncertain.txt", Some(RecordedPatch { files: vec![], uncertain: true }), why),
        (0, "confirmed.txt", Some(RecordedPatch { files: vec![confirmed], uncertain: true }), why),
        (1, "other.txt", None, why),
    ] {
        let patch = format!("*** Begin Patch\n*** Add File: {path}\n+one\n*** End Patch");
        let (name, input) = shown(&patch, std::path::Path::new(""));
        app.agent_event(member, AgentEvent::ToolUse { id: "patch".into(), name, input });
        let ix = app.tools["patch"];
        assert_eq!(app.transcript_node(ix, false, false, true).props()["meta"], serde_json::json!(["+1"]));
        if let Some(patch) = record {
            app.agent_event(member, AgentEvent::PatchRecorded { id: "patch".into(), patch });
        }
        app.agent_event(member, AgentEvent::ToolResult { id: "patch".into(), is_error: true, text: result.into() });
    }
    let cards = |app: &App| {
        for (ix, e) in app.entries.iter().enumerate().filter(|(_, e)| matches!(e.kind, Kind::Tool(_))) {
            let other = e.text.starts_with("Write other.txt");
            let confirmed = e.text.starts_with("Write confirmed.txt");
            let uncertain = confirmed || e.text.starts_with("Write uncertain.txt");
            for named in [false, true] {
                let card = app.transcript_node(ix, false, false, named);
                assert_eq!(card.props()["title"], if named { format!("@{} · Write", e.who) } else { "Write".into() });
                let mut meta = Vec::new();
                if !named {
                    meta.push(format!("@{}", e.who));
                }
                if confirmed || other {
                    meta.push("+1".into());
                }
                assert_eq!(card.props()["meta"], serde_json::json!(meta), "{}", e.text);
                assert_eq!(card.props().get("note").is_some(), other);
                let body = card.to_json()["c"].to_string();
                assert_eq!(body.contains("\"k\":\"diff\""), confirmed || other, "{body}");
                assert_eq!(body.contains("Some file changes could not be verified."), uncertain);
                if !other {
                    assert!(body.contains(if e.text.starts_with("Write denied.txt") { "Denied" } else { why }));
                }
            }
        }
    };
    cards(&app);
    app.keep().unwrap();
    let mut reopened = App::offline(&["luna", "sol"]);
    reopened.agents[0].harness = crate::harness::Kind::OpenAi;
    reopened.paths.data = dir.path().to_path_buf();
    assert!(reopened.restore());
    assert!(reopened.entries.iter().find(|e| e.text.starts_with("Write old.txt")).unwrap().patch.is_none());
    let denied = reopened.entries.iter().find(|e| e.text.starts_with("Write denied.txt")).unwrap();
    assert!(denied.patch.as_ref().is_some_and(|p| p.files.is_empty() && !p.uncertain));
    assert!(!denied.diff.is_empty(), "legacy readers retain the first file's proposed diff");
    cards(&reopened);
}

#[test]
fn an_edit_is_a_numbered_diff_and_a_long_one_folds() {
    let s = |m: Mark, l: &str| (m, l.to_owned());
    // two lines of context before line 5, the change, one after
    let d = vec![s(Mark::At, "@@ line 5"), s(Mark::Same, "a"), s(Mark::Same, "b"), s(Mark::Del, "c"), s(Mark::Add, "C"), s(Mark::Same, "d")];
    let h = diff_hunks(&d);
    assert_eq!(h.len(), 1);
    assert_eq!((h[0].old_start, h[0].new_start), (Some(3), Some(3)));
    assert_eq!(h[0].lines, [" a", " b", "-c", "+C", " d"]);
    // a MultiEdit's second hunk: on its new side past the 2 lines the first added
    let multi = vec![s(Mark::At, "@@ line 2"), s(Mark::Add, "x"), s(Mark::Add, "y"), s(Mark::At, "@@ line 9"), s(Mark::Del, "z")];
    let h = diff_hunks(&multi);
    assert_eq!(h.iter().map(|h| (h.old_start, h.new_start)).collect::<Vec<_>>(), [(Some(2), Some(2)), (Some(9), Some(11))]);
    // a change not found in its file: one hunk, unnumbered
    let h = diff_hunks(&[s(Mark::Add, "x")]);
    assert_eq!((h.len(), h[0].old_start, h[0].lines.clone()), (1, None, vec!["+x".to_owned()]));
    let mut app = app();
    let edit = app.entry("ann", Some(0), Kind::Tool(ToolState::Ok), "Edit src/lib.rs".into(), String::new());
    app.entries[edit].diff = d;
    let c = app.node(edit, false, false).to_json();
    let diff = c["c"].as_array().unwrap().iter().find(|n| n["k"] == "diff").expect("a diff");
    assert_eq!((&diff["p"]["path"], &diff["p"]["hunks"][0]["oldStart"]), (&serde_json::json!("src/lib.rs"), &serde_json::json!(3)));
    // the head names the line the change starts at
    assert_eq!(c["p"]["target"], "src/lib.rs:5");
    // its head is laid out as Tern lays out a tool's (1692)
    assert!(!SHEET.contains(".sf-tool-head"));
    // short or long, its head is one line: the person opens the diff
    for len in [1, 30] {
        app.entries[edit].diff = (0..len).map(|n| s(Mark::Add, &n.to_string())).collect();
        let c = app.node(edit, false, false).to_json();
        assert!(c["p"]["collapsed"] == serde_json::json!(true) && c["p"].get("preview").is_none(), "{len}: {c}");
    }
}

#[test]
fn an_old_call_carries_its_output_once_opened() {
    let mut app = app();
    let call = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash ls".into(), "{}\n\n── result ──\nCargo.toml".into());
    let has_out = |app: &App| app.node(call, false, false).to_json().to_string().contains("Cargo.toml");
    assert!(has_out(&app));
    // past the last WITH_OUTPUT entries the frame does not copy it
    for n in 0..WITH_OUTPUT {
        app.entry("bob", None, Kind::Text, n.to_string(), String::new());
    }
    assert!(!has_out(&app));
    // tern says it opened: it is there from then on
    let card = format!("{:?}", app.node(call, false, false));
    assert!(card.contains(r#"Event("toggle")"#), "{card}");
    app.opened.push(call);
    assert!(has_out(&app));
}

#[test]
fn a_todo_list_shows_as_a_checklist() {
    use crate::runtime::member::AgentEvent;
    let mut app = app();
    let todos = serde_json::json!({ "todos": [
        { "content": "Read the code", "activeForm": "Reading the code", "status": "completed" },
        { "content": "Run the tests", "activeForm": "Running the tests", "status": "in_progress" },
        { "content": "Commit", "activeForm": "Committing", "status": "pending" },
    ]});
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "TodoWrite".into(), input: todos });
    app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: false, text: "Todos have been modified successfully".into() });
    let n = app.entries.len() - 1;
    // out of the run: the call before stays, the plan is not hidden by the next
    app.agent_event(0, AgentEvent::ToolUse { id: "3".into(), name: "Bash".into(), input: serde_json::json!({ "command": "cargo test" }) });
    assert!(!app.entries[n].hidden && app.entries[n].run == 0);
    let c = app.node(n, false, false).to_json();
    assert_eq!((&c["p"]["target"], &c["p"]["note"]), (&serde_json::json!("Running the tests"), &serde_json::json!("1/3 done")));
    let list = c["c"].as_array().unwrap().iter().find(|k| k["k"] == "checklist").unwrap();
    let status: Vec<_> = list["p"]["phases"][0]["items"].as_array().unwrap().iter().map(|i| i["status"].as_str().unwrap()).collect();
    assert_eq!(status, ["done", "active", "pending"]);
    // its result's words are not shown
    assert!(!c.to_string().contains("modified successfully"));
    // the plan written again: the latest shows, the earlier one hides
    let again = serde_json::json!({ "todos": [{ "content": "Commit", "activeForm": "Committing", "status": "in_progress" }] });
    app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "TodoWrite".into(), input: again });
    let last = app.entries.len() - 1;
    assert!(app.entries[n].hidden && !app.entries[last].hidden);
    // the member's tray card says where it is in it
    assert_eq!(app.agents[0].plan.as_deref(), Some("0/1 · Committing"));
    app.agents[0].status = Status::Working;
    assert!(tray_card(&app.agents[0], None, "").to_json().to_string().contains("0/1 · Committing"));
    // idle, its plan left open says nothing: it is not at work on it
    app.agents[0].status = Status::Idle;
    assert!(!tray_card(&app.agents[0], None, "").to_json().to_string().contains("Committing"));
    // another member's plan leaves this one's be
    let theirs = serde_json::json!({ "todos": [{ "content": "Review", "activeForm": "Reviewing", "status": "in_progress" }] });
    app.spawn("bob");
    app.agent_event(1, AgentEvent::ToolUse { id: "5".into(), name: "TodoWrite".into(), input: theirs });
    assert!(!app.entries[last].hidden);
}

#[test]
fn tool_icons_keep_provider_and_collab_calls_distinct() {
    use crate::app::AgentEvent;
    use serde_json::{Value, json};

    let mut app = App::offline(&["alice"]);
    app.agents[0].status = Status::Working;
    for (tool, input, name, intent) in [
        ("WebFetch", json!({"url":"https://example.test/docs"}), "web", "https://example.test/docs"),
        ("Agent", json!({"description":"Inspect tests"}), "task", "Inspect tests"),
        ("Task", json!({"description":"Inspect tests"}), "task", "Inspect tests"),
        ("TodoWrite", json!({"todos":[]}), "todo", ""),
        ("list_directory", Value::Null, "ls", ""),
        ("Skill", json!({}), "skill", ""),
        ("view_image", json!({"file_path":"outside.png"}), "image", "outside.png"),
        ("mcp__collab__claim", json!({"id":7}), "collab", "Claim task 7"),
        ("mcp__collab__done", json!({"id":7,"note":"tests passed"}), "collab", "Finish task 7: tests passed"),
        ("mcp__collab__review", json!({"id":7,"note":"add coverage"}), "collab", "Send back task 7: add coverage"),
        ("mcp__collab__task", json!({"title":"Inspect tests"}), "collab", "Add task: Inspect tests"),
        ("mcp__collab__query", json!({"sql":"SELECT 1"}), "collab", "Search group history: SELECT 1"),
        ("tools · web", Value::Null, "tools", "· web null"),
        ("web · task", Value::Null, "mcp", "web · task null"),
        ("read · read", Value::Null, "mcp", "read · read null"),
        ("mcp__collab__tools__web", json!({}), "use", "collab tool"),
    ] {
        app.agent_event(0, AgentEvent::ToolUse { id: tool.into(), name: tool.into(), input });
        let tool_row = app.agent_row(&app.agents[0], "");
        assert_eq!(tool_row.props()["tool"], json!({"name": name,"intent": intent}), "{tool}");
        if let Some(&i) = app.tools.get(tool) {
            let live = app.transcript_node(i, false, false, true);
            assert_eq!(live.props()["name"], name, "{tool}");
            assert!(!live.props().contains_key("access"), "{tool}");
            // A saved stream has only the display line, not the event identity.
            if tool != "view_image" {
                app.entries[i].tool_style = None;
                let replayed = app.transcript_node(i, false, false, true);
                assert_eq!(replayed.props()["name"], live.props()["name"], "{tool}");
            }
        }
        app.agent_event(0, AgentEvent::ToolResult { id: tool.into(), is_error: false, text: "fixture result".into() });
    }
}

#[test]
fn antigravity_collab_tool_icons_survive_a_stream_restart() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let cases = [
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"read","Arguments":{}}), "read", "collab", false),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"task","Arguments":{}}), "task", "collab", false),
        ("call_mcp_tool", json!({"ServerName":"collab","ToolName":"move_lines","Arguments":{}}), "move_lines", "collab", true),
        ("call_mcp_tool", json!({"ServerName":"outside","ToolName":"task","Arguments":{}}), "call_mcp_tool outside task", "call_mcp_tool", false),
        ("Read", json!({"file_path":"notes.md"}), "Read notes.md", "read", false),
        ("Task", json!({"description":"Inspect tests"}), "Task Inspect tests", "task", false),
    ];
    let check = |app: &App, i, heading: &str, name: &str, writes| {
        let node = app.transcript_node(i, false, false, true);
        assert_eq!(node.props()["name"], name, "{heading}");
        assert_eq!(node.props().get("access").and_then(serde_json::Value::as_str), if writes { Some("write") } else { None }, "{heading}");
    };
    for (tool, input, heading, name, writes) in &cases {
        app.agent_event(0, AgentEvent::ToolUse { id: (*heading).into(), name: (*tool).into(), input: input.clone() });
        let i = app.tools[*heading];
        app.agent_event(0, AgentEvent::ToolResult { id: (*heading).into(), is_error: false, text: "fixture result".into() });
        assert_eq!(app.entries[i].text, *heading);
        check(&app, i, heading, name, *writes);
    }
    app.keep().unwrap();

    let mut resumed = App::offline(&["alice"]);
    resumed.paths.data = dir.path().to_path_buf();
    assert!(resumed.restore());
    for (_, _, heading, name, writes) in cases {
        let i = resumed.entries.iter().position(|e| e.text == heading).unwrap();
        check(&resumed, i, heading, name, writes);
    }
}
fn file_call(app: &mut App, member: usize, id: &str, name: &str, input: Value) {
    app.agent_event(member, AgentEvent::ToolUse { id: id.into(), name: name.into(), input });
}

#[test]
fn tern_groups_file_reads_by_member_and_merges_ranges() {
    use serde_json::json;

    let mut app = App::offline(&["ann", "bob"]);
    file_call(&mut app, 0, "r1", "Read", json!({"file_path":"src/parser.rs","offset":1,"limit":12}));
    let view = app.view();
    let first = view.regions()[0].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
    assert!(first.props()["title"].as_str().unwrap().ends_with("Read"));
    assert_eq!(first.props()["target"], "src/parser.rs:1-12");
    let key = first.props()["key"].clone();

    file_call(&mut app, 1, "bob", "Read", json!({"file_path":"bob.rs"}));
    file_call(&mut app, 0, "r2", "Read", json!({"file_path":"src/parser.rs","offset":40,"limit":11}));
    file_call(&mut app, 0, "r3", "read_file", json!({"Path":"src/token.rs","StartLine":3,"EndLine":8}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r2".into(), is_error: true, text: "Permission denied".into() });

    let view = app.view();
    let tools: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").collect();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].props()["key"], key);
    assert_eq!(tools[0].props()["status"], "error");
    let group = tools[0].to_json().to_string();
    for expected in ["Read (2)", "src/parser.rs:1-12,40-50", "src/token.rs:3-8", "Permission denied"] {
        assert!(group.contains(expected), "missing {expected}: {group}");
    }
    assert!(!group.contains("bob.rs"));
    assert_eq!(tools[1].props()["target"], "bob.rs");

    let output = |app: &App| {
        let view = app.view();
        let card = view.regions()[0].unwrap().child_nodes().iter().find(|n| n.props()["key"] == key).unwrap();
        card.child_nodes().iter().find(|n| n.props()["key"] == "out").unwrap().child_nodes().len()
    };
    assert_eq!(output(&app), 0);
    app.on_msg(Msg::Entry(key.as_u64().unwrap(), EntryAction::Unfold(true)));
    assert_eq!(output(&app), 3);
}

#[test]
fn tern_read_groups_stop_at_a_members_work_boundaries() {
    use serde_json::json;

    let mut app = App::offline(&["ann"]);
    let read = |app: &mut App, id: &str, path: &str| file_call(app, 0, id, "Read", json!({"file_path":path}));
    read(&mut app, "1", "a.rs");
    file_call(&mut app, 0, "bash", "Bash", json!({"command":"git status"}));
    read(&mut app, "2", "b.rs");
    app.agent_event(0, AgentEvent::Thinking("Next file".into()));
    read(&mut app, "3", "c.rs");
    app.agent_event(0, AgentEvent::Text("One more file.".into()));
    read(&mut app, "4", "d.rs");
    app.entry("robin", None, Kind::Mine, "A new turn.".into(), String::new());
    read(&mut app, "5", "e.rs");
    let view = app.view();
    let targets: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").map(|n| &n.props()["target"]).collect();
    assert_eq!(targets, ["a.rs", "git status", "b.rs", "c.rs", "d.rs", "e.rs"]);
}

/// Tern's work folds for 1944: ann reads and runs a command, bob replies,
/// then ann reads again and thinks, all while ann works.
#[test]
#[ignore = "run in a Tern pane"]
fn work_fold_fixture() {
    use serde_json::json;

    let mut app = App::offline(&["ann", "bob"]);
    file_call(&mut app, 0, "r1", "Read", json!({"file_path":"src/lexer.rs"}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r1".into(), is_error: false, text: "fn lex() {}".into() });
    app.agent_event(0, AgentEvent::Thinking("The parser needs the tokens first.".into()));
    file_call(&mut app, 0, "r2", "Read", json!({"file_path":"src/token.rs"}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r2".into(), is_error: false, text: "enum Token {}".into() });
    app.agent_event(1, AgentEvent::Text("Done with the docs.".into()));
    file_call(&mut app, 0, "r3", "Read", json!({"file_path":"src/parser.rs"}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r3".into(), is_error: false, text: "fn parse() {}".into() });
    file_call(&mut app, 0, "sh", "Bash", json!({"command":"cargo test"}));
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

/// Tern's work folds for 1947: ann reads and starts a thought, bob reads and
/// replies, then ann's thought streams on.
#[test]
#[ignore = "run in a Tern pane"]
fn streaming_thought_fixture() {
    use crate::runtime::member::Preview;
    use serde_json::json;

    let mut app = App::offline(&["ann", "bob"]);
    app.tern = true;
    let delta = |s: &str| AgentEvent::Preview(Preview::ThoughtDelta(s.into()));
    file_call(&mut app, 0, "r1", "Read", json!({"file_path":"src/lexer.rs"}));
    app.agent_event(0, AgentEvent::ToolResult { id: "r1".into(), is_error: false, text: "fn lex() {}".into() });
    app.agent_event(0, delta("**Tracing the parser**\n\nThe parser needs the tokens first."));
    file_call(&mut app, 1, "r2", "Read", json!({"file_path":"README.md"}));
    app.agent_event(1, AgentEvent::ToolResult { id: "r2".into(), is_error: false, text: "# Docs".into() });
    app.agent_event(1, AgentEvent::Text("Done with the docs.".into()));
    app.agent_event(0, delta(" Then the lexer must stop at EOF, and the tokens keep their spans."));
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

/// An Edit while ann writes it (1934): its new text's third line is
/// half written. COLLAB_EDIT_DONE ends the call; COLLAB_EDIT_TERM draws
/// the terminal instead of Tern.
#[test]
#[ignore = "capture in Tern or a terminal"]
fn live_edit_fixture() {
    use crate::runtime::member::PartialCall;
    use serde_json::json;

    let mut app = App::offline(&["ann"]);
    app.entry("robin", None, Kind::Mine, "Raise the retry limit and log each retry.".into(), String::new());
    let old = "fn retry(op: &Op) -> Result<()> {\n    let limit = 3;\n    for _ in 0..limit {\n        op.run()?;\n    }\n";
    let new = "fn retry(op: &Op) -> Result<()> {\n    let limit = 5;\n    for n in 0..limit {\n        log::info!(\"retry {n} of {limit}\");\n        op.run()?;\n    }\n";
    let input = json!({ "file_path": "src/retry.rs", "old_string": old, "new_string": new });
    let raw = input.to_string();
    let done = std::env::var_os("COLLAB_EDIT_DONE").is_some();
    let at = raw.find("log::info").unwrap();
    let cut = if done { raw.len() } else { at + 6 };
    app.agents[0].status = Status::Working;
    let mut call = PartialCall::new("Edit");
    for (k, piece) in raw.as_bytes()[..cut].chunks(8).enumerate() {
        if call.feed(std::str::from_utf8(piece).unwrap()) || k == 0 {
            app.agent_event(0, call.preview("e1", "Edit".into(), k == 0));
        }
    }
    if done {
        app.agent_event(0, AgentEvent::ToolUse { id: "e1".into(), name: "Edit".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id: "e1".into(), is_error: false, text: "ok".into() });
    }
    show_edit(app);
}

/// Two finished edit cards that hide a fake key's body (1963): an Edit
/// whose key keeps its BEGIN line, and a notebook cell with a key after
/// its first line. COLLAB_EDIT_TERM draws the terminal instead of Tern.
#[test]
#[ignore = "capture in Tern or a terminal"]
fn hidden_key_edit_fixture() {
    use serde_json::json;

    let mut app = App::offline(&["ann"]);
    app.entry("robin", None, Kind::Mine, "Rotate the test key.".into(), String::new());
    let pem = |body: &str| format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n");
    let calls = [
        ("Edit", json!({ "file_path": "tests/fake.pem", "old_string": pem("FAKEOLDBODYFAKEOLDBODY"), "new_string": pem("FAKENEWBODYFAKENEWBODY") })),
        ("NotebookEdit", json!({ "notebook_path": "tests/fake.ipynb", "new_source": format!("key = '''\n{}'''\n", pem("FAKECELLBODYFAKECELL")) })),
    ];
    for (n, (name, input)) in calls.into_iter().enumerate() {
        let id = format!("e{n}");
        app.agent_event(0, AgentEvent::ToolUse { id: id.clone(), name: name.into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id, is_error: false, text: "ok".into() });
    }
    show_edit(app);
}

/// Shows `app` in Tern, or in the terminal for 12 s with COLLAB_EDIT_TERM.
fn show_edit(app: App) {
    let mut app = TerminalApp::new(app);
    if std::env::var_os("COLLAB_EDIT_TERM").is_some() {
        crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen).unwrap();
        let mut term = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())).unwrap();
        term.clear().unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        std::thread::sleep(Duration::from_secs(12));
        crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen).unwrap();
        return;
    }
    app.tern = true;
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}

/// Another member's reply or post ends Tern's work fold: a read after it
/// opens a group in the new fold, not one in the fold above (#24547).
#[test]
fn tern_read_groups_end_where_tern_s_work_fold_ends() {
    use serde_json::json;

    for between in ["reply", "post"] {
        let mut app = App::offline(&["ann", "bob"]);
        let read = |app: &mut App, id: &str, path: &str| file_call(app, 0, id, "Read", json!({"file_path":path}));
        read(&mut app, "1", "a.rs");
        match between {
            "reply" => app.agent_event(1, AgentEvent::Text("Done with the lexer.".into())),
            _ => {
                let id = app.hub.post("bob", "finding", "The lexer is done.").unwrap();
                app.posted(crate::app::Posted {
                    id,
                    author: "bob".into(),
                    kind: "finding".into(),
                    body: "The lexer is done.".into(),
                    mentions: Vec::new(),
                    about: Default::default(),
                });
            }
        }
        read(&mut app, "2", "b.rs");
        let view = app.view();
        let nodes = view.regions()[0].unwrap().child_nodes();
        let at = |f: &dyn Fn(&Node<Msg>) -> bool| nodes.iter().position(f).unwrap_or_else(|| panic!("{between}: {nodes:?}"));
        let read = |path: &'static str| move |n: &Node<Msg>| n.kind() == "tool" && n.props().get("target").is_some_and(|t| t == path);
        let (a, b) = (at(&read("a.rs")), at(&read("b.rs")));
        let said = at(&|n| n.to_json().to_string().contains("lexer"));
        assert!(a < said && said < b, "{between}: a.rs {a}, bob {said}, b.rs {b}");
    }
}

/// A thought that streams on after another member's reply ends Tern's work
/// fold goes on at the end, not inside the closed "Worked" group (#24637).
#[test]
fn a_streaming_thought_moves_below_a_reply_that_ends_its_fold() {
    use crate::runtime::member::Preview;

    let mut app = App::offline(&["ann", "bob"]);
    app.tern = true;
    let delta = |s: &str| AgentEvent::Preview(Preview::ThoughtDelta(s.into()));
    let order = |app: &App| {
        let view = app.view();
        let nodes = view.regions()[0].unwrap().child_nodes();
        let at = |s: &str| nodes.iter().position(|n| n.to_json().to_string().contains(s)).unwrap_or_else(|| panic!("{s}: {nodes:?}"));
        (at("Inspecting the parser."), at("Done with the lexer."))
    };
    app.agent_event(0, delta("Inspecting the parser."));
    let first = app.thoughts[0].row.unwrap();
    // bob's read is a step: it keeps Tern's fold open, so the thought stays
    file_call(&mut app, 1, "r1", "Read", serde_json::json!({"file_path":"docs.md"}));
    app.agent_event(0, delta(" Then the lexer."));
    assert_eq!(app.thoughts[0].row, Some(first), "a step after it: the thought stays");
    app.agent_event(1, AgentEvent::Text("Done with the lexer.".into()));
    let (thought, reply) = order(&app);
    assert!(thought < reply);
    app.agent_event(0, delta(" Next the tokens."));
    let (thought, reply) = order(&app);
    assert!(reply < thought, "thought {thought}, reply {reply}");
    let row = app.thoughts[0].row.unwrap();
    assert!(row > first);
    assert_eq!(app.entries[row].text, "Inspecting the parser. Then the lexer. Next the tokens.");
    assert!(app.entries[first].text.is_empty());
    app.agent_event(0, AgentEvent::Thinking("Inspecting the parser. Then the lexer. Next the tokens.".into()));
    assert_eq!(app.entries[row].text, "Inspecting the parser. Then the lexer. Next the tokens.");
}

#[test]
fn tern_read_group_count_and_key_follow_the_drawn_window() {
    use serde_json::json;

    let mut app = App::offline(&["ann"]);
    for i in 0..=SHOWN {
        app.entry("ann", Some(0), Kind::Tool(ToolState::Ok), format!("Read file{i}.rs"), json!({"file_path":format!("file{i}.rs")}).to_string());
    }
    let view = app.view();
    let tools: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").collect();
    assert_eq!(tools.len(), 1);
    let first = app.entries.len() - SHOWN;
    let serial = app.entries[first].serial;
    assert_eq!(tools[0].props()["title"], format!("Read ({SHOWN})"));
    assert_eq!(tools[0].props()["key"], serial);
    let rows = tools[0].child_nodes().iter().find(|n| n.props()["key"] == "files").unwrap().child_nodes();
    assert_eq!(rows.len(), SHOWN);
    assert!(!tools[0].to_json().to_string().contains("file0.rs"));
    app.drop_oldest(first + 1);

    let view = app.view();
    let card = view.regions()[0].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
    assert_eq!(card.props()["key"], app.entries[0].serial);
}

#[test]
fn a_retired_read_group_toggle_is_discarded_once_after_redraw() {
    use serde_json::json;
    use tern_sdk::reconcile::Doc;

    for nested in [false, true] {
        let mut app = App::offline(&["ann"]);
        file_call(&mut app, 0, "1", "Read", json!({"file_path":"a.rs"}));
        file_call(&mut app, 0, "2", "Read", json!({"file_path":"b.rs"}));
        let first = app.entries.len() - 2;
        let serial = app.entries[first].serial;
        let survivor = app.entries[first + 1].serial;
        let group = format!("main.{serial}");
        let out = format!("{group}.out");
        let child = format!("{out}.{survivor}");
        let id = if nested { &child } else { &out };
        let toggle = |id| format!("\x1b_tsp;e;{}\x1b\\", json!({"ev":"toggle","sf":"s1","id":id,"collapsed":false})).into_bytes();
        let fake = Fake(Default::default(), vec![toggle(&out), toggle(&format!("{child}.unknown")), toggle(id), toggle(id)]);
        let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, app.view()).unwrap();
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for {out}") };
        app.on_msg(msg);
        assert_eq!(app.opened, [first]);

        let view = app.view();
        let doc = Doc::from_view(view.clone()).unwrap();
        let region = doc.regions()[0].as_ref().unwrap();
        let card = region.children().iter().find(|n| n.id() == group).unwrap();
        let output = card.children().iter().find(|n| n.id() == out).unwrap();
        assert!(output.children().iter().any(|n| n.id() == child));
        session.render(sf, view).unwrap();
        app.drop_oldest(first + 1);
        session.render(sf, app.view()).unwrap();
        assert_eq!(app.entries[0].serial, survivor);

        let mut visible = true;
        for expected in [false, true, true] {
            let Some(Input::Event(event)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("stale route for {id}") };
            app.terminal_event(event, session.surface_id(sf), &mut visible);
            assert!(app.opened.is_empty(), "{id} opened the surviving call");
            assert_eq!(app.surface.discarded_entry_actions.len(), usize::from(expected), "{id}");
            assert_eq!(app.surface.discarded_entry_actions.contains(&("unfold", serial)), expected, "{id}");
        }
    }
}

/// Tern's work runs for the shot of 1596: ann's run of seven steps, then
/// a run of ann's and bob's steps mixed.
#[test]
#[ignore = "run in a Tern pane"]
fn work_owner_fixture() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["ann", "bob"]);
    let call = |id: &str, name: &str, input: serde_json::Value| AgentEvent::ToolUse { id: id.into(), name: name.into(), input };
    let done = |id: &str| AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() };
    let bash = |id: &str, cmd: &str| call(id, "Bash", serde_json::json!({ "command": cmd }));
    app.entry("robin", None, Kind::Mine, "@ann go".into(), String::new());
    app.agent_event(0, AgentEvent::Thinking("**Reading the lexer**".into()));
    app.agent_event(0, call("1", "Read", serde_json::json!({ "file_path": "src/lexer.rs" })));
    app.agent_event(0, done("1"));
    app.agent_event(0, call("2", "Grep", serde_json::json!({ "pattern": "Eof", "path": "src" })));
    app.agent_event(0, done("2"));
    app.agent_event(0, AgentEvent::Thinking("**Checking the tests**".into()));
    for (id, cmd) in [("3", "cargo nextest run lexer"), ("4", "git status --short"), ("5", "cargo clippy -q")] {
        app.agent_event(0, bash(id, cmd));
        app.agent_event(0, done(id));
    }
    app.agent_event(0, AgentEvent::Text("The lexer reads EOF once.".into()));
    app.entry("robin", None, Kind::Mine, "@all go".into(), String::new());
    app.agent_event(0, AgentEvent::Thinking("**Reading the parser**".into()));
    app.agent_event(1, AgentEvent::Thinking("**Checking the board**".into()));
    app.agent_event(0, bash("6", "cargo nextest run parser"));
    app.agent_event(1, bash("7", "git log -3 --oneline"));
    app.agent_event(0, done("6"));
    app.agent_event(1, done("7"));
    app.agent_event(1, AgentEvent::Text("The board is clear.".into()));
    let session = connect().expect("run in a Tern pane");
    let (_tx, rx) = std::sync::mpsc::channel();
    app.run_tsp(session, rx, &mut None, &mut false, None).unwrap();
}
