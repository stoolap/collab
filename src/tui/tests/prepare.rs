//! A tool call's card while the model writes it: one card a call, from
//! its first piece to its result.

use super::*;
use member_types::Preview;
use serde_json::json;

fn written(id: &str, tool: &str, path: Option<&std::path::Path>, lines: usize) -> AgentEvent {
    let text = member_types::CallText { first: path.is_none(), ..Default::default() };
    AgentEvent::Preview(Preview::Call { id: id.into(), tool: tool.into(), path: path.map(|p| p.display().to_string()), lines, text })
}

fn tool_rows(app: &App) -> Vec<usize> {
    (0..app.entries.len()).filter(|&i| matches!(app.entries[i].kind, Kind::Tool(_)) && app.visible(&app.entries[i])).collect()
}

/// The card's lines in the terminal stream.
fn term(app: &App, ix: usize) -> Vec<String> {
    let Kind::Tool(state) = app.entries[ix].kind else { panic!("not a tool card") };
    app.tool_lines(ix, &app.entries[ix], state, false, 6, 120).iter().map(|l| l.to_string()).collect()
}

fn head(app: &App, ix: usize) -> String {
    term(app, ix).swap_remove(0)
}

/// The one line the terminal shows for the run whose latest call is `ix`.
fn run_head(app: &App, ix: usize) -> String {
    let Kind::Tool(state) = app.entries[ix].kind else { panic!("not a tool card") };
    app.run_lines(ix, &app.entries[ix], state, false, 6, 120).swap_remove(0).to_string()
}

fn tern_tools(app: &App) -> Vec<serde_json::Map<String, Value>> {
    let view = app.view();
    view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "tool").map(|n| n.props().clone()).collect()
}

fn end_turn(app: &mut App) {
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
}

fn write_piece(app: &mut App, call: &mut member_types::PartialCall, piece: &str, first: bool) {
    if call.feed(piece) || first {
        app.agent_event(0, call.preview("live", "Write".into(), first));
    }
}

fn code_node(app: &App, ix: usize) -> Option<Value> {
    app.transcript_node(ix, false, false, false).child_nodes().iter().find(|n| n.kind() == "code").map(|n| n.to_json())
}

/// The lines of card `ix`'s diff node in Tern.
fn diff_lines(app: &App, ix: usize) -> Option<Vec<String>> {
    let node = app.transcript_node(ix, false, false, false).child_nodes().iter().find(|n| n.kind() == "diff")?.to_json();
    Some(node["p"]["hunks"].as_array()?.iter().flat_map(|h| h["lines"].as_array().unwrap()).map(|l| l.as_str().unwrap().to_owned()).collect())
}

