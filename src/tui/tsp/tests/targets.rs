use super::*;

fn routed(app: &App, event: Value) -> Msg {
    let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
    let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
    let sf = session.open(SurfaceOptions::inline()).unwrap();
    session.render(sf, app.view()).unwrap();
    let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no route for {event}") };
    msg
}

fn select(app: &App, list: &str, index: usize) -> Msg {
    routed(app, serde_json::json!({"ev":"select", "sf":"s1", "id":list, "item":format!("{list}.{index}")}))
}

pub(in crate::tui::tsp) fn hash_fixture() -> App {
    use crate::tui::refs::GhRef;

    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.head = "main".into();
    app.hub.write(|store| store.add_task(2486, "Move the composer tools", "robin", None, None)).unwrap();
    let now = chrono::Utc::now().timestamp();
    app.gh_refs.borrow_mut().refs = [
        ("PR", 40, "open", "Move the page controls"),
        ("PR", 41, "merged", "Draw web icons"),
        ("PR", 42, "closed", "Use a second composer"),
        ("issue", 20, "open", "Keep the keyboard selection visible"),
        ("issue", 21, "closed", "Align the draft box"),
    ]
    .into_iter()
    .map(|(kind, number, state, title)| GhRef { kind, number, state: state.into(), title: title.into(), author: "alice".into(), updated: now })
    .collect();
    let ix = app.entry("bob", None, Kind::Post { to_me: false }, "Please show the reference state.".into(), String::new());
    app.entries[ix].post = 33001;
    app.input.set("#".into());
    app
}

fn completion_rows(view: View<Msg>) -> Vec<Value> {
    let layer = view.regions()[2].unwrap();
    let list = &layer.child_nodes().iter().find(|n| n.props()["key"] == "ac").unwrap().child_nodes()[0].child_nodes()[0];
    list.child_nodes().iter().map(Node::to_json).collect()
}

#[test]
fn hash_picker_displays_each_reference_with_its_chip_name_icon_and_state() {
    let app = hash_fixture();
    let now = Instant::now();
    for view in [app.view_for_tern(None, now), app.view_for_web(None, now, &[])] {
        let expected = [
            ("task 2486", "list-checks", "warning", "open · Move"),
            ("PR #40", "git-pull-request", "success", "open · Move"),
            ("PR #41", "git-pull-request", "accent", "merged · Draw"),
            ("PR #42", "git-pull-request", "error", "closed · Use"),
            ("issue #20", "circle-dot", "success", "open · Keep"),
            ("issue #21", "circle-dot", "error", "closed · Align"),
            ("re #33001", "undo", "info", "@bob · Please"),
        ];
        let rows = completion_rows(view);
        assert_eq!(rows.len(), expected.len());
        for (row, (name, icon, tone, detail)) in rows.iter().zip(expected) {
            let p = &row["p"];
            assert_eq!(p["label"], name, "{row}");
            assert_eq!(p["icon"], icon, "{row}");
            assert_eq!(p["tone"], tone, "{row}");
            assert!(p["detail"].as_str().unwrap().starts_with(detail), "{row}");
        }
    }
}

#[test]
fn the_other_picker_rows_keep_their_labels_details_and_plain_style() {
    let mut app = hash_fixture();
    app.sent = vec!["review this".into(), "pr://41".into()];
    for (typed, history) in [("/mo", false), ("@ali", false), ("review", true), ("41", true)] {
        app.input.set(typed.into());
        app.searching = history.then(String::new);
        let words: Vec<_> = if history { vec![typed] } else { Vec::new() };
        let expected: Vec<_> = app
            .list()
            .into_iter()
            .enumerate()
            .map(|(n, (label, detail))| Node::<Msg>::from(ui::item(marked(&label, &words)).key(n).detail(detail)).to_json())
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(completion_rows(app.view()), expected);
    }
}

#[test]
fn web_member_faces_share_a_palette_across_messages_members_and_mentions() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    let i = app.entry("bob", None, Kind::Post { to_me: true }, "Ready.".into(), String::new());
    let old = app.entry("departed", None, Kind::Post { to_me: true }, "Earlier.".into(), String::new());
    let failure = app.entry("collab", Some(0), Kind::Error, "Alice did not start.".into(), String::new());
    app.surface.unseen_failures.insert(0, (failure, "The member did not start."));
    let expected = serde_json::json!({"text": "bob", "seed": "bob", "variant": "pixel", "palette": 1});
    for browser in [false, true] {
        app.surface.browser = browser;
        let message = app.node(i, false, false).to_json();
        let avatar = &keyed(&message, "avatar")["p"];
        assert_eq!(avatar["seed"], "bob");
        assert_eq!(avatar["variant"].as_str(), browser.then_some("pixel"));
        assert_eq!(avatar["palette"].as_u64(), browser.then_some(1));

        let picker = app.members_picker().to_json();
        let scope = picker["p"]["scopes"].as_array().unwrap().iter().find(|scope| scope["id"] == "bob").unwrap();
        assert_eq!(scope["mark"], if browser { expected.clone() } else { serde_json::json!({"text": "bob"}) });

        app.panel = Some((Panel::Inbox, 0));
        let now = Instant::now();
        let view = if browser { app.view_for_web(None, now, &[]) } else { app.view_for_tern(None, now) };
        let layer = view.regions()[2].unwrap().to_json();
        let list = keyed(keyed(&layer, "inbox"), "posts");
        for (index, mark) in [
            (i, expected.clone()),
            (old, serde_json::json!({"text": "departed", "seed": "departed", "variant": "pixel"})),
            (failure, serde_json::json!({"text": "alice", "seed": "alice", "variant": "pixel", "palette": 0})),
        ] {
            let row = list["c"].as_array().unwrap().iter().find(|row| row["p"]["key"] == app.entries[index].serial).unwrap();
            assert_eq!(row["k"], "item");
            assert_eq!(row["p"]["mark"], if browser { mark } else { Value::Null });
        }
        app.panel = None;

        app.input.set("@".into());
        let rows = completion_rows(app.view());
        let find = |name| {
            let label = serde_json::to_value(marked(name, &[])).unwrap();
            rows.iter().find(|row| row["p"]["label"] == label).unwrap()
        };
        let bob = find("@bob");
        let all = find("@all");
        assert_eq!(bob["p"]["mark"], if browser { expected.clone() } else { Value::Null });
        assert!(all["p"].get("mark").is_none());
    }
    let without_slot: Node<Msg> = app.member_avatar("extra").into();
    assert_eq!(without_slot.props()["variant"], "pixel");
    assert!(without_slot.props().get("palette").is_none());
}

