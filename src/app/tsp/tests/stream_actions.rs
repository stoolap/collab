use super::*;

#[test]
fn a_thought_head_is_its_newest_title_without_bold_marks() {
    use super::super::text::thought_head;
    assert_eq!(thought_head("**A**\n\nbody\n\n**B**\n\nmore"), "B");
    // kept before parts were paragraphs: the titles ran together
    assert_eq!(thought_head("**Measuring****Running tests**"), "Running tests");
    // bold inside a line is no title; no title: the first line
    assert_eq!(thought_head("  plain **x** and **y**\nnext"), "plain **x** and **y**");
    assert_eq!(thought_head("**a** and **b**"), "**a** and **b**");
    assert_eq!(thought_head("****"), "****");
    assert_eq!(thought_head(""), "");
}

#[test]
fn mixed_work_names_its_thoughts_and_tools_without_breaking_order() {
    use crate::runtime::member::AgentEvent;
    let mut app = App::offline(&["alice", "bob"]);
    let call = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
    let thought = "**Checking the guard**\n\nIt holds the stripe.\n\n```text\n**literal**\n```\n\n**Checking output**";
    app.agent_event(0, AgentEvent::Thinking(thought.into()));
    app.agent_event(0, call("1", "ls"));
    app.entry("collab", None, Kind::Info, "A quiet notice.".into(), String::new());
    app.agent_event(0, AgentEvent::Thinking("Now the marker.\n\nCheck its output.".into()));
    app.agent_event(1, call("3", "pwd"));
    app.agent_event(0, call("2", "git status"));
    app.agent_event(0, AgentEvent::Notice("Read this alert.".into()));
    app.agent_event(1, call("4", "ls -l"));
    let main = app.view().regions()[0].unwrap().to_json();
    let nodes = main["c"].as_array().unwrap();
    let kinds: Vec<_> = nodes.iter().map(|n| n["k"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["col", "tool", "text", "col", "tool", "tool", "message", "tool"]);
    assert_eq!(nodes[0]["p"]["chatPart"], "reply");
    let section = &nodes[0]["c"][0];
    assert_eq!(section["p"]["chatPart"], "thought");
    assert_eq!(section["p"]["role"], "omp.thinking");
    assert_eq!(section["p"]["head"], "@alice · Checking output");
    assert_eq!(section["p"]["collapsed"], true);
    assert!(section["p"].get("took").is_none());
    assert_eq!(
        section["c"][0]["p"]["text"],
        "**@alice · Checking the guard**\n\nIt holds the stripe.\n\n```text\n**literal**\n```\n\n**@alice · Checking output**"
    );
    assert_eq!(nodes[1]["p"]["target"], "ls");
    assert_eq!(nodes[1]["p"]["title"], "@alice · Bash");
    assert_eq!(nodes[2]["p"]["chatPart"], "notice");
    assert_eq!(nodes[3]["c"][0]["p"]["head"], "@alice · Now the marker.");
    assert_eq!(nodes[3]["c"][0]["c"][0]["p"]["text"], "@alice · Now the marker.\n\n@alice · Check its output.");
    assert_eq!(nodes[4]["p"]["target"], "pwd");
    assert_eq!(nodes[4]["p"]["title"], "@bob · Bash");
    assert_eq!(nodes[5]["p"]["target"], "git status");
    assert_eq!(nodes[5]["p"]["title"], "@alice · Bash");
    // A warning ends the run; the following work has only one owner, named
    // on its last step.
    assert_eq!(nodes[7]["p"]["title"], "@bob · Bash");

    // The member filter still has both calls and the last call's run badge.
    app.filter = Filter::Agent(0);
    let main = app.view().regions()[0].unwrap().to_json();
    let nodes = main["c"].as_array().unwrap();
    let tools: Vec<_> = nodes.iter().filter(|n| n["k"] == "tool").collect();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[1]["p"]["badges"][0]["text"], "+1");
    assert_eq!(nodes[0]["c"][0]["c"][0]["p"]["text"], thought);
}