#[test]
fn live_write_code_appends_in_tern_and_shows_only_eight_wrapped_terminal_rows() {
    use tern_sdk::reconcile::Doc;
    use tern_sdk::wire::{Op, TextMode};

    let mut app = app();
    let mut call = member_types::PartialCall::new("Write");
    write_piece(&mut app, &mut call, r#"{"file_path":"src/new.rs","content":"fn z"#, true);
    let ix = app.tools["live"];
    let serial = app.entries[ix].serial;
    let first = code_node(&app, ix).unwrap();
    assert_eq!(first["p"]["text"], "fn z");
    assert_eq!(first["p"]["lang"], "rs");
    assert_eq!(first["p"]["numbers"], true);
    // a new file's lines: the web draws code in the success tone as added
    // lines, as the finished card's diff (2361)
    assert_eq!(first["p"]["tone"], "success");
    assert_eq!(tern_tools(&app)[0]["preview"], json!({ "tail": 8 }));
    let before = Doc::from_view(app.view()).unwrap();
    write_piece(&mut app, &mut call, "() {}", false);
    let after = Doc::from_view(app.view()).unwrap();
    let ops = before.ops(&after, "s1");
    assert!(ops.iter().any(|op| matches!(op, Op::Text { id, mode: TextMode::Append, text } if id.ends_with(".live-code") && text == "() {}")), "{ops:?}");

    let lines = (1..=12).map(|n| format!("\\nfn line{n}() {{}}")).collect::<String>();
    write_piece(&mut app, &mut call, &lines, false);
    write_piece(&mut app, &mut call, r#"\nfinal-tail"}"#, false);
    let narrow = app.tool_lines(ix, &app.entries[ix], ToolState::Running, false, 6, 8);
    assert_eq!(narrow.len(), 9);
    assert!(narrow.last().unwrap().to_string().ends_with("-tail"), "{narrow:?}");
    assert!(narrow.iter().skip(1).any(|l| l.spans.iter().any(|s| s.style.fg == Some(Color::LightMagenta))));
    assert!(!narrow.iter().any(|l| l.to_string().contains("line1()")));
    assert!(term(&app, ix).last().unwrap().ends_with("14 final-tail"));

    app.agent_event(0, AgentEvent::ToolUse { id: "live".into(), name: "Write".into(), input: json!({ "file_path": "src/new.rs", "content": "finished" }) });
    assert_eq!(app.entries[ix].serial, serial);
    assert!(app.entries[ix].live_code.is_none());
    assert!(code_node(&app, ix).is_none());
    app.agent_event(
        0,
        AgentEvent::Preview(Preview::Call {
            id: "live".into(),
            tool: "Write".into(),
            path: None,
            lines: 3,
            text: member_types::CallText { text: "late tail".into(), ..Default::default() },
        }),
    );
    assert!(app.entries[ix].live_code.is_none());
}

#[test]
fn live_write_masks_json_decoded_credentials_at_every_cut() {
    use tern_sdk::reconcile::Doc;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    for source in [
        r#"ghp_QQQQQQQQ0QQQQQQQQ "#,
        r#"\u0067hp_QQQQQQQQ0QQQQQQQQ "#,
        r#"Bearer QQQQQQQQQQQQQQQQ "#,
        r#"db://user:QQQQQQQQQQQQQQQQ@host/ "#,
        r#"-----BEGIN PRIVATE KEY-----\nQQQQQQQQQQQQQQQQ\n-----END PRIVATE KEY-----\n"#,
    ] {
        let input = format!(r#"{{"file_path":"safe.txt","content":"checking\n{source}after"}}"#);
        for at in 0..=input.len() {
            let mut call = member_types::PartialCall::new("Write");
            let mut before = Doc::new();
            for (part, first) in [(&input[..at], true), (&input[at..], false)] {
                write_piece(&mut app, &mut call, part, first);
                let ix = app.tools["live"];
                let after = Doc::from_view(app.view()).unwrap();
                assert!(!serde_json::to_string(&before.ops(&after, "s1")).unwrap().contains('Q'), "{source} at {at}");
                assert!(!term(&app, ix).join("\n").contains('Q'), "{source} at {at}");
                before = after;
            }
            let ix = app.tools["live"];
            let code = code_node(&app, ix).unwrap();
            assert!(code["p"]["text"].as_str().unwrap().contains("[secret]"), "{code}");
            app.agent_event(0, AgentEvent::Preview(Preview::Reset));
            assert!(app.entries[ix].live_code.is_none());
            app.app.drop_oldest(app.app.entries.len());
        }
    }
    let mut call = member_types::PartialCall::new("Write");
    write_piece(&mut app, &mut call, r#"{"content":"never export this preview"#, true);
    app.submit("/export");
    let md = std::fs::read_to_string(std::fs::read_dir(app.paths.data.join("exports")).unwrap().next().unwrap().unwrap().path()).unwrap();
    assert!(!md.contains("never export this preview"));
    app.keep().unwrap();
    let mut reopened = super::app();
    reopened.paths.data = app.paths.data.clone();
    assert!(reopened.restore());
    assert!(reopened.entries.iter().all(|e| e.live_code.is_none() && !e.text.contains("never export this preview")));
}

/// Feeds `input` to a call of `tool` a byte at a time, as the screen gets
/// it: after each byte neither front end shows a `Q`.
fn edit_bytes(app: &mut App, tool: &str, input: &str) -> usize {
    use tern_sdk::reconcile::Doc;
    let mut call = member_types::PartialCall::new(tool);
    let mut before = Doc::new();
    for at in 0..input.len() {
        if call.feed(&input[at..at + 1]) || at == 0 {
            let shown = if tool == "apply_patch" { crate::harness::native::run::shown_name(tool, &call) } else { tool.to_owned() };
            app.agent_event(0, call.preview("live", shown, at == 0));
        }
        let ix = app.tools["live"];
        let after = Doc::from_view(app.view()).unwrap();
        assert!(!serde_json::to_string(&before.ops(&after, "s1")).unwrap().contains('Q'), "{input} at {at}");
        assert!(!term(app, ix).join("\n").contains('Q'), "{input} at {at}");
        before = after;
    }
    app.tools["live"]
}

#[test]
fn live_edit_masks_a_key_at_a_lines_start_and_a_pem_key_on_either_side() {
    let pem = "-----BEGIN PRIVATE KEY-----\nQQQQQQQQQQQQQQQQ\n-----END PRIVATE KEY-----\n";
    let split = ("x\n-----BEGIN PRIVATE KEY-----\nQQQQQQQQQQQQQQQQ", "QQQQQQQQQQQQQQQQ\n-----END PRIVATE KEY-----\n");
    for (old, new) in [("sk-ant-api03-QQQQQQQQ0QQQQQQQQQQQQ\n", "ok\n"), ("ok\n", "ghp_QQQQQQQQ0QQQQQQQQ\n"), (pem, "gone\n"), ("was\n", pem), split] {
        let mut app = app();
        let input = json!({ "file_path": "k.txt", "old_string": old, "new_string": new }).to_string();
        let ix = edit_bytes(&mut app, "Edit", &input);
        let shown = app.entries[ix].live_code.as_ref().unwrap().text.clone();
        assert!(shown.contains("[secret]") && shown.lines().all(|l| l.starts_with(['-', '+'])), "{shown}");
    }
    let mut app = super::app();
    let cell = json!({ "notebook_path": "k.ipynb", "new_source": pem }).to_string();
    let ix = edit_bytes(&mut app, "NotebookEdit", &cell);
    assert!(app.entries[ix].live_code.as_ref().unwrap().text.contains("+…[secret]"));
    let mut app = super::app();
    let multi = json!({ "file_path": "k.txt", "edits": [{ "old_string": "a", "new_string": "ghp_QQQQQQQQ0QQQQQQQQ" }] }).to_string();
    let ix = edit_bytes(&mut app, "MultiEdit", &multi);
    assert!(app.entries[ix].live_code.as_ref().unwrap().text.contains("+ghp_…[secret]"));
    // only the key's body changes: its BEGIN line around the change hides
    // it on both sides; a body split over two added lines stays hidden
    for (patch, shown) in [
        (" -----BEGIN PRIVATE KEY-----\n-QQQQQQQQQQQQQQQQ\n+QQQQQQQQQQQQQQQQQQ\n -----END PRIVATE KEY-----\n", "-…[secret]\n+…[secret]"),
        (
            "+-----BEGIN PRIVATE KEY-----\n+QQQQQQQQ\n+QQQQQQQQ\n+-----END PRIVATE KEY-----\n",
            "+-----BEGIN PRIVATE KEY-----\n+…[secret]\n+…[secret]\n+-----END PRIVATE KEY-----",
        ),
    ] {
        let mut app = super::app();
        let patch = format!("*** Begin Patch\n*** Update File: k.pem\n@@\n{patch}*** End Patch\n");
        let ix = edit_bytes(&mut app, "apply_patch", &json!({ "patch": patch }).to_string());
        assert_eq!(app.entries[ix].live_code.as_ref().unwrap().text, shown);
    }
}

/// For the same input, every line the finished card hides is hidden on the
/// live card too.
#[test]
fn live_edit_hides_every_line_its_finished_card_hides() {
    let pem = "-----BEGIN PRIVATE KEY-----\nQQQQQQQQQQQQQQQQ\n-----END PRIVATE KEY-----\n";
    let edit = |old: &str, new: &str| ("Edit", json!({ "file_path": "/nonexistent/k.txt", "old_string": old, "new_string": new }));
    let patch = |body: &str| ("apply_patch", json!({ "patch": format!("*** Begin Patch\n*** Update File: k.pem\n@@\n{body}*** End Patch\n") }));
    let cases = [
        edit("sk-ant-api03-QQQQQQQQ0QQQQQQQQQQQQ\n", "ok\n"),
        edit("ok\n", "ghp_QQQQQQQQ0QQQQQQQQ\n"),
        edit(pem, "gone\n"),
        edit("was\n", pem),
        // the key's BEGIN line ends the old text, its body starts the new
        edit("x\n-----BEGIN PRIVATE KEY-----", "QQQQQQQQQQQQQQQQ\n-----END PRIVATE KEY-----\n"),
        patch(" -----BEGIN PRIVATE KEY-----\n-QQQQQQQQQQQQQQQQ\n+QQQQQQQQQQQQQQQQQQ\n -----END PRIVATE KEY-----\n"),
        (
            "MultiEdit",
            json!({ "file_path": "/nonexistent/k.txt", "edits": [{ "old_string": "a", "new_string": "ghp_QQQQQQQQ0QQQQQQQQ" }, { "old_string": pem, "new_string": "b" }] }),
        ),
        ("NotebookEdit", json!({ "notebook_path": "/nonexistent/k.ipynb", "new_source": format!("ghp_QQQQQQQQ0QQQQQQQQ\n{pem}") })),
    ];
    for (tool, input) in cases {
        let (shown, finished) = match tool {
            "apply_patch" => crate::harness::native::patch::shown(input["patch"].as_str().unwrap(), std::path::Path::new("/nonexistent")),
            _ => (tool.to_owned(), input.clone()),
        };
        let mut diff = render::edit_diff(&shown, &finished);
        let raw: Vec<(Mark, String)> = diff.clone();
        secrets::mask_lines(diff.iter_mut().map(|(_, l)| l));
        let mut app = app();
        let ix = edit_bytes(&mut app, tool, &input.to_string());
        let live = app.entries[ix].live_code.as_ref().unwrap().text.clone();
        for ((mark, raw), (_, masked)) in raw.iter().zip(&diff) {
            let sign = match mark {
                Mark::Del => '-',
                Mark::Add => '+',
                _ => continue,
            };
            if raw != masked {
                assert!(!live.lines().any(|l| l == format!("{sign}{raw}")), "{input}: {live}");
            }
        }
        // the finished card, a NotebookEdit's its input, through the app,
        // and the same change as a rule asks it: no key in any
        assert!(live.contains("[secret]") && !live.contains('Q'), "{live}");
        let asked = render::rule_change(&shown, &finished);
        app.agent_event(0, AgentEvent::ToolUse { id: "live".into(), name: shown, input: finished });
        app.agent_event(0, AgentEvent::ToolResult { id: "live".into(), is_error: false, text: "done".into() });
        // the whole finished Tern card, its output carried: a NotebookEdit
        // has no diff node
        let tern = app.transcript_node(ix, false, false, false).to_json().to_string();
        assert!(tern.contains(r#""status":"done""#) && !tern.contains('Q'), "{tern}");
        let card = format!("{}\n{}\n{}\n{tern}\n{asked}", app.entries[ix].text, app.entries[ix].detail, term(&app, ix).join("\n"));
        assert!(card.contains("[secret]") && !card.contains('Q'), "{card}");
    }
}

/// An edit cut in the middle of a line shows only its whole lines; an
/// empty side shows none.
#[test]
fn live_edit_shows_no_half_line_and_no_empty_side() {
    for (input, shown) in [
        (r#"{"file_path":"a.rs","old_string":"whole\nhal"#, "-whole"),
        (r#"{"file_path":"a.rs","old_string":"","new_string":"new\n"}"#, "+new"),
        (r#"{"file_path":"a.rs","old_string":"gone\n","new_string":""}"#, "-gone"),
    ] {
        let mut app = app();
        let ix = edit_bytes(&mut app, "Edit", input);
        assert_eq!(app.entries[ix].live_code.as_ref().map(|c| c.text.as_str()), Some(shown), "{input}");
        assert_eq!(diff_lines(&app, ix).unwrap(), [shown], "{input}");
        assert!(!term(&app, ix).join("\n").contains("hal"), "{input}");
    }
}

#[test]
fn live_edit_shows_its_last_eight_lines_signed_and_its_finished_diff_takes_the_card() {
    let mut app = app();
    let old = (1..=3).map(|n| format!("old{n}\n")).collect::<String>();
    let new = (1..=6).map(|n| format!("new{n}\n")).collect::<String>();
    let ix = edit_bytes(&mut app, "Edit", &json!({ "file_path": "src/a.rs", "old_string": old, "new_string": new }).to_string());
    let lines = app.tool_lines(ix, &app.entries[ix], ToolState::Running, false, 6, 60);
    let rows: Vec<String> = lines.iter().skip(1).map(|l| l.to_string()).collect();
    assert_eq!(rows.len(), 8, "{rows:?}");
    // the last eight of nine: the first removed line has gone up
    assert!(rows[0].contains("- old2") && rows[2].contains("+ new1") && rows[7].contains("+ new6"), "{rows:?}");
    assert!(lines[1].spans.iter().any(|s| s.style.bg.is_some()), "a removed line on its ground");
    // the card counts the lines the edit adds
    assert!(lines[0].to_string().contains("6 lines"), "{}", lines[0]);
    // Tern: the finished card's diff node, its lines signed, unnumbered
    let lines = diff_lines(&app, ix).unwrap();
    assert_eq!((lines.len(), lines[0].as_str(), lines[8].as_str()), (9, "-old1", "+new6"));
    assert!(code_node(&app, ix).is_none());
    assert_eq!(tern_tools(&app)[0]["preview"], json!({ "tail": 8 }));
    assert!(tern_tools(&app)[0]["meta"].to_string().contains("6 lines"));

    app.agent_event(
        0,
        AgentEvent::ToolUse { id: "live".into(), name: "Edit".into(), input: json!({ "file_path": "src/a.rs", "old_string": "x", "new_string": "y" }) },
    );
    assert!(app.entries[ix].live_code.is_none());
    assert_eq!(diff_lines(&app, ix).unwrap(), ["-x", "+y"]);
}

/// A live edit leaves its card at a denial, /stop, a dropped attempt and a
/// call whose JSON never closes, as a live Write does.
#[test]
fn live_edit_goes_at_a_denial_a_stop_and_a_dropped_attempt() {
    let start = r#"{"file_path":"a.rs","old_string":"old\n","new_string":"new\n"#;
    for case in ["denied", "stop", "api retry", "broken"] {
        let mut app = app();
        app.agents[0].run_on(Box::new(super::asks::Answers(Arc::new(std::sync::Mutex::new(Vec::new())))));
        app.agents[0].status = Status::Idle;
        if case == "api retry" {
            app.agent_event(0, AgentEvent::ApiAttempt(member_types::ApiAttempt::Begin));
        }
        let mut call = member_types::PartialCall::new("Edit");
        call.feed(start);
        app.agent_event(0, call.preview("live", "Edit".into(), true));
        let ix = app.tools["live"];
        assert!(diff_lines(&app, ix).is_some(), "{case}");
        match case {
            "denied" => app.agent_event(0, AgentEvent::ToolResult { id: "live".into(), is_error: true, text: "Denied".into() }),
            "stop" => app.submit("/stop @alice"),
            "api retry" => app.agent_event(0, AgentEvent::ApiAttempt(member_types::ApiAttempt::Discard(None))),
            _ => app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "bad JSON".into(), retry: Never }),
        }
        assert!(app.entries[ix].live_code.is_none(), "{case}");
        assert!(diff_lines(&app, ix).is_none() && !term(&app, ix).join("\n").contains("+ new"), "{case}");
        call.feed(r#"late\n"}"#);
        app.agent_event(0, call.preview("live", "Edit".into(), false));
        assert!(app.entries[ix].live_code.is_none(), "{case}");
    }
}

/// Its path once whole, its lines as they come, then the call itself in
/// the same card: one card, in both front ends, its diff folded in Tern.
#[test]
fn a_written_call_opens_one_card_that_runs_and_ends_as_the_call() {
    let mut app = app();
    let file = app.agents[0].dir.join("report.txt");
    app.agent_event(0, written("w1", "Write", None, 0));
    let ix = app.tools["w1"];
    let serial = app.entries[ix].serial;
    assert_eq!((app.entries[ix].text.as_str(), app.entries[ix].preparing), ("Write", Some(0)));
    assert!(head(&app, ix).contains("⚙ Write  · Preparing"), "{}", head(&app, ix));
    app.agent_event(0, written("w1", "Write", Some(&file), 42));
    assert_eq!(tool_rows(&app), [ix]);
    assert!(head(&app, ix).contains("Write report.txt · 42 lines · Preparing"), "{}", head(&app, ix));
    let card = &tern_tools(&app)[0];
    assert_eq!((&card["target"], &card["meta"], &card["status"]), (&json!("report.txt"), &json!(["@alice", "42 lines", "Preparing"]), &json!("running")));

    let content: String = (0..120).map(|n| format!("line {n}\n")).collect();
    app.agent_event(0, AgentEvent::ToolUse { id: "w1".into(), name: "Write".into(), input: json!({ "file_path": file, "content": content }) });
    assert_eq!(tool_rows(&app), [ix]);
    let e = &app.entries[ix];
    assert!(e.serial == serial && e.preparing.is_none() && e.text == "Write report.txt  +120", "{}", e.text);
    assert!(!head(&app, ix).contains("Preparing"));
    // the terminal shows the diff's start; Tern a head the person opens
    assert!(term(&app, ix).len() > 10, "{:?}", term(&app, ix));
    let card = &tern_tools(&app)[0];
    assert!(card["collapsed"] == json!(true) && card.get("preview").is_none(), "{card:?}");
    app.agent_event(0, AgentEvent::ToolResult { id: "w1".into(), is_error: false, text: "written".into() });
    assert_eq!(tool_rows(&app), [ix]);
    assert!(app.entries[ix].kind == Kind::Tool(ToolState::Ok));
}

/// Reads written one after another stand in one run from their first
/// piece: the rows the screen shows neither grow nor shrink.
#[test]
fn reads_written_one_after_another_stay_in_one_run() {
    let mut app = app();
    let dir = app.agents[0].dir.clone();
    let mut seen = Vec::new();
    for n in 0..3 {
        let (id, file) = (format!("r{n}"), dir.join(format!("input{n}.txt")));
        app.agent_event(0, written(&id, "Read", None, 0));
        seen.push((tool_rows(&app).len(), tern_tools(&app).len()));
        app.agent_event(0, written(&id, "Read", Some(&file), 0));
        seen.push((tool_rows(&app).len(), tern_tools(&app).len()));
        app.agent_event(0, AgentEvent::ToolUse { id: id.clone(), name: "Read".into(), input: json!({ "file_path": file }) });
        seen.push((tool_rows(&app).len(), tern_tools(&app).len()));
    }
    assert!(seen.iter().all(|&n| n == (1, 1)), "{seen:?}");
    assert_eq!(tern_tools(&app)[0]["title"], json!("Read (3)"));
    let last = app.tools["r2"];
    assert_eq!((app.entries[last].run, tool_rows(&app)), (2, vec![last]));
    // each result moves the one card on, in both front ends
    assert_eq!(tern_tools(&app)[0]["meta"], json!(["@alice", "0 of 3 done"]));
    assert!(run_head(&app, last).contains("3 tool calls · 0 of 3 done · Read"), "{}", run_head(&app, last));
    for n in 0..3 {
        app.agent_event(0, AgentEvent::ToolResult { id: format!("r{n}"), is_error: false, text: "text".into() });
        let tern = tern_tools(&app);
        assert_eq!((tool_rows(&app), tern.len()), (vec![last], 1));
        if n < 2 {
            assert_eq!(tern[0]["meta"], json!(["@alice", format!("{} of 3 done", n + 1)]));
            assert!(run_head(&app, last).contains(&format!("3 tool calls · {} of 3 done · Read", n + 1)), "{}", run_head(&app, last));
        } else {
            assert_eq!(tern[0]["meta"], json!(["@alice"]));
            assert!(!run_head(&app, last).contains("done"), "{}", run_head(&app, last));
        }
    }
    // a fourth dropped with its attempt: the third shows again
    app.agent_event(0, written("r3", "Read", None, 0));
    assert_eq!(tool_rows(&app).len(), 1);
    app.agent_event(0, AgentEvent::Preview(Preview::Reset));
    assert_eq!(tool_rows(&app), [last]);
    assert!(!app.tools.contains_key("r3"));
}

/// A post shows its name while written, never its text; its card goes
/// once the call comes, as the post shows in its own place. Other collab
/// calls open no card.
#[test]
fn a_post_shows_only_its_name_while_written_and_other_collab_calls_none() {
    let mut app = app();
    for quiet in ["mcp__collab__claim", "mcp__collab__read", "ToolSearch", "TodoWrite", "ExitPlanMode"] {
        app.agent_event(0, written(quiet, quiet, None, 0));
    }
    assert!(tool_rows(&app).is_empty() && app.tools.is_empty());
    app.agent_event(0, written("p1", "mcp__collab__post", None, 0));
    let ix = app.tools["p1"];
    assert!(head(&app, ix).contains("⚙ Post  · Preparing"), "{}", head(&app, ix));
    assert_eq!(tern_tools(&app)[0]["meta"], json!(["@alice", "Preparing"]));
    app.agent_event(0, AgentEvent::ToolUse { id: "p1".into(), name: "mcp__collab__post".into(), input: json!({ "kind": "finding", "body": "Long text" }) });
    assert!(tool_rows(&app).is_empty() && app.tools.is_empty());
    assert!(!app.entries.iter().any(|e| e.text.contains("Long text")));
}

/// A stop while a call is written ends its card Interrupted; the call
/// that comes late opens no second card, nor runs the first again, and
/// the turn's receipt does not count it.
#[test]
fn a_stop_while_written_ends_the_card_interrupted_and_a_late_call_opens_none() {
    let mut app = app();
    app.agents[0].run_on(Box::new(super::asks::Answers(Arc::new(std::sync::Mutex::new(Vec::new())))));
    app.agents[0].status = Status::Idle;
    let file = app.agents[0].dir.join("a.rs");
    app.agent_event(0, written("e1", "Edit", None, 0));
    app.agent_event(0, written("e1", "Edit", Some(&file), 3));
    app.agent_event(0, AgentEvent::ToolUse { id: "b1".into(), name: "Bash".into(), input: json!({ "command": "sleep 9" }) });
    app.agent_event(0, written("e2", "Write", None, 0));
    let (e1, b1, e2) = (app.tools["e1"], app.tools["b1"], app.tools["e2"]);
    app.submit("/stop @alice");
    assert!(app.agents[0].stopped);
    for ix in [e1, b1, e2] {
        assert!(app.entries[ix].kind == Kind::Tool(ToolState::Interrupted), "{}", app.entries[ix].text);
    }
    assert!(!head(&app, e1).contains("Preparing"));
    let late = json!({ "file_path": file, "old_string": "a", "new_string": "b" });
    app.agent_event(0, AgentEvent::ToolUse { id: "e1".into(), name: "Edit".into(), input: late });
    app.agent_event(0, written("e3", "Write", None, 0));
    assert!(app.entries[e1].kind == Kind::Tool(ToolState::Interrupted));
    assert_eq!(app.entries.iter().filter(|e| matches!(e.kind, Kind::Tool(_))).count(), 3);
    end_turn(&mut app);
    let receipt = app.entries.iter().rev().find(|e| e.topic.starts_with("receipt")).map(|e| e.detail.clone()).unwrap_or_default();
    assert!(receipt.contains("1 tool call") && !receipt.contains("3 tool calls"), "{receipt}");
}

/// A card whose call never came goes with its attempt: an API retry, an
/// endpoint's retry, a restarted message, a turn that ends.
#[test]
fn a_dropped_attempt_takes_its_written_cards_away() {
    use member_types::ApiAttempt;
    for case in ["api retry", "other retry", "claude restart", "turn end", "broken"] {
        let mut app = app();
        app.agents[0].status = Status::Idle;
        if case == "api retry" {
            app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
        }
        let mut call = member_types::PartialCall::new("Write");
        write_piece(&mut app, &mut call, r#"{"content":"start ghp_0123"#, true);
        let row = app.tools["live"];
        assert!(code_node(&app, row).is_some());
        app.agent_event(0, written("b1", "Bash", None, 0));
        match case {
            "api retry" => app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None))),
            "other retry" => app.agent_event(0, AgentEvent::RequestRetry("Retrying".into())),
            "claude restart" => app.agent_event(0, AgentEvent::Preview(Preview::Reset)),
            // its JSON never whole: no call comes, the turn fails
            "broken" => app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "bad JSON".into(), retry: Never }),
            _ => end_turn(&mut app),
        }
        assert!(tool_rows(&app).is_empty() && app.tools.is_empty(), "{case}");
        assert!(tern_tools(&app).is_empty(), "{case}");
        assert!(app.entries[row].live_code.is_none(), "{case}");
        write_piece(&mut app, &mut call, r#"4567abcdef"}"#, false);
        assert!(!app.tools.contains_key("live"), "{case}");
    }
}

#[test]
fn live_write_restarts_its_mask_and_drops_code_on_stop_denial_and_trim() {
    let mut app = app();
    app.agents[0].run_on(Box::new(super::asks::Answers(Arc::new(std::sync::Mutex::new(Vec::new())))));
    app.agents[0].status = Status::Idle;
    let mut call = member_types::PartialCall::new("Write");
    write_piece(&mut app, &mut call, r#"{"content":"old words ghp_0123"#, true);
    let ix = app.tools["live"];
    assert!(term(&app, ix).join("\n").contains("old words"));
    let mut call = member_types::PartialCall::new("Write");
    write_piece(&mut app, &mut call, r#"{"content":"new words"#, true);
    assert_eq!(code_node(&app, ix).unwrap()["p"]["text"], "new words");
    app.submit("/stop @alice");
    assert!(app.entries[ix].live_code.is_none());
    assert!(code_node(&app, ix).is_none());

    let mut app = super::app();
    let mut call = member_types::PartialCall::new("Write");
    write_piece(&mut app, &mut call, r#"{"content":"denied code"#, true);
    let ix = app.tools["live"];
    app.agent_event(0, AgentEvent::ToolResult { id: "live".into(), is_error: true, text: "Denied".into() });
    assert!(app.entries[ix].live_code.is_none());

    let mut app = super::app();
    let mut call = member_types::PartialCall::new("Write");
    write_piece(&mut app, &mut call, r#"{"content":"ghp_0123"#, true);
    app.app.drop_oldest(app.app.entries.len());
    write_piece(&mut app, &mut call, r#"4567abcdef"}"#, false);
    assert!(!app.tools.contains_key("live"));
}

/// A card being written is not kept for the next start; a trim of the
/// stream moves it, and its call comes to it there.
#[test]
fn a_written_card_is_not_kept_and_a_trim_moves_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().into();
    app.info("An old entry.".into());
    app.agent_event(0, written("g1", "Grep", None, 0));
    let serial = app.entries[app.tools["g1"]].serial;
    app.keep().unwrap();
    let mut reopened = super::app();
    reopened.paths.data = dir.path().into();
    reopened.restore();
    assert!(!reopened.entries.iter().any(|e| matches!(e.kind, Kind::Tool(_))));
    app.drop_oldest(1);
    app.agent_event(0, AgentEvent::ToolUse { id: "g1".into(), name: "Grep".into(), input: json!({ "pattern": "fn main" }) });
    let ix = app.tools["g1"];
    assert_eq!((app.entries[ix].serial, app.entries[ix].text.as_str()), (serial, "Grep fn main"));
    assert_eq!(tool_rows(&app), [ix]);
}

/// A call that ended stays as it was across a restart and after a dropped
/// attempt, though a card of a call still written hid it in its run: also
/// when a later written card that joins no run ended that run.
#[test]
fn a_call_a_written_card_hides_shows_again_after_a_restart() {
    for then in ["Read", "Write", "Read Write"] {
        for restart in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut app = app();
            app.paths.data = dir.path().into();
            let file = app.agents[0].dir.join("input0.txt");
            app.agent_event(0, AgentEvent::ToolUse { id: "r0".into(), name: "Read".into(), input: json!({ "file_path": file }) });
            let r0 = app.tools["r0"];
            app.agent_event(0, AgentEvent::ToolResult { id: "r0".into(), is_error: false, text: "text".into() });
            app.agent_event(0, written("r1", "Read", None, 0));
            for (n, tool) in then.split(' ').enumerate() {
                app.agent_event(0, written(&format!("c{n}"), tool, None, 0));
            }
            assert!(!tool_rows(&app).contains(&r0), "{then}");
            let rows = if restart {
                app.keep().unwrap();
                let mut reopened = super::app();
                reopened.paths.data = dir.path().into();
                reopened.restore();
                assert_eq!(tern_tools(&reopened).len(), 1, "{then}");
                tool_rows(&reopened).iter().map(|&i| reopened.entries[i].text.clone()).collect::<Vec<_>>()
            } else {
                app.agent_event(0, AgentEvent::Preview(Preview::Reset));
                assert_eq!(tern_tools(&app).len(), 1, "{then}");
                tool_rows(&app).iter().map(|&i| app.entries[i].text.clone()).collect()
            };
            assert_eq!(rows, ["Read input0.txt"], "{then} restart={restart}");
        }
    }
}

/// A written path shows only inside the member's directory, and masked:
/// one outside it, or one that climbs out, shows the tool alone.
#[test]
fn a_written_path_shows_only_inside_the_directory_and_masked() {
    let mut app = app();
    let dir = app.agents[0].dir.clone();
    let key = "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    for (n, path) in [std::path::PathBuf::from("/etc/collab/secret.txt"), dir.join("../other/a.txt"), "../b.txt".into()].iter().enumerate() {
        let id = format!("w{n}");
        app.agent_event(0, written(&id, "Write", None, 0));
        app.agent_event(0, written(&id, "Write", Some(path), 4));
        let ix = app.tools[&id];
        assert_eq!(app.entries[ix].text, "Write", "{path:?}");
        assert!(head(&app, ix).contains("⚙ Write  · 4 lines · Preparing"), "{}", head(&app, ix));
        let tern = tern_tools(&app);
        let card = tern.last().unwrap();
        assert!(!card.values().any(|v| v.to_string().contains("secret") || v.to_string().contains("..")), "{card:?}");
    }
    app.agent_event(0, written("w3", "Write", None, 0));
    app.agent_event(0, written("w3", "Write", Some(&dir.join(format!("{key}.txt"))), 1));
    let ix = app.tools["w3"];
    assert!(!app.entries[ix].text.contains(key) && app.entries[ix].text.contains("[secret]"), "{}", app.entries[ix].text);
    assert!(!head(&app, ix).contains(key));
    assert!(!serde_json::to_string(&tern_tools(&app)).unwrap().contains(key));
}

/// The person's no shows on the call's card as Denied; a rule's refusal
/// keeps its own reason.
#[test]
fn a_denied_call_says_denied_and_a_rule_refusal_its_reason() {
    let mut app = app();
    app.agents[0].run_on(Box::new(super::asks::Answers(Arc::new(std::sync::Mutex::new(Vec::new())))));
    app.agent_event(0, AgentEvent::ToolUse { id: "c1".into(), name: "Bash".into(), input: json!({ "command": "rm -rf build" }) });
    app.agent_event(0, AgentEvent::AskCall { request_id: "r1".into(), call: "c1".into() });
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: json!({ "command": "rm -rf build" }),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    app.answer(false, false);
    app.agent_event(0, AgentEvent::ToolResult { id: "c1".into(), is_error: true, text: "The user doesn't want to proceed with this tool use.".into() });
    let ix = tool_rows(&app)[0];
    assert!(app.entries[ix].text.ends_with("→ Denied"), "{}", app.entries[ix].text);
    assert!(app.entries[ix].kind == Kind::Tool(ToolState::Failed));
    app.agent_event(0, AgentEvent::ToolUse { id: "c2".into(), name: "Bash".into(), input: json!({ "command": "cat .env" }) });
    app.agent_event(0, AgentEvent::ToolResult { id: "c2".into(), is_error: true, text: "collab's rule: .env is private".into() });
    let ix = app.entries.iter().rposition(|e| e.text.starts_with("Bash cat")).unwrap();
    assert!(app.entries[ix].text.contains("collab's rule") && !app.entries[ix].text.contains("Denied"), "{}", app.entries[ix].text);
    assert!(app.ask_calls.is_empty() && app.denied.is_empty());
}

/// One stream event of a Write 300 lines in: its next line, the view,
/// the ops Tern and the web get, and their JSON. The wire bytes go to
/// stderr (2361).
#[test]
#[ignore = "measure with tests/bench-compare.sh"]
fn live_write_event_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    use tern_sdk::reconcile::Doc;

    let mut app = app();
    app.tern = true;
    let mut call = member_types::PartialCall::new("Write");
    write_piece(&mut app, &mut call, r#"{"file_path":"src/new.rs","content":"fn start() {}"#, true);
    for n in 0..300 {
        write_piece(&mut app, &mut call, &format!(r#"\n    let value_{n} = compute({n}, \"text\");"#), false);
    }
    let mut doc = Doc::from_view(app.view()).unwrap();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").expect("set loop count").parse().unwrap();
    let mut wire = 0;
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for k in 0..n {
        write_piece(&mut app, &mut call, &format!(r#"\n    let more_{k} = compute({k}, \"text\");"#), false);
        let next = Doc::from_view(app.view()).unwrap();
        wire += serde_json::to_vec(&doc.ops(&next, "s1")).unwrap().len();
        doc = next;
    }
    let took = start.elapsed().as_nanos();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    eprintln!("wire bytes per event: {}", wire as u64 / n.max(1));
    println!("COLLAB_BENCH {allocs} {bytes} {took}");
}
