use super::*;

#[test]
fn keys_for_a_withdrawn_approval_do_not_answer_the_next_card() {
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;

    for (tern, code, modifiers, expected) in [
        (false, KeyCode::Enter, KeyModifiers::NONE, Approval::Once),
        (false, KeyCode::Esc, KeyModifiers::NONE, Approval::Deny),
        (false, KeyCode::Char('a'), KeyModifiers::CONTROL, Approval::Always),
        (false, KeyCode::Char('x'), KeyModifiers::CONTROL, Approval::Deny),
        (true, KeyCode::Char('y'), KeyModifiers::CONTROL, Approval::Once),
        (true, KeyCode::Char('a'), KeyModifiers::CONTROL, Approval::Always),
        (true, KeyCode::Char('x'), KeyModifiers::CONTROL, Approval::Deny),
    ] {
        let mut app = TerminalApp::new(app());
        app.tern = tern;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let first = decision_ask(&mut app, "first");
        let second = decision_ask(&mut app, "second");
        let now = Instant::now();
        let mut draw = |app: &TerminalApp, now| {
            if tern {
                drop(app.view_at(now));
            } else {
                term.draw(|f| app.draw_at(f, now)).unwrap();
            }
        };
        let press = |app: &mut App, now| {
            let key = KeyEvent::new(code, modifiers);
            if tern {
                app.tern_key_at(key, now);
            } else {
                app.key_at(key, now);
            }
        };
        draw(&app, now);
        press(&mut app, now + Duration::from_millis(299));
        assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Empty));
        app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: false }));
        assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        let next = now + Duration::from_secs(1);
        press(&mut app, next);
        assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
        draw(&app, next);
        let early = next + Duration::from_millis(299);
        draw(&app, early); // A redraw does not reset the age of the same card.
        press(&mut app, early);
        assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(app.asks.len(), 1);
        press(&mut app, next + Duration::from_millis(300));
        assert_eq!(second.try_recv(), Ok(expected));
    }
}

#[test]
fn permission_deny_shortcut_preserves_the_draft_and_leaves_ctrl_n_free() {
    for tern in [false, true] {
        let mut app = TerminalApp::new(app());
        app.tern = tern;
        app.input.set("draft".into());
        let answer = decision_ask(&mut app, "first");
        let now = Instant::now();
        if tern {
            drop(app.view_at(now));
        } else {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
            term.draw(|f| app.draw_at(f, now)).unwrap();
        }
        let now = now + Duration::from_millis(300);
        for (letter, modifiers) in [('n', KeyModifiers::CONTROL), ('x', KeyModifiers::CONTROL | KeyModifiers::ALT), ('x', KeyModifiers::CONTROL)] {
            let key = KeyEvent::new(KeyCode::Char(letter), modifiers);
            if tern {
                app.tern_key_at(key, now);
            } else {
                app.key_at(key, now);
            }
            assert_eq!(app.input.text(), "draft");
            let expected =
                if letter == 'x' && modifiers == KeyModifiers::CONTROL { Ok(crate::mcp_tools::Approval::Deny) } else { Err(mpsc::TryRecvError::Empty) };
            assert_eq!(answer.try_recv(), expected);
        }
        app.key_at(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL), now);
        assert_eq!(app.input.text(), "draft", "Ctrl+X still leaves the terminal draft alone without a permission");
    }
}

#[test]
fn choosing_deny_on_a_new_terminal_card_is_not_lost_before_enter() {
    let mut app = TerminalApp::new(app());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let answer = decision_ask(&mut app, "first");
    let now = Instant::now();
    term.draw(|f| app.draw_at(f, now)).unwrap();
    app.key_at(KeyEvent::from(KeyCode::Char('3')), now + Duration::from_millis(299));
    assert_eq!(answer.try_recv(), Err(mpsc::TryRecvError::Empty));
    app.key_at(KeyEvent::from(KeyCode::Enter), now + Duration::from_millis(300));
    assert_eq!(answer.try_recv(), Ok(crate::mcp_tools::Approval::Deny));
}

#[test]
fn tern_shortcut_waits_for_the_cards_own_frame_ack() {
    use crate::app::decision::DecisionFrame;
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;

    let mut app = app();
    app.tern = true;
    let first = decision_ask(&mut app, "first");
    let second = decision_ask(&mut app, "second");
    drop(app.view_for_frame(DecisionFrame::AwaitingAck(1)));
    app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: false }));
    assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    drop(app.view_for_frame(DecisionFrame::AwaitingAck(2)));

    let ack = Instant::now();
    let key = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
    app.ack_decisions(1, ack - Duration::from_secs(1));
    app.tern_key_at(key, ack);
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    // A redraw while the original frame is in flight does not change which ack we need.
    drop(app.view_for_frame(DecisionFrame::AwaitingAck(3)));
    app.ack_decisions(2, ack);
    app.tern_key_at(key, ack + Duration::from_millis(299));
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    app.tern_key_at(key, ack + Duration::from_millis(300));
    assert_eq!(second.try_recv(), Ok(Approval::Deny));
}

