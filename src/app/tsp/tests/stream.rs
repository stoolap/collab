use super::*;

#[test]
fn a_reply_streams_while_it_arrives_where_tern_paces_it() {
    let mut app = app();
    app.tern = true;
    let stream = |app: &App| {
        let view = app.view();
        let [Some(main), ..] = view.regions() else { panic!("no main") };
        main.child_nodes().last().unwrap().to_json()["c"].as_array().unwrap().iter().find(|c| c["p"]["key"] == "t").unwrap()["p"]["stream"].clone()
    };
    app.agent_event(0, AgentEvent::Delta("Fixed: the lexer ".into()));
    // a Tern that does not pace: the text as it is
    assert_eq!(stream(&app), serde_json::Value::Null);
    app.surface.pace = true;
    assert_eq!(stream(&app), serde_json::json!(true));
    // The model is done. Tern still writes the final text in the same node.
    app.agent_event(0, AgentEvent::Text("Fixed: the lexer stops at EOF.".into()));
    assert!(app.live[0].is_none());
    assert_eq!(stream(&app), true);
    let now = Instant::now();
    app.surface.replies.submitted(now, None);
    let end = app.surface.replies.next().unwrap();
    assert!(!app.surface.replies.tick(now));
    assert!(app.surface.replies.tick(end));
    assert_eq!(stream(&app), serde_json::Value::Null);
}

#[test]
fn a_thought_keeps_its_fold_and_streams_until_tern_finishes() {
    use crate::runtime::member::Preview;
    let mut app = app();
    app.tern = true;
    app.surface.pace = true;
    let delta = |s: &str| AgentEvent::Preview(Preview::ThoughtDelta(s.into()));
    app.agent_event(0, delta("Inspecting the parser."));
    let row = app.thoughts[0].row.unwrap();
    let thought = |app: &App| app.transcript_node(row, false, false, false).to_json()["c"][0].clone();
    assert_eq!(thought(&app)["p"]["collapsed"], true);
    assert_eq!(thought(&app)["c"][0]["p"]["stream"], true);
    app.filter = Filter::Group;
    app.agent_event(0, delta(" Next I will examine the lexer."));
    let main = |app: &App| app.view().regions()[0].as_ref().unwrap().to_json().to_string();
    assert!(!main(&app).contains("examine the lexer"));
    app.filter = Filter::All;
    assert!(main(&app).contains("examine the lexer"));
    assert_eq!(thought(&app)["p"]["collapsed"], true);
    app.agent_event(0, AgentEvent::Thinking("Inspecting the parser. Next I will examine the lexer.".into()));
    assert!(app.thoughts[0].row.is_none());
    assert_eq!(thought(&app)["c"][0]["p"]["stream"], true);
    app.surface.replies.submitted(Instant::now(), None);
    let next = app.surface.replies.next().unwrap();
    assert!(app.surface.replies.tick(next));
    assert_eq!(thought(&app)["p"]["collapsed"], true);
    assert!(thought(&app)["c"][0]["p"]["stream"].is_null());
}

#[test]
fn browser_marks_an_active_thought_without_advertising_pace() {
    use crate::runtime::member::Preview;
    let mut app = app();
    app.tern = true;
    app.agent_event(0, AgentEvent::Preview(Preview::ThoughtDelta("Check the parser.".into())));
    let row = app.thoughts[0].row.unwrap();
    let thought = |app: &App| app.transcript_node(row, false, false, true).to_json()["c"][0].clone();
    let tern = thought(&app);
    assert!(tern["p"]["live"].is_null());
    assert!(tern["p"]["author"].is_null());
    assert_eq!(tern["c"][0]["p"]["text"], "@alice · Check the parser.");
    app.surface.browser = true;
    assert_eq!(thought(&app)["p"]["live"], true);
    assert_eq!(thought(&app)["p"]["actor"]["text"], "alice");
    assert!(thought(&app)["p"]["author"].is_null());
    assert_eq!(thought(&app)["c"][0]["p"]["text"], "Check the parser.");
    assert!(thought(&app)["c"][0]["p"]["stream"].is_null());
    let unnamed = app.transcript_node(row, false, false, false).to_json();
    assert!(unnamed["c"][0]["p"]["author"].is_null());
    assert_eq!(unnamed["c"][0]["p"]["actor"], thought(&app)["p"]["actor"]);
    app.surface.browser = false;
    assert_eq!(thought(&app), tern);
    app.surface.browser = true;
    app.entries[row].text = "**First** and **last**".into();
    assert_eq!(thought(&app)["c"][0]["p"]["text"], "**First** and **last**");
    app.agent_event(0, AgentEvent::Thinking("**Compare headers**\n\nCheck the parser and lexer.".into()));
    assert!(thought(&app)["p"]["live"].is_null());
    assert_eq!(thought(&app)["c"][0]["p"]["text"], "**Compare headers**\n\nCheck the parser and lexer.");
    app.surface.browser = false;
    assert_eq!(thought(&app)["c"][0]["p"]["text"], "**@alice · Compare headers**\n\nCheck the parser and lexer.");
}