#[test]
fn a_run_of_one_owner_names_only_its_last_step() {
    use crate::runtime::member::AgentEvent;
    let call = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
    let done = |id: &str| AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() };
    // each step's name: a thought's head, a tool's title
    let heads = |app: &App| -> Vec<String> {
        let main = app.view().regions()[0].unwrap().to_json();
        main["c"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|n| match n["k"].as_str() {
                Some("tool") => n["p"]["title"].as_str().map(str::to_owned),
                Some("col") => n["c"][0]["p"]["head"].as_str().map(str::to_owned),
                _ => None,
            })
            .collect()
    };
    let mut app = App::offline(&["alice", "bob"]);
    // a thought alone
    app.agent_event(0, AgentEvent::Thinking("Reading the lexer".into()));
    assert_eq!(heads(&app), ["@alice · Reading the lexer"]);
    // a thought, a finished call and a running one: only the last is named
    app.agent_event(0, call("1", "ls"));
    app.agent_event(0, done("1"));
    app.agent_event(0, call("2", "cargo test"));
    assert_eq!(heads(&app), ["Reading the lexer", "Bash", "@alice · Bash"]);
    // it ends: still named
    app.agent_event(0, done("2"));
    assert_eq!(heads(&app), ["Reading the lexer", "Bash", "@alice · Bash"]);
    // a reply ends the run; bob's run after it is named on its own
    app.agent_event(0, AgentEvent::Text("Done.".into()));
    app.agent_event(1, AgentEvent::Thinking("Checking the board".into()));
    app.agent_event(1, call("3", "git status"));
    assert_eq!(heads(&app), ["Reading the lexer", "Bash", "@alice · Bash", "Checking the board", "@bob · Bash"]);
    // a member's filter names none
    app.filter = Filter::Agent(1);
    assert_eq!(heads(&app), ["Checking the board", "Bash"]);
    // nor a session of one member
    let mut app = App::offline(&["alice"]);
    app.agent_event(0, AgentEvent::Thinking("Reading the lexer".into()));
    app.agent_event(0, call("1", "ls"));
    assert_eq!(heads(&app), ["Reading the lexer", "Bash"]);
}