#[test]
fn the_hash_picker_still_filters_and_inserts_the_written_reference() {
    let mut app = hash_fixture();
    app.input.set("#4".into());
    assert_eq!(completion_rows(app.view()).len(), 3);
    app.tern_key(KeyCode::Down.into());
    app.tern_key(KeyCode::Down.into());
    app.tern_key(KeyCode::Up.into());
    app.tern_key(KeyCode::Enter.into());
    assert_eq!(crate::tui::refs::written(app.input.text()), "pr://41 ");

    app.input.set("#selection".into());
    assert_eq!(completion_rows(app.view()).len(), 1);
    let pick = select(&app, LIST, 0);
    app.on_msg(pick);
    assert_eq!(crate::tui::refs::written(app.input.text()), "issue://20 ");
}

#[test]
#[ignore = "run with tests/bench-compare.sh"]
fn hash_picker_frame_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let app = hash_fixture();
    let now = Instant::now();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    drop(app.view_for_tern(None, now));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(app.view_for_tern(None, now)));
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

#[test]
#[ignore = "run in a Tern pane"]
fn hash_picker_tern_fixture() {
    let mut app = hash_fixture();
    crate::platform::run::Run::from_env().unwrap().state();
    let (mut session, _) = super::super::connect_counted().expect("run in a Tern pane");
    let sf = session.open(SurfaceOptions::screen()).unwrap();
    session.stylesheet(sf, "collab", Some(super::super::SHEET)).unwrap();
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

#[test]
fn a_delayed_autocomplete_select_tracks_the_original_item_not_its_index() {
    let mut app = app();
    app.tern = true;
    app.input.set("/".into());
    let model = app.list().iter().position(|(text, _)| text.split_whitespace().next() == Some("/model")).unwrap();
    let picked = select(&app, LIST, model);
    app.input.set("/mo".into());
    app.on_msg(picked.clone());
    assert_eq!(app.input.text(), "/model ");
    app.input.set("/sto".into());
    app.on_msg(picked);
    assert_eq!(app.input.text(), "/sto");
}

#[test]
fn a_delayed_history_select_keeps_the_whole_message_through_reordering() {
    let mut app = app();
    app.tern = true;
    app.sent = vec!["review this\nfirst".into(), "review this\nsecond".into()];
    app.searching = Some(String::new());
    app.input.set("review".into());
    let picked = select(&app, LIST, 0);
    app.sent.push("review this\nthird".into());
    app.on_msg(picked);
    assert_eq!(app.input.text(), "review this\nsecond");
}

#[test]
fn a_delayed_diff_select_tracks_the_path_and_a_line_checks_the_patch() {
    let mut app = app();
    app.tern = true;
    let patch = "@@ -1 +1 @@\n-old\n+new\n";
    app.diff = Some((Some(1), "task 1".into(), vec![("a".into(), patch.into(), String::new()), ("b".into(), patch.into(), String::new())], 0));
    app.panel = Some((Panel::Diff, 0));
    let a = select(&app, "layer.diff.body.split.files", 0);
    let line = routed(&app, serde_json::json!({"ev":"action", "sf":"s1", "id":"layer.diff.body.split.lines.l1", "act":"click"}));
    app.diff.as_mut().unwrap().2.swap(0, 1);
    app.on_msg(a);
    assert_eq!(app.diff.as_ref().unwrap().3, 1);
    app.on_msg(line.clone());
    assert_eq!(app.noting.as_ref().unwrap().0, 1);
    app.drop_note();
    app.diff.as_mut().unwrap().2[1].1 = patch.replace("old", "different");
    app.input.set("Keep my draft".into());
    app.on_msg(line);
    assert!(app.noting.is_none());
    assert_eq!(app.input.text(), "Keep my draft");
}

#[test]
fn delayed_spend_actions_stay_with_the_drawn_member() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.panel = Some((Panel::Spend, 0));
    app.spend.context_menu = true;
    for a in &mut app.agents {
        a.harness = crate::harness::Kind::OpenAi;
        a.tokens = [1, 500, 250, 90];
        a.contexts = vec![40_000];
    }
    let detail = select(&app, "layer.spend.members", 0);
    let context = routed(
        &app,
        serde_json::json!({"ev":"change", "sf":"s1", "id":"layer.spend.context-menu.context-members.0.0", "name":"member", "value":"0", "checked":true}),
    );
    app.agents.swap(0, 1);
    app.on_msg(detail.clone());
    app.on_msg(context.clone());
    assert_eq!(app.spend_detail, Some(1));
    assert_eq!(app.context_selection(), [1]);
    app.agents[1].removed = true;
    app.on_msg(detail);
    app.on_msg(context);
    assert_eq!(app.spend_detail, Some(1));
    assert!(app.context_selection().is_empty());
}