#[test]
fn tern_without_frame_tracking_uses_the_draw_time() {
    use crate::app::decision::DecisionFrame;

    let mut app = app();
    app.tern = true;
    let answer = decision_ask(&mut app, "first");
    drop(app.view_for_frame(DecisionFrame::AwaitingAck(1)));
    let now = Instant::now();
    drop(app.view_for_tern(None, now));
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    app.tern_key_at(key, now + Duration::from_millis(299));
    assert_eq!(answer.try_recv(), Err(mpsc::TryRecvError::Empty));
    app.tern_key_at(key, now + Duration::from_millis(300));
    assert_eq!(answer.try_recv(), Ok(crate::mcp_tools::Approval::Once));
}
#[test]
fn a_stale_tern_approval_action_is_not_rebound_to_the_new_card() {
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;

    let mut app = app();
    app.tern = true;
    let first = decision_ask(&mut app, "first");
    let second = decision_ask(&mut app, "second");
    let ids: Vec<_> = app.asks.iter().map(|&i| app.entries[i].serial).collect();
    let action = |serial| {
        let ev = serde_json::json!({"ev":"action","sf":"s1","id":format!("dock.ask{serial}"),"act":"allow"});
        format!("\x1b_tsp;e;{ev}\x1b\\").into_bytes()
    };
    let mut s =
        Session::with_terminal(Fake(Default::default(), vec![action(ids[0]), action(ids[0]), action(ids[1])]), options().record(None)).unwrap().unwrap();
    let sf = s.open(SurfaceOptions::screen()).unwrap();
    let ask_key = |app: &App| {
        app.view().regions()[1]
            .unwrap()
            .child_nodes()
            .iter()
            .find_map(|node| node.props()["key"].as_str().filter(|key| key.starts_with("ask")))
            .unwrap()
            .to_owned()
    };
    assert_eq!(ask_key(&app), ask_key(&app));
    s.render(sf, app.view()).unwrap();
    app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: false }));
    assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    let Some(Input::Msg(msg, _)) = s.next(Some(Duration::from_millis(20))).unwrap() else { panic!("old action should still have its own route") };
    app.on_msg(msg);
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));

    assert_eq!(ask_key(&app), format!("ask{}", ids[1]));
    s.render(sf, app.view()).unwrap();
    let old = s.next(Some(Duration::from_millis(20))).unwrap();
    assert!(matches!(old, Some(Input::Event(Event::Action(_)))));
    assert_eq!(second.try_recv(), Err(mpsc::TryRecvError::Empty));
    let Some(Input::Msg(msg, _)) = s.next(Some(Duration::from_millis(20))).unwrap() else { panic!("new action should route to the new card") };
    app.on_msg(msg);
    assert_eq!(second.try_recv(), Ok(Approval::Once));
}
#[cfg(test)]
#[test]
#[ignore]
fn mcp_card_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = TerminalApp::new(crate::app::staged("mcp-ask").unwrap());
    app.tern = std::env::var_os("TERN_UI").is_some();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = || {
        if app.tern {
            drop(std::hint::black_box(app.view()));
        } else {
            std::hint::black_box(term.draw(|frame| app.draw(frame)).unwrap());
        }
    };
    draw();
    let n = 3000;
    let (a, b, start) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
    for _ in 0..n {
        draw();
    }
    println!(
        "MCP card: {} allocations, {} B, {:?} per frame",
        (crate::ALLOCS.load(Relaxed) - a) / u64::from(n),
        (crate::ALLOC_BYTES.load(Relaxed) - b) / u64::from(n),
        start.elapsed() / n
    );
}

/// An Always Allow notice's arguments, JSON text with a key in it: Tern
/// shows the key's head line, not its body.
#[test]
fn tern_shows_an_always_allow_notice_with_its_key_hidden() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    let args = serde_json::json!({"text": "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n"});
    app.agent_event(0, AgentEvent::McpNotice(format!("fixture · fixture_echo: Allowed by an Always Allow approval. Arguments: {args}")));
    let tern = app.view().regions().into_iter().flatten().map(|n| n.to_json().to_string()).collect::<Vec<_>>().join("\n");
    assert!(tern.contains("Always Allow") && tern.contains("PRIVATE KEY") && tern.contains(super::super::super::secrets::HIDDEN), "{tern}");
    assert!(!tern.contains("MIIEpAIBAAKCAQEA"), "{tern}");
}

#[test]
fn polls_and_news_use_the_same_window_as_native_tool_steps() {
    let mut app = app();
    let poll = app.entry("robin", None, Kind::Mine, "@all poll 1: Sub-agents?".into(), String::new());
    let news = app.entry("collab", None, Kind::Notice, "merged collab/alice into main".into(), String::new());
    app.entries[news].topic = "merge".into();
    let call = |app: &mut App, n| {
        let id = format!("step-{n}");
        let input = serde_json::json!({ "command": format!("printf {n}") });
        app.agent_event(0, AgentEvent::ToolUse { id: id.clone(), name: "Bash".into(), input });
        app.agent_event(0, AgentEvent::ToolResult { id, is_error: false, text: "ok".into() });
    };
    for n in 0..SHOWN - 2 {
        call(&mut app, n);
    }
    assert_eq!(app.poll_at(1), poll);
    assert_eq!(app.toast().map(|(i, ..)| i), Some(news));

    app.agent_event(0, AgentEvent::Thinking("Check the window boundary.".into()));
    let end = app.entries.len() - 1;
    assert_eq!(app.poll_at(1), end);
    assert_eq!(app.toast().map(|(i, ..)| i), Some(news));
    app.filter = Filter::Agent(0);
    assert_eq!(app.poll_at(1), end); // This click clears the filter.
    assert!(app.toast().is_none());

    app.filter = Filter::All;
    call(&mut app, SHOWN - 1);
    assert!(app.toast().is_none());
    let main = app.view().regions()[0].unwrap().to_json().to_string();
    assert!(!main.contains("Sub-agents?") && !main.contains("merged collab/alice"), "old entries must not be drawn");
}