#[test]
fn paced_replies_keep_separate_deadlines_across_tools_and_transcript_trimming() {
    let mut app = app();
    app.tern = true;
    app.surface.pace = true;
    app.info("an old entry".into());
    let first = app.entries.len();
    for part in ["Long ", "answer. ", "One chunk at a time."] {
        app.agent_event(0, AgentEvent::Delta(part.into()));
    }
    app.agent_event(0, AgentEvent::Text("Long answer. One chunk at a time.".into()));
    let first_serial = app.entries[first].serial;
    let now = Instant::now();
    app.surface.replies.submitted(now, None);
    let first_end = app.surface.replies.next().unwrap();

    app.agent_event(0, AgentEvent::ToolUse { id: "tool".into(), name: "Bash".into(), input: serde_json::json!({"command":"true"}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "tool".into(), is_error: false, text: "ok".into() });
    app.agent_event(0, AgentEvent::Delta("The original text. ".repeat(50)));
    app.agent_event(0, AgentEvent::Text(format!("Revised text. {}", "Another sentence. ".repeat(50))));
    let second = app.entries.len() - 1;
    let second_serial = app.entries[second].serial;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.drop_oldest(1);
    let body = |app: &App, at| {
        let node = app.transcript_node(at, false, false, false);
        node.child_nodes().iter().find(|n| n.kind() == "md").unwrap().to_json()
    };
    assert_eq!(app.entries[first - 1].serial, first_serial);
    assert_eq!(app.entries[second - 1].serial, second_serial);
    assert_eq!(body(&app, first - 1)["p"]["stream"], true);
    assert_eq!(body(&app, second - 1)["p"]["stream"], true);
    assert!(body(&app, second - 1)["p"]["text"].as_str().unwrap().starts_with("Revised text."));
    app.surface.replies.submitted(now, None);
    assert!(app.surface.replies.tick(first_end));
    assert_eq!(body(&app, first - 1)["p"]["stream"], serde_json::Value::Null);
    assert_eq!(body(&app, second - 1)["p"]["stream"], true);
    assert!(app.surface.replies.tick(now + Duration::from_secs(3)));
    assert_eq!(body(&app, second - 1)["p"]["stream"], serde_json::Value::Null);
}

#[test]
fn paced_reply_stores_only_the_masked_final_text_and_does_not_survive_a_hidden_pane() {
    let mut app = app();
    app.tern = true;
    app.surface.pace = true;
    app.agent_event(0, AgentEvent::Delta("The draft. ".repeat(100)));
    app.agent_event(0, AgentEvent::Text("The revised reply has token ghp_fixture0123456789abcdef".into()));
    let serial = app.entries.last().unwrap().serial;
    assert!(app.surface.replies.contains(serial));
    let saved = &app.entries.last().unwrap().text;
    assert!(saved.starts_with("The revised reply") && saved.contains("[secret]") && !saved.contains("fixture"));

    let mut visible = true;
    let event = serde_json::json!({"ev":"visible","sf":"s1","visible":false}).as_object().unwrap().clone();
    app.terminal_event(Event::decode(event), "s1", &mut visible);
    assert!(!visible && !app.surface.replies.contains(serial));
    let ix = app.entries.len();
    app.agent_event(0, AgentEvent::Text("While hidden".into()));
    assert!(!app.surface.replies.contains(app.entries[ix].serial));
    assert_eq!(app.entries[ix].text, "While hidden");
}

#[test]
fn discarded_reply_stops_pacing_and_restarted_transcript_keeps_the_complete_reply() {
    use crate::runtime::member::ApiAttempt;
    let dir = tempfile::tempdir().unwrap();
    let mut first = app();
    first.paths.data = dir.path().to_path_buf();
    first.tern = true;
    first.surface.pace = true;
    first.agents[0].works();
    first.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    first.agent_event(0, AgentEvent::Text("Discard this".into()));
    let discarded = first.entries.last().unwrap().serial;
    assert!(first.surface.replies.contains(discarded));
    first.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    assert!(!first.surface.replies.contains(discarded));
    first.agent_event(0, AgentEvent::Text("Keep the whole final reply".into()));
    let kept = first.entries.last().unwrap().serial;
    first.stop_named(&[first.agents[0].name.clone()]);
    first.agent_event(0, AgentEvent::Exited);
    first.keep().unwrap();
    assert!(first.surface.replies.contains(kept));
    let now = Instant::now();
    first.surface.replies.submitted(now, None);
    assert!(first.surface.replies.tick(now + Duration::from_secs(3)));

    let mut resumed = app();
    resumed.paths.data = dir.path().to_path_buf();
    resumed.tern = true;
    resumed.surface.pace = true;
    assert!(resumed.restore());
    let ix = resumed.entries.iter().position(|e| e.text == "Keep the whole final reply").unwrap();
    let node = resumed.transcript_node(ix, false, true, false);
    let body = node.child_nodes().iter().find(|n| n.kind() == "md").unwrap();
    assert_eq!(body.props()["text"], "Keep the whole final reply");
    assert!(!body.props().contains_key("stream"));
    assert!(resumed.entries.iter().all(|e| e.text != "Discard this"));
}

#[test]
fn final_reply_pacing_excludes_terminal_old_tern_and_posts() {
    for (tern, pace) in [(false, false), (true, false), (true, true)] {
        let mut app = app();
        app.tern = tern;
        app.surface.pace = pace;
        app.agent_event(0, AgentEvent::Text("A complete model reply".into()));
        assert_eq!(app.surface.replies.contains(app.entries.last().unwrap().serial), tern && pace);
        let post = app.entry("alice", Some(0), Kind::Post { to_me: false }, "[answer] A complete group post".into(), String::new());
        let node = app.transcript_node(post, false, true, false);
        let body = node.child_nodes().iter().find(|n| n.kind() == "md").unwrap();
        assert!(!body.props().contains_key("stream"));
    }
}

#[test]
fn the_stream_is_drawn_as_messages_and_tool_cards() {
    let mut app = app();
    // collab's notices in a row are one block
    for who in ["@carol", "@dan"] {
        let n = app.entry("collab", None, Kind::Notice, format!("{who} joined"), String::new());
        app.entries[n].topic = "join".into();
    }
    app.entry("carol", None, Kind::Post { to_me: false }, "[finding] hello".into(), "hello".into());
    app.entry(
        "alice",
        Some(0),
        Kind::Tool(ToolState::Failed),
        "Bash cargo test · 5.1s → exit 101: error[E0425]".into(),
        "{}\n\n── result ──\nExit code 101\nCompiling\nerror[E0425]".into(),
    );
    app.entry("robin", None, Kind::Mine, "@alice look".into(), String::new());
    app.input.set("hé".into());
    let view = app.view();
    let [Some(main), Some(dock), _] = view.regions() else { panic!("no main or dock") };
    let kinds: Vec<&str> = main.child_nodes().iter().map(|n| n.kind()).collect();
    assert_eq!(kinds[kinds.len() - 3..], ["message", "tool", "message"]);
    // a message carries its author's avatar, colored from the name
    let carol = main.child_nodes()[kinds.len() - 3].child_nodes();
    assert_eq!((carol[0].kind(), &carol[0].props()["seed"]), ("avatar", &serde_json::json!("carol")));
    // its kind goes by the time, out of the text
    assert!(main.child_nodes()[kinds.len() - 3].props()["time"].as_str().unwrap().ends_with(" · finding"));
    assert_eq!(carol[1].props()["text"], "hello");
    // joins in a row are one work step, as a tool call's
    let joins = &main.child_nodes()[kinds.len() - 4];
    assert_eq!((joins.kind(), &joins.props()["key"]), ("tool", &serde_json::json!(0)));
    assert_eq!(joins.props()["title"], "@carol, @dan joined");
    // one that went wrong stays a card, in its color, between steps
    let n = app.entry("collab", None, Kind::Notice, "@bob sent back task 1 by @carol (Docs: the flow (robin #1)): a finding".into(), String::new());
    app.entries[n].topic = "review".into();
    let n = app.entry("collab", None, Kind::Notice, "@dan left".into(), String::new());
    app.entries[n].topic = "leave".into();
    let view = app.view();
    let tail: Vec<String> = view.regions()[0].unwrap().child_nodes().iter().rev().take(2).map(|n| serde_json::to_string(&n.to_json()).unwrap()).collect();
    assert!(tail[1].contains("sent back") && tail[1].contains(r#""warning""#), "{}", tail[1]);
    assert!(tail[0].contains(r#""k":"tool""#) && tail[0].contains("@dan left"), "{}", tail[0]);
    // and it is a toast too, its head with the task's title under it
    let toast = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "toast").expect("a toast");
    let p = toast.props();
    assert_eq!(
        (&p["text"], &p["sub"], &p["tone"]),
        (&serde_json::json!("@bob sent back task 1 by @carol"), &serde_json::json!("Docs: the flow (robin #1)"), &serde_json::json!("error"))
    );
    // news of a task has no Open: only a message does
    assert!(p.get("action").is_none() && p.get("label").is_none(), "{p:?}");
    // every message can be copied; the latest reply keeps the button up
    let messages: Vec<&Node<Msg>> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "message").collect();
    assert!(messages.iter().all(|m| m.props()["actions"][0]["act"] == "copy"));
    assert_eq!(messages.iter().filter(|m| m.props().get("reveal").is_some_and(|r| r == "always")).count(), 1);
    // green is only for what went through
    for (topic, text, want) in [
        ("merge", "merged collab/bob into master (a..b): 1 file changed", "success"),
        ("merge", "@bob collab/bob does not fast-forward master: rebase it", "warning"),
        ("review", "@bob approved task 1 by @carol", "success"),
        ("review", "@alex cannot review task 1 by @carol; @bob reviews it", "info"),
    ] {
        let n = app.entry("collab", None, Kind::Notice, text.into(), String::new());
        app.entries[n].topic = topic.into();
        assert_eq!(loud(&app.entries[n]).map(|t| serde_json::to_value(t).unwrap()), Some(serde_json::json!(want)), "{text}");
    }
    let tool = &main.child_nodes()[kinds.len() - 2];
    assert_eq!(tool.props()["status"], "error");
    assert_eq!(tool.props()["target"], "cargo test");
    assert_eq!(tool.props()["targetKind"], "command");
    assert_eq!(tool.props()["name"], "bash");
    // the time is tern's timer, not text
    assert_eq!(tool.props()["meta"], serde_json::json!(["@alice"]));
    // the exit code is tern's chip; the output folds under the card, a
    // failure's last lines showing
    assert_eq!(tool.props()["exit"], 101);
    // the error is in those lines, not said again in the head
    assert!(tool.props().get("note").is_none());
    // an older one, its output no longer held, still says it
    let line = tool_line("Bash cargo test → exit 101: error[E0425]");
    assert_eq!(tool_card_parts(Some("alice"), line, ToolStyle::from_heading("Bash", ""), "error", 0, true, false).props()["note"], "error[E0425]");
    assert_eq!((tool.props()["collapsed"].clone(), tool.props()["preview"]["tail"].clone()), (serde_json::json!(true), serde_json::json!(3)));
    assert_eq!(tool.child_nodes()[0].props()["text"], "Compiling\nerror[E0425]");
    assert_eq!(main.child_nodes()[kinds.len() - 1].props()["side"], "end");
    // the person's own message has no face
    assert!(main.child_nodes()[kinds.len() - 1].child_nodes().iter().all(|n| n.kind() != "avatar"));
    let composer = dock.child_nodes().iter().find(|n| n.props().get("role").is_some_and(|r| r == "omp.editor")).expect("composer");
    let [lead, ed, bar] = composer.child_nodes() else { panic!("the composer has a hidden lead before its editor and bar") };
    assert_eq!(lead.kind(), "col");
    assert_eq!(lead.props()["hidden"], true);
    assert!(lead.child_nodes().is_empty());
    assert_eq!(bar.props()["role"], "omp.composer.bar");
    assert_eq!(ed.kind(), "editor");
    assert_eq!(ed.props()["text"], "hé");
    assert_eq!(ed.props()["cursor"], 2);
    // the task panel and the picked item of the / list show over the stream
    app.panel = Some((Panel::Tasks, 0));
    app.input.set("/".into());
    app.pick = 1;
    let view = app.view();
    let dock = view.regions()[1].unwrap();
    let kinds: Vec<&str> = dock.child_nodes().iter().map(|n| n.kind()).collect();
    assert_eq!(kinds, ["toast", "row", "col", "col"]);
    // the panel is a sheet at the right that a click outside closes
    let layer = view.regions()[2].expect("the layer");
    let sheet = &layer.child_nodes()[0];
    assert_eq!(
        (sheet.kind(), &sheet.props()["side"], &sheet.props()["actions"]["outside"]),
        ("overlay", &serde_json::json!("right"), &serde_json::json!("close"))
    );
    // the list rises from the composer's caret, over the stream, not in the dock
    let ac = &layer.child_nodes()[1];
    assert_eq!((ac.kind(), &ac.props()["anchor"]), ("overlay", &serde_json::json!({"caret": EDITOR})));
    let list = &ac.child_nodes()[0].child_nodes()[0];
    assert_eq!(list.props()["selected"], format!("{LIST}.1"));
    assert!(list.props()["max"].is_object());
    // the members card says what each holds
    let mut t = String::new();
    app.hub.add_task("Docs: the merge flow", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the panel", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the poll", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Fix the build", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("Docs: the tray", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.drop_task(2, "robin", "not needed", &mut t)).unwrap();
    app.hub.add_task("Fix the docs", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(3, "alice", &mut t)).unwrap();
    // the board as a checklist: a task with parts is a phase, a part
    // that left the board still counts in its ring; newest first
    // throughout, whatever their state
    app.panel = Some((Panel::Tasks, 0));
    let view = app.view();
    let list = view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0].props().clone();
    assert_eq!(list["phases"][0]["title"], "task 1 · open · Docs: the merge flow");
    let items: Vec<(&str, &str)> =
        list["phases"][0]["items"].as_array().unwrap().iter().map(|i| (i["text"].as_str().unwrap(), i["status"].as_str().unwrap())).collect();
    assert_eq!(items, [("5 · Docs: the tray", "pending"), ("3 · Docs: the poll", "active"), ("2 · Docs: the panel", "dropped")]);
    assert_eq!(list["phases"][1]["title"], "other tasks");
    assert_eq!(
        (&list["phases"][1]["items"][0]["text"], &list["phases"][1]["items"][1]["text"]),
        (&serde_json::json!("6 · Fix the docs"), &serde_json::json!("4 · Fix the build"))
    );
    // a task's measurements in its note, first to last, once their
    // notice comes: no board line changed (poll 11)
    for (task, name, value, unit) in [(3, "q6", 12.5, Some("ms")), (3, "q6", 9.0, Some("ms")), (3, "q6", 7.25, Some("ms")), (6, "rows", 40.0, None)] {
        app.hub.add_metric(task, "alice", name, value, unit, None, None).unwrap();
    }
    app.posted(crate::runtime::hub::Posted {
        id: 90,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "metric".into(),
        body: "@alice measured task 3".into(),
        mentions: vec![],
        about: Default::default(),
    });
    let view = app.view();
    let list = view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0].props().clone();
    assert_eq!(list["phases"][0]["items"][1]["note"], "@alice · q6 12.5 → 7.25 ms (3)");
    assert_eq!(list["phases"][1]["items"][0]["note"], "rows 40");
    // a done card charts each measurement its task has more than one of
    let n = app.entry("collab", None, Kind::Notice, "@alice finished task 3 (faster); @bob reviews it".into(), String::new());
    app.entries[n].topic = "done".into();
    let card = app.node(n, false, false).to_json();
    let chart = card.to_string();
    assert!(chart.contains(r#""kind":"line""#) && chart.contains(r#""summary":"q6 12.5 → 7.25 ms (3)""#) && chart.contains(r#""unit":"ms""#), "{chart}");
    assert!(chart.contains(r#"{"value":12.5},{"value":9.0},{"value":7.25}"#), "{chart}");
    // ones measured since, once their notice comes, are read again
    for v in [3.0, 2.0] {
        app.hub.add_metric(9, "alice", "size", v, Some("MB"), None, None).unwrap();
    }
    app.posted(crate::runtime::hub::Posted {
        id: 91,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "metric".into(),
        body: "@alice measured task 9".into(),
        mentions: vec![],
        about: Default::default(),
    });
    let later = app.entry("collab", None, Kind::Notice, "@alice finished task 9 (smaller); @bob reviews it".into(), String::new());
    app.entries[later].topic = "done".into();
    assert!(app.node(later, false, false).to_json().to_string().contains(r#"{"value":3.0},{"value":2.0}"#));
    // one measured once draws no chart
    let one = app.entry("collab", None, Kind::Notice, "@alice finished task 6 (rows); @bob reviews it".into(), String::new());
    app.entries[one].topic = "done".into();
    assert!(!app.node(one, false, false).to_json().to_string().contains(r#""kind":"line""#));
    // closed, the board is a pill over the composer, from the same phases
    app.panel = None;
    let view = app.view();
    let dock: Vec<&Node<Msg>> = view.regions()[1].unwrap().child_nodes().iter().collect();
    // at the right of omp's activity row, over the tray and the composer
    let hud = dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.hud.activity"))).expect("the activity row");
    assert!(hud < dock.iter().position(|n| n.props().get("role") == Some(&serde_json::json!("omp.editor"))).unwrap());
    let pill = dock[hud].child_nodes().last().expect("the pill");
    assert_eq!((pill.kind(), &pill.props()["mode"], &pill.props()["role"]), ("checklist", &serde_json::json!("hud"), &serde_json::json!("omp.hud.todo")));
    assert_eq!(pill.props()["phases"], list["phases"]);
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.panel = Some((Panel::Members, 0));
    let view = app.view();
    let card = &view.regions()[2].unwrap().child_nodes()[0];
    assert_eq!((card.kind(), &card.props()["title"]), ("picker", &serde_json::json!("Members")));
    // Claude's models by its company's mark, none of the codex wrapper's;
    // a click on one switches the member to it
    let s = card.to_json().to_string();
    assert!(!s.contains("openai/") && s.contains(r#"{"text":"opus","icon":"provider:anthropic"}"#), "{s}");
    app.on_msg(Msg::SetModel(0, "haiku".into()));
    assert_eq!(app.agents[0].model.as_deref(), Some("haiku"));
    app.on_msg(Msg::SetModel(0, "default".into()));
    // the picked member, the first, is a tern agent row in the preview: state, the task it holds, the tool it runs, its stats
    app.agents[0].status = crate::agents::Status::Working;
    app.agents[0].since = Some(Instant::now());
    app.agents[0].doing = Some("Bash cargo test".into());
    (app.agents[0].context, app.agents[0].window) = (50_000, 200_000);
    // a branch even with the main checkout says so too, as the ratatui panel
    app.branches.insert("alice".into(), (0, 0));
    let view = app.view();
    let preview = &view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0];
    let alice = preview.child_nodes().iter().find(|n| n.kind() == "agent").expect("the member row");
    let p = serde_json::to_string(alice.props()).unwrap();
    for want in [
        r#""name":"@alice""#,
        r#""status":"running""#,
        r#""task":"task 1 (@alice) Docs: the merge flow""#,
        r#""context":0.25"#,
        r#""tool":{"name":"bash","intent":"cargo test"}"#,
    ] {
        assert!(p.contains(want), "{want} missing: {p}");
    }
    let row = alice.to_json().to_string();
    assert!(row.contains(r#"{"t":"context 25% (50k of 200k tokens) · collab/alice even with the main checkout","s":"dim"}"#), "{row}");
    // its other task under it, dim too
    assert!(row.contains(r#"{"t":"task 3 ⊂ 1 (@alice) Docs: the poll","s":"dim"}"#), "{row}");
    // no role, no word; its role as tern's agent type
    assert!(!p.contains(r#""agent":"#), "{p}");
    app.hub.set_roles(vec![("alice".into(), crate::runtime::hub::Role::Writer)]);
    let view = app.view();
    let preview = &view.regions()[2].unwrap().child_nodes()[0].child_nodes()[0];
    let alice = preview.child_nodes().iter().find(|n| n.kind() == "agent").expect("the member row");
    assert_eq!(alice.props()["agent"], "writer");
    app.hub.set_roles(Vec::new());
    // as omp's model selector: the members in the rail,
    // and the picked one's models as rows, the one it runs on checked
    let props = |app: &App| app.view().regions()[2].unwrap().child_nodes()[0].props().clone();
    let p = props(&app);
    let rail: Vec<_> = p["scopes"].as_array().unwrap().iter().map(|s| s["label"].as_str().unwrap().to_owned()).collect();
    assert_eq!(rail, app.agents.iter().map(|a| format!("@{}", a.name)).collect::<Vec<_>>());
    assert_eq!((&p["scope"], &p["current"], &p["selected"]), (&serde_json::json!("alice"), &serde_json::json!(["default"]), &serde_json::json!("default")));
    let models: Vec<_> = p["items"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert!(models.into_iter().eq(app.picker_models().map(|(m, _)| m)));
    assert!(p.get("strip").is_none(), "{p:?}");
    // a member picked in the rail that is gone: the first again
    app.agents[0].model = Some("opus".into());
    app.crew = Some("gone".into());
    let p = props(&app);
    assert_eq!((&p["scope"], &p["current"]), (&serde_json::json!("alice"), &serde_json::json!(["opus"])));
    // an open poll shows in the status bar and the task panel
    app.submit("/poll Sub-agents? | yes | no");
    app.panel = Some((Panel::Tasks, 0));
    let view = app.view();
    let [_, Some(dock), Some(layer)] = view.regions() else { panic!("no dock or layer") };
    let (dock, layer) = (serde_json::to_string(&dock.to_json()).unwrap(), serde_json::to_string(&layer.to_json()).unwrap());
    assert!(dock.contains("poll 1 · vote · Sub-agents?") && layer.contains("**poll 1** · 0/0 voted"), "{dock}\n{layer}");
}
#[test]
fn only_completed_member_pipe_tables_use_the_stream_width() {
    let mut app = app();
    app.tern = true;
    app.surface.pace = true;
    let table = "| Module | Provider |\n| --- | :---: |\n| Terminal | Tern |";
    for (body, variant) in [
        (table.to_owned(), "auto"),
        ("a short reply".to_owned(), "bubble"),
        ("a | b\nordinary prose".to_owned(), "bubble"),
        ("a | b | c\n--- | ---".to_owned(), "bubble"),
        (format!("````md\n```\n{table}\n````"), "bubble"),
        (format!("~~~md\n{table}\n~~~"), "bubble"),
        ("    | a | b |\n    | --- | --- |".to_owned(), "bubble"),
        (r"a \| example | b".to_owned() + "\n---|---", "auto"),
    ] {
        let ix = app.entry("alice", Some(0), Kind::Text, body, String::new());
        assert!(app.entries[ix].wide_table.get().is_none());
        let msg = app.transcript_node(ix, false, true, true);
        assert_eq!(msg.props()["variant"], variant);
        assert_eq!(msg.props()["actions"][0]["act"], "copy");
        assert_eq!(app.entries[ix].wide_table.get(), Some(&(variant == "auto")));
    }
    app.agent_event(0, AgentEvent::Delta(table.into()));
    let ix = app.live[0].unwrap();
    let message = app.transcript_node(ix, false, true, true);
    assert_eq!(message.props()["variant"], "bubble");
    assert_eq!(message.child_nodes().iter().find(|n| n.kind() == "md").unwrap().props()["stream"], true);
    app.agent_event(0, AgentEvent::Text(table.into()));
    let message = app.transcript_node(ix, false, true, true);
    assert_eq!(message.props()["variant"], "bubble");
    assert!(app.entries[ix].wide_table.get().is_none());
    let now = Instant::now();
    app.surface.replies.submitted(now, None);
    assert!(app.surface.replies.tick(now + Duration::from_secs(3)));
    let message = app.transcript_node(ix, false, true, true);
    assert_eq!(message.props()["variant"], "auto");
    assert_eq!(message.child_nodes().iter().find(|n| n.kind() == "md").unwrap().props()["text"], table);

    let post = app.entry("bob", Some(1), Kind::Post { to_me: true }, format!("[answer] {table}"), String::new());
    app.unread.push(post);
    let message = app.transcript_node(post, false, true, true);
    assert_eq!(message.props()["variant"], "auto");
    assert_eq!(message.props()["status"], "for you");
    assert_eq!(message.props()["reveal"], "always");
    assert_eq!(message.child_nodes().iter().find(|n| n.kind() == "md").unwrap().props()["text"], table);
}

#[test]
fn member_messages_use_the_stream_width_only_when_the_pane_is_narrow() {
    let mut app = app();
    let body = "Plain text.\n\n- A list item.\n\n```rust\nlet c = next_char();\n```";
    let post = app.entry("alice", Some(0), Kind::Post { to_me: false }, body.into(), String::new());
    let quoted = "> A note from Alice.\n\nHere is my reply.";
    let reply = app.entry("bob", Some(1), Kind::Text, quoted.into(), String::new());
    let mine = app.entry("robin", None, Kind::Mine, "Keep both tests.".into(), String::new());
    for (cols, variant) in [(0, "bubble"), (47, "auto"), (150, "bubble")] {
        app.surface.cols = cols;
        let view = app.view();
        let main = view.regions()[0].unwrap();
        let message = |i: usize| main.child_nodes().iter().find(|n| n.kind() == "message" && n.props()["key"] == app.entries[i].serial).unwrap();
        for (i, who) in [(post, "@alice"), (reply, "@bob")] {
            assert_eq!(message(i).props()["variant"], variant);
            assert_eq!(message(i).props()["author"], who);
            assert_eq!(message(i).props()["continued"], false);
        }
        assert!(message(reply).child_nodes().iter().any(|n| n.kind() == "md" && n.props()["text"] == quoted));
        assert_eq!(message(mine).props()["side"], "end");
        assert_ne!(message(mine).props().get("variant").and_then(|v| v.as_str()), Some("auto"));
    }
}

#[test]
fn a_message_for_the_person_stands_out() {
    let mut app = app();
    let post = |id: i64, to: &str, body: &str| crate::runtime::hub::Posted {
        id,
        author: "bob".into(),
        kind: "question".into(),
        body: body.into(),
        mentions: vec![to.into()],
        about: Default::default(),
    };
    app.posted(post(1, "robin", "@robin which way?\nthe second line"));
    app.posted(post(2, "carol", "@carol ok"));
    let view = app.view();
    let dock = view.regions()[1].unwrap();
    // a toast says who wrote, its first line under it
    let toast = dock.child_nodes().iter().find(|n| n.kind() == "toast").expect("a toast");
    let p = toast.props();
    assert_eq!(
        (&p["text"], &p["sub"], &p["tone"]),
        (&serde_json::json!("@bob wrote to you"), &serde_json::json!("@robin which way?"), &serde_json::json!("info"))
    );
    // the message says it is for the person until read; the other does not
    let stream = view.regions()[0].unwrap();
    let main = stream.to_json().to_string();
    assert_eq!(main.matches(r#""status":"for you""#).count(), 1, "{main}");
    // and it has collab's quiet accent bar, no yellow, the other not
    assert_eq!(main.matches(FOR_ME).count(), 1, "{main}");
    let text = stream.child_nodes()[0].child_nodes().iter().find(|n| n.kind() == "md").unwrap();
    assert_eq!(text.props()["role"].as_str(), Some(FOR_ME));
    // both posts in a bubble, as the person's own are
    assert_eq!(main.matches(r#""variant":"bubble""#).count(), 2, "{main}");
    assert!(SHEET.contains(FOR_ME) && SHEET.contains("font-size: 14px") && SHEET.contains("border-left: 2px solid var(--sf-c-accent)"));
    // a member's Copy stays where tern puts it, under its message: moved
    // beside it, tern 0.9.55 left it at the row's far right
    assert!(!SHEET.contains(".sf-msg-foot"));
    // the stream's text is tern's own 13px: 12 and 12.5 were too small
    assert!(!SHEET.contains(".sf-message, .sf-tool:not(.ask-card), .sf-card"));
    assert!(!SHEET.contains("var(--warn) r g b"));
    // the seg shows its tone on a bell, and a click goes to it; first
    // under the prompt
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json();
    let seg = &bar["c"][0]["c"][0];
    assert_eq!((&bar["c"][0]["p"]["key"], &seg["p"]["key"]), (&serde_json::json!("extras"), &serde_json::json!("unread")), "{bar}");
    assert_eq!(seg["p"]["spans"], serde_json::json!([{ "t": "messages · 1 new", "s": "warning" }]));
    // tern's inbox icon in the icon slot, as the other segs have theirs, the seg in the warning tone
    assert_eq!((&seg["p"]["icon"], &seg["p"]["tone"]), (&serde_json::json!("inbox"), &serde_json::json!("warning")), "{seg}");
    // its key is in its hover tip, not on the bar
    assert_eq!(seg["p"]["title"], "My Messages  Ctrl+P");
    // a click on it opens the person's inbox: the posts to it, newest first
    app.posted(post(3, "robin", "@robin and this?"));
    app.panel = Some((Panel::Inbox, 0));
    let view = app.view();
    let sheet = view.regions()[2].expect("the layer").child_nodes()[0].to_json();
    assert_eq!(sheet["p"]["head"], "My messages");
    assert_eq!(sheet["p"]["side"], "right");
    assert_eq!(sheet["p"]["size"], "md");
    // not modal, as the Tasks sheet: a modal one pauses the stream's animations
    assert_eq!(sheet["p"]["modal"], serde_json::Value::Null);
    assert_eq!(sheet["p"]["actions"]["outside"], "close");
    assert!(!SHEET.contains("collab.inbox"));
    // Ctrl+P closes it, and opens it again
    let ctrl_p = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
    app.tern_key(ctrl_p);
    assert!(app.panel.is_none());
    app.tern_key(ctrl_p);
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    // Tern hides key hints in phone mode. The close button needs visible text.
    let close = keyed(keyed(&sheet, "end"), "x");
    assert_eq!(close["k"], "button");
    assert_eq!(close["p"]["text"], "esc");
    assert_eq!(close["p"]["title"], "Close");
    assert_eq!(close["p"]["aria"], "Close");
    assert!(close["p"]["keys"].is_null() && close["p"]["icon"].is_null(), "{close}");
    let event = concat!("\x1b_tsp;e;", r#"{"ev":"action","sf":"s1","id":"layer.inbox.end.x","act":"click"}"#, "\x1b\\");
    let fake = Fake(Default::default(), [event.as_bytes().to_vec()].into());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for inbox close") };
    assert!(matches!(msg, Msg::ClosePanel));
    app.on_msg(msg);
    assert!(app.panel.is_none());
    // a mail list: who and the kind, the first line, "new" while unread,
    // and a dot before its who in bold
    let posts = keyed(&sheet, "posts")["c"].as_array().unwrap();
    let rows: Vec<(&str, &str, bool, &str, &str)> = posts
        .iter()
        .map(|p| {
            let label = &p["p"]["label"];
            (
                label[0]["t"].as_str().unwrap(),
                label[1]["t"].as_str().unwrap(),
                label[1]["s"] == "strong",
                p["p"]["detail"].as_str().unwrap(),
                p["p"]["value"][0]["t"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, [("● ", "@bob · question", true, "and this?", "new"), ("● ", "@bob · question", true, "which way?", "new")]);
    let newest = app.entries.len() - 1;
    // sending a message in tern reads none of them: My messages does;
    // closed, as Enter on its list opens a row
    app.tern = true;
    app.panel = None;
    app.input.set("@bob on it".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.unread.len(), 2);
    app.panel = Some((Panel::Inbox, 0));
    // a click on one reads it whole in the sheet, read
    app.read(Some(newest));
    assert!(!app.unread.contains(&newest) && app.unread.len() == 1);
    let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
    let s = sheet.to_string();
    for want in [r#""author":"@bob""#, "question", "@robin and this?"] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // Keep the controls in the head and the reply below the scrolling thread.
    assert_eq!(sheet["p"]["side"], "right");
    assert_eq!(keyed(&sheet, "thread")["k"], "scroll");
    assert_eq!(keyed(&sheet, "foot")["p"]["placeholder"], "Reply to @bob");
    let wire = tern_sdk::reconcile::Doc::from_view(app.view()).unwrap();
    let overlay = &wire.regions()[2].as_ref().unwrap().children()[0];
    assert_eq!(overlay.props()["foot"], REPLY);
    assert!(overlay.children().iter().any(|node| node.id() == REPLY && node.kind() == "editor"));
    // Only the reply recipient's suggestion appears, without the address.
    let now = Instant::now();
    app.remember_suggestion("bob", "either way", now);
    app.remember_suggestion("alice", "wrong reply", now);
    let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
    assert_eq!(keyed(&sheet, "foot")["p"]["placeholder"], "⇥ Tab  either way");
    app.ghosts.clear();
    // Back returns to the list.
    app.read(None);
    assert!(app.view().regions()[2].unwrap().to_json().to_string().contains(r#""label":[{"t":"@bob · question","s":"muted"}]"#));
    app.goto(newest);
    assert!(app.panel.is_none());
    // with nothing unread the seg stays, quiet: the inbox is always a click away
    app.next_mention();
    assert_eq!(app.sel, Some(0));
    let view = app.view();
    assert!(!view.regions()[0].unwrap().to_json().to_string().contains("for you"));
    let bar = app.composer_bar(true, Vec::new(), None, None).to_json();
    let seg = &bar["c"][0]["c"][0];
    assert_eq!((&seg["p"]["text"], seg["p"].get("tone")), (&serde_json::json!("messages"), None));
    assert_eq!(seg["p"]["icon"], "inbox");
    // the reply under a post read whole takes the keys; sent, it names
    // the post and quotes it without waking anyone
    // a draft in the composer waits aside, not sent as the reply, and
    // the composer does not show the reply too
    app.panel = Some((Panel::Inbox, 0));
    app.input.set("half a draft".into());
    app.read(Some(newest));
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    for c in "yes, @carol".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    let dock = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(!dock.contains("yes, @carol") && !dock.contains("half a draft"), "{dock}");
    // nor whom it goes to: the reply goes to the post's writer
    assert!(!dock.contains(r#""key":"to""#), "{dock}");
    app.key(KeyEvent::from(KeyCode::Enter));
    let sent: Vec<String> = rx.try_iter().map(|p| p.body).collect();
    assert_eq!(sent, ["@bob re #3 (\"and this?\"): yes, @carol"]);
    // sent, the conversation stays open: the reply joins it, and so
    // does bob's answer to that, read as it comes; the draft still aside
    assert!(app.reading == Some(newest) && app.input.is_empty());
    app.posted(crate::runtime::hub::Posted { author: "robin".into(), kind: "say".into(), ..post(4, "bob", &sent[0]) });
    app.posted(post(5, "robin", "@robin re #4 carol agrees"));
    assert_eq!(app.thread(newest), [newest, newest + 1, newest + 2]);
    assert!(!app.unread.contains(&(newest + 2)));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["@robin and this?", r#""author":"you","side":"end""#, r#""text":"yes, @carol""#, "carol agrees"] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // the reply without its head: the conversation says what it answers
    assert!(!s.contains("re #3 (") && s.contains(r#""text":"carol agrees""#), "{s}");
    // the next reply answers bob's newest
    assert_eq!(app.replying().map(|e| e.post), Some(5));
    // the list: a row a conversation, its newest post and how many
    app.read(None);
    assert_eq!(app.input.text(), "half a draft");
    let s = app.view().regions()[2].unwrap().to_json().to_string();
    assert!(s.contains("@bob · question · 3 messages") && s.contains("carol agrees") && !s.contains("and this?"), "{s}");
    // "re #N" and re://N name what a post answers, as a word of its own
    assert_eq!([text::answers("ok, re #12 and re #3"), text::answers("x (re://7)"), text::answers("more #5")], [Some(12), Some(7), None]);
    // a reply's head, of one name, goes in a conversation; the quote's
    // end is the last `"): ` within its reach, a reply's own stays
    let long = format!("@bob re #3 (\"{}…\"): {}f(\"x\"): ok", "q".repeat(60), "w".repeat(10));
    let heads =
        ["@robin re #4547: yes", "@bob re #3 (\"a \"): b\"): yes", "@robin re #4 yes", "@robin @bob re #4: yes", "@robin yes", "@robin re #x: yes", &long];
    let want = ["yes", "yes", "yes", "@robin @bob re #4: yes", "@robin yes", "@robin re #x: yes", &format!("{}f(\"x\"): ok", "w".repeat(10))];
    assert_eq!(heads.map(text::unheaded), want);
    // a post left unanswered gives the draft back too
    app.read(Some(newest));
    app.key(KeyEvent::from(KeyCode::Char('x')));
    // Esc in it goes back to the list, as Back does
    assert_eq!(app.tern_key(KeyEvent::from(KeyCode::Esc)).caret, Some(EDITOR));
    assert!(app.reading.is_none() && app.panel == Some((Panel::Inbox, 0)));
    assert_eq!(app.input.text(), "half a draft");
    // Esc on the list closes it
    app.tern_key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn a_compaction_is_a_rule_across_the_stream() {
    let mut app = app();
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 370_110, after: 0, summary: None });
    let e = app.entries.last().unwrap();
    assert_eq!((e.topic.as_str(), e.text.as_str()), ("compacted", "@alice's context was compacted (it was full; 370K tokens before)"));
    let r = app.node(app.entries.len() - 1, false, false).to_json();
    assert_eq!((&r["k"], &r["p"]["label"]), (&serde_json::json!("rule"), &serde_json::json!(e.text)));
    // no count given: none shown
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: None });
    assert_eq!(app.entries.last().unwrap().text, "@alice's context was compacted (asked)");
    let metrics = |app: &App| app.hub.measured(|m| m.iter().map(|m| (m.task, m.name.clone(), m.values.clone())).collect::<Vec<_>>()).unwrap();
    // one collab asked for: its numbers on the member's last finished task
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 180_000, after: 40_000, summary: None });
    assert_eq!(app.entries.last().unwrap().text, "@alice's context was compacted (asked; 180K → 40K tokens)");
    assert!(metrics(&app).is_empty(), "no finished task: nothing kept");
    app.hub
        .write(|s| {
            s.add_task(1, "t", "alice", None, None)?;
            s.claim(1, "alice", &mut String::new())?;
            s.done(1, "alice", None, None, &mut String::new())
        })
        .unwrap();
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 180_000, after: 40_000, summary: None });
    let kept = [(1, "context after".to_owned(), vec![40_000.0]), (1, "context before".to_owned(), vec![180_000.0])];
    assert_eq!(metrics(&app), kept);
    // one Claude Code did on its own is not collab's to weigh
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 300_000, after: 50_000, summary: None });
    assert_eq!(metrics(&app), kept);
}

#[test]
fn compaction_summaries_are_local_and_only_render_when_open() {
    let mut app = app();
    let data = tempfile::tempdir().unwrap();
    app.paths.data = data.path().into();
    let summary = "First step\nSecond step";
    let event = || AgentEvent::Compacted { auto: false, before: 180_000, after: 40_000, summary: Some(summary.into()) };
    app.tern = false;
    app.agent_event(0, event());
    assert!(app.entries.last().unwrap().compaction.is_none());
    app.tern = true;
    app.agent_event(0, event());
    let i = app.entries.len() - 1;
    let serial = app.entries[i].serial;
    let node = |app: &App| app.node(i, false, false).to_json();
    let closed = node(&app);
    assert_eq!(closed["k"], "section");
    let head = closed["p"]["head"].to_string();
    assert!(head.contains("@alice's context was compacted (asked; 180K → 40K tokens)"));
    assert!(head.contains(&app.surface.clock(&app.entries[i].at)));
    assert_eq!(closed["p"]["collapsed"], true);
    assert!(!closed.to_string().contains("First step"));
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    let open = node(&app);
    assert_eq!(open["p"]["collapsed"], false);
    assert_eq!(open["c"][0]["k"], "md");
    assert_eq!(open["c"][0]["p"]["run"], false);
    assert!(open.to_string().contains("First step\\nSecond step"), "{open}");
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(false)));
    assert_eq!(node(&app), closed);
    app.keep().unwrap();
    for kept in std::fs::read_dir(data.path()).unwrap() {
        assert!(!std::fs::read_to_string(kept.unwrap().path()).unwrap().contains("First step"));
    }
    app.drop_oldest(i + 1);
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    assert!(app.entries.is_empty());
}

#[test]
fn a_compaction_summary_masks_a_key_before_the_utf8_cut() {
    let mut app = app();
    app.tern = true;
    // A raw byte cut would retain only a few digits, too few for the mask.
    let summary = format!("{} sk-proj-123456789012345678901234567890 {}", "é".repeat(4078), "é".repeat(30));
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: Some(summary) });
    let i = app.entries.len() - 1;
    let summary = app.entries[i].compaction.as_ref().unwrap();
    assert!(!summary.text.contains('1'));
    assert!(summary.truncated);
    assert!(summary.text.len() <= 8 * 1024);
    app.on_msg(Msg::Entry(app.entries[i].serial, EntryAction::Unfold(true)));
    let open = app.node(i, false, false).to_json();
    assert_eq!(open["c"][1]["k"], "text");
    assert!(open["c"][1].to_string().contains("Summary truncated"));
}

#[test]
fn a_compaction_summary_cannot_load_an_image() {
    let mut app = app();
    app.tern = true;
    for (summary, kind) in [
        ("![Image][remote]\n\n[remote]: https://example.invalid/resource", "text"),
        ("<IMG SRC='/tmp/fixture.png'>", "text"),
        ("<Picture><SOURCE srcset='image.png'></Picture>", "text"),
        ("### Fix\n\n- Use `Vec<T>` when `a < b`.", "md"),
    ] {
        app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0, summary: Some(summary.into()) });
        let i = app.entries.len() - 1;
        app.on_msg(Msg::Entry(app.entries[i].serial, EntryAction::Unfold(true)));
        assert_eq!(app.node(i, false, false).to_json()["c"][0]["k"], kind);
    }
}

#[test]
fn compacted_and_restarted_labels_wrap_and_keep_the_time_in_a_narrow_pane() {
    let mut app = app();
    for topic in ["compacted", "restarted"] {
        let i = app.entry("alice", Some(0), Kind::Info, format!("A long {topic} label that does not fit on a narrow pane"), String::new());
        app.entries[i].topic = topic.into();
        let time = app.surface.clock(&app.entries[i].at);
        app.surface.cols = 50;
        let narrow = app.node(i, false, false).to_json();
        assert_eq!(narrow["k"], "text");
        assert_eq!(narrow["p"]["wrap"], "word");
        assert!(narrow.to_string().contains(&time));
        app.surface.cols = 80;
        let wide = app.node(i, false, false).to_json();
        assert_eq!(wide["k"], "rule");
        assert_eq!(wide["p"]["time"], time);
    }
}

#[test]
#[ignore = "capture in a Tern pane"]
fn compaction_summary_fixture() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let restarted = app.entry("collab", None, Kind::Info, "collab started again".into(), String::new());
    app.entries[restarted].topic = "restarted".into();
    app.agent_event(0, AgentEvent::Text("The parser passes the first checks. The saved fixture still needs a second case.".into()));
    app.agent_event(
        0,
        AgentEvent::Compacted {
            auto: false,
            before: 180_000,
            after: 40_000,
            summary: Some("### Parser checks\n\n- The parser keeps line numbers on errors.\n- The `blank_line` fixture is next.".into()),
        },
    );
    app.agent_event(1, AgentEvent::Compacted { auto: true, before: 123_000, after: 0, summary: None });
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Compaction summaries").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    app.surface.cols = session.caps().cols;
    session.render(sf, app.view()).unwrap();
    while let Ok(Some(event)) = session.next(Some(Duration::from_secs(12))) {
        let cols = session.caps().cols;
        let resized = cols != app.surface.cols;
        app.surface.cols = cols;
        if let Input::Msg(msg, _) = event {
            app.on_msg(msg);
            session.render(sf, app.view()).unwrap();
        } else if resized {
            session.render(sf, app.view()).unwrap();
        }
    }
}

#[test]
fn stream_actor_marks_use_the_browser_palette_even_without_named_rows() {
    use crate::store::About;
    use serde_json::json;

    let mut app = app();
    app.member_palette.insert("alice".into(), 3);
    let read = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Read report.txt".into(), String::new());
    let write = app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Write report.txt".into(), String::new());
    app.entries[write].preparing = Some(12);
    let task = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Agent review".into(), String::new());
    app.entries[task].sub = Some(("reviewer".into(), "Checking the report".into()));
    let thought = app.entry("alice", Some(0), Kind::Thinking, "Check the report.".into(), String::new());
    let ask = app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Bash\ngit log".into(), String::new());
    let receipt = app.entry("alice", Some(0), Kind::Info, "turn ended".into(), "1 tool call".into());
    app.entries[receipt].topic = "receipt".into();
    let note = app.entry("collab", None, Kind::Notice, "@alice claimed task 1: Check".into(), String::new());
    app.entries[note].about = About::of("alice", Some(1), None);
    let joins = ["alice", "bob"].map(|who| {
        let i = app.entry("collab", None, Kind::Notice, format!("@{who} joined"), String::new());
        app.entries[i].topic = "join".into();
        i
    });

    for named in [false, true] {
        app.surface.browser = false;
        let tool = app.transcript_node(read, false, false, named);
        assert!(tool.props().get("actor").is_none());
        assert_eq!(tool.props()["title"], if named { "@alice · Read" } else { "Read" });
        assert_eq!(tool.props()["meta"], if named { json!([]) } else { json!(["@alice"]) });
        assert!(app.transcript_node(thought, false, false, named).child_nodes()[0].props().get("actor").is_none());
        assert!(app.transcript_node(receipt, false, false, named).child_nodes()[0].props().get("actor").is_none());
        let notice = app.notice_steps(&[note]);
        assert_eq!(notice[0].props()["title"], "@alice · claimed task 1: Check");
        assert!(notice[0].props().get("actor").is_none());
        assert!(notice[0].props().get("chatPart").is_none());

        app.surface.browser = true;
        let mark = json!({"text":"alice", "seed":"alice", "variant":"pixel", "palette":3});
        for i in [read, write, task, ask] {
            let tool = app.transcript_node(i, false, false, named);
            assert_eq!(tool.props()["actor"], mark);
            assert!(!tool.props()["title"].as_str().unwrap().starts_with('@'));
            assert!(!tool.props()["meta"].to_string().contains("@alice"));
        }
        let preparing = app.transcript_node(write, false, false, named);
        assert!(preparing.props()["meta"].to_string().contains("12"));
        let subagent = app.transcript_node(task, false, false, named);
        assert_eq!(subagent.props()["meta"], json!(["reviewer"]));
        let thinking = app.transcript_node(thought, false, false, named);
        assert_eq!(thinking.child_nodes()[0].props()["actor"], mark);
        assert!(thinking.child_nodes()[0].props().get("author").is_none());
        assert_eq!(app.transcript_node(receipt, false, false, named).child_nodes()[0].props()["actor"], mark);
        let notice = app.notice_steps(&[note]);
        assert_eq!(notice[0].props()["title"], "claimed task 1: Check");
        assert_eq!(notice[0].props()["actor"], mark);
        assert_eq!(notice[0].props()["chatPart"], "notice");
        let joint = app.notice_steps(&joins);
        assert_eq!(joint[0].props()["title"], "@alice, @bob joined");
        assert_eq!(joint[0].props()["chatPart"], "notice");
        assert!(joint[0].props().get("actor").is_none());
    }
}

#[test]
fn closing_notes_only_fold_when_long_in_both_front_ends() {
    let mut app = TerminalApp::offline(&["ann", "bob"]);
    let add = |app: &mut App, who, agent, kind, text: &str, fold| {
        let i = app.entry(who, Some(agent), kind, text.into(), String::new());
        app.entries[i].fold = fold;
        i
    };
    let short_text = format!("See [checks](https://example.invalid/{}) for `test`.", "long-path/".repeat(12));
    let short = add(&mut app, "ann", 0, Kind::Text, &short_text, true);
    let long = add(&mut app, "ann", 0, Kind::Text, "First line.\nSecond line.\nLast detail.", true);
    let reply = add(&mut app, "ann", 0, Kind::Text, "A short ordinary reply.", false);
    let post = add(&mut app, "ann", 0, Kind::Post { to_me: true }, "Direct post.", false);
    let other = add(&mut app, "bob", 1, Kind::Text, "Other member.", true);
    app.unread.push(post);
    let row = app.node(short, true, true);
    assert_eq!(row.kind(), "row");
    assert_eq!(row.props()["role"], "omp.recap");
    assert_eq!(row.props()["title"], "Closing note");
    assert_eq!(row.child_nodes()[0].props()["name"], "note");
    let note = &row.child_nodes()[1];
    assert_eq!(note.kind(), "md");
    assert_eq!(note.props()["text"], format!("@ann · {short_text}"));
    assert_eq!(app.node(reply, false, false).props()["variant"], "bubble");
    assert_eq!(app.node(post, false, false).props()["status"], "for you");
    let (rows, hits) = app.entry_lines(short, false, 7, 64);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].to_string().contains("ann     · See"));
    assert!(rows[0].to_string().ends_with("See checks for test."));
    let style = rows[0].spans.iter().find(|s| s.content == "See").unwrap().style;
    assert_eq!(style.fg, Some(ratatui::style::Color::DarkGray));
    assert!(style.add_modifier.contains(ratatui::style::Modifier::ITALIC));
    assert!(hits.is_empty());
    let (rows, hits) = app.entry_lines(long, false, 7, 64);
    assert_eq!(rows.len(), 3);
    assert!(rows[0].to_string().contains("Closing note ▸"));
    assert!(rows[2].to_string().ends_with("Second line."));
    assert!(matches!(hits.as_slice(), [(_, _, _, Msg::Unfold(i, true))] if *i == long));
    app.on_msg(hits[0].3.clone());
    let (rows, hits) = app.entry_lines(long, false, 7, 64);
    assert!(rows[0].to_string().contains("Closing note ▾"));
    assert!(rows[3].to_string().ends_with("Last detail."));
    app.on_msg(hits[0].3.clone());
    assert_eq!(app.entry_lines(long, false, 7, 64).0.len(), 3);
    assert!(app.entry_lines(post, false, 7, 64).0.iter().any(|r| r.to_string().contains("for you")));
    app.filter = Filter::Agent(0);
    assert!(!app.visible(&app.entries[other]));
    assert!(app.visible(&app.entries[short]));
    let view = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(view.contains("@ann · See") && view.contains("Direct post.") && !view.contains("Other member."));
}

#[test]
fn a_closing_note_after_its_members_message_still_names_them_in_its_card() {
    let mut app = App::offline(&["ann"]);
    app.entry("ann", Some(0), Kind::Text, "Working on it.".into(), String::new());
    let i = app.entry("ann", Some(0), Kind::Text, "Done.\nThe check passes.\nNothing else.".into(), String::new());
    app.entries[i].fold = true;
    let view = app.view();
    let said: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "message").collect();
    assert_eq!(said.len(), 2);
    assert!(said[1].props().get("author").is_none());
    let card = &said[1].child_nodes()[0];
    assert_eq!(card.props()["head"], serde_json::json!([{ "t": "@ann", "s": "strong" }]));
    assert!(card.props()["meta"].as_str().unwrap().starts_with("Closing note · "));
}

#[test]
fn browser_closing_notes_head_their_own_messages() {
    let mut app = App::offline(&["ann"]);
    app.entry("ann", Some(0), Kind::Text, "Working on it.".into(), String::new());
    let i = app.entry("ann", Some(0), Kind::Text, "Done.\nThe check passes.\nNothing else.".into(), String::new());
    app.entries[i].fold = true;
    app.entries[i].at = "14:17".into();
    app.surface.browser = true;
    for (cols, variant) in [(180, "bubble"), (48, "auto")] {
        app.surface.cols = cols;
        let view = app.view();
        let note = view.regions()[0]
            .unwrap()
            .child_nodes()
            .iter()
            .find(|node| node.props().get("role").and_then(serde_json::Value::as_str) == Some("collab.view.closing-note"))
            .unwrap();
        assert_eq!(note.kind(), "message");
        assert_eq!(note.props()["author"], "@ann");
        assert_eq!(note.props()["time"], "14:17 · closing note");
        assert_eq!(note.props()["variant"], variant);
        assert_eq!(note.props()["reveal"], "always");
        assert_eq!(note.props()["continued"], false);
        assert!(note.child_nodes().iter().any(|child| child.kind() == "avatar"));
    }
}

#[test]
fn closing_note_task_reference_is_not_a_markdown_heading() {
    let mut app = TerminalApp::offline(&["ann"]);
    let text = "#1497 tamamlandı.";
    let i = app.entry("ann", Some(0), Kind::Text, text.into(), String::new());
    app.entries[i].fold = true;
    let node = app.node(i, true, false);
    assert_eq!(node.child_nodes()[1].props()["text"], "@ann · #1497 tamamlandı.");
    let (rows, hits) = app.entry_lines(i, false, 7, 64);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].to_string().ends_with(text));
    assert!(hits.is_empty());

    app.entries[i].text = "# Heading".into();
    assert_eq!(app.node(i, true, false).child_nodes()[0].kind(), "card");
    let (rows, hits) = app.entry_lines(i, false, 7, 64);
    assert!(rows[0].to_string().contains("Closing note ▸"));
    assert!(matches!(hits.as_slice(), [(_, _, _, Msg::Unfold(note, true))] if *note == i));
}

#[test]
fn the_closing_note_cutoff_counts_visible_columns_not_pane_width() {
    let mut app = TerminalApp::offline(&["ann"]);
    let i = app.entry("ann", Some(0), Kind::Text, "漢".repeat(32), String::new());
    app.entries[i].fold = true;
    for cols in [42, 100] {
        app.surface.cols = cols;
        assert_eq!(app.node(i, true, false).child_nodes()[1].kind(), "md");
        let (rows, hits) = app.entry_lines(i, false, 7, cols as usize - 8);
        assert_eq!(rows.iter().map(|r| r.to_string().matches('漢').count()).sum::<usize>(), 32);
        assert!(hits.is_empty());
    }
    app.entries[i].text.push('!');
    assert_eq!(app.node(i, true, false).child_nodes()[0].kind(), "card");
    assert_eq!(app.entry_lines(i, false, 7, 64).1.len(), 1);
}
