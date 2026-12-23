use super::*;

#[test]
fn opening_a_member_card_watches_it_and_main_brings_the_group_back() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.info("collab is up".into());
    let dock = |app: &App| app.view().regions()[1].unwrap().to_json().to_string();
    let group = dock(&app);
    assert!(!group.contains("omp.composer.focus") && group.contains("@name · / menu · $ shell"), "{group}");
    // a double click or ⏎ on bob's card: his stream, the header tern
    // marks his card by and lights MAIN for
    app.peek = Some("bob".into());
    app.on_msg(Msg::Watch("bob".into()));
    assert!(app.filter == Filter::Agent(1));
    assert!(app.peek.is_none());
    let watched = dock(&app);
    assert!(watched.contains("omp.composer.focus") && watched.contains("omp.composer.exit"), "{watched}");
    assert!(watched.contains(r#""text":"bob","key":"agent","role":"omp.composer.agent""#), "{watched}");
    assert!(watched.contains("@bob · / commands · $ shell") && !watched.contains("@bob only"), "{watched}");
    // MAIN runs the exit's click: the whole stream, the group's composer
    app.on_msg(Msg::ShowAll);
    assert!(app.filter == Filter::All);
    assert_eq!(dock(&app), group);
    // the closer look's Open still opens the member's window
    app.on_msg(Msg::Open("bob".into()));
    assert!(matches!(app.panel, Some((Panel::Member(1), 0))));
    app.panel = None;
    // a background card's ref opens as before, never a watch
    app.on_msg(Msg::Watch("bob/shell1".into()));
    assert!(app.filter == Filter::All);
    // a late click on a member gone since changes nothing
    app.agents[0].removed = true;
    app.on_msg(Msg::Watch("alice".into()));
    assert!(app.filter == Filter::All);
    app.on_msg(Msg::Watch("nobody".into()));
    assert!(app.filter == Filter::All);
}

#[test]
fn escape_clears_the_stream_filter_only_after_the_panel_and_draft() {
    for browser in [false, true] {
        for filter in [Filter::Group, Filter::Agent(1)] {
            let mut app = App::offline(&["alice", "bob"]);
            app.tern = true;
            app.surface.browser = browser;
            app.filter = filter;
            app.panel = Some((Panel::Member(0), 0));
            let esc = KeyEvent::from(KeyCode::Esc);

            app.tern_key(esc);
            assert!(app.panel.is_none());
            assert!(app.filter == filter);

            app.input.set("Keep the stream narrowed while clearing this draft".into());
            app.tern_key(esc);
            assert!(app.input.is_empty());
            assert!(app.filter == filter);

            app.tern_key(esc);
            assert!(app.filter == Filter::All);
        }
    }
}

#[test]
fn a_removed_watched_member_takes_the_header_and_its_address_with_it() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.on_msg(Msg::Watch("bob".into()));
    app.input.set("run the tests".into());
    assert_eq!(app.recipients().as_deref(), Some("→ @bob"));
    app.submit("/kill @bob");
    assert!(app.filter == Filter::All);
    assert_eq!(app.recipients().as_deref(), Some("→ everyone"));
    assert!(!app.view().regions()[1].unwrap().to_json().to_string().contains("omp.composer.focus"));
}

#[test]
fn watching_one_member_keeps_another_members_ask_and_a_mention_of_the_person() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.on_msg(Msg::Watch("bob".into()));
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
    let asks: Vec<_> = app.view().regions()[1]
        .unwrap()
        .child_nodes()
        .iter()
        .filter(|n| n.props().get("key").and_then(|k| k.as_str()).is_some_and(|k| k.starts_with("ask")))
        .map(|_| ())
        .collect();
    assert_eq!(asks.len(), 1, "alice's ask shows while bob is watched");
    let human = app.opts.human.clone();
    app.posted(crate::runtime::hub::Posted {
        id: 9,
        author: "alice".into(),
        kind: "say".into(),
        body: format!("@{human} which branch?"),
        mentions: vec![human],
        about: Default::default(),
    });
    let post = app.entries.iter().rposition(|e| e.post == 9).unwrap();
    assert!(app.unread.contains(&post), "alice's mention waits in My messages");
}

/// Tern's send comes after the frame it was made in: the view may have
/// moved to another member, or a panel's editor opened, before collab
/// reads it. It goes to the member its frame watched.
#[test]
fn a_send_from_a_watched_frame_keeps_its_member_after_the_view_moves() {
    // the editor's send carries its text; the Send button's click sends the draft
    for (button, watch, then, sent) in [
        (false, Some("bob"), "watch alice", "@bob check this"),
        (false, Some("bob"), "panel editor", "@bob check this"),
        (false, Some("bob"), "group", "@bob check this"),
        (false, None, "watch alice", "check this"),
        (true, Some("bob"), "watch alice", "@bob check this"),
        (true, Some("bob"), "group", "@bob check this"),
        (true, None, "watch alice", "check this"),
    ] {
        let mut app = App::offline(&["alice", "bob"]);
        app.tern = true;
        if let Some(name) = watch {
            app.on_msg(Msg::Watch(name.into()));
        }
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        let event = if button {
            app.input.set("check this".into());
            serde_json::json!({"ev":"action", "sf":"s1", "id":"dock.line.bar.send", "act":"click"})
        } else {
            serde_json::json!({"ev":"send", "sf":"s1", "id":EDITOR, "text":"check this"})
        };
        let fake = Fake(Default::default(), vec![format!("\x1b_tsp;e;{event}\x1b\\").into_bytes()]);
        let mut session = Session::with_terminal(fake, Options::new().app("collab").record(None)).unwrap().unwrap();
        let sf = session.open(SurfaceOptions::inline()).unwrap();
        session.render(sf, app.view()).unwrap();
        match then {
            "watch alice" => {
                app.on_msg(Msg::Watch("alice".into()));
            }
            "panel editor" => {
                app.panel = Some((Panel::Plan, 0));
                app.noting = Some((3, "Saved note".into()));
            }
            _ => {
                app.on_msg(Msg::ShowAll);
            }
        }
        let Some(Input::Msg(msg, _)) = session.next(Some(Duration::from_millis(20))).unwrap() else { panic!("no composer send") };
        app.on_msg(msg);
        assert_eq!(rx.try_iter().map(|p| p.body).collect::<Vec<_>>(), [sent], "button {button}: {watch:?} then {then}");
    }
}