#[test]
fn an_open_poll_is_an_ask_box_until_the_person_votes() {
    let mut app = app();
    app.submit("/poll Sub-agents? | yes | no");
    let card = |app: &App| {
        let view = app.view();
        let ballot = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props().get("key") == Some(&serde_json::json!("ballot"))).cloned();
        ballot.and_then(|b| b.child_nodes().iter().find(|n| n.kind() == "questions").map(|n| n.props().clone()))
    };
    let q = card(&app).expect("a poll card");
    let view = app.view();
    let ballot = view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "ballot").unwrap();
    let foot = ballot.child_nodes().iter().find(|node| node.props()["key"] == "foot").unwrap();
    assert_eq!(foot.props()["justify"], "end");
    assert_eq!(foot.props()["wrap"], true);
    // as wide as the stream, with Later to put it off; its seg brings
    // it back; a raised box with a shadow, as omp's ask
    // popup
    assert!(SHEET.contains("[data-role='collab.choice'] { position: relative; width: 100%; max-width: 880px; margin: 0 auto 6px;"));
    // Use the theme's card background and shadow colors.
    assert!(SHEET.contains("box-shadow: 0 18px 48px rgb(from light-dark(var(--t1), var(--bg-2, var(--page)))"));
    assert!(SHEET.contains("background: color-mix(in srgb, var(--sf-c-accent) 5%, var(--bg-4, var(--card)))"));
    app.put_off.insert(1);
    assert!(card(&app).is_none());
    app.bring(1);
    assert!(card(&app).is_some());
    // a vote brings back the cards put aside
    app.put_off.insert(7);
    // over the composer, as omp's ask, not in the stream where later
    // posts bury it
    let opened = crate::runtime::hub::Posted {
        id: 5,
        author: "robin".into(),
        kind: "poll".into(),
        body: "@all poll 1: Sub-agents?\n1. yes\n2. no".into(),
        mentions: vec!["all".into()],
        about: Default::default(),
    };
    app.posted(opened);
    app.posted(crate::runtime::hub::Posted {
        id: 6,
        author: "alice".into(),
        kind: "say".into(),
        body: "later".into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    let view = app.view();
    assert!(!view.regions()[0].unwrap().to_json().to_string().contains("\"questions\""));
    let first = view.regions()[1].unwrap().child_nodes()[0].props().get("role").cloned();
    assert_eq!(first, Some(serde_json::json!("collab.choice")), "over the activity, the tray and the composer");
    // until voted, it waits in the footer too: a click shows its post,
    // the card over the composer
    let seg = |app: &App| {
        let bar = extras(app);
        bar["c"].as_array().unwrap().iter().find(|s| s["p"]["text"].as_str().unwrap_or_default().starts_with("poll 1")).cloned()
    };
    let s = seg(&app).expect("the poll's seg");
    assert_eq!((&s["p"]["text"], &s["p"]["tone"]), (&serde_json::json!("poll 1 · vote · Sub-agents?"), &serde_json::json!("warning")));
    let post = app.entries.iter().rposition(|e| e.text.contains("@all poll 1:")).unwrap();
    assert_eq!((app.poll_at(1), app.poll_at(9)), (post, app.entries.len() - 1));
    assert_eq!(s["p"]["icon"], "list-checks");
    assert_eq!(q["items"][0]["choices"][1], serde_json::json!({ "value": "2", "label": "no" }));
    assert!(q.get("answers").is_none());
    // Inline has no progress or submit button. Collab draws Vote below it.
    assert_eq!(q["variant"], "inline");
    assert_eq!(q["items"][0]["prompt"], "Sub-agents?");
    assert!(q["hint"].as_str().unwrap().starts_with("poll 1 · "));
    assert!(!SHEET.contains(".q-"));
    // its "Poll" tag, the card, the why, then Later and Vote in the foot
    let foot = |app: &App| {
        let view = app.view();
        let b = view.regions()[1].unwrap().child_nodes()[0].to_json();
        assert_eq!((&b["c"][0]["p"]["text"], &b["c"][3]["c"][0]["p"]["text"]), (&serde_json::json!("Poll"), &serde_json::json!("Later")), "{b}");
        (b["c"][2]["p"].clone(), b["c"][3]["c"][1]["p"].clone())
    };
    let (why, vote) = foot(&app);
    assert_eq!((&why["readonly"], &vote["text"], &vote["disabled"]), (&serde_json::json!(true), &serde_json::json!("Vote"), &serde_json::json!(true)));
    // a post past the last SHOWN is not drawn: its card, and the click,
    // go to the stream's end
    for n in 0..SHOWN {
        app.posted(crate::runtime::hub::Posted {
            id: 7 + n as i64,
            author: "alice".into(),
            kind: "say".into(),
            body: format!("later {n}"),
            mentions: Vec::new(),
            about: Default::default(),
        });
    }
    assert_eq!(app.poll_at(1), app.entries.len() - 1);
    // a pick puts the vote in the composer, the chip shows it picked
    app.tern = true;
    assert_eq!(app.on_msg(Msg::Vote(1, "2".into())).caret, Some(WHY));
    assert_eq!(card(&app).unwrap()["answers"]["1"], "2");
    // picked, the why is written in its field, not the composer
    assert_eq!(app.voting(), Some((1, "/vote 1 2 ".len())));
    // so the composer's send is Vote too; not with the card put off
    assert!(app.why_open());
    app.put_off.insert(1);
    assert!(!app.why_open());
    app.put_off.clear();
    app.input.set("/vote 1 2 small".into());
    let (why, vote) = foot(&app);
    assert_eq!((&why["text"], &why["readonly"], &vote["disabled"]), (&serde_json::json!("small"), &serde_json::json!(false), &serde_json::json!(false)));
    // only None of these asks a why
    assert_eq!(why["placeholder"], "Why (optional)");
    app.input.set("/vote 1 3 ".into());
    assert_eq!(foot(&app).0["placeholder"], "Why none fits (needed)");
    app.input.set("/vote 1 2 small".into());
    let composer = app.view().regions()[1].unwrap().to_json().to_string();
    assert!(!composer.contains("/vote 1 2"), "the composer shows no /vote");
    // a refused vote keeps the pick and the why to mend
    app.input.set("/vote 1 9 small".into());
    assert_eq!(app.on_msg(Msg::Cast(1)).caret, Some(WHY));
    assert_eq!(app.input.text(), "/vote 1 9 small");
    // Vote with no pick waits; with one it votes, no why needed in
    // tern, and the composer is empty again
    app.input.set(String::new());
    assert!(!app.cast());
    app.input.set("/vote 1 2 ".into());
    // a long why pasted is a mark, the vote has it whole
    app.handle(Ev::Paste("one\ntwo\nthree\nfour\nfive\nsix".into()));
    assert_eq!(app.unmarked(app.input.text().to_owned()), "/vote 1 2 one\ntwo\nthree\nfour\nfive\nsix");
    assert_eq!(app.on_msg(Msg::Cast(1)).caret, Some(EDITOR));
    assert!(card(&app).is_none() && app.input.text().is_empty() && app.put_off.is_empty() && app.pasted.is_empty());
    // the only vote closed it: its seg is gone too
    assert!(seg(&app).is_none());
}

#[test]
fn web_poll_card_keeps_its_opener_count_and_vote_state() {
    use crate::store::{Session, init_schema};
    use serde_json::json;

    let db = stoolap::Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let hub = || {
        let hub = crate::runtime::hub::Hub::new(Session::new(db.clone()).unwrap()).unwrap();
        hub.set_person("robin");
        hub.set_roster(vec!["alice".into()]);
        std::sync::Arc::new(hub)
    };
    let mut app = app();
    app.hub = hub();
    app.surface.browser = true;
    let mut out = String::new();
    app.hub.open_poll("alice", "Ship it?", &["yes", "no"], i64::MAX, &mut out).unwrap();
    let card = |app: &App, voted| {
        let view = app.view_for_web(None, Instant::now(), &[]);
        let ball = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.props()["key"] == "ballot").unwrap();
        let ball = ball.to_json();
        assert_eq!(ball["p"]["role"], "collab.view.poll");
        assert_eq!(ball["p"]["poll"], json!({ "id": 1, "voted": voted, "total": 2 }));
        assert_eq!(ball["c"][0]["k"], "avatar");
        assert_eq!(ball["c"][0]["p"]["text"], "alice");
        assert_eq!(ball["c"][1]["p"]["items"][0]["choices"][2]["label"], "None of these");
        assert!(ball["c"][1]["p"].get("hint").is_none());
        ball
    };
    card(&app, 0);
    app.hub.vote(1, "alice", "1", "", &mut out).unwrap();
    card(&app, 1);
    app.hub = hub();
    for (input, placeholder, disabled) in [
        ("", "Pick an option first", true),
        ("/vote 1 1 ", "Why (optional)", false),
        ("/vote 1 3  ", "Why none fits (needed)", true),
        ("/vote 1 3 Later is better", "Why none fits (needed)", false),
    ] {
        app.input.set(input.into());
        let ball = card(&app, 1);
        assert_eq!(ball["c"][2]["p"]["placeholder"], placeholder);
        assert_eq!(ball["c"][3]["c"][1]["p"]["disabled"], disabled);
    }
}

