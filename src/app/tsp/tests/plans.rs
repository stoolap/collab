use super::*;

#[test]
fn a_sheet_s_close_button_has_a_name_and_a_tip_in_both_forms() {
    for esc in [true, false] {
        let node = Node::from(super::super::cards::close_x(esc)).to_json();
        assert_eq!(node["p"]["aria"], "Close", "{node}");
        assert_eq!(node["p"]["title"], if esc { "Close  Esc" } else { "Close" }, "{node}");
        assert_eq!(node["p"]["icon"], "x", "{node}");
    }
}

/// The footer bar's parts in reading order: each text, its variant and its
/// keys.
fn foot(panel: &Value) -> Vec<(String, String, Vec<Value>)> {
    keyed(panel, "foot")["c"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| {
            let p = &node["p"];
            let text = p["text"].as_str().or_else(|| p["spans"][0]["t"].as_str()).unwrap_or_default();
            (text.to_owned(), p["variant"].as_str().unwrap_or_default().to_owned(), p["keys"].as_array().cloned().unwrap_or_default())
        })
        .collect()
}

#[test]
fn plan_and_diff_share_a_footer_with_one_filled_answer_and_enter_sends_none() {
    let part = |text: &str, variant: &str| (text.to_owned(), variant.to_owned(), Vec::<Value>::new());
    for browser in [false, true] {
        let mut app = app();
        app.tern = true;
        app.surface.browser = browser;
        let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] # Split it\n1. the lexer".into(), "# Split it\n1. the lexer".into());
        app.entries[plan].post = 7;
        app.review.formal_plans.insert(7, true);
        app.review.cancellable_plans.insert(7);
        app.open_plan(plan);
        let panel = |app: &App| app.plan_panel().unwrap().to_json();
        let hint = part("Click a line to add a note.", "");
        assert_eq!(foot(&panel(&app)), [hint.clone(), part("Cancel plan…", "quiet"), part("Send back", ""), part("Approve", "primary")]);
        assert!(panel(&app).to_string().contains(r#""tone":"error""#));

        // no field open: Enter sends no verdict, on the plan nor on the diff
        let last = |app: &App| app.hub.write(|s| s.last_ids()).unwrap().0;
        let before = last(&app);
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(last(&app), before);
        app.open_plan(plan);

        // while the reason is written the fill and Enter are on Send back,
        // and no button moves: a second press there does not approve
        app.plan_verdict(false);
        app.input.set("smaller".into());
        let mut parts = foot(&panel(&app));
        assert_eq!(parts.remove(2), ("Send back".into(), "primary".into(), vec!["enter".into()]));
        assert_eq!(parts[1..], [part("Cancel plan…", "quiet"), part("Approve", "")]);
        app.key(KeyEvent::from(KeyCode::Esc));

        // a plan that waits for no one has its notes to send
        app.review.formal_plans.insert(7, false);
        app.review.cancellable_plans.clear();
        assert_eq!(foot(&panel(&app)), [hint.clone(), part("Send notes", "primary")]);

        app.close_review_panel();
        let files = vec![("lex.rs".to_owned(), "@@ -1 +1 @@\n-old\n+new\n".to_owned(), "+1 −1".to_owned())];
        app.diff = Some((Some(1), "task 1".into(), files, 0));
        app.panel = Some((Panel::Diff, 0));
        let answers = [part("Send back", ""), part("Approve", "primary")];
        let mut parts = foot(&app.diff_panel().unwrap().to_json());
        assert_eq!(parts.remove(0), hint);
        assert_eq!(parts, answers);
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(last(&app) == before && app.input.is_empty());
        // no file, no line to click; a commit has no answer
        app.diff.as_mut().unwrap().2.clear();
        assert_eq!(foot(&app.diff_panel().unwrap().to_json()), answers);
        app.diff.as_mut().unwrap().0 = None;
        assert!(keyed(&app.diff_panel().unwrap().to_json(), "foot").is_null());
    }
}

#[test]
fn cancel_plan_asks_in_a_window_whose_way_out_has_the_focus() {
    for browser in [false, true] {
        let mut app = app();
        app.tern = true;
        app.surface.browser = browser;
        app.input.set("my draft".into());
        let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] # Split it\n1. the lexer".into(), "# Split it\n1. the lexer".into());
        app.entries[plan].post = 7;
        app.review.formal_plans.insert(7, true);
        app.review.cancellable_plans.insert(7);
        app.open_plan(plan);
        assert_eq!(app.window_field(), None);
        app.on_msg(Msg::PlanCancel(7, None));
        let view = app.view();
        let node = view.regions()[2].unwrap().child_nodes().last().unwrap().to_json();
        assert_eq!(node["p"]["role"], "collab.setup.dialog.overlay");
        let (mut at, mut path) = (&node, "layer.cancel-plan".to_owned());
        for key in ["setup", "step", "actions", "tail", "back"] {
            at = keyed(at, key);
            path = format!("{path}.{key}");
        }
        assert_eq!(app.window_field(), Some(path.as_str()));
        assert_eq!((&at["p"]["text"], &at["p"]["keys"]), (&Value::from("Keep plan"), &serde_json::json!(["esc"])));
        let text = node.to_string();
        for shown in ["Cancel plan #7?", "Plan of @bob · Split it", "@bob will not start this work or submit a revised plan."] {
            assert!(text.contains(shown), "{shown}: {text}");
        }
        // one red button, with no key; no ×
        assert_eq!(text.matches(r#""variant":"danger""#).count(), 1, "{text}");
        assert!(!text.contains(r#""enter""#) && !text.contains(r#""icon":"x""#), "{text}");

        // Enter does not cancel the plan, nor send the draft behind it
        let before = app.hub.write(|s| s.last_ids()).unwrap().0;
        app.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!((app.review.cancel_plan, app.hub.write(|s| s.last_ids()).unwrap().0, app.input.text()), (Some(7), before, "my draft"));
        app.key(KeyEvent::from(KeyCode::Esc));
        assert!(app.review.cancel_plan.is_none() && app.plan.is_some() && app.window_field().is_none());
    }
}

#[test]
fn a_plan_is_noted_line_by_line_and_answered_in_one_post() {
    let body = "Two parts:\n\n1. the lexer\n```\nfn lex()\n\n```\n2. the parser";
    assert_eq!(plan_rows(body), ["Two parts:", "1. the lexer", "```\nfn lex()\n\n```", "2. the parser"]);
    let mut app = app();
    app.tern = true;
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, format!("[plan] @robin {body}"), body.into());
    app.entries[plan].post = 7;
    app.review.formal_plans.insert(7, true);
    let finding = app.entry("bob", None, Kind::Post { to_me: false }, "[finding] x".into(), "x".into());
    app.entries[finding].post = 8;
    // only a plan's card has Review
    let has = |app: &App, i| app.node(i, false, false).to_json().to_string().contains(r#""text":"Review""#);
    assert!(has(&app, plan) && !has(&app, finding));
    // read in My messages it has Review too, a finding not
    let sheet = |app: &mut App, i| {
        app.panel = Some((Panel::Inbox, 0));
        app.reading = Some(i);
        app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string()
    };
    assert!(sheet(&mut app, plan).contains(r#""text":"Review""#));
    assert!(!sheet(&mut app, finding).contains(r#""text":"Review""#));
    app.panel = None;
    app.reading = None;
    app.input.set("my draft".into());
    app.open_plan(plan);
    assert!(app.panel == Some((Panel::Plan, 0)));
    // the props of the panel's node keyed `key`, and its step line
    fn find(n: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if n["p"]["key"] == key {
            return Some(n["p"].clone());
        }
        n["c"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let panel = |app: &App| app.plan_panel().unwrap().to_json();
    let back = |app: &App| find(&panel(app), &format!("back{}", app.entries[plan].post)).unwrap()["disabled"].clone();
    assert!(panel(&app).to_string().contains("Click a line to add a note."));
    assert_eq!(back(&app), serde_json::json!(false));
    // Send back: one field under the plan, no line picked; empty, its
    // button is off and it sends nothing
    app.plan_verdict(false);
    let p = panel(&app).to_string();
    assert!(p.contains(r#""placeholder":"Why it goes back: Enter sends it back, Esc cancels""#) && !p.contains(r#""selected""#), "{p}");
    assert!(p.contains("Write why it goes back, then Send back · Esc cancels"), "{p}");
    assert_eq!((back(&app), app.input.text()), (serde_json::json!(true), ""));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.plan.is_some() && app.noting.is_some());
    // text in it turns the button on; Esc gives up, the draft back
    app.input.set("smaller".into());
    assert_eq!(back(&app), serde_json::json!(false));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.noting.is_none(), app.panel.is_some()), ("my draft", true, true));
    // a row clicked: its field, Enter adds the note; in row order
    app.note_at(3);
    assert_eq!(app.input.text(), "");
    let p = app.plan_panel().unwrap().to_json().to_string();
    assert!(p.contains(r#""placeholder":"A note on line 4: Enter adds it, Esc drops it""#) && p.contains(r#""selected":"layer.plan.body.lines.l3""#), "{p}");
    app.input.set("after the lexer's tests".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    app.note_at(2);
    app.input.set("keep it small".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    app.note_at(0);
    app.input.set("not this".into());
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.panel.is_some()), ("my draft", true));
    let p = app.plan_panel().unwrap().to_json().to_string();
    assert!(p.contains("keep it small") && p.contains(r#""text":"Send back · 2 notes""#), "{p}");
    // Send back with the lines' notes: on with the field empty; a line
    // clicked meanwhile keeps the field's text, shown first, and Send
    // back brings it into the field again
    app.plan_verdict(false);
    assert_eq!(back(&app), serde_json::json!(false));
    app.input.set("split it".into());
    app.note_at(1);
    assert!(panel(&app).to_string().contains("split it"));
    app.key(KeyEvent::from(KeyCode::Esc));
    app.plan_verdict(false);
    assert_eq!(app.input.text(), "split it");
    // Enter sends one post to its author: the field's text, then each
    // noted row quoted above its note
    let now = Instant::now();
    drop(app.view_at(now));
    app.key_at(KeyEvent::from(KeyCode::Enter), now + Duration::from_millis(300));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7\n\nsplit it\n\n> ```\n> fn lex()\n> \n> ```\nkeep it small\n\n> 2. the parser\nafter the lexer's tests");
    assert!(app.plan.is_none() && app.panel.is_none() && app.input.text() == "my draft");
    // the field's text alone sends it back, no line noted
    app.open_plan(plan);
    app.plan_verdict(false);
    app.input.set("too big".into());
    app.plan_verdict(false);
    recent.clear();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7\n\ntoo big");
    assert_eq!(app.input.text(), "my draft");
    // Approve with none
    app.open_plan(plan);
    app.plan_verdict(true);
    recent.clear();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7 approved.");
    // a note written but not added goes with the verdict
    app.open_plan(plan);
    app.note_at(0);
    app.input.set("why two".into());
    app.plan_verdict(true);
    recent.clear();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7 approved, with notes:\n\n> Two parts:\nwhy two");
    assert_eq!(app.input.text(), "my draft");
}

#[test]
fn a_plan_waiting_for_the_person_is_approved_from_its_notice_in_my_messages() {
    let mut app = app();
    app.tern = true;
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] @robin 1. the lexer".into(), "1. the lexer".into());
    app.entries[plan].post = 7;
    let text = "@robin re://7 bob's plan #7 waits for your approval: Approve on it, Review to note its rows";
    let notice = app.entry("alice", None, Kind::Post { to_me: true }, format!("[review] {text}"), text.into());
    app.entries[notice].post = 8;
    // Only the formal notice enables the verdict, on both rows.
    let about = crate::store::About { step: Some(crate::runtime::server::PLAN_WAITS.into()), ..Default::default() };
    assert_eq!(app.plan_waits(text, &about), Some(plan));
    let card = |app: &App, i| app.node(i, false, false).to_json().to_string();
    for i in [plan, notice] {
        let c = card(&app, i);
        assert!(c.contains(r#""allow":"Approve""#) && c.contains(r#""text":"Review""#), "{c}");
    }
    // read in My messages, the notice comes with the plan above it
    app.input.set("group draft".into());
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(notice));
    app.input.set("conversation draft".into());
    let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
    assert!(sheet.contains("1. the lexer") && sheet.matches(r#""allow":"Approve""#).count() == 2, "{sheet}");
    // Approve answers it at once, and is gone once answered
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7 approved.");
    app.read_plan_verdict(7);
    let c = card(&app, notice);
    assert!(!c.contains(r#""allow":"Approve""#) && c.contains(r#""text":"Review""#), "{c}");
    assert!(app.panel == Some((Panel::Inbox, 0)));
    assert_eq!(app.reading, Some(notice));
    assert_eq!(app.input.text(), "conversation draft");
    app.on_msg(Msg::Read(None));
    assert_eq!(app.reading, None);
    assert_eq!(app.input.text(), "group draft");
}

#[test]
fn plan_review_returns_to_the_inbox_after_a_verdict_notes_or_close() {
    for action in ["approve", "back", "notes", "close", "leave", "switch"] {
        let mut app = app();
        app.tern = true;
        let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] Read empty input".into(), "Read empty input".into());
        app.entries[plan].post = 7;
        app.review.formal_plans.insert(7, action != "notes");
        app.input.set("group draft".into());
        app.on_msg(Msg::Inbox);
        app.read(Some(plan));
        app.input.set("conversation draft".into());
        app.on_msg(Msg::Plan(plan));
        assert!(app.keeps_inbox_open());
        assert_eq!(app.reading, Some(plan));
        let before = app.hub.write(|s| s.last_ids()).unwrap().0;
        match action {
            "approve" => {
                app.on_msg(Msg::PlanVerdict(7, true));
            }
            "back" => {
                app.on_msg(Msg::PlanVerdict(7, false));
                assert!(matches!(app.panel, Some((Panel::Plan, _))) && app.keeps_inbox_open());
                app.on_msg(Msg::PlanSendBack(7, "Add an EOF test".into()));
            }
            "notes" => {
                app.on_msg(Msg::PlanLine(0));
                app.input.set("Try an empty file".into());
                app.add_note();
                app.on_msg(Msg::PlanNotes);
            }
            "close" => {
                app.on_msg(Msg::PlanLine(0));
                app.input.set("Unsent plan note".into());
                app.on_msg(Msg::ClosePanel);
            }
            "leave" | "switch" => {
                app.on_msg(if action == "leave" { Msg::Inbox } else { Msg::Keys });
                if action == "leave" {
                    app.on_msg(Msg::Inbox);
                }
                app.on_msg(Msg::Plan(plan));
                app.on_msg(Msg::PlanVerdict(7, true));
                assert!(app.panel.is_none(), "{action}");
                assert_eq!(app.reading, None, "{action}");
                assert_eq!(app.input.text(), "group draft", "{action}");
                continue;
            }
            _ => unreachable!(),
        }
        assert!(matches!(app.panel, Some((Panel::Inbox, _))), "{action}");
        assert_eq!(app.reading, Some(plan), "{action}");
        assert_eq!(app.input.text(), "conversation draft", "{action}");
        assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0 > before, action != "close", "{action}");
        app.on_msg(Msg::Read(None));
        assert_eq!(app.input.text(), "group draft", "{action}");
    }
}

#[test]
fn tern_review_keeps_the_reply_out_of_the_dock_and_esc_returns_to_it() {
    for panel in [Panel::Plan, Panel::Diff] {
        let mut app = app();
        app.tern = true;
        let message = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] Read empty input".into(), "Read empty input".into());
        app.reviews.push(TaskReview { id: 1, commit: "HEAD".into(), ..TaskReview::default() });
        app.input.set("group draft".into());
        app.on_msg(Msg::Inbox);
        app.read(Some(message));
        app.input.set("conversation draft".into());
        app.input.select_all();
        app.on_msg(if panel == Panel::Plan { Msg::Plan(message) } else { Msg::Diff(1) });
        assert!(app.panel == Some((panel, 0)));

        let dock = app.view().regions()[1].unwrap().to_json().to_string();
        let leaked = dock.contains("conversation draft") || dock.contains("group draft");
        let before = app.hub.write(|s| s.last_ids()).unwrap().0;
        app.on_msg(Msg::Submit(None));
        app.on_msg(Msg::ComposerSend("stale group editor".into(), None));
        assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, before);
        assert!(!leaked);

        app.tern_key(KeyEvent::from(KeyCode::Esc));
        assert!(app.panel == Some((Panel::Inbox, 0)));
        assert_eq!(app.reading, Some(message));
        assert_eq!(app.input.text(), "conversation draft");
        assert!(app.input.all());
        app.on_msg(Msg::Read(None));
        assert_eq!(app.input.text(), "group draft");
    }
}

#[test]
fn a_trimmed_plan_returns_to_the_inbox_list_instead_of_another_post() {
    let mut app = app();
    app.tern = true;
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] Read empty input".into(), "Read empty input".into());
    let other = app.entry("ann", None, Kind::Post { to_me: true }, "Unrelated message".into(), "Unrelated message".into());
    app.input.set("group draft".into());
    app.on_msg(Msg::Inbox);
    app.read(Some(plan));
    app.on_msg(Msg::Plan(plan));
    let other_serial = app.entries[other].serial;
    app.drop_oldest(plan + 1);
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    assert_eq!(app.entries[0].serial, other_serial);
    assert_eq!(app.reading, None);
    assert_eq!(app.input.text(), "group draft");
}

/// What plans among members cost a frame: tern's view of a stream of 50,
/// none for the person, each a long body. Run alone:
/// cargo test --release plan_cards_cost -- --ignored --nocapture
#[test]
#[ignore]
fn plan_cards_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    app.tern = true;
    let body = format!("@bob fix it first, then {}", "the lexer's spans `as byte offsets` and \"the parser\". ".repeat(40));
    for post in 1..=50 {
        let i = app.entry(if post % 2 == 0 { "ann" } else { "maple" }, None, Kind::Post { to_me: false }, format!("[plan] {body}"), body.clone());
        app.entries[i].post = post;
    }
    let n: u64 = 500;
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.view()));
    }
    let took = start.elapsed() / n as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
    println!("50 plans: {allocs} allocations, {bytes} bytes, {took:?} per frame");
}

#[test]
fn a_post_of_another_kind_heads_its_own_message() {
    let mut app = app();
    app.tern = true;
    for (post, text) in [(4, "[plan] the parts"), (5, "[plan] one more"), (6, "[design] the wire format")] {
        let i = app.entry("ann", None, Kind::Post { to_me: false }, text.into(), text.into());
        app.entries[i].post = post;
    }
    let view = app.view();
    let said: Vec<_> = view.regions()[0].unwrap().child_nodes().iter().filter(|n| n.kind() == "message").map(|n| n.props()["continued"].clone()).collect();
    // a plan after a plan continues it; the design after them shows its kind
    assert_eq!(said, [false, true, false]);
}

#[test]
fn only_a_waiting_plan_offers_a_verdict_in_the_stream_and_inbox() {
    let mut app = app();
    let mine = app.entry("robin", None, Kind::Mine, "split the parser?".into(), "split the parser?".into());
    app.entries[mine].post = 3;
    let mut plan = |who: &str, text: &str, post: i64| {
        let i = app.entry(who, None, Kind::Post { to_me: false }, format!("[plan] {text}"), text.into());
        app.entries[i].post = post;
        i
    };
    // one among members, one that names the person, one that answers
    // theirs, one from plan mode that waits for them
    let (team, named, answer, waits) =
        (plan("maple", "@moss fix 921 first", 4), plan("maple", "@robin two kinds", 5), plan("maple", "re://3 two parts", 6), plan("bob", "1. the lexer", 7));
    // the person's name as an example in code names no one
    let example = plan("maple", "@moss use `@robin` in the test", 8);
    app.review.formal_plans.insert(7, true);
    let card = |app: &App, i| app.node(i, false, false).to_json().to_string();
    app.tern = true;
    for i in [team, example] {
        assert!(!card(&app, i).contains(r#""text":"Review""#), "{}", card(&app, i));
    }
    for i in [named, answer, waits] {
        assert!(card(&app, i).contains(r#""text":"Review""#), "{}", card(&app, i));
    }
    for i in [named, answer, waits] {
        let waiting = i == waits;
        let c = card(&app, i);
        assert_eq!(c.contains("Approve"), waiting, "{c}");
        assert_eq!(c.contains("Send back"), waiting, "{c}");
        app.panel = Some((Panel::Inbox, 0));
        app.reading = Some(i);
        let sheet = app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string();
        assert!(sheet.contains(r#""text":"Review""#), "{sheet}");
        assert_eq!(sheet.contains("Approve"), waiting, "{sheet}");
        assert_eq!(sheet.contains("Send back"), waiting, "{sheet}");
    }
    app.panel = None;
    app.reading = None;
    // the terminal's Review under each, the same
    app.tern = false;
    let app = TerminalApp::new(app);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(s.contains("fix 921 first") && s.contains("in the test"), "{s}");
    assert_eq!(s.matches(" Review   approve it, or send it back").count(), 1, "{s}");
    assert_eq!(s.matches(" Review   add notes to the plan").count(), 2, "{s}");
}

#[test]
fn a_plan_not_waiting_for_the_person_accepts_notes_but_not_a_verdict() {
    let mut app = TerminalApp::new(app());
    app.tern = true;
    let about = crate::store::About { step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
    let id = app.hub.post_about("alice", "plan", "Test the lexer.", &about).unwrap();
    let plan = app.entry("alice", None, Kind::Post { to_me: true }, "[plan] @robin Test the lexer.".into(), "Test the lexer.".into());
    app.entries[plan].post = id;
    let serial = app.entries[plan].serial;
    app.on_msg(Msg::PlanApprove(serial));
    app.on_msg(Msg::PlanBack(serial));
    assert!(app.panel.is_none());

    app.open_plan(plan);
    let panel = app.plan_panel().unwrap().to_json().to_string();
    assert!(panel.contains("Send notes") && !panel.contains("Approve") && !panel.contains("Send back"), "{panel}");
    app.on_msg(Msg::PlanNotes);
    assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, id);
    app.note_at(0);
    app.input.set("Include empty input.".into());
    app.add_note();

    app.tern = false;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 28)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(text.contains("s  Send notes") && text.contains(" · 1 note ─") && !text.contains("Approve") && !text.contains("Send back"), "{text}");
    for key in ['a', 'b'] {
        app.key(KeyEvent::from(KeyCode::Char(key)));
    }
    assert!(app.noting.is_none());
    assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, id);
    app.key(KeyEvent::from(KeyCode::Char('s')));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, format!("@alice re://{id}\n\n> Test the lexer.\nInclude empty input."));
    assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.review");
}

#[test]
fn a_plan_approved_already_is_not_approved_again() {
    // in a Windows trial: the plan, approved and carried
    // out, took a second approval from its card
    let mut app = app();
    app.tern = true;
    crate::runtime::server::plan(&app.hub, "alice", "1. the lexer").unwrap();
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).unwrap();
    assert_eq!(app.plan_settled(id, true), Some(true));
    let before = app.hub.write(|s| s.last_ids()).unwrap().0;
    // its card, with no answer of the person's in the stream to hide Approve
    let plan = app.entry("alice", None, Kind::Post { to_me: false }, "[plan] 1. the lexer".into(), "1. the lexer".into());
    app.entries[plan].post = id;
    app.review.formal_plans.insert(id, true);
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, before, "approved again");
    assert!(app.panel.is_none());
    assert!(app.entries.iter().any(|e| e.text == format!("plan #{id} is approved already: @alice left plan mode with it")));
    app.on_msg(Msg::Inbox);
    app.read(Some(plan));
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    assert_eq!(app.reading, Some(plan));
    assert_eq!(app.hub.write(|s| s.last_ids()).unwrap().0, before);
}

#[test]
fn a_plan_waiting_for_the_person_is_tern_s_approval_card_and_status() {
    let mut app = app();
    app.tern = true;
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] 1. the lexer".into(), "1. the lexer".into());
    app.entries[plan].post = 7;
    let ask = |app: &App| app.node(plan, false, false).to_json().to_string();
    // for the person by a mention alone, it does not wait for them:
    // sent back by its reviewer it would wait forever
    assert!(!ask(&app).contains(r#""status":"ask""#) && !app.plan_waiting(plan));
    // collab's plan.user notice: tern's ask card on it, Approve and
    // Send back, Review beside it
    app.review.formal_plans.insert(7, true);
    let c = ask(&app);
    assert!(c.contains(r#""status":"ask""#) && c.contains(r#""allow":"Approve""#) && c.contains(r#""deny":"Send back""#), "{c}");
    assert!(c.contains(r#""text":"Review""#), "{c}");
    // its Send back opens the plan with the field for why, the keys in it
    let fx = app.on_msg(Msg::PlanBack(app.entries[plan].serial));
    assert!(app.panel == Some((Panel::Plan, 0)) && app.noting.as_ref().is_some_and(|n| n.0 == App::PLAN_BACK) && fx.caret == Some(PLAN_NOTE));
    app.on_msg(Msg::ClosePanel);
    // and tern is told an approval waits, not one more message
    app.unread.push(plan);
    let (mut out, mut msg) = (String::new(), crate::app::startup::StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:") && msg.text == "@bob's plan #7 waits for your approval", "{out:?} {}", msg.text);
    // A plan takes precedence over a turn failure, which takes precedence
    // over the unread message once the plan has a verdict.
    let failure = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), "This local fixture failed.".into());
    app.surface.unseen_failures.insert(0, (failure, "See the error in the transcript."));
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:"), "{out:?}");
    app.review.formal_plans.insert(7, false);
    assert!(!ask(&app).contains(r#""status":"ask""#));
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=error:"), "{out:?}");
    app.read(Some(failure));
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=question:") && msg.text == "@bob: 1. the lexer", "{out:?} {}", msg.text);
}

#[test]
fn web_plan_panel_shows_the_verdict_the_person_saved() {
    for (approve, state) in [(true, "approved"), (false, "back")] {
        let (mut app, id) = reviewed_plan();
        let plan = app.entries.iter().position(|e| e.post == id).unwrap();
        assert_eq!(app.plan_settled(id, approve), Some(approve));
        app.open_plan(plan);
        app.surface.browser = true;
        let panel = app.plan_panel().unwrap().to_json();
        assert_eq!(panel["p"]["reviewState"], state);
        assert!(panel.to_string().contains("Send notes"));
    }
}

#[test]
fn approving_a_plan_in_the_stream_reads_its_inbox_entry() {
    let (mut app, id) = reviewed_plan();
    let plan = app.entries.iter().position(|e| e.post == id).unwrap();
    assert_eq!(app.unread, [plan]);
    app.on_msg(Msg::PlanApprove(app.entries[plan].serial));
    assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.approved");
    assert!(app.unread.is_empty(), "an approved plan is still unread in My messages");
    // The saved reply and a late copy of the waiting notice cannot mark it new again.
    draw_plan_posts(&mut app, 1);
    let notice = app.entries.iter().find(|e| e.about.step.as_deref() == Some(crate::runtime::server::PLAN_WAITS)).unwrap();
    app.posted(crate::app::Posted {
        id: notice.post,
        author: crate::runtime::hub::SYSTEM.into(),
        kind: "review".into(),
        body: notice.detail.clone(),
        mentions: Vec::new(),
        about: notice.about.clone(),
    });
    assert!(app.unread.is_empty());
}

#[test]
fn plan_verdicts_read_only_the_answered_plan_and_its_review_notice() {
    for (path, step) in
        [("panel", "plan.approved"), ("written", "plan.approved"), ("terminal", "plan.back"), ("back", "plan.back"), ("other window", "plan.approved")]
    {
        let (mut app, id) = reviewed_plan();
        let human = app.opts.human.clone();
        let plan = app.entries.iter().position(|e| e.post == id).unwrap();
        let mut message = |kind: &str, body: String| {
            let post = app.hub.post("bob", kind, &body).unwrap();
            app.posted(crate::app::Posted {
                id: post,
                author: "bob".into(),
                kind: kind.into(),
                body,
                mentions: vec![human.clone()],
                about: Default::default(),
            });
            app.entries.len() - 1
        };
        let review = message("review", format!("@{human} re://{id} The plan waits for you."));
        let other = message("say", format!("@{human} The parser also needs a test."));
        app.submit(&format!("@bob re://{id} approved.")); // not its author
        assert_eq!(app.unread, [plan, review, other], "{path}");
        match path {
            "panel" => {
                app.on_msg(Msg::Plan(plan));
                app.on_msg(Msg::PlanVerdict(id, true));
            }
            "written" => app.submit(&format!("@alice re://{id} approved.")),
            "terminal" => {
                app.tern = false;
                app.submit(&format!("/review {id} back Split the parser first."));
            }
            "back" => {
                app.on_msg(Msg::PlanBack(app.entries[plan].serial));
                assert_eq!(app.unread, [plan, review, other]);
                let now = Instant::now();
                drop(app.view_at(now));
                app.on_msg_at(Msg::Send("Split the parser first.".into()), now + Duration::from_millis(300));
            }
            "other window" => {
                app.hub.write(|s| s.set_plan(id, step)).unwrap();
                app.hub.post(&human, "say", &format!("@alice re://{id} approved.")).unwrap();
                draw_plan_posts(&mut app, 1);
            }
            _ => unreachable!(),
        }
        assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, step, "{path}");
        assert_eq!(app.unread, [other], "{path}");
        assert!(app.inbox().iter().any(|r| r.0 == other && r.3), "{path}");
        assert!(!app.inbox().iter().any(|r| r.0 == review && r.3), "{path}");

        // Reopen the saved stream. Also exercise an older stream that kept the stale plan bit.
        if path == "written" {
            app.unread.push(plan);
        }
        app.keep().unwrap();
        let other = app.entries[other].post;
        let mut resumed = App::offline(&["alice", "bob"]);
        std::mem::swap(&mut app.paths, &mut resumed.paths);
        resumed.hub = app.hub.clone();
        assert!(resumed.replay());
        assert_eq!(resumed.unread.iter().map(|&i| resumed.entries[i].post).collect::<Vec<_>>(), [other], "{path}");
    }
}

fn plan_inbox_view(app: &mut App, id: i64) -> String {
    let i = app.inbox().into_iter().find(|r| app.entries[r.0].post == id).expect("plan in My messages").0;
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(i));
    app.view().regions()[2].unwrap().child_nodes()[0].to_json().to_string()
}

#[test]
fn a_reviewed_plan_still_offers_approval_after_restart_without_a_reply() {
    let (mut app, id) = reviewed_plan();
    let before = plan_inbox_view(&mut app, id);
    assert!(before.contains(r#""allow":"Approve""#), "before restart: {before}");

    app.keep().unwrap();
    let mut resumed = App::offline(&["alice", "bob"]);
    resumed.tern = true;
    std::mem::swap(&mut resumed.paths, &mut app.paths);
    resumed.hub = app.hub.clone();
    assert!(resumed.replay());
    let after = plan_inbox_view(&mut resumed, id);
    assert!(after.contains(r#""allow":"Approve""#), "after restart: {after}");
    assert_terminal_plan_review(resumed, id);
}

fn assert_terminal_plan_review(app: App, id: i64) {
    let mut app = TerminalApp::new(app);
    let i = app.entries.iter().position(|e| e.post == id).unwrap();
    assert!(app.plan_waiting(i));
    app.tern = false;
    app.read(None);
    app.open_plan(i);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 42)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = crate::tui::buffer_text(term.backend().buffer(), false);
    assert!(text.contains("a  Approve    b  Send back"), "{text}");
}

#[test]
fn a_chat_reply_does_not_answer_the_plan() {
    let (mut app, id) = reviewed_plan();
    plan_inbox_view(&mut app, id);
    app.submit("Başla kankam");
    draw_plan_posts(&mut app, 1);
    let view = plan_inbox_view(&mut app, id);
    assert!(view.contains("Başla kankam") && view.contains(r#""allow":"Approve""#), "{view}");
    assert_terminal_plan_review(app, id);
}

#[test]
fn only_the_persons_explicit_approval_of_the_right_waiting_plan_is_a_verdict() {
    for verdict in ["approved", "approved.", "approved: go ahead"] {
        let (mut app, id) = reviewed_plan();
        app.agents[0].planning = true;
        let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, "").unwrap();
        let ordinary = app.hub.post("alice", "say", "What do you think?").unwrap();
        let about = crate::store::About { step: Some("plan.review".into()), ..Default::default() };
        let not_waiting = app.hub.post_about("bob", "plan", "Work in review", &about).unwrap();
        let written = format!("@alice re://{id} {verdict}");
        let index = app.entries.iter().position(|e| e.post == id).unwrap();
        for text in [
            format!("@bob re://{id} {verdict}"),
            format!("@alice re://{ordinary} {verdict}"),
            format!("@bob re://{not_waiting} {verdict}"),
            format!("> {written}"),
            format!("@alice re://{id} approved?"),
        ] {
            app.submit(&text);
            assert!(app.plan_waiting(index) && app.agents[0].planning && marker.exists(), "{text}");
        }
        app.hub.post("bob", "say", &written).unwrap();
        draw_plan_posts(&mut app, 1);
        assert!(app.plan_waiting(index) && app.agents[0].planning && marker.exists());
        assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.user");
        assert_eq!(app.hub.write(|s| s.plan(not_waiting)).unwrap().unwrap().1, "plan.review");
        // In a reply box this explicit target also works, without a quote
        // around the verdict or a second on-screen approval action.
        plan_inbox_view(&mut app, id);
        if verdict == "approved" {
            app.tern = false;
            app.input.set(written.clone());
            app.key(KeyEvent::from(KeyCode::Enter));
            app.tern = true;
        } else {
            app.on_msg(Msg::Send(written.clone()));
        }
        assert!(!app.plan_waiting(index) && !app.agents[0].planning && !marker.exists());
        assert_eq!(app.hub.write(|s| s.plan(id)).unwrap().unwrap().1, "plan.approved");
        assert!(!plan_inbox_view(&mut app, id).contains(r#""allow":"Approve""#));
        let mut recent = Vec::new();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert_eq!(recent[0].body, format!("{written}\n\ncollab took you out of plan mode: go on with it."));
        app.submit(&written);
        recent.clear();
        app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
        assert!(!recent[0].body.contains("took you out of plan mode"));
    }
}