#[test]
fn a_failed_turn_offers_retry_once() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    let failed = |app: &mut App| {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "API Error: 529 Overloaded".into(), retry: ProviderText });
    };
    failed(&mut app);
    let ix = app.entries.iter().rposition(|e| e.topic == "failed").expect("the failed card");
    let card = app.node(ix, false, false).to_json().to_string();
    assert!(card.contains("@alice's turn failed") && card.contains("API Error: 529 Overloaded") && card.contains("\"Retry\""), "{card}");
    // Retry tells it to go on (here queued: it works again), once
    app.agents[0].status = Status::Working;
    app.retry(ix);
    app.retry(ix);
    assert_eq!(app.agents[0].queue.len(), 1);
    assert!(app.agents[0].queue[0].1.contains("Your last turn failed (API Error: 529 Overloaded)"));
    let card = app.node(ix, false, false).to_json().to_string();
    assert!(!card.contains("\"Retry\"") && card.contains("retried") && card.contains(r#""wrap":"none""#) && card.contains(r#""shrink":0"#), "{card}");
    // its turn ends: the queued Retry goes, though the member read past 0
    // (sending fails here: no process)
    app.agents[0].status = Status::Idle;
    assert!(app.agents[0].flush(7, || None).is_err() && app.agents[0].queue.is_empty());
    // a turn the person stopped is no failure
    let before = app.entries.iter().filter(|e| e.topic == "failed").count();
    app.agents[0].stopped = true;
    failed(&mut app);
    assert_eq!(app.entries.iter().filter(|e| e.topic == "failed").count(), before);
    assert!(!app.agents[0].stopped);
    // a member taken out is not retried
    failed(&mut app);
    let ix = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
    app.agents[0].removed = true;
    app.retry(ix);
    assert_eq!(app.entries[ix].topic, "failed");
}

#[test]
fn both_inbox_details_draw_one_accessible_back_action() {
    for web in [false, true] {
        for failure in [false, true] {
            let mut app = App::offline(&["bob"]);
            app.tern = true;
            app.surface.browser = web;
            let kind = if failure { Kind::Error } else { Kind::Post { to_me: true } };
            let i = app.entry("bob", Some(7), kind, "Which way?".into(), String::new());
            app.panel = Some((Panel::Inbox, 0));
            app.read(Some(i));
            let view = app.view();
            let panel = view.regions()[2].unwrap().child_nodes()[0].to_json();
            let end = keyed(&panel, "end");
            let back_key = if web { "head-start" } else { "end" };
            let start = keyed(&panel, back_key);
            let back = &keyed(start, "back")["p"];
            assert_eq!(back["text"], "");
            assert_eq!(back["icon"], "arrow-left");
            assert_eq!(back["variant"], "quiet");
            assert_eq!(back["aria"], "Back");
            assert_eq!(back["title"], "Back");
            assert!(back["keys"].is_null());
            assert_eq!(keyed(end, "x")["p"]["icon"], "x");
            assert!(!end.to_string().contains("goto-"));
            assert!(!panel.to_string().contains("Show in stream"));
            assert_eq!(panel["p"]["headStart"].as_str(), web.then_some("head-start"));
            let portrait = keyed(start, "portrait");
            if web && !failure {
                assert_eq!(portrait["p"]["attrs"]["aria-hidden"], true);
                assert_eq!(portrait["c"][0]["p"]["seed"], "bob");
                for avatar in [&portrait["c"][0], keyed(&panel["c"][0]["c"][0], "avatar")] {
                    assert_eq!(avatar["p"]["seed"], "bob");
                    assert_eq!(avatar["p"]["variant"], "pixel");
                    assert_eq!(avatar["p"]["palette"], 0);
                }
            } else {
                assert!(portrait.is_null());
                assert!(!panel.to_string().contains("\"palette\""));
            }
            if web {
                assert!(keyed(end, "back").is_null());
            }
            let event = serde_json::json!({"ev":"action","sf":"s1","id":format!("layer.inbox.{back_key}.back"),"act":"click"});
            let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
            let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
            let sf = session.open(SurfaceOptions::inline()).unwrap();
            session.render(sf, view).unwrap();
            let Some(Input::Msg(msg @ Msg::Read(None), _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no Back route") };
            app.on_msg(msg);
            let list = app.view().regions()[2].unwrap().child_nodes()[0].to_json();
            assert_eq!(list["p"]["head"], "My messages");
            assert!(list["p"]["headStart"].is_null());
            assert!(app.reading.is_none());
            app.read(Some(i));
            app.tern_key(KeyEvent::from(KeyCode::Esc));
            assert!(app.reading.is_none());
            assert!(matches!(app.panel, Some((Panel::Inbox, _))));
        }
    }
}

#[test]
fn a_pending_stream_reveal_keeps_its_target_through_a_trim() {
    for survives in [true, false] {
        let mut app = app();
        if survives {
            while app.entries.len() < crate::app::MAX_ENTRIES / 2 {
                app.info("ordinary entry".into());
            }
        }
        let i = app.entry("bob", Some(1), Kind::Post { to_me: true }, "Which way?".into(), String::new());
        let serial = app.entries[i].serial;
        while app.entries.len() < crate::app::MAX_ENTRIES {
            app.info("ordinary entry".into());
        }
        let pending = app.on_msg(Msg::Goto(i)).reveal.unwrap();
        let id = format!("main.{serial}");
        assert_eq!(app.reveal_target(pending).as_deref(), Some(id.as_str()));
        // The event loop drains incoming entries after the click and before it draws.
        app.info("newest".into());
        assert_eq!(app.reveal_target(pending), survives.then_some(id), "survives={survives}");
    }
}

#[test]
fn an_inbox_row_reads_its_drawn_entry_after_a_trim() {
    for survives in [false, true] {
        for redraw in [false, true] {
            stale_stream_action("read", survives, redraw);
        }
    }
}

#[test]
fn a_retry_button_retries_only_its_drawn_entry_after_a_trim() {
    for survives in [false, true] {
        for redraw in [false, true] {
            stale_stream_action("retry", survives, redraw);
        }
    }
}

#[test]
fn a_tool_toggle_opens_only_its_drawn_entry_after_a_trim() {
    for survives in [false, true] {
        for redraw in [false, true] {
            stale_stream_action("unfold", survives, redraw);
        }
    }
}

fn stale_stream_action(action: &str, survives: bool, redraw: bool) {
    use crate::app::MAX_ENTRIES;
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    for agent in &mut app.agents {
        agent.status = Status::Working;
    }
    let pad = |app: &mut App, n| {
        while app.entries.len() < n {
            app.info("ordinary entry".into());
            app.entries.last_mut().unwrap().hidden = true;
        }
    };
    let entry = |app: &mut App, member: usize| {
        let who = app.agents[member].name.clone();
        let kind = match action {
            "read" => Kind::Post { to_me: true },
            "retry" => Kind::Info,
            _ => Kind::Tool(ToolState::Ok),
        };
        let i = app.entry(&who, Some(member), kind, format!("entry from {who}"), format!("detail from {who}"));
        if action == "retry" {
            app.entries[i].topic = "failed".into();
        }
        i
    };
    let half = MAX_ENTRIES / 2;
    if survives {
        pad(&mut app, half);
    }
    let target = entry(&mut app, 0);
    let serial = app.entries[target].serial;
    if action == "read" {
        app.panel = Some((Panel::Inbox, 0));
        app.input.set("unsent draft".into());
    }
    let ev = match action {
        "read" => serde_json::json!({"ev":"select","sf":"s1","id":"layer.inbox.posts","item":format!("layer.inbox.posts.{serial}")}),
        "retry" => serde_json::json!({"ev":"action","sf":"s1","id":format!("main.{serial}.retry"),"act":"click"}),
        _ => serde_json::json!({"ev":"toggle","sf":"s1","id":format!("main.{serial}"),"collapsed":false}),
    };
    let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{ev}\x1b\\").into_bytes()]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    if !survives {
        pad(&mut app, half + target);
        entry(&mut app, 1);
    }
    pad(&mut app, MAX_ENTRIES);
    let last_before_trim = app.entries.last().unwrap().serial;
    // If the target is the first survivor, the new append gets its old index.
    if survives {
        entry(&mut app, 1);
    } else {
        app.info("newest".into());
    }
    assert_eq!(app.entries.last().unwrap().serial, last_before_trim + 1);
    assert_eq!(app.entries.iter().filter(|e| e.serial == serial).count(), usize::from(survives));
    assert_eq!(app.entries[target].who, "bob", "the old index must name another live entry");
    if redraw {
        session.render(sf, app.view()).unwrap();
    }
    let msg = session.next(Some(Duration::from_millis(20))).unwrap();
    let route = !redraw || survives;
    match msg {
        Some(Input::Msg(msg, _)) if route => {
            app.on_msg(msg);
        }
        Some(Input::Event(ref event)) if !route => {
            app.discarded_entry_event(event);
            app.discarded_entry_event(event);
        }
        _ => panic!("unexpected route for {ev}: redraw={redraw}, survives={survives}"),
    }
    assert_eq!(app.surface.discarded_entry_actions.len(), usize::from(!survives));
    let expected = (survives && route).then(|| target - half);
    match action {
        "read" => {
            assert_eq!(app.reading, expected, "the old row must not open Bob's conversation");
            assert_eq!(app.input.text(), if expected.is_some() { "" } else { "unsent draft" });
            assert!(matches!(app.panel, Some((Panel::Inbox, _))));
        }
        "retry" => {
            assert!(app.agents[1].queue.is_empty(), "the old button retried Bob");
            assert_eq!(app.agents[0].queue.len(), usize::from(expected.is_some()));
            assert_eq!(app.entries[target].topic, "failed");
        }
        _ => assert_eq!(app.opened, expected.into_iter().collect::<Vec<_>>(), "the old toggle opened the wrong tool"),
    }
}

#[test]
fn a_tern_stream_action_rejects_the_wrong_entry_kind_once() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    app.agents[0].status = Status::Working;
    app.panel = Some((Panel::Inbox, 0));
    let post = app.entry("alice", Some(0), Kind::Post { to_me: true }, "post".into(), String::new());
    let serial = app.entries[post].serial;
    for _ in 0..2 {
        app.on_msg(Msg::Entry(serial, EntryAction::Retry));
        app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    }
    assert!(app.opened.is_empty() && app.agents[0].queue.is_empty());
    assert_eq!(app.surface.discarded_entry_actions, [("retry", serial), ("unfold", serial)].into());
    app.on_msg(Msg::Entry(serial, EntryAction::Read));
    assert_eq!(app.reading, Some(post));
}

/// A failed turn's provider status is a badge between whose turn failed
/// and why, and Copy error copies the row as it shows, masked. A status
/// never passes to a later failure, and a number in the text is none.
#[test]
fn a_failed_turn_shows_its_status_and_copy_error_copies_the_row() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    app.paused = true;
    let fail = |app: &mut App, status: Option<u16>, error: &str| {
        app.agents[0].works();
        app.agents[0].begin_turn();
        if let Some(s) = status {
            app.agent_event(0, AgentEvent::FailStatus(s));
        }
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: Never });
        app.entries.iter().rposition(|e| e.topic == "failed").unwrap()
    };
    let row = |app: &App, i: usize| app.node(i, false, false).to_json();
    let badges = |row: &Value| row["c"].as_array().unwrap().iter().filter(|c| c["k"] == "badge").map(|c| c["p"]["text"].clone()).collect::<Vec<_>>();
    let keys = |v: &Value| v["c"].as_array().unwrap().iter().map(|c| c["p"]["key"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>();
    let owned = |k: &[&str]| k.iter().map(|k| k.to_string()).collect::<Vec<_>>();
    let copy = |app: &mut App, i: usize| {
        let fx = app.on_msg(Msg::Entry(app.entries[i].serial, EntryAction::CopyError));
        let text = app.surface.copied.as_ref().unwrap().1.clone();
        assert_eq!(fx.copy, Some(osc52(&text)));
        text
    };
    let key = "sk-ant-api03-AbCdEf0123456789xyz";
    let first = fail(&mut app, Some(429), &format!("API Error: 429 Rate limited for {key}"));
    let r = row(&app, first);
    assert_eq!(badges(&r), ["429"], "{r}");
    assert!(!r.to_string().contains(key), "{r}");
    assert_eq!(r["p"]["wrap"], true, "the wide transcript can also appear in a narrow panel");
    let order: Vec<&str> = r["c"].as_array().unwrap().iter().map(|c| c["p"]["key"].as_str().unwrap_or_default()).collect();
    assert_eq!(order, ["icon", "who", "code", "head", "retry", "copy-error"], "{r}");
    // the badge parts who and why: no dot after it
    assert_eq!(r["c"][3]["p"]["spans"][0]["t"], "API Error: 429 Rate limited for sk-ant-…[secret]");
    let copied = copy(&mut app, first);
    assert_eq!(copied, format!("@alice's turn failed [429]: {}", app.entries[first].detail));
    assert_eq!(copied, "@alice's turn failed [429]: API Error: 429 Rate limited for sk-ant-…[secret]");

    // a later failure with no status: no badge, whatever its text says
    let second = fail(&mut app, None, "API Error: 529 Overloaded");
    let r = row(&app, second);
    assert!(badges(&r).is_empty());
    // the icon stays beside who when a long why wraps the row
    assert_eq!((keys(&r), keys(&r["c"][0])), (owned(&["line", "retry", "copy-error"]), owned(&["icon", "head"])), "{r}");
    assert_ne!(r["c"][0]["p"]["wrap"], true, "{r}");
    assert_eq!(copy(&mut app, second), "@alice's turn failed: API Error: 529 Overloaded");
    // the first is retried now: its badge and Copy error stay
    assert_eq!(app.entries[first].topic, "retried");
    let r = row(&app, first);
    assert_eq!(badges(&r), ["429"]);
    assert!(r.to_string().contains(r#""t":"retried""#) && r.to_string().contains("Copy error"), "{r}");
    assert!(copy(&mut app, first).starts_with("@alice's turn failed [429]: "));

    // a phone: why takes the whole width under the badge, the buttons a
    // line of their own; a row with no badge keeps why beside who
    app.surface.cols = 48;
    let r = row(&app, first);
    assert_eq!((r["k"].as_str(), keys(&r)), (Some("col"), owned(&["line", "head", "acts"])), "{r}");
    assert_eq!((keys(&r["c"][0]), keys(&r["c"][2])), (owned(&["icon", "who", "code"]), owned(&["retried", "copy-error"])));
    let r = row(&app, second);
    assert_eq!(keys(&r), owned(&["line", "acts"]), "{r}");
    assert_eq!((keys(&r["c"][0]), keys(&r["c"][1])), (owned(&["icon", "head"]), owned(&["retry", "copy-error"])));
    app.surface.cols = 0;

    // a status the process's end took does not reach the next turn's failure
    app.agent_event(0, AgentEvent::FailStatus(503));
    app.agent_event(0, AgentEvent::Exited);
    assert_eq!(app.agents[0].fail_status, None);
    // nor one left over with no end when a new turn begins
    app.agent_event(0, AgentEvent::FailStatus(503));
    app.agents[0].since = None;
    let later = fail(&mut app, None, "connection reset");
    assert!(badges(&row(&app, later)).is_empty());
    // a turn under way keeps the status its request just gave
    app.agents[0].begin_turn();
    app.agent_event(0, AgentEvent::FailStatus(503));
    app.agents[0].begin_turn();
    assert_eq!(app.agents[0].fail_status, Some(503));

    // a side answer's failure says so
    let side = app.entry("alice", Some(0), Kind::Info, "What changed?".into(), "usage limit".into());
    app.entries[side].topic = "btw failed".into();
    assert!(badges(&row(&app, side)).is_empty());
    assert_eq!(copy(&mut app, side), "@alice's side answer failed: usage limit");
}

#[test]
fn a_retry_for_a_live_but_undrawn_entry_is_discarded_once() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    app.agents[0].status = Status::Working;
    let i = app.entry("alice", Some(0), Kind::Info, "failed".into(), "example error".into());
    app.entries[i].topic = "failed".into();
    let serial = app.entries[i].serial;
    let event = serde_json::json!({"ev":"action","sf":"s1","id":format!("main.{serial}.retry"),"act":"click"});
    let wire = format!("\x1b_tsp;e;{event}\x1b\\").into_bytes();
    let fake = Fake(Default::default(), vec![wire.clone(), wire]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    app.entries[i].hidden = true;
    session.render(sf, app.view()).unwrap();
    for _ in 0..2 {
        let Some(Input::Event(event)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("the hidden Retry still has a route") };
        app.discarded_entry_event(&event);
    }
    assert!(app.agents[0].queue.is_empty());
    assert_eq!(app.entries[i].topic, "failed");
    assert_eq!(app.surface.discarded_entry_actions, [("retry", serial)].into());
}

#[test]
fn an_open_tool_keeps_its_identity_and_detail_across_tern_frames() {
    use tern_sdk::{reconcile::Doc, wire::Op};

    let mut app = App::offline(&["alice"]);
    app.tern = true;
    let i = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash ls".into(), "{}\n\n── result ──\nnotes.md".into());
    let serial = app.entries[i].serial;
    for _ in 0..=super::super::cards::WITH_OUTPUT {
        app.info("another entry".into());
        app.entries.last_mut().unwrap().hidden = true;
    }
    assert!(!app.carries(i));
    app.on_msg(Msg::Entry(serial, EntryAction::Unfold(true)));
    let before = Doc::from_view(app.view()).unwrap();
    app.info("another entry".into());
    let after = Doc::from_view(app.view()).unwrap();
    let id = format!("main.{serial}");
    assert!(app.carries(i));
    assert!(app.node(i, false, false).to_json().to_string().contains("notes.md"));
    assert!(after.regions()[0].as_ref().unwrap().children().iter().any(|node| node.id() == id));
    assert!(!before.ops(&after, "s").iter().any(|op| matches!(op, Op::Del { id: gone } if gone == &id)));
}

#[test]
fn an_unseen_failure_and_pending_permission_survive_stream_trims() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "fixture turn error".into(), retry: Never });
    app.agent_event(
        1,
        AgentEvent::Ask {
            request_id: "pending".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    let trim = |app: &mut App| {
        while app.entries.len() < crate::app::MAX_ENTRIES {
            app.info("ordinary entry".into());
        }
        app.info("newest".into());
        assert_eq!(app.entries.len(), crate::app::MAX_ENTRIES / 2 + 1);
    };
    for _ in 0..2 {
        trim(&mut app);
        assert_eq!(app.inbox().len(), 1);
        let ask = app.asks[0];
        assert_eq!(app.entries[ask].ask.as_ref().unwrap().request_id, "pending");
    }
    let (mut out, mut msg) = (String::new(), crate::app::startup::StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:"), "{out:?}");
    let ask = app.asks.pop_front().unwrap();
    app.settle(ask, AskState::Denied);
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=error:"), "{out:?}");

    app.panel = Some((Panel::Inbox, 0));
    let failure = app.inbox()[0].0;
    app.read(Some(failure));
    assert_eq!(app.reading, Some(failure));
    let card = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(card.contains("fixture turn error") && card.contains("\"Retry\""), "{card}");
    assert!(app.inbox().is_empty());
    app.program_status(&mut out, &mut msg);
    assert!(!out.starts_with("\x1b]7501;state=error:"), "{out:?}");
    trim(&mut app);
    assert!(!app.entries.iter().any(|e| e.topic == "failed"));
}

#[test]
fn a_turn_failed_on_a_passing_error_is_retried_on_its_own() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    let (tx, _rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    let failed = |app: &mut App, error: &str| {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: ProviderText });
        app.entries.iter().rposition(|e| e.topic == "failed").unwrap()
    };
    let ix = failed(&mut app, "API Error: 529 Overloaded");
    assert_eq!(app.unseen_failures().count(), 0);
    let card = app.node(ix, false, false).to_json().to_string();
    assert!(card.contains(" · retries at ") && card.contains("\"Retry\""), "{card}");
    // its time comes: it is told to go on, as by Retry (queued: it works)
    app.agents[0].status = Status::Working;
    app.handle(super::super::super::Ev::Retry("alice".into(), 1));
    assert_eq!((app.entries[ix].topic.as_str(), app.agents[0].queue.len()), ("retried", 1));
    assert!(!app.node(ix, false, false).to_json().to_string().contains("retries at"));
    // it fails again: the next try; the first's time coming late does nothing
    let ix = failed(&mut app, "API Error: Connection lost mid-response.");
    app.handle(super::super::super::Ev::Retry("alice".into(), 1));
    assert_eq!(app.entries[ix].topic, "failed");
    // the person pressed Retry first: the timer sends nothing more
    app.agents[0].status = Status::Working;
    app.retry(ix);
    app.handle(super::super::super::Ev::Retry("alice".into(), 2));
    assert_eq!(app.agents[0].queue.len(), 1);
    // a turn that ends well starts the count again
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(!app.events.retries.contains_key("alice"));
    // a turn of its own (a wake) ended since a failure: no retry comes, so
    // the card offers none
    let ix = failed(&mut app, "API Error: 529 Overloaded");
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    let card = app.node(ix, false, false).to_json().to_string();
    assert!(!card.contains("retries at") && !card.contains("\"Retry\""), "{card}");
    // an error a retry would repeat is left to the person
    let ix = failed(&mut app, "API Error: 400 Prompt is too long");
    assert!(!app.node(ix, false, false).to_json().to_string().contains("retries at"));
    assert!(!app.events.retries.contains_key("alice"));
}

#[test]
fn session_info_heads_the_member_sheet_and_a_failed_collab_server_is_said_once() {
    use crate::runtime::member::{AgentEvent, Init};
    let mut app = app();
    let init = |collab: &str| {
        AgentEvent::Init(Init {
            model: "claude-opus-5-5".into(),
            version: "2.1.3".into(),
            mode: "acceptEdits".into(),
            servers: vec![("collab".into(), collab.into()), ("docs".into(), "needs-auth".into())],
            ..Init::default()
        })
    };
    let errors = |app: &App| app.entries.iter().filter(|e| e.kind == Kind::Error).count();
    app.agent_event(0, init("connected"));
    assert_eq!(errors(&app), 0);
    app.open("alice");
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    for want in ["claude-opus-5-5 · v2.1.3 · acceptEdits", r#""collab""#, "docs needs-auth"] {
        assert!(s.contains(want), "{want} missing: {s}");
    }
    // failed: said once, not again each turn it stays so
    app.agent_event(0, init("failed"));
    app.agent_event(0, init("failed"));
    assert_eq!(errors(&app), 1);
    assert!(app.entries.iter().any(|e| e.kind == Kind::Error && e.text.contains("@alice's collab MCP server failed")));
}

#[test]
fn rewind_goes_back_to_before_a_message_with_a_note_and_the_read_then() {
    use crate::{agents::Status, runtime::member::AgentEvent};
    let mut app = app();
    app.tern = true;
    // its read: up to 5 when it was told "first", 7 when that went, 9 since
    app.hub.rewind_to("alice", 0);
    app.hub.set_seen(0, 5);
    app.agents[0].status = Status::Working;
    // before any reply of its own there is nothing to fork at
    app.tell(0, 0, "zero".into());
    app.agent_event(0, AgentEvent::Reply("u1".into()));
    // told mid-turn: it goes after the turn, so its point is the turn's
    // last reply, known at its end
    app.tell(0, 0, "first\nmore".into());
    app.agent_event(0, AgentEvent::Reply("u2".into()));
    // and its read then, what it read in the rest of the turn too
    app.hub.set_seen(0, 7);
    app.agents[0].queue.clear();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.agents[0].status = Status::Working;
    app.hub.set_seen(0, 9);
    app.tell(0, 0, "[collab] #3 @robin wrote to you:\nsecond".into());
    app.agent_event(0, AgentEvent::Reply("u3".into()));
    assert_eq!(app.agents[0].turns.iter().map(|t| t.uuid.as_str()).collect::<Vec<_>>(), ["u2", ""]);
    // one still queued has no point yet
    app.submit("/rewind @alice 1");
    assert!(app.entries.last().unwrap().text.contains("queued for after its turn"));
    assert_eq!(app.agents[0].turns.len(), 2);
    // the picker lists them newest first
    app.submit("/rewind @alice");
    assert!(app.panel == Some((Panel::Rewind(0), 0)));
    let s = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    // a wake by what was said, not its head
    let (second, first) = (s.find("· #3 @robin: second").expect("second"), s.find("· first").expect("first"));
    assert!(second < first, "{s}");
    // 2: before "first"; it is mid-turn, so the fork waits for its end
    app.submit("/rewind @alice 2");
    let a = &app.agents[0];
    assert_eq!((a.rewind_at.as_deref(), a.turns.len()), (Some("u2"), 0));
    let note = a.rewound.as_deref().unwrap();
    assert!(
        note.contains("just before this message of") && note.contains("\"first\"") && note.contains("You hold no task.") && note.contains("HEAD is"),
        "{note}"
    );
    assert_eq!(app.hub.seen("alice"), 7);
    assert!(app.entries.last().unwrap().text.contains("its files stay as they are"));
}

#[test]
fn a_button_is_counted_by_its_name_and_typing_is_not() {
    assert_eq!(button(&Msg::Peek("alice".into())).as_deref(), Some("Peek"));
    assert_eq!(button(&Msg::Entry(7, EntryAction::Retry)).as_deref(), Some("Retry"));
    assert_eq!(button(&Msg::Entry(8, EntryAction::Read)).as_deref(), Some("Read"));
    // a button that does a command is counted as that command
    assert_eq!(button(&Msg::Spend).as_deref(), Some("$"));
    assert_eq!(button(&Msg::Resume).as_deref(), Some("/resume"));
    // Approve writes /review into the composer: counted as it is sent
    assert_eq!(button(&Msg::Review(3, "ok".into())), None);
    for typing in [Msg::Send("hi".into()), Msg::Edit(0, 0, "h".into(), 1, 0), Msg::Submit(None), Msg::Focus] {
        assert_eq!(button(&typing), None);
    }
}

#[test]
fn a_rewind_row_opened_asks_before_it_goes_back() {
    let mut app = app();
    app.tern = true;
    for t in ["first ask", "second ask", "third ask"] {
        app.agents[0].turns.push(crate::agents::Turn { at: "12:00".into(), text: t.into(), seen: 0, uuid: String::new() });
    }
    app.submit("/rewind @alice");
    let picker = |app: &App| app.rewind_picker(0).to_json();
    assert!(picker(&app)["p"].get("confirm").is_none());
    // a click picks a row; opening it asks, the conversation as it is
    app.on_msg(Msg::RewindPick("0".into()));
    assert!(picker(&app)["p"].get("confirm").is_none());
    app.on_msg(Msg::RewindAsk("0".into()));
    let p = picker(&app)["p"].clone();
    assert_eq!((p["confirm"]["act"].as_str(), p["confirm"]["label"].as_str()), (Some("rewind"), Some("Rewind")));
    // it says what goes: the picked one and every newer one
    assert_eq!(p["confirm"]["text"].as_str(), Some("Take @alice back to before this message? It forgets 3 messages: this one and the 2 after it."));
    assert_eq!((p["selected"].as_str(), p["role"].as_str()), (Some("0"), Some("collab.rewind")));
    assert!(app.panel == Some((Panel::Rewind(0), 0)) && app.agents[0].turns.len() == 3);
    app.on_msg(Msg::RewindAsk("2".into()));
    assert_eq!(picker(&app)["p"]["confirm"]["text"].as_str(), Some("Take @alice back to before this message? It forgets this one message."));
    // Keep closes the strip; the picker stays
    app.on_msg(Msg::RewindPick("0".into()));
    assert!(picker(&app)["p"].get("confirm").is_none() && app.panel.is_some());
    // a new /rewind starts with no strip
    app.on_msg(Msg::RewindAsk("1".into()));
    app.submit("/rewind @alice");
    assert!(picker(&app)["p"].get("confirm").is_none());
    // a message after the question: Rewind asks again with the new count
    app.on_msg(Msg::RewindAsk("2".into()));
    app.agents[0].turns.push(crate::agents::Turn { at: "12:01".into(), text: "fourth ask".into(), seen: 0, uuid: String::new() });
    app.on_msg(Msg::Rewind("2".into()));
    assert!(app.panel.is_some() && app.agents[0].turns.len() == 4);
    assert_eq!(
        picker(&app)["p"]["confirm"]["text"].as_str(),
        Some("Take @alice back to before this message? It forgets 2 messages: this one and the 1 after it.")
    );
}

#[test]
fn copy_offers_a_message_and_the_blocks_links_and_shas_in_it() {
    let text =
        "Merged at 22786fe, see https://github.com/stoolap/collab/pull/12.\n```\ncargo test -q\ncargo clippy\n```\nAgain 22786fe; not a sha: deadbeef, 1234567";
    assert_eq!(
        copy_pieces(text),
        [
            ("commit", "22786fe".to_owned()),
            ("link", "https://github.com/stoolap/collab/pull/12".to_owned()),
            ("code", "cargo test -q\ncargo clippy".to_owned())
        ]
    );
    // base64 in OSC 52, padded
    assert_eq!(osc52("hello"), "\x1b]52;c;aGVsbG8=\x1b\\");
    assert_eq!((osc52("ab"), osc52("abc")), ("\x1b]52;c;YWI=\x1b\\".to_owned(), "\x1b]52;c;YWJj\x1b\\".to_owned()));
    let mut app = app();
    app.tern = true;
    app.submit("/copy");
    assert!(app.panel == Some((Panel::Copy, 0)));
    app.entry("bob", Some(0), Kind::Post { to_me: false }, format!("[finding] {text}"), String::new());
    let input = serde_json::to_string_pretty(&serde_json::json!({ "command": "cd x &&\ncargo test" })).unwrap();
    app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash cd x &&".into(), format!("{input}\n\n── result ──\nok"));
    let rows = app.copy_rows();
    // newest first: the command whole, then the post without its kind and what is in it
    assert_eq!((rows[0].1, rows[0].2.as_str(), rows[0].3.as_str()), ("terminal", "$ cd x &&", "cd x &&\ncargo test"));
    assert_eq!((rows[1].1, rows[1].2.as_str()), ("message", "@bob: Merged at 22786fe, see https://github.com/stoolap/collab/pull/12."));
    assert!(rows[1].3.starts_with("Merged at"));
    assert_eq!(rows[2..].iter().map(|r| (r.0.as_str(), r.1)).collect::<Vec<_>>(), [("0.0", "commit"), ("0.1", "link"), ("0.2", "code")]);
    // the picker lists them, the first picked and shown whole
    let picker = app.copy_picker().to_json().to_string();
    assert!(picker.contains("cargo test") && picker.contains("\"copy\""), "{picker}");
    // tern copies a click on the preview itself, with no OSC 52
    let preview = app.copy_picker().to_json()["c"][0].clone();
    assert_eq!((preview["k"].as_str(), preview["p"]["actions"].clone()), (Some("code"), serde_json::json!({"click": "copy", "dblclick": "copy"})));
}

/// Deterministic transcript for Tern's hover and clipboard scenario.
#[test]
#[ignore = "run in a Tern pane"]
fn message_copy_fixture() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.entry("robin", None, Kind::Mine, "Person fixture".into(), String::new());
    app.entry("alice", None, Kind::Post { to_me: false }, "Group fixture".into(), String::new());
    let reply = app.entry("bob", None, Kind::Post { to_me: true }, "[answer] Reply fixture".into(), "Reply fixture".into());
    let folded = app.entry("bob", None, Kind::Text, "Folded fixture\n\nFull closing text".into(), String::new());
    app.entries[folded].fold = true;
    app.entry("alice", None, Kind::Text, "Latest fixture".into(), String::new());
    if std::env::var_os("COPY_INBOX").is_some() {
        app.on_msg(Msg::Inbox);
        app.on_msg(Msg::Read(Some(reply)));
    }
    let mut session = connect().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::inline().title("Message copy").role("omp.session")).unwrap();
    session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
    session.render(sf, app.view()).unwrap();
    std::thread::sleep(Duration::from_secs(20));
}