#[test]
fn the_ask_card_counts_the_asks_behind_it() {
    let mut app = app();
    let note = |app: &App| {
        let view = app.view();
        let dock = view.regions()[1].unwrap();
        dock.child_nodes().iter().find(|n| n.kind() == "tool").expect("the ask card").props()["note"].clone()
    };
    for (who, what) in [("alice", "Bash git push"), ("carol", "Bash rm -rf target")] {
        let ix = app.entry(who, None, Kind::Ask(AskState::Pending), what.into(), String::new());
        app.asks.push_back(ix);
    }
    assert_eq!(note(&app), "+1 more · Ctrl+Y allow · Ctrl+A always · Ctrl+X deny");
    app.asks.pop_back();
    assert_eq!(note(&app), "Ctrl+Y allow · Ctrl+A always · Ctrl+X deny");
}

#[test]
fn tern_approval_labels_match_the_terminal_choices() {
    use crate::app::{AGY_COMMAND_ANSWERS, ANSWERS, MCP_ANSWERS, RULE_ANSWERS};
    use serde_json::json;

    for (case, choices) in
        [("default", ANSWERS.as_slice()), ("rule", RULE_ANSWERS.as_slice()), ("antigravity", AGY_COMMAND_ANSWERS.as_slice()), ("mcp", MCP_ANSWERS.as_slice())]
    {
        let mut app = app();
        match case {
            "default" => show_approval(&mut app, &approval_cases()[0]),
            "rule" => app.agent_event(
                0,
                AgentEvent::RuleAsk { request_id: "r1".into(), tool: "Bash".into(), input: json!({"command":"git status"}), rule: "rule".into() },
            ),
            "antigravity" => {
                app.agents[0].harness = crate::harness::Kind::Antigravity;
                app.agent_event(
                    0,
                    AgentEvent::GroupCommandAsk { request_id: "r1".into(), tool: "run_command".into(), input: json!({"CommandLine":"git status"}) },
                );
            }
            "mcp" => {
                let _answer = decision_ask(&mut app, "r1");
            }
            _ => unreachable!(),
        }
        let view = app.view();
        let card = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
        let ask = &card.props()["ask"];
        assert_eq!(app.answers(), choices, "{case}");
        assert_eq!(ask["allow"], choices[0].0, "{case}");
        assert_eq!(ask["deny"], choices.last().unwrap().0, "{case}");
        assert_eq!(ask["always"], choices.iter().find(|c| c.2).map_or(json!(false), |c| json!(c.0)), "{case}");
    }
}

#[test]
fn antigravity_command_card_states_the_scope_of_saved_approval() {
    use crate::app::{AGY_COMMAND_ANSWERS, AGY_COMMAND_WARNING, AgentEvent};
    use serde_json::json;

    let mut app = app();
    app.agents[0].harness = crate::harness::Kind::Antigravity;
    app.agent_event(0, AgentEvent::GroupCommandAsk { request_id: "1".into(), tool: "run_command".into(), input: json!({"CommandLine":"git status"}) });
    let view = app.view();
    let dock = view.regions()[1].unwrap();
    let card = dock.child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
    assert_eq!(card.props()["ask"]["always"], AGY_COMMAND_ANSWERS[1].0);
    assert_eq!(card.props()["ask"]["text"], format!("git status\n\n{AGY_COMMAND_WARNING}"));
    assert!(AGY_COMMAND_ANSWERS[1].0.contains(card.props()["title"].as_str().unwrap()));
}

#[test]
fn a_multiline_collab_post_permission_shows_the_whole_message_in_tern() {
    let mut app = app();
    app.tern = true;
    app.agent_event(
        0,
        crate::runtime::member::AgentEvent::Ask {
            request_id: "p1".into(),
            tool: "mcp__collab__post".into(),
            input: serde_json::json!({"kind": "finding", "body": "First line\nSecond line with the reason"}),
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    let screen = app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(screen.contains("Second line with the reason") && !screen.contains("mcp__collab__"), "{screen}");
}

#[test]
#[ignore = "run in a Tern pane"]
fn approval_card_shot_fixture() {
    use std::io::Write as _;

    let n = std::env::var("APPROVAL_CASE").unwrap().parse::<usize>().unwrap();
    let mut app = TerminalApp::offline(&["alice"]);
    app.tern = std::env::var_os("APPROVAL_TERN").is_some();
    show_approval(&mut app, &approval_cases()[n]);
    let _surface = if app.tern {
        let mut session = connect().unwrap();
        let sf = session.open(SurfaceOptions::inline().title("Approval request").role("omp.session")).unwrap();
        session.stylesheet(sf, "collab", Some(SHEET)).unwrap();
        session.render(sf, app.view()).unwrap();
        Some(session)
    } else {
        let (cols, rows) = crossterm::terminal::size().unwrap();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let text = super::super::super::buffer_text(terminal.backend().buffer(), true);
        let mut stdout = std::io::stdout().lock();
        write!(stdout, "\x1b[2J\x1b[H{}", text.trim_end_matches('\n')).unwrap();
        stdout.flush().unwrap();
        None
    };
    std::thread::sleep(Duration::from_secs(5));
}

#[test]
fn a_collab_permission_uses_the_same_plain_action_in_tern() {
    let mut app = app();
    app.tern = true;
    let input = serde_json::json!({"id": 952, "reopen": true, "note": "A different writer takes it"});
    app.agent_event(
        0,
        crate::runtime::member::AgentEvent::Ask {
            request_id: "c1".into(),
            tool: "mcp__collab__drop".into(),
            input,
            suggestions: serde_json::Value::Null,
            why: String::new(),
        },
    );
    let screen = app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(
        screen.contains("\"title\":\"Return\"")
            && screen.contains("task 952: A different writer takes it")
            && !screen.contains("mcp__collab__")
            && !screen.contains("{\\\"id\\\""),
        "{screen}"
    );
}

/// Tern's MCP card names the server and the tool, not the full name
/// the model calls.
#[test]
fn an_mcp_card_names_the_server_and_the_tool_in_tern() {
    let mut app = app();
    app.tern = true;
    app.agent_event(
        0,
        crate::runtime::member::AgentEvent::McpAsk {
            request_id: "c1".into(),
            tool: "mcp__collab__stoolap__version".into(),
            input: serde_json::json!({}),
            server: "stoolap".into(),
            target: crate::mcp_tools::sent_at("stoolap", "https://mcp.example.invalid/v1", "version"),
            name: "version".into(),
            warning: false,
        },
    );
    let screen = app.view().regions().iter().flatten().map(|n| n.to_json().to_string()).collect::<String>();
    assert!(screen.contains("\"title\":\"stoolap\"") && screen.contains("· version") && !screen.contains("mcp__"), "{screen}");
    assert!(screen.contains("\"always\":\"Always Allow\"") && screen.contains(crate::mcp_tools::APPROVAL_SCOPE), "{screen}");
}

#[test]
#[ignore = "measure one renderer at a time on a quiet core"]
fn permission_frame_cost() {
    use crate::app::{AgentEvent, Value};
    use std::sync::atomic::Ordering::Relaxed;

    let mut app = TerminalApp::offline(&["alice"]);
    app.tern = std::env::var_os("APPROVAL_TERN").is_some();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command":"cargo fmt --check"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut frame = || {
        if app.tern {
            std::hint::black_box(app.view());
        } else {
            std::hint::black_box(terminal.draw(|f| app.draw(f)).unwrap());
        }
    };
    frame();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    let n = 3_000;
    for _ in 0..n {
        frame();
    }
    let elapsed = start.elapsed();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    eprintln!(
        "{:.1} us / {:.1} allocations / {:.1} bytes per frame",
        elapsed.as_secs_f64() * 1e6 / n as f64,
        allocs as f64 / n as f64,
        bytes as f64 / n as f64
    );
}

type ApprovalCase = (crate::harness::Kind, &'static str, &'static str, &'static str, serde_json::Value);

fn approval_cases() -> Vec<ApprovalCase> {
    use crate::harness::Kind::{Antigravity as A, Claude as C, OpenAi as O};
    use serde_json::{Value, json};

    vec![
        (C, "Bash", "Run a command", "cargo fmt --check", json!({"command":"cargo fmt --check"})),
        (O, "Bash", "Run a command", "git status --short", json!({"command":"git status --short"})),
        (A, "run_command", "Run a command", "cargo check", json!({"CommandLine":"cargo check"})),
        (C, "Read", "Read a file", "notes.txt", json!({"file_path":"notes.txt"})),
        (O, "Read", "Read a file", "outside.png", json!({"file_path":"outside.png"})),
        (A, "read_file", "Read a file", "example.rs:2-4", json!({"Path":"example.rs", "StartLine":2,"EndLine":4})),
        (A, "view_file", "Read a file", "", Value::Null),
        (C, "Write", "Write a file", "notes.txt", json!({"file_path":"notes.txt","content":"A note"})),
        (A, "write_file", "Write a file", "notes.txt", json!({"Path":"notes.txt","Content":"A note"})),
        (C, "Edit", "Edit a file", "notes.txt", json!({"file_path":"notes.txt","old_string":"a","new_string":"b"})),
        (A, "edit_file", "Edit a file", "example.rs", json!({"Path":"example.rs"})),
        (
            O,
            "Write",
            "Change files",
            "add notes.txt, delete old.txt",
            json!({"changes":["add notes.txt","delete old.txt"],
            "patch":"*** Begin Patch\n*** Add File: notes.txt\n+note\n*** Delete File: old.txt\n*** End Patch"}),
        ),
        (
            O,
            "Edit",
            "Change files",
            "move a.rs to b.rs",
            json!({"changes":["move a.rs to b.rs"],
            "patch":"*** Begin Patch\n*** Update File: a.rs\n*** Move to: b.rs\n@@\n-old\n+new\n*** End Patch"}),
        ),
        (C, "MultiEdit", "Edit a file in several places", "notes.txt", json!({"file_path":"notes.txt"})),
        (C, "NotebookEdit", "Edit a notebook", "", json!({"notebook_path":"notes.ipynb"})),
        (C, "Grep", "Search file contents", "needle", json!({"pattern":"needle"})),
        (A, "grep_search", "Search file contents", "", Value::Null),
        (C, "Glob", "Find files", "*.rs", json!({"pattern":"*.rs"})),
        (A, "find_by_name", "Find files", "", Value::Null),
        (A, "glob_search", "Find files", "", Value::Null),
        (A, "list_directory", "List a directory", "", Value::Null),
        (C, "WebFetch", "Fetch a web page", "https://example.test/docs", json!({"url":"https://example.test/docs"})),
        (A, "read_url_content", "Fetch a web page", "", Value::Null),
        (C, "WebSearch", "Search the web", "official Rust docs", json!({"query":"official Rust docs"})),
        (A, "search_web", "Search the web", "official Rust docs", json!({"query":"official Rust docs"})),
        (C, "Agent", "Start a subagent", "Inspect tests", json!({"description":"Inspect tests"})),
        (C, "Task", "Start a subagent", "Inspect tests", json!({"description":"Inspect tests"})),
        (C, "TodoWrite", "Update the task list", "", json!({"todos":[]})),
        (A, "update_steps", "Update the task list", "0 steps", json!({"steps":[]})),
        (A, "call_mcp_tool", "Call an MCP tool", "fixture lookup", json!({"ServerName":"fixture","ToolName":"lookup"})),
        (A, "list_resources", "List MCP resources", "fixture", json!({"ServerName":"fixture"})),
        (A, "read_resource", "Read an MCP resource", "fixture doc://notes", json!({"ServerName":"fixture","Uri":"doc://notes"})),
        (A, "Unnamed tool: Read a file\nOther text", r#""Unnamed tool: Read a file\nOther text""#, "", json!({})),
        (C, "unlisted\u{202e}\u{1b}", r#""unlisted\u{202e}\u{1b}""#, "", json!({})),
        (C, "Write", "Write a file", "notes.txt", json!({"file_path":"notes.txt","changes":["delete other"],"patch":"fixture"})),
        (
            O,
            "MultiEdit",
            "Change files",
            "update a.rs, add b.rs",
            json!({"changes":["update a.rs","add b.rs"],
            "patch":"*** Begin Patch\n*** Update File: a.rs\n@@\n-old\n+new\n@@\n-before\n+after\n*** Add File: b.rs\n+note\n*** End Patch"}),
        ),
        (O, "view_image", "Read a file", "outside.png", json!({"file_path":"outside.png"})),
    ]
}

fn show_approval(app: &mut App, (harness, tool, _, _, input): &ApprovalCase) {
    use crate::app::{AgentEvent, Value};
    app.agents[0].harness = *harness;
    let events = if *harness == crate::harness::Kind::Claude {
        crate::harness::claude::events(serde_json::json!({"type":"control_request","request_id":"r1",
            "request":{"subtype":"can_use_tool","tool_name":tool,"input":input}}))
    } else if let Some(patch) = input["patch"].as_str() {
        let event = crate::harness::native::patch::asked("r1".into(), patch, &app.agents[0].dir);
        assert!(matches!(&event, AgentEvent::FileChangeAsk { tool: actual, .. } if actual == tool));
        vec![event]
    } else {
        vec![AgentEvent::Ask { request_id: "r1".into(), tool: (*tool).into(), input: input.clone(), suggestions: Value::Null, why: String::new() }]
    };
    for event in events {
        app.agent_event(0, event);
    }
}

#[test]
fn approval_titles_and_targets_match_across_both_front_ends() {
    let mut app = TerminalApp::offline(&["alice"]);
    for case in approval_cases() {
        let (harness, tool, title, target, input) = &case;
        show_approval(&mut app, &case);
        let ix = *app.asks.front().unwrap();
        let actual = &app.entries[ix].ask.as_ref().unwrap().input;
        if *harness == crate::harness::Kind::OpenAi && input["patch"].is_string() {
            assert_eq!(actual["changes"], input["changes"]);
            assert_eq!(actual["patch"], input["patch"]);
        } else {
            assert_eq!(actual, input);
        }
        let view = app.view();
        let card = view.regions()[1].unwrap().child_nodes().iter().find(|n| n.kind() == "tool").unwrap();
        assert_eq!(card.props()["title"], *title, "{harness:?}/{tool}");
        let icon = match (*title, *tool) {
            ("Read a file", "view_image") => "image",
            ("Run a command", _) => "bash",
            ("Read a file", _) => "read",
            ("Write a file", _) => "write",
            ("Edit a file" | "Edit a file in several places" | "Edit a notebook" | "Change files", _) => "edit",
            ("Search file contents", _) => "grep",
            ("Find files", _) => "glob",
            ("List a directory", _) => "ls",
            ("Fetch a web page" | "Search the web", _) => "web",
            ("Start a subagent", _) => "task",
            ("Update the task list", _) => "todo",
            _ => "",
        };
        if !icon.is_empty() {
            assert_eq!(card.props()["name"], icon, "{harness:?}/{tool}");
        }
        if matches!(icon, "edit" | "write") {
            assert_eq!(card.props()["access"], "write", "{harness:?}/{tool}");
        } else {
            assert!(!card.props().contains_key("access"), "{harness:?}/{tool}");
        }
        if matches!(*tool, "Bash" | "run_command") {
            assert_eq!(card.props()["target"], "", "{harness:?}/{tool}");
            assert_eq!(card.props()["ask"]["text"], *target, "{harness:?}/{tool}");
            assert_eq!(card.props()["command"], *target, "{harness:?}/{tool}");
        } else {
            assert_eq!(card.props()["target"], *target, "{harness:?}/{tool}");
        }
        let lines = app.ask_lines(100).iter().map(|(l, _)| l.to_string()).collect::<Vec<_>>().join("\n");
        assert!(lines.contains(title) && lines.contains(target), "{harness:?}/{tool}: {lines}");
        app.answer(false, false);
    }
    let old = approval_card(Some("alice"), "Bash git status", None, "cancelled");
    assert_eq!(old.props()["title"], "Bash");
    assert_eq!(old.props()["target"], "git status");
    let kept = approval_card(Some("alice"), "Change files\nadd notes.txt, delete old.txt", None, "cancelled");
    assert_eq!(kept.props()["title"], "Change files");
    assert_eq!(kept.props()["target"], "add notes.txt, delete old.txt");
}

/// Tern draws the same card as the terminal: its row is written once, as
/// the card opens, not per frame.
#[test]
fn a_tern_card_drawn_again_keeps_one_asks_row() {
    let mut app = app();
    app.tern = true;
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    assert_eq!(app.asks.len(), 1);
    for _ in 0..3 {
        let _ = app.view();
    }
    app.ask_log.flush();
    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT COUNT(*) FROM asks", 10_000, &mut out)).unwrap();
    assert_eq!(out, "COUNT(*)\n1");
}

#[test]
fn a_tern_question_shares_answers_across_pages_and_sends_once() {
    use super::super::super::question::{Action, OTHER};

    let mut app = super::super::super::preview::staged("question").unwrap();
    app.tern = true;
    app.surface.cols = 36;
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    let id = app.questions[0].id;
    let dock = |app: &App| {
        let view = app.view();
        let dock = view.regions()[1].unwrap().to_json().to_string();
        tern_sdk::reconcile::Doc::from_view(view).unwrap();
        dock
    };
    let mut view = dock(&app);
    for text in ["@alice asks", "Where should the build write its results?", "Easy to inspect and compare.", "Dismiss"] {
        assert!(view.contains(text), "{text} missing: {view}");
    }
    assert!(!view.contains("Allow once"));
    app.on_msg(Msg::Question(id, 0, Action::Toggle(0)));
    let rendered = app.view();
    let question = rendered.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "question").unwrap();
    let foot = question.child_nodes().iter().find(|node| node.props()["key"] == "foot").unwrap();
    assert_eq!(foot.props()["justify"], "end");
    assert_eq!(foot.props()["wrap"], true);
    assert_eq!(foot.child_nodes().iter().map(|node| node.props()["text"].as_str().unwrap()).collect::<Vec<_>>(), ["Clear choice", "Dismiss"]);
    app.on_msg(Msg::Question(id, 0, Action::Go(1)));
    view = dock(&app);
    assert!(view.contains(r#""step":1"#) && view.contains("Checks") && view.contains("Which checks should run before publishing?"));
    assert!(view.contains("Run all three providers with fakes.") && view.contains(r#""submit":"Send answers""#));
    app.on_msg(Msg::Question(id, 1, Action::Send));
    let error_view = app.view();
    let card = error_view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "question").unwrap();
    let body = card.child_nodes().iter().find(|node| node.props()["key"] == "body").unwrap();
    let error = body.child_nodes().iter().find(|node| node.props()["key"] == "error").unwrap();
    let span = &error.props()["spans"][0];
    assert_eq!(span["s"], "error");
    assert!(!span["t"].as_str().unwrap().is_empty());
    assert!(rx.try_recv().is_err());
    app.on_msg(Msg::Question(id, 1, Action::Toggle(0)));
    app.on_msg(Msg::Question(id, 1, Action::Toggle(1)));
    app.input.set("Keep this group draft".into());
    assert_eq!(app.on_msg(Msg::Question(id, 1, Action::EditOther)).caret, Some(OTHER));
    let editor = dock(&app);
    assert!(app.tern_question_editing() && editor.contains("\"readonly\":true"));
    let editor_view = app.view();
    let card = editor_view.regions()[1].unwrap().child_nodes().iter().find(|node| node.props()["key"] == "question").unwrap();
    let foot = card.child_nodes().iter().find(|node| node.props()["key"] == "foot").unwrap();
    assert_eq!(foot.props()["justify"], "end");
    assert_eq!(foot.props()["wrap"], true);
    app.on_msg(Msg::Question(id, 1, Action::EditText { from: 0, to: 0, text: "Clippy 🙂".into(), cursor: 9, len: 0 }));
    app.on_msg(Msg::Question(id, 1, Action::EditText { from: 0, to: 0, text: "stale".into(), cursor: 5, len: 0 }));
    assert!(dock(&app).contains("Clippy 🙂") && !dock(&app).contains("stale"));
    app.select_question_text();
    app.paste_question("old");
    assert!(dock(&app).contains(r#""text":"old""#));
    app.select_question_text();
    assert!(app.question_edit_key(KeyEvent::from(KeyCode::Char('x'))));
    assert!(dock(&app).contains(r#""text":"x""#));
    for key in [KeyCode::Backspace, KeyCode::Delete] {
        app.select_question_text();
        assert!(app.question_edit_key(KeyEvent::from(key)));
        app.paste_question("Clippy 🙂");
        assert!(dock(&app).contains(r#""text":"Clippy 🙂""#));
    }
    app.select_question_text();
    assert!(app.question_edit_key(KeyEvent::from(KeyCode::Left)));
    assert!(app.question_edit_key(KeyEvent::from(KeyCode::Char('!'))));
    app.on_msg(Msg::Send("Do not send the group draft".into()));
    assert!(rx.try_recv().is_err());
    app.on_msg(Msg::Question(id, 1, Action::SaveOther));
    assert!(!app.tern_question_editing());
    assert_eq!(app.input.text(), "Keep this group draft");
    app.on_msg(Msg::Question(id, 1, Action::Go(0)));
    assert!(dock(&app).contains(r#""answers":{"0":"0","1":["0","1","other"]}"#));
    app.on_msg(Msg::Question(id, 0, Action::Go(1)));
    let view = dock(&app);
    assert!(view.contains(r#""answers":{"0":"0","1":["0","1","other"]}"#));
    assert!(view.contains("Other: Clippy !🙂"));
    // Submit uses the app draft even if the event omits the Other value.
    let submit = serde_json::json!({"ev":"action", "sf":"s1", "id":"dock.question.body.options1", "act":"submit", "value":{"0":"0", "1":["0","1"]}});
    let fake = Fake(Default::default(), [format!("\x1b_tsp;e;{submit}\x1b\\").into_bytes()].into());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("native submit did not route") };
    app.on_msg(msg);
    app.on_msg(Msg::Question(id, 1, Action::Send));
    assert!(!dock(&app).contains(r#""key":"question""#));
    let answer = rx.try_recv().unwrap();
    assert_eq!(answer.mentions, ["alice"]);
    assert_eq!(answer.body, format!("The user answered question #{id}.\nStorage:\n- Text files\nChecks:\n- Format\n- Tests\n- Other:\nClippy !🙂"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn tern_choice_events_pick_and_clear_radio_and_checkbox_rows() {
    use super::super::super::question::Action;

    let mut app = super::super::super::preview::staged("question").unwrap();
    app.tern = true;
    let change = |page: usize, value: Value| serde_json::json!({"ev": "change", "sf": "s1", "id": format!("dock.question.body.options{page}"), "item": page.to_string(), "value": value});
    let action = |page: usize, act: &str| serde_json::json!({"ev": "action", "sf": "s1", "id": format!("dock.question.body.options{page}"), "item": page.to_string(), "act": act});
    let click = |id: &str| serde_json::json!({"ev": "action", "sf": "s1", "id": id, "act": "click"});
    let id = app.questions[0].id;
    let view = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    app.on_msg(Msg::Question(id, 0, Action::Other(" \t".into())));
    let dock = view(&app);
    assert!(dock.contains(r#""answers":{}"#));
    assert_eq!(dock.matches(r#""required":true"#).count(), 2);
    assert_eq!(dock.matches(r#"{"value":"other","label":"Other…"}]"#).count(), 2, "Other must be the last choice: {dock}");

    let picks = [
        (change(0, serde_json::json!("other")), 0, r#"{"0":"other"}"#),
        (click("dock.question.foot.clear"), 0, "{}"),
        (change(0, serde_json::json!("0")), 0, r#"{"0":"0"}"#),
        (click("dock.question.foot.clear"), 0, "{}"),
        (change(0, serde_json::json!("1")), 0, r#"{"0":"1"}"#),
        (action(0, "next"), 1, r#"{"0":"1"}"#),
        (action(1, "back"), 0, r#"{"0":"1"}"#),
        (action(0, "next"), 1, r#"{"0":"1"}"#),
        (change(1, serde_json::json!(["0"])), 1, r#"{"0":"1","1":["0"]}"#),
        (change(1, serde_json::json!(["0", "other"])), 1, r#"{"0":"1","1":["0","other"]}"#),
        (change(1, serde_json::json!(["0", "1", "other"])), 1, r#"{"0":"1","1":["0","1","other"]}"#),
        (change(1, serde_json::json!(["1", "other"])), 1, r#"{"0":"1","1":["1","other"]}"#),
        (change(1, serde_json::json!(["1"])), 1, r#"{"0":"1","1":["1","other"]}"#),
        (click("dock.question.foot.clear"), 1, r#"{"0":"1","1":["1"]}"#),
    ];
    let events = picks.iter().map(|(event, ..)| format!("\x1b_tsp;e;{event}\x1b\\").into_bytes());
    let fake = Fake(Default::default(), events.collect());
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    for (event, step, answers) in picks {
        session.render(sf, app.view()).unwrap();
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for {event}") };
        app.on_msg(msg);
        match &event["value"] {
            value if value == "other" => {
                assert!(app.tern_question_editing());
                app.paste_question("Scratch folder\nSecond line");
                app.on_msg(Msg::Question(id, 0, Action::SaveOther));
                assert!(view(&app).contains("Other: Scratch folder…") && !view(&app).contains("Second line"));
            }
            value if value == &serde_json::json!(["0", "other"]) => {
                assert!(app.tern_question_editing());
                app.paste_question("Clippy");
                app.on_msg(Msg::Question(id, 1, Action::SaveOther));
            }
            value if value == &serde_json::json!(["1"]) => {
                assert!(app.tern_question_editing());
                assert!(view(&app).contains("Clippy"));
                app.on_msg(Msg::Question(id, 1, Action::BackOther));
            }
            _ => assert!(!app.tern_question_editing()),
        }
        let dock = view(&app);
        assert!(dock.contains(&format!(r#""step":{step}"#)), "{dock}");
        assert!(dock.contains(&format!(r#""answers":{answers}"#)), "{dock}");
    }
}

#[test]
fn a_tern_question_waits_behind_permission_and_can_be_dismissed() {
    use super::super::super::question::Action;

    let mut app = super::super::super::preview::staged("question").unwrap();
    app.tern = true;
    app.submit("/poll Run checks? | yes | no");
    let id = app.questions[0].id;
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command":"cargo fmt --check"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let order = |app: &App| {
        app.view().regions()[1]
            .unwrap()
            .child_nodes()
            .iter()
            .filter_map(|n| match n.props().get("key")?.as_str()? {
                key if key.starts_with("ask") => Some("ask"),
                "question" => Some("question"),
                "ballot" => Some("ballot"),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(order(&app), ["ask", "ballot"]);
    app.answer(false, false);
    assert_eq!(order(&app), ["question", "ballot"]);
    app.on_msg(Msg::Question(id, 0, Action::Close));
    assert_eq!(order(&app), ["ballot"]);
    assert_eq!(rx.try_recv().unwrap().body, format!("The user closed question #{id} without an answer."));
}
